#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_common::{ConnectionState, ErrorKind};
use relate_oracle::{Connection, Lob, LobKind, Out};

const LARGE: usize = 3 * 1024 * 1024 + 17;

async fn lob_table(conn: &mut Connection) -> String {
    let name = common::unique_name("LOBS").to_uppercase();
    conn.execute(
        &format!("create table {name} (id number primary key, c clob, n nclob, b blob)"),
        &[],
    )
    .await
    .unwrap();
    name
}

fn text(len: usize) -> String {
    (0..len)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect()
}

#[tokio::test]
async fn should_streamLargeLobs_when_fetchedAsLocators() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = lob_table(&mut conn).await;
    let body = text(LARGE);
    let bytes: Vec<u8> = (0..LARGE).map(|i| (i % 251) as u8).collect();
    conn.execute(
        &format!(
            "insert into {name} (id, c, n, b) values (1, empty_clob(), empty_clob(), empty_blob())"
        ),
        &[],
    )
    .await
    .unwrap();

    let row = conn
        .query_one(
            &format!("select c, n, b from {name} where id = 1 for update"),
            &[],
        )
        .lob_locators()
        .await
        .unwrap();
    let mut clob: Lob = row.get("C").unwrap();
    let mut nclob: Lob = row.get("N").unwrap();
    let mut blob: Lob = row.get("B").unwrap();
    for (index, piece) in body.as_bytes().chunks(1 << 20).enumerate() {
        let piece = std::str::from_utf8(piece).unwrap();
        conn.write_clob(&mut clob, 1 + (index as u64) * (1 << 20), piece)
            .await
            .unwrap();
    }
    conn.write_clob(&mut nclob, 1, "héllo ünïcode 🦀")
        .await
        .unwrap();
    for (index, piece) in bytes.chunks(1 << 20).enumerate() {
        conn.write_blob(&mut blob, 1 + (index as u64) * (1 << 20), piece)
            .await
            .unwrap();
    }
    conn.commit().await.unwrap();

    let row = conn
        .query_one(&format!("select c, n, b from {name} where id = 1"), &[])
        .lob_locators()
        .await
        .unwrap();
    let mut clob: Lob = row.get("C").unwrap();
    let mut nclob: Lob = row.get("N").unwrap();
    let mut blob: Lob = row.get("B").unwrap();
    let clob_len = conn.lob_length(&mut clob).await.unwrap();
    let read_text = conn.read_clob_to_end(&mut clob).await.unwrap();
    let read_bytes = conn.read_blob_to_end(&mut blob).await.unwrap();
    let middle = conn.read_clob(&mut clob, 27, 3).await.unwrap();
    let national = conn.read_clob_to_end(&mut nclob).await.unwrap();
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert_eq!(clob.kind(), LobKind::Clob);
    assert_eq!(nclob.kind(), LobKind::NClob);
    assert_eq!(clob_len, LARGE as u64);
    assert_eq!(read_text, body);
    assert_eq!(read_bytes, bytes);
    assert_eq!(middle, "abc");
    assert_eq!(national, "héllo ünïcode 🦀");
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_trimLob_when_requested() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = lob_table(&mut conn).await;
    conn.execute(
        &format!("insert into {name} (id, c) values (1, to_clob('abcdefghij'))"),
        &[],
    )
    .await
    .unwrap();

    let row = conn
        .query_one(
            &format!("select c from {name} where id = 1 for update"),
            &[],
        )
        .lob_locators()
        .await
        .unwrap();
    let mut clob: Lob = row.get(0).unwrap();
    conn.trim_lob(&mut clob, 4).await.unwrap();
    let after = conn.read_clob_to_end(&mut clob).await.unwrap();
    conn.rollback().await.unwrap();
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert_eq!(after, "abcd");
}

#[tokio::test]
async fn should_refuseTextDecode_when_columnFetchedAsLocator() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one("select to_clob('x') as c from dual", &[])
        .lob_locators()
        .await
        .unwrap();
    let error = row.get::<String>("C").unwrap_err();
    let inline = conn
        .query_one("select to_clob('x') as c from dual", &[])
        .await
        .unwrap();

    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(inline.get::<String>("C").unwrap(), "x");
    assert!(inline.get::<Lob>("C").is_err());
}

#[tokio::test]
async fn should_returnLocator_when_lobOutBindUsed() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let clob_out = Out::clob();
    let blob_out = Out::blob();

    let values = conn
        .call(
            "begin :1 := to_clob(rpad('q', 4000, 'q')) || to_clob(rpad('r', 4000, 'r')); :2 := to_blob(hextoraw('DEADBEEF')); end;",
            &[&clob_out, &blob_out],
        )
        .await
        .unwrap();
    let mut clob: Lob = values.get(0).unwrap();
    let mut blob: Lob = values.get(1).unwrap();
    let text = conn.read_clob_to_end(&mut clob).await.unwrap();
    let bytes = conn.read_blob_to_end(&mut blob).await.unwrap();
    conn.free_lob(clob).await.unwrap();
    conn.free_lob(blob).await.unwrap();

    assert_eq!(text.len(), 8000);
    assert!(text.starts_with('q') && text.ends_with('r'));
    assert_eq!(bytes, vec![0xDE, 0xAD, 0xBE, 0xEF]);
    conn.query_one("select 1 from dual", &[]).await.unwrap();
}

#[tokio::test]
async fn should_storeLargeValue_when_boundDirectlyToLobColumn() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = lob_table(&mut conn).await;
    let body = text(200_000);
    let bytes: Vec<u8> = (0..150_000).map(|i| (i % 7) as u8).collect();

    conn.execute(
        &format!("insert into {name} (id, c, b) values (:1, :2, :3)"),
        &[&1, &body, &bytes],
    )
    .await
    .unwrap();
    let row = conn
        .query_one(&format!("select c, b from {name} where id = 1"), &[])
        .await
        .unwrap();
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert_eq!(row.get::<String>("C").unwrap(), body);
    assert_eq!(row.get::<Vec<u8>>("B").unwrap(), bytes);
}

