#![no_main]

use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use relate_oracle::proto::capabilities::Capabilities;
use relate_oracle::proto::constants::{
    ORA_TYPE_CLOB, ORA_TYPE_CURSOR, ORA_TYPE_JSON, ORA_TYPE_LONG, ORA_TYPE_NUMBER, ORA_TYPE_OBJECT,
    ORA_TYPE_ROWID, ORA_TYPE_UROWID, ORA_TYPE_VARCHAR, ORA_TYPE_VECTOR,
};
use relate_oracle::proto::describe::ColumnInfo;
use relate_oracle::proto::execute::ExecuteHandler;
use relate_oracle::proto::lob::{LobHandler, LobOperation};
use relate_oracle::proto::messages::{AuthHandler, DataTypesHandler, ProtocolHandler};
use relate_oracle::proto::response::{Handler, NoMessages, Outcome, feed};

const FUZZ_VALUE_LIMIT: usize = 1024 * 1024;

fn column(ora_type: u8) -> ColumnInfo {
    ColumnInfo {
        name: "C".to_owned(),
        ora_type,
        csfrm: 1,
        precision: 0,
        scale: 0,
        buffer_size: 22,
        max_size: 22,
        is_nullable: true,
        is_json: false,
        is_oson: false,
        fetch_ora_type: ora_type,
        type_name: None,
    }
}

fn run<H: Handler>(mut handler: H, data: &[u8], caps: &Capabilities) {
    let mut outcome = Outcome::default();
    let _ = feed(&mut handler, &mut outcome, data, caps);
}

fuzz_target!(|data: &[u8]| {
    let Some((&selector, body)) = data.split_first() else {
        return;
    };
    let mut caps = Capabilities::new();
    caps.supports_end_of_response = selector & 1 != 0;
    caps.ttc_field_version = selector >> 3;
    caps.max_value_size = FUZZ_VALUE_LIMIT;
    let columns: Arc<[ColumnInfo]> = [
        ORA_TYPE_NUMBER,
        ORA_TYPE_VARCHAR,
        ORA_TYPE_ROWID,
        ORA_TYPE_UROWID,
        ORA_TYPE_LONG,
        ORA_TYPE_CURSOR,
        ORA_TYPE_OBJECT,
        ORA_TYPE_CLOB,
        ORA_TYPE_JSON,
        ORA_TYPE_VECTOR,
    ]
    .into_iter()
    .map(column)
    .collect();
    run(NoMessages, body, &caps);
    run(ProtocolHandler::default(), body, &caps);
    run(DataTypesHandler, body, &caps);
    run(AuthHandler::default(), body, &caps);
    run(ExecuteHandler::for_query(Some(columns)), body, &caps);
    run(ExecuteHandler::for_query(None), body, &caps);
    run(
        LobHandler::new(
            LobOperation::Read {
                offset: 1,
                amount: 100,
            },
            40,
        ),
        body,
        &caps,
    );
    let mut counting = ExecuteHandler::for_statement(Vec::new());
    counting.has_row_counts = true;
    run(counting, body, &caps);
    run(ExecuteHandler::for_statement(Vec::new()), body, &caps);
});
