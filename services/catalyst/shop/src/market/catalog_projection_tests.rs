//! `/v1/catalog`'s legacy listings from the Account listing rows: on one
//! snapshot, the projected statements answer what the book's statements
//! answer, and read no book.

use super::*;
use crate::market::tests::support::OwnDb;
use sqlx::{PgPool, Row};

const OWNER: &str = "0x00000000000000000000000000000000000000a1";
const OTHER: &str = "0x00000000000000000000000000000000000000b2";
/// An Ethereum v1 collection: its tokens name their wearable.
const ETH: &str = "0x00000000000000000000000000000000000000e1";
const POLY: &str = "0x00000000000000000000000000000000000000c1";
/// A Polygon collection whose fold owes a refold.
const OWED: &str = "0x00000000000000000000000000000000000000c2";
/// A Polygon collection whose NFT backfill is pending.
const BACK: &str = "0x00000000000000000000000000000000000000c3";
const VENUE: &str = "0x00000000000000000000000000000000000000f1";
const OTHER_VENUE: &str = "0x00000000000000000000000000000000000000f2";
const FAR: i64 = 4_102_444_800_000;

fn state(pool: &PgPool) -> MarketplaceState {
    MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        super::super::Settings::for_tests(),
    )
}

/// Two collections on each mainnet with listed and unlisted items, a
/// minting one, and every kind of order the live clauses refuse: a seller
/// who no longer owns the token, a transfer past the fold, an expired open
/// order, a contract owing a refold, a contract waiting on its backfill, a
/// Polygon token with no item (its key's item part is empty). Prices in
/// MANA (wei).
async fn seed(pool: &PgPool) {
    let s = ITEM_ID_SHIFT;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.collections
            (network, contract_address, chain_id, name, creator, owner, urn, is_completed,
             is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at)
         VALUES ('ethereum', '{ETH}', 1, 'e', '{OWNER}', '{OWNER}', 'urn:fx:eth', true, true, false, 1, 1, 1, now()),
                ('matic', '{POLY}', 137, 'p', '{OWNER}', '{OWNER}', 'urn:fx:poly', true, true, false, 1, 1, 1, now()),
                ('matic', '{OWED}', 137, 'o', '{OWNER}', '{OWNER}', 'urn:fx:owed', true, true, false, 1, 1, 1, now()),
                ('matic', '{BACK}', 137, 'b', '{OWNER}', '{OWNER}', 'urn:fx:back', true, true, false, 1, 1, 1, now());
         INSERT INTO shop.items
            (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity,
             total_supply, max_supply, available, price, name, category, first_listed_at, sold_at,
             created_at, updated_at, reviewed_at, mirrored_at,
             search_is_collection_approved, search_is_store_minter)
         SELECT network, contract, id, chain, kind, urn, '{OWNER}', 'common', 1, 10, 9,
                price * 1000000000000000000::numeric, 'Fixture', category, listed, sold, 1, 1, 1, now(), true, mint
         FROM (VALUES
             ('ethereum', '{ETH}', 1, 1, 'wearable_v1', 'urn:fx:eth:w1', 90, 'hat', 10::bigint, 5::bigint, false),
             ('ethereum', '{ETH}', 2, 1, 'wearable_v1', 'urn:fx:eth:w2', 90, 'hat', 11, 0, false),
             ('matic', '{POLY}', 1, 137, 'wearable_v2', 'urn:fx:poly:1', 90, 'hat', 12, 7, false),
             ('matic', '{POLY}', 2, 137, 'wearable_v2', 'urn:fx:poly:2', 90, 'hat', 13, 0, false),
             ('matic', '{POLY}', 3, 137, 'emote_v1', 'urn:fx:poly:3', 90, 'emote', 14, 3, false),
             ('matic', '{POLY}', 4, 137, 'wearable_v2', 'urn:fx:poly:4', 90, 'hat', 15, 0, false),
             ('matic', '{POLY}', 5, 137, 'wearable_v2', 'urn:fx:poly:5', 4, 'hat', 16, 9, true),
             ('matic', '{OWED}', 1, 137, 'wearable_v2', 'urn:fx:owed:1', 90, 'hat', 17, 0, false),
             ('matic', '{BACK}', 1, 137, 'wearable_v2', 'urn:fx:back:1', 90, 'hat', 18, 0, false))
             AS i(network, contract, id, chain, kind, urn, price, category, listed, sold, mint);
         INSERT INTO shop.nft
            (network, contract_address, token_id, owner, item_id, wearable_id, minted_block, minted_at,
             transferred_block, transferred_log, transferred_at)
         VALUES ('ethereum', '{ETH}', 1, '{OWNER}', NULL, 'w1', 1, 1, 1, 0, 1),
                ('ethereum', '{ETH}', 2, '{OWNER}', NULL, 'w1', 1, 1, 1, 0, 1),
                ('ethereum', '{ETH}', 3, '{OWNER}', NULL, 'w2', 1, 1, 1, 0, 1),
                ('matic', '{POLY}', {s}::numeric + 1, '{OWNER}', 1, NULL, 1, 1, 1, 0, 1),
                ('matic', '{POLY}', {s}::numeric + 2, '{OTHER}', 1, NULL, 1, 1, 1, 0, 1),
                ('matic', '{POLY}', {s}::numeric + 3, '{OWNER}', 1, NULL, 1, 1, 1, 0, 1),
                ('matic', '{POLY}', 2 * {s}::numeric + 1, '{OWNER}', 2, NULL, 1, 1, 1, 0, 1),
                ('matic', '{POLY}', 2 * {s}::numeric + 2, '{OWNER}', 2, NULL, 1, 1, 1, 0, 1),
                ('matic', '{POLY}', 3 * {s}::numeric + 1, '{OWNER}', 3, NULL, 1, 1, 1, 0, 1),
                ('matic', '{POLY}', 4 * {s}::numeric + 1, '{OWNER}', 4, NULL, 1, 1, 1, 0, 1),
                ('matic', '{POLY}', 5 * {s}::numeric + 1, '{OWNER}', 5, NULL, 1, 1, 1, 0, 1),
                ('matic', '{OWED}', {s}::numeric + 1, '{OWNER}', 1, NULL, 1, 1, 1, 0, 1),
                ('matic', '{BACK}', {s}::numeric + 1, '{OWNER}', 1, NULL, 1, 1, 1, 0, 1),
                ('matic', '{POLY}', 6 * {s}::numeric + 1, '{OWNER}', NULL, NULL, 1, 1, 1, 0, 1);
         CREATE TEMP TABLE fixture_order AS
         SELECT network, contract, token, price * 1000000000000000000::numeric AS price, expires, created
         FROM (VALUES
             -- Item ETH-1: two live orders.
             ('ethereum', '{ETH}', 1::numeric, 50, {FAR}, 100::bigint),
             ('ethereum', '{ETH}', 2, 30, {FAR}, 200),
             -- Item ETH-2: expired.
             ('ethereum', '{ETH}', 3, 1, 1, 210),
             -- Item POLY-1: live, the seller no longer owns, live.
             ('matic', '{POLY}', {s}::numeric + 1, 5, {FAR}, 300),
             ('matic', '{POLY}', {s}::numeric + 2, 1, {FAR}, 310),
             ('matic', '{POLY}', {s}::numeric + 3, 12, {FAR}, 320),
             -- Item POLY-2: transferred past the fold, expired.
             ('matic', '{POLY}', 2 * {s}::numeric + 1, 7, {FAR}, 330),
             ('matic', '{POLY}', 2 * {s}::numeric + 2, 6, 1, 340),
             -- Item POLY-3, an emote: the cheapest listing.
             ('matic', '{POLY}', 3 * {s}::numeric + 1, 2, {FAR}, 350),
             ('matic', '{POLY}', 4 * {s}::numeric + 1, 9, {FAR}, 360),
             -- A minting item, listed above its mint price.
             ('matic', '{POLY}', 5 * {s}::numeric + 1, 30, {FAR}, 370),
             -- A contract owing a refold.
             ('matic', '{OWED}', {s}::numeric + 1, 1, {FAR}, 380),
             -- A contract waiting on its backfill.
             ('matic', '{BACK}', {s}::numeric + 1, 1, {FAR}, 390),
             -- A token with no item.
             ('matic', '{POLY}', 6 * {s}::numeric + 1, 1, {FAR}, 395))
             AS o(network, contract, token, price, expires, created);
         INSERT INTO shop.nft_order
            (network, contract_address, token_id, order_id, marketplace_address, status, seller, price,
             expires_at, created_at, updated_at, updated_block, updated_log)
         SELECT network, contract, token, contract || ':' || token, '{VENUE}', 'open', '{OWNER}', price, expires, created, created, 1, 0
         FROM fixture_order;
         INSERT INTO shop.legacy_order
            (network, marketplace_address, order_id, contract_address, token_id, seller, price, expires_at, status,
             created_block, created_log, created_at, updated_block, updated_log, updated_at)
         SELECT network, '{VENUE}', contract || ':' || token, contract, token, '{OWNER}', price, expires, 'open', 1, 0, created, 1, 0, created
         FROM fixture_order;
         INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, refold_owed)
         VALUES ('matic', '{OWED}', 1, true);
         INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, backfill_from_block)
         VALUES ('matic', '{BACK}', 100, 5);"
    )))
    .execute(pool)
    .await
    .unwrap();
    super::super::owned_items::test_support::publish(
        pool,
        &ChainNet::ALL,
        false,
        std::time::Duration::ZERO,
    )
    .await;
    // A transfer past the published fold (block 100).
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "UPDATE shop.chain_cursor SET last_block = 101 WHERE indexer = 'nft' AND network = 'matic';
         INSERT INTO shop.nft_event
            (network, block_number, log_index, block_time, kind, emitter, contract_address,
             token_id, from_address, to_address)
         VALUES ('matic', 101, 1, 2, 'transfer', '{POLY}', '{POLY}', 2 * {s}::numeric + 1, '{OWNER}', '{OTHER}');"
    )))
    .execute(pool)
    .await
    .unwrap();
}

