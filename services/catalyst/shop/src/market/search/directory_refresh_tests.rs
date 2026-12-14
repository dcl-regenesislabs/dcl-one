//! The creator directory off the request path ([`directory_value`]): an
//! expired directory answers from the kept one while one background refresh
//! reads it anew, in a read scope of its own; a refresh that does not fill its
//! key cools the key down; a directory kept for an hour or none is read by the
//! request. And the statement that parses each profile's avatar once against
//! the one that parsed it on each use, row for row.

use super::*;
use crate::market::readers::RefreshState;
use crate::market::tests::support::state_with_empty_readers;
use serde_json::json;
use sqlx::PgPool;

/// The directory statement as each use of the first avatar read
/// `entity_metadata` itself: the oracle of [`CREATOR_DIRECTORY_SQL`].
const PARSE_PER_USE_DIRECTORY_SQL: &str = "WITH creators AS ( \
       SELECT lower(creator) AS address, count(*)::int8 AS items, count(DISTINCT contract_address)::int8 AS collections \
       FROM shop.items WHERE search_is_collection_approved = true AND creator IS NOT NULL GROUP BY 1 \
     ) \
     SELECT c.address, c.items, c.collections, d.entity_id, \
            NULLIF(trim(d.entity_metadata->'v'->'avatars'->0->>'name'), '') AS name, \
            d.entity_metadata->'v'->'avatars'->0->'avatar'->'snapshots'->>'face256' AS face, \
            EXISTS (SELECT 1 FROM shop.nft n WHERE n.owner = c.address AND n.ens_subdomain IS NOT NULL \
                    AND n.ens_subdomain = d.entity_metadata->'v'->'avatars'->0->>'name') AS claimed, \
            COALESCE((SELECT array_agg(n.ens_subdomain ORDER BY n.minted_block, n.ens_subdomain) FROM shop.nft n \
                      WHERE n.owner = c.address AND n.ens_subdomain IS NOT NULL), '{}') AS names \
     FROM creators c \
     LEFT JOIN content.active_pointers ap ON ap.pointer = c.address \
     LEFT JOIN content.deployments d ON d.entity_id = ap.entity_id";

const CREATOR: &str = "0x00000000000000000000000000000000000000b1";
const ENTITY: &str = "bafyrefresh";

async fn exec(pool: &PgPool, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(pool)
        .await
        .unwrap();
}

/// An approved item of `creator` on its own collection `n`.
async fn item(pool: &PgPool, creator: &str, n: usize) {
    let contract = format!("0x{:040x}", 0xf00 + n);
    sqlx::query(
        "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, \
            name, category, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', $1, 0, 137, 'wearable_v2', $3, $2, 'common', 0, 10, 10, 0, 'Hat', 'hat', true, 1, 1, 1, timezone('UTC', now()))",
    )
    .bind(&contract)
    .bind(creator)
    .bind(format!("urn:decentraland:matic:collections-v2:{contract}:0"))
    .execute(pool)
    .await
    .unwrap();
}

/// The active profile of `address`, deployed with `metadata` as its text
/// (`None`: SQL NULL).
async fn deploy(pool: &PgPool, address: &str, entity: &str, metadata: Option<&str>) {
    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
         VALUES ($1, 'v3', 'profile', $2, $3::json, now(), ARRAY[$1], now(), '[]'::json)",
    )
    .bind(address)
    .bind(entity)
    .bind(metadata)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO content.active_pointers (pointer, entity_id, entity_type) VALUES ($1, $2, 'profile')")
        .bind(address)
        .bind(entity)
        .execute(pool)
        .await
        .unwrap();
}

fn named(name: &str) -> String {
    json!({ "v": { "avatars": [{ "name": name, "avatar": { "snapshots": { "face256": "bafyface" } } }] } })
        .to_string()
}

