use bytes::BytesMut;
use relate_common::{Error, ErrorKind};

use super::buffer::{DecodeError, Reader, Writer};
use super::constants::*;
use super::packet::{Packet, PacketCodec};

const ACCEPT_SKIP_BEFORE_FLAGS: usize = 10;
const ACCEPT_SKIP_BEFORE_SDU: usize = 9;
const ACCEPT_SKIP_BEFORE_FLAGS2: usize = 5;
const REFUSE_SKIP: usize = 2;
const MAX_SHORT_SDU: u32 = u16::MAX as u32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accept {
    pub protocol_version: u16,
    pub options: u16,
    pub flags: u32,
    pub sdu: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectReply {
    Accepted(Accept),
    Refused { code: Option<u32>, message: String },
    Redirect { data_len: u16 },
    Resend,
}

#[derive(Debug, Clone, Copy)]
pub struct ConnectOptions {
    pub sdu: u32,
    pub packet_flags: u8,
    pub supports_oob: bool,
}

pub fn encode_connect(
    codec: &PacketCodec,
    connect_data: &[u8],
    options: ConnectOptions,
    out: &mut BytesMut,
) {
    let ConnectOptions {
        sdu,
        packet_flags,
        supports_oob,
    } = options;
    let mut writer = Writer::new();
    let short_sdu = sdu.min(MAX_SHORT_SDU) as u16;
    let nsi_flags = NSI_SUPPORT_SECURITY_RENEG | NSI_NA_DISABLED;
    writer.u16_be(VERSION_DESIRED);
    writer.u16_be(VERSION_MINIMUM);
    let service_options = if supports_oob {
        GSO_DONT_CARE | GSO_CAN_RECV_ATTENTION
    } else {
        GSO_DONT_CARE
    };
    let connect_flags = if supports_oob {
        CONNECT_FLAGS_CHECK_OOB
    } else {
        0
    };
    writer.u16_be(service_options);
    writer.u16_be(short_sdu);
    writer.u16_be(short_sdu);
    writer.u16_be(PROTOCOL_CHARACTERISTICS);
    writer.u16_be(LINE_TURNAROUND);
    writer.u16_be(VALUE_OF_ONE);
    writer.u16_be(connect_data.len() as u16);
    writer.u16_be(CONNECT_DATA_OFFSET);
    writer.u32_be(0);
    writer.u8(nsi_flags);
    writer.u8(nsi_flags);
    writer.u64_be(0);
    writer.u64_be(0);
    writer.u64_be(0);
    writer.u32_be(sdu);
    writer.u32_be(sdu);
    writer.u32_be(0);
    writer.u32_be(connect_flags);
    let inline = connect_data.len() <= MAX_CONNECT_DATA_INLINE;
    if inline {
        writer.raw(connect_data);
    }
    codec.encode(PACKET_TYPE_CONNECT, packet_flags, &writer.into_inner(), out);
    if !inline {
        codec.encode_data(0, connect_data, out);
    }
}

pub fn decode_connect_reply(packet: &Packet) -> Result<ConnectReply, Error> {
    let result = match packet.kind {
        PACKET_TYPE_ACCEPT => decode_accept(&packet.payload).map(ConnectReply::Accepted),
        PACKET_TYPE_REFUSE => decode_refuse(&packet.payload),
        PACKET_TYPE_REDIRECT => Reader::new(&packet.payload)
            .u16_be()
            .map(|data_len| ConnectReply::Redirect { data_len }),
        PACKET_TYPE_RESEND => Ok(ConnectReply::Resend),
        other => {
            return Err(Error::protocol(format!(
                "listener replied with unexpected packet type {other} to the connect request"
            )));
        }
    };
    result.map_err(|error| match error {
        DecodeError::Incomplete => Error::protocol("listener reply is truncated"),
        DecodeError::Invalid(error) => error,
    })
}

fn decode_accept(payload: &[u8]) -> Result<Accept, DecodeError> {
    let mut reader = Reader::new(payload);
    let protocol_version = reader.u16_be()?;
    if protocol_version < VERSION_MIN_ACCEPTED {
        return Err(DecodeError::Invalid(Error::new(
            ErrorKind::Unsupported,
            format!(
                "server protocol version {protocol_version} is too old: Oracle Database 12.1 or later is required"
            ),
        )));
    }
    let options = reader.u16_be()?;
    reader.skip(ACCEPT_SKIP_BEFORE_FLAGS)?;
    let nsi_flags = reader.u8()?;
    if nsi_flags & NSI_NA_REQUIRED != 0 {
        return Err(DecodeError::Invalid(Error::new(
            ErrorKind::Unsupported,
            "the server requires Native Network Encryption or checksumming, which relate does not support: use TLS (TCPS) instead",
        )));
    }
    reader.skip(ACCEPT_SKIP_BEFORE_SDU)?;
    let sdu = reader.u32_be()?;
    let mut flags = 0;
    if protocol_version >= VERSION_MIN_OOB_CHECK {
        reader.skip(ACCEPT_SKIP_BEFORE_FLAGS2)?;
        flags = reader.u32_be()?;
    }
    Ok(Accept {
        protocol_version,
        options,
        flags,
        sdu,
    })
}

fn decode_refuse(payload: &[u8]) -> Result<ConnectReply, DecodeError> {
    let mut reader = Reader::new(payload);
    reader.skip(REFUSE_SKIP)?;
    let len = reader.u16_be()?;
    let message =
        String::from_utf8_lossy(reader.raw(usize::from(len)).unwrap_or_default()).into_owned();
    Ok(ConnectReply::Refused {
        code: refuse_code(&message),
        message,
    })
}

fn refuse_code(message: &str) -> Option<u32> {
    let start = message.find("(ERR=")? + "(ERR=".len();
    let end = message.get(start..)?.find(')')? + start;
    message.get(start..end)?.trim().parse().ok()
}

pub fn refused_error(code: Option<u32>, message: &str, target: &str) -> Error {
    let detail = match code {
        Some(ERR_INVALID_SERVICE_NAME) => format!(
            "listener refused the connection with ORA-12514: service is not registered with the listener at {target}"
        ),
        Some(ERR_INVALID_SID) => {
            format!(
                "listener refused the connection with ORA-12505: SID is not registered with the listener at {target}"
            )
        }
        Some(code) => format!("listener at {target} refused the connection with ORA-{code:05}"),
        None => format!("listener at {target} refused the connection: {message}"),
    };
    Error::new(ErrorKind::Connect, detail)
}

pub fn parse_redirect(data: &[u8]) -> Result<(String, String), Error> {
    let text = std::str::from_utf8(data)
        .map_err(|_| Error::protocol("redirect data is not valid UTF-8"))?;
    let (address, connect_data) = text
        .split_once('\0')
        .ok_or_else(|| Error::protocol("redirect data does not contain a connect string"))?;
    Ok((
        address.to_owned(),
        connect_data.trim_end_matches('\0').to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accept_payload(version: u16, nsi: u8, sdu: u32, flags: u32) -> Vec<u8> {
        let mut writer = Writer::new();
        writer.u16_be(version);
        writer.u16_be(0);
        writer.raw(&[0; ACCEPT_SKIP_BEFORE_FLAGS]);
        writer.u8(nsi);
        writer.raw(&[0; ACCEPT_SKIP_BEFORE_SDU]);
        writer.u32_be(sdu);
        writer.raw(&[0; ACCEPT_SKIP_BEFORE_FLAGS2]);
        writer.u32_be(flags);
        writer.into_inner().to_vec()
    }

    #[test]
    fn should_decodeAccept_when_versionSupported() {
        let packet = Packet {
            kind: PACKET_TYPE_ACCEPT,
            flags: 0,
            payload: accept_payload(319, 0, 8192, ACCEPT_FLAG_HAS_END_OF_RESPONSE).into(),
        };

        let reply = decode_connect_reply(&packet).unwrap();

        assert_eq!(
            reply,
            ConnectReply::Accepted(Accept {
                protocol_version: 319,
                options: 0,
                flags: ACCEPT_FLAG_HAS_END_OF_RESPONSE,
                sdu: 8192
            })
        );
    }

    #[test]
    fn should_refuseConnection_when_serverRequiresNativeEncryption() {
        let packet = Packet {
            kind: PACKET_TYPE_ACCEPT,
            flags: 0,
            payload: accept_payload(319, NSI_NA_REQUIRED, 8192, 0).into(),
        };

        let error = decode_connect_reply(&packet).unwrap_err();

        assert_eq!(error.kind(), ErrorKind::Unsupported);
    }

    #[test]
    fn should_extractCode_when_refusedWithErrNumber() {
        let message =
            "(DESCRIPTION=(TMP=)(VSNNUM=0)(ERR=12514)(ERROR_STACK=(ERROR=(CODE=12514)(EMFI=4))))";
        let mut writer = Writer::new();
        writer.raw(&[0, 0]);
        writer.u16_be(message.len() as u16);
        writer.raw(message.as_bytes());
        let packet = Packet {
            kind: PACKET_TYPE_REFUSE,
            flags: 0,
            payload: writer.into_inner().freeze(),
        };

        let reply = decode_connect_reply(&packet).unwrap();

        assert!(matches!(
            reply,
            ConnectReply::Refused {
                code: Some(12514),
                ..
            }
        ));
    }

    #[test]
    fn should_sendConnectDataSeparately_when_longerThanInlineLimit() {
        let codec = PacketCodec::new();
        let data = vec![b'x'; MAX_CONNECT_DATA_INLINE + 1];
        let mut out = BytesMut::new();

        encode_connect(
            &codec,
            &data,
            ConnectOptions {
                sdu: 8192,
                packet_flags: 0,
                supports_oob: false,
            },
            &mut out,
        );

        let first = codec.decode(&mut out).unwrap().unwrap();
        let second = codec.decode(&mut out).unwrap().unwrap();
        assert_eq!(first.kind, PACKET_TYPE_CONNECT);
        assert_eq!(second.kind, PACKET_TYPE_DATA);
        assert_eq!(second.data_body(), &data[..]);
    }

    #[test]
    fn should_splitAddressAndConnectData_when_redirected() {
        let (address, data) =
            parse_redirect(b"(ADDRESS=(HOST=a)(PORT=1))\0(DESCRIPTION=x)").unwrap();

        assert_eq!(address, "(ADDRESS=(HOST=a)(PORT=1))");
        assert_eq!(data, "(DESCRIPTION=x)");
    }
}
