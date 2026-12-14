//! Each review's thread in the curators' channel
//! (`builder.collection_slack_threads`) and the reactions on its first
//! message.
//!
//! A collection's current thread is its newest row. A publication (each
//! third-party batch included) and changes submitted on an approved
//! collection post their notice as the root of a new thread; every other
//! notice replies in the current one, which starts with a short root when
//! there is none, when its root is gone or when it is in another channel
//! than the configured one. After every notice, report and sync the root's
//! reactions are set to the review's state ([`reactions`]) and diffed
//! against the ones the bot set before, which the row keeps.

use chrono::NaiveDateTime;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::slack::{Body, Bot, missing_message};
use crate::review::VALIDATOR;

/// A review thread's row.
pub(crate) struct Thread {
    id: Uuid,
    pub channel_id: String,
    pub ts: String,
    reactions: Vec<String>,
}

/// What a thread's root says of its collection.
pub(crate) struct Collection {
    pub id: Uuid,
    name: String,
    owner: String,
    third_party: bool,
}

type CollectionRow = (
    String,
    String,
    bool,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Vec<String>>,
    Option<String>,
    Option<NaiveDateTime>,
    Option<NaiveDateTime>,
);

/// The curator's side of a review: its status, whether it has an
/// assignee and whether the validator decided it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Curation<'a> {
    pub status: &'a str,
    pub assigned: bool,
    pub by_validator: bool,
}

/// The review's state the reactions show.
#[derive(Debug, Default)]
pub(crate) struct ReviewState<'a> {
    pub curation: Option<Curation<'a>>,
    pub started_at: Option<NaiveDateTime>,
    /// The newest start's verdict: its event type and payload.
    pub verdict: Option<(String, Map<String, Value>)>,
    pub approved_at: Option<NaiveDateTime>,
}

pub(crate) const AWAITING_CURATOR: &str = "review-pls";
pub(crate) const ASSIGNED: &str = "eyes";
pub(crate) const APPROVED: &str = "white_check_mark";
pub(crate) const REJECTED: &str = "x";
pub(crate) const AUTOMATED_RUNNING: &str = "hourglass_flowing_sand";
pub(crate) const AUTOMATED_PASSED: &str = "large_green_circle";
pub(crate) const AUTOMATED_WARNINGS: &str = "large_yellow_circle";
pub(crate) const AUTOMATED_REJECTED: &str = "red_circle";
pub(crate) const AUTOMATED_UNDECIDED: &str = "white_circle";

/// The reasons of an automated error after which nothing re-sends the
/// validation.
const FINAL_ERRORS: [&str; 2] = ["sweep_exhausted", "too_large"];

/// The reactions a review thread's root carries: at most one for the
/// curator and one for the automated review.
pub(crate) fn reactions(state: &ReviewState<'_>) -> Vec<&'static str> {
    let automated = automated(state);
    let curator = match state.curation {
        Some(Curation {
            status: "approved", ..
        }) => Some(APPROVED),
        // The validator's rejection is the automated review's reaction.
        Some(Curation {
            status: "rejected",
            by_validator,
            ..
        }) => (!by_validator).then_some(REJECTED),
        Some(Curation {
            status: "pending",
            assigned: true,
            ..
        }) => Some(ASSIGNED),
        // While the automated review runs, the collection isn't in the curators' queue yet.
        Some(Curation {
            status: "pending", ..
        }) => (automated != Some(AUTOMATED_RUNNING)).then_some(AWAITING_CURATOR),
        _ => None,
    };
    curator.into_iter().chain(automated).collect()
}

fn automated(state: &ReviewState<'_>) -> Option<&'static str> {
    let started = state.started_at?;
    let approved = state.curation.is_some_and(|c| c.status == "approved");
    // A run older than the last approval belongs to the previous review.
    if !approved && state.approved_at.is_some_and(|at| started < at) {
        return None;
    }
    let Some((kind, payload)) = &state.verdict else {
        return Some(AUTOMATED_RUNNING);
    };
    Some(match kind.as_str() {
        "review.automated_passed" if warned(payload) => AUTOMATED_WARNINGS,
        "review.automated_passed" => AUTOMATED_PASSED,
        "review.automated_rejected" => AUTOMATED_REJECTED,
        "review.automated_error"
            if !FINAL_ERRORS.contains(
                &payload
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            ) =>
        {
            AUTOMATED_RUNNING
        }
        _ => AUTOMATED_UNDECIDED,
    })
}

fn warned(payload: &Map<String, Value>) -> bool {
    payload
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("findings").and_then(Value::as_array))
        .flatten()
        .any(|finding| finding.get("severity").and_then(Value::as_str) == Some("warning"))
}

/// A third-party collection's request only holds its assignee; its
/// decisions are its items' newest curations: pending while any waits,
/// rejected once none waits and any was rejected, approved otherwise.
fn summarized(statuses: &[String]) -> &'static str {
    if statuses.is_empty() || statuses.iter().any(|s| s == "pending") {
        "pending"
    } else if statuses.iter().any(|s| s == "rejected") {
        "rejected"
    } else {
        "approved"
    }
}

