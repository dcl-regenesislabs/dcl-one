//! The curators' view of a verdict, posted in the collection's review thread
//! once a verdict from the current claim is taken: one message for the
//! collection, then one reply per item with every finding, the model's
//! summary and the pictures the verdict names, read from the item-files
//! tree and attached through Slack's external upload. Best effort: a picture
//! that can't be read or uploaded leaves its item a reply without pictures.

use std::time::Duration;

use serde_json::{Value, json};
use uuid::Uuid;

use super::claims::{Outcome, ResultItem};
use crate::curation::slack::{Body, Bot, escape, one_line};
use crate::curation::slack_threads::Thread;

/// The most characters of one message; past it the lines left are counted.
pub const MAX_TEXT: usize = 12_000;
/// The longest alt text Slack takes for a file.
const MAX_ALT: usize = 1_000;
/// How long the next item waits for Slack to post an upload's message, so
/// the items stay in order in the thread, and how often it looks.
const SHARE_WAIT: Duration = Duration::from_secs(20);
const SHARE_POLL: Duration = Duration::from_secs(1);
/// The pause instead when the upload can't be looked up.
const SHARE_SETTLE: Duration = Duration::from_secs(5);
const CODE_REVIEW: &str = "smart-wearable-code: ";

/// A verdict as the curators read it.
pub struct Report {
    pub(crate) validation: Uuid,
    pub(crate) outcome: Outcome,
    pub(crate) reason: Option<String>,
    pub(crate) rules_version: String,
    /// Each judged item with its name.
    pub(crate) items: Vec<(String, ResultItem)>,
}

fn item_verdict(item: &ResultItem) -> &'static str {
    match (item.passed, item.unsupported == Some(true), &item.error) {
        (Some(true), ..) => "✅ Passed",
        (Some(false), ..) => "❌ Failed",
        (None, true, _) => {
            "🧑‍⚖️ No verdict: the validator cannot judge this kind of item — a curator decides"
        }
        (None, false, Some(_)) => "💥 Could not be validated",
        (None, false, None) => "⚠️ No verdict: a visual check was not answered",
    }
}

fn collection_verdict(report: &Report) -> &'static str {
    match report.outcome {
        Outcome::Passed => "✅ Passed — every item passed",
        Outcome::Rejected => "❌ Rejected — one or more items failed",
        Outcome::Error if report.reason.as_deref() == Some(super::claims::UNSUPPORTED) => {
            "🧑‍⚖️ Needs a curator — some items cannot be judged automatically"
        }
        Outcome::Error => "⚠️ Error — some items have no verdict; sending it again may decide them",
    }
}

/// One check's findings: its lines (text, error, the one body shape it
/// holds for) and the fix they all share.
struct Check<'a> {
    check: &'a str,
    rule: &'a str,
    error: bool,
    lines: Vec<(&'a str, bool, Option<&'a str>)>,
    fix: Option<&'a str>,
}

/// The item's findings by check, the ones that fail it first; a finding
/// told for both body shapes is told once.
fn checks(item: &ResultItem) -> Vec<Check<'_>> {
    let mut checks: Vec<Check<'_>> = Vec::new();
    for finding in &item.findings {
        let at = match checks.iter().position(|c| c.check == finding.check) {
            Some(at) => at,
            None => {
                checks.push(Check {
                    check: &finding.check,
                    rule: &finding.rule,
                    error: false,
                    lines: Vec::new(),
                    fix: finding.fix.as_deref(),
                });
                checks.len() - 1
            }
        };
        let check = &mut checks[at];
        let error = finding.is_error();
        check.error |= error;
        if check.fix != finding.fix.as_deref() {
            check.fix = None;
        }
        let shape = finding.body_shape();
        match check
            .lines
            .iter()
            .position(|(text, e, _)| *text == finding.message && *e == error)
        {
            Some(line) => {
                if check.lines[line].2 != shape {
                    check.lines[line].2 = None;
                }
            }
            None => check.lines.push((&finding.message, error, shape)),
        }
    }
    for check in &mut checks {
        check.lines.sort_by_key(|(_, error, _)| !error);
    }
    checks.sort_by_key(|check| !check.error);
    checks
}