/// Build the rows and serve them.
async fn serve_rows(pool: &PgPool) {
    let epoch = super::super::account_listing::build(pool).await.unwrap();
    super::super::account_listing::activate(pool, epoch)
        .await
        .unwrap();
}

fn scopes() -> (CatalogScope, CatalogScope) {
    let exact = CatalogScope {
        reads_book: true,
        ..CatalogScope::new(Catalogue::Mainnet, ChainNet::ALL.to_vec())
    };
    let projected = CatalogScope {
        reads_book: true,
        projected: true,
        ..CatalogScope::new(Catalogue::Mainnet, ChainNet::ALL.to_vec())
    };
    (exact, projected)
}

fn filters(raw: &[(&str, &str)]) -> CatalogFilters {
    let pairs: Vec<(String, String)> = raw
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    parse_catalog_filters(&pairs).unwrap()
}

/// The book's whole page statement (no rank probe), and its count statement
/// for an empty page past the end, as `fetch_page_answering` runs them.
async fn book_page(
    read: &mut catalogue::CatalogueRead,
    f: &CatalogFilters,
    scope: &CatalogScope,
) -> (Vec<CatalogItem>, i64) {
    let now = read.now.naive_utc();
    let (sql, args) = build_catalog_page_query(f, false, now, None, false, Some(scope), None);
    let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
        .fetch_all(&mut *read.tx)
        .await
        .unwrap();
    let total = match rows.first() {
        Some(r) => r.get("total"),
        None if clamp_skip(f.skip) > 0 => {
            let (sql, args) =
                build_catalog_page_query(f, false, now, None, true, Some(scope), None);
            sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                .fetch_one(&mut *read.tx)
                .await
                .unwrap()
                .get("total")
        }
        None => 0,
    };
    (rows.iter().map(row_to_item).collect(), total)
}

