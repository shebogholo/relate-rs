#![no_main]

use libfuzzer_sys::fuzz_target;
use relate_oracle::fuzzing::decode_value;

fuzz_target!(|data: &[u8]| {
    let [ora_type, csfrm, raw @ ..] = data else {
        return;
    };
    decode_value(*ora_type, *csfrm, raw);
});