/// One approved creator whose profile is named "Before", and the mirrors'
/// passes the catalogue gate admits a read on.
async fn setup() -> Option<(PgPool, SharedState)> {
    let pool = crate::db::scratch::isolated_pool(8).await?;
    item(&pool, CREATOR, 0).await;
    deploy(&pool, CREATOR, ENTITY, Some(&named("Before"))).await;
    exec(
        &pool,
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
         SELECT m, n, 'test', timezone('UTC', now()) FROM unnest(ARRAY['collections', 'items']) m \
         CROSS JOIN unnest(ARRAY['ethereum', 'matic']) n",
    )
    .await;
    let state = state_with_empty_readers(Some(pool.clone())).await;
    Some((pool, state))
}

/// Renames the creator's profile in place: a directory read after this
/// names it so.
async fn rename(pool: &PgPool, name: &str) {
    sqlx::query("UPDATE content.deployments SET entity_metadata = $2::json WHERE entity_id = $1")
        .bind(ENTITY)
        .bind(named(name))
        .execute(pool)
        .await
        .unwrap();
}

/// A request's read of the mirrors' copy: filed under `"mirror"`.
async fn read(state: &SharedState) -> Option<CatalogueRead> {
    Some(crate::market::catalogue::begin_unchecked(state).await)
}

/// The creator's name in the directory a request holding `held` is answered.
async fn ask(state: &SharedState, held: &mut Option<CatalogueRead>) -> Option<String> {
    creator_directory(state, held)
        .await
        .unwrap()
        .expect("the directory answers")
        .into_iter()
        .find(|c| c.address == CREATOR)
        .expect("the creator is in the directory")
        .name
}