/// This transaction's reads of `table` so far (scans of it and its indexes).
async fn reads_of(read: &mut catalogue::CatalogueRead, table: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT coalesce(sum(seq_scan + coalesce(idx_scan, 0)), 0)::int8
         FROM pg_stat_xact_user_tables WHERE relid = to_regclass($1)",
    )
    .bind(table)
    .fetch_one(&mut *read.tx)
    .await
    .unwrap()
}

/// Every catalogue page shape that reads the legacy listings: the projected
/// page (the rank probe and its bound-values page, or the item-ordered
/// lookup) equals the book's page, its order, values and total, on one
/// snapshot, and reads no `shop.legacy_order`. The fixture holds every case
/// the live clauses refuse, so equality also proves the projection refuses
/// them.
#[tokio::test]
async fn the_projected_catalog_pages_equal_the_books() {
    let Some(db) = OwnDb::create("catalog_projection").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    serve_rows(pool).await;
    let state = state(pool);
    let (exact, projected) = scopes();
    let mut read = catalogue::begin_unchecked(&state).await;
    let mut shapes = 0;
    for (case, raw) in [
        ("default", vec![]),
        ("cheapest", vec![("sortBy", "cheapest")]),
        ("most expensive", vec![("sortBy", "most_expensive")]),
        ("recently listed", vec![("sortBy", "recently_listed")]),
        (
            "recently sold on sale",
            vec![("sortBy", "recently_sold"), ("isOnSale", "true")],
        ),
        ("on sale", vec![("isOnSale", "true")]),
        ("not on sale", vec![("isOnSale", "false")]),
        (
            "newest on sale",
            vec![("sortBy", "newest"), ("isOnSale", "true")],
        ),
        ("newest", vec![("sortBy", "newest")]),
        ("only listing", vec![("onlyListing", "true")]),
        ("price band", vec![("minPrice", "5"), ("maxPrice", "12")]),
        (
            "price band on sale",
            vec![
                ("minPrice", "3"),
                ("isOnSale", "true"),
                ("sortBy", "recently_listed"),
            ],
        ),
        (
            "contract",
            vec![("contractAddress", POLY), ("sortBy", "cheapest")],
        ),
        (
            "contract newest",
            vec![("contractAddress", POLY), ("sortBy", "newest")],
        ),
        (
            "polygon",
            vec![("network", "MATIC"), ("sortBy", "cheapest")],
        ),
        (
            "ethereum",
            vec![("network", "ETHEREUM"), ("isOnSale", "true")],
        ),
        ("emote", vec![("category", "emote"), ("sortBy", "cheapest")]),
        (
            "wearable on sale",
            vec![("category", "wearable"), ("isOnSale", "true")],
        ),
    ] {
        for (first, skip) in [(20, 0), (2, 0), (2, 2), (3, 4), (2, 40)] {
            let (first, skip) = (first.to_string(), skip.to_string());
            let mut raw = raw.clone();
            raw.extend([("first", first.as_str()), ("skip", skip.as_str())]);
            let f = filters(&raw);
            let book_reads = reads_of(&mut read, "shop.legacy_order").await;
            let row_reads = reads_of(&mut read, "shop.account_listing_token").await;
            let (page, total) = fetch_page(&state, &mut read, &f, false, Some(&projected))
                .await
                .unwrap();
            assert_eq!(
                reads_of(&mut read, "shop.legacy_order").await,
                book_reads,
                "{case} {first}/{skip}: the projected page read the book"
            );
            // An item-ordered page past its items has no rows to look up.
            assert!(
                page.is_empty()
                    || reads_of(&mut read, "shop.account_listing_token").await > row_reads,
                "{case} {first}/{skip}: the projected page read no rows"
            );
            let (expected, expected_total) = book_page(&mut read, &f, &exact).await;
            assert_eq!(total, expected_total, "{case} {first}/{skip}");
            // A page that sorts or filters on listings is answered by the
            // probe alone, its total too: past the last item as well, with
            // no count statement.
            if f.sorts_on_listings() || f.needs_resales() {
                let Ok(Some(ranked)) =
                    rank_catalog_page(&mut read, &f, false, Some(&projected)).await
                else {
                    panic!("{case} {first}/{skip}: the probe did not rank the page");
                };
                assert_eq!(ranked.total, expected_total, "{case} {first}/{skip}");
                assert_eq!(ranked.items.len(), page.len(), "{case} {first}/{skip}");
            }
            assert_eq!(
                serde_json::to_value(&page).unwrap(),
                serde_json::to_value(&expected).unwrap(),
                "{case} {first}/{skip}"
            );
            shapes += usize::from(!page.is_empty());
        }
    }
    assert!(shapes > 40, "too few non-empty pages: {shapes}");
    // The fixture's live listings, by item: ETH-1 (two), POLY-1 (two of
    // three), the emote and POLY-4. The minting POLY-5 is listed too, but
    // `onlyListing` leaves minting items out. The backfill's contract and
    // the token with no item are refused, as the refold's contract is.
    let (page, total) = fetch_page(
        &state,
        &mut read,
        &filters(&[("onlyListing", "true"), ("first", "20")]),
        false,
        Some(&projected),
    )
    .await
    .unwrap();
    assert_eq!(total, 4);
    let counts: Vec<(String, Option<i64>)> =
        page.iter().map(|i| (i.id.clone(), i.listings)).collect();
    assert!(
        counts.contains(&(format!("{ETH}-1"), Some(2))),
        "{counts:?}"
    );
    assert!(
        counts.contains(&(format!("{POLY}-1"), Some(2))),
        "{counts:?}"
    );
    drop(read);
    db.drop().await;
}

