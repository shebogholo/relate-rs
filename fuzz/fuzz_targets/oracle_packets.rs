#![no_main]

use bytes::BytesMut;
use libfuzzer_sys::fuzz_target;
use relate_oracle::proto::connect::decode_connect_reply;
use relate_oracle::proto::packet::PacketCodec;

const FUZZ_SDU: u32 = 8192;

fuzz_target!(|data: &[u8]| {
    for uses_long_length in [false, true] {
        let mut codec = PacketCodec::new();
        if uses_long_length {
            codec.accept(FUZZ_SDU);
        }
        let mut buffer = BytesMut::from(data);
        while let Ok(Some(packet)) = codec.decode(&mut buffer) {
            let _ = decode_connect_reply(&packet);
            let _ = packet.data_flags();
            let _ = packet.marker_type();
            let _ = packet.data_body();
        }
    }
});
