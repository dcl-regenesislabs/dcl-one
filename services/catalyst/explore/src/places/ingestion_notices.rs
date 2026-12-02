//! The place ingestion notices: Slack-compatible messages the `places-derive`
//! job queues on the `places_ingestion` channel of the moderation outbox
//! (`crate::moderation_hooks`), posted to `PLACES_INGESTION_WEBHOOK`. Unset,
//! nothing here runs: the job queues nothing and the outbox posts nothing on
//! that channel.
//!
//! Derivation is a periodic full reconciliation that rewrites every derived
//! row on every pass, so a notice reports a state change, never an upsert.
//! Each derived row records the entity it was derived from (`raw.entity_id`,
//! written whether or not notices are on):
//!
//! - new: the pass inserted the row (a place id or a local world that did
//!   not exist);
//! - updated: the row held another entity before the pass (a redeployment);
//!   a row that held none (written before the key existed) takes the key
//!   silently;
//! - overwritten: a derived place the pass pruned whose parcels a new or
//!   updated place of the same pass now covers, one notice per pass. A
//!   pruned place nothing covers (an undeployment, an unpublish) has none;
//! - error: a scene whose stored `scene.json` cannot be read (the row keeps
//!   its last state and the read is retried every pass), one notice per
//!   entity; and the full pass failing [`FAILED_PASSES`] times in a row.
//!
//! Each notice carries a `dedupe_key` naming its change, inserted with
//! `ON CONFLICT DO NOTHING`, so a pass that sees the same change again queues
//! nothing while the outbox keeps the row (thirty days). A pass queues at
//! most [`PASS_BUDGET`] new and updated notices; the rest are counted in one
//! summary. A pass that starts with no derived row at all (a fresh node, a
//! rebuilt catalogue) holds its notices to the end and posts them one by one
//! only if they fit the budget, else one summary. The places mirror's rows
//! never notify.

use std::collections::HashSet;

use chrono::NaiveDateTime;
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};

use super::moderation::mrkdwn_escape;
use super::social::{canonical_position, site_url};
use crate::moderation_hooks::{Channel, configured, enqueue_once};

/// New and updated notices one pass queues one by one.
pub const PASS_BUDGET: usize = 20;
/// Consecutive failed full passes that queue one error notice.
pub const FAILED_PASSES: u32 = 3;
/// Places one overwrite or read-error notice lists by name.
const LISTED: usize = 20;
/// Slack's limit on a section's text.
const SECTION_TEXT_MAX: usize = 3000;

/// What the notices link to; present only while the webhook is set.
#[derive(Clone, Debug)]
pub struct Notices {
    /// `PLACES_BASE_URL`: the site the place and world links point at.
    pub places_base_url: String,
    /// The content server the entity links and thumbnails are served from.
    pub content_public_url: String,
}

impl Notices {
    /// `Some` only when `PLACES_INGESTION_WEBHOOK` names an endpoint.
    pub fn configured(settings: &crate::Settings) -> Option<Self> {
        configured(settings.places_ingestion_webhook.as_deref())?;
        Some(Self {
            places_base_url: settings.places_base_url.clone(),
            content_public_url: settings.content_public_url.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    New,
    Updated,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::New => "new",
            Kind::Updated => "updated",
        }
    }

    /// The change one written row reports: inserted, or holding another
    /// entity than before; a row that held no entity takes one silently.
    pub fn of(inserted: bool, previous: Option<&str>, current: &str) -> Option<Self> {
        if inserted {
            Some(Kind::New)
        } else {
            previous
                .filter(|previous| *previous != current)
                .map(|_| Kind::Updated)
        }
    }
}

/// One derived row a pass wrote with a new entity.
#[derive(Clone, Debug)]
pub struct Change {
    pub kind: Kind,
    pub id: String,
    pub entity_id: String,
    pub base_position: String,
    /// A local world's name; `None` for a place.
    pub world_name: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub image: Option<String>,
    pub positions: Vec<String>,
}

/// One derived place a pass pruned.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Pruned {
    pub id: String,
    pub base_position: String,
    pub title: Option<String>,
    pub positions: Option<Value>,
}