/// A fold published for another chain than the catalogue's (a testnet
/// cursor on a mainnet node) gives no listing from the rows, as none from
/// the book: the rows check the fold's chain (`nft_fold.chain_id`) as the
/// book's live clause does. Only Ethereum's listing is left.
#[tokio::test]
async fn a_fold_of_another_chain_lists_nothing_from_the_rows() {
    let Some(db) = OwnDb::create("catalog_projection_chain").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    serve_rows(pool).await;
    sqlx::query(
        "UPDATE shop.chain_cursor SET chain_id = 80002 WHERE indexer = 'nft' AND network = 'matic'",
    )
    .execute(pool)
    .await
    .unwrap();
    let state = state(pool);
    let (exact, projected) = scopes();
    let mut read = catalogue::begin_unchecked(&state).await;
    for raw in [
        vec![("onlyListing", "true")],
        vec![("sortBy", "cheapest")],
        vec![("isOnSale", "true"), ("network", "MATIC")],
    ] {
        let mut raw = raw;
        raw.push(("first", "20"));
        let f = filters(&raw);
        let (page, total) = fetch_page(&state, &mut read, &f, false, Some(&projected))
            .await
            .unwrap();
        let (book, book_total) = book_page(&mut read, &f, &exact).await;
        assert_eq!(total, book_total, "{raw:?}");
        assert_eq!(
            serde_json::to_value(&page).unwrap(),
            serde_json::to_value(&book).unwrap(),
            "{raw:?}"
        );
    }
    let (page, total) = fetch_page(
        &state,
        &mut read,
        &filters(&[("onlyListing", "true"), ("first", "20")]),
        false,
        Some(&projected),
    )
    .await
    .unwrap();
    assert_eq!(total, 1);
    assert_eq!(page[0].id, format!("{ETH}-1"));
    drop(read);
    db.drop().await;
}

