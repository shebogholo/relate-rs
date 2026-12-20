#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use relate_postgres::{ConnectionState, Decimal, Interval, Row};

#[tokio::test]
async fn should_runSimpleQuery_when_connected() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one("SELECT 1::int4 AS one, 'x'::text AS letter", &[])
        .await
        .unwrap();

    assert_eq!(row.get::<i32>(0).unwrap(), 1);
    assert_eq!(row.get::<String>("letter").unwrap(), "x");
    assert_eq!(conn.state(), ConnectionState::Ready);
    assert!(conn.server_version().is_some());
    assert!(conn.process_id().is_some());
}

#[tokio::test]
async fn should_roundTripIntegersExactly_when_bindingAndDecoding() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one(
            "SELECT $1::int2, $2::int4, $3::int8, $4::int8",
            &[&i16::MIN, &i32::MAX, &i64::MIN, &7i32],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<i16>(0).unwrap(), i16::MIN);
    assert_eq!(row.get::<i32>(1).unwrap(), i32::MAX);
    assert_eq!(row.get::<i64>(2).unwrap(), i64::MIN);
    assert_eq!(row.get::<i64>(3).unwrap(), 7);
    assert!(row.get::<i32>(2).is_err());
}

#[tokio::test]
async fn should_refuseEncode_when_valueDoesNotFitParameterType() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let error = conn
        .query("SELECT $1::int2", &[&70_000i32])
        .await
        .unwrap_err();

    assert_eq!(error.kind(), relate_postgres::ErrorKind::Encode);
    assert_eq!(conn.state(), ConnectionState::Ready);
    conn.query_one("SELECT 1", &[]).await.unwrap();
}

#[tokio::test]
async fn should_keepNumericExact_when_valueHasManyDigits() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let cases = [
        "0",
        "-0.000001",
        "123456789012345678901234567890.123456789012345678901234567890",
        "99999999999999999999999999999999999999",
        "1e-40",
        "-31415926535.8979323846",
    ];

    for text in cases {
        let value: Decimal = text.parse().unwrap();
        let row = conn
            .query_one("SELECT $1::numeric, $2::text::numeric", &[&value, &text])
            .await
            .unwrap();

        assert_eq!(row.get::<Decimal>(0).unwrap(), value, "bound {text}");
        assert_eq!(
            row.get::<Decimal>(1).unwrap(),
            value,
            "server-parsed {text}"
        );
    }
}

#[tokio::test]
async fn should_refuseLossyDecode_when_numericHasFraction() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one("SELECT 1.5::numeric, 'NaN'::numeric, 42::numeric", &[])
        .await
        .unwrap();

    assert!(row.get::<i64>(0).is_err());
    assert!(row.get::<f64>(0).is_err());
    assert!(row.get::<Decimal>(1).is_err());
    assert_eq!(row.get::<i64>(2).unwrap(), 42);
}

#[tokio::test]
async fn should_roundTripCommonTypes_when_bound() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let bytes: Vec<u8> = vec![0, 1, 2, 255];
    let interval = Interval::new(14, 3, 4_000_005_000);

    let row = conn
        .query_one(
            "SELECT $1::bool, $2::float8, $3::float4, $4::text, $5::bytea, $6::varchar, $7::interval, $8::int4[], $9::text[]",
            &[
                &true,
                &std::f64::consts::PI,
                &1.5f32,
                &"héllo wörld",
                &bytes,
                &"v",
                &interval,
                &vec![Some(1i32), None, Some(3)],
                &vec!["a".to_owned(), "b".to_owned()],
            ],
        )
        .await
        .unwrap();

    assert!(row.get::<bool>(0).unwrap());
    assert_eq!(row.get::<f64>(1).unwrap(), std::f64::consts::PI);
    assert_eq!(row.get::<f32>(2).unwrap(), 1.5);
    assert_eq!(row.get::<&str>(3).unwrap(), "héllo wörld");
    assert_eq!(row.get::<Vec<u8>>(4).unwrap(), bytes);
    assert_eq!(row.get::<String>(5).unwrap(), "v");
    assert_eq!(row.get::<Interval>(6).unwrap(), interval);
    assert_eq!(
        row.get::<Vec<Option<i32>>>(7).unwrap(),
        vec![Some(1), None, Some(3)]
    );
    assert_eq!(row.get::<Vec<String>>(8).unwrap(), vec!["a", "b"]);
}

