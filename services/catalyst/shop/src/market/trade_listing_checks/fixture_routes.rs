//! Ordered route pages on a restored catalogue. Each invocation executes one
//! page at the fixture clock, which lets the driver restart PostgreSQL per read.
use crate::market::{catalog, catalogue, nft_reads, orders, readers, shop};
use sqlx::postgres::PgPoolOptions;

#[tokio::test]
#[ignore = "requires a restored catalogue and an explicit route"]
async fn catalogue_fixture_page() {
    let url = std::env::var("CATALOGUE_FIXTURE_URL").expect("CATALOGUE_FIXTURE_URL");
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    let route = std::env::var("CATALOGUE_ROUTE").unwrap();
    let out = std::env::var("CATALOGUE_PAGE_FILE").unwrap();
    let (path, query) = route.split_once('?').unwrap();
    let pairs: Vec<_> = query
        .split('&')
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap();
            (k.to_owned(), v.to_owned())
        })
        .collect();
    // Set on the one connection before the first route access. PostgreSQL logs
    // actual plans and buffers for this invocation, including multi-query reads.
    sqlx::raw_sql(
        "SET default_transaction_read_only=on; SET statement_timeout='5min';
        SET application_name='catalogue_fixture_page';
        SET auto_explain.log_analyze=on; SET auto_explain.log_buffers=on;
        SET auto_explain.log_timing=off; SET auto_explain.log_format=json;
        SET auto_explain.log_min_duration=0",
    )
    .execute(&pool)
    .await
    .unwrap();
    let now = chrono::DateTime::from_timestamp_millis(1_795_795_200_000).unwrap();
    let state = super::super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        super::super::Settings::for_tests(),
    );
    let start = std::time::Instant::now();
    let output = match path {
        "/v3/catalog/unified" => {
            let f = shop::parse_unified_filters(&pairs);
            let mut read = catalogue::begin_unchecked(&state).await;
            read.now = now;
            let rate = crate::types::ManaUsdRate::parse_usd_per_mana("0.3").unwrap();
            match shop::parse_unified_group_by(&pairs) {
                shop::UnifiedGroupBy::Item => {
                    let (page, total) = shop::unified_items(&state, &mut read, &f, rate)
                        .await
                        .unwrap();
                    serde_json::json!({"page":page,"total":total})
                }
                shop::UnifiedGroupBy::Listing => {
                    let (page, total) = shop::unified_listings(&state, &mut read, &f, rate)
                        .await
                        .unwrap();
                    serde_json::json!({"page":page,"total":total})
                }
            }
        }
        "/v1/catalog" => {
            let f = catalog::parse_catalog_filters(&pairs).unwrap();
            let (page, total) = catalog::fixture_catalog_page(&state, &f, now)
                .await
                .unwrap();
            serde_json::json!({"page":page,"total":total})
        }
        "/v1/nfts" => {
            let f = crate::market::nfts::parse_filters(&pairs).unwrap();
            let mut tx = pool.begin().await.unwrap();
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .execute(&mut *tx)
                .await
                .unwrap();
            let (page, total) = nft_reads::list_page_at(
                &state,
                &f,
                f.first.unwrap_or(24),
                f.skip.unwrap_or(0),
                nft_reads::sources_for(&f),
                &mut tx,
                now,
                Default::default(),
            )
            .await
            .unwrap();
            serde_json::json!({"page":page,"total":total})
        }
        "/v1/orders" => {
            let f = orders::parse_filters(&pairs).unwrap();
            let mut tx = pool.begin().await.unwrap();
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .execute(&mut *tx)
                .await
                .unwrap();
            let skip = f.skip.unwrap_or(0);
            let first = f.first.unwrap_or(24);
            let window = first + skip;
            let mut rows =
                orders::book_rows(&mut tx, &state, &f, window, false, now.timestamp_millis())
                    .await
                    .unwrap();
            let total = orders::book_total(
                &mut tx,
                &state,
                &f,
                readers::count_cap(0, window),
                false,
                now.timestamp_millis(),
            )
            .await
            .unwrap();
            let trades = orders::read_trades(&mut tx, &state, &f, now).await.unwrap();
            let total = total + i64::try_from(trades.len()).unwrap();
            rows.extend(trades);
            orders::sort_merged(&mut rows, f.sort_by);
            let page: Vec<_> = rows
                .into_iter()
                .skip(usize::try_from(skip).unwrap())
                .take(usize::try_from(first).unwrap())
                .map(|r| r.order)
                .collect();
            serde_json::json!({"page":page,"total":total})
        }
        _ => panic!("unknown catalogue route {path}"),
    };
    println!("route_ms={:.3}", start.elapsed().as_secs_f64() * 1000.0);
    std::fs::write(out, serde_json::to_vec(&output).unwrap()).unwrap();
}
