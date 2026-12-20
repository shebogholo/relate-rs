use bytes::{Buf, BytesMut};
use relate_common::{Error, ErrorKind, Stream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::proto::packet::{Packet, PacketCodec};

const READ_CHUNK: usize = 16 * 1024;
#[cfg(feature = "oob")]
const URGENT_BREAK_BYTE: u8 = b'!';

#[derive(Debug)]
pub(crate) struct Transport {
    stream: Stream,
    codec: PacketCodec,
    read_buf: BytesMut,
    write_buf: BytesMut,
    has_sent_request_bytes: bool,
}

impl Transport {
    pub fn new(stream: Stream) -> Self {
        Self {
            stream,
            codec: PacketCodec::new(),
            read_buf: BytesMut::with_capacity(READ_CHUNK),
            write_buf: BytesMut::new(),
            has_sent_request_bytes: false,
        }
    }

    pub fn codec(&self) -> &PacketCodec {
        &self.codec
    }

    pub fn accept(&mut self, sdu: u32) {
        self.codec.accept(sdu);
    }

    pub fn replace_stream(&mut self, stream: Stream) {
        self.stream = stream;
        self.read_buf.clear();
        self.write_buf.clear();
        self.has_sent_request_bytes = false;
    }

    pub fn queue_data(&mut self, body: &[u8]) {
        self.codec.encode_data(0, body, &mut self.write_buf);
    }

    pub fn queue_marker(&mut self, marker_type: u8) {
        self.codec.encode_marker(marker_type, &mut self.write_buf);
    }

    pub fn queue_raw(&mut self, bytes: &[u8]) {
        self.write_buf.extend_from_slice(bytes);
    }

    pub fn begin_request(&mut self) {
        self.has_sent_request_bytes = false;
    }

    pub fn has_sent_request_bytes(&self) -> bool {
        self.has_sent_request_bytes
    }

    pub fn discard_unsent(&mut self) {
        self.write_buf.clear();
    }

    pub async fn flush(&mut self) -> Result<(), Error> {
        while !self.write_buf.is_empty() {
            let written = self
                .stream
                .write(&self.write_buf)
                .await
                .map_err(Error::connection_lost)?;
            if written == 0 {
                return Err(Error::new(
                    ErrorKind::ConnectionLost,
                    "server closed the connection while a request was being written",
                ));
            }
            self.has_sent_request_bytes = true;
            self.write_buf.advance(written);
        }
        self.stream.flush().await.map_err(Error::connection_lost)
    }

    pub async fn read_packet(&mut self) -> Result<Packet, Error> {
        loop {
            if let Some(packet) = self.codec.decode(&mut self.read_buf)? {
                return Ok(packet);
            }
            self.read_buf.reserve(READ_CHUNK);
            let read = self
                .stream
                .read_buf(&mut self.read_buf)
                .await
                .map_err(Error::connection_lost)?;
            if read == 0 {
                return Err(Error::new(
                    ErrorKind::ConnectionLost,
                    "server closed the connection",
                ));
            }
        }
    }

    pub fn can_send_urgent(&self) -> bool {
        cfg!(feature = "oob") && matches!(self.stream, Stream::Tcp(_))
    }

    #[cfg(feature = "oob")]
    pub fn send_urgent_break(&mut self) -> Result<(), Error> {
        match &self.stream {
            Stream::Tcp(tcp) => socket2::SockRef::from(tcp)
                .send_out_of_band(&[URGENT_BREAK_BYTE])
                .map(|_| ())
                .map_err(Error::connection_lost),
            _ => Err(Error::new(
                ErrorKind::Unsupported,
                "out-of-band breaks need a plain TCP connection",
            )),
        }
    }

    #[cfg(not(feature = "oob"))]
    pub fn send_urgent_break(&mut self) -> Result<(), Error> {
        Err(Error::new(
            ErrorKind::Unsupported,
            "out-of-band breaks need the oob feature",
        ))
    }

    pub async fn shutdown(&mut self) {
        if let Err(error) = self.stream.shutdown().await {
            tracing::debug!(%error, "socket shutdown after close failed");
        }
    }
}
