use std::time::{Duration, Instant};

const DEFAULT_URL: &str = "postgres://relate:relate@localhost:55417/relate?sslmode=disable";
const ROUND_TRIPS: usize = 20_000;
const LARGE_ROWS: i32 = 500_000;
const RUNS: usize = 5;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("RELATE_POSTGRES_URL").unwrap_or_else(|_| DEFAULT_URL.to_owned());
    let mut relate = relate_postgres::Connection::connect(url.parse()?).await?;
    let (tokio_pg, driver) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await?;
    tokio::spawn(driver);

    println!("{:<28} {:>14} {:>14} {:>8}", "benchmark", "relate", "tokio-postgres", "ratio");
    let relate_rt = best_of!(relate_round_trips(&mut relate));
    let tokio_rt = best_of!(tokio_round_trips(&tokio_pg));
    print_row("prepared round trip", ROUND_TRIPS, relate_rt, tokio_rt);
    let relate_large_time = best_of!(relate_large(&mut relate));
    let tokio_large_time = best_of!(tokio_large(&tokio_pg));
    print_row("fetch 500k rows", LARGE_ROWS as usize, relate_large_time, tokio_large_time);
    Ok(())
}

macro_rules! best_of {
    ($call:expr) => {{
        $call.await?;
        let mut best = Duration::MAX;
        for _ in 0..RUNS {
            let started = Instant::now();
            $call.await?;
            best = best.min(started.elapsed());
        }
        best
    }};
}
use best_of;

fn print_row(name: &str, operations: usize, relate: Duration, other: Duration) {
    let rate = |elapsed: Duration| operations as f64 / elapsed.as_secs_f64();
    println!("{name:<28} {:>11.0}/s {:>11.0}/s {:>8.2}", rate(relate), rate(other), rate(relate) / rate(other));
}

async fn relate_round_trips(conn: &mut relate_postgres::Connection) -> Result<(), Box<dyn std::error::Error>> {
    for n in 0..ROUND_TRIPS as i32 {
        let row = conn.query_one("SELECT $1::int4 + 1", &[&n]).await?;
        assert_eq!(row.get::<i32>(0)?, n + 1);
    }
    Ok(())
}

async fn tokio_round_trips(client: &tokio_postgres::Client) -> Result<(), Box<dyn std::error::Error>> {
    let statement = client.prepare("SELECT $1::int4 + 1").await?;
    for n in 0..ROUND_TRIPS as i32 {
        let row = client.query_one(&statement, &[&n]).await?;
        assert_eq!(row.get::<_, i32>(0), n + 1);
    }
    Ok(())
}

async fn relate_large(conn: &mut relate_postgres::Connection) -> Result<(), Box<dyn std::error::Error>> {
    let rows = conn
        .query("SELECT g, 'name ' || g, g::numeric / 7 FROM generate_series(1, $1) g", &[&LARGE_ROWS])
        .await?;
    let mut sum = 0i64;
    for row in &rows {
        sum += i64::from(row.get::<i32>(0)?);
        let _: &str = row.get(1)?;
    }
    assert_eq!(rows.len(), LARGE_ROWS as usize);
    assert!(sum > 0);
    Ok(())
}

async fn tokio_large(client: &tokio_postgres::Client) -> Result<(), Box<dyn std::error::Error>> {
    let rows = client
        .query("SELECT g, 'name ' || g, g::numeric / 7 FROM generate_series(1, $1) g", &[&LARGE_ROWS])
        .await?;
    let mut sum = 0i64;
    for row in &rows {
        sum += i64::from(row.get::<_, i32>(0));
        let _: &str = row.get(1);
    }
    assert_eq!(rows.len(), LARGE_ROWS as usize);
    assert!(sum > 0);
    Ok(())
}
