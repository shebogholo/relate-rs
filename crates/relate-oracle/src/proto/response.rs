use relate_common::Error;

use super::buffer::{DecodeError, Decoded, Reader, invalid};
use super::capabilities::Capabilities;
use super::constants::*;
use crate::types::{RowidParts, encode_rowid};

const ERROR_FLAGS_COMPILATION_WARNING: u8 = 0x20;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchError {
    pub code: u32,
    pub offset: u32,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErrorInfo {
    pub number: u32,
    pub message: Option<String>,
    pub cursor_id: u16,
    pub position: u16,
    pub row_count: u64,
    pub call_status: u32,
    pub rowid: Option<String>,
    pub batch_errors: Vec<BatchError>,
    pub has_compilation_warning: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub number: u16,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionChanges {
    pub current_schema: Option<String>,
    pub edition: Option<String>,
    pub session_id: Option<u32>,
    pub serial_num: Option<u16>,
}

pub trait Handler {
    fn handle(
        &mut self,
        message_type: u8,
        reader: &mut Reader<'_>,
        caps: &Capabilities,
    ) -> Decoded<Handled>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handled {
    Continue,
    EndOfResponse,
    NotHandled,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub error: Option<ErrorInfo>,
    pub call_status: Option<u32>,
    pub warning: Option<Warning>,
    pub session: SessionChanges,
    pub is_done: bool,
    pub resume_at: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub consumed: usize,
    pub is_done: bool,
}

pub fn feed<H: Handler>(
    handler: &mut H,
    outcome: &mut Outcome,
    data: &[u8],
    caps: &Capabilities,
) -> Result<Progress, Error> {
    let mut consumed = 0;
    while !outcome.is_done {
        let rest = data.get(consumed..).unwrap_or_default();
        if rest.is_empty() || rest.len() < outcome.resume_at {
            break;
        }
        let mut reader = Reader::with_max_value_size(rest, caps.max_value_size);
        match next_message(handler, outcome, &mut reader, caps) {
            Ok(()) => {
                consumed += reader.position();
                outcome.resume_at = 0;
            }
            Err(DecodeError::Incomplete) => {
                outcome.resume_at = reader.needed().max(rest.len() + 1);
                break;
            }
            Err(DecodeError::Invalid(error)) => return Err(error),
        }
    }
    Ok(Progress {
        consumed,
        is_done: outcome.is_done,
    })
}

fn next_message<H: Handler>(
    handler: &mut H,
    outcome: &mut Outcome,
    reader: &mut Reader<'_>,
    caps: &Capabilities,
) -> Decoded<()> {
    let message_type = reader.u8()?;
    match handler.handle(message_type, reader, caps)? {
        Handled::Continue => return Ok(()),
        Handled::EndOfResponse => {
            outcome.is_done = true;
            return Ok(());
        }
        Handled::NotHandled => {}
    }
    match message_type {
        MSG_TYPE_ERROR => {
            let info = parse_error_info(reader, caps)?;
            outcome.call_status = Some(info.call_status);
            outcome.error = Some(info);
            outcome.is_done |= !caps.supports_end_of_response;
        }
        MSG_TYPE_STATUS => {
            let call_status = reader.ub4()?;
            let _sequence = reader.ub2()?;
            outcome.call_status = Some(call_status);
            outcome.is_done |= !caps.supports_end_of_response;
        }
        MSG_TYPE_WARNING => {
            if let Some(warning) = parse_warning(reader)? {
                outcome.warning = Some(warning);
            }
        }
        MSG_TYPE_SERVER_SIDE_PIGGYBACK => {
            let changes = parse_server_piggyback(reader)?;
            merge_session(&mut outcome.session, changes);
        }
        MSG_TYPE_END_OF_RESPONSE => outcome.is_done = true,
        MSG_TYPE_TOKEN => {
            let _token = reader.ub8()?;
        }
        MSG_TYPE_RENEGOTIATE => {
            return invalid("server requested protocol renegotiation, which is not supported");
        }
        other => {
            return invalid(format!("server sent unexpected message type {other}"));
        }
    }
    Ok(())
}

fn merge_session(target: &mut SessionChanges, changes: SessionChanges) {
    if changes.current_schema.is_some() {
        target.current_schema = changes.current_schema;
    }
    if changes.edition.is_some() {
        target.edition = changes.edition;
    }
    if changes.session_id.is_some() {
        target.session_id = changes.session_id;
        target.serial_num = changes.serial_num;
    }
}

pub fn parse_rowid(reader: &mut Reader<'_>) -> Decoded<RowidParts> {
    let rba = reader.ub4()?;
    let partition_id = reader.ub2()?;
    let _ = reader.ub1()?;
    let block_num = reader.ub4()?;
    let slot_num = reader.ub2()?;
    Ok(RowidParts {
        rba,
        partition_id,
        block_num,
        slot_num,
    })
}

pub fn parse_error_info(reader: &mut Reader<'_>, caps: &Capabilities) -> Decoded<ErrorInfo> {
    let call_status = reader.ub4()?;
    let _end_to_end_sequence = reader.ub2()?;
    let _current_row = reader.ub4()?;
    let _error_number = reader.ub2()?;
    let _array_element_error = reader.ub2()?;
    let _array_element_error_2 = reader.ub2()?;
    let cursor_id = reader.ub2()?;
    let position = reader.sb2()?;
    reader.skip(5)?;
    let flags = reader.u8()?;
    let rowid = encode_rowid(&parse_rowid(reader)?);
    let _os_error = reader.ub4()?;
    let _statement_number = reader.u8()?;
    let _call_number = reader.u8()?;
    let _padding = reader.ub2()?;
    let _success_iterations = reader.ub4()?;
    reader.skip_bytes_with_length()?;
    let mut batch_errors = parse_batch_codes(reader)?;
    parse_batch_offsets(reader, &mut batch_errors)?;
    parse_batch_messages(reader, &mut batch_errors)?;
    let number = reader.ub4()?;
    let row_count = reader.ub8()?;
    if caps.has_field_version(CCAP_FIELD_VERSION_20_1) {
        let _sql_type = reader.ub4()?;
        let _server_checksum = reader.ub4()?;
    }
    let message = if number != 0 {
        reader.str()?.map(|text| text.trim_end().to_owned())
    } else {
        None
    };
    Ok(ErrorInfo {
        number,
        message,
        cursor_id,
        position: if position > 0 { position as u16 } else { 0 },
        row_count,
        call_status,
        rowid,
        batch_errors,
        has_compilation_warning: flags & ERROR_FLAGS_COMPILATION_WARNING != 0,
    })
}

fn parse_batch_codes(reader: &mut Reader<'_>) -> Decoded<Vec<BatchError>> {
    let count = reader.ub2()?;
    if count == 0 {
        return Ok(Vec::new());
    }
    let first = reader.u8()?;
    let mut errors = Vec::with_capacity(usize::from(count).min(reader.remaining()));
    for _ in 0..count {
        if first == LONG_LENGTH_INDICATOR {
            let _chunk_len = reader.ub4()?;
        }
        errors.push(BatchError {
            code: u32::from(reader.ub2()?),
            ..BatchError::default()
        });
    }
    if first == LONG_LENGTH_INDICATOR {
        reader.skip(1)?;
    }
    Ok(errors)
}

fn parse_batch_offsets(reader: &mut Reader<'_>, errors: &mut [BatchError]) -> Decoded<()> {
    let count = reader.ub4()?;
    if count == 0 {
        return Ok(());
    }
    if count > MAX_BATCH_ERRORS {
        return invalid(format!(
            "server reported {count} batch error offsets, more than {MAX_BATCH_ERRORS}"
        ));
    }
    let first = reader.u8()?;
    for index in 0..count as usize {
        if first == LONG_LENGTH_INDICATOR {
            let _chunk_len = reader.ub4()?;
        }
        let offset = reader.ub4()?;
        if let Some(error) = errors.get_mut(index) {
            error.offset = offset;
        }
    }
    if first == LONG_LENGTH_INDICATOR {
        reader.skip(1)?;
    }
    Ok(())
}

fn parse_batch_messages(reader: &mut Reader<'_>, errors: &mut [BatchError]) -> Decoded<()> {
    let count = reader.ub2()?;
    if count == 0 {
        return Ok(());
    }
    reader.skip(1)?;
    for index in 0..usize::from(count) {
        let _chunk_len = reader.ub2()?;
        let message = reader.str()?.unwrap_or_default();
        if let Some(error) = errors.get_mut(index) {
            error.message = message.trim_end().to_owned();
        }
        reader.skip(2)?;
    }
    Ok(())
}

fn parse_warning(reader: &mut Reader<'_>) -> Decoded<Option<Warning>> {
    let number = reader.ub2()?;
    let len = reader.ub2()?;
    let _flags = reader.ub2()?;
    if number == 0 || len == 0 {
        return Ok(None);
    }
    let message = reader.str()?.unwrap_or_default();
    Ok(Some(Warning {
        number,
        message: message.trim_end().to_owned(),
    }))
}

pub fn parse_keyword_value_pairs(reader: &mut Reader<'_>, count: u16) -> Decoded<SessionChanges> {
    if count > MAX_KEY_VALUE_PAIRS {
        return invalid(format!(
            "server sent {count} keyword/value pairs, more than {MAX_KEY_VALUE_PAIRS}"
        ));
    }
    let mut changes = SessionChanges::default();
    for _ in 0..count {
        let text = match reader.ub2()? {
            0 => None,
            _ => reader.str()?,
        };
        if reader.ub2()? > 0 {
            reader.skip_bytes()?;
        }
        match reader.ub2()? {
            KEYWORD_NUM_CURRENT_SCHEMA => changes.current_schema = text,
            KEYWORD_NUM_EDITION => changes.edition = text,
            _ => {}
        }
    }
    Ok(changes)
}

fn parse_server_piggyback(reader: &mut Reader<'_>) -> Decoded<SessionChanges> {
    let opcode = reader.u8()?;
    match opcode {
        SERVER_PIGGYBACK_LTXID => reader
            .skip_bytes_with_length()
            .map(|()| SessionChanges::default()),
        SERVER_PIGGYBACK_QUERY_CACHE_INVALIDATION | SERVER_PIGGYBACK_TRACE_EVENT => {
            Ok(SessionChanges::default())
        }
        SERVER_PIGGYBACK_OS_PID_MTS => {
            let _len = reader.ub2()?;
            reader.skip_bytes()?;
            Ok(SessionChanges::default())
        }
        SERVER_PIGGYBACK_SYNC => {
            let _types = reader.ub2()?;
            let _types_len = reader.u8()?;
            let count = reader.ub2()?;
            let _len = reader.u8()?;
            let changes = parse_keyword_value_pairs(reader, count)?;
            let _flags = reader.ub4()?;
            Ok(changes)
        }
        SERVER_PIGGYBACK_EXT_SYNC => {
            let _types = reader.ub2()?;
            let _types_len = reader.u8()?;
            Ok(SessionChanges::default())
        }
        SERVER_PIGGYBACK_AC_REPLAY_CONTEXT => {
            let _types = reader.ub2()?;
            let _types_len = reader.u8()?;
            let _flags = reader.ub4()?;
            let _error = reader.ub4()?;
            let _queue = reader.u8()?;
            reader.skip_bytes_with_length()?;
            Ok(SessionChanges::default())
        }
        SERVER_PIGGYBACK_SESS_RET => parse_session_return(reader),
        SERVER_PIGGYBACK_SESS_SIGNATURE => {
            let _types = reader.ub2()?;
            let _types_len = reader.u8()?;
            let _flags = reader.ub8()?;
            let _client = reader.ub8()?;
            let _server = reader.ub8()?;
            Ok(SessionChanges::default())
        }
        other => invalid(format!("server sent unknown piggyback operation {other}")),
    }
}

fn parse_session_return(reader: &mut Reader<'_>) -> Decoded<SessionChanges> {
    let _types = reader.ub2()?;
    let _types_len = reader.u8()?;
    let count = reader.ub2()?;
    if count > MAX_KEY_VALUE_PAIRS {
        return invalid("server sent too many session return values");
    }
    if count > 0 {
        let _len = reader.u8()?;
        for _ in 0..count {
            if reader.ub2()? > 0 {
                reader.skip_bytes()?;
            }
            if reader.ub2()? > 0 {
                reader.skip_bytes()?;
            }
            let _flags = reader.ub2()?;
        }
    }
    let _flags = reader.ub4()?;
    let session_id = reader.ub4()?;
    let serial_num = reader.ub2()?;
    Ok(SessionChanges {
        session_id: Some(session_id),
        serial_num: Some(serial_num),
        ..SessionChanges::default()
    })
}

#[derive(Debug, Default)]
pub struct NoMessages;

impl Handler for NoMessages {
    fn handle(
        &mut self,
        _message_type: u8,
        _reader: &mut Reader<'_>,
        _caps: &Capabilities,
    ) -> Decoded<Handled> {
        Ok(Handled::NotHandled)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::proto::buffer::Writer;

    pub fn error_message(
        caps: &Capabilities,
        number: u32,
        message: &str,
        cursor_id: u16,
        row_count: u64,
    ) -> Vec<u8> {
        let mut writer = Writer::new();
        writer.u8(MSG_TYPE_ERROR);
        writer.ub4(0);
        writer.ub2(0);
        writer.ub4(0);
        writer.ub2(0);
        writer.ub2(0);
        writer.ub2(0);
        writer.ub2(cursor_id);
        writer.ub2(0);
        writer.raw(&[0; 6]);
        writer.ub4(0);
        writer.ub2(0);
        writer.u8(0);
        writer.ub4(0);
        writer.ub2(0);
        writer.ub4(0);
        writer.u8(0);
        writer.u8(0);
        writer.ub2(0);
        writer.ub4(0);
        writer.ub4(0);
        writer.ub2(0);
        writer.ub4(0);
        writer.ub2(0);
        writer.ub4(number);
        writer.ub8(row_count);
        if caps.has_field_version(CCAP_FIELD_VERSION_20_1) {
            writer.ub4(0);
            writer.ub4(0);
        }
        if number != 0 {
            writer.bytes_with_length(message.as_bytes());
        }
        writer.into_inner().to_vec()
    }

    #[test]
    fn should_reportOracleError_when_errorMessageParsed() {
        let caps = Capabilities::new();
        let data = error_message(
            &caps,
            942,
            "ORA-00942: table or view does not exist\n",
            7,
            0,
        );
        let mut outcome = Outcome::default();

        let progress = feed(&mut NoMessages, &mut outcome, &data, &caps).unwrap();

        assert!(progress.is_done);
        assert_eq!(progress.consumed, data.len());
        let error = outcome.error.unwrap();
        assert_eq!(error.number, 942);
        assert_eq!(error.cursor_id, 7);
        assert_eq!(
            error.message.as_deref(),
            Some("ORA-00942: table or view does not exist")
        );
    }

    #[test]
    fn should_waitForMoreData_when_messageSplitAcrossPackets() {
        let caps = Capabilities::new();
        let data = error_message(&caps, 1, "ORA-00001: unique constraint violated", 0, 0);
        let mut outcome = Outcome::default();
        let split = data.len() / 2;

        let first = feed(&mut NoMessages, &mut outcome, &data[..split], &caps).unwrap();
        let second = feed(&mut NoMessages, &mut outcome, &data, &caps).unwrap();

        assert_eq!(
            first,
            Progress {
                consumed: 0,
                is_done: false
            }
        );
        assert!(second.is_done);
        assert_eq!(outcome.error.unwrap().number, 1);
    }

    #[test]
    fn should_continueAfterError_when_endOfResponseSupported() {
        let mut caps = Capabilities::new();
        caps.supports_end_of_response = true;
        let mut data = error_message(&caps, 0, "", 3, 5);
        data.push(MSG_TYPE_END_OF_RESPONSE);
        let mut outcome = Outcome::default();

        let progress = feed(&mut NoMessages, &mut outcome, &data, &caps).unwrap();

        assert!(progress.is_done);
        assert_eq!(outcome.error.unwrap().row_count, 5);
    }

    #[test]
    fn should_failParse_when_messageTypeUnknown() {
        let caps = Capabilities::new();
        let mut outcome = Outcome::default();

        let result = feed(&mut NoMessages, &mut outcome, &[200], &caps);

        assert!(result.is_err());
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_feedingArbitraryBytes(data: Vec<u8>, eor: bool) {
            let mut caps = Capabilities::new();
            caps.supports_end_of_response = eor;
            let mut outcome = Outcome::default();
            let _ = feed(&mut NoMessages, &mut outcome, &data, &caps);
        }
    }
}
