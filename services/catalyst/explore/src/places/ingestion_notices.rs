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
//! - error: see [`Problem`]; and the full pass failing [`FAILED_PASSES`]
//!   times in a row.
//!
//! Each notice carries a `dedupe_key` naming its change, inserted with
//! `ON CONFLICT DO NOTHING`, so a pass that sees the same change again queues
//! nothing while the outbox keeps the row (thirty days). New and updated
//! notices also take the hour of their pass as `edit_bucket`, so one place or
//! world queues at most one of each kind per hour (`UNIQUE (channel, subject,
//! kind, edit_bucket)`): a redeploy loop posts its first change of the hour
//! and drops the rest. A pass queues at most [`PASS_BUDGET`] new and updated
//! notices; the rest are counted in one summary. The places mirror's rows
//! never notify.

use chrono::{NaiveDateTime, Timelike};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::HashSet;

use super::moderation::mrkdwn_escape;
use super::social::{canonical_position, site_url};
use crate::moderation_hooks::{Channel, configured, enqueue_once};

/// New and updated notices one pass queues one by one.
pub const PASS_BUDGET: usize = 20;
/// Consecutive failed full passes that queue one error notice.
pub const FAILED_PASSES: u32 = 3;
/// How recent a deployment must be for an invalid or rejected scene of it to
/// notify, so a node that enables notices, or syncs old content, does not
/// report every malformed scene it already holds.
pub const RECENT_DEPLOYMENT_HOURS: i64 = 24;
/// Places one overwrite or error notice lists at most.
const LISTED: usize = 20;
/// Slack's limit on a section's text, in characters.
const SECTION_TEXT_MAX: usize = 3000;
/// Slack's limit on an image's `alt_text`, in characters.
const ALT_TEXT_MAX: usize = 2000;
/// The characters a change notice gives the escaped title and description,
/// so the id and entity line after them always fits the section.
const TITLE_MAX: usize = 250;
const DESCRIPTION_MAX: usize = 2000;
/// The characters a list of places or entities takes in one section.
const LIST_MAX: usize = 2500;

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

/// Why a scene deployment did not become, or update, its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Its stored `scene.json` could not be read (a storage fault): the place
    /// keeps its last state and the read is retried every pass. One notice
    /// per entity; more than [`PASS_BUDGET`] in one pass is one notice per
    /// hour while it lasts.
    Unreadable,
    /// Its stored `scene.json` is not a JSON object or exceeds the read
    /// limit: the place is derived from the deployment's metadata alone.
    /// One notice per entity, recent deployments only.
    Invalid,
    /// Its deployment metadata names no scene or no base parcel: no place is
    /// derived from it. One notice per entity, recent deployments only.
    Rejected,
}

impl Problem {
    fn key(self) -> &'static str {
        match self {
            Problem::Unreadable => "error",
            Problem::Invalid => "invalid",
            Problem::Rejected => "rejected",
        }
    }
}

/// One scene deployment that did not derive cleanly.
#[derive(Clone, Debug)]
pub struct SceneError {
    pub problem: Problem,
    pub entity_id: String,
    /// The place id, or the entity id when no place was derived.
    pub id: String,
    /// The base parcel, or the first pointer of a rejected scene.
    pub base_position: Option<String>,
    /// The signed deployment time.
    pub deployed_at: Option<NaiveDateTime>,
}

/// The notices of one pass (or one targeted world refresh).
pub struct PassNotices<'a> {
    cfg: &'a Notices,
    /// The pass start, which keys its summary and overwrite notices.
    started: NaiveDateTime,
    queued: usize,
    over: Vec<Kind>,
    covered: HashSet<String>,
    errors: Vec<SceneError>,
}

impl<'a> PassNotices<'a> {
    pub fn new(cfg: &'a Notices, started: NaiveDateTime) -> Self {
        Self {
            cfg,
            started,
            queued: 0,
            over: Vec::new(),
            covered: HashSet::new(),
            errors: Vec::new(),
        }
    }

