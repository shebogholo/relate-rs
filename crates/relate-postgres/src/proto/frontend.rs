use bytes::{BufMut, BytesMut};
use relate_common::Error;
use relate_common::wire::patch;

pub const PROTOCOL_3_0: i32 = 196_608;
pub const PROTOCOL_3_2: i32 = 196_610;
const SSL_REQUEST_CODE: i32 = 80_877_103;
const CANCEL_REQUEST_CODE: i32 = 80_877_102;
const NULL_VALUE_LEN: i32 = -1;

const TAG_PASSWORD: u8 = b'p';
const TAG_QUERY: u8 = b'Q';
const TAG_PARSE: u8 = b'P';
const TAG_BIND: u8 = b'B';
const TAG_DESCRIBE: u8 = b'D';
const TAG_EXECUTE: u8 = b'E';
const TAG_SYNC: u8 = b'S';
const TAG_FLUSH: u8 = b'H';
const TAG_CLOSE: u8 = b'C';
const TAG_TERMINATE: u8 = b'X';
const TAG_COPY_DATA: u8 = b'd';
const TAG_COPY_DONE: u8 = b'c';
const TAG_COPY_FAIL: u8 = b'f';

pub const TARGET_STATEMENT: u8 = b'S';
pub const TARGET_PORTAL: u8 = b'P';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text = 0,
    Binary = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoded {
    Null,
    Value(Format),
}

fn with_length(
    out: &mut BytesMut,
    tag: Option<u8>,
    body: impl FnOnce(&mut BytesMut) -> Result<(), Error>,
) -> Result<(), Error> {
    let mark = out.len();
    let written = write_framed(out, tag, body);
    if written.is_err() {
        out.truncate(mark);
    }
    written
}

fn write_framed(
    out: &mut BytesMut,
    tag: Option<u8>,
    body: impl FnOnce(&mut BytesMut) -> Result<(), Error>,
) -> Result<(), Error> {
    if let Some(tag) = tag {
        out.put_u8(tag);
    }
    let start = out.len();
    out.put_i32(0);
    body(out)?;
    let len = i32::try_from(out.len() - start)
        .map_err(|_| Error::encode("message is larger than the 1 GiB protocol limit"))?;
    patch(out, start, &len.to_be_bytes())
}

fn put_cstr(out: &mut BytesMut, value: &str) -> Result<(), Error> {
    if value.as_bytes().contains(&0) {
        return Err(Error::encode(
            "text sent to the server must not contain a zero byte",
        ));
    }
    out.put_slice(value.as_bytes());
    out.put_u8(0);
    Ok(())
}

fn count_i16(count: usize, what: &str) -> Result<i16, Error> {
    i16::try_from(count).map_err(|_| {
        Error::encode(format!(
            "too many {what}: {count}, the protocol allows 32767"
        ))
    })
}

pub fn startup(out: &mut BytesMut, version: i32, parameters: &[(&str, &str)]) -> Result<(), Error> {
    with_length(out, None, |out| {
        out.put_i32(version);
        for (name, value) in parameters {
            put_cstr(out, name)?;
            put_cstr(out, value)?;
        }
        out.put_u8(0);
        Ok(())
    })
}

pub fn ssl_request(out: &mut BytesMut) {
    out.put_i32(8);
    out.put_i32(SSL_REQUEST_CODE);
}

pub fn cancel_request(out: &mut BytesMut, process_id: i32, secret_key: &[u8]) -> Result<(), Error> {
    with_length(out, None, |out| {
        out.put_i32(CANCEL_REQUEST_CODE);
        out.put_i32(process_id);
        out.put_slice(secret_key);
        Ok(())
    })
}

pub fn password(out: &mut BytesMut, password: &str) -> Result<(), Error> {
    with_length(out, Some(TAG_PASSWORD), |out| put_cstr(out, password))
}

pub fn sasl_initial_response(
    out: &mut BytesMut,
    mechanism: &str,
    data: &[u8],
) -> Result<(), Error> {
    with_length(out, Some(TAG_PASSWORD), |out| {
        put_cstr(out, mechanism)?;
        out.put_i32(
            i32::try_from(data.len()).map_err(|_| Error::encode("SASL message too large"))?,
        );
        out.put_slice(data);
        Ok(())
    })
}

pub fn sasl_response(out: &mut BytesMut, data: &[u8]) -> Result<(), Error> {
    with_length(out, Some(TAG_PASSWORD), |out| {
        out.put_slice(data);
        Ok(())
    })
}

pub fn query(out: &mut BytesMut, sql: &str) -> Result<(), Error> {
    with_length(out, Some(TAG_QUERY), |out| put_cstr(out, sql))
}

pub fn parse(
    out: &mut BytesMut,
    name: &str,
    sql: &str,
    parameter_types: &[u32],
) -> Result<(), Error> {
    with_length(out, Some(TAG_PARSE), |out| {
        put_cstr(out, name)?;
        put_cstr(out, sql)?;
        out.put_i16(count_i16(parameter_types.len(), "parameters")?);
        for oid in parameter_types {
            out.put_u32(*oid);
        }
        Ok(())
    })
}