/// Another session's ACCESS EXCLUSIVE lock on `content.deployments`, held
/// until the transaction ends: the directory statement waits on it.
async fn stall(pool: &PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE content.deployments IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// The directory statements running in this database: each one's
/// `application_name` and what it waits on.
async fn directory_statements(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT application_name, coalesce(wait_event_type, '') FROM pg_stat_activity \
         WHERE datname = current_database() AND pid <> pg_backend_pid() AND state = 'active' \
           AND query LIKE 'WITH creators AS%'",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Polls `done` until it holds, failing past `within`.
async fn eventually(what: &str, within: Duration, mut done: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + within;
    while !done().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{what} within {within:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn series() -> dcl_metrics::PrometheusRecorder {
    dcl_metrics::Registry::new(&[FAMILIES, crate::db::read_scope::FAMILIES])
        .unwrap()
        .builder(dcl_metrics::PrometheusBuilder::new())
        .unwrap()
        .build_recorder()
}

fn assert_rendered(handle: &dcl_metrics::PrometheusHandle, lines: &[&str]) {
    let rendered = handle.render();
    for line in lines {
        assert!(rendered.contains(line), "missing {line}:\n{rendered}");
    }
}

const REFRESH_SCOPE: &str = "read creator-directory refresh";

#[tokio::test]
async fn an_expired_directory_answers_from_the_kept_one_while_one_refresh_reads_it_anew() {
    let Some((pool, state)) = setup().await else {
        return;
    };
    let recorder = series();
    let handle = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let key = directory_key("mirror");
    assert_eq!(
        ask(&state, &mut read(&state).await).await.as_deref(),
        Some("Before")
    );
    rename(&pool, "After").await;
    state.readers.forget(Ttl::M15, &key);
    let lock = stall(&pool).await;
    // Expired: the kept directory answers without waiting on the stalled
    // statement, and the request keeps its read for the rest of its answer.
    let mut held = read(&state).await;
    let name = tokio::time::timeout(Duration::from_secs(2), ask(&state, &mut held))
        .await
        .expect("the kept directory answers at once");
    assert_eq!(name.as_deref(), Some("Before"));
    assert!(held.is_some(), "the request keeps its read");
    drop(held);
    assert_eq!(
        state.readers.refresh_state(&key),
        Some(RefreshState::Running)
    );
    eventually(
        "the refresh waits on the stalled statement, in its own scope",
        Duration::from_secs(5),
        async || {
            directory_statements(&pool).await == [(REFRESH_SCOPE.to_string(), "Lock".to_string())]
        },
    )
    .await;
    // More expired requests: each answers from the kept directory, and none
    // starts another refresh.
    for _ in 0..8 {
        let mut held = read(&state).await;
        let name = tokio::time::timeout(Duration::from_secs(2), ask(&state, &mut held))
            .await
            .expect("the kept directory answers at once");
        assert_eq!(name.as_deref(), Some("Before"));
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        directory_statements(&pool).await,
        [(REFRESH_SCOPE.to_string(), "Lock".to_string())],
        "one refresh at a time"
    );
    lock.rollback().await.unwrap();
    eventually(
        "the refresh fills its key",
        Duration::from_secs(10),
        async || state.readers.holds(Ttl::M15, &key),
    )
    .await;
    eventually(
        "the refresh frees its key",
        Duration::from_secs(5),
        async || state.readers.refresh_state(&key).is_none(),
    )
    .await;
    assert_eq!(
        ask(&state, &mut read(&state).await).await.as_deref(),
        Some("After")
    );
    assert_rendered(
        &handle,
        &[
            r#"catalyst_shop_creator_directory_total{answer="computed"} 1"#,
            r#"catalyst_shop_creator_directory_total{answer="kept"} 9"#,
            r#"catalyst_shop_creator_directory_total{answer="fresh"} 1"#,
            r#"catalyst_shop_creator_directory_refresh_seconds_count{outcome="filled"} 1"#,
            r#"dcl_read_requests_total{route="creator-directory refresh"} 1"#,
        ],
    );
}

#[tokio::test]
async fn a_directory_kept_for_an_hour_or_none_is_read_by_the_request() {
    let Some((pool, state)) = setup().await else {
        return;
    };
    let key = directory_key("mirror");
    let cold = |state: &SharedState| {
        let state = Arc::clone(state);
        tokio::spawn(async move { ask(&state, &mut read(&state).await).await })
    };
    for (name, kept) in [("Before", false), ("After", true)] {
        if kept {
            rename(&pool, name).await;
            state.readers.forget(Ttl::M15, &key);
            state.readers.backdate_kept(&key, DIRECTORY_STALE_FOR);
        }
        let lock = stall(&pool).await;
        let request = cold(&state);
        eventually(
            "the request's own statement waits on the stall",
            Duration::from_secs(5),
            async || directory_statements(&pool).await.len() == 1,
        )
        .await;
        assert!(!request.is_finished(), "kept: {kept}: the request waits");
        assert_eq!(state.readers.refresh_state(&key), None, "kept: {kept}");
        lock.rollback().await.unwrap();
        assert_eq!(request.await.unwrap().as_deref(), Some(name));
    }
}

#[tokio::test]
async fn a_kept_directory_answers_through_the_denylist() {
    let Some((_pool, state)) = setup().await else {
        return;
    };
    let recorder = series();
    let handle = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let key = directory_key("mirror");
    assert_eq!(
        ask(&state, &mut read(&state).await).await.as_deref(),
        Some("Before")
    );
    state.readers.forget(Ttl::M15, &key);
    state
        .denylist
        .set_remote("https://registry.example/denylist", [ENTITY.to_string()]);
    let directory = creator_directory(&state, &mut read(&state).await)
        .await
        .unwrap()
        .unwrap();
    let entry = directory.iter().find(|c| c.address == CREATOR).unwrap();
    assert_eq!(
        (entry.name.as_deref(), entry.face.as_deref(), entry.claimed),
        (None, None, false)
    );
    assert_rendered(
        &handle,
        &[r#"catalyst_shop_creator_directory_total{answer="kept"} 1"#],
    );
    eventually("the refresh ends", Duration::from_secs(10), async || {
        state.readers.refresh_state(&key).is_none()
    })
    .await;
}

#[tokio::test]
async fn a_refresh_that_does_not_fill_its_key_cools_it_down_before_another_starts() {
    let Some((pool, state)) = setup().await else {
        return;
    };
    let recorder = series();
    let handle = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let key = directory_key("mirror");
    assert_eq!(
        ask(&state, &mut read(&state).await).await.as_deref(),
        Some("Before")
    );
    // No mirror pass: the catalogue refuses every read the refresh opens.
    exec(&pool, "DELETE FROM shop.mirror_state").await;
    state.readers.forget(Ttl::M15, &key);
    assert_eq!(
        ask(&state, &mut read(&state).await).await.as_deref(),
        Some("Before")
    );
    eventually(
        "the refused refresh cools its key down",
        Duration::from_secs(5),
        async || state.readers.refresh_state(&key) == Some(RefreshState::Cooling),
    )
    .await;
    // Within the cooldown, an expired request answers from the kept
    // directory and starts no refresh: one would be running now, as a
    // refresh is claimed before the request answers.
    assert_eq!(
        ask(&state, &mut read(&state).await).await.as_deref(),
        Some("Before")
    );
    assert_eq!(
        state.readers.refresh_state(&key),
        Some(RefreshState::Cooling)
    );
    // Past it, the next expired request starts one.
    state
        .readers
        .age_refresh_cooldown(&key, DIRECTORY_REFRESH_COOLDOWN);
    assert_eq!(
        ask(&state, &mut read(&state).await).await.as_deref(),
        Some("Before")
    );
    assert_eq!(
        state.readers.refresh_state(&key),
        Some(RefreshState::Running)
    );
    eventually(
        "the second refused refresh cools its key down",
        Duration::from_secs(5),
        async || state.readers.refresh_state(&key) == Some(RefreshState::Cooling),
    )
    .await;
    assert_rendered(
        &handle,
        &[
            r#"catalyst_shop_creator_directory_total{answer="kept"} 3"#,
            r#"catalyst_shop_creator_directory_refresh_seconds_count{outcome="refused"} 2"#,
        ],
    );
}

#[tokio::test]
async fn a_refresh_whose_read_has_other_sources_files_under_them_and_cools_its_key_down() {
    let Some((_pool, state)) = setup().await else {
        return;
    };
    let recorder = series();
    let handle = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    // Started for the sources an earlier read had; the catalogue now
    // serves both networks from the mirrors.
    let gone = directory_key("mirror|index:matic");
    let mirror = directory_key("mirror");
    refresh_in_background(&state, &gone);
    assert_eq!(
        state.readers.refresh_state(&gone),
        Some(RefreshState::Running)
    );
    eventually("the refresh ends", Duration::from_secs(10), async || {
        state.readers.refresh_state(&gone) == Some(RefreshState::Cooling)
    })
    .await;
    assert!(
        state.readers.holds(Ttl::M15, &mirror),
        "filed under its read's sources"
    );
    assert!(
        !state.readers.holds(Ttl::M15, &gone)
            && state
                .readers
                .kept_within(&gone, DIRECTORY_STALE_FOR)
                .is_none(),
        "never under the key that started it"
    );
    assert_eq!(state.readers.refresh_state(&mirror), None);
    // Within the cooldown, the old key starts none.
    refresh_in_background(&state, &gone);
    assert_eq!(
        state.readers.refresh_state(&gone),
        Some(RefreshState::Cooling)
    );
    assert_rendered(
        &handle,
        &[r#"catalyst_shop_creator_directory_refresh_seconds_count{outcome="elsewhere"} 1"#],
    );
}

#[tokio::test]
async fn a_refresh_that_panics_or_is_cancelled_cools_its_key_down() {
    let Some((_pool, state)) = setup().await else {
        return;
    };
    let recorder = series();
    let handle = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let key = directory_key("mirror");
    assert_eq!(
        ask(&state, &mut read(&state).await).await.as_deref(),
        Some("Before")
    );
    state.readers.forget(Ttl::M15, &key);
    let claim = |state: &SharedState| {
        assert!(
            state
                .readers
                .claim_refresh(&key, DIRECTORY_REFRESH_COOLDOWN)
        );
        RefreshClaim {
            state: Arc::clone(state),
            key: key.clone(),
            started: Instant::now(),
            outcome: None,
        }
    };
    // Within the cooldown, an expired request answers from the kept
    // directory and starts none: one would be running now, as a refresh is
    // claimed before the request answers.
    let starts_none = async || {
        assert_eq!(
            state.readers.refresh_state(&key),
            Some(RefreshState::Cooling)
        );
        assert_eq!(
            ask(&state, &mut read(&state).await).await.as_deref(),
            Some("Before")
        );
        assert_eq!(
            state.readers.refresh_state(&key),
            Some(RefreshState::Cooling)
        );
    };
    let panicking = claim(&state);
    let panicked = tokio::spawn(async move {
        let _claim = panicking;
        panic!("a refresh that panics");
    })
    .await;
    assert!(panicked.unwrap_err().is_panic());
    starts_none().await;
    // Past the cooldown, claimed again: this one never ends on its own.
    state
        .readers
        .age_refresh_cooldown(&key, DIRECTORY_REFRESH_COOLDOWN);
    let cancelled = claim(&state);
    let task = tokio::spawn(async move {
        let _claim = cancelled;
        std::future::pending::<()>().await;
    });
    tokio::task::yield_now().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    starts_none().await;
    assert_rendered(
        &handle,
        &[r#"catalyst_shop_creator_directory_refresh_seconds_count{outcome="aborted"} 2"#],
    );
}

/// A request's deadline, far shorter than the refresh's statement bound.
const REQUEST_DEADLINE: Duration = Duration::from_secs(1);
/// How long every connection of the pool is held while the refresh waits for
/// one: past [`REQUEST_DEADLINE`], and enough to tell a bound counted from
/// the refresh's connection from one counted from its claim.
const POOL_HELD: Duration = Duration::from_secs(3);

/// An expired request in a read scope with a 1 s deadline starts a refresh
/// that takes nothing from that scope, and whose statements each get the
/// whole 10 s bound, however long it waited before. The pool sets a
/// connection's `statement_timeout` when it hands the connection over
/// (`read_scope::prepare`), and the refresh's read runs its gate and its
/// directory statement on one connection. So the wait that would come off a
/// deadline is the wait for that connection: every connection is held past
/// the request's deadline, and the directory statement, stalled, is still cut
/// the whole bound after it began, not the bound after the claim. Another
/// session's `statement_timeout` can't be read from outside it, so the cut's
/// timing shows the bound: an unbounded or longer statement would still be
/// waiting.
#[tokio::test]
async fn a_refresh_reads_in_its_own_scope_and_gives_each_statement_the_whole_bound() {
    let Some((pool, state)) = setup().await else {
        return;
    };
    let recorder = series();
    let handle = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let key = directory_key("mirror");
    assert_eq!(
        ask(&state, &mut read(&state).await).await.as_deref(),
        Some("Before")
    );
    state.readers.forget(Ttl::M15, &key);
    let lock = stall(&pool).await;
    let mut held = read(&state).await;
    // Every other connection the pool may open, held: the refresh waits for
    // one until they go back.
    let mut hogs = Vec::new();
    for _ in 2..pool.options().get_max_connections() {
        hogs.push(pool.acquire().await.unwrap());
    }
    let request = crate::db::read_scope::ReadScope::new(
        "/test/search",
        "search-request",
        Some(REQUEST_DEADLINE),
    );
    let claimed = std::time::Instant::now();
    let name = crate::db::read_scope::scope(request, ask(&state, &mut held)).await;
    assert_eq!(
        name.as_deref(),
        Some("Before"),
        "the kept directory answers"
    );
    // Held past the request's deadline: a refresh in the request's scope
    // would get the bound's floor once it has a connection.
    tokio::time::sleep(POOL_HELD).await;
    assert_eq!(
        state.readers.refresh_state(&key),
        Some(RefreshState::Running),
        "the refresh waits for a connection"
    );
    drop(hogs);
    drop(held);
    eventually(
        "the directory statement waits on the stall, in the refresh's own scope",
        Duration::from_secs(5),
        async || {
            directory_statements(&pool).await == [(REFRESH_SCOPE.to_string(), "Lock".to_string())]
        },
    )
    .await;
    // Seen at most one poll after it began.
    let statement_seen = std::time::Instant::now();
    // The stall is never released: the statement bound ends the refresh, and
    // the key cools down.
    let bound = crate::db::read_scope::STATEMENT_BOUND;
    eventually(
        "the statement bound cuts the refresh",
        bound + Duration::from_secs(5),
        async || state.readers.refresh_state(&key) == Some(RefreshState::Cooling),
    )
    .await;
    let since_statement = statement_seen.elapsed();
    let since_claim = claimed.elapsed();
    assert!(
        since_statement >= bound - Duration::from_secs(1)
            && since_statement <= bound + Duration::from_secs(2),
        "the directory statement has the whole bound: cut {since_statement:?} after it began"
    );
    assert!(
        since_claim >= bound + POOL_HELD - Duration::from_secs(1),
        "the bound runs from the statement, not from the claim: cut {since_claim:?} after it"
    );
    assert!(directory_statements(&pool).await.is_empty());
    lock.rollback().await.unwrap();
    assert_rendered(
        &handle,
        &[
            r#"catalyst_shop_creator_directory_refresh_seconds_count{outcome="failed"} 1"#,
            r#"dcl_read_statements_cancelled_total{route="creator-directory refresh",statement="search.creator_directory",reason="statement_bound"} 1"#,
            r#"dcl_read_requests_total{route="creator-directory refresh"} 1"#,
            r#"dcl_read_requests_total{route="/test/search"} 1"#,
        ],
    );
    assert!(
        !handle
            .render()
            .contains(r#"dcl_read_statements_cancelled_total{route="/test/search""#),
        "nothing is cut under the request's route"
    );
}

/// A read the catalogue did not open counts `refused` only when its gate
/// refused a source; a read that failed (`refused: None`: a pool acquire,
/// `BEGIN`, a failed or cut gate statement) counts `failed`.
#[test]
fn a_refused_source_counts_refused_and_a_read_that_failed_counts_failed() {
    let refusal = |refused| catalogue::Refusal {
        refused,
        may_fall_back_to_graph: false,
    };
    assert_eq!(
        RefreshOutcome::of_refusal(&refusal(Some((
            crate::chain_index::source::Source::ItemsMirror,
            "no complete pass".to_string(),
        )))),
        RefreshOutcome::Refused
    );
    assert_eq!(
        RefreshOutcome::of_refusal(&refusal(None)),
        RefreshOutcome::Failed
    );
}

/// The lateral `p` computes the first avatar once per row: one node of the
/// directory statement's plan outputs that expression alone (a `Result` under
/// the nested loop on PostgreSQL 17 and 18). Without `OFFSET 0`, the planner
/// pulls the subquery up, each of the three uses carries the expression
/// inline, and no node does.
#[tokio::test]
async fn the_directory_plan_reads_the_first_avatar_once_per_row() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    let plan: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (VERBOSE, FORMAT JSON) {CREATOR_DIRECTORY_SQL}"
    )))
    .fetch_one(&pool)
    .await
    .unwrap();
    fn nodes<'a>(node: &'a serde_json::Value, all: &mut Vec<&'a serde_json::Value>) {
        all.push(node);
        for child in node["Plans"].as_array().into_iter().flatten() {
            nodes(child, all);
        }
    }
    let mut all = Vec::new();
    nodes(&plan[0]["Plan"], &mut all);
    let avatar_alone = all
        .iter()
        .filter(|node| match node["Output"].as_array().map(Vec::as_slice) {
            Some([only]) => only.as_str().is_some_and(|e| e.contains("'avatars'")),
            _ => false,
        })
        .count();
    assert_eq!(avatar_alone, 1, "{plan:#}");
}

/// The parse-once statement against the parse-per-use one, each row as its
/// text, over the NAME fixture and profiles whose metadata misses or bends
/// every field the statement reads.
#[tokio::test]
async fn the_parse_once_statement_gives_the_parse_per_use_rows_byte_for_byte() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    super::directory_tests::seed(&pool).await;
    let large = format!(
        r#"{{"v":{{"avatars":[{{"name":"Large","avatar":{{"snapshots":{{"face256":"bafylarge"}},"wearables":["{}"]}}}}]}}}}"#,
        "w".repeat(512 * 1024)
    );
    let edges: [(&str, Option<&str>, &[&str]); 16] = [
        ("no avatars", Some(r#"{"v":{}}"#), &[]),
        ("empty avatars", Some(r#"{"v":{"avatars":[]}}"#), &[]),
        ("number v", Some(r#"{"v":5}"#), &[]),
        (
            "array v",
            Some(r#"{"v":[{"avatars":[{"name":"Arrayed"}]}]}"#),
            &["Arrayed"],
        ),
        ("string v", Some(r#"{"v":"text"}"#), &[]),
        ("no v", Some(r#"{"x":1}"#), &[]),
        ("sql null", None, &[]),
        ("json null", Some("null"), &[]),
        ("empty avatar", Some(r#"{"v":{"avatars":[{}]}}"#), &[]),
        (
            "null name, no face",
            Some(r#"{"v":{"avatars":[{"name":null,"avatar":{"snapshots":{}}}]}}"#),
            &[],
        ),
        (
            "string avatar",
            Some(r#"{"v":{"avatars":["Stringed"]}}"#),
            &["Stringed"],
        ),
        (
            "number name",
            Some(r#"{"v":{"avatars":[{"name":5}]}}"#),
            &["5"],
        ),
        (
            "escaped name and face",
            Some(
                r#"{"v": {"avatars": [{"name": "Qué  \"q\"", "avatar": {"snapshots": {"face256": "bafy\/é"}}}]}}"#,
            ),
            &["Qué  \"q\""],
        ),
        (
            "duplicate name",
            Some(r#"{"v":{"avatars":[{"name":"First","name":"Second"}]}}"#),
            &["First", "Second"],
        ),
        (
            "empty name",
            Some(r#"{"v":{"avatars":[{"name":""}]}}"#),
            &[""],
        ),
        ("large avatar", Some(large.as_str()), &["Large"]),
    ];
    for (i, (label, metadata, names)) in edges.iter().enumerate() {
        let creator = format!("0x{:040x}", 0xe00 + i);
        item(&pool, &creator, i).await;
        deploy(&pool, &creator, &format!("bafyedge{i}"), *metadata).await;
        for (j, held) in names.iter().enumerate() {
            sqlx::query(
                "INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
                 VALUES ('ethereum', '0x00000000000000000000000000000000000000ed', $1, $2, $3, 1, 1, 1, 0, 1)",
            )
            .bind(i64::try_from(1000 + 10 * i + j).unwrap())
            .bind(&creator)
            .bind(*held)
            .execute(&pool)
            .await
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        }
    }
    let rows = async |sql: &str| -> Vec<String> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT x::text FROM ({sql}) x ORDER BY x.address"
        )))
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let before = rows(PARSE_PER_USE_DIRECTORY_SQL).await;
    let after = rows(CREATOR_DIRECTORY_SQL).await;
    assert_eq!(
        before.len(),
        super::directory_tests::CREATORS.len() + edges.len()
    );
    for (b, a) in before.iter().zip(&after) {
        assert_eq!(b, a);
    }
    assert_eq!(before, after);
    // The fixture reaches each branch: a claimed name, a NULL one, a face.
    let claimed = |name: &str| {
        after
            .iter()
            .any(|row| row.contains(&format!(",{name},")) && row.contains(",t,"))
    };
    assert!(claimed("Second") && claimed("Large"), "{after:#?}");
    assert!(after.iter().any(|row| row.contains("bafylarge")));
}
