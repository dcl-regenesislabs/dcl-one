//! `user_visits` from this node's presence archive: the distinct wallets the
//! presence collector saw in each Genesis place over the last 30 days,
//! stored in `explore.place_visits` and read by `rows::USER_VISITS_SQL`.
//!
//! The archive (`presence.scene_occupancy`) holds, per collector pass, the
//! wallets in the scene room of each hot scene, keyed by the scene's base
//! parcel. A pass of the leased `place-visits` job (hourly) maps each
//! pointer seen in the window to one enabled non-world place, the one whose
//! base position it is, else one whose positions hold it (the newest
//! deployment first, then the id), and counts the distinct wallets of every
//! pointer mapped to a place. The whole table is replaced in one statement,
//! so readers never see it half written, and a place no longer seen, deleted
//! or disabled drops out on the next pass. Worlds keep the mirrored figure
//! (0 upstream): the archive records worlds by name, not by scene place.
//!
//! The count covers the population this node observes (its own Pulse and
//! LiveKit scene rooms, the realm `PRESENCE_GENESIS_REALM`, the top 100 hot
//! scenes of each collector pass, every `PRESENCE_SNAPSHOT_INTERVAL_SECS`,
//! 300 s by default), not the whole network. The served value therefore
//! prefers a row's mirrored, network-wide figure and uses this count only for
//! a row without one (a place derived from this node's content). A node whose
//! collector never ran has no rows, and such a place answers 0.

use std::time::Duration;

use anyhow::{Context, Result};
use chrono::NaiveDateTime;
use sqlx::PgPool;

use crate::jobs::{Jobs, PeriodicCfg};

pub const JOB_NAME: &str = "place-visits";
pub const INTERVAL: Duration = Duration::from_secs(3600);
/// The window `user_visits` counts, as the old scene statistics' `last_30d`.
pub const WINDOW_DAYS: i64 = 30;

/// This job's own bounds, scoped to its transaction.
const STATEMENT_SETTINGS_SQL: &str = "SELECT set_config('statement_timeout', '300s', true), \
     set_config('work_mem', '64MB', true)";

/// `$1` the window's start (exclusive), `$2` its end and the stamp. The
/// window's first and last snapshot ids, found through `snapshots_pkey` and
/// `snapshots_taken_at_idx`, bound a range scan of the occupancy primary
/// key's `snapshot_id` prefix, so the cost follows the window, not the
/// archive's age; `taken_at` still decides membership. `occ` is read twice
/// (pointers, then pairs) and materialized once.
const REFRESH_SQL: &str = r#"
WITH occ AS MATERIALIZED (
    SELECT so.pointer, so.addresses
    FROM presence.scene_occupancy so
    WHERE so.snapshot_id >= (SELECT min(id) FROM presence.snapshots WHERE taken_at > $1 AND taken_at <= $2)
      AND so.snapshot_id <= (SELECT max(id) FROM presence.snapshots WHERE taken_at > $1 AND taken_at <= $2)
      AND so.taken_at > $1 AND so.taken_at <= $2
      AND so.pointer <> ''
), pointers AS (
    SELECT DISTINCT pointer FROM occ
), cand AS (
    SELECT p.pointer, pl.id, true AS base, pl.deployed_at
    FROM pointers p
    JOIN explore.place pl ON pl.base_position = p.pointer
    WHERE pl.world IS FALSE AND pl.disabled IS FALSE
    UNION ALL
    SELECT p.pointer, pl.id, false AS base, pl.deployed_at
    FROM pointers p
    JOIN explore.place pl ON pl.raw->'positions' @> jsonb_build_array(p.pointer)
    WHERE pl.world IS FALSE AND pl.disabled IS FALSE
), mapped AS (
    SELECT DISTINCT ON (pointer) pointer, id AS place_id
    FROM cand
    ORDER BY pointer, base DESC, deployed_at DESC NULLS LAST, id
), pairs AS (
    SELECT DISTINCT m.place_id, a.wallet
    FROM occ
    JOIN mapped m USING (pointer)
    CROSS JOIN LATERAL jsonb_array_elements_text(occ.addresses) AS a(wallet)
    WHERE a.wallet <> ''
), fresh AS (
    SELECT place_id, count(*)::int AS visits_30d FROM pairs GROUP BY place_id
), upserted AS (
    INSERT INTO explore.place_visits (place_id, visits_30d, computed_at)
    SELECT place_id, visits_30d, $2 FROM fresh
    ON CONFLICT (place_id) DO UPDATE
        SET visits_30d = EXCLUDED.visits_30d, computed_at = EXCLUDED.computed_at
    RETURNING place_id
), removed AS (
    DELETE FROM explore.place_visits pv
    WHERE NOT EXISTS (SELECT 1 FROM upserted u WHERE u.place_id = pv.place_id)
    RETURNING 1
)
SELECT (SELECT count(*) FROM upserted), (SELECT count(*) FROM removed)
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refreshed {
    /// Places with at least one visitor in the window.
    pub places: i64,
    /// Rows of places no longer seen, removed.
    pub removed: i64,
}

