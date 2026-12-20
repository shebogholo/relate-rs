use bytes::{Buf, BufMut, Bytes, BytesMut};
use relate_common::Error;

use super::constants::{
    DATA_FLAGS_SIZE, MARKER_PAYLOAD_PREFIX, MAX_PACKET_SIZE, MIN_PACKET_SIZE, PACKET_HEADER_SIZE,
    PACKET_TYPE_DATA, PACKET_TYPE_MARKER,
};

const TYPE_OFFSET: usize = 4;
const FLAGS_OFFSET: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub kind: u8,
    pub flags: u8,
    pub payload: Bytes,
}

impl Packet {
    pub fn data_flags(&self) -> Option<u16> {
        let bytes = self.payload.get(..DATA_FLAGS_SIZE)?;
        Some(u16::from_be_bytes([*bytes.first()?, *bytes.get(1)?]))
    }

    pub fn data_body(&self) -> Bytes {
        if self.payload.len() >= DATA_FLAGS_SIZE {
            self.payload.slice(DATA_FLAGS_SIZE..)
        } else {
            Bytes::new()
        }
    }

    pub fn marker_type(&self) -> Option<u8> {
        self.payload.get(MARKER_PAYLOAD_PREFIX.len()).copied()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PacketCodec {
    uses_long_length: bool,
    sdu: usize,
}

impl Default for PacketCodec {
    fn default() -> Self {
        Self::new()
    }
}

impl PacketCodec {
    pub const fn new() -> Self {
        Self {
            uses_long_length: false,
            sdu: super::capabilities::INITIAL_SDU as usize,
        }
    }

    pub fn accept(&mut self, sdu: u32) {
        self.uses_long_length = true;
        self.sdu = (sdu as usize).clamp(MIN_PACKET_SIZE + DATA_FLAGS_SIZE + 1, MAX_PACKET_SIZE);
    }

    pub fn sdu(&self) -> usize {
        self.sdu
    }

    pub fn decode(&self, buf: &mut BytesMut) -> Result<Option<Packet>, Error> {
        if buf.len() < PACKET_HEADER_SIZE {
            return Ok(None);
        }
        let header = buf.get(..PACKET_HEADER_SIZE).unwrap_or_default();
        let len = self.packet_length(header);
        if !(MIN_PACKET_SIZE..=MAX_PACKET_SIZE).contains(&len) {
            return Err(Error::protocol(format!(
                "server sent a packet of {len} bytes, outside the allowed range {MIN_PACKET_SIZE}..={MAX_PACKET_SIZE}"
            )));
        }
        if buf.len() < len {
            buf.reserve(len - buf.len());
            return Ok(None);
        }
        let kind = header.get(TYPE_OFFSET).copied().unwrap_or_default();
        let flags = header.get(FLAGS_OFFSET).copied().unwrap_or_default();
        let mut packet = buf.split_to(len);
        packet.advance(PACKET_HEADER_SIZE);
        Ok(Some(Packet {
            kind,
            flags,
            payload: packet.freeze(),
        }))
    }

    fn packet_length(&self, header: &[u8]) -> usize {
        let byte = |index: usize| usize::from(header.get(index).copied().unwrap_or_default());
        if self.uses_long_length {
            (byte(0) << 24) | (byte(1) << 16) | (byte(2) << 8) | byte(3)
        } else {
            (byte(0) << 8) | byte(1)
        }
    }

    pub fn encode(&self, kind: u8, flags: u8, payload: &[u8], out: &mut BytesMut) {
        let len = PACKET_HEADER_SIZE + payload.len();
        out.reserve(len);
        if self.uses_long_length {
            out.put_u32(len as u32);
        } else {
            out.put_u16(len as u16);
            out.put_u16(0);
        }
        out.put_u8(kind);
        out.put_u8(flags);
        out.put_u16(0);
        out.put_slice(payload);
    }

    pub fn encode_data(&self, data_flags: u16, body: &[u8], out: &mut BytesMut) {
        let max_body = self.sdu - PACKET_HEADER_SIZE - DATA_FLAGS_SIZE;
        let mut chunks = body.chunks(max_body).peekable();
        if chunks.peek().is_none() {
            self.encode_data_packet(data_flags, &[], out);
        }
        while let Some(chunk) = chunks.next() {
            let flags = if chunks.peek().is_none() {
                data_flags
            } else {
                0
            };
            self.encode_data_packet(flags, chunk, out);
        }
    }

    fn encode_data_packet(&self, data_flags: u16, chunk: &[u8], out: &mut BytesMut) {
        let mut payload = Vec::with_capacity(DATA_FLAGS_SIZE + chunk.len());
        payload.extend_from_slice(&data_flags.to_be_bytes());
        payload.extend_from_slice(chunk);
        self.encode(PACKET_TYPE_DATA, 0, &payload, out);
    }

    pub fn encode_marker(&self, marker_type: u8, out: &mut BytesMut) {
        let payload = [
            MARKER_PAYLOAD_PREFIX[0],
            MARKER_PAYLOAD_PREFIX[1],
            marker_type,
        ];
        self.encode(PACKET_TYPE_MARKER, 0, &payload, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::constants::{MARKER_TYPE_RESET, PACKET_TYPE_ACCEPT};

    #[test]
    fn should_useShortLength_when_notYetAccepted() {
        let codec = PacketCodec::new();
        let mut out = BytesMut::new();

        codec.encode(PACKET_TYPE_ACCEPT, 0, &[1, 2, 3], &mut out);

        assert_eq!(
            &out[..],
            &[0, 11, 0, 0, PACKET_TYPE_ACCEPT, 0, 0, 0, 1, 2, 3]
        );
    }

    #[test]
    fn should_roundTripMarker_when_accepted() {
        let mut codec = PacketCodec::new();
        codec.accept(8192);
        let mut out = BytesMut::new();
        codec.encode_marker(MARKER_TYPE_RESET, &mut out);

        let packet = codec.decode(&mut out).unwrap().unwrap();

        assert_eq!(packet.kind, PACKET_TYPE_MARKER);
        assert_eq!(packet.marker_type(), Some(MARKER_TYPE_RESET));
        assert!(out.is_empty());
    }

    #[test]
    fn should_splitIntoSduSizedPackets_when_bodyIsLarge() {
        let mut codec = PacketCodec::new();
        codec.accept(100);
        let body = vec![9u8; 250];
        let mut out = BytesMut::new();

        codec.encode_data(0x0800, &body, &mut out);

        let mut collected = Vec::new();
        let mut flags = Vec::new();
        while let Some(packet) = codec.decode(&mut out).unwrap() {
            assert!(packet.payload.len() + PACKET_HEADER_SIZE <= 100);
            flags.push(packet.data_flags().unwrap());
            collected.extend_from_slice(&packet.data_body());
        }
        assert_eq!(collected, body);
        assert_eq!(flags.last(), Some(&0x0800));
        assert!(flags.iter().rev().skip(1).all(|flag| *flag == 0));
    }

    #[test]
    fn should_waitForMore_when_packetIncomplete() {
        let codec = PacketCodec::new();
        let mut buf = BytesMut::from(&[0u8, 20, 0, 0, 6, 0, 0, 0, 1][..]);

        assert_eq!(codec.decode(&mut buf).unwrap(), None);
    }

    #[test]
    fn should_rejectPacket_when_lengthBelowHeader() {
        let codec = PacketCodec::new();
        let mut buf = BytesMut::from(&[0u8, 3, 0, 0, 6, 0, 0, 0][..]);

        assert!(codec.decode(&mut buf).is_err());
    }

    proptest::proptest! {
        #[test]
        fn should_neverPanic_when_decodingArbitraryBytes(data: Vec<u8>, is_long: bool) {
            let mut codec = PacketCodec::new();
            if is_long {
                codec.accept(8192);
            }
            let mut buf = BytesMut::from(&data[..]);
            while let Ok(Some(_)) = codec.decode(&mut buf) {}
        }
    }
}
