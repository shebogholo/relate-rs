use std::time::Duration;

use bytes::Buf;
use relate_common::{Error, ErrorKind};

use crate::connection::{AbandonOutcome, Connection};
use crate::proto::buffer::{Reader, Writer};
use crate::proto::capabilities::Capabilities;
use crate::proto::constants::*;
use crate::proto::execute::ExecuteHandler;
use crate::proto::messages::{AuthHandler, DataTypesHandler, ProtocolHandler};
use crate::proto::packet::Packet;
use crate::proto::response::{Handled, Handler, Outcome, feed};

const CONTROL_ERROR_SKIP: usize = 4;
const DRAIN_GRACE: Duration = Duration::from_millis(200);

#[derive(Debug)]
pub(crate) enum CallHandler {
    Plain,
    Execute(Box<ExecuteHandler>),
    Protocol(ProtocolHandler),
    DataTypes(DataTypesHandler),
    Auth(AuthHandler),
    Lob(Box<crate::proto::lob::LobHandler>),
}

impl Handler for CallHandler {
    fn handle(
        &mut self,
        message_type: u8,
        reader: &mut Reader<'_>,
        caps: &Capabilities,
    ) -> crate::proto::buffer::Decoded<Handled> {
        match self {
            Self::Plain => Ok(Handled::NotHandled),
            Self::Execute(handler) => handler.handle(message_type, reader, caps),
            Self::Protocol(handler) => handler.handle(message_type, reader, caps),
            Self::DataTypes(handler) => handler.handle(message_type, reader, caps),
            Self::Auth(handler) => handler.handle(message_type, reader, caps),
            Self::Lob(handler) => handler.handle(message_type, reader, caps),
        }
    }
}

#[derive(Debug)]
pub(crate) struct InFlight {
    handler: CallHandler,
    outcome: Outcome,
}

impl Connection {
    pub(crate) async fn exchange(
        &mut self,
        body: Writer,
        handler: CallHandler,
    ) -> Result<(Outcome, CallHandler), Error> {
        self.transport.begin_request();
        self.transport.queue_data(&body.into_inner());
        self.pending.clear();
        self.is_after_reset = false;
        self.is_break_sent = false;
        self.in_flight = Some(InFlight {
            handler,
            outcome: Outcome::default(),
        });
        self.is_awaiting_response = true;
        let result = async {
            self.transport.flush().await?;
            self.unconfirmed_closes.clear();
            self.receive_in_flight().await
        }
        .await;
        match result {
            Ok(()) => self.finish_in_flight(),
            Err(error) => {
                let reached = self.transport.has_sent_request_bytes();
                self.mark_closed("transport or protocol error");
                Err(error
                    .with_reached_server(reached)
                    .with_outcome_unknown(reached))
            }
        }
    }

    fn finish_in_flight(&mut self) -> Result<(Outcome, CallHandler), Error> {
        let flight = self
            .in_flight
            .take()
            .ok_or_else(|| Error::protocol("call finished without a call in flight"))?;
        self.is_awaiting_response = false;
        self.absorb(&flight.outcome);
        if self.must_close {
            self.mark_closed("the server announced that the session is ending");
        }
        Ok((flight.outcome, flight.handler))
    }

    async fn receive_in_flight(&mut self) -> Result<(), Error> {
        loop {
            let packet = self.transport.read_packet().await?;
            match packet.kind {
                PACKET_TYPE_DATA => {
                    self.is_after_reset = false;
                    if packet.data_flags() == Some(DATA_FLAGS_EOF) {
                        return Err(Error::new(
                            ErrorKind::ConnectionLost,
                            "server ended the session",
                        ));
                    }
                    if self.feed_in_flight(&packet)? {
                        if self.take_flush_request() {
                            self.send_flush_out_binds().await?;
                            continue;
                        }
                        return Ok(());
                    }
                }
                PACKET_TYPE_MARKER if self.is_after_reset => {}
                PACKET_TYPE_MARKER => {
                    self.reset(packet.marker_type()).await?;
                    self.clear_pending();
                }
                PACKET_TYPE_CONTROL => self.process_control(&packet)?,
                other => {
                    return Err(Error::protocol(format!(
                        "server sent unexpected packet type {other} during a call"
                    )));
                }
            }
        }
    }