/// One scene whose stored metadata could not be read.
#[derive(Clone, Debug)]
pub struct ReadError {
    pub entity_id: String,
    pub id: String,
    pub base_position: String,
}

/// The notices of one pass (or one targeted world refresh).
pub struct PassNotices<'a> {
    cfg: &'a Notices,
    /// The pass start, which keys its summary and overwrite notices.
    started: NaiveDateTime,
    /// No derived row existed when the pass started.
    bootstrap: bool,
    queued: usize,
    held: Vec<Change>,
    over: Vec<Kind>,
    covered: HashSet<String>,
    read_errors: Vec<ReadError>,
}

impl<'a> PassNotices<'a> {
    /// A full pass: it holds its notices when no derived row exists yet.
    pub async fn start(
        pool: &PgPool,
        cfg: &'a Notices,
        started: NaiveDateTime,
    ) -> sqlx::Result<Self> {
        let bootstrap: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS (SELECT 1 FROM explore.place WHERE raw->>'source' = 'content') \
               AND NOT EXISTS (SELECT 1 FROM explore.place_world_local WHERE raw->>'source' = 'worlds')",
        )
        .fetch_one(pool)
        .await?;
        let mut pass = Self::targeted(cfg, started);
        pass.bootstrap = bootstrap;
        Ok(pass)
    }

    /// A targeted refresh: its few changes post as they come.
    pub fn targeted(cfg: &'a Notices, started: NaiveDateTime) -> Self {
        Self {
            cfg,
            started,
            bootstrap: false,
            queued: 0,
            held: Vec::new(),
            over: Vec::new(),
            covered: HashSet::new(),
            read_errors: Vec::new(),
        }
    }

    /// Queues the changes of one write in its transaction, within the
    /// pass's budget; a bootstrap pass holds them to [`Self::finish`].
    pub async fn changes(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        changes: Vec<Change>,
    ) -> sqlx::Result<()> {
        for change in changes {
            if change.world_name.is_none() {
                self.covered.extend(change.positions.iter().cloned());
            }
            if self.bootstrap {
                if self.held.len() <= PASS_BUDGET {
                    self.held.push(change);
                } else {
                    self.over.push(change.kind);
                }
            } else if self.queued < PASS_BUDGET {
                if self.queue_change(tx, &change).await? {
                    self.queued += 1;
                }
            } else {
                self.over.push(change.kind);
            }
        }
        Ok(())
    }

    async fn queue_change(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        change: &Change,
    ) -> sqlx::Result<bool> {
        let kind = change.kind.as_str();
        enqueue_once(
            tx,
            Channel::PlacesIngestion,
            &change.id,
            kind,
            &change_message(self.cfg, change),
            &format!("{kind}:{}:{}", change.id, change.entity_id),
        )
        .await
    }

    /// Notes a scene whose metadata could not be read; queued at the end.
    pub fn read_failed(&mut self, error: ReadError) {
        self.read_errors.push(error);
    }

    /// Queues, in the prune's transaction, one notice for the pruned places
    /// whose parcels a new or updated place of this pass covers.
    pub async fn pruned(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        pruned: Vec<Pruned>,
    ) -> sqlx::Result<()> {
        let overwritten: Vec<Pruned> = pruned
            .into_iter()
            .filter(|p| {
                positions(p.positions.as_ref())
                    .iter()
                    .any(|position| self.covered.contains(position))
            })
            .collect();
        if overwritten.is_empty() {
            return Ok(());
        }
        enqueue_once(
            tx,
            Channel::PlacesIngestion,
            &overwritten[0].id,
            "overwritten",
            &overwritten_message(&overwritten),
            &format!("overwritten:{}", self.key_instant()),
        )
        .await?;
        Ok(())
    }

    /// The end of the pass, in its last transaction: the held notices of a
    /// bootstrap pass, the summary of what the budget left out, the read
    /// errors.
    pub async fn finish(mut self, tx: &mut Transaction<'_, Postgres>) -> sqlx::Result<()> {
        if self.held.len() > PASS_BUDGET {
            self.over
                .extend(std::mem::take(&mut self.held).iter().map(|c| c.kind));
        }
        for change in std::mem::take(&mut self.held) {
            self.queue_change(tx, &change).await?;
        }
        if !self.over.is_empty() {
            let new = self.over.iter().filter(|k| **k == Kind::New).count();
            let updated = self.over.len() - new;
            enqueue_once(
                tx,
                Channel::PlacesIngestion,
                "places-derive",
                "summary",
                &summary_message(new, updated, self.queued, self.bootstrap),
                &format!("summary:{}", self.key_instant()),
            )
            .await?;
        }
        match self.read_errors.len() {
            0 => {}
            // A few unreadable scenes are named once each; many at once are
            // a storage fault, one notice per hour while it lasts.
            n if n <= PASS_BUDGET => {
                for error in &self.read_errors {
                    enqueue_once(
                        tx,
                        Channel::PlacesIngestion,
                        &error.id,
                        "error",
                        &read_error_message(self.cfg, std::slice::from_ref(error)),
                        &format!("error:{}", error.entity_id),
                    )
                    .await?;
                }
            }
            _ => {
                enqueue_once(
                    tx,
                    Channel::PlacesIngestion,
                    "places-derive",
                    "error",
                    &read_error_message(self.cfg, &self.read_errors),
                    &format!("errors:{}", self.started.format("%Y-%m-%dT%H")),
                )
                .await?;
            }
        }
        Ok(())
    }

    fn key_instant(&self) -> String {
        self.started.format("%Y-%m-%dT%H:%M:%S%.6f").to_string()
    }
}

