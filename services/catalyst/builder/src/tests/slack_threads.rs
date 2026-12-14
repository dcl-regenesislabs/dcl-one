//! The curators' Slack threads as a review meets them: a publication starts
//! a thread whose root carries the review's state as reactions, and a
//! verdict from the current claim is reported in it, each item with the
//! pictures the verdict names.

use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::validator::{
    Node, SLACK_CHANNEL_ID, claim, node, picture_png, published, result_of, upload_picture, verdict,
};

async fn threads(pool: &PgPool, collection: Uuid) -> Vec<(String, String, Vec<String>)> {
    sqlx::query_as(
        "SELECT channel_id, ts, reactions FROM builder.collection_slack_threads \
         WHERE collection_id = $1 ORDER BY created_at, id",
    )
    .bind(collection)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Turns the review flow on beside the automated review, so verdicts change
/// the curation and the timeline.
async fn review_flow(node: &Node) {
    sqlx::query("DELETE FROM explore_api.feature_flags WHERE app = 'builder'")
        .execute(&node.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO explore_api.feature_flags (app, document, fetched_at) VALUES ('builder', $1, timezone('UTC', now()))",
    )
    .bind(json!({
        "flags": { "builder-auto-curation": true, "builder-auto-curation-review-flow": true },
        "variants": {},
    }))
    .execute(&node.pool)
    .await
    .unwrap();
}

fn texts(calls: &[Value]) -> Vec<&str> {
    calls
        .iter()
        .map(|call| call["text"].as_str().unwrap_or_default())
        .collect()
}

#[tokio::test]
async fn a_review_is_one_thread_whose_root_shows_its_state_and_reports_the_verdict() {
    let Some(node) = node().await else {
        return;
    };
    review_flow(&node).await;
    let (id, items) = published(&node, "Threaded", 2).await;
    node.state.notices.settled().await;
    let slack = &node.slack;
    let posts = slack.calls("chat.postMessage");
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert!(
        posts[0].get("thread_ts").is_none(),
        "the publication is the root"
    );
    let root = threads(&node.pool, id).await;
    assert_eq!(root.len(), 1);
    let (channel, ts, _) = &root[0];
    assert_eq!(channel, SLACK_CHANNEL_ID);
    assert_eq!(
        root[0].2,
        ["hourglass_flowing_sand"],
        "the automated review runs, so the collection waits for no curator yet"
    );
    assert_eq!(
        slack.calls("reactions.add"),
        [json!({ "channel": channel, "timestamp": ts, "name": "hourglass_flowing_sand" })]
    );

    let (_, claimed) = claim(&node).await;
    let data = claimed["data"].clone();
    let front = picture_png(256, 1);
    let hash = dcl_auth::hash_bytes_v1(&front);
    assert_eq!(
        upload_picture(
            &node,
            &data["validationId"],
            &data["claimId"],
            &json!(items[0]),
            &front
        )
        .await
        .0,
        200
    );
    let mut rejected = result_of(&claimed, "rejected");
    rejected["items"][0]["pictures"] = json!([{ "hash": hash, "view": "worn-male" }]);
    rejected["items"][1]["findings"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "rule": "R-3", "check": "texture-size", "severity": "warning", "message": "<!channel> big *texture*", "bodyShape": "female" }));
    assert_eq!(verdict(&node, id, &rejected).await.0, 204);
    node.state.notices.settled().await;

    let posts = slack.calls("chat.postMessage");
    let replies = &posts[1..];
    assert!(
        replies.iter().all(|post| post["thread_ts"] == json!(ts)),
        "everything after the root replies in its thread: {replies:?}"
    );
    let replied = texts(replies);
    assert!(
        replied[0].starts_with(&format!(
            "*Collection {id}*\n*Verdict* ❌ Rejected — one or more items failed"
        )),
        "{}",
        replied[0]
    );
    assert!(
        replied[0].contains("• *Item 0* — ❌ Failed · 1 to fix"),
        "{}",
        replied[0]
    );
    assert!(
        replied[0].contains("• *Item 1* — ❌ Failed · 1 to fix, 1 to check"),
        "{}",
        replied[0]
    );
    let second = replied[1];
    assert!(
        second.starts_with("*Item 1*\n*❌ Failed* · 1 to fix, 1 to check"),
        "{second}"
    );
    assert!(
        second.contains("*To fix*\n❌ *count* · triangles\n• Too many triangles"),
        "{second}"
    );
    assert!(second.contains("*Worth a look*\n⚠️ *texture-size* · R-3\n• &lt;!channel&gt; big \u{200B}*\u{200B}texture\u{200B}*\u{200B} _(female only)_"), "{second}");

    let tickets = slack.calls("files.getUploadURLExternal");
    assert_eq!(tickets.len(), 1, "{tickets:?}");
    assert_eq!(tickets[0]["filename"], "worn-male.png");
    assert_eq!(tickets[0]["length"], front.len().to_string());
    assert_eq!(tickets[0]["alt_txt"], "Item 0 worn-male");
    assert_eq!(
        slack.uploads(),
        [(
            tickets_file(&slack.calls("files.completeUploadExternal")),
            front.len()
        )]
    );
    let completed = slack.calls("files.completeUploadExternal");
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0]["channel_id"], SLACK_CHANNEL_ID);
    assert_eq!(completed[0]["thread_ts"], json!(ts));
    let comment = completed[0]["initial_comment"].as_str().unwrap();
    assert!(
        comment.starts_with("*Item 0*\n*❌ Failed* · 1 to fix"),
        "{comment}"
    );

    assert_eq!(
        threads(&node.pool, id).await[0].2,
        ["red_circle"],
        "the validator's rejection is the automated review's reaction, not a curator's"
    );
    assert_eq!(
        slack.calls("reactions.remove"),
        [json!({ "channel": channel, "timestamp": ts, "name": "hourglass_flowing_sand" })]
    );

    let before = slack.calls("chat.postMessage").len();
    assert_eq!(verdict(&node, id, &rejected).await.0, 204);
    node.state.notices.settled().await;
    assert_eq!(
        slack.calls("chat.postMessage").len(),
        before,
        "a verdict from a claim that isn't current reports nothing"
    );
}