pub fn bind<F>(
    out: &mut BytesMut,
    portal: &str,
    statement: &str,
    parameter_count: usize,
    mut encode_parameter: F,
    result_formats: &[Format],
) -> Result<(), Error>
where
    F: FnMut(usize, &mut BytesMut) -> Result<Encoded, Error>,
{
    with_length(out, Some(TAG_BIND), |out| {
        put_cstr(out, portal)?;
        put_cstr(out, statement)?;
        let count = count_i16(parameter_count, "parameters")?;
        out.put_i16(count);
        let formats_at = out.len();
        out.put_bytes(0, parameter_count * 2);
        out.put_i16(count);
        for index in 0..parameter_count {
            let length_at = out.len();
            out.put_i32(0);
            let encoded = encode_parameter(index, out)?;
            let (format, length) = match encoded {
                Encoded::Null => {
                    out.truncate(length_at + 4);
                    (Format::Binary, NULL_VALUE_LEN)
                }
                Encoded::Value(format) => {
                    let len = i32::try_from(out.len() - length_at - 4).map_err(|_| {
                        Error::encode(format!("parameter ${} is larger than 1 GiB", index + 1))
                    })?;
                    (format, len)
                }
            };
            patch(out, length_at, &length.to_be_bytes())?;
            patch(out, formats_at + index * 2, &(format as i16).to_be_bytes())?;
        }
        out.put_i16(count_i16(result_formats.len(), "result columns")?);
        for format in result_formats {
            out.put_i16(*format as i16);
        }
        Ok(())
    })
}

pub fn describe(out: &mut BytesMut, target: u8, name: &str) -> Result<(), Error> {
    with_length(out, Some(TAG_DESCRIBE), |out| {
        out.put_u8(target);
        put_cstr(out, name)
    })
}

pub fn execute(out: &mut BytesMut, portal: &str, max_rows: i32) -> Result<(), Error> {
    with_length(out, Some(TAG_EXECUTE), |out| {
        put_cstr(out, portal)?;
        out.put_i32(max_rows);
        Ok(())
    })
}

pub fn close(out: &mut BytesMut, target: u8, name: &str) -> Result<(), Error> {
    with_length(out, Some(TAG_CLOSE), |out| {
        out.put_u8(target);
        put_cstr(out, name)
    })
}

fn empty(out: &mut BytesMut, tag: u8) {
    out.put_u8(tag);
    out.put_i32(4);
}

pub fn sync(out: &mut BytesMut) {
    empty(out, TAG_SYNC);
}

pub fn flush(out: &mut BytesMut) {
    empty(out, TAG_FLUSH);
}

pub fn terminate(out: &mut BytesMut) {
    empty(out, TAG_TERMINATE);
}

pub fn copy_done(out: &mut BytesMut) {
    empty(out, TAG_COPY_DONE);
}

pub fn copy_data(out: &mut BytesMut, data: &[u8]) -> Result<(), Error> {
    with_length(out, Some(TAG_COPY_DATA), |out| {
        out.put_slice(data);
        Ok(())
    })
}

pub fn copy_fail(out: &mut BytesMut, reason: &str) -> Result<(), Error> {
    with_length(out, Some(TAG_COPY_FAIL), |out| put_cstr(out, reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_matchProtocolLayout_when_encodingSync() {
        let mut out = BytesMut::new();

        sync(&mut out);

        assert_eq!(&out[..], &[b'S', 0, 0, 0, 4]);
    }

    #[test]
    fn should_writeLengthIncludingItself_when_encodingQuery() {
        let mut out = BytesMut::new();

        query(&mut out, "SELECT 1").unwrap();

        assert_eq!(&out[..5], &[b'Q', 0, 0, 0, 13]);
        assert_eq!(&out[5..], b"SELECT 1\0");
    }

    #[test]
    fn should_rejectZeroByte_when_encodingText() {
        let mut out = BytesMut::new();

        assert!(query(&mut out, "SELECT '\0'").is_err());
    }

    #[test]
    fn should_leaveBufferUnchanged_when_encodingFails() {
        let mut out = BytesMut::new();
        sync(&mut out);

        let result = query(&mut out, "SELECT '\0'");

        assert!(result.is_err());
        assert_eq!(&out[..], &[b'S', 0, 0, 0, 4]);
    }

    #[test]
    fn should_encodeNullAndFormats_when_binding() {
        let mut out = BytesMut::new();

        bind(
            &mut out,
            "",
            "s1",
            2,
            |index, out| {
                if index == 0 {
                    return Ok(Encoded::Null);
                }
                out.put_i32(7);
                Ok(Encoded::Value(Format::Binary))
            },
            &[Format::Binary],
        )
        .unwrap();

        let expected_body: &[u8] = &[
            0, b's', b'1', 0, 0, 2, 0, 1, 0, 1, 0, 2, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 4, 0, 0, 0,
            7, 0, 1, 0, 1,
        ];
        assert_eq!(&out[5..], expected_body);
    }
}
