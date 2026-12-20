#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_common::{Decimal, ErrorKind};
use relate_oracle::{InOut, Out, Timestamp};

#[tokio::test]
async fn should_returnOutValues_when_blockAssignsThem() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let number_out = Out::number();
    let text_out = Out::varchar(100);
    let time_out = Out::timestamp();
    let double_out = Out::binary_double();

    let values = conn
        .call(
            "begin :1 := :2 * 3; :3 := 'got ' || :2; :4 := timestamp '2024-05-06 07:08:09.5'; :5 := 0.25; end;",
            &[&number_out, &7, &text_out, &time_out, &double_out],
        )
        .await
        .unwrap();

    assert_eq!(values.get::<i64>(0).unwrap(), 21);
    assert_eq!(values.get::<String>(2).unwrap(), "got 7");
    assert_eq!(
        values.get::<Timestamp>(3).unwrap(),
        Timestamp::new(2024, 5, 6, 7, 8, 9, 500_000_000)
    );
    assert_eq!(values.get::<f64>(4).unwrap(), 0.25);
    assert_eq!(values.get::<i64>(1).unwrap_err().kind(), ErrorKind::Decode);
}

#[tokio::test]
async fn should_updateInOutValue_when_blockModifiesIt() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let start = Decimal::from(41);
    let counter = InOut::new(&start, 22);
    let label_seed = "abc";
    let label = InOut::new(&label_seed, 50);

    let values = conn
        .call(
            "begin :1 := :1 + 1; :2 := upper(:2) || '!'; end;",
            &[&counter, &label],
        )
        .await
        .unwrap();

    assert_eq!(values.get::<i64>(0).unwrap(), 42);
    assert_eq!(values.get::<String>(1).unwrap(), "ABC!");
}

#[tokio::test]
async fn should_returnNull_when_outValueNotAssigned() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let out = Out::varchar(10);

    let values = conn.call("begin :1 := null; end;", &[&out]).await.unwrap();

    assert_eq!(values.get::<Option<String>>(0).unwrap(), None);
}

#[tokio::test]
async fn should_reportError_when_outBufferTooSmall() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let out = Out::varchar(2);

    let error = conn
        .call("begin :1 := rpad('x', 100, 'x'); end;", &[&out])
        .await
        .unwrap_err();

    assert!(error.code().is_some(), "{error:?}");
    assert!(error.is_connection_usable());
    assert_eq!(
        conn.query("select 1 from dual", &[]).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn should_reuseCursor_when_blockRunsRepeatedly() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let out = Out::number();

    for value in 0..50i64 {
        let values = conn
            .call("begin :1 := :2 + 100; end;", &[&out, &value])
            .await
            .unwrap();
        assert_eq!(values.get::<i64>(0).unwrap(), value + 100);
    }
}