const CHANNEL_ID_LEN: std::ops::RangeInclusive<usize> = 7..=32;

/// Whether `channel` is a channel id rather than a name.
fn is_channel_id(channel: &str) -> bool {
    CHANNEL_ID_LEN.contains(&channel.len())
        && channel.starts_with(['C', 'G'])
        && channel
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

impl Bot {
    /// Posts `text` as the root of a new thread when `new_review`, else in
    /// the current one, then sets its reactions.
    pub(crate) async fn notice(
        &self,
        collection: Uuid,
        text: &str,
        new_review: bool,
    ) -> sqlx::Result<()> {
        let Some((collection, state)) = self.collection(collection).await? else {
            return Ok(());
        };
        let thread = if new_review {
            self.start(&collection, text).await?
        } else {
            self.reply(&collection, text).await?
        };
        if let Some(thread) = thread {
            self.sync_thread(&collection, thread, &state).await?;
        }
        Ok(())
    }

    /// Sets the reactions of the collection's current thread.
    pub(crate) async fn sync(&self, collection: Uuid) -> sqlx::Result<()> {
        let Some((collection, state)) = self.collection(collection).await? else {
            return Ok(());
        };
        if let Some(thread) = self.latest(collection.id).await? {
            self.sync_thread(&collection, thread, &state).await?;
        }
        Ok(())
    }

    /// The collection and the state of its review; `None` once it is gone.
    pub(crate) async fn collection(
        &self,
        collection: Uuid,
    ) -> sqlx::Result<Option<(Collection, OwnedState)>> {
        let mut conn = self.pool.acquire().await?;
        let row: Option<CollectionRow> = sqlx::query_as(
            "SELECT c.name, c.eth_address, c.third_party_id IS NOT NULL, \
               k.status, k.assignee, k.reviewed_by, \
               (SELECT array_agg(n.status) FROM ( \
                  SELECT DISTINCT ON (ic.item_id) ic.status FROM builder.item_curations ic \
                  JOIN builder.items i ON i.id = ic.item_id \
                  WHERE i.collection_id = c.id AND c.third_party_id IS NOT NULL \
                  ORDER BY ic.item_id, ic.created_at DESC) n), \
               s.payload->>'validationId', s.created_at, \
               (SELECT max(a.created_at) FROM builder.collection_events a \
                  WHERE a.collection_id = c.id AND a.type = 'review.approved') \
             FROM builder.collections c \
             LEFT JOIN LATERAL (SELECT status, assignee, reviewed_by FROM builder.collection_curations \
               WHERE collection_id = c.id ORDER BY created_at DESC LIMIT 1) k ON true \
             LEFT JOIN LATERAL (SELECT payload, created_at FROM builder.collection_events \
               WHERE collection_id = c.id AND type = 'review.automated_started' \
               ORDER BY created_at DESC, id DESC LIMIT 1) s ON true \
             WHERE c.id = $1",
        )
        .bind(collection)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((
            name,
            owner,
            third_party,
            status,
            assignee,
            reviewed_by,
            item_statuses,
            validation,
            started_at,
            approved_at,
        )) = row
        else {
            return Ok(None);
        };
        let verdict = match &validation {
            Some(validation) => super::events::verdict_of(&mut conn, collection, validation)
                .await
                .map_err(|e| sqlx::Error::Protocol(e.to_string()))?,
            None => None,
        };
        let item_statuses = item_statuses.unwrap_or_default();
        let status = if third_party {
            (status.is_some() || !item_statuses.is_empty())
                .then(|| summarized(&item_statuses).to_string())
        } else {
            status
        };
        Ok(Some((
            Collection {
                id: collection,
                name,
                owner,
                third_party,
            },
            OwnedState {
                status,
                assigned: assignee.is_some(),
                by_validator: !third_party && reviewed_by.as_deref() == Some(VALIDATOR),
                started_at,
                verdict,
                approved_at,
            },
        )))
    }

    async fn latest(&self, collection: Uuid) -> sqlx::Result<Option<Thread>> {
        let row: Option<(Uuid, String, String, Vec<String>)> = sqlx::query_as(
            "SELECT id, channel_id, ts, reactions FROM builder.collection_slack_threads \
             WHERE collection_id = $1 ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(collection)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(id, channel_id, ts, reactions)| Thread {
            id,
            channel_id,
            ts,
            reactions,
        }))
    }

    /// The newest thread, unless it is known to be in another channel than
    /// the configured one.
    async fn current(&self, collection: Uuid) -> sqlx::Result<Option<Thread>> {
        let channel = if is_channel_id(&self.slack.channel) {
            Some(self.slack.channel.clone())
        } else {
            self.channel_id.lock().expect("channel id").clone()
        };
        Ok(self
            .latest(collection)
            .await?
            .filter(|thread| channel.as_ref().is_none_or(|c| *c == thread.channel_id)))
    }

    async fn record(&self, collection: Uuid, channel: &str, ts: &str) -> sqlx::Result<Thread> {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO builder.collection_slack_threads (id, collection_id, channel_id, ts) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(id)
        .bind(collection)
        .bind(channel)
        .bind(ts)
        .execute(&self.pool)
        .await?;
        Ok(Thread {
            id,
            channel_id: channel.to_string(),
            ts: ts.to_string(),
            reactions: Vec::new(),
        })
    }

    /// The next notice starts a new thread.
    async fn drop_thread(
        &self,
        collection: &Collection,
        thread: &Thread,
        error: &str,
    ) -> sqlx::Result<()> {
        tracing::info!(collection = %collection.id, ts = %thread.ts, %error, "a curation thread's root is gone: dropping it");
        sqlx::query("DELETE FROM builder.collection_slack_threads WHERE id = $1")
            .bind(thread.id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn start(&self, collection: &Collection, text: &str) -> sqlx::Result<Option<Thread>> {
        let Ok(root) = self.post(text, None).await else {
            return Ok(None);
        };
        Ok(Some(
            self.record(collection.id, &root.channel, &root.ts).await?,
        ))
    }

    fn root_text(&self, collection: &Collection) -> String {
        format!(
            "{} Review of {} by {}",
            if collection.third_party {
                "📦"
            } else {
                "🎨"
            },
            self.links.collection(collection.id, &collection.name),
            self.links.person(&collection.owner, false)
        )
    }

    /// Posts `text` in the collection's current thread, starting one when
    /// there is none or its root is gone; the thread it went to.
    pub(crate) async fn reply(
        &self,
        collection: &Collection,
        text: &str,
    ) -> sqlx::Result<Option<Thread>> {
        let thread = match self.current(collection.id).await? {
            Some(thread) => Some(thread),
            None => self.start(collection, &self.root_text(collection)).await?,
        };
        let Some(mut thread) = thread else {
            return Ok(None);
        };
        let mut posted = self.post(text, Some(&thread.ts)).await;
        if let Err(error) = &posted
            && missing_message(error)
        {
            self.drop_thread(collection, &thread, error).await?;
            let Some(started) = self.start(collection, &self.root_text(collection)).await? else {
                return Ok(None);
            };
            thread = started;
            posted = self.post(text, Some(&thread.ts)).await;
        }
        match posted {
            // Replies go to the configured channel: when it moved since the thread started, the message landed
            // there without its thread, and becomes the root of the next one.
            Ok(posted) if posted.channel != thread.channel_id => Ok(Some(
                self.record(collection.id, &posted.channel, &posted.ts)
                    .await?,
            )),
            _ => Ok(Some(thread)),
        }
    }

    /// Diffs the reactions the review's state calls for against the ones
    /// the bot set, and stores what Slack took.
    pub(crate) async fn sync_thread(
        &self,
        collection: &Collection,
        thread: Thread,
        state: &OwnedState,
    ) -> sqlx::Result<()> {
        let wanted = reactions(&state.borrowed());
        let current = &thread.reactions;
        let mut kept: Vec<String> = current
            .iter()
            .filter(|name| wanted.contains(&name.as_str()))
            .cloned()
            .collect();
        let target = |name: &str| json!({ "channel": thread.channel_id, "timestamp": thread.ts, "name": name });
        for name in current
            .iter()
            .filter(|name| !wanted.contains(&name.as_str()))
        {
            if let Err(error) = self
                .call(
                    "reactions.remove",
                    Body::Json(target(name)),
                    &["no_reaction"],
                )
                .await
            {
                if missing_message(&error) {
                    return self.drop_thread(collection, &thread, &error).await;
                }
                kept.push(name.clone());
            }
        }
        for name in wanted
            .iter()
            .filter(|name| !current.iter().any(|c| c == *name))
        {
            match self
                .call(
                    "reactions.add",
                    Body::Json(target(name)),
                    &["already_reacted"],
                )
                .await
            {
                Ok(_) => kept.push((*name).to_string()),
                Err(error) if missing_message(&error) => {
                    return self.drop_thread(collection, &thread, &error).await;
                }
                Err(_) => {}
            }
        }
        let changed =
            kept.len() != current.len() || kept.iter().any(|name| !current.contains(name));
        if changed {
            sqlx::query("UPDATE builder.collection_slack_threads SET reactions = $2 WHERE id = $1")
                .bind(thread.id)
                .bind(&kept)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }
}

/// [`ReviewState`] as read.
#[derive(Debug, Default)]
pub(crate) struct OwnedState {
    status: Option<String>,
    assigned: bool,
    by_validator: bool,
    started_at: Option<NaiveDateTime>,
    verdict: Option<(String, Map<String, Value>)>,
    approved_at: Option<NaiveDateTime>,
}

impl OwnedState {
    fn borrowed(&self) -> ReviewState<'_> {
        ReviewState {
            curation: self.status.as_deref().map(|status| Curation {
                status,
                assigned: self.assigned,
                by_validator: self.by_validator,
            }),
            started_at: self.started_at,
            verdict: self.verdict.clone(),
            approved_at: self.approved_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: u32) -> Option<NaiveDateTime> {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 1)
            .unwrap()
            .and_hms_opt(12, minute, 0)
    }

    fn curation(status: &str) -> Option<Curation<'_>> {
        Some(Curation {
            status,
            assigned: false,
            by_validator: false,
        })
    }

    fn verdict(kind: &str, payload: Value) -> Option<(String, Map<String, Value>)> {
        Some((kind.into(), payload.as_object().cloned().unwrap()))
    }

    #[test]
    fn a_review_shows_the_curator_and_the_automated_review() {
        let none: Vec<&str> = Vec::new();
        assert_eq!(reactions(&ReviewState::default()), none);
        assert_eq!(
            reactions(&ReviewState {
                curation: curation("pending"),
                ..Default::default()
            }),
            [AWAITING_CURATOR]
        );
        assert_eq!(
            reactions(&ReviewState {
                curation: curation("pending"),
                started_at: at(1),
                ..Default::default()
            }),
            [AUTOMATED_RUNNING],
            "a running review is not in the curators' queue yet"
        );
        assert_eq!(
            reactions(&ReviewState {
                curation: Some(Curation {
                    status: "pending",
                    assigned: true,
                    by_validator: false
                }),
                started_at: at(1),
                verdict: verdict("review.automated_passed", json!({ "items": [] })),
                ..Default::default()
            }),
            [ASSIGNED, AUTOMATED_PASSED]
        );
        assert_eq!(
            reactions(&ReviewState {
                curation: curation("pending"),
                started_at: at(1),
                verdict: verdict(
                    "review.automated_passed",
                    json!({ "items": [{ "findings": [{ "severity": "warning" }] }] })
                ),
                ..Default::default()
            }),
            [AWAITING_CURATOR, AUTOMATED_WARNINGS]
        );
        assert_eq!(
            reactions(&ReviewState {
                curation: Some(Curation {
                    status: "rejected",
                    assigned: false,
                    by_validator: true
                }),
                started_at: at(1),
                verdict: verdict("review.automated_rejected", json!({})),
                ..Default::default()
            }),
            [AUTOMATED_REJECTED],
            "the validator's rejection is not a curator's"
        );
        assert_eq!(
            reactions(&ReviewState {
                curation: curation("rejected"),
                ..Default::default()
            }),
            [REJECTED]
        );
    }

    #[test]
    fn an_error_runs_until_it_is_final_and_an_old_run_belongs_to_its_review() {
        let error = |reason: &str| ReviewState {
            curation: curation("pending"),
            started_at: at(1),
            verdict: verdict("review.automated_error", json!({ "reason": reason })),
            ..Default::default()
        };
        assert_eq!(reactions(&error("timeout")), [AUTOMATED_RUNNING]);
        assert_eq!(
            reactions(&error("sweep_exhausted")),
            [AWAITING_CURATOR, AUTOMATED_UNDECIDED]
        );
        assert_eq!(
            reactions(&ReviewState {
                curation: curation("pending"),
                started_at: at(1),
                verdict: verdict("review.human_required", json!({})),
                ..Default::default()
            }),
            [AWAITING_CURATOR, AUTOMATED_UNDECIDED]
        );
        let old_run = ReviewState {
            curation: curation("pending"),
            started_at: at(1),
            verdict: verdict("review.automated_passed", json!({})),
            approved_at: at(2),
        };
        assert_eq!(reactions(&old_run), [AWAITING_CURATOR]);
        let approved = ReviewState {
            curation: curation("approved"),
            ..old_run
        };
        assert_eq!(reactions(&approved), [APPROVED, AUTOMATED_PASSED]);
    }

    #[test]
    fn a_third_party_review_is_its_items_curations() {
        let statuses = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(summarized(&statuses(&[])), "pending");
        assert_eq!(summarized(&statuses(&["approved", "pending"])), "pending");
        assert_eq!(summarized(&statuses(&["approved", "rejected"])), "rejected");
        assert_eq!(summarized(&statuses(&["approved"])), "approved");
    }

    #[test]
    fn a_channel_id_is_told_from_a_name() {
        assert!(is_channel_id("C0EXAMPLE1"));
        assert!(is_channel_id("G0123456"));
        assert!(!is_channel_id("curation-example"));
        assert!(!is_channel_id("C01"));
    }
}
