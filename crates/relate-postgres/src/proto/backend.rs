use bytes::{Bytes, BytesMut};
use relate_common::wire::Reader;
use relate_common::{DatabaseError, Error};

const HEADER_LEN: usize = 5;
const LENGTH_FIELD_LEN: usize = 4;
const NULL_LENGTH: i32 = -1;
const MAX_BACKEND_KEY_LEN: usize = 256;

const TAG_AUTHENTICATION: u8 = b'R';
const TAG_BACKEND_KEY: u8 = b'K';
const TAG_PARAMETER_STATUS: u8 = b'S';
const TAG_READY_FOR_QUERY: u8 = b'Z';
const TAG_ROW_DESCRIPTION: u8 = b'T';
const TAG_DATA_ROW: u8 = b'D';
const TAG_COMMAND_COMPLETE: u8 = b'C';
const TAG_ERROR: u8 = b'E';
const TAG_NOTICE: u8 = b'N';
const TAG_PARSE_COMPLETE: u8 = b'1';
const TAG_BIND_COMPLETE: u8 = b'2';
const TAG_CLOSE_COMPLETE: u8 = b'3';
const TAG_NO_DATA: u8 = b'n';
const TAG_PORTAL_SUSPENDED: u8 = b's';
const TAG_PARAMETER_DESCRIPTION: u8 = b't';
const TAG_EMPTY_QUERY: u8 = b'I';
const TAG_NOTIFICATION: u8 = b'A';
const TAG_COPY_IN: u8 = b'G';
const TAG_COPY_OUT: u8 = b'H';
const TAG_COPY_BOTH: u8 = b'W';
const TAG_COPY_DATA: u8 = b'd';
const TAG_COPY_DONE: u8 = b'c';
const TAG_NEGOTIATE_VERSION: u8 = b'v';