    fn feed_in_flight(&mut self, packet: &Packet) -> Result<bool, Error> {
        let body = packet.data_body();
        let limit = self.config.max_message_size;
        if self.pending.len().saturating_add(body.len()) > limit {
            return Err(Error::protocol(format!(
                "server response message exceeds the configured maximum of {limit} bytes"
            )));
        }
        self.pending.extend_from_slice(&body);
        let flight = self
            .in_flight
            .as_mut()
            .ok_or_else(|| Error::protocol("server sent data while no call was in flight"))?;
        let progress = feed(
            &mut flight.handler,
            &mut flight.outcome,
            &self.pending,
            &self.caps,
        )?;
        self.pending.advance(progress.consumed);
        if progress.is_done && !self.pending.is_empty() {
            tracing::warn!(
                bytes = self.pending.len(),
                "ignoring trailing bytes after the end of an oracle response"
            );
            self.pending.clear();
        }
        Ok(progress.is_done)
    }

    async fn reset(&mut self, trigger: Option<u8>) -> Result<(), Error> {
        self.is_resetting = true;
        self.transport.queue_marker(MARKER_TYPE_RESET);
        self.transport.flush().await?;
        if trigger == Some(MARKER_TYPE_RESET) {
            self.finish_reset();
            return Ok(());
        }
        self.wait_for_reset().await
    }

    fn finish_reset(&mut self) {
        self.is_resetting = false;
        self.is_after_reset = true;
        self.has_reset_since_break = true;
    }

    async fn wait_for_reset(&mut self) -> Result<(), Error> {
        loop {
            let packet = self.transport.read_packet().await?;
            match packet.kind {
                PACKET_TYPE_MARKER if packet.marker_type() == Some(MARKER_TYPE_RESET) => break,
                PACKET_TYPE_CONTROL => self.process_control(&packet)?,
                _ => {}
            }
        }
        self.finish_reset();
        Ok(())
    }

