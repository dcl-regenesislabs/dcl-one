use axum::extract::{Request, State};
use axum::http::{StatusCode, header::CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;

use super::SharedState;
use super::deployments::{normalize_query_string, parse_sort};
use super::errors::{AppError, AppResult};
use super::queries::{self, PointerChangesQueryOptions};
use super::query_params::{
    parse_entity_type, parse_query_string, qs_get_filter_array, qs_get_js_bool, qs_get_js_number,
    qs_get_js_timestamp, qs_get_string, to_ordered_query_string,
};
use super::wire_types::{HistoryPagination, PointerChangeDelta, PointerChangesResponse};

/// Peers poll this continuously with identical queries; the 5 s deployments
/// memo (cleared on every commit) serves them one keyset scan per window
/// instead of one per poll.
pub async fn get_pointer_changes(
    State(state): State<SharedState>,
    request: Request,
) -> AppResult<impl IntoResponse> {
    let query_string = request.uri().query().unwrap_or("").to_string();
    let cache_key = format!("pc:{}", normalize_query_string(&query_string));
    let cache_key = state.cache_epoch.key(&cache_key);
    let state_in_fetch = state.clone();
    let body = state
        .deployments_cache
        .get_or_fetch(cache_key, move || async move {
            fetch_pointer_changes(&state_in_fetch, &query_string).await
        })
        .await?;
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(body))
        .expect("a constant status and header always build a response"))
}

fn parse_pointer_changes_options(query_string: &str) -> AppResult<PointerChangesQueryOptions> {
    let params = parse_query_string(query_string);

    let mut entity_types: Vec<String> = Vec::new();
    for raw in qs_get_filter_array(&params, "entityType") {
        match parse_entity_type(&raw) {
            Some(canonical) => entity_types.push(canonical.to_string()),
            None => return Err(AppError::invalid("Found an unrecognized entity type")),
        }
    }
    let from = qs_get_js_timestamp(&params, "from");
    let to = qs_get_js_timestamp(&params, "to");
    let offset = qs_get_js_number(&params, "offset");
    let limit = qs_get_js_number(&params, "limit");
    let last_id = qs_get_string(&params, "lastId").map(|s| s.to_lowercase());
    let include_auth_chain = qs_get_js_bool(&params, "includeAuthChain").unwrap_or(false);

    // Upstream's order: entity types, `offset`, then the sort values.
    if offset.is_some_and(|off| off > 5000) {
        return Err(AppError::invalid(
            "Offset can't be higher than 5000. Please use the 'next' property for pagination.",
        ));
    }
    let (sorting_field, sorting_order) = parse_sort(&params)?;

    Ok(PointerChangesQueryOptions {
        entity_types,
        from,
        to,
        include_auth_chain,
        sorting_field,
        sorting_order,
        offset,
        limit,
        last_id,
    })
}

/// Upstream's `calculateNextRelativePathForPointer`: `toQueryParams` over
/// `{entityTypes, from, to, includeAuthChain, limit, lastId}` in that order,
/// dropping falsy values (`from=0`, `includeAuthChain=false`).
fn next_relative_path(
    options: &PointerChangesQueryOptions,
    last: &PointerChangeDelta,
    limit: i64,
) -> String {
    let mut pairs: Vec<(&str, Vec<String>)> = Vec::new();
    if !options.entity_types.is_empty() {
        pairs.push(("entityType", options.entity_types.clone()));
    }
    if let Some(from) = options.from.filter(|from| *from != 0) {
        pairs.push(("from", vec![from.to_string()]));
    }
    if last.local_timestamp != 0 {
        pairs.push(("to", vec![last.local_timestamp.to_string()]));
    }
    if options.include_auth_chain {
        pairs.push(("includeAuthChain", vec!["true".to_string()]));
    }
    if limit != 0 {
        pairs.push(("limit", vec![limit.to_string()]));
    }
    pairs.push(("lastId", vec![last.entity_id.clone()]));
    format!("?{}", to_ordered_query_string(&pairs))
}