/// Recomputes `explore.place_visits` for the window ending at `now`.
pub async fn refresh(pool: &PgPool, now: NaiveDateTime) -> Result<Refreshed> {
    let start = now - chrono::Duration::days(WINDOW_DAYS);
    let mut tx = pool.begin().await.context("place visits begin")?;
    // A job, not a request: the serve pool's 60 s statement_timeout is for
    // the routes. The statement deduplicates every (place, wallet) pair of
    // the window, which `DATABASE.md` "Place visits workload" measures; the
    // bound stays finite so a runaway pass fails into the job's backoff and
    // `last_error`, and the work memory keeps that deduplication in memory.
    sqlx::query(STATEMENT_SETTINGS_SQL)
        .execute(&mut *tx)
        .await
        .context("place visits settings")?;
    let (places, removed): (i64, i64) = sqlx::query_as(REFRESH_SQL)
        .bind(start)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .context("place visits refresh")?;
    tx.commit().await.context("place visits commit")?;
    Ok(Refreshed { places, removed })
}

/// Registers the leased hourly pass, the first one right away (jittered).
pub fn spawn(jobs: &Jobs, pool: PgPool) {
    let cfg = PeriodicCfg::every(INTERVAL)
        .with_jitter(Duration::from_secs(60))
        .with_error_backoff(INTERVAL);
    jobs.spawn_periodic_leased(JOB_NAME, cfg, move |ctx| {
        let pool = pool.clone();
        async move {
            let out = refresh(&pool, chrono::Utc::now().naive_utc()).await?;
            ctx.progress(format!("places {} removed {}", out.places, out.removed));
            Ok(())
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use serde_json::json;

    fn at(day: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 11, day)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
    }

    async fn place(pool: &PgPool, id: &str, base: &str, positions: &[&str], world: bool) {
        place_at(pool, id, base, positions, world, at(1)).await;
    }

    async fn place_at(
        pool: &PgPool,
        id: &str,
        base: &str,
        positions: &[&str],
        world: bool,
        deployed_at: NaiveDateTime,
    ) {
        let raw = json!({
            "positions": positions,
            "world": world,
            "world_name": world.then_some(format!("{id}.dcl.eth")),
        });
        sqlx::query(
            "INSERT INTO explore.place (id, base_position, title, raw, deployed_at) \
             VALUES ($1, $2, $1, $3, $4)",
        )
        .bind(id)
        .bind(base)
        .bind(raw)
        .bind(deployed_at)
        .execute(pool)
        .await
        .unwrap();
    }

    /// One collector pass at `taken_at`: `(pointer, wallets)` per scene.
    async fn pass(pool: &PgPool, taken_at: NaiveDateTime, scenes: &[(&str, &[&str])]) {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO presence.snapshots (taken_at) VALUES ($1) RETURNING id",
        )
        .bind(taken_at)
        .fetch_one(pool)
        .await
        .unwrap();
        for (realm, (pointer, wallets)) in scenes.iter().enumerate() {
            sqlx::query(
                "INSERT INTO presence.scene_occupancy \
                    (snapshot_id, taken_at, pointer, realm, addresses, count) \
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(id)
            .bind(taken_at)
            .bind(pointer)
            .bind(format!("realm-{realm}"))
            .bind(json!(wallets))
            .bind(i32::try_from(wallets.len()).unwrap())
            .execute(pool)
            .await
            .unwrap();
        }
    }

    async fn visits(pool: &PgPool) -> Vec<(String, i32)> {
        sqlx::query_as("SELECT place_id, visits_30d FROM explore.place_visits ORDER BY place_id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    async fn served(pool: &PgPool, id: &str) -> i32 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT {} FROM explore.place_indexed WHERE id = $1",
            super::super::rows::USER_VISITS_SQL
        )))
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// Distinct wallets per place over the window: a wallet seen in many
    /// passes, under two pointers of one place or in two realms counts once;
    /// a pass older than 30 days counts nothing; a pointer that is not a
    /// base position counts for the place whose positions hold it; a world
    /// or a disabled place takes no Genesis visitors.
    #[tokio::test]
    async fn the_rollup_counts_distinct_wallets_per_place_in_the_window() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "place_visits",
            crate::db::scratch::Schema::Full,
            2,
        )
        .await
        else {
            return;
        };
        let pool = db.pool.clone();
        place(&pool, "plaza", "0,0", &["0,0", "0,1", "1,0"], false).await;
        place(&pool, "tower", "5,5", &["5,5"], false).await;
        place(&pool, "quiet", "9,9", &["9,9"], false).await;
        place(&pool, "world-at-origin", "0,0", &["0,0"], true).await;
        place(&pool, "gone", "7,7", &["7,7"], false).await;
        sqlx::query("UPDATE explore.place SET disabled = true WHERE id = 'gone'")
            .execute(&pool)
            .await
            .unwrap();

        let now = at(30);
        // Older than the window: never counted.
        pass(
            &pool,
            at(30) - chrono::Duration::days(31),
            &[("5,5", &["0xold"])],
        )
        .await;
        pass(
            &pool,
            at(10),
            &[("0,0", &["0xa", "0xb"]), ("5,5", &["0xa"])],
        )
        .await;
        // 0xa again at the base, and in another realm; 0xc at a non-base parcel.
        pass(
            &pool,
            at(20),
            &[
                ("0,0", &["0xa"]),
                ("0,0", &["0xa"]),
                ("1,0", &["0xc", "0xa"]),
            ],
        )
        .await;
        pass(&pool, at(29), &[("7,7", &["0xd"]), ("8,8", &["0xe"])]).await;

        let out = refresh(&pool, now).await.unwrap();
        assert_eq!(
            out,
            Refreshed {
                places: 2,
                removed: 0
            }
        );
        assert_eq!(
            visits(&pool).await,
            vec![("plaza".to_string(), 3), ("tower".to_string(), 1)]
        );
        assert_eq!(served(&pool, "world-at-origin").await, 0);

        // Ten days later the 10th's pass leaves the window: the tower drops out.
        let out = refresh(&pool, at(30) + chrono::Duration::days(11))
            .await
            .unwrap();
        assert_eq!(
            out,
            Refreshed {
                places: 1,
                removed: 1
            }
        );
        assert_eq!(visits(&pool).await, vec![("plaza".to_string(), 2)]);
        db.drop().await;
    }

    /// The served `user_visits` and its order read the mirrored figure when
    /// the row has one, this node's count otherwise, else 0: a mirrored place
    /// this node saw a few times keeps the network's figure.
    #[tokio::test]
    async fn served_visits_prefer_the_mirror_and_fill_derived_rows_locally() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "place_visits_served",
            crate::db::scratch::Schema::Full,
            2,
        )
        .await
        else {
            return;
        };
        let pool = db.pool.clone();
        for (id, base, mirrored) in [
            ("seen", "1,1", Some(500)),
            ("mirrored", "2,2", Some(40)),
            ("derived", "4,4", None),
            ("unknown", "3,3", None),
        ] {
            let mut raw = json!({ "positions": [base] });
            if let Some(n) = mirrored {
                raw["user_visits"] = json!(n);
            }
            sqlx::query(
                "INSERT INTO explore.place (id, base_position, title, raw) VALUES ($1, $2, $1, $3)",
            )
            .bind(id)
            .bind(base)
            .bind(raw)
            .execute(&pool)
            .await
            .unwrap();
        }
        let now = at(30);
        pass(
            &pool,
            at(29),
            &[("1,1", &["0xa", "0xb", "0xc"]), ("4,4", &["0xa", "0xd"])],
        )
        .await;
        refresh(&pool, now).await.unwrap();

        assert_eq!(served(&pool, "seen").await, 500);
        assert_eq!(served(&pool, "mirrored").await, 40);
        assert_eq!(served(&pool, "derived").await, 2);
        assert_eq!(served(&pool, "unknown").await, 0);

        // The list path `POST /api/places?order_by=user_visits` takes.
        let places = super::super::PlacesComponent::new(pool.clone(), "/content", None);
        let (rows, total) = places
            .list_page(&super::super::rows::PlaceListFilters {
                limit: 100,
                order_by: super::super::rows::PlaceOrderBy::UserVisits,
                order_desc: true,
                ids: vec![
                    "seen".into(),
                    "mirrored".into(),
                    "derived".into(),
                    "unknown".into(),
                ],
                places_table: true,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(total, 4);
        assert_eq!(
            rows.iter()
                .map(|r| (r.id.as_str(), r.user_visits))
                .collect::<Vec<_>>(),
            vec![
                ("seen", 500),
                ("mirrored", 40),
                ("derived", 2),
                ("unknown", 0)
            ]
        );
        db.drop().await;
    }

    /// Which place a pointer counts for: a base-position match beats a
    /// positions-only match even when the latter is newer; among equal
    /// matches (two enabled places on one base, or two places whose
    /// positions hold the pointer) the newest `deployed_at` wins, then the
    /// smallest id.
    #[tokio::test]
    async fn each_pointer_counts_for_one_place() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "place_visits_mapping",
            crate::db::scratch::Schema::Full,
            2,
        )
        .await
        else {
            return;
        };
        let pool = db.pool.clone();
        // "0,0": the base of `based`, and held by the newer `holder`.
        place_at(&pool, "based", "0,0", &["0,0"], false, at(1)).await;
        place_at(&pool, "holder", "9,9", &["9,9", "0,0"], false, at(5)).await;
        // "2,2": the base of two enabled places; the newer one counts.
        place_at(&pool, "shared-old", "2,2", &["2,2"], false, at(1)).await;
        place_at(&pool, "shared-new", "2,2", &["2,2"], false, at(3)).await;
        // "5,5": nobody's base, held by two places deployed together; the
        // smaller id counts.
        place_at(&pool, "tie-b", "6,6", &["6,6", "5,5"], false, at(2)).await;
        place_at(&pool, "tie-a", "7,7", &["7,7", "5,5"], false, at(2)).await;

        pass(
            &pool,
            at(29),
            &[
                ("0,0", &["0xa"]),
                ("2,2", &["0xa", "0xb"]),
                ("5,5", &["0xa", "0xb", "0xc"]),
            ],
        )
        .await;
        refresh(&pool, at(30)).await.unwrap();
        assert_eq!(
            visits(&pool).await,
            vec![
                ("based".to_string(), 1),
                ("shared-new".to_string(), 2),
                ("tie-a".to_string(), 3),
            ]
        );
        db.drop().await;
    }

    /// A place disabled after a pass counted it loses its row on the next
    /// pass and answers 0 again; the other places keep theirs.
    #[tokio::test]
    async fn a_place_disabled_after_counting_loses_its_row() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "place_visits_disabled",
            crate::db::scratch::Schema::Full,
            2,
        )
        .await
        else {
            return;
        };
        let pool = db.pool.clone();
        place(&pool, "plaza", "0,0", &["0,0"], false).await;
        place(&pool, "tower", "5,5", &["5,5"], false).await;
        pass(&pool, at(20), &[("0,0", &["0xa"]), ("5,5", &["0xb"])]).await;
        refresh(&pool, at(30)).await.unwrap();
        assert_eq!(
            visits(&pool).await,
            vec![("plaza".to_string(), 1), ("tower".to_string(), 1)]
        );
        assert_eq!(served(&pool, "plaza").await, 1);

        sqlx::query("UPDATE explore.place SET disabled = true WHERE id = 'plaza'")
            .execute(&pool)
            .await
            .unwrap();
        let out = refresh(&pool, at(30)).await.unwrap();
        assert_eq!(
            out,
            Refreshed {
                places: 1,
                removed: 1
            }
        );
        assert_eq!(visits(&pool).await, vec![("tower".to_string(), 1)]);
        assert_eq!(served(&pool, "plaza").await, 0);
        db.drop().await;
    }
}
