#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::time::{Duration, Instant};

use relate_common::{ConnectionState, ErrorKind};

const MEDIUM_QUERY: &str = "select count(*) from (select level from dual connect by level <= 1000), \
     (select level from dual connect by level <= 1000), (select level from dual connect by level <= 60)";

fn rounds() -> u64 {
    std::env::var("RELATE_RACE_ROUNDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(15)
}

#[tokio::test]
async fn should_stayConsistent_when_timeoutRacesWithCompletion() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let started = Instant::now();
    conn.query_one(MEDIUM_QUERY, &[]).await.unwrap();
    let natural = started.elapsed();
    let base = natural.as_millis() as u64;

    for round in 0..rounds() {
        let limit = Duration::from_millis((base * (50 + (round * 37) % 100) / 100).max(1));
        let outcome = conn.query_one(MEDIUM_QUERY, &[]).timeout(limit).await;

        match &outcome {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::Timeout => {
                assert!(
                    error.is_connection_usable() || conn.state() == ConnectionState::Closed,
                    "{error:?}"
                );
            }
            Err(error) => panic!("round {round} with limit {limit:?}: unexpected {error:?}"),
        }
        if conn.state() == ConnectionState::Closed {
            panic!(
                "round {round}: connection closed after timeout {limit:?} (natural {natural:?}): {outcome:?}"
            );
        }
        let follow = conn.query_one("select 7 from dual", &[]).await;
        let row = follow.unwrap_or_else(|error| {
            panic!("round {round}: follow-up failed after timeout {limit:?} (natural {natural:?}); outcome {outcome:?}; error {error:?}")
        });
        assert_eq!(row.get::<i32>(0).unwrap(), 7);
    }
}

#[tokio::test]
async fn should_stayConsistent_when_futureDropRacesWithCompletion() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let started = Instant::now();
    conn.query_one(MEDIUM_QUERY, &[]).await.unwrap();
    let base = started.elapsed().as_millis() as u64;

    for round in 0..rounds() {
        let limit = Duration::from_millis((base * (50 + (round * 53) % 100) / 100).max(1));
        let _ = tokio::time::timeout(limit, conn.query_one(MEDIUM_QUERY, &[])).await;

        let follow = conn.query_one("select 7 from dual", &[]).await;
        let row = follow.unwrap_or_else(|error| {
            panic!("round {round}: follow-up failed after drop at {limit:?}: {error:?}")
        });
        assert_eq!(row.get::<i32>(0).unwrap(), 7);
    }
}
