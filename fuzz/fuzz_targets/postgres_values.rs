#![no_main]

use libfuzzer_sys::fuzz_target;
use relate_postgres::types::{Format, FromSql, SqlValue, Type};
use relate_postgres::{Decimal, Interval};

const TYPES: [Type; 8] = [
    Type::NUMERIC,
    Type::INT4_ARRAY,
    Type::TEXT_ARRAY,
    Type::NUMERIC_ARRAY,
    Type::INTERVAL,
    Type::INT8,
    Type::TEXT,
    Type::JSONB,
];

fuzz_target!(|data: &[u8]| {
    let Some((selector, raw)) = data.split_first() else {
        return;
    };
    let ty = TYPES[usize::from(*selector) % TYPES.len()];
    let value = SqlValue::new(ty, Format::Binary, Some(raw), "fuzz");
    let _ = Decimal::from_sql(value);
    let _ = Interval::from_sql(value);
    let _ = i64::from_sql(value);
    let _ = String::from_sql(value);
    let _ = Vec::<Option<i32>>::from_sql(value);
    let _ = Vec::<Option<String>>::from_sql(value);
    let _ = Vec::<Option<Decimal>>::from_sql(value);
});