    /// Queues the changes of one write in its transaction, within the
    /// pass's budget.
    pub async fn changes(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        changes: Vec<Change>,
    ) -> sqlx::Result<()> {
        for change in changes {
            if change.world_name.is_none() {
                self.covered.extend(change.positions.iter().cloned());
            }
            if self.queued < PASS_BUDGET {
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
            Some(self.hour()),
        )
        .await
    }

    /// Notes a scene that did not derive cleanly; queued at the end. An
    /// invalid or rejected scene of an older deployment is dropped here.
    pub fn scene_failed(&mut self, error: SceneError) {
        let recent = error.deployed_at.is_some_and(|at| {
            at >= self.started - chrono::Duration::hours(RECENT_DEPLOYMENT_HOURS)
        });
        if error.problem == Problem::Unreadable || recent {
            self.errors.push(error);
        }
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
            None,
        )
        .await?;
        Ok(())
    }

    /// The end of the pass, in its last transaction: the summary of what the
    /// budget left out, then the scene errors.
    pub async fn finish(self, tx: &mut Transaction<'_, Postgres>) -> sqlx::Result<()> {
        if !self.over.is_empty() {
            let new = self.over.iter().filter(|k| **k == Kind::New).count();
            let updated = self.over.len() - new;
            enqueue_once(
                tx,
                Channel::PlacesIngestion,
                "places-derive",
                "summary",
                &summary_message(new, updated, self.queued),
                &format!("summary:{}", self.key_instant()),
                None,
            )
            .await?;
        }
        let (unreadable, permanent): (Vec<SceneError>, Vec<SceneError>) = self
            .errors
            .into_iter()
            .partition(|e| e.problem == Problem::Unreadable);
        if unreadable.len() > PASS_BUDGET {
            // Many unreadable scenes at once are a storage fault: one notice
            // per hour while it lasts.
            enqueue_once(
                tx,
                Channel::PlacesIngestion,
                "places-derive",
                "error",
                &scene_error_message(self.cfg, Problem::Unreadable, &unreadable),
                &format!("errors:{}", self.started.format("%Y-%m-%dT%H")),
                None,
            )
            .await?;
        } else {
            queue_each(tx, self.cfg, &unreadable).await?;
        }
        // Invalid and rejected scenes stay so until redeployed: each is named
        // once, at most the budget per pass; the rest wait for the next pass.
        queue_each(tx, self.cfg, &permanent).await?;
        Ok(())
    }

    fn hour(&self) -> NaiveDateTime {
        self.started
            .date()
            .and_hms_opt(self.started.hour(), 0, 0)
            .unwrap_or(self.started)
    }

    fn key_instant(&self) -> String {
        self.started.format("%Y-%m-%dT%H:%M:%S%.6f").to_string()
    }
}

/// One notice per scene error, keyed by its problem and entity, until
/// [`PASS_BUDGET`] of them are queued.
async fn queue_each(
    tx: &mut Transaction<'_, Postgres>,
    cfg: &Notices,
    errors: &[SceneError],
) -> sqlx::Result<()> {
    let mut queued = 0;
    for error in errors {
        if queued == PASS_BUDGET {
            break;
        }
        if enqueue_once(
            tx,
            Channel::PlacesIngestion,
            &error.id,
            "error",
            &scene_error_message(cfg, error.problem, std::slice::from_ref(error)),
            &format!("{}:{}", error.problem.key(), error.entity_id),
            None,
        )
        .await?
        {
            queued += 1;
        }
    }
    Ok(())
}