#[tokio::test]
async fn should_decodeNull_when_targetIsOption() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one("SELECT NULL::int4, $1::text", &[&None::<String>])
        .await
        .unwrap();

    assert_eq!(row.get::<Option<i32>>(0).unwrap(), None);
    assert_eq!(row.get::<Option<String>>(1).unwrap(), None);
    assert!(row.get::<i32>(0).is_err());
}

#[tokio::test]
async fn should_decodeAsText_when_typeHasNoBinaryCodec() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one(
            "SELECT '192.168.0.1/24'::inet, $1::inet::text",
            &[&"10.0.0.1"],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<String>(0).unwrap(), "192.168.0.1/24");
    assert_eq!(row.get::<String>(1).unwrap(), "10.0.0.1/32");
}

#[tokio::test]
async fn should_countAffectedRows_when_executingDml() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("affected");
    conn.batch_execute(&format!(
        "CREATE TEMP TABLE {table} (id int primary key, name text)"
    ))
    .await
    .unwrap();

    let inserted = conn
        .execute(
            &format!("INSERT INTO {table} SELECT g, 'n' || g FROM generate_series(1, 25) g"),
            &[],
        )
        .await
        .unwrap();
    let updated = conn
        .execute(
            &format!("UPDATE {table} SET name = $1 WHERE id <= $2"),
            &[&"x", &10i32],
        )
        .await
        .unwrap();

    assert_eq!(inserted, 25);
    assert_eq!(updated, 10);
}

#[tokio::test]
async fn should_enforceRowCount_when_usingQueryOneAndOpt() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let none = conn.query_opt("SELECT 1 WHERE false", &[]).await.unwrap();
    let many = conn.query_one("SELECT generate_series(1, 2)", &[]).await;

    assert!(none.is_none());
    assert!(many.is_err());
    assert!(many.unwrap_err().is_connection_usable());
}

#[tokio::test]
async fn should_reuseCachedStatement_when_cacheEvicts() {
    let Some(mut conn) = common::connect_with(common::config().statement_cache_size(2)).await
    else {
        return;
    };

    for round in 0..3 {
        for n in 0..5i32 {
            let sql = format!("SELECT {n} + $1::int4");
            let row = conn.query_one(sql.as_str(), &[&round]).await.unwrap();
            assert_eq!(row.get::<i32>(0).unwrap(), n + round);
        }
    }
    let row = conn
        .query_one("SELECT count(*)::int8 FROM pg_prepared_statements", &[])
        .await
        .unwrap();
    assert!(row.get::<i64>(0).unwrap() <= 3);
}

#[tokio::test]
async fn should_reprepare_when_cachedPlanResultTypeChanges() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("replan");
    conn.batch_execute(&format!(
        "CREATE TABLE {table} (id int); INSERT INTO {table} VALUES (1)"
    ))
    .await
    .unwrap();
    let sql = format!("SELECT * FROM {table}");
    conn.query(sql.as_str(), &[]).await.unwrap();

    conn.batch_execute(&format!(
        "ALTER TABLE {table} ADD COLUMN extra text DEFAULT 'e'"
    ))
    .await
    .unwrap();
    let rows = conn.query(sql.as_str(), &[]).await.unwrap();

    assert_eq!(rows[0].len(), 2);
    assert_eq!(rows[0].get::<String>("extra").unwrap(), "e");
    conn.batch_execute(&format!("DROP TABLE {table}"))
        .await
        .unwrap();
}

