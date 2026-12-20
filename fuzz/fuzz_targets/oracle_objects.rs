#![no_main]

use libfuzzer_sys::fuzz_target;
use relate_oracle::fuzzing::{decode_object_image, round_trip_json};

fuzz_target!(|data: &[u8]| {
    decode_object_image(data);
    round_trip_json(data);
});