fn tickets_file(completed: &[Value]) -> String {
    completed[0]["files"][0]["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_reply_whose_root_is_gone_starts_a_new_thread() {
    let Some(node) = node().await else {
        return;
    };
    let (id, _) = published(&node, "Rethreaded", 1).await;
    node.state.notices.settled().await;
    let first = threads(&node.pool, id).await;
    assert_eq!(first.len(), 1);
    assert!(first[0].2.is_empty(), "no review was requested yet");

    *node.slack.refuse_replies.lock().unwrap() = Some("thread_not_found");
    let (_, claimed) = claim(&node).await;
    assert_eq!(
        verdict(&node, id, &result_of(&claimed, "passed")).await.0,
        204
    );
    node.state.notices.settled().await;

    let now = threads(&node.pool, id).await;
    assert_eq!(now.len(), 1, "the gone thread's row is dropped: {now:?}");
    assert_ne!(now[0].1, first[0].1);
    let posts = node.slack.calls("chat.postMessage");
    let root = posts
        .iter()
        .find(|post| {
            post["thread_ts"].is_null() && post["text"].as_str().unwrap().contains(" Review of <")
        })
        .expect("a short root for the new thread");
    assert!(
        root["text"].as_str().unwrap().starts_with(
            "🎨 Review of <https://creators.example.org/collections/editor?collection="
        ),
        "{root}"
    );
    let last = posts.last().unwrap();
    assert_eq!(
        last["thread_ts"],
        json!(now[0].1),
        "the report goes to the new thread"
    );
}
