//! `/scene-screens`: what each Admin Tools video screen of a scene shows, as
//! an admin of the place last set it (`social.scene_screens`).
//!
//! The Admin Tools keep a screen's source in each client's scene and hand it
//! to a client that starts later through a request another client answers.
//! That answer needs an admin's client running the scene at that moment.
//! These routes keep the same state on the server: an admin's client writes
//! a screen when it changes it, and every client reads the scene's screens
//! when it starts.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{OriginalUri, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};

use super::context::Context;
use super::store::Moderation;
use crate::Address;
use crate::gatekeeper::SharedState;
use crate::gatekeeper::admission::scene;
use crate::gatekeeper::auth::{SCENE_SIGNER, verify_signed_fetch};
use crate::gatekeeper::errors::ApiError;
use crate::shared::now_utc;
use crate::shared::signed_fetch::SignedPath;

pub const PATH: &str = "/scene-screens";

/// The screens one place keeps. A scene has a few; the bound is on what an
/// admin's client can store.
pub const MAX_SCREENS: i64 = 32;
const MAX_SRC_BYTES: usize = 2048;

/// The section of the panel that put the room's stream on a screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum RoomSource {
    #[serde(rename = "live")]
    Live,
    #[serde(rename = "dcl-cast")]
    Cast,
}

impl RoomSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Cast => "dcl-cast",
        }
    }
}

/// One screen, as the Admin Tools exchange it between clients.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Screen {
    pub entity: u32,
    pub src: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
    #[serde(default, rename = "loop", skip_serializing_if = "Option::is_none")]
    pub looping: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<RoomSource>,
}

impl Screen {
    fn parse(body: &[u8]) -> Result<Self, ApiError> {
        let screen: Self = serde_json::from_slice(body)
            .map_err(|error| ApiError::bad_request(format!("Invalid screen: {error}")))?;
        if screen.src.len() > MAX_SRC_BYTES || screen.src.chars().any(char::is_control) {
            return Err(ApiError::bad_request("Invalid screen: src"));
        }
        if screen
            .volume
            .is_some_and(|volume| !(0.0..=1.0).contains(&volume))
        {
            return Err(ApiError::bad_request("Invalid screen: volume"));
        }
        Ok(screen)
    }
}

#[derive(Debug, Serialize)]
pub struct Screens {
    pub screens: Vec<Screen>,
}

/// `entity, src, playing, volume, looping, source` of a `social.scene_screens` row.
type ScreenRow = (
    i64,
    String,
    Option<bool>,
    Option<f32>,
    Option<bool>,
    Option<String>,
);

impl Moderation {
    /// The screens of `place_id` that the deployment `scene_id` wrote.
    pub async fn screens(
        &self,
        place_id: &str,
        scene_id: &str,
    ) -> Result<Vec<Screen>, sqlx::Error> {
        let rows: Vec<ScreenRow> = sqlx::query_as(
            "SELECT entity, src, playing, volume, looping, source FROM social.scene_screens \
                 WHERE place_id = $1 AND scene_id = $2 ORDER BY entity",
        )
        .bind(place_id)
        .bind(scene_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(entity, src, playing, volume, looping, source)| {
                Some(Screen {
                    entity: u32::try_from(entity).ok()?,
                    src,
                    playing,
                    volume,
                    looping,
                    source: match source.as_deref() {
                        Some("live") => Some(RoomSource::Live),
                        Some("dcl-cast") => Some(RoomSource::Cast),
                        _ => None,
                    },
                })
            })
            .collect())
    }

    /// Stores one screen of the deployment `scene_id` and drops the place's
    /// screens of any other deployment, whose entity numbers name other
    /// things. `false`: the place already keeps [`MAX_SCREENS`] other screens,
    /// and nothing changed.
    pub async fn put_screen(
        &self,
        place_id: &str,
        scene_id: &str,
        screen: &Screen,
        by: &Address,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        // One writer per place, so the count below is the count that commits.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('scene-screens:' || $1, 0))")
            .bind(place_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM social.scene_screens WHERE place_id = $1 AND scene_id <> $2")
            .bind(place_id)
            .bind(scene_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO social.scene_screens \
               (place_id, entity, scene_id, src, playing, volume, looping, source, updated_by, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
             ON CONFLICT (place_id, entity) DO UPDATE \
               SET src = EXCLUDED.src, playing = EXCLUDED.playing, volume = EXCLUDED.volume, \
                   looping = EXCLUDED.looping, source = EXCLUDED.source, \
                   updated_by = EXCLUDED.updated_by, updated_at = EXCLUDED.updated_at",
        )
        .bind(place_id)
        .bind(i64::from(screen.entity))
        .bind(scene_id)
        .bind(&screen.src)
        .bind(screen.playing)
        .bind(screen.volume)
        .bind(screen.looping)
        .bind(screen.source.map(RoomSource::as_str))
        .bind(by)
        .bind(now_utc())
        .execute(&mut *tx)
        .await?;
        let kept: i64 =
            sqlx::query_scalar("SELECT count(*) FROM social.scene_screens WHERE place_id = $1")
                .bind(place_id)
                .fetch_one(&mut *tx)
                .await?;
        if kept > MAX_SCREENS {
            tx.rollback().await?;
            return Ok(false);
        }
        tx.commit().await?;
        Ok(true)
    }
}

/// GET /scene-screens (scene signed, any wallet): the screens an admin set in
/// the signed scene's deployment. A screen that is absent shows what the
/// scene deployed.
pub async fn list(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<Screens>, ApiError> {
    let sf = verify_signed_fetch(
        &headers,
        "get",
        &SignedPath::at(&uri, PATH),
        &[SCENE_SIGNER],
        state.eip1654(),
    )
    .await?;
    let context = Context::resolve(&state, &sf.metadata).await?;
    let screens = state
        .moderation
        .screens(context.place.admin_key(), context.place.place_id())
        .await?;
    Ok(Json(Screens { screens }))
}

/// PUT /scene-screens JSON {entity, src, playing?, volume?, loop?, source?}
/// (scene signed): the signer must be an owner or admin of the signed scene,
/// as for the other Admin Tools writes.
pub async fn put(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let sf = verify_signed_fetch(
        &headers,
        "put",
        &SignedPath::at(&uri, PATH),
        &[SCENE_SIGNER],
        state.eip1654(),
    )
    .await?;
    let screen = Screen::parse(&body)?;
    let context = Context::resolve(&state, &sf.metadata).await?;
    scene::scene_manager_decision(&state, &context.place, &sf.signer)
        .await
        .into_result()?;
    let stored = state
        .moderation
        .put_screen(
            context.place.admin_key(),
            context.place.place_id(),
            &screen,
            &sf.signer,
        )
        .await?;
    if !stored {
        return Err(ApiError::bad_request("Too many screens for this scene"));
    }
    Ok(StatusCode::NO_CONTENT)
}