#[tokio::test]
async fn should_fetchLargeInlineLob_when_valueSpansThousandsOfPackets() {
    let config = common::config()
        .max_value_size(32 * 1024 * 1024)
        .max_message_size(64 * 1024 * 1024);
    let Some(mut conn) = common::connect_with(config).await else {
        return;
    };
    let name = lob_table(&mut conn).await;
    let body = text(16 * 1024 * 1024);
    conn.execute(
        &format!("insert into {name} (id, c) values (1, empty_clob())"),
        &[],
    )
    .await
    .unwrap();
    let row = conn
        .query_one(
            &format!("select c from {name} where id = 1 for update"),
            &[],
        )
        .lob_locators()
        .await
        .unwrap();
    let mut clob: Lob = row.get(0).unwrap();
    for (index, piece) in body.as_bytes().chunks(1 << 20).enumerate() {
        conn.write_clob(
            &mut clob,
            1 + (index as u64) * (1 << 20),
            std::str::from_utf8(piece).unwrap(),
        )
        .await
        .unwrap();
    }
    conn.commit().await.unwrap();

    let started = std::time::Instant::now();
    let fetched = conn
        .query_one(&format!("select c from {name} where id = 1"), &[])
        .await
        .unwrap();
    let elapsed = started.elapsed();
    eprintln!("inline fetch of 16 MiB took {elapsed:?}");
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert_eq!(fetched.get::<String>(0).unwrap().len(), body.len());
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "inline fetch took {elapsed:?}"
    );
}

#[tokio::test]
async fn should_keepSurrogatePairs_when_readBoundarySplitsThem() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let name = lob_table(&mut conn).await;
    let mut body = "a".repeat((1 << 20) - 1);
    body.push('🦀');
    body.push_str("tail");
    conn.execute(
        &format!("insert into {name} (id, n) values (1, empty_clob())"),
        &[],
    )
    .await
    .unwrap();
    let row = conn
        .query_one(
            &format!("select n from {name} where id = 1 for update"),
            &[],
        )
        .lob_locators()
        .await
        .unwrap();
    let mut nclob: Lob = row.get(0).unwrap();
    conn.write_clob(&mut nclob, 1, &body).await.unwrap();

    let whole = conn.read_clob_to_end(&mut nclob).await.unwrap();
    let split = conn.read_clob(&mut nclob, 1 << 20, 1).await.unwrap();
    let inside = conn
        .read_clob(&mut nclob, (1 << 20) + 1, 1)
        .await
        .unwrap_err();
    conn.rollback().await.unwrap();
    conn.execute(&format!("drop table {name} purge"), &[])
        .await
        .unwrap();

    assert_eq!(whole, body);
    assert_eq!(split, "🦀");
    assert_eq!(inside.kind(), ErrorKind::Decode);
    assert!(inside.is_connection_usable());
}

#[tokio::test]
async fn should_refuseWholeRead_when_lobExceedsMaxValueSize() {
    let Some(mut conn) = common::connect_with(common::config().max_value_size(1024)).await else {
        return;
    };

    let row = conn
        .query_one(
            "select to_blob(utl_raw.copies(hextoraw('AB'), 2000)) from dual",
            &[],
        )
        .lob_locators()
        .await
        .unwrap();
    let mut blob: Lob = row.get(0).unwrap();
    let error = conn.read_blob_to_end(&mut blob).await.unwrap_err();
    let piece = conn.read_blob(&mut blob, 1, 100).await.unwrap();

    assert_eq!(error.kind(), ErrorKind::Decode);
    assert_eq!(piece.len(), 100);
}

#[tokio::test]
async fn should_readBfile_when_fileExistsInDirectory() {
    let Some(mut conn) = common::connect().await else {
        return;
    };

    let row = conn
        .query_one(
            "select bfilename('RELATE_DIR', 'hello.txt'), bfilename('RELATE_DIR', 'data.bin'), bfilename('RELATE_DIR', 'missing.bin') from dual",
            &[],
        )
        .await
        .unwrap();
    let mut hello: Lob = row.get(0).unwrap();
    let mut data: Lob = row.get(1).unwrap();
    let mut missing: Lob = row.get(2).unwrap();
    let text = conn.read_blob_to_end(&mut hello).await.unwrap();
    let whole = conn.read_blob_to_end(&mut data).await.unwrap();
    conn.open_bfile(&mut data).await.unwrap();
    let is_open = conn.bfile_is_open(&mut data).await.unwrap();
    let length = conn.lob_length(&mut data).await.unwrap();
    let mut pieces = Vec::new();
    for offset in (1..=length).step_by(65_536) {
        pieces.extend(conn.read_blob(&mut data, offset, 65_536).await.unwrap());
    }
    conn.close_bfile(&mut data).await.unwrap();
    let exists = conn.bfile_exists(&mut missing).await.unwrap();
    let error = conn.read_blob_to_end(&mut missing).await.unwrap_err();

    assert_eq!(hello.kind(), LobKind::Bfile);
    assert_eq!(
        hello.bfile_name().unwrap(),
        ("RELATE_DIR".to_owned(), "hello.txt".to_owned())
    );
    assert_eq!(text, b"hello bfile");
    assert!(is_open);
    assert_eq!(length, 300_000);
    assert_eq!(whole.len(), 300_000);
    assert_eq!(pieces, whole);
    assert!(!exists);
    assert!(error.is_connection_usable(), "{error:?}");
    assert_eq!(conn.state(), ConnectionState::Ready);
}