fn counts(checks: &[Check<'_>]) -> String {
    let to_fix = checks.iter().filter(|c| c.error).count();
    let to_check = checks.len() - to_fix;
    let parts: Vec<String> = [(to_fix, "to fix"), (to_check, "to check")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
    if parts.is_empty() {
        "nothing to fix".into()
    } else {
        parts.join(", ")
    }
}

fn mark(error: bool) -> &'static str {
    if error { "❌" } else { "⚠️" }
}

fn inert(text: &str) -> String {
    escape(&one_line(text))
}

/// `lines` joined, cut to [`MAX_TEXT`] with the lines left counted.
fn joined(lines: Vec<String>) -> String {
    let mut text = String::new();
    let mut length = 0;
    for (shown, line) in lines.iter().enumerate() {
        let next = line.chars().count() + 1;
        if length + next > MAX_TEXT - 32 {
            text.push_str(&format!("_+{} more_", lines.len() - shown));
            return text;
        }
        length += next;
        text.push_str(line);
        text.push('\n');
    }
    text.trim_end().to_string()
}

/// The collection's message: its verdict and one line per item.
pub(crate) fn collection_text(collection: Uuid, report: &Report) -> String {
    let mut lines = vec![
        format!("*Collection {collection}*"),
        format!("*Verdict* {}", collection_verdict(report)),
    ];
    for (name, item) in &report.items {
        lines.push(format!(
            "• *{}* — {} · {}",
            inert(name),
            item_verdict(item),
            counts(&checks(item))
        ));
    }
    let count = report.items.len();
    lines.push(format!(
        "_validation {} · {count} item{} · rules v{}_",
        report.validation,
        if count == 1 { "" } else { "s" },
        inert(&report.rules_version)
    ));
    joined(lines)
}

/// One item's reply: its verdict, what to fix, what to look at, then the
/// model's review.
pub(crate) fn item_text(name: &str, item: &ResultItem) -> String {
    let checks = checks(item);
    let mut lines = vec![
        format!("*{}*", inert(name)),
        format!("*{}* · {}", item_verdict(item), counts(&checks)),
    ];
    if let Some(error) = &item.error {
        lines.push(inert(error));
    }
    for (title, error) in [("To fix", true), ("Worth a look", false)] {
        let shown: Vec<&Check<'_>> = checks.iter().filter(|c| c.error == error).collect();
        if shown.is_empty() {
            continue;
        }
        lines.push(String::new());
        lines.push(format!("*{title}*"));
        for check in shown {
            lines.push(format!(
                "{} *{}* · {}",
                mark(check.error),
                inert(check.check),
                inert(check.rule)
            ));
            for (text, line_error, shape) in &check.lines {
                let other = if *line_error == check.error {
                    String::new()
                } else {
                    format!("{} ", mark(*line_error))
                };
                let only = shape.map(|s| format!(" _({s} only)_")).unwrap_or_default();
                lines.push(format!("• {other}{}{only}", inert(text)));
            }
            if let Some(fix) = check.fix {
                lines.push(format!("↳ _{}_", inert(fix)));
            }
        }
    }
    let summary = item.visual_summary.as_deref().unwrap_or_default();
    if let Some(code) = summary
        .lines()
        .find_map(|line| line.strip_prefix(CODE_REVIEW))
    {
        lines.push(String::new());
        lines.push(format!("*What the code does* {}", inert(code)));
    }
    let reviewed: Vec<String> = summary
        .lines()
        .filter_map(|line| line.split(':').next().map(str::trim))
        .filter(|check| !check.is_empty())
        .map(|reviewed| {
            let outcome = match checks.iter().find(|c| c.check == reviewed) {
                Some(check) => mark(check.error),
                None => "✅",
            };
            format!("{outcome} {}", inert(reviewed))
        })
        .collect();
    if !reviewed.is_empty() {
        lines.push(String::new());
        lines.push(format!("*Model review* {}", reviewed.join(" · ")));
    }
    lines.push(format!(
        "_item {} · content {}_",
        inert(&item.item_id),
        inert(&item.content_hash)
    ));
    joined(lines)
}

impl Bot {
    /// Posts `report` in the collection's review thread, then sets its
    /// reactions.
    pub(crate) async fn report(&self, collection: Uuid, report: &Report) -> sqlx::Result<()> {
        let Some((collection, state)) = self.collection(collection).await? else {
            return Ok(());
        };
        let Some(thread) = self
            .reply(&collection, &collection_text(collection.id, report))
            .await?
        else {
            return Ok(());
        };
        for (name, item) in &report.items {
            self.item_reply(&thread, name, item).await;
        }
        self.sync_thread(&collection, thread, &state).await
    }

    /// One message per item: its text as the upload's comment, its
    /// pictures right under it; without pictures, the text alone.
    async fn item_reply(&self, thread: &Thread, name: &str, item: &ResultItem) {
        let text = item_text(name, item);
        let files = match self.upload_pictures(name, item).await {
            Ok(files) => files,
            Err(error) => {
                tracing::warn!(item = %item.item_id, %error, "a validation's pictures did not reach Slack: posting the item without them");
                Vec::new()
            }
        };
        let Some(first) = files
            .first()
            .and_then(|f| f["id"].as_str())
            .map(str::to_string)
        else {
            let _ = self.post(&text, Some(&thread.ts)).await;
            return;
        };
        let completed = self
            .call(
                "files.completeUploadExternal",
                Body::Json(json!({
                    "files": files,
                    "channel_id": thread.channel_id,
                    "thread_ts": thread.ts,
                    "initial_comment": text,
                })),
                &[],
            )
            .await;
        match completed {
            Ok(_) => self.share_landed(&first).await,
            Err(_) => {
                let _ = self.post(&text, Some(&thread.ts)).await;
            }
        }
    }

    /// The item's pictures uploaded, not yet shared anywhere.
    async fn upload_pictures(&self, name: &str, item: &ResultItem) -> Result<Vec<Value>, String> {
        let mut files = Vec::new();
        for picture in &item.pictures {
            let bytes = self
                .blobs
                .retrieve(&picture.hash)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("picture {} is not stored", picture.hash))?;
            let title: String = format!("{} {}", one_line(name), picture.view)
                .chars()
                .take(MAX_ALT)
                .collect();
            let ticket = self
                .call(
                    "files.getUploadURLExternal",
                    Body::Form(vec![
                        ("filename", format!("{}.png", picture.view)),
                        ("length", bytes.len().to_string()),
                        ("alt_txt", title.clone()),
                    ]),
                    &[],
                )
                .await?;
            let (Some(url), Some(id)) = (ticket["upload_url"].as_str(), ticket["file_id"].as_str())
            else {
                return Err("no upload_url or file_id".into());
            };
            let sent = self
                .client
                .post(url)
                .header("content-type", "application/octet-stream")
                .timeout(crate::curation::slack::TIMEOUT)
                .body(bytes)
                .send()
                .await
                .map_err(|_| "the upload failed".to_string())?;
            if !sent.status().is_success() {
                return Err(format!("the upload answered {}", sent.status()));
            }
            files.push(json!({ "id": id, "title": title }));
        }
        Ok(files)
    }

    /// Waits until Slack has posted a shared file's message.
    async fn share_landed(&self, file: &str) {
        let mut waited = Duration::ZERO;
        while waited < SHARE_WAIT {
            let Ok(answer) = self
                .call(
                    "files.info",
                    Body::Form(vec![("file", file.to_string())]),
                    &[],
                )
                .await
            else {
                tokio::time::sleep(SHARE_SETTLE).await;
                return;
            };
            let shares = &answer["file"]["shares"];
            let shared = ["public", "private"]
                .iter()
                .any(|kind| shares[kind].as_object().is_some_and(|s| !s.is_empty()));
            if shared {
                return;
            }
            tokio::time::sleep(SHARE_POLL).await;
            waited += SHARE_POLL;
        }
    }
}
