use std::collections::HashMap;

use super::buffer::{Decoded, Reader, Writer, invalid};
use super::capabilities::Capabilities;
use super::constants::*;
use super::data_types::DATA_TYPES;
use super::response::{Handled, Handler};

const PROTOCOL_ELEMENT_SIZE: usize = 5;
const FDO_MIN_LEN: usize = 7;
const FDO_LEN_A: usize = 5;
const FDO_LEN_B: usize = 6;
const FDO_BASE: usize = 6;
const FDO_NCHARSET_HIGH: usize = 3;
const FDO_NCHARSET_LOW: usize = 4;
const AUTH_PHASE_ONE_PAIRS: u32 = 5;
const AUTH_PHASE_TWO_BASE_PAIRS: u32 = 6;
const KEY_VALUE_FLAG_SPECIAL: u32 = 1;
const POINTER_PRESENT: u8 = 1;
const POINTER_ABSENT: u8 = 0;
const MAX_SESSION_PAIRS: u16 = 256;

#[derive(Debug, Clone, Default)]
pub struct Sequence(u8);

impl Sequence {
    pub fn advance(&mut self) -> u8 {
        self.0 = self.0.wrapping_add(1);
        if self.0 == 0 {
            self.0 = 1;
        }
        self.0
    }
}

pub fn function_header(
    writer: &mut Writer,
    caps: &Capabilities,
    sequence: &mut Sequence,
    function: u8,
) {
    write_call_header(writer, caps, sequence, MSG_TYPE_FUNCTION, function);
}

fn write_call_header(
    writer: &mut Writer,
    caps: &Capabilities,
    sequence: &mut Sequence,
    kind: u8,
    function: u8,
) {
    writer.u8(kind);
    writer.u8(function);
    writer.u8(sequence.advance());
    if caps.has_field_version(CCAP_FIELD_VERSION_23_1_EXT_1) {
        writer.ub8(0);
    }
}

pub fn close_cursors_piggyback(
    writer: &mut Writer,
    caps: &Capabilities,
    sequence: &mut Sequence,
    cursor_ids: &[u32],
) {
    if cursor_ids.is_empty() {
        return;
    }
    write_call_header(
        writer,
        caps,
        sequence,
        MSG_TYPE_PIGGYBACK,
        FUNC_CLOSE_CURSORS,
    );
    writer.u8(POINTER_PRESENT);
    writer.ub4(cursor_ids.len() as u32);
    for cursor_id in cursor_ids {
        writer.ub4(*cursor_id);
    }
}

pub fn simple_call(
    caps: &Capabilities,
    sequence: &mut Sequence,
    function: u8,
    cursors_to_close: &[u32],
) -> Writer {
    let mut writer = Writer::new();
    close_cursors_piggyback(&mut writer, caps, sequence, cursors_to_close);
    function_header(&mut writer, caps, sequence, function);
    writer
}

pub fn protocol_request() -> Writer {
    let mut writer = Writer::new();
    writer.u8(MSG_TYPE_PROTOCOL);
    writer.u8(PROTOCOL_MESSAGE_VERSION);
    writer.u8(PROTOCOL_ARRAY_TERMINATOR);
    writer.raw(DRIVER_NAME.as_bytes());
    writer.u8(0);
    writer
}

