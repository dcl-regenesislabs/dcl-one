use super::{Event, Settings, alerts};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::Duration;

pub(super) fn decorate(pool: PgPool, live: bool, key: String, address: String) {
    // No queue for profile work and no wait on the dispatch path.
    let Some(mut conn) = pool.try_acquire() else {
        return;
    };
    tokio::spawn(async move {
        let _=tokio::time::timeout(Duration::from_millis(150),sqlx::query(
            "UPDATE credits.shop_activity a SET data=jsonb_set(a.data,'{profile}',to_jsonb(left(d.entity_metadata->'v'->'avatars'->0->>'name',128)))
             FROM content.active_pointers p JOIN content.deployments d ON d.entity_id=p.entity_id
             WHERE p.pointer=$1 AND p.entity_type='profile' AND a.live=$2 AND a.identity=$3 AND a.state='pending' AND a.batch IS NULL AND a.data->>'address'=$1
             AND json_typeof(d.entity_metadata->'v'->'avatars'->0->'name')='string'")
            .bind(address).bind(live).bind(key).execute(&mut *conn)).await;
    });
}

fn safe(raw: &str, n: usize) -> String {
    raw.chars().filter(|c| !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'..='\u{200f}'|'\u{061c}'|'\u{feff}'))
        .map(|c|match c{'@'=>'＠','|'=>'¦','*'=>'∗','_'=>'＿','~'=>'∼','\u{60}'=>'’',c=>c})
        .collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(n).collect::<String>()
        .replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;")
}

fn person(s: &Settings, e: &Event) -> String {
    let Some(address) = e.wallet() else {
        return "Buyer unavailable".into();
    };
    let mut label = safe(e.field("profile"), 32);
    if label.is_empty() {
        label = format!("{}…{}", &address[..4], &address[40..])
    }
    format!("<{}/shop/accounts/{address}|{label}>", s.site)
}

fn cents(c: i64) -> String {
    if c % 100 == 0 {
        format!("${}", c / 100)
    } else {
        format!("${}.{:02}", c / 100, c % 100)
    }
}

fn tx(e: &Event, label: &str) -> String {
    let id = if e.field("network") == "matic" {
        137
    } else {
        1
    };
    alerts::tx_ref(Some(id), Some(e.field("hash")))
        .map(|v| format!("  ·  {}", v.replace("|tx>", &format!("|{label}>"))))
        .unwrap_or_default()
}

fn item(s: &Settings, line: &Value) -> String {
    let name = safe(
        line["name"]
            .as_str()
            .filter(|v| !v.is_empty())
            .unwrap_or("Shop item"),
        64,
    );
    if let Some(contract) = line["contract"]
        .as_str()
        .and_then(super::super::usage::normalize_address)
    {
        for (field, route) in [("item", "item"), ("token", "token")] {
            if let Some(id) = line[field]
                .as_str()
                .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            {
                return format!("<{}/shop/{route}/{contract}/{id}|{name}>", s.site);
            }
        }
    }
    name
}

fn sale(s: &Settings, e: &Event, batch: bool) -> (String, String, String) {
    let lines = e.data["lines"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut names = lines
        .iter()
        .take(3)
        .map(|l| item(s, l))
        .collect::<Vec<_>>()
        .join(", ");
    if lines.len() > 3 {
        names.push_str(&format!(" +{} more", lines.len() - 3))
    }
    let kind = if lines.len() == 1 {
        lines[0]["label"].as_str().unwrap_or("Item")
    } else {
        "Bundle"
    };
    if names.is_empty() {
        names = kind.to_owned()
    }
    if !batch
        && lines.len() == 1
        && let Some(collection) = lines[0]["collection"].as_str().filter(|v| !v.is_empty())
    {
        let label = safe(collection, 48);
        if let Some(contract) = lines[0]["contract"]
            .as_str()
            .and_then(super::super::usage::normalize_address)
        {
            names.push_str(&format!(
                " from <{}/shop/collection/{contract}|{label}>",
                s.site
            ));
        }
    }
    let network = if e.field("network") == "matic" {
        "Polygon"
    } else {
        "Ethereum"
    };
    let who = person(s, e);
    let price = safe(e.field("payment"), 100);
    let (emoji, verb) = match kind {
        "NAME" if e.field("venue") == "name_fee" => ("🏷️", "registered"),
        "NAME" => ("🏷️", "sold"),
        "LAND" => ("🌎", "sold"),
        "Emote" => ("💃", "sold"),
        "Wearable" => ("🧥", "sold"),
        _ => ("🛍️", "sold"),
    };
    let title = format!("{emoji} {kind} {verb}");
    if batch {
        (
            title,
            format!("{names}  ·  *{price}*"),
            format!(
                "{kind}  ·  {who}{}",
                tx(e, &format!("{network} transaction"))
            ),
        )
    } else {
        let text = if e.wallet().is_none() || matches!(e.field("method"), "unknown" | "other") {
            format!("*{price}*  ·  {who}")
        } else {
            format!("*{price}* paid by {who}")
        };
        (
            title,
            format!("{names}\n{text}"),
            format!(
                "{}  ·  {network}{}",
                e.field("surface"),
                tx(e, "View transaction")
            ),
        )
    }
}

fn details(s: &Settings, e: &Event) -> (String, String, String) {
    let d = &e.data;
    let who = person(s, e);
    let number = |k: &str| d[k].as_i64().unwrap_or_default();
    let amount = |k: &str| alerts::credits_text(e.field(k));
    let currency = safe(&e.field("currency").to_uppercase(), 4);
    let money = |k: &str| {
        if currency == "USD" {
            format!("{} USD", cents(number(k)))
        } else {
            format!("{} minor units {currency}", number(k))
        }
    };
    match e.kind.as_str() {
        "sale" => sale(s, e, false),
        "collection" => {
            let title = safe(e.field("name"), 64);
            let name = if let Some(contract) =
                super::super::usage::normalize_address(e.field("contract"))
            {
                format!("<{}/shop/collection/{contract}|{title}>", s.site)
            } else {
                title
            };
            let counts = if d["completeCounts"] == true {
                format!(
                    "*{} wearables*  ·  *{} emotes*",
                    number("wearables"),
                    number("emotes")
                )
            } else {
                format!("*{} items*", number("count"))
            };
            (
                "🎨 Collection published".into(),
                format!("{name} by {who}\n{counts}"),
                format!(
                    "{}{}",
                    if e.field("network") == "matic" {
                        "Polygon"
                    } else {
                        "Ethereum"
                    },
                    tx(e, "View transaction")
                ),
            )
        }
        alerts::PACK_CREDITED => {
            let n = number("quantity").max(1);
            let total = amount("credits");
            let packs = match total.parse::<i64>() {
                Ok(t) if n > 1 && t % n == 0 => format!("{n} × {} Credits packs", t / n),
                _ => format!("{n} pack(s)"),
            };
            let source = safe(e.field("source"), 30);
            (
                "💳 Credits pack purchased".into(),
                format!(
                    "*{total} Credits* added to {who}\n{packs}  ·  *{}* paid via Stripe",
                    money("chargedCents")
                ),
                if source.is_empty() {
                    "Order complete".into()
                } else {
                    format!("{source}  ·  Order complete")
                },
            )
        }
        alerts::PACK_REVERSED => {
            let loss = if d["hasShortfall"] == true {
                format!(". Review the {} Credits outstanding.", amount("shortfall"))
            } else {
                String::new()
            };
            if e.field("reversalKind") == "chargeback" {
                (
                    "⚠️ Chargeback opened".into(),
                    format!(
                        "*{}* disputed  ·  {who}\n*{} of {} Credits* recovered{loss}",
                        money("amount"),
                        amount("removed"),
                        amount("chargedBack")
                    ),
                    "Stripe".into(),
                )
            } else {
                (
                    "↩️ Credits pack refunded".into(),
                    format!(
                        "*{}* refunded via Stripe  ·  {who}\n*{} Credits* removed from the wallet{loss}",
                        money("amount"),
                        amount("removed")
                    ),
                    "Stripe".into(),
                )
            }
        }
        "dispute_won" => (
            "✅ Dispute won".into(),
            format!(
                "*{} Credits* restored to {who}\nStripe closed the *{}* dispute in our favor.",
                amount("restored"),
                money("amount")
            ),
            "Stripe".into(),
        ),
        alerts::REPEATED_EXPIRY => (
            "⏳ Checkout stuck".into(),
            format!(
                "{who} had *{} expired attempts in 30 minutes* for {}.\nCheck the relay and settlement status before retrying.",
                number("attempts"),
                item(s, d)
            ),
            "Polygon".into(),
        ),
        _ => {
            let items = d["items"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| format!("{v} {}", safe(k, 20)))
                .collect::<Vec<_>>()
                .join("  ·  ");
            (
                format!("📊 Shop recap for {}", e.field("day")),
                format!(
                    "*{} purchases* by *{} known buyers*  ·  {} collections published\n*Items sold*  {}\n*Payment method*  {} MANA only  ·  {} Credits only  ·  {} Credits + MANA  ·  {} other\n*Stripe*  {} packs sold  ·  {} USD gross\n*Reversals*  {}  ·  {} USD",
                    number("sales"),
                    number("buyers"),
                    number("collections"),
                    if items.is_empty() { "None" } else { &items },
                    number("mana"),
                    number("credits"),
                    number("split"),
                    number("other"),
                    number("packs"),
                    cents(number("gross")),
                    number("reversals"),
                    cents(number("reversed"))
                ),
                format!(
                    "{}  ·  {} payments unclassified  ·  {} buyers unavailable",
                    if d["incomplete"] == true {
                        "⚠️ Incomplete chain coverage"
                    } else {
                        "Confirmed activity"
                    },
                    number("unknown"),
                    number("unknownBuyers")
                ),
            )
        }
    }
}

pub(super) fn render(s: &Settings, rows: &[Event]) -> Value {
    render_at(s, rows, chrono::Utc::now().timestamp())
}

pub(super) fn render_at(s: &Settings, rows: &[Event], now: i64) -> Value {
    let head = &rows[0];
    let delayed = (head.lifetime() > super::FRESH && now - head.occurred >= super::FRESH)
        .then(|| chrono::DateTime::from_timestamp(head.occurred, 0))
        .flatten()
        .map(|at| format!("Delayed · {} UTC", at.format("%Y-%m-%d %H:%M:%S")));
    if head.kind == "daily_financial" {
        let report = super::super::daily_summary::message(&head.data);
        let text = match delayed {
            Some(label) => format!("{label}\n{report}"),
            None => report,
        };
        return json!({"channel":s.channels[1],"text":text,
            "unfurl_links":false,"unfurl_media":false,"parse":"none"});
    }
    let many = rows.len() > 1;
    let mut blocks = Vec::new();
    let mut fallback = String::new();
    for (i, e) in rows.iter().enumerate() {
        let (title, text, context) = if many {
            sale(s, e, true)
        } else {
            details(s, e)
        };
        if i == 0 {
            if let Some(label) = &delayed {
                blocks.push(
                    json!({"type":"context","elements":[{"type":"plain_text","text":label}]}),
                );
                fallback.push_str(label);
                fallback.push('\n');
            }
            let header = if many {
                format!("🛍️ {} Shop purchases", rows.len())
            } else {
                title
            };
            fallback.push_str(&header);
            blocks.push(json!({"type":"header","text":{"type":"plain_text","text":header}}));
        } else {
            blocks.push(json!({"type":"divider"}))
        }
        blocks.push(json!({"type":"section","text":{"type":"mrkdwn","text":text,"verbatim":true}}));
        blocks.push(
            json!({"type":"context","elements":[{"type":"mrkdwn","text":context,"verbatim":true}]}),
        );
        fallback.push_str(&format!("\n{text}\n{context}"));
    }
    if many && let Some(end) = head.data["window"].as_i64() {
        let fmt = |t| {
            chrono::DateTime::from_timestamp(t, 0)
                .map(|d| d.format("%H:%M").to_string())
                .unwrap_or_default()
        };
        let label = format!(
            "{}–{} UTC",
            fmt(end - head.data["width"].as_i64().unwrap_or(s.window)),
            fmt(end)
        );
        blocks.push(json!({"type":"context","elements":[{"type":"plain_text","text":label}]}));
        fallback.push_str(&format!("\n{label}"));
    }
    // Accessible fallback retains labels only, without rich-link targets.
    let mut plain = String::new();
    for (i, part) in fallback.split('<').enumerate() {
        if i == 0 {
            plain.push_str(part)
        } else if let Some((_, tail)) = part.split_once('|') {
            plain.push_str(&tail.replacen('>', "", 1))
        }
    }
    json!({"channel":s.channels[usize::from(head.private())],"text":plain,"blocks":blocks,"unfurl_links":false,"unfurl_media":false,"parse":"none"})
}
