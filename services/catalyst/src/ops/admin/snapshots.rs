//! Durable snapshot rebuild requests. The response acknowledges queued intent;
//! the leased generator completes only the generation captured for its pass.
//! Controls remain available while operator data writes are disabled.

use std::sync::Arc;

use axum::Router;
use axum::extract::{FromRef, State};

use axum::response::Response;
use axum::routing::post;
use serde_json::json;

use super::SharedState;
use super::api::AdminEnvelope;
use super::auth::AdminSession;
use crate::content::snapshot_gen::SnapshotGenerator;

pub const REGENERATE_PATH: &str = "/admin/api/content/snapshots/regenerate";

#[derive(Clone)]
pub struct SnapshotsState {
    pub admin: SharedState,
    /// `None` when generation is off.
    pub generator: Option<Arc<SnapshotGenerator>>,
}

impl FromRef<SnapshotsState> for SharedState {
    fn from_ref(state: &SnapshotsState) -> Self {
        state.admin.clone()
    }
}

/// The route at its old path, for the integrator to merge beside
/// [`super::router`] (both at the root).
pub fn router(admin: SharedState, generator: Option<Arc<SnapshotGenerator>>) -> Router {
    Router::new()
        .route(REGENERATE_PATH, post(regenerate))
        .with_state(SnapshotsState { admin, generator })
}

pub async fn regenerate(session: AdminSession, State(state): State<SnapshotsState>) -> Response {
    use crate::content::operator_control;
    let outcome =
        super::api::edit_control(&state.admin, &session, "snapshots.regenerate", |conn| {
            Box::pin(async move {
                let intent = operator_control::request_snapshot(conn).await?;
                let detail = json!({ "requestedGeneration": intent.requested_generation });
                Ok((intent, detail))
            })
        })
        .await;
    match outcome {
        Ok(intent) => AdminEnvelope::success(json!({
            "regeneration": "queued", "mode": "rebuild",
            "requestedGeneration": intent.requested_generation,
            "completedGeneration": intent.completed_generation,
            "generator": state.generator.as_ref().map(|g| g.report()),
            "generatorScope": "local", "workerConfiguredLocally": state.generator.is_some()
        })),
        Err(error) => {
            super::api::control_error("snapshot-control-unavailable", error, "/admin/api/jobs")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::SyncState;
    use crate::content::snapshot_gen::Settings as GenSettings;
    use crate::ops::admin::tests::{HOST, admin_state, lazy_pool, minted_cookie as cookie};
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode, header};
    use serde_json::Value;
    use tower::ServiceExt;

    const ADMIN: &str = "0x00000000000000000000000000000000000000aa";

    async fn harness(
        pool: sqlx::PgPool,
        writes_enabled: bool,
        generation: bool,
    ) -> (Router, SharedState, Option<Arc<SnapshotGenerator>>) {
        let admin = SharedState::from(admin_state(pool, writes_enabled, ADMIN, None).await);
        let generator = generation.then(|| {
            SnapshotGenerator::new(
                admin.content.clone(),
                true,
                GenSettings::from_hours(6).unwrap(),
            )
        });
        (router(admin.clone(), generator.clone()), admin, generator)
    }

    async fn post(app: &Router, cookie: Option<&str>) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri(REGENERATE_PATH)
            .header(header::HOST, HOST);
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        let resp = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn regenerate_is_403_without_an_allowlisted_session() {
        let (app, admin, generator) = harness(lazy_pool(), true, true).await;
        assert_eq!(post(&app, None).await.0, StatusCode::FORBIDDEN);
        let stranger = cookie(&admin, "0x00000000000000000000000000000000000000bb");
        assert_eq!(post(&app, Some(&stranger)).await.0, StatusCode::FORBIDDEN);
        assert!(
            !generator.unwrap().report().requested,
            "a refused call queues nothing"
        );
    }

    /// Queued for the job, open while operator writes are disabled, and the
    /// gate is reported: a node still bootstrapping keeps the request until
    /// it reaches `Syncing`.
    #[tokio::test]
    async fn regenerate_queues_a_pass_and_reports_the_gate() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let (app, admin, _) = harness(pool.clone(), false, true).await;
        let (status, body) = post(&app, Some(&cookie(&admin, ADMIN))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["ok"], true);
        assert_eq!(body["body"]["regeneration"], "queued");
        assert_eq!(body["body"]["mode"], "rebuild");
        assert_eq!(body["body"]["generator"]["ready"], false);
        assert_eq!(body["body"]["generator"]["syncState"], "Bootstrapping");
        assert_eq!(body["body"]["generator"]["intervalHours"], 6);
        let intent = crate::content::operator_control::read_snapshot(&pool)
            .await
            .unwrap();
        assert_eq!(intent.requested_generation, 1);
        assert_eq!(intent.completed_generation, 0);

        admin.content.sync.set_state(SyncState::Syncing);
        let (_, body) = post(&app, Some(&cookie(&admin, ADMIN))).await;
        assert_eq!(body["body"]["generator"]["ready"], true);
    }

    #[tokio::test]
    async fn a_replica_without_generation_queues_durable_intent() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let (app, admin, _) = harness(pool.clone(), true, false).await;
        let (status, body) = post(&app, Some(&cookie(&admin, ADMIN))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["body"]["regeneration"], "queued");
        assert_eq!(body["body"]["workerConfiguredLocally"], false);
        assert_eq!(body["body"]["requestedGeneration"], 1);
        assert!(body["body"]["generator"].is_null());
    }
}
