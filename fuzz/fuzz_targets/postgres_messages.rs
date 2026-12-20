#![no_main]

use bytes::BytesMut;
use libfuzzer_sys::fuzz_target;
use relate_postgres::proto::backend::decode;

const LIMIT: usize = 1 << 20;

fuzz_target!(|data: &[u8]| {
    let mut buf = BytesMut::from(data);
    while let Ok(Some(_)) = decode(&mut buf, LIMIT) {}
});
