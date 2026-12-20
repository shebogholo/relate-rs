use relate_common::{ConnectionState, Error, PoolableConnection};

use crate::config::{Config, SessionReset};
use crate::connection::Connection;

impl PoolableConnection for Connection {
    type Config = Config;

    async fn connect(config: &Self::Config) -> Result<Self, Error> {
        let purity = config.effective_purity(true);
        Connection::connect(config.clone().purity(purity)).await
    }

    fn state(&self) -> ConnectionState {
        Connection::state(self)
    }

    fn is_in_transaction(&self) -> bool {
        Connection::is_in_transaction(self)
    }

    async fn recover(&mut self) -> Result<(), Error> {
        Connection::recover(self).await
    }

    async fn ping(&mut self) -> Result<(), Error> {
        Connection::ping(self).await
    }

    async fn reset(&mut self) -> Result<(), Error> {
        Connection::reset_session(self).await
    }

    async fn close(self) {
        Connection::close(self).await;
    }
}

const STANDARD_RESET_BLOCK: &str = "begin \
rollback; \
dbms_session.modify_package_state(dbms_session.reinitialize); \
for item in (select distinct namespace from session_context) loop dbms_session.clear_all_context(item.namespace); end loop; \
dbms_session.clear_identifier; \
dbms_application_info.set_module(null, null); \
dbms_application_info.set_client_info(null); \
execute immediate 'alter session set current_schema = ' || dbms_assert.enquote_name(sys_context('userenv', 'session_user'), false); \
execute immediate 'alter session set time_zone = ' || dbms_assert.enquote_literal(:1); \
end;";

impl Connection {
    pub async fn reset_session(&mut self) -> Result<(), Error> {
        Connection::recover(self).await?;
        match self.config.session_reset {
            SessionReset::None => {
                if self.is_in_transaction {
                    Connection::rollback(self).await?;
                }
            }
            SessionReset::Standard => {
                let time_zone = self.config.time_zone.clone();
                self.call(STANDARD_RESET_BLOCK, &[&time_zone]).await?;
            }
        }
        if self.config.is_drcp() {
            self.release_drcp_session().await?;
        }
        Ok(())
    }
}

impl Connection {
    async fn release_drcp_session(&mut self) -> Result<(), Error> {
        if self.is_in_transaction {
            return Err(relate_common::Error::new(
                relate_common::ErrorKind::Other,
                "refusing to release a DRCP session with an open transaction",
            ));
        }
        let mut closes = self.take_cursor_closes();
        closes.extend(self.cache.drain_cursors());
        closes.sort_unstable();
        closes.dedup();
        self.unconfirmed_closes.clear();
        self.cursors_to_close.clear();
        self.start_new_session_generation();
        let mut body = crate::proto::buffer::Writer::new();
        crate::proto::messages::close_cursors_piggyback(
            &mut body,
            &self.caps,
            &mut self.sequence,
            &closes,
        );
        let release = crate::proto::messages::session_release(&self.caps, &mut self.sequence);
        body.raw(&release.into_inner());
        self.transport.begin_request();
        self.transport.queue_data(&body.into_inner());
        self.is_closed = true;
        let sent = self.transport.flush().await;
        if let Err(error) = sent {
            self.is_closed = false;
            self.mark_closed("DRCP session release could not be sent");
            return Err(error);
        }
        self.is_closed = false;
        tracing::debug!("released the DRCP session back to the server pool");
        Ok(())
    }
}