    pub(crate) fn process_control(&mut self, packet: &Packet) -> Result<(), Error> {
        let mut reader = Reader::new(&packet.payload);
        let control_type = reader
            .u16_be()
            .map_err(|_| Error::protocol("control packet is truncated"))?;
        match control_type {
            CONTROL_TYPE_RESET_OOB => {
                tracing::debug!("server cannot receive out-of-band breaks; using in-band breaks");
                self.caps.supports_oob = false;
                Ok(())
            }
            CONTROL_TYPE_INBAND_NOTIFICATION => {
                let number = reader
                    .skip(CONTROL_ERROR_SKIP)
                    .and_then(|()| reader.u32_be())
                    .map_err(|_| Error::protocol("inband notification is truncated"))?;
                if notification_ends_session(number)? {
                    tracing::debug!(number, "server announced that the session is ending");
                    self.must_close = true;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(crate) async fn abandon_call(&mut self) -> Result<(), Error> {
        if !self.is_awaiting_response || !self.transport.has_sent_request_bytes() {
            self.transport.discard_unsent();
            self.in_flight = None;
            self.pending.clear();
            self.is_awaiting_response = false;
            let unsent = std::mem::take(&mut self.unconfirmed_closes);
            self.cursors_to_close.extend(unsent);
            self.queue_in_flight_cursor_close();
            self.abandon_outcome = AbandonOutcome::NotSent;
            return Ok(());
        }
        self.transport.flush().await?;
        self.unconfirmed_closes.clear();
        if self.is_resetting {
            self.wait_for_reset().await?;
        }
        if !self.is_break_sent {
            if let Ok(result) = tokio::time::timeout(DRAIN_GRACE, self.receive_in_flight()).await {
                result?;
                return self.settle_abandoned();
            }
            if self.is_resetting {
                self.wait_for_reset().await?;
                self.clear_pending();
            } else {
                self.send_break().await?;
            }
        }
        self.receive_in_flight().await?;
        if !self.has_reset_since_break {
            self.await_break_acknowledgement().await?;
        }
        self.settle_abandoned()
    }

    fn take_flush_request(&mut self) -> bool {
        let Some(flight) = self.in_flight.as_mut() else {
            return false;
        };
        let CallHandler::Execute(handler) = &mut flight.handler else {
            return false;
        };
        if !handler.needs_flush_out_binds {
            return false;
        }
        handler.needs_flush_out_binds = false;
        flight.outcome.is_done = false;
        flight.outcome.resume_at = 0;
        true
    }

    async fn send_flush_out_binds(&mut self) -> Result<(), Error> {
        self.pending.clear();
        self.transport.queue_data(&[MSG_TYPE_FLUSH_OUT_BINDS]);
        self.transport.flush().await
    }

    fn clear_pending(&mut self) {
        self.pending.clear();
        if let Some(flight) = self.in_flight.as_mut() {
            flight.outcome.resume_at = 0;
        }
    }

    async fn await_break_acknowledgement(&mut self) -> Result<(), Error> {
        let (_, handler) = self.finish_in_flight()?;
        if self.is_urgent_break {
            self.transport.queue_marker(MARKER_TYPE_INTERRUPT);
            self.transport.flush().await?;
        }
        self.clear_pending();
        self.in_flight = Some(InFlight {
            handler,
            outcome: Outcome::default(),
        });
        self.is_awaiting_response = true;
        self.receive_in_flight().await
    }

    async fn send_break(&mut self) -> Result<(), Error> {
        self.is_break_sent = true;
        self.has_reset_since_break = false;
        self.is_urgent_break = self.caps.supports_oob && self.transport.can_send_urgent();
        if self.is_urgent_break {
            tracing::debug!("sending out-of-band break");
            return self.transport.send_urgent_break();
        }
        tracing::debug!("sending in-band break");
        self.transport.queue_marker(MARKER_TYPE_INTERRUPT);
        self.transport.flush().await
    }

    fn settle_abandoned(&mut self) -> Result<(), Error> {
        let (outcome, _) = self.finish_in_flight()?;
        let number = outcome.error.as_ref().map_or(0, |info| info.number);
        self.abandon_outcome = if number == ERR_USER_CANCELLED && self.is_cancel_conclusive {
            AbandonOutcome::Cancelled
        } else {
            AbandonOutcome::Unknown
        };
        let orphan = outcome
            .error
            .as_ref()
            .map(|info| u32::from(info.cursor_id))
            .filter(|id| *id != 0);
        if let Some(orphan) = orphan
            && self.in_flight_cursor != Some(orphan)
            && !self.cursors_to_close.contains(&orphan)
        {
            self.cursors_to_close.push(orphan);
        }
        self.queue_in_flight_cursor_close();
        Ok(())
    }

    fn queue_in_flight_cursor_close(&mut self) {
        if let Some(cursor) = self.in_flight_cursor.take().filter(|id| *id != 0)
            && !self.cursors_to_close.contains(&cursor)
        {
            self.cursors_to_close.push(cursor);
        }
    }

    pub(crate) async fn check_out_of_band(&mut self) -> Result<(), Error> {
        if !(self.caps.supports_oob && self.caps.supports_oob_check) {
            return Ok(());
        }
        self.transport.send_urgent_break()?;
        self.transport.queue_marker(MARKER_TYPE_RESET);
        self.transport.flush().await
    }
}

pub(crate) fn notification_ends_session(number: u32) -> Result<bool, Error> {
    match number {
        0 => Ok(false),
        ERR_SESSION_SHUTDOWN | ERR_INBAND_MESSAGE => Ok(true),
        other => Err(Error::new(
            ErrorKind::ConnectionLost,
            format!(
                "server sent notification ORA-{other:05} and the session can no longer be used"
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn should_endSession_when_serverAnnouncesShutdownOrInbandMessage() {
        assert!(!super::notification_ends_session(0).unwrap());
        assert!(super::notification_ends_session(12572).unwrap());
        assert!(super::notification_ends_session(12573).unwrap());
        assert!(super::notification_ends_session(28).is_err());
    }

    use std::future::Future;
    use std::sync::Arc;
    use std::time::Duration;

    use bytes::BytesMut;
    use relate_common::{ConnectionState, ErrorKind, Stream};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use crate::config::{Address, Config, Protocol};
    use crate::connection::Connection;
    use crate::proto::capabilities::Capabilities;
    use crate::proto::constants::*;
    use crate::proto::packet::{Packet, PacketCodec};
    use crate::proto::response::tests::error_message;
    use crate::transport::Transport;

    const SDU: u32 = 8192;
    const USER_CANCEL: u32 = 1013;
    const STATUS_OK: [u8; 3] = [MSG_TYPE_STATUS, 0, 0];
    const TEST_LIMIT: Duration = Duration::from_secs(15);

    async fn within<T>(future: impl Future<Output = T>) -> T {
        tokio::time::timeout(TEST_LIMIT, future)
            .await
            .expect("scripted exchange did not finish in time")
    }

    struct FakeServer {
        stream: TcpStream,
        codec: PacketCodec,
        buffer: BytesMut,
    }

    impl FakeServer {
        async fn try_read_packet(&mut self) -> Option<Packet> {
            loop {
                if let Some(packet) = self.codec.decode(&mut self.buffer).unwrap() {
                    return Some(packet);
                }
                let read = self.stream.read_buf(&mut self.buffer).await.unwrap_or(0);
                if read == 0 {
                    return None;
                }
            }
        }

        async fn read_packet(&mut self) -> Packet {
            self.try_read_packet()
                .await
                .expect("client closed the connection")
        }

        async fn expect_closed_without_more_packets(&mut self) {
            let extra = self.try_read_packet().await;
            assert!(
                extra.is_none(),
                "client sent an unexpected packet: {extra:?}"
            );
        }

        async fn expect_marker(&mut self, marker_type: u8) {
            let packet = self.read_packet().await;
            assert_eq!(
                (packet.kind, packet.marker_type()),
                (PACKET_TYPE_MARKER, Some(marker_type))
            );
        }

        async fn send_marker(&mut self, marker_type: u8) {
            let mut out = BytesMut::new();
            self.codec.encode_marker(marker_type, &mut out);
            self.stream.write_all(&out).await.unwrap();
        }

        async fn send_data(&mut self, data_flags: u16, body: &[u8]) {
            let mut out = BytesMut::new();
            self.codec.encode_data(data_flags, body, &mut out);
            self.stream.write_all(&out).await.unwrap();
        }

        async fn send_control(&mut self, payload: &[u8]) {
            let mut out = BytesMut::new();
            self.codec.encode(PACKET_TYPE_CONTROL, 0, payload, &mut out);
            self.stream.write_all(&out).await.unwrap();
        }

        async fn send_cancel_error(&mut self) {
            let body = error_message(
                &Capabilities::new(),
                USER_CANCEL,
                "ORA-01013: user requested cancel",
                0,
                0,
            );
            self.send_data(0, &body).await;
        }
    }

    async fn pair_with(config: Config) -> (Connection, FakeServer) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = TcpStream::connect(address).await.unwrap();
        let (server, _) = listener.accept().await.unwrap();
        let mut transport = Transport::new(Stream::Tcp(client));
        transport.accept(SDU);
        let mut codec = PacketCodec::new();
        codec.accept(SDU);
        let target = Address {
            host: address.ip().to_string(),
            port: address.port(),
            protocol: Protocol::Tcp,
        };
        let connection =
            Connection::from_parts(transport, Capabilities::new(), Arc::new(config), target);
        let server = FakeServer {
            stream: server,
            codec,
            buffer: BytesMut::new(),
        };
        (connection, server)
    }

    async fn pair() -> (Connection, FakeServer) {
        pair_with(Config::new().recovery_timeout(Duration::from_secs(2))).await
    }

    async fn abandon_after_request(conn: &mut Connection, server: &mut FakeServer) {
        tokio::select! {
            result = conn.ping() => panic!("call finished without a response: {result:?}"),
            _ = server.read_packet() => {}
        }
        assert_eq!(conn.state(), ConnectionState::NeedsRecovery);
    }

    #[tokio::test]
    async fn should_completeResetHandshake_when_serverSendsBreak() {
        let (mut conn, mut server) = pair().await;
        let script = async {
            server.read_packet().await;
            server.send_marker(MARKER_TYPE_BREAK).await;
            server.expect_marker(MARKER_TYPE_RESET).await;
            server.send_marker(MARKER_TYPE_RESET).await;
            server.send_marker(MARKER_TYPE_RESET).await;
            server.send_cancel_error().await;
            server
        };

        let (result, mut server) = within(async { tokio::join!(conn.ping(), script) }).await;

        assert_eq!(result.unwrap_err().code(), Some("ORA-01013"));
        assert_eq!(conn.state(), ConnectionState::Ready);
        let next = async {
            server.read_packet().await;
            server.send_data(0, &STATUS_OK).await;
        };
        let (result, ()) = within(async { tokio::join!(conn.ping(), next) }).await;
        result.unwrap();
    }

    #[tokio::test]
    async fn should_notWaitForSecondReset_when_serverStartsWithResetMarker() {
        let (mut conn, mut server) = pair().await;
        let script = async {
            server.read_packet().await;
            server.send_marker(MARKER_TYPE_RESET).await;
            server.expect_marker(MARKER_TYPE_RESET).await;
            server.send_cancel_error().await;
        };

        let (result, ()) = within(async { tokio::join!(conn.ping(), script) }).await;

        assert_eq!(result.unwrap_err().code(), Some("ORA-01013"));
        assert_eq!(conn.state(), ConnectionState::Ready);
    }

    #[tokio::test]
    async fn should_disableOutOfBand_when_serverSendsResetOobControl() {
        let (mut conn, mut server) = pair().await;
        conn.caps.supports_oob = true;
        let script = async {
            server.read_packet().await;
            server
                .send_control(&CONTROL_TYPE_RESET_OOB.to_be_bytes())
                .await;
            server.send_data(0, &STATUS_OK).await;
        };

        let (result, ()) = within(async { tokio::join!(conn.ping(), script) }).await;

        result.unwrap();
        assert!(!conn.caps.supports_oob);
    }

    #[tokio::test]
    async fn should_closeAfterResponse_when_serverAnnouncesSessionShutdown() {
        let (mut conn, mut server) = pair().await;
        let script = async {
            server.read_packet().await;
            let mut payload = CONTROL_TYPE_INBAND_NOTIFICATION.to_be_bytes().to_vec();
            payload.extend_from_slice(&[0; super::CONTROL_ERROR_SKIP]);
            payload.extend_from_slice(&ERR_SESSION_SHUTDOWN.to_be_bytes());
            server.send_control(&payload).await;
            server.send_data(0, &STATUS_OK).await;
        };

        let (result, ()) = within(async { tokio::join!(conn.ping(), script) }).await;

        result.unwrap();
        assert_eq!(conn.state(), ConnectionState::Closed);
        assert_eq!(
            conn.ping().await.unwrap_err().kind(),
            ErrorKind::ConnectionLost
        );
    }

    #[tokio::test]
    async fn should_sendFlushAndKeepReading_when_serverAsksToFlushOutBinds() {
        let (mut conn, mut server) = pair().await;
        let script = async {
            server.read_packet().await;
            server.send_data(0, &[MSG_TYPE_FLUSH_OUT_BINDS]).await;
            let flush = server.read_packet().await;
            assert_eq!(flush.data_body().as_ref(), &[MSG_TYPE_FLUSH_OUT_BINDS]);
            server.send_data(0, &STATUS_OK).await;
        };

        let (result, ()) =
            within(async { tokio::join!(conn.call("begin null; end;", &[]), script) }).await;

        result.unwrap();
        assert_eq!(conn.state(), ConnectionState::Ready);
    }

    #[tokio::test]
    async fn should_closeConnection_when_serverSendsEndOfFile() {
        let (mut conn, mut server) = pair().await;
        let script = async {
            server.read_packet().await;
            server.send_data(DATA_FLAGS_EOF, &[]).await;
        };

        let (result, ()) = within(async { tokio::join!(conn.ping(), script) }).await;

        assert_eq!(result.unwrap_err().kind(), ErrorKind::ConnectionLost);
        assert_eq!(conn.state(), ConnectionState::Closed);
    }

    #[tokio::test]
    async fn should_closeConnection_when_inbandNotificationReportsFatalError() {
        let (mut conn, mut server) = pair().await;
        let script = async {
            server.read_packet().await;
            let mut payload = CONTROL_TYPE_INBAND_NOTIFICATION.to_be_bytes().to_vec();
            payload.extend_from_slice(&[0, 0, 0, 0]);
            payload.extend_from_slice(&2396u32.to_be_bytes());
            server.send_control(&payload).await;
        };

        let (result, ()) = within(async { tokio::join!(conn.ping(), script) }).await;

        assert_eq!(result.unwrap_err().kind(), ErrorKind::ConnectionLost);
        assert_eq!(conn.state(), ConnectionState::Closed);
    }

    #[tokio::test]
    async fn should_failWithProtocolError_when_messageExceedsConfiguredLimit() {
        let limit = 4096;
        let config = Config::new().max_message_size(limit).max_value_size(limit);
        let (mut conn, mut server) = pair_with(config).await;
        let script = async {
            server.read_packet().await;
            let mut body = vec![
                MSG_TYPE_WARNING,
                1,
                1,
                2,
                0xff,
                0xff,
                0,
                LONG_LENGTH_INDICATOR,
                4,
                0x7f,
                0xff,
                0xff,
                0xff,
            ];
            body.resize(3000, b'x');
            server.send_data(0, &body).await;
            server.send_data(0, &vec![b'x'; 3000]).await;
        };

        let (result, ()) = within(async { tokio::join!(conn.ping(), script) }).await;

        let error = result.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Protocol, "{error:?}");
        assert!(error.to_string().contains("configured maximum"), "{error}");
        assert_eq!(conn.state(), ConnectionState::Closed);
    }

    #[tokio::test]
    async fn should_breakAndReset_when_abandonedCallKeepsServerBusy() {
        let (mut conn, mut server) = pair().await;
        within(abandon_after_request(&mut conn, &mut server)).await;
        let script = async {
            server.expect_marker(MARKER_TYPE_INTERRUPT).await;
            server.send_marker(MARKER_TYPE_BREAK).await;
            server.expect_marker(MARKER_TYPE_RESET).await;
            server.send_marker(MARKER_TYPE_RESET).await;
            server.send_cancel_error().await;
        };

        let (result, ()) = within(async { tokio::join!(conn.recover(), script) }).await;

        result.unwrap();
        assert_eq!(conn.state(), ConnectionState::Ready);
    }

    #[tokio::test]
    async fn should_drainWithoutBreak_when_abandonedResponseAlreadyArrived() {
        let (mut conn, mut server) = pair().await;
        within(abandon_after_request(&mut conn, &mut server)).await;
        server.send_data(0, &STATUS_OK).await;

        within(conn.recover()).await.unwrap();

        assert_eq!(conn.state(), ConnectionState::Ready);
        drop(conn);
        within(server.expect_closed_without_more_packets()).await;
    }

    #[tokio::test]
    async fn should_awaitBreakAcknowledgement_when_responseCompletesAfterBreak() {
        let (mut conn, mut server) = pair().await;
        within(abandon_after_request(&mut conn, &mut server)).await;
        let script = async {
            server.expect_marker(MARKER_TYPE_INTERRUPT).await;
            server.send_data(0, &STATUS_OK).await;
            server.send_marker(MARKER_TYPE_RESET).await;
            server.expect_marker(MARKER_TYPE_RESET).await;
            server.send_cancel_error().await;
            server
        };

        let (result, mut server) = within(async { tokio::join!(conn.recover(), script) }).await;

        result.unwrap();
        assert_eq!(conn.state(), ConnectionState::Ready);
        let next = async {
            server.read_packet().await;
            server.send_data(0, &STATUS_OK).await;
        };
        let (result, ()) = within(async { tokio::join!(conn.ping(), next) }).await;
        result.unwrap();
    }

    #[tokio::test]
    async fn should_readWholeAcknowledgement_when_itSpansSeveralPackets() {
        let (mut conn, mut server) = pair().await;
        within(abandon_after_request(&mut conn, &mut server)).await;
        let script = async {
            server.expect_marker(MARKER_TYPE_INTERRUPT).await;
            server.send_data(0, &STATUS_OK).await;
            server.send_marker(MARKER_TYPE_RESET).await;
            server.expect_marker(MARKER_TYPE_RESET).await;
            let body = error_message(
                &Capabilities::new(),
                USER_CANCEL,
                "ORA-01013: user requested cancel",
                0,
                0,
            );
            let (first, second) = body.split_at(body.len() / 2);
            server.send_data(0, first).await;
            server.send_data(0, second).await;
            server
        };

        let (result, mut server) = within(async { tokio::join!(conn.recover(), script) }).await;

        result.unwrap();
        let next = async {
            server.read_packet().await;
            server.send_data(0, &STATUS_OK).await;
        };
        let (result, ()) = within(async { tokio::join!(conn.ping(), next) }).await;
        result.unwrap();
        assert_eq!(conn.state(), ConnectionState::Ready);
    }

    #[tokio::test]
    async fn should_finishResetBeforeBreaking_when_graceEndsDuringReset() {
        let (mut conn, mut server) = pair().await;
        within(abandon_after_request(&mut conn, &mut server)).await;
        let script = async {
            server.send_marker(MARKER_TYPE_BREAK).await;
            server.expect_marker(MARKER_TYPE_RESET).await;
            tokio::time::sleep(super::DRAIN_GRACE * 3).await;
            server.send_marker(MARKER_TYPE_RESET).await;
            server.send_cancel_error().await;
            server
        };

        let (result, mut server) = within(async { tokio::join!(conn.recover(), script) }).await;

        result.unwrap();
        let next = async {
            let packet = server.read_packet().await;
            assert_eq!(
                packet.kind, PACKET_TYPE_DATA,
                "client sent a marker out of order"
            );
            server.send_data(0, &STATUS_OK).await;
        };
        let (result, ()) = within(async { tokio::join!(conn.ping(), next) }).await;
        result.unwrap();
    }

    #[tokio::test]
    async fn should_closeConnection_when_breakIsNeverAnswered() {
        let (mut conn, mut server) = pair().await;
        within(abandon_after_request(&mut conn, &mut server)).await;
        let script = async {
            server.expect_marker(MARKER_TYPE_INTERRUPT).await;
            server
        };

        let (result, _server) = within(async { tokio::join!(conn.recover(), script) }).await;

        assert_eq!(result.unwrap_err().kind(), ErrorKind::ConnectionLost);
        assert_eq!(conn.state(), ConnectionState::Closed);
    }

    #[tokio::test]
    async fn should_discardRequest_when_futureDroppedBeforeWriting() {
        let (mut conn, mut server) = pair().await;
        let future = conn.ping();
        drop(future);
        let script = async {
            let request = server.read_packet().await;
            server.send_data(0, &STATUS_OK).await;
            request
        };

        let (result, request) = within(async { tokio::join!(conn.ping(), script) }).await;

        result.unwrap();
        assert_eq!(request.kind, PACKET_TYPE_DATA);
        drop(conn);
        within(server.expect_closed_without_more_packets()).await;
    }
}