/// A token with live orders on two marketplaces: the book counts both, the
/// rows only the token's latest order (`shop.nft_order`), as `/v1/nfts`
/// does. The documented difference, and nothing else differs.
#[tokio::test]
async fn a_token_listed_on_two_marketplaces_counts_once_from_the_rows() {
    let Some(db) = OwnDb::create("catalog_projection_two").await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    let s = ITEM_ID_SHIFT;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.legacy_order
            (network, marketplace_address, order_id, contract_address, token_id, seller, price, expires_at, status,
             created_block, created_log, created_at, updated_block, updated_log, updated_at)
         VALUES ('matic', '{OTHER_VENUE}', 'second', '{POLY}', 4 * {s}::numeric + 1, '{OWNER}',
                 3000000000000000000, {FAR}, 'open', 1, 0, 50, 1, 0, 50);"
    )))
    .execute(pool)
    .await
    .unwrap();
    serve_rows(pool).await;
    let state = state(pool);
    let (exact, projected) = scopes();
    let mut read = catalogue::begin_unchecked(&state).await;
    let f = filters(&[
        ("onlyListing", "true"),
        ("sortBy", "cheapest"),
        ("first", "20"),
    ]);
    let (page, total) = fetch_page(&state, &mut read, &f, false, Some(&projected))
        .await
        .unwrap();
    let (book, book_total) = book_page(&mut read, &f, &exact).await;
    assert_eq!(total, book_total);
    let item = |page: &[CatalogItem]| {
        let item = page
            .iter()
            .find(|i| i.id == format!("{POLY}-4"))
            .expect("the item is listed")
            .clone();
        (
            item.listings,
            item.min_listing_price,
            item.max_listing_price,
        )
    };
    let nine = Some("9000000000000000000".to_owned());
    assert_eq!(item(&page), (Some(1), nine.clone(), nine.clone()));
    assert_eq!(
        item(&book),
        (Some(2), Some("3000000000000000000".to_owned()), nine)
    );
    let others = |page: &[CatalogItem]| {
        page.iter()
            .filter(|i| i.id != format!("{POLY}-4"))
            .map(|i| serde_json::to_value(i).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(others(&page), others(&book));
    drop(read);
    db.drop().await;
}

/// The non-test Rust sources of this crate: (path, text).
fn sources() -> Vec<(String, String)> {
    fn walk(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let name = path.to_string_lossy().into_owned();
                if !name.ends_with("_tests.rs") && !name.ends_with("_parity.rs") {
                    out.push((name, std::fs::read_to_string(&path).unwrap()));
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut out,
    );
    out
}

/// The text of `name`'s body in `source`: from `fn name(` to the next item
/// at column 0.
fn body<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source
        .find(&format!("\nfn {name}("))
        .or_else(|| source.find(&format!("\nasync fn {name}(")))
        .unwrap_or_else(|| panic!("{name} not found"));
    let rest = &source[start + 1..];
    let end = rest.find("\n}\n").map_or(rest.len(), |end| end + 3);
    &rest[..end]
}

/// `source`'s top-level items (functions, constants, ...), each with its
/// first line: split at every line that starts at column 0 with a letter.
fn items(source: &str) -> Vec<(&str, String)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (at, _) in source.match_indices('\n') {
        let next = &source[at + 1..];
        if next.starts_with(|c: char| c.is_ascii_alphabetic()) && !next.starts_with("use ") {
            let item = &source[start..at];
            out.push((
                item.trim_start().lines().next().unwrap_or_default(),
                item.to_owned(),
            ));
            start = at + 1;
        }
    }
    out.push(("", source[start..].to_owned()));
    out
}

