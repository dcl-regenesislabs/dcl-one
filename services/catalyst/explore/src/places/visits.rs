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
//! scenes of each 300 s pass), not the whole network. A node whose collector
//! never ran has no rows, and every place answers its mirrored figure.

use std::time::Duration;

use anyhow::{Context, Result};
use chrono::NaiveDateTime;
use sqlx::PgPool;

use crate::jobs::{Jobs, PeriodicCfg};

pub const JOB_NAME: &str = "place-visits";
pub const INTERVAL: Duration = Duration::from_secs(3600);
/// The window `user_visits` counts, as the old scene statistics' `last_30d`.
pub const WINDOW_DAYS: i64 = 30;

/// `$1` the window's start (exclusive), `$2` its end and the stamp. The
/// window selects snapshots through `snapshots_taken_at_idx`, and their
/// occupancy rows through the primary key's `snapshot_id` prefix.
const REFRESH_SQL: &str = r#"
WITH snaps AS (
    SELECT id FROM presence.snapshots WHERE taken_at > $1 AND taken_at <= $2
), seen AS (
    SELECT DISTINCT so.pointer, a.wallet
    FROM presence.scene_occupancy so
    JOIN snaps ON snaps.id = so.snapshot_id
    CROSS JOIN LATERAL jsonb_array_elements_text(so.addresses) AS a(wallet)
    WHERE so.pointer <> '' AND a.wallet <> ''
), pointers AS (
    SELECT DISTINCT pointer FROM seen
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
), fresh AS (
    SELECT m.place_id, count(DISTINCT s.wallet)::int AS visits_30d
    FROM mapped m
    JOIN seen s USING (pointer)
    GROUP BY m.place_id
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
    let (places, removed): (i64, i64) = sqlx::query_as(REFRESH_SQL)
        .bind(start)
        .bind(now)
        .fetch_one(pool)
        .await
        .context("place visits refresh")?;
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
        .bind(at(1))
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

    /// The served `user_visits` and its order read the local count when the
    /// node saw the place, the mirrored figure otherwise, else 0.
    #[tokio::test]
    async fn served_visits_prefer_the_local_count_and_fall_back_to_the_mirror() {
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
        pass(&pool, at(29), &[("1,1", &["0xa", "0xb", "0xc"])]).await;
        refresh(&pool, now).await.unwrap();

        assert_eq!(served(&pool, "seen").await, 3);
        assert_eq!(served(&pool, "mirrored").await, 40);
        assert_eq!(served(&pool, "unknown").await, 0);

        // The list path `POST /api/places?order_by=user_visits` takes.
        let places = super::super::PlacesComponent::new(pool.clone(), "/content", None);
        let (rows, total) = places
            .list_page(&super::super::rows::PlaceListFilters {
                limit: 100,
                order_by: super::super::rows::PlaceOrderBy::UserVisits,
                order_desc: true,
                ids: vec!["seen".into(), "mirrored".into(), "unknown".into()],
                places_table: true,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(total, 3);
        assert_eq!(
            rows.iter()
                .map(|r| (r.id.as_str(), r.user_visits))
                .collect::<Vec<_>>(),
            vec![("mirrored", 40), ("seen", 3), ("unknown", 0)]
        );
        db.drop().await;
    }
}