const AUTH_OK: i32 = 0;
const AUTH_CLEARTEXT: i32 = 3;
const AUTH_MD5: i32 = 5;
const AUTH_SASL: i32 = 10;
const AUTH_SASL_CONTINUE: i32 = 11;
const AUTH_SASL_FINAL: i32 = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Authentication {
    Ok,
    Cleartext,
    Md5 { salt: [u8; 4] },
    Sasl { mechanisms: Vec<String> },
    SaslContinue(Bytes),
    SaslFinal(Bytes),
    Unsupported(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionStatus {
    Idle,
    InTransaction,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDescription {
    pub name: String,
    pub table_oid: u32,
    pub column_id: i16,
    pub type_oid: u32,
    pub type_size: i16,
    pub type_modifier: i32,
    pub format: i16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataRow {
    pub body: Bytes,
    pub ranges: Vec<Option<(usize, usize)>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub process_id: i32,
    pub channel: String,
    pub payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Authentication(Authentication),
    BackendKeyData {
        process_id: i32,
        secret_key: Bytes,
    },
    ParameterStatus {
        name: String,
        value: String,
    },
    ReadyForQuery(TransactionStatus),
    RowDescription(Vec<FieldDescription>),
    DataRow(DataRow),
    CommandComplete(String),
    ErrorResponse(DatabaseError),
    NoticeResponse(DatabaseError),
    ParseComplete,
    BindComplete,
    CloseComplete,
    NoData,
    PortalSuspended,
    ParameterDescription(Vec<u32>),
    EmptyQueryResponse,
    Notification(Notification),
    CopyInResponse,
    CopyOutResponse,
    CopyBothResponse,
    CopyData(Bytes),
    CopyDone,
    NegotiateProtocolVersion {
        newest_minor: i32,
        unsupported: Vec<String>,
    },
}

pub fn decode(buf: &mut BytesMut, max_message_len: usize) -> Result<Option<Message>, Error> {
    let Some(&[tag, b0, b1, b2, b3]) = buf.get(..HEADER_LEN) else {
        return Ok(None);
    };
    let declared = i32::from_be_bytes([b0, b1, b2, b3]);
    let body_len = usize::try_from(declared)
        .ok()
        .and_then(|len| len.checked_sub(LENGTH_FIELD_LEN))
        .ok_or_else(|| {
            Error::protocol(format!(
                "invalid message length {declared} for tag {:?}",
                char::from(tag)
            ))
        })?;
    if body_len > max_message_len {
        return Err(Error::protocol(format!(
            "message of {body_len} bytes exceeds the limit of {max_message_len} bytes"
        )));
    }
    let total = HEADER_LEN + body_len;
    if buf.len() < total {
        buf.reserve(total - buf.len());
        return Ok(None);
    }
    let mut frame = buf.split_to(total);
    let body = frame.split_off(HEADER_LEN).freeze();
    parse(tag, body).map(Some)
}

fn parse(tag: u8, body: Bytes) -> Result<Message, Error> {
    let mut reader = Reader::new(&body);
    let message = match tag {
        TAG_AUTHENTICATION => Message::Authentication(parse_authentication(&body)?),
        TAG_BACKEND_KEY => parse_backend_key(&body)?,
        TAG_PARAMETER_STATUS => Message::ParameterStatus {
            name: reader.cstr()?.to_owned(),
            value: reader.cstr()?.to_owned(),
        },
        TAG_READY_FOR_QUERY => Message::ReadyForQuery(parse_transaction_status(reader.u8()?)?),
        TAG_ROW_DESCRIPTION => Message::RowDescription(parse_row_description(&mut reader)?),
        TAG_DATA_ROW => Message::DataRow(parse_data_row(body.clone())?),
        TAG_COMMAND_COMPLETE => Message::CommandComplete(reader.cstr()?.to_owned()),
        TAG_ERROR => Message::ErrorResponse(parse_error_fields(&mut reader)?),
        TAG_NOTICE => Message::NoticeResponse(parse_error_fields(&mut reader)?),
        TAG_PARSE_COMPLETE => Message::ParseComplete,
        TAG_BIND_COMPLETE => Message::BindComplete,
        TAG_CLOSE_COMPLETE => Message::CloseComplete,
        TAG_NO_DATA => Message::NoData,
        TAG_PORTAL_SUSPENDED => Message::PortalSuspended,
        TAG_PARAMETER_DESCRIPTION => {
            Message::ParameterDescription(parse_parameter_description(&mut reader)?)
        }
        TAG_EMPTY_QUERY => Message::EmptyQueryResponse,
        TAG_NOTIFICATION => Message::Notification(Notification {
            process_id: reader.i32_be()?,
            channel: reader.cstr()?.to_owned(),
            payload: reader.cstr()?.to_owned(),
        }),
        TAG_COPY_IN => Message::CopyInResponse,
        TAG_COPY_OUT => Message::CopyOutResponse,
        TAG_COPY_BOTH => Message::CopyBothResponse,
        TAG_COPY_DATA => Message::CopyData(body.clone()),
        TAG_COPY_DONE => Message::CopyDone,
        TAG_NEGOTIATE_VERSION => parse_negotiate_version(&mut reader)?,
        other => {
            return Err(Error::protocol(format!(
                "unexpected backend message tag {:?}",
                char::from(other)
            )));
        }
    };
    Ok(message)
}

fn parse_authentication(body: &Bytes) -> Result<Authentication, Error> {
    let mut reader = Reader::new(body);
    let code = reader.i32_be()?;
    let rest = body.slice(reader.position()..);
    Ok(match code {
        AUTH_OK => Authentication::Ok,
        AUTH_CLEARTEXT => Authentication::Cleartext,
        AUTH_MD5 => Authentication::Md5 {
            salt: reader.array()?,
        },
        AUTH_SASL => Authentication::Sasl {
            mechanisms: parse_sasl_mechanisms(&mut reader)?,
        },
        AUTH_SASL_CONTINUE => Authentication::SaslContinue(rest),
        AUTH_SASL_FINAL => Authentication::SaslFinal(rest),
        other => Authentication::Unsupported(other),
    })
}

fn parse_sasl_mechanisms(reader: &mut Reader<'_>) -> Result<Vec<String>, Error> {
    let mut mechanisms = Vec::new();
    loop {
        let name = reader.cstr()?;
        if name.is_empty() {
            return Ok(mechanisms);
        }
        mechanisms.push(name.to_owned());
    }
}

fn parse_backend_key(body: &Bytes) -> Result<Message, Error> {
    let mut reader = Reader::new(body);
    let process_id = reader.i32_be()?;
    let key_len = reader.remaining();
    if key_len == 0 || key_len > MAX_BACKEND_KEY_LEN {
        return Err(Error::protocol(format!(
            "backend key of {key_len} bytes is out of range"
        )));
    }
    Ok(Message::BackendKeyData {
        process_id,
        secret_key: body.slice(reader.position()..),
    })
}

fn parse_transaction_status(status: u8) -> Result<TransactionStatus, Error> {
    match status {
        b'I' => Ok(TransactionStatus::Idle),
        b'T' => Ok(TransactionStatus::InTransaction),
        b'E' => Ok(TransactionStatus::Failed),
        other => Err(Error::protocol(format!(
            "unknown transaction status {other}"
        ))),
    }
}

fn read_count(reader: &mut Reader<'_>, min_item_len: usize) -> Result<usize, Error> {
    let count = usize::from(reader.u16_be()?);
    if count.saturating_mul(min_item_len) > reader.remaining() {
        return Err(Error::protocol(format!(
            "count {count} exceeds the {} bytes left in the message",
            reader.remaining()
        )));
    }
    Ok(count)
}

fn parse_row_description(reader: &mut Reader<'_>) -> Result<Vec<FieldDescription>, Error> {
    const MIN_FIELD_LEN: usize = 19;
    let count = read_count(reader, MIN_FIELD_LEN)?;
    let mut fields = Vec::with_capacity(count);
    for _ in 0..count {
        fields.push(FieldDescription {
            name: reader.cstr()?.to_owned(),
            table_oid: reader.u32_be()?,
            column_id: reader.i16_be()?,
            type_oid: reader.u32_be()?,
            type_size: reader.i16_be()?,
            type_modifier: reader.i32_be()?,
            format: reader.i16_be()?,
        });
    }
    Ok(fields)
}

fn parse_data_row(body: Bytes) -> Result<DataRow, Error> {
    const MIN_VALUE_LEN: usize = 4;
    let mut reader = Reader::new(&body);
    let count = read_count(&mut reader, MIN_VALUE_LEN)?;
    let mut ranges = Vec::with_capacity(count);
    for _ in 0..count {
        let len = reader.i32_be()?;
        if len == NULL_LENGTH {
            ranges.push(None);
            continue;
        }
        let len = usize::try_from(len)
            .map_err(|_| Error::protocol(format!("invalid value length {len}")))?;
        let start = reader.position();
        reader.skip(len)?;
        ranges.push(Some((start, len)));
    }
    if !reader.is_empty() {
        return Err(Error::protocol("data row has trailing bytes"));
    }
    Ok(DataRow { body, ranges })
}

fn parse_parameter_description(reader: &mut Reader<'_>) -> Result<Vec<u32>, Error> {
    let count = read_count(reader, 4)?;
    (0..count).map(|_| reader.u32_be()).collect()
}

fn parse_negotiate_version(reader: &mut Reader<'_>) -> Result<Message, Error> {
    let newest_minor = reader.i32_be()?;
    let count = reader.i32_be()?;
    let count = usize::try_from(count)
        .ok()
        .filter(|count| *count <= reader.remaining())
        .ok_or_else(|| Error::protocol(format!("invalid unsupported option count {count}")))?;
    let unsupported = (0..count)
        .map(|_| reader.cstr().map(str::to_owned))
        .collect::<Result<_, _>>()?;
    Ok(Message::NegotiateProtocolVersion {
        newest_minor,
        unsupported,
    })
}

fn parse_error_fields(reader: &mut Reader<'_>) -> Result<DatabaseError, Error> {
    let mut error = DatabaseError::default();
    let mut localized_severity = None;
    loop {
        let field = reader.u8()?;
        if field == 0 {
            break;
        }
        let value = reader.cstr()?.to_owned();
        match field {
            b'S' => localized_severity = Some(value),
            b'V' => error.severity = Some(value),
            b'C' => error.code = value,
            b'M' => error.message = value,
            b'D' => error.detail = Some(value),
            b'H' => error.hint = Some(value),
            b'P' => error.position = value.parse().ok(),
            b'p' => error.internal_position = value.parse().ok(),
            b'q' => error.internal_query = Some(value),
            b'W' => error.context = Some(value),
            b's' => error.schema = Some(value),
            b't' => error.table = Some(value),
            b'c' => error.column = Some(value),
            b'd' => error.data_type = Some(value),
            b'n' => error.constraint = Some(value),
            b'F' => error.file = Some(value),
            b'L' => error.line = value.parse().ok(),
            b'R' => error.routine = Some(value),
            _ => {}
        }
    }
    if error.severity.is_none() {
        error.severity = localized_severity;
    }
    Ok(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: usize = 1 << 20;

    fn frame(tag: u8, body: &[u8]) -> BytesMut {
        let mut buf = BytesMut::new();
        buf.extend_from_slice(&[tag]);
        buf.extend_from_slice(&((body.len() + 4) as i32).to_be_bytes());
        buf.extend_from_slice(body);
        buf
    }

    #[test]
    fn should_returnNone_when_messageIncomplete() {
        let full = frame(b'Z', b"I");
        let mut partial = BytesMut::from(&full[..5]);

        let decoded = decode(&mut partial, LIMIT).unwrap();

        assert_eq!(decoded, None);
        assert_eq!(partial.len(), 5);
    }

    #[test]
    fn should_decodeReadyForQuery_when_complete() {
        let mut buf = frame(b'Z', b"T");

        let decoded = decode(&mut buf, LIMIT).unwrap();

        assert_eq!(
            decoded,
            Some(Message::ReadyForQuery(TransactionStatus::InTransaction))
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn should_keepAllFields_when_errorResponse() {
        let body = b"SERROR\0VERROR\0C23505\0Mduplicate key\0DKey (id)=(1) already exists.\0sapp\0tanimals\0nanimals_pkey\0\0";
        let mut buf = frame(b'E', body);

        let Some(Message::ErrorResponse(error)) = decode(&mut buf, LIMIT).unwrap() else {
            panic!("expected error response");
        };

        assert_eq!(error.code, "23505");
        assert_eq!(error.message, "duplicate key");
        assert_eq!(
            error.detail.as_deref(),
            Some("Key (id)=(1) already exists.")
        );
        assert_eq!(error.constraint.as_deref(), Some("animals_pkey"));
        assert_eq!(error.table.as_deref(), Some("animals"));
    }

    #[test]
    fn should_recordNullsAndRanges_when_dataRow() {
        let mut body = vec![0, 2];
        body.extend_from_slice(&(-1i32).to_be_bytes());
        body.extend_from_slice(&3i32.to_be_bytes());
        body.extend_from_slice(b"abc");
        let mut buf = frame(b'D', &body);

        let Some(Message::DataRow(row)) = decode(&mut buf, LIMIT).unwrap() else {
            panic!("expected data row");
        };

        assert_eq!(row.ranges, vec![None, Some((10, 3))]);
        assert_eq!(&row.body[10..13], b"abc");
    }

    #[test]
    fn should_rejectMessage_when_lengthExceedsLimit() {
        let mut buf = BytesMut::from(&[b'D', 0x7f, 0xff, 0xff, 0xff][..]);

        assert!(decode(&mut buf, LIMIT).is_err());
    }

    #[test]
    fn should_rejectMessage_when_lengthBelowMinimum() {
        let mut buf = BytesMut::from(&[b'Z', 0, 0, 0, 3][..]);

        assert!(decode(&mut buf, LIMIT).is_err());
    }

    #[test]
    fn should_rejectDataRow_when_valueLengthOverruns() {
        let mut body = vec![0, 1];
        body.extend_from_slice(&100i32.to_be_bytes());
        let mut buf = frame(b'D', &body);

        assert!(decode(&mut buf, LIMIT).is_err());
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_decodingArbitraryBytes(tag: u8, body: Vec<u8>) {
            let mut buf = frame(tag, &body);
            let _ = decode(&mut buf, LIMIT);
        }

        #[test]
        fn should_neverPanic_when_rawStreamIsArbitrary(data: Vec<u8>) {
            let mut buf = BytesMut::from(&data[..]);
            while let Ok(Some(_)) = decode(&mut buf, LIMIT) {}
        }
    }
}