#[tokio::test]
async fn should_streamAllRows_when_resultIsLargerThanFetchSize() {
    let Some(mut conn) = common::connect_with(common::config().fetch_size(100)).await else {
        return;
    };

    let mut stream = conn
        .query_stream("SELECT g FROM generate_series(1, 10000) g", &[])
        .await
        .unwrap();
    let mut sum = 0i64;
    let mut count = 0;
    while let Some(row) = stream.try_next().await.unwrap() {
        sum += i64::from(row.get::<i32>(0).unwrap());
        count += 1;
    }

    assert_eq!(count, 10_000);
    assert_eq!(sum, 50_005_000);
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_recoverConnection_when_streamDroppedEarly() {
    let Some(mut conn) = common::connect_with(common::config().fetch_size(10)).await else {
        return;
    };

    {
        let mut stream = conn
            .query_stream("SELECT g FROM generate_series(1, 100000) g", &[])
            .await
            .unwrap();
        stream.try_next().await.unwrap();
    }
    assert_eq!(conn.state(), ConnectionState::NeedsRecovery);
    let row = conn.query_one("SELECT 7", &[]).await.unwrap();

    assert_eq!(row.get::<i32>(0).unwrap(), 7);
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_runAllStatements_when_pipelined() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("pipe");
    conn.batch_execute(&format!("CREATE TEMP TABLE {table} (id int)"))
        .await
        .unwrap();
    let insert = format!("INSERT INTO {table} VALUES ($1)");
    let count = format!("SELECT count(*)::int8 FROM {table}");

    let results = conn
        .pipeline()
        .add(&insert, &[&1i32])
        .add(&insert, &[&2i32])
        .add(&count, &[])
        .await
        .unwrap();

    assert_eq!(results.len(), 3);
    assert_eq!(results[0].affected, 1);
    assert_eq!(results[2].rows[0].get::<i64>(0).unwrap(), 2);
}

#[tokio::test]
async fn should_rollBackWholePipeline_when_oneStatementFails() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("pipefail");
    conn.batch_execute(&format!("CREATE TABLE {table} (id int primary key)"))
        .await
        .unwrap();
    let insert = format!("INSERT INTO {table} VALUES ($1)");

    let error = conn
        .pipeline()
        .add(&insert, &[&1i32])
        .add(&insert, &[&1i32])
        .add(&insert, &[&2i32])
        .await
        .unwrap_err();
    let count: i64 = conn
        .query_one(&format!("SELECT count(*)::int8 FROM {table}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();

    assert_eq!(error.kind(), relate_postgres::ErrorKind::UniqueViolation);
    assert_eq!(error.as_database().unwrap().row_offset, Some(1));
    assert_eq!(count, 0);
    conn.batch_execute(&format!("DROP TABLE {table}"))
        .await
        .unwrap();
}

#[tokio::test]
async fn should_copyRowsInAndOut_when_usingCopy() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("copy");
    conn.batch_execute(&format!("CREATE TEMP TABLE {table} (id int, name text)"))
        .await
        .unwrap();

    let mut sink = conn
        .copy_in(&format!("COPY {table} FROM STDIN"))
        .await
        .unwrap();
    for id in 0..1000 {
        sink.send(format!("{id}\tname {id}\n").as_bytes())
            .await
            .unwrap();
    }
    let copied = sink.finish().await.unwrap();
    let mut source = conn
        .copy_out(&format!("COPY {table} TO STDOUT"))
        .await
        .unwrap();
    let mut received = Vec::new();
    while let Some(chunk) = source.next().await.unwrap() {
        received.extend_from_slice(&chunk);
    }

    assert_eq!(copied, 1000);
    assert_eq!(String::from_utf8(received).unwrap().lines().count(), 1000);
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_reportError_when_copyDataIsInvalid() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("copybad");
    conn.batch_execute(&format!("CREATE TEMP TABLE {table} (id int)"))
        .await
        .unwrap();

    let mut sink = conn
        .copy_in(&format!("COPY {table} FROM STDIN"))
        .await
        .unwrap();
    sink.send(b"not a number\n").await.unwrap();
    let error = sink.finish().await.unwrap_err();

    assert_eq!(error.code(), Some("22P02"));
    conn.query_one("SELECT 1", &[]).await.unwrap();
}

#[tokio::test]
async fn should_recover_when_copyInDroppedWithoutFinish() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("copydrop");
    conn.batch_execute(&format!("CREATE TEMP TABLE {table} (id int)"))
        .await
        .unwrap();

    {
        let mut sink = conn
            .copy_in(&format!("COPY {table} FROM STDIN"))
            .await
            .unwrap();
        sink.send(b"1\n").await.unwrap();
    }
    let count: i64 = conn
        .query_one(&format!("SELECT count(*)::int8 FROM {table}"), &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();

    assert_eq!(count, 0);
}

#[tokio::test]
async fn should_deliverNotification_when_listening() {
    let Some(mut listener) = common::connect().await else {
        return;
    };
    let Some(mut notifier) = common::connect().await else {
        return;
    };
    let channel = common::unique_name("chan");
    listener
        .batch_execute(&format!("LISTEN {channel}"))
        .await
        .unwrap();

    notifier
        .execute("SELECT pg_notify($1, $2)", &[&channel, &"hello"])
        .await
        .unwrap();
    let notification = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        listener.next_notification(),
    )
    .await
    .unwrap()
    .unwrap();

    assert_eq!(notification.channel, channel);
    assert_eq!(notification.payload, "hello");
}