async fn fetch_pointer_changes(state: &SharedState, query_string: &str) -> AppResult<Bytes> {
    let options = parse_pointer_changes_options(query_string)?;
    let result = queries::get_pointer_changes(&state.pool, &options).await?;

    let deltas: Vec<PointerChangeDelta> = result
        .deltas
        .into_iter()
        .filter(|delta| !state.denylist.contains(&delta.entity_id))
        .collect();

    let mut next: Option<String> = None;
    if result.pagination.more_data
        && let Some(last) = deltas.last()
    {
        next = Some(next_relative_path(&options, last, result.pagination.limit));
    }

    let pagination = HistoryPagination {
        offset: result.pagination.offset,
        limit: result.pagination.limit,
        more_data: result.pagination.more_data,
        next,
        last_id: None,
    };

    serde_json::to_vec(&PointerChangesResponse {
        deltas,
        filters: result.filters,
        pagination,
    })
    .map(Bytes::from)
    .map_err(|e| AppError::Internal(e.to_string()))
}

#[allow(
    clippy::cast_precision_loss,
    reason = "test fixtures use small literal values"
)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::support::require_test_db;

    #[test]
    fn invalid_params_are_rejected_before_any_query() {
        let err = parse_pointer_changes_options("entityType=nope").unwrap_err();
        assert_eq!(err.to_string(), "Found an unrecognized entity type");
        assert_eq!(
            parse_pointer_changes_options("offset=5001")
                .unwrap_err()
                .to_string(),
            "Offset can't be higher than 5000. Please use the 'next' property for pagination."
        );
    }

    #[test]
    fn options_follow_the_query_string() {
        let options = parse_pointer_changes_options(
            "entityType=scenes&from=1&to=2&limit=10&includeAuthChain=true&lastId=BafyX",
        )
        .unwrap();
        assert_eq!(options.entity_types, vec!["scene"]);
        assert_eq!(
            (options.from, options.to, options.limit),
            (Some(1), Some(2), Some(10))
        );
        assert!(options.include_auth_chain);
        assert_eq!(options.last_id.as_deref(), Some("bafyx"));
    }

    /// CS-06, CS-08 and CS-21: empty sort values are absent, numbers and
    /// booleans read as `qsGetNumber`/`qsGetBoolean`, and `offset` is checked
    /// before the sort values.
    #[test]
    fn values_and_checks_follow_upstream() {
        let options = parse_pointer_changes_options(
            "sortingField=&sortingOrder=&limit=10abc&from=&includeAuthChain=",
        )
        .unwrap();
        assert_eq!((options.sorting_field, options.sorting_order), (None, None));
        assert_eq!((options.limit, options.from), (Some(10), None));
        assert!(!options.include_auth_chain);
        assert_eq!(
            parse_pointer_changes_options("offset=5001&sortingField=bogus")
                .unwrap_err()
                .to_string(),
            "Offset can't be higher than 5000. Please use the 'next' property for pagination."
        );
    }

    /// CS-09: `next` carries `includeAuthChain=true` after `to`.
    #[test]
    fn next_carries_include_auth_chain() {
        let last = PointerChangeDelta {
            deployment_id: 1,
            entity_type: "scene".into(),
            entity_id: "bafylast".into(),
            pointers: vec![],
            entity_timestamp: 5,
            deployer_address: "0x0".into(),
            version: "v3".into(),
            auth_chain: serde_json::Value::Null,
            local_timestamp: 7,
        };
        let next = |query: &str| {
            next_relative_path(&parse_pointer_changes_options(query).unwrap(), &last, 2)
        };
        assert_eq!(
            next("entityType=scene&entityType=profile&from=3&includeAuthChain=true"),
            "?entityType=scene&entityType=profile&from=3&to=7&includeAuthChain=true&limit=2&lastId=bafylast"
        );
        assert_eq!(next("from=0"), "?to=7&limit=2&lastId=bafylast");
    }

    async fn seed(pool: &sqlx::PgPool, entity_id: &str, local_ms: i64) {
        seed_at(pool, entity_id, local_ms as f64).await;
    }

    async fn seed_at(pool: &sqlx::PgPool, entity_id: &str, local_ms: f64) {
        sqlx::query(
            "INSERT INTO content.deployments
                (deployer_address, version, entity_type, entity_id, entity_metadata, entity_timestamp,
                 entity_pointers, local_timestamp, auth_chain)
             VALUES ('0xDEPLOYER', 'v3', 'scene', $1, NULL, to_timestamp($2 / 1000.0), ARRAY['0,0'],
                     to_timestamp($2 / 1000.0), '[{\"type\":\"SIGNER\",\"payload\":\"0xdeployer\"}]'::json)",
        )
        .bind(entity_id)
        .bind(local_ms)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn get(router: axum::Router, uri: &str) -> serde_json::Value {
        use tower::ServiceExt;
        let resp = router
            .oneshot(Request::get(uri).body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// One ingest flush stamps a whole batch with one `local_timestamp`, so
    /// pages regularly end inside a tie group; the cursor is
    /// `(to, lastId)` and the tie-break is `LOWER(entity_id)`. Walking the
    /// `next` links as the sync client does must visit every row once, in
    /// order, and every delta carries `authChain` with the flag off
    /// (metrics/pointer-changes-auth-chain.md).
    #[tokio::test]
    async fn next_links_walk_an_equal_timestamp_group_once_with_auth_chains() {
        use crate::tests::support::TestNode;
        require_test_db!(Some(node) = TestNode::with_db("pcpage").await);
        let pool = node.state.pool.clone();
        sqlx::query("DELETE FROM content.deployments WHERE entity_id LIKE 'test-pcpage-%'")
            .execute(&pool)
            .await
            .unwrap();
        const TS: i64 = 1_701_234_567_000;
        for id in [
            "test-pcpage-B",
            "test-pcpage-a",
            "test-pcpage-D",
            "test-pcpage-c",
            "test-pcpage-E",
        ] {
            seed(&pool, id, TS).await;
        }
        seed(&pool, "test-pcpage-earlier", TS - 1).await;

        let mut uri = format!("/pointer-changes?from={}&to={TS}&limit=2", TS - 1);
        let mut seen: Vec<(i64, String)> = Vec::new();
        let mut pages = 0;
        loop {
            let body = get(node.router(), &uri).await;
            pages += 1;
            assert_eq!(body["filters"]["includeAuthChain"], false);
            for delta in body["deltas"].as_array().unwrap() {
                let id = delta["entityId"].as_str().unwrap();
                if !id.starts_with("test-pcpage-") {
                    continue;
                }
                assert_eq!(
                    delta["authChain"][0]["type"], "SIGNER",
                    "{id}: authChain is emitted with the flag off"
                );
                seen.push((delta["localTimestamp"].as_i64().unwrap(), id.to_string()));
            }
            match body["pagination"]["next"].as_str() {
                Some(next) => {
                    assert!(body["pagination"]["moreData"].as_bool().unwrap());
                    assert!(next.starts_with(&format!("?from={}&to=", TS - 1)), "{next}");
                    assert!(!next.contains("includeAuthChain"), "{next}");
                    uri = format!("/pointer-changes{next}");
                }
                None => {
                    assert_eq!(body["pagination"]["moreData"], false);
                    break;
                }
            }
            assert!(pages < 10, "next links never terminated");
        }
        assert!(
            pages >= 3,
            "limit=2 over 6 rows needs at least 3 pages, got {pages}"
        );
        let expected: Vec<(i64, String)> = [
            "test-pcpage-E",
            "test-pcpage-D",
            "test-pcpage-c",
            "test-pcpage-B",
            "test-pcpage-a",
        ]
        .iter()
        .map(|id| (TS, id.to_string()))
        .chain(std::iter::once((TS - 1, "test-pcpage-earlier".to_string())))
        .collect();
        assert_eq!(seen, expected);

        sqlx::query("DELETE FROM content.deployments WHERE entity_id LIKE 'test-pcpage-%'")
            .execute(&pool)
            .await
            .unwrap();
    }

    /// Walks pages from `uri`, continuing each with `continue_after(last delta)` while the
    /// server reports more, and answers the `test-pcmicro-` ids in the order seen.
    async fn walk(
        router: axum::Router,
        mut uri: String,
        continue_after: impl Fn(&serde_json::Value, &serde_json::Value) -> String,
    ) -> Vec<String> {
        let mut seen = Vec::new();
        for _ in 0..10 {
            let body = get(router.clone(), &uri).await;
            let deltas = body["deltas"].as_array().unwrap();
            seen.extend(
                deltas
                    .iter()
                    .filter_map(|d| d["entityId"].as_str())
                    .filter(|id| id.starts_with("test-pcmicro-"))
                    .map(str::to_owned),
            );
            if body["pagination"]["moreData"] != true {
                return seen;
            }
            uri = continue_after(deltas.last().unwrap(), &body);
        }
        panic!("pages never ended; seen {seen:?}");
    }

    /// Rows carry microseconds (`now()`) while the wire carries whole milliseconds, and one
    /// flush stamps its whole batch with one `now()`, so pages end inside a group sharing a
    /// sub-millisecond timestamp. Ascending, the sync client continues with `from` + `lastId`
    /// (`sync::pointer_changes`); descending, readers follow `next`. Both walk the
    /// group once: the cursor is the `lastId` row's own timestamp, not the millisecond.
    #[tokio::test]
    async fn keyset_pages_walk_a_sub_millisecond_group_once_in_both_directions() {
        use crate::tests::support::TestNode;
        require_test_db!(Some(node) = TestNode::with_db("pcmicro").await);
        let pool = node.state.pool.clone();
        let wipe = "DELETE FROM content.deployments WHERE entity_id LIKE 'test-pcmicro-%'";
        sqlx::query(wipe).execute(&pool).await.unwrap();
        const TS: i64 = 1_701_234_568_000;
        for id in ["c", "A", "e", "b", "D"] {
            seed_at(&pool, &format!("test-pcmicro-{id}"), TS as f64 + 0.5).await;
        }
        seed(&pool, "test-pcmicro-later", TS + 2).await;
        let window = format!("from={TS}&to={}&limit=2", TS + 10);
        let ascending: Vec<&str> = vec!["A", "b", "c", "D", "e", "later"];

        let asc = walk(
            node.router(),
            format!("/pointer-changes?sortingOrder=ASC&sortingField=localTimestamp&{window}"),
            |last, _| {
                format!(
                    "/pointer-changes?sortingOrder=ASC&sortingField=localTimestamp&from={}&to={}&limit=2&lastId={}",
                    last["localTimestamp"],
                    TS + 10,
                    last["entityId"].as_str().unwrap()
                )
            },
        )
        .await;
        let expected: Vec<String> = ascending
            .iter()
            .map(|id| format!("test-pcmicro-{id}"))
            .collect();
        assert_eq!(asc, expected);

        let desc = walk(
            node.router(),
            format!("/pointer-changes?{window}"),
            |_, body| {
                format!(
                    "/pointer-changes{}",
                    body["pagination"]["next"].as_str().unwrap()
                )
            },
        )
        .await;
        let expected: Vec<String> = expected.into_iter().rev().collect();
        assert_eq!(desc, expected);

        sqlx::query(wipe).execute(&pool).await.unwrap();
    }

    /// The `test-pchorizon-` ids of a page and its `moreData`.
    async fn horizon_page(router: axum::Router, query: &str) -> (Vec<String>, bool) {
        let body = get(router, &format!("/pointer-changes?{query}")).await;
        let ids = body["deltas"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|d| d["entityId"].as_str())
            .filter(|id| id.starts_with("test-pchorizon-"))
            .map(str::to_owned)
            .collect();
        (ids, body["pagination"]["moreData"].as_bool().unwrap())
    }

    /// Needs Postgres (an isolated database: another test's open transaction
    /// would move the horizon). A writer holds the store lock and has stamped
    /// its row with its start; a row committed after it, stamped later, is
    /// withheld until the writer ends, so a reader paging by `local_timestamp`
    /// that resumes from the newest row it saw (`from` + `lastId`, as the sync
    /// client does) still gets the writer's row. The cap applies to an
    /// `entity_timestamp` page too, but that order carries no such guarantee:
    /// the signer sets the entity timestamp, so a row can land behind a cursor
    /// on it at any time.
    #[tokio::test]
    async fn local_timestamp_paging_waits_for_an_open_writer() {
        use crate::tests::support::TestNode;
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
            return;
        };
        let node =
            TestNode::with_pool_settings("pchorizon", pool.clone(), crate::Settings::for_tests())
                .await;
        let insert = "INSERT INTO content.deployments
                (deployer_address, version, entity_type, entity_id, entity_timestamp,
                 entity_pointers, local_timestamp, auth_chain)
             VALUES ('0x0', 'v3', 'scene', $1, to_timestamp(1700000000), ARRAY[$1], now(), '[]')";
        seed(&pool, "test-pchorizon-before", 1_700_000_000_000).await;

        let mut writer = pool.begin().await.unwrap();
        crate::storage::gc::lock_store_shared(&mut writer)
            .await
            .unwrap();
        sqlx::query(insert)
            .bind("test-pchorizon-held")
            .execute(&mut *writer)
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        sqlx::query(insert)
            .bind("test-pchorizon-after")
            .execute(&pool)
            .await
            .unwrap();

        let from = "from=1699999999000";
        let asc = format!("sortingOrder=ASC&sortingField=local_timestamp&{from}");
        let by_entity = format!("sortingOrder=ASC&sortingField=entity_timestamp&{from}");
        for query in [asc.as_str(), from, by_entity.as_str()] {
            let (ids, more) = horizon_page(node.router(), &format!("{query}&limit=1")).await;
            assert_eq!(ids, ["test-pchorizon-before"], "{query}");
            assert!(!more, "{query}: nothing past the horizon is announced");
        }

        // The reader's cursor: the newest row it saw.
        writer.commit().await.unwrap();
        let resume = "sortingOrder=ASC&sortingField=local_timestamp&from=1700000000000\
                      &lastId=test-pchorizon-before&limit=10";
        let (ids, more) = horizon_page(node.router(), resume).await;
        assert_eq!(ids, ["test-pchorizon-held", "test-pchorizon-after"]);
        assert!(!more);
        let (ids, _) = horizon_page(node.router(), &format!("{from}&limit=10")).await;
        assert_eq!(
            ids,
            [
                "test-pchorizon-after",
                "test-pchorizon-held",
                "test-pchorizon-before"
            ]
        );
    }

    /// The `test-pchnext-` ids met following `next` links from `query`.
    async fn walk_next(router: axum::Router, query: &str) -> Vec<String> {
        let mut uri = format!("/pointer-changes?{query}");
        let mut seen = Vec::new();
        for _ in 0..10 {
            let body = get(router.clone(), &uri).await;
            seen.extend(
                body["deltas"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|d| d["entityId"].as_str())
                    .filter(|id| id.starts_with("test-pchnext-"))
                    .map(str::to_owned),
            );
            match body["pagination"]["next"].as_str() {
                Some(next) => uri = format!("/pointer-changes{next}"),
                None => return seen,
            }
        }
        panic!("next links never ended; seen {seen:?}");
    }

    /// Needs Postgres (an isolated database). A reader walks the descending
    /// `next` links while a writer is open: the walk ends at the horizon, with
    /// the rows committed after the writer started left out. Its next walk,
    /// from the newest row it saw, returns the writer's row and those later
    /// ones once the writer commits, so the two walks together hold every row.
    #[tokio::test]
    async fn next_links_resume_past_a_held_back_page_once_the_writer_commits() {
        use crate::tests::support::TestNode;
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
            return;
        };
        let node =
            TestNode::with_pool_settings("pchnext", pool.clone(), crate::Settings::for_tests())
                .await;
        const TS: i64 = 1_700_000_000_000;
        for (offset, id) in [(0, "b1"), (1, "b2"), (2, "b3")] {
            seed(&pool, &format!("test-pchnext-{id}"), TS + offset).await;
        }
        let insert = "INSERT INTO content.deployments
                (deployer_address, version, entity_type, entity_id, entity_timestamp,
                 entity_pointers, local_timestamp, auth_chain)
             VALUES ('0x0', 'v3', 'scene', $1, to_timestamp(1700000000), ARRAY[$1], now(), '[]')";
        let mut writer = pool.begin().await.unwrap();
        crate::storage::gc::lock_store_shared(&mut writer)
            .await
            .unwrap();
        sqlx::query(insert)
            .bind("test-pchnext-held")
            .execute(&mut *writer)
            .await
            .unwrap();
        for id in ["a1", "a2"] {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            sqlx::query(insert)
                .bind(format!("test-pchnext-{id}"))
                .execute(&pool)
                .await
                .unwrap();
        }

        let first = walk_next(node.router(), &format!("from={TS}&limit=2")).await;
        assert_eq!(
            first,
            ["test-pchnext-b3", "test-pchnext-b2", "test-pchnext-b1"]
        );

        writer.commit().await.unwrap();
        let newest = TS + 2;
        let second = walk_next(node.router(), &format!("from={newest}&limit=2")).await;
        assert_eq!(
            second,
            [
                "test-pchnext-a2",
                "test-pchnext-a1",
                "test-pchnext-held",
                "test-pchnext-b3"
            ]
        );
    }
}
