use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use relate_common::{Error, ErrorKind};

use crate::connection::Connection;
use crate::proto::cursor::{CursorStamp, decode_handle, encode_handle};
use crate::types::RefCursor;

static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_connection_id() -> u64 {
    NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed)
}

impl Connection {
    pub(crate) fn issue_cursor_stamp(&mut self, cursor_id: u32) -> CursorStamp {
        self.next_cursor_token += 1;
        let token = self.next_cursor_token;
        self.live_cursors.insert(cursor_id, token);
        CursorStamp {
            owner: self.connection_id,
            generation: self.session_generation,
            token,
        }
    }

    pub(crate) fn stamp_cursor_value(&mut self, raw: &Bytes) -> Result<Bytes, Error> {
        let mut handle = decode_handle(raw)?;
        handle.stamp = self.issue_cursor_stamp(u32::from(handle.cursor_id));
        Ok(encode_handle(&handle))
    }

    pub(crate) fn claim_cursor(&mut self, cursor: &RefCursor) -> Result<(), Error> {
        let stamp = cursor.stamp();
        let refuse = |message: &str| {
            Err(Error::new(ErrorKind::Other, message.to_owned())
                .with_connection_usable(true)
                .with_reached_server(false))
        };
        if stamp.owner != self.connection_id {
            return refuse("this REF CURSOR belongs to a different connection");
        }
        if stamp.generation != self.session_generation {
            return refuse("this REF CURSOR belongs to a server session that was released");
        }
        match self.live_cursors.get(&cursor.cursor_id()) {
            Some(token) if *token == stamp.token => {
                self.live_cursors.remove(&cursor.cursor_id());
                Ok(())
            }
            _ => {
                refuse("this REF CURSOR was already fetched or closed, or the server reused its id")
            }
        }
    }

    pub(crate) fn queue_cursor_close(&mut self, cursor_id: u32) {
        if cursor_id == 0
            || self.is_closed
            || self.cache.owns_cursor(cursor_id)
            || self.cursors_to_close.contains(&cursor_id)
        {
            return;
        }
        self.cursors_to_close.push(cursor_id);
    }

    pub(crate) fn start_new_session_generation(&mut self) {
        self.session_generation += 1;
        self.live_cursors.clear();
    }
}