/// Queues the notice of [`FAILED_PASSES`] failed full passes in a row, in
/// its own transaction.
pub async fn pass_failed(pool: &PgPool, failures: u32, at: NaiveDateTime) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    enqueue_once(
        &mut tx,
        Channel::PlacesIngestion,
        "places-derive",
        "error",
        &error_message(&[format!(
            "The place catalogue reconciliation (job `places-derive`) failed {failures} times in a row; the node's logs name the cause."
        )]),
        &format!("failed:{}", at.format("%Y-%m-%dT%H:%M:%S%.6f")),
    )
    .await?;
    tx.commit().await
}

fn positions(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn http_url(url: &str) -> Option<&str> {
    url::Url::parse(url)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
        .map(|_| url)
}

fn clip(text: String) -> String {
    if text.len() <= SECTION_TEXT_MAX {
        return text;
    }
    let mut end = SECTION_TEXT_MAX - 1;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

fn section(kind: &str, text: String) -> Value {
    json!({ "type": "section", "text": { "type": kind, "text": clip(text) } })
}

/// The place's or the world's What's On link.
fn whats_on_link(cfg: &Notices, change: &Change) -> String {
    let (url, label) = match &change.world_name {
        Some(name) => (
            site_url(&cfg.places_base_url, "/whats-on", "world", name),
            name.as_str(),
        ),
        None => {
            let position = canonical_position(&change.base_position, ".")
                .unwrap_or_else(|| change.base_position.clone());
            (
                site_url(&cfg.places_base_url, "/whats-on", "position", &position),
                change.base_position.as_str(),
            )
        }
    };
    format!("<{}|{}>", mrkdwn_escape(&url), mrkdwn_escape(label))
}

/// `:tada: New place added` / `:white_check_mark: Place updated`, with the
/// title, the description, the id and the entity (linked on the content
/// server for a place), and the thumbnail when it is an absolute URL.
pub fn change_message(cfg: &Notices, change: &Change) -> Value {
    let what = if change.world_name.is_some() {
        "world"
    } else {
        "place"
    };
    let header = match change.kind {
        Kind::New => format!(":tada: New {what} added: {}", whats_on_link(cfg, change)),
        Kind::Updated => format!(
            ":white_check_mark: {} updated: {}",
            if change.world_name.is_some() {
                "World"
            } else {
                "Place"
            },
            whats_on_link(cfg, change)
        ),
    };
    let entity = match http_url(&cfg.content_public_url).filter(|_| change.world_name.is_none()) {
        Some(base) => format!(
            "<{}|Entity>",
            mrkdwn_escape(&format!(
                "{}/contents/{}",
                base.trim_end_matches('/'),
                change.entity_id
            ))
        ),
        None => format!("Entity {}", mrkdwn_escape(&change.entity_id)),
    };
    let body = [
        change.title.as_deref().map(mrkdwn_escape),
        change.description.as_deref().map(mrkdwn_escape),
        Some(format!("UUID: {} ({entity})", mrkdwn_escape(&change.id))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n\n");
    let mut details = section("mrkdwn", body);
    if let Some(image) = change.image.as_deref().and_then(http_url) {
        details["accessory"] = json!({
            "type": "image",
            "image_url": image,
            "alt_text": change.title.as_deref().filter(|t| !t.is_empty()).unwrap_or("Place - Decentraland"),
        });
    }
    json!({ "blocks": [section("mrkdwn", header), details] })
}

/// `:x: N places overwritten in: <parcels>`, each place by title, parcel
/// and id.
pub fn overwritten_message(places: &[Pruned]) -> Value {
    let n = places.len();
    let listed = &places[..n.min(LISTED)];
    let mut where_ = listed
        .iter()
        .map(|p| mrkdwn_escape(&p.base_position))
        .collect::<Vec<_>>()
        .join(" - ");
    let mut lines = listed
        .iter()
        .map(|p| {
            format!(
                "{} ({})\nUUID: {}",
                p.title.as_deref().unwrap_or_default(),
                p.base_position,
                p.id
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    if n > LISTED {
        where_.push_str(&format!(" and {} more", n - LISTED));
        lines.push_str(&format!("\n\nand {} more", n - LISTED));
    }
    json!({ "blocks": [
        section("mrkdwn", format!(":x: {n} {} overwritten in: {where_}", if n > 1 { "places" } else { "place" })),
        section("plain_text", lines),
    ] })
}

fn summary_message(new: usize, updated: usize, posted: usize, bootstrap: bool) -> Value {
    let header = if bootstrap {
        format!(
            ":package: Place catalogue derived from an empty catalogue: {new} new places and worlds"
        )
    } else {
        format!(
            ":package: Place catalogue pass: {new} more new and {updated} more updated places and worlds"
        )
    };
    let detail = if bootstrap {
        "Too many to post one by one; nothing was posted individually.".to_string()
    } else {
        format!("{posted} were posted individually; these were not.")
    };
    json!({ "blocks": [section("mrkdwn", header), section("plain_text", detail)] })
}

fn read_error_message(cfg: &Notices, errors: &[ReadError]) -> Value {
    let base = http_url(&cfg.content_public_url);
    let n = errors.len();
    let mut lines = errors
        .iter()
        .take(LISTED)
        .map(|e| {
            let entity = match base {
                Some(base) => format!(
                    "<{}|{}>",
                    mrkdwn_escape(&format!(
                        "{}/contents/{}",
                        base.trim_end_matches('/'),
                        e.entity_id
                    )),
                    mrkdwn_escape(&e.entity_id)
                ),
                None => mrkdwn_escape(&e.entity_id),
            };
            format!(
                "Entity {entity} (place {}, UUID: {})",
                mrkdwn_escape(&e.base_position),
                mrkdwn_escape(&e.id)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    if n > LISTED {
        lines.push_str(&format!("\nand {} more", n - LISTED));
    }
    error_message(&[
        format!(
            "The stored scene.json of {n} {} could not be read; the place keeps its last state until a read succeeds.",
            if n > 1 { "scenes" } else { "scene" }
        ),
        lines,
    ])
}

/// `:exclamation: There was an error`, one section per message.
fn error_message(messages: &[String]) -> Value {
    let mut blocks = vec![section(
        "mrkdwn",
        ":exclamation: There was an error".to_string(),
    )];
    blocks.extend(messages.iter().map(|m| section("mrkdwn", m.clone())));
    json!({ "blocks": blocks })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Notices {
        Notices {
            places_base_url: "https://decentraland.org/places".into(),
            content_public_url: "https://peer.example.org/content/".into(),
        }
    }

    fn change(kind: Kind, world: Option<&str>) -> Change {
        Change {
            kind,
            id: "8b1d3ba6-0000-5000-8000-000000000000".into(),
            entity_id: "bafyentity".into(),
            base_position: "-9,12".into(),
            world_name: world.map(str::to_string),
            title: Some("Fun <zone> & co".into()),
            description: Some("A place".into()),
            image: Some("https://peer.example.org/content/contents/bafythumb".into()),
            positions: vec!["-9,12".into()],
        }
    }

    #[test]
    fn a_change_is_an_insert_or_another_entity_never_a_first_stamp() {
        assert_eq!(Kind::of(true, None, "a"), Some(Kind::New));
        assert_eq!(Kind::of(false, Some("a"), "b"), Some(Kind::Updated));
        assert_eq!(Kind::of(false, Some("a"), "a"), None);
        assert_eq!(Kind::of(false, None, "a"), None, "a pre-upgrade row");
    }

    #[test]
    fn the_new_place_notice_links_the_place_and_its_entity() {
        assert_eq!(
            change_message(&cfg(), &change(Kind::New, None)),
            json!({ "blocks": [
                { "type": "section", "text": { "type": "mrkdwn",
                  "text": ":tada: New place added: <https://decentraland.org/whats-on?position=-9.12|-9,12>" } },
                { "type": "section", "text": { "type": "mrkdwn",
                  "text": "Fun &lt;zone&gt; &amp; co\n\nA place\n\nUUID: 8b1d3ba6-0000-5000-8000-000000000000 (<https://peer.example.org/content/contents/bafyentity|Entity>)" },
                  "accessory": { "type": "image", "image_url": "https://peer.example.org/content/contents/bafythumb", "alt_text": "Fun <zone> & co" } }
            ] })
        );
    }

    #[test]
    fn the_updated_world_notice_links_the_world_without_a_relative_image() {
        let mut world = change(Kind::Updated, Some("Fun.dcl.eth"));
        world.image = Some("/content/contents/bafythumb".into());
        world.description = None;
        let mut cfg = cfg();
        cfg.content_public_url = "/content".into();
        assert_eq!(
            change_message(&cfg, &world),
            json!({ "blocks": [
                { "type": "section", "text": { "type": "mrkdwn",
                  "text": ":white_check_mark: World updated: <https://decentraland.org/whats-on?world=Fun.dcl.eth|Fun.dcl.eth>" } },
                { "type": "section", "text": { "type": "mrkdwn",
                  "text": "Fun &lt;zone&gt; &amp; co\n\nUUID: 8b1d3ba6-0000-5000-8000-000000000000 (Entity bafyentity)" } }
            ] })
        );
    }

    #[test]
    fn the_overwrite_notice_lists_every_place_up_to_its_limit() {
        let pruned = |i: usize| Pruned {
            id: format!("id-{i}"),
            base_position: format!("{i},0"),
            title: Some(format!("t{i}")),
            positions: None,
        };
        assert_eq!(
            overwritten_message(&[pruned(1), pruned(2)]),
            json!({ "blocks": [
                { "type": "section", "text": { "type": "mrkdwn", "text": ":x: 2 places overwritten in: 1,0 - 2,0" } },
                { "type": "section", "text": { "type": "plain_text", "text": "t1 (1,0)\nUUID: id-1\n\nt2 (2,0)\nUUID: id-2" } }
            ] })
        );
        let many: Vec<Pruned> = (0..25).map(pruned).collect();
        let text = overwritten_message(&many)["blocks"][1]["text"]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(text.ends_with("and 5 more"), "{text}");
    }

    #[test]
    fn a_section_never_exceeds_slacks_limit() {
        let mut long = change(Kind::New, None);
        long.description = Some("é".repeat(4000));
        let text = change_message(&cfg(), &long)["blocks"][1]["text"]["text"]
            .as_str()
            .unwrap()
            .len();
        assert!(text <= SECTION_TEXT_MAX + '…'.len_utf8(), "{text}");
    }
}