/// The catalogue must write or veto in the cursor transaction. Check
/// every production implementation, including generic event adapters and
/// writers outside market, so no new hook can silently bypass that path.
#[test]
fn cursor_only_writers_never_override_the_publication_hook() {
    let mut transactional = Vec::new();
    let mut cursor_only = Vec::new();
    for (path, source) in sources() {
        for (line, body) in items(&source) {
            if !line.starts_with("impl") || !line.contains("ChainIndex for ") {
                continue;
            }
            if body.contains("fn cursor_only_publication(") {
                assert!(
                    !body.contains("fn publish("),
                    "{path}: {line} skips its publication hook"
                );
                cursor_only.push(line.to_owned());
            } else if body.contains("fn publish(") {
                transactional.push(line.to_owned());
            }
        }
    }
    assert!(cursor_only.iter().any(|line| line.contains("NftIndex")));
    for index in ["CollectionsIndex", "CollectionsV1Index"] {
        assert!(
            transactional.iter().any(|line| line.contains(index)),
            "{index} must publish transactionally"
        );
    }
}

/// Only the catalogue's gated reads read the shaped columns of
/// `shop.account_listing_token` (`legacy_price`, `legacy_created_at`). A row
/// of an older shape holds no price, so a reader that skipped
/// `account_listing::catalog_mode` would read wrong values until the reshape
/// ends. In the code, the only item that names the table and a column is
/// `build_projected_orders_cte`; it runs only for a projected scope (the
/// rank probe and the page's projected branch); and a scope is projected
/// only by `catalog_scope`, under `catalog_mode`. In the schema, only the
/// trigger that writes them and the reshape that checks them name them.
/// (Other tables carry columns of the same names: `shop.land_listing`'s, in
/// the same units.)
#[test]
fn only_the_gated_catalogue_reads_read_the_shaped_columns() {
    let columns = ["legacy_price", "legacy_created_at"];
    let mut readers = Vec::new();
    for (path, text) in sources() {
        let file = path.rsplit('/').next().unwrap().to_owned();
        for (head, item) in items(&text) {
            if item.contains("account_listing_token") && columns.iter().any(|c| item.contains(c)) {
                readers.push(format!("{file}: {head}"));
            }
        }
    }
    assert_eq!(readers.len(), 1, "{readers:#?}");
    assert!(
        readers[0].starts_with("catalog.rs: fn build_projected_orders_cte("),
        "{readers:#?}"
    );
    let catalog = include_str!("catalog.rs");
    // Its callers: the probe (only for a projected scope) and the page's
    // projected branch.
    assert_eq!(
        catalog.matches("build_projected_orders_cte(&mut b").count(),
        2
    );
    assert!(
        body(catalog, "build_catalog_projection_probe").contains("build_projected_orders_cte(")
    );
    let page = body(catalog, "build_catalog_page_query");
    let branch = page
        .find("} else if books.projected {")
        .expect("the projected branch");
    assert!(page[branch..].contains("build_projected_orders_cte("));
    let rank = body(catalog, "rank_catalog_page");
    let gate = rank.find("if scope.projected {").expect("the probe's gate");
    assert!(
        rank.find("build_catalog_projection_probe(")
            .is_some_and(|at| at > gate)
    );
    assert_eq!(
        catalog.matches("= build_catalog_projection_probe(").count(),
        1
    );
    // Only `project_listings` makes a scope projected, from `catalog_mode`,
    // and `catalog_scope` runs it for every read (it answers `/v2` itself).
    assert_eq!(catalog.matches("scope.projected = true").count(), 1);
    let gate = body(catalog, "project_listings");
    let mode = gate.find("catalog_mode(").expect("the gate");
    assert!(
        gate.find("scope.projected = true")
            .is_some_and(|at| at > mode)
    );
    assert!(
        body(catalog, "catalog_scope")
            .contains("project_listings(read, &mut scope, is_v2).await?;")
    );
    // The schema: the table, the trigger that writes them, the reshape.
    let schema = include_str!("../../../../../schemas/35_shop_account_listing.sql");
    let named: Vec<&str> = schema
        .split("\nCREATE ")
        .filter(|object| columns.iter().any(|c| object.contains(c)))
        .map(|object| object.split(['(', ' ']).take(2).last().unwrap_or_default())
        .collect();
    assert_eq!(
        named,
        [
            "shop.account_listing_token",
            "shop.account_listing_token_legacy_order",
            "shop.account_listing_reshape_enumerate",
            "shop.account_listing_reshape_finish",
        ],
        "{named:?}"
    );
}