#[tokio::test]
async fn should_failOver_when_firstHostIsUnreachable() {
    if std::env::var("RELATE_POSTGRES_URL").is_ok() {
        return;
    }
    let failover: relate_postgres::Config =
        "postgres://relate:relate@127.0.0.1:1,localhost:55417/relate?sslmode=disable"
            .parse()
            .unwrap();

    let Some(mut conn) = common::connect_with(failover).await else {
        return;
    };

    assert_eq!(
        conn.query_one("SELECT 1", &[])
            .await
            .unwrap()
            .get::<i32>(0)
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn should_rejectConnection_when_passwordIsWrong() {
    let Some(_probe) = common::connect().await else {
        return;
    };
    let config = common::config().password("definitely-wrong");

    let error = relate_postgres::Connection::connect(config)
        .await
        .unwrap_err();

    assert_eq!(error.kind(), relate_postgres::ErrorKind::Authentication);
    assert_eq!(error.code(), Some("28P01"));
}

#[tokio::test]
async fn should_closeConnection_when_backendIsTerminated() {
    let Some(mut victim) = common::connect().await else {
        return;
    };
    let Some(mut admin) = common::connect().await else {
        return;
    };
    let pid = victim.process_id().unwrap();

    admin
        .execute("SELECT pg_terminate_backend($1)", &[&pid])
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let error = victim.query("SELECT 1", &[]).await.unwrap_err();

    assert!(matches!(
        error.kind(),
        relate_postgres::ErrorKind::ConnectionLost | relate_postgres::ErrorKind::Other
    ));
    assert!(!error.is_connection_usable());
    assert_eq!(victim.state(), ConnectionState::Closed);
    let again = victim.query("SELECT 1", &[]).await.unwrap_err();
    assert_eq!(again.kind(), relate_postgres::ErrorKind::ConnectionLost);
}

fn column_names(row: &Row) -> Vec<&str> {
    row.columns().iter().map(|column| column.name()).collect()
}

#[tokio::test]
async fn should_describeColumns_when_preparing() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let statement = conn
        .prepare("SELECT $1::int8 AS a, $2::text AS b")
        .await
        .unwrap();
    let row = conn
        .query_one("SELECT 1 AS first, 2 AS second", &[])
        .await
        .unwrap();

    assert_eq!(
        statement.parameters(),
        &[relate_postgres::Type::INT8, relate_postgres::Type::TEXT]
    );
    assert_eq!(statement.columns()[1].name(), "b");
    assert_eq!(column_names(&row), vec!["first", "second"]);
}

#[tokio::test]
async fn should_returnUsableError_when_copyGivenNonCopyStatement() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let error = conn.copy_in("SELECT 1").await.unwrap_err();

    assert!(error.is_connection_usable());
    assert_eq!(conn.state(), ConnectionState::Ready);
    conn.query_one("SELECT 1", &[]).await.unwrap();
}