/// Queues the error notice when `failures`, the full passes failed in a row,
/// reaches [`FAILED_PASSES`], in its own transaction; `true` when it did.
pub async fn pass_failed(pool: &PgPool, failures: u32, at: NaiveDateTime) -> sqlx::Result<bool> {
    if failures != FAILED_PASSES {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    let queued = enqueue_once(
        &mut tx,
        Channel::PlacesIngestion,
        "places-derive",
        "error",
        &error_message(&[format!(
            "The place catalogue reconciliation (job `places-derive`) failed {failures} times in a row; the node's logs name the cause."
        )]),
        &format!("failed:{}", at.format("%Y-%m-%dT%H:%M:%S%.6f")),
        None,
    )
    .await?;
    tx.commit().await?;
    Ok(queued)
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

/// `text` cut to at most `max` characters, the last one an ellipsis.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let end = text
        .char_indices()
        .nth(max.saturating_sub(1))
        .map_or(text.len(), |(i, _)| i);
    format!("{}…", &text[..end])
}

/// [`clip`] for escaped mrkdwn: never cut inside an entity (`&amp;`) or a
/// link (`<url|label>`).
fn clip_mrkdwn(text: &str, max: usize) -> String {
    let clipped = clip(text, max);
    let Some(cut) = clipped.strip_suffix('…').filter(|_| clipped != text) else {
        return clipped;
    };
    let mut cut = cut;
    for (open, close) in [('&', ';'), ('<', '>')] {
        if let Some(at) = cut.rfind(open)
            && !cut[at..].contains(close)
        {
            cut = &cut[..at];
        }
    }
    format!("{cut}…")
}

/// `lines` joined by `sep` while they fit `max` characters, then `and N
/// more` for the rest of `total`.
fn listing(lines: impl IntoIterator<Item = String>, total: usize, sep: &str, max: usize) -> String {
    let mut out = String::new();
    let mut shown = 0;
    for line in lines {
        let len = out.chars().count() + sep.chars().count() + line.chars().count();
        if shown > 0 && len > max {
            break;
        }
        if shown > 0 {
            out.push_str(sep);
        }
        out.push_str(&line);
        shown += 1;
    }
    if total > shown {
        out.push_str(&format!("{sep}and {} more", total - shown));
    }
    out
}

fn section(kind: &str, text: String) -> Value {
    let text = if kind == "mrkdwn" {
        clip_mrkdwn(&text, SECTION_TEXT_MAX)
    } else {
        clip(&text, SECTION_TEXT_MAX)
    };
    json!({ "type": "section", "text": { "type": kind, "text": text } })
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
    format!(
        "<{}|{}>",
        mrkdwn_escape(&url),
        clip_mrkdwn(&mrkdwn_escape(label), TITLE_MAX)
    )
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
        change
            .title
            .as_deref()
            .map(|t| clip_mrkdwn(&mrkdwn_escape(t), TITLE_MAX)),
        change
            .description
            .as_deref()
            .map(|d| clip_mrkdwn(&mrkdwn_escape(d), DESCRIPTION_MAX)),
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
            "alt_text": clip(
                change.title.as_deref().filter(|t| !t.is_empty()).unwrap_or("Place - Decentraland"),
                ALT_TEXT_MAX,
            ),
        });
    }
    json!({ "blocks": [section("mrkdwn", header), details] })
}

/// `:x: N places overwritten in: <parcels>`, each place by title, parcel
/// and id.
pub fn overwritten_message(places: &[Pruned]) -> Value {
    let n = places.len();
    let where_ = listing(
        places
            .iter()
            .take(LISTED)
            .map(|p| mrkdwn_escape(&p.base_position)),
        n,
        " - ",
        LIST_MAX,
    );
    let lines = listing(
        places.iter().take(LISTED).map(|p| {
            format!(
                "{} ({})\nUUID: {}",
                clip(p.title.as_deref().unwrap_or_default(), TITLE_MAX),
                p.base_position,
                p.id
            )
        }),
        n,
        "\n\n",
        LIST_MAX,
    );
    json!({ "blocks": [
        section("mrkdwn", format!(":x: {n} {} overwritten in: {where_}", if n > 1 { "places" } else { "place" })),
        section("plain_text", lines),
    ] })
}