pub fn data_types_request(caps: &Capabilities) -> Writer {
    let mut writer = Writer::new();
    writer.u8(MSG_TYPE_DATA_TYPES);
    writer.u16_le(CHARSET_ID_AL32UTF8);
    writer.u16_le(CHARSET_ID_AL32UTF8);
    writer.u8(ENCODING_MULTI_BYTE | ENCODING_CONV_LENGTH);
    writer.bytes_with_length(&caps.compile_caps);
    writer.bytes_with_length(&caps.runtime_caps);
    for [data_type, conversion, representation] in DATA_TYPES {
        writer.u16_be(*data_type);
        writer.u16_be(*conversion);
        writer.u16_be(*representation);
        writer.u16_be(0);
    }
    writer.u16_be(0);
    writer
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProtocolInfo {
    pub server_version: u8,
    pub banner: String,
    pub charset_id: u16,
    pub ncharset_id: u16,
    pub compile_caps: Vec<u8>,
    pub runtime_caps: Vec<u8>,
}

#[derive(Debug, Default)]
pub struct ProtocolHandler {
    pub info: Option<ProtocolInfo>,
}

impl Handler for ProtocolHandler {
    fn handle(
        &mut self,
        message_type: u8,
        reader: &mut Reader<'_>,
        _caps: &Capabilities,
    ) -> Decoded<Handled> {
        if message_type != MSG_TYPE_PROTOCOL {
            return Ok(Handled::NotHandled);
        }
        self.info = Some(parse_protocol_info(reader)?);
        Ok(Handled::EndOfResponse)
    }
}

fn parse_protocol_info(reader: &mut Reader<'_>) -> Decoded<ProtocolInfo> {
    let server_version = reader.u8()?;
    let _zero = reader.u8()?;
    let banner = String::from_utf8_lossy(reader.null_terminated()?).into_owned();
    let charset_id = reader.u16_le()?;
    let _server_flags = reader.u8()?;
    let elements = reader.u16_le()?;
    reader.skip(usize::from(elements) * PROTOCOL_ELEMENT_SIZE)?;
    let fdo_len = usize::from(reader.u16_be()?);
    let fdo = reader.raw(fdo_len)?;
    let ncharset_id = fdo_ncharset(fdo)?;
    let compile_caps = reader.bytes()?.unwrap_or_default();
    let runtime_caps = reader.bytes()?.unwrap_or_default();
    Ok(ProtocolInfo {
        server_version,
        banner,
        charset_id,
        ncharset_id,
        compile_caps,
        runtime_caps,
    })
}

fn fdo_ncharset(fdo: &[u8]) -> Decoded<u16> {
    if fdo.len() < FDO_MIN_LEN {
        return invalid("protocol negotiation data is too short");
    }
    let byte = |index: usize| fdo.get(index).copied().map(usize::from);
    let base = match (byte(FDO_LEN_A), byte(FDO_LEN_B)) {
        (Some(a), Some(b)) => FDO_BASE + a + b,
        _ => return invalid("protocol negotiation data is too short"),
    };
    match (
        byte(base + FDO_NCHARSET_HIGH),
        byte(base + FDO_NCHARSET_LOW),
    ) {
        (Some(high), Some(low)) => Ok(((high << 8) + low) as u16),
        _ => invalid("protocol negotiation data does not include the national character set"),
    }
}

#[derive(Debug, Default)]
pub struct DataTypesHandler;

impl Handler for DataTypesHandler {
    fn handle(
        &mut self,
        message_type: u8,
        reader: &mut Reader<'_>,
        _caps: &Capabilities,
    ) -> Decoded<Handled> {
        if message_type != MSG_TYPE_DATA_TYPES {
            return Ok(Handled::NotHandled);
        }
        loop {
            let data_type = reader.u16_be()?;
            if data_type == 0 {
                return Ok(Handled::EndOfResponse);
            }
            if reader.u16_be()? != 0 {
                reader.skip(4)?;
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuthIdentity<'a> {
    pub user: &'a str,
    pub auth_mode: u32,
    pub terminal: &'a str,
    pub program: &'a str,
    pub machine: &'a str,
    pub pid: &'a str,
    pub os_user: &'a str,
}

fn key_value(writer: &mut Writer, key: &str, value: &str, flags: u32) {
    writer.bytes_with_two_lengths(Some(key.as_bytes()));
    writer.bytes_with_two_lengths(Some(value.as_bytes()));
    writer.ub4(flags);
}

fn auth_header(writer: &mut Writer, identity: &AuthIdentity<'_>, auth_mode: u32, pairs: u32) {
    let user = identity.user.as_bytes();
    writer.u8(if user.is_empty() {
        POINTER_ABSENT
    } else {
        POINTER_PRESENT
    });
    writer.ub4(user.len() as u32);
    writer.ub4(auth_mode);
    writer.u8(POINTER_PRESENT);
    writer.ub4(pairs);
    writer.u8(POINTER_PRESENT);
    writer.u8(POINTER_PRESENT);
    if !user.is_empty() {
        writer.bytes_with_length(user);
    }
}

pub fn auth_phase_one(
    caps: &Capabilities,
    sequence: &mut Sequence,
    identity: &AuthIdentity<'_>,
) -> Writer {
    let mut writer = Writer::new();
    function_header(&mut writer, caps, sequence, FUNC_AUTH_PHASE_ONE);
    auth_header(
        &mut writer,
        identity,
        identity.auth_mode,
        AUTH_PHASE_ONE_PAIRS,
    );
    key_value(&mut writer, "AUTH_TERMINAL", identity.terminal, 0);
    key_value(&mut writer, "AUTH_PROGRAM_NM", identity.program, 0);
    key_value(&mut writer, "AUTH_MACHINE", identity.machine, 0);
    key_value(&mut writer, "AUTH_PID", identity.pid, 0);
    key_value(&mut writer, "AUTH_SID", identity.os_user, 0);
    writer
}

#[derive(Debug, Clone)]
pub struct AuthPhaseTwo<'a> {
    pub session_key_hex: &'a str,
    pub speedy_key_hex: Option<&'a str>,
    pub encrypted_password_hex: &'a str,
    pub driver_name: &'a str,
    pub client_version: u32,
    pub alter_session: &'a str,
    pub edition: Option<&'a str>,
    pub connection_class: Option<&'a str>,
    pub purity: u32,
    pub proxy_user: Option<&'a str>,
}

pub fn auth_phase_two(
    caps: &Capabilities,
    sequence: &mut Sequence,
    identity: &AuthIdentity<'_>,
    phase: &AuthPhaseTwo<'_>,
) -> Writer {
    let mut writer = Writer::new();
    let pairs = AUTH_PHASE_TWO_BASE_PAIRS
        + u32::from(phase.speedy_key_hex.is_some())
        + u32::from(phase.edition.is_some())
        + u32::from(phase.connection_class.is_some())
        + u32::from(phase.purity != 0)
        + u32::from(phase.proxy_user.is_some());
    function_header(&mut writer, caps, sequence, FUNC_AUTH_PHASE_TWO);
    auth_header(
        &mut writer,
        identity,
        identity.auth_mode | AUTH_MODE_WITH_PASSWORD,
        pairs,
    );
    if let Some(proxy) = phase.proxy_user {
        key_value(&mut writer, "PROXY_CLIENT_NAME", proxy, 0);
    }
    key_value(
        &mut writer,
        "AUTH_SESSKEY",
        phase.session_key_hex,
        KEY_VALUE_FLAG_SPECIAL,
    );
    if let Some(speedy) = phase.speedy_key_hex {
        key_value(&mut writer, "AUTH_PBKDF2_SPEEDY_KEY", speedy, 0);
    }
    key_value(
        &mut writer,
        "AUTH_PASSWORD",
        phase.encrypted_password_hex,
        0,
    );
    key_value(
        &mut writer,
        "SESSION_CLIENT_CHARSET",
        &CHARSET_ID_AL32UTF8.to_string(),
        0,
    );
    key_value(
        &mut writer,
        "SESSION_CLIENT_DRIVER_NAME",
        phase.driver_name,
        0,
    );
    key_value(
        &mut writer,
        "SESSION_CLIENT_VERSION",
        &phase.client_version.to_string(),
        0,
    );
    key_value(
        &mut writer,
        "AUTH_ALTER_SESSION",
        phase.alter_session,
        KEY_VALUE_FLAG_SPECIAL,
    );
    if let Some(edition) = phase.edition {
        key_value(&mut writer, "AUTH_ORA_EDITION", edition, 0);
    }
    if let Some(class) = phase.connection_class {
        key_value(&mut writer, "AUTH_KPPL_CONN_CLASS", class, 0);
    }
    if phase.purity != 0 {
        key_value(
            &mut writer,
            "AUTH_KPPL_PURITY",
            &phase.purity.to_string(),
            KEY_VALUE_FLAG_SPECIAL,
        );
    }
    writer
}

pub fn session_release(caps: &Capabilities, sequence: &mut Sequence) -> Writer {
    let mut writer = Writer::new();
    write_call_header(
        &mut writer,
        caps,
        sequence,
        MSG_TYPE_ONEWAY_FUNCTION,
        FUNC_SESSION_RELEASE,
    );
    writer.u8(POINTER_ABSENT);
    writer.u8(0);
    writer.ub4(DRCP_RELEASE_NORMAL);
    writer
}

#[derive(Debug, Default)]
pub struct AuthHandler {
    pub session_data: HashMap<String, String>,
    pub verifier_type: u32,
}

impl Handler for AuthHandler {
    fn handle(
        &mut self,
        message_type: u8,
        reader: &mut Reader<'_>,
        _caps: &Capabilities,
    ) -> Decoded<Handled> {
        if message_type != MSG_TYPE_PARAMETER {
            return Ok(Handled::NotHandled);
        }
        let (data, verifier_type) = parse_session_data(reader)?;
        self.session_data.extend(data);
        if let Some(verifier_type) = verifier_type {
            self.verifier_type = verifier_type;
        }
        Ok(Handled::Continue)
    }
}

type SessionData = (Vec<(String, String)>, Option<u32>);

fn parse_session_data(reader: &mut Reader<'_>) -> Decoded<SessionData> {
    let count = reader.ub2()?;
    if count > MAX_SESSION_PAIRS {
        return invalid(format!(
            "server sent {count} session values, more than {MAX_SESSION_PAIRS}"
        ));
    }
    let mut data = Vec::with_capacity(usize::from(count));
    let mut verifier_type = None;
    for _ in 0..count {
        let key = reader.str_with_length()?.unwrap_or_default();
        let value = reader.str_with_length()?.unwrap_or_default();
        let flags = reader.ub4()?;
        if key == super::auth::KEY_VERIFIER_DATA {
            verifier_type = Some(flags);
        }
        data.push((key, value));
    }
    Ok((data, verifier_type))
}

pub fn fetch_request(
    caps: &Capabilities,
    sequence: &mut Sequence,
    cursor_id: u32,
    array_size: u32,
    cursors_to_close: &[u32],
) -> Writer {
    let mut writer = simple_call(caps, sequence, FUNC_FETCH, cursors_to_close);
    writer.ub4(cursor_id);
    writer.ub4(array_size);
    writer
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::response::{Outcome, feed};

    #[test]
    fn should_skipZeroSequence_when_wrapping() {
        let mut sequence = Sequence(254);

        assert_eq!(sequence.advance(), 255);
        assert_eq!(sequence.advance(), 1);
    }

    #[test]
    fn should_parseProtocolInfo_when_serverReplies() {
        let mut writer = Writer::new();
        writer.u8(MSG_TYPE_PROTOCOL);
        writer.u8(6);
        writer.u8(0);
        writer.raw(b"Linuxi386/Linux-2.0.34-8.1.0\0");
        writer.u16_le(CHARSET_ID_AL32UTF8);
        writer.u8(1);
        writer.u16_le(0);
        let fdo = [0u8, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0x07, 0xd0];
        writer.u16_be(fdo.len() as u16);
        writer.raw(&fdo);
        writer.bytes_with_length(&[1, 2, 3, 4, 5, 6, 7, 12]);
        writer.bytes_with_length(&[2, 0, 0, 0, 0, 0, 4]);
        let data = writer.into_inner();
        let caps = Capabilities::new();
        let mut handler = ProtocolHandler::default();
        let mut outcome = Outcome::default();

        let progress = feed(&mut handler, &mut outcome, &data, &caps).unwrap();

        assert!(progress.is_done);
        let info = handler.info.unwrap();
        assert_eq!(info.charset_id, CHARSET_ID_AL32UTF8);
        assert_eq!(info.ncharset_id, CHARSET_ID_AL16UTF16);
        assert_eq!(info.compile_caps[CCAP_FIELD_VERSION], 12);
    }

    #[test]
    fn should_collectSessionData_when_parameterMessageReceived() {
        let mut writer = Writer::new();
        writer.u8(MSG_TYPE_PARAMETER);
        writer.ub2(2);
        for (key, value, flags) in [
            ("AUTH_SESSKEY", "ABCD", 0u32),
            ("AUTH_VFR_DATA", "00FF", VERIFIER_TYPE_12C),
        ] {
            writer.bytes_with_two_lengths(Some(key.as_bytes()));
            writer.bytes_with_two_lengths(Some(value.as_bytes()));
            writer.ub4(flags);
        }
        let data = writer.into_inner();
        let caps = Capabilities::new();
        let mut handler = AuthHandler::default();
        let mut outcome = Outcome::default();

        feed(&mut handler, &mut outcome, &data, &caps).unwrap();

        assert_eq!(handler.verifier_type, VERIFIER_TYPE_12C);
        assert_eq!(
            handler.session_data.get("AUTH_SESSKEY").map(String::as_str),
            Some("ABCD")
        );
    }
}