#[tokio::test]
async fn should_negotiateNewestProtocol_when_serverSupportsIt() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let version: i32 = conn
        .query_one("SELECT current_setting('server_version_num')::int4", &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();

    let expected = if version >= 180_000 { (3, 2) } else { (3, 0) };
    assert_eq!(conn.protocol_version(), expected);
}

#[tokio::test]
async fn should_runEachStatement_when_pipelinedWithoutStatementCache() {
    let Some(mut conn) = common::connect_with(common::config().statement_cache_size(0)).await
    else {
        return;
    };
    let table = common::unique_name("ledger");
    conn.batch_execute(&format!(
        "CREATE TEMP TABLE {table} (id int primary key, balance int)"
    ))
    .await
    .unwrap();
    conn.batch_execute(&format!("INSERT INTO {table} VALUES (1, 500), (2, 500)"))
        .await
        .unwrap();
    let debit = format!("UPDATE {table} SET balance = balance - $1 WHERE id = $2");
    let credit = format!("UPDATE {table} SET balance = balance + $1 WHERE id = $2");

    conn.pipeline()
        .add(&debit, &[&100i32, &1i32])
        .add(&credit, &[&100i32, &2i32])
        .await
        .unwrap();
    let rows = conn
        .query(&format!("SELECT balance FROM {table} ORDER BY id"), &[])
        .await
        .unwrap();
    let balances: Vec<i32> = rows.iter().map(|row| row.get(0).unwrap()).collect();

    assert_eq!(balances, vec![400, 600]);
}

#[tokio::test]
async fn should_closeTemporaryStatements_when_pipelineWithoutCacheFinishes() {
    let Some(mut conn) = common::connect_with(common::config().statement_cache_size(0)).await
    else {
        return;
    };

    for _ in 0..3 {
        conn.pipeline()
            .add("SELECT 1", &[])
            .add("SELECT 2", &[])
            .await
            .unwrap();
    }
    let open: i64 = conn
        .query_one("SELECT count(*)::int8 FROM pg_prepared_statements", &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();

    assert_eq!(open, 0);
}

#[tokio::test]
async fn should_keepNumericScale_when_decoding() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one(
            "SELECT 10.50::numeric(10,2), $1::numeric",
            &[&"7.000".parse::<Decimal>().unwrap()],
        )
        .await
        .unwrap();

    assert_eq!(row.get::<Decimal>(0).unwrap().to_string(), "10.50");
    assert_eq!(row.get::<Decimal>(1).unwrap().to_string(), "7.000");
}

#[tokio::test]
async fn should_closeConnection_when_clientEncodingChanged() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let error = conn
        .batch_execute("SET client_encoding = 'LATIN1'")
        .await
        .unwrap_err();

    assert_eq!(error.kind(), relate_postgres::ErrorKind::Config);
    assert_eq!(conn.state(), ConnectionState::Closed);
}

#[tokio::test]
async fn should_hideCancelSecret_when_debugPrinted() {
    let Some(conn) = common::connect().await else {
        return;
    };

    let printed = format!("{:?}", conn.cancel_token().unwrap());

    assert!(printed.contains("***"), "{printed}");
}