fn summary_message(new: usize, updated: usize, posted: usize) -> Value {
    json!({ "blocks": [
        section("mrkdwn", format!(
            ":package: Place catalogue pass: {new} more new and {updated} more updated places and worlds"
        )),
        section("plain_text", format!("{posted} were posted individually; these were not.")),
    ] })
}

fn scene_error_message(cfg: &Notices, problem: Problem, errors: &[SceneError]) -> Value {
    let base = http_url(&cfg.content_public_url);
    let n = errors.len();
    let lines = listing(
        errors.iter().take(LISTED).map(|e| {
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
            let at = e
                .base_position
                .as_deref()
                .map(|p| clip_mrkdwn(&mrkdwn_escape(p), 100))
                .unwrap_or_default();
            match problem {
                Problem::Rejected => format!("Entity {entity} (pointer {at})"),
                _ => format!(
                    "Entity {entity} (place {at}, UUID: {})",
                    mrkdwn_escape(&e.id)
                ),
            }
        }),
        n,
        "\n",
        LIST_MAX,
    );
    let scenes = if n > 1 { "scenes" } else { "scene" };
    let cause = match problem {
        Problem::Unreadable => format!(
            "The stored scene.json of {n} {scenes} could not be read; the place keeps its last state until a read succeeds."
        ),
        Problem::Invalid => format!(
            "The stored scene.json of {n} {scenes} is not a JSON object or exceeds 2 MiB; the place is derived from the deployment's metadata alone."
        ),
        Problem::Rejected => format!(
            "The deployment metadata of {n} {scenes} names no scene or no base parcel; no place is derived from it."
        ),
    };
    error_message(&[cause, lines])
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
    fn a_long_title_and_description_fit_slacks_limits_and_keep_the_id_line() {
        let mut long = change(Kind::New, None);
        long.title = Some("&".repeat(5000));
        long.description = Some("é<".repeat(4000));
        let message = change_message(&cfg(), &long);
        let text = message["blocks"][1]["text"]["text"].as_str().unwrap();
        assert!(text.chars().count() <= SECTION_TEXT_MAX, "{}", text.len());
        assert!(
            text.ends_with("(<https://peer.example.org/content/contents/bafyentity|Entity>)"),
            "{text}"
        );
        let title = text.split("\n\n").next().unwrap();
        assert!(title.ends_with("&amp;…"), "an entity is never cut: {title}");
        let alt = message["blocks"][1]["accessory"]["alt_text"]
            .as_str()
            .unwrap();
        assert_eq!(alt.chars().count(), ALT_TEXT_MAX);
    }

    #[test]
    fn a_clip_never_ends_inside_an_entity_or_a_link() {
        assert_eq!(clip_mrkdwn("short", 10), "short");
        assert_eq!(clip_mrkdwn("ab&amp;cd", 5), "ab…");
        assert_eq!(clip_mrkdwn("x <https://a.example|label> tail", 12), "x …");
        assert_eq!(
            clip_mrkdwn("x <https://a|b> tail", 18),
            "x <https://a|b> t…"
        );
        assert_eq!(
            clip("a & b <c", 7),
            "a & b …",
            "plain text is cut by characters"
        );
    }

    #[test]
    fn the_overwrite_notice_escapes_its_mrkdwn_and_keeps_its_plain_text() {
        let pruned = Pruned {
            id: "<!channel>".into(),
            base_position: "<!here>&1,0".into(),
            title: Some("<https://evil.example|click> & co".into()),
            positions: None,
        };
        let message = overwritten_message(&[pruned]);
        assert_eq!(
            message["blocks"][0]["text"],
            json!({ "type": "mrkdwn", "text": ":x: 1 place overwritten in: &lt;!here&gt;&amp;1,0" })
        );
        // Slack renders plain_text literally: no mention, no link.
        assert_eq!(
            message["blocks"][1]["text"],
            json!({ "type": "plain_text",
                    "text": "<https://evil.example|click> & co (<!here>&1,0)\nUUID: <!channel>" })
        );
    }

    #[test]
    fn an_error_notice_names_its_problem_and_fits_one_section() {
        let errors: Vec<SceneError> = (0..LISTED)
            .map(|i| SceneError {
                problem: Problem::Unreadable,
                entity_id: format!("bafy{}", "e".repeat(150)) + &i.to_string(),
                id: format!("id-{i}"),
                base_position: Some(format!("{i},0")),
                deployed_at: None,
            })
            .collect();
        let message = scene_error_message(&cfg(), Problem::Unreadable, &errors);
        let lines = message["blocks"][2]["text"]["text"].as_str().unwrap();
        assert!(lines.chars().count() <= LIST_MAX + 20, "{}", lines.len());
        assert!(lines.ends_with(" more"), "{lines}");
        assert!(!lines.ends_with('…'), "whole lines only: {lines}");
        let rejected = scene_error_message(
            &cfg(),
            Problem::Rejected,
            &[SceneError {
                problem: Problem::Rejected,
                entity_id: "bafyx".into(),
                id: "bafyx".into(),
                base_position: Some("<3,3>".into()),
                deployed_at: None,
            }],
        );
        assert_eq!(
            rejected["blocks"][2]["text"]["text"],
            "Entity <https://peer.example.org/content/contents/bafyx|bafyx> (pointer &lt;3,3&gt;)"
        );
    }

    /// A world redeployed in a loop: its first update of each hour is
    /// queued, the rest of that hour dropped; a new notice has its own slot.
    #[tokio::test]
    async fn a_place_or_world_queues_one_change_of_each_kind_per_hour() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let cfg = cfg();
        let base = chrono::NaiveDate::from_ymd_opt(2026, 1, 1)
            .unwrap()
            .and_hms_opt(10, 5, 0)
            .unwrap();
        for (minutes, entity, kind) in [
            (0, "bafy1", Kind::Updated),
            (20, "bafy2", Kind::Updated),
            (30, "bafy3", Kind::New),
            (54, "bafy4", Kind::Updated),
            (60, "bafy5", Kind::Updated),
        ] {
            let mut tx = pool.begin().await.unwrap();
            let mut pass = PassNotices::new(&cfg, base + chrono::Duration::minutes(minutes));
            let mut redeployed = change(kind, Some("loop.dcl.eth"));
            redeployed.entity_id = entity.into();
            pass.changes(&mut tx, vec![redeployed]).await.unwrap();
            pass.finish(&mut tx).await.unwrap();
            tx.commit().await.unwrap();
        }
        let keys: Vec<String> = sqlx::query_scalar(
            "SELECT dedupe_key FROM explore.moderation_hooks WHERE channel = 'places_ingestion' ORDER BY created_at, id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let id = change(Kind::New, None).id;
        assert_eq!(
            keys,
            [
                format!("updated:{id}:bafy1"),
                format!("new:{id}:bafy3"),
                format!("updated:{id}:bafy5"),
            ]
        );
    }

    /// The third failed full pass in a row queues the notice, the fourth
    /// none; a success restarts the count.
    #[tokio::test]
    async fn three_failed_passes_in_a_row_queue_one_notice() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let at = chrono::Utc::now().naive_utc();
        let mut queued = Vec::new();
        // Two runs of failures with a success between them.
        for (run, failures) in [(0, 4_u32), (1, 3)] {
            for n in 1..=failures {
                let instant = at + chrono::Duration::minutes(i64::from(run * 10 + n));
                queued.push(pass_failed(&pool, n, instant).await.unwrap());
            }
        }
        assert_eq!(
            queued,
            [false, false, true, false, false, false, true],
            "the third failure of each run notifies"
        );
        let rows: Vec<(String, Value)> = sqlx::query_as(
            "SELECT kind, payload FROM explore.moderation_hooks WHERE channel = 'places_ingestion'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "error");
        assert_eq!(
            rows[0].1["blocks"][1]["text"]["text"],
            "The place catalogue reconciliation (job `places-derive`) failed 3 times in a row; the node's logs name the cause."
        );
    }
}