/// A `/v1` page reads the rows only while they serve with this binary's
/// shape (`project_listings`, which `catalog_scope` runs): with rows of an
/// older shape it reads the book and counts `{reason="rows_version",
/// page="catalog"}` once per page fetch, not per gate (a page the cache
/// answers runs the gate and no fetch); once the reshape has finished it
/// reads the rows, counts nothing, and answers the same page. `/v2`, a
/// testnet catalogue and a read without the book never take the rows,
/// before the reshape or after it: a page fetched with each, before the
/// reshape, counts nothing.
#[test]
fn the_catalogue_reads_the_rows_once_they_have_this_shape() {
    let recorder = dcl_metrics::PrometheusBuilder::new().build_recorder();
    let handle = recorder.handle();
    let counted = |reason: &str| {
        handle
            .render()
            .lines()
            .filter(|l| {
                l.starts_with("catalyst_account_listing_exact_reads_total{")
                    && l.contains(&format!("reason=\"{reason}\""))
                    && l.contains("page=\"catalog\"")
            })
            .map(|l| l.rsplit(' ').next().unwrap().parse::<u64>().unwrap())
            .sum::<u64>()
    };
    dcl_metrics::with_local_recorder(&recorder, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let Some(db) = OwnDb::create("catalog_projection_gate").await else {
                    return;
                };
                let pool = &db.pool;
                seed(pool).await;
                let epoch = super::super::account_listing::build(pool).await.unwrap();
                super::super::account_listing::activate(pool, epoch)
                    .await
                    .unwrap();
                sqlx::raw_sql(
                    "UPDATE shop.account_listing_token SET legacy_price = NULL, legacy_created_at = NULL;
                     UPDATE shop.account_listing_state SET rows_version = NULL",
                )
                .execute(pool)
                .await
                .unwrap();
                let state = state(pool);
                let f = filters(&[("sortBy", "cheapest"), ("isOnSale", "true"), ("first", "20")]);
                let page = async || {
                    let mut read = catalogue::begin_unchecked(&state).await;
                    let (mut scope, _) = scopes();
                    if project_listings(&mut read, &mut scope, false).await.is_err() {
                        panic!("the gate's read");
                    }
                    let projected = scope.projected;
                    let Ok(page) = fetch_page(&state, &mut read, &f, false, Some(&scope)).await
                    else {
                        panic!("the catalogue page");
                    };
                    (projected, serde_json::to_value(&page).unwrap())
                };
                // The gate alone, as on a cache hit or a retried read,
                // counts nothing.
                let mut read = catalogue::begin_unchecked(&state).await;
                let (mut scope, _) = scopes();
                if project_listings(&mut read, &mut scope, false).await.is_err() {
                    panic!("the gate's read");
                }
                assert_eq!(scope.fallback, Some("rows_version"));
                drop(scope);
                drop(read);
                assert_eq!(counted("rows_version"), 0);
                let (projected, exact) = page().await;
                assert!(!projected);
                assert_eq!(counted("rows_version"), 1);
                // Two fetches on one gate read the book twice.
                let mut read = catalogue::begin_unchecked(&state).await;
                let (mut scope, _) = scopes();
                if project_listings(&mut read, &mut scope, false).await.is_err() {
                    panic!("the gate's read");
                }
                for _ in 0..2 {
                    if fetch_page(&state, &mut read, &f, false, Some(&scope)).await.is_err() {
                        panic!("the catalogue page");
                    }
                }
                drop(read);
                assert_eq!(counted("rows_version"), 3);
                // Never the rows, and never counted, though a `/v1` mainnet
                // page would be now: `/v2`, the testnet catalogue, a read
                // without the book, each gated and fetched.
                let (exact_scope, _) = scopes();
                let testnet = CatalogScope {
                    reads_book: true,
                    ..CatalogScope::new(Catalogue::Testnet, ChainNet::ALL.to_vec())
                };
                let bookless = CatalogScope::new(Catalogue::Mainnet, ChainNet::ALL.to_vec());
                for (mut scope, is_v2) in [(exact_scope, true), (testnet, false), (bookless, false)] {
                    let mut read = catalogue::begin_unchecked(&state).await;
                    if project_listings(&mut read, &mut scope, is_v2).await.is_err() {
                        panic!("the gate's read");
                    }
                    assert!(!scope.projected, "{:?} v2={is_v2}", scope.catalogue);
                    assert_eq!(scope.fallback, None);
                    if fetch_page(&state, &mut read, &f, is_v2, Some(&scope)).await.is_err() {
                        panic!("the catalogue page, {:?} v2={is_v2}", scope.catalogue);
                    }
                }
                assert_eq!(counted("rows_version"), 3);
                // The reshape, as the build job runs it.
                let keys: i64 =
                    sqlx::query_scalar("SELECT shop.account_listing_reshape_enumerate($1)")
                        .bind(epoch)
                        .fetch_one(pool)
                        .await
                        .unwrap();
                assert!(keys > 0);
                while sqlx::query_scalar::<_, i32>("SELECT shop.account_listing_reshape_page($1, 1024)")
                    .bind(epoch)
                    .fetch_one(pool)
                    .await
                    .unwrap()
                    > 0
                {}
                let finished: bool =
                    sqlx::query_scalar("SELECT shop.account_listing_reshape_finish($1, $2)")
                        .bind(epoch)
                        .bind(super::super::account_listing::ROWS_VERSION)
                        .fetch_one(pool)
                        .await
                        .unwrap();
                assert!(finished);
                let (projected, served) = page().await;
                assert!(projected);
                assert_eq!(served, exact);
                assert_eq!(counted("rows_version"), 3);
                // And still never the rows once they're current: `/v2`, the
                // testnet catalogue, a read without the book.
                let (exact_scope, _) = scopes();
                let testnet = CatalogScope {
                    reads_book: true,
                    ..CatalogScope::new(Catalogue::Testnet, ChainNet::ALL.to_vec())
                };
                let bookless = CatalogScope::new(Catalogue::Mainnet, ChainNet::ALL.to_vec());
                for (mut scope, is_v2) in [(exact_scope, true), (testnet, false), (bookless, false)] {
                    let mut read = catalogue::begin_unchecked(&state).await;
                    if project_listings(&mut read, &mut scope, is_v2).await.is_err() {
                        panic!("the gate's read");
                    }
                    assert!(!scope.projected, "{:?} v2={is_v2}", scope.catalogue);
                    assert_eq!(scope.fallback, None);
                }
                assert_eq!(counted("rows_version"), 3);
                db.drop().await;
            });
    });
}
