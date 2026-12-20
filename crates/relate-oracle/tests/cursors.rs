#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_common::{ConnectionState, ErrorKind};
use relate_oracle::{Out, RefCursor};

#[tokio::test]
async fn should_fetchRows_when_refCursorReturnedAsOutBind() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let cursor_out = Out::cursor();

    let values = conn
        .call(
            "begin open :1 for select level as n, 'row ' || level as label from dual connect by level <= 250; end;",
            &[&cursor_out],
        )
        .await
        .unwrap();
    let cursor: RefCursor = values.get(0).unwrap();
    let rows = conn.fetch_cursor(cursor).await.unwrap();

    assert_eq!(rows.len(), 250);
    assert_eq!(rows[249].get::<i64>("N").unwrap(), 250);
    assert_eq!(rows[0].get::<String>("LABEL").unwrap(), "row 1");
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_fetchNestedRows_when_queryHasCursorColumn() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let rows = conn
        .query(
            "select level as id, cursor(select level * 10 as v from dual connect by level <= 3) as c from dual connect by level <= 2",
            &[],
        )
        .await
        .unwrap();
    let mut totals = Vec::new();
    for row in &rows {
        let nested = conn
            .fetch_cursor(row.get::<RefCursor>("C").unwrap())
            .await
            .unwrap();
        totals.push(nested.iter().map(|r| r.get::<i64>(0).unwrap()).sum::<i64>());
    }

    assert_eq!(rows.len(), 2);
    assert_eq!(totals, vec![60, 60]);
    conn.query_one("select 1 from dual", &[]).await.unwrap();
}

#[tokio::test]
async fn should_returnImplicitResults_when_blockCallsReturnResult() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let mut values = conn
        .call(
            "declare c1 sys_refcursor; c2 sys_refcursor; begin \
             open c1 for select 1 as a from dual union all select 2 from dual; dbms_sql.return_result(c1); \
             open c2 for select 'x' as b from dual; dbms_sql.return_result(c2); end;",
            &[],
        )
        .await
        .unwrap();
    let mut results = values.take_implicit_results().into_iter();
    let first = conn.fetch_cursor(results.next().unwrap()).await.unwrap();
    let second = conn.fetch_cursor(results.next().unwrap()).await.unwrap();

    assert!(results.next().is_none());
    assert_eq!(first.len(), 2);
    assert_eq!(second[0].get::<String>("B").unwrap(), "x");
}

#[tokio::test]
async fn should_keepConnection_when_objectColumnSelected() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let type_name = common::unique_name("RELATE_POINT").to_uppercase();
    conn.execute(
        &format!("create or replace type {type_name} as object (x number, y number)"),
        &[],
    )
    .await
    .unwrap();

    let rows = conn
        .query(
            &format!(
                "select 7 as id, {type_name}(1, 2) as p, cast(null as {type_name}) as q from dual"
            ),
            &[],
        )
        .await
        .unwrap();
    let error = rows[0].get::<String>("P").unwrap_err();
    let follow = conn.query_one("select 8 from dual", &[]).await.unwrap();
    conn.execute(&format!("drop type {type_name}"), &[])
        .await
        .unwrap();

    assert_eq!(rows[0].get::<i64>("ID").unwrap(), 7);
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert!(error.is_connection_usable());
    assert!(rows[0].get_raw("Q").unwrap().is_none());
    assert_eq!(follow.get::<i64>(0).unwrap(), 8);
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_decodeXmlAsText_when_xmlTypeColumnSelected() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let rows = conn
        .query("select 3 as id, xmltype('<a>1</a>') as doc from dual", &[])
        .await
        .unwrap();
    let doc = rows[0].get::<String>("DOC").unwrap();
    let follow = conn.query_one("select 9 from dual", &[]).await.unwrap();

    assert_eq!(rows[0].get::<i64>("ID").unwrap(), 3);
    assert_eq!(doc.trim(), "<a>1</a>");
    assert_eq!(follow.get::<i64>(0).unwrap(), 9);
}

#[tokio::test]
async fn should_reuseConnection_when_manyCursorsFetchedAndClosed() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let cursor_out = Out::cursor();

    for round in 0..60i64 {
        let values = conn
            .call(
                "begin open :1 for select :2 as v from dual; end;",
                &[&cursor_out, &round],
            )
            .await
            .unwrap();
        let rows = conn.fetch_cursor(values.get(0).unwrap()).await.unwrap();
        assert_eq!(rows[0].get::<i64>(0).unwrap(), round);
    }
    let open: i64 = conn
        .query_one(
            "select count(*) from v$open_cursor where sid = sys_context('userenv', 'sid') and sql_text like '%select :2 as v%'",
            &[],
        )
        .await
        .map(|row| row.get(0).unwrap())
        .unwrap_or(0);

    assert!(open < 60, "{open} cursors left open");
}

#[tokio::test]
async fn should_fetchLobColumns_when_refCursorNeedsDefine() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let cursor_out = Out::cursor();

    let values = conn
        .call(
            "begin open :1 for select level as n, to_clob(rpad('x', 4000, 'y')) || to_clob(rpad('z', 1000, 'w')) as body from dual connect by level <= 3; end;",
            &[&cursor_out],
        )
        .await
        .unwrap();
    let rows = conn.fetch_cursor(values.get(0).unwrap()).await.unwrap();

    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2].get::<String>("BODY").unwrap().len(), 5000);
    conn.query_one("select 1 from dual", &[]).await.unwrap();
}

#[tokio::test]
async fn should_refuseStaleCursor_when_serverReusedItsId() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let cursor_out = Out::cursor();
    let block = "begin open :1 for select :2 as v from dual; end;";

    let values = conn.call(block, &[&cursor_out, &1]).await.unwrap();
    let original: RefCursor = values.get(0).unwrap();
    let stale: RefCursor = values.get(0).unwrap();
    let first = conn.fetch_cursor(original).await.unwrap();
    let newer = conn.call(block, &[&cursor_out, &2]).await.unwrap();
    let refused = conn.fetch_cursor(stale).await.unwrap_err();
    let second = conn.fetch_cursor(newer.get(0).unwrap()).await.unwrap();

    assert_eq!(first[0].get::<i64>(0).unwrap(), 1);
    assert!(refused.is_connection_usable());
    assert!(!refused.may_have_reached_server());
    assert_eq!(second[0].get::<i64>(0).unwrap(), 2);
}

#[tokio::test]
async fn should_refuseCursor_when_usedOnAnotherConnection() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let Some(mut other) = common::connect().await else {
        return;
    };

    let values = conn
        .call(
            "begin open :1 for select 1 from dual; end;",
            &[&Out::cursor()],
        )
        .await
        .unwrap();
    let error = other
        .fetch_cursor(values.get(0).unwrap())
        .await
        .unwrap_err();
    let closed_twice = {
        conn.close_cursor(values.get(0).unwrap()).unwrap();
        conn.close_cursor(values.get(0).unwrap())
    };

    assert!(
        error.to_string().contains("different connection"),
        "{error}"
    );
    assert!(closed_twice.is_err());
    conn.query_one("select 1 from dual", &[]).await.unwrap();
}
