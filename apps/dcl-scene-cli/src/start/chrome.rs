//! The chrome every page on this server shares — one stylesheet, one escape,
//! one document shell — so `/` and `/deploy` cannot drift into looking like
//! different servers.

use axum::http::header;
use axum::response::{IntoResponse, Response};

/// The CLI's tokens over ui3: its own few, the `--ui-*` map and the light
/// scheme. A page outside this server's chrome takes these and [`ui3`].
pub(crate) const TOKENS: &str = include_str!("tokens.css");

/// The CLI's own sheet: what ui3 has no element for.
pub(crate) const STYLE: &str = concat!(include_str!("tokens.css"), include_str!("landing.css"));

const UI3_SHEETS: [&str; 3] = [
    include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/library/ui/apps/sites/primitives.css"
    )),
    include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/apps/creator-hub/packages/creator-hub/renderer/src/atoms/button.css"
    )),
    include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/apps/sites/src/features/components/chrome/surface.css"
    )),
];

/// The ui3 tokens and elements (`.btn`, `.u-*`, `.ui-card`, `.ui-filter`),
/// emitted ahead of [`STYLE`]. A page is one document with nothing to fetch,
/// so an `@import` line is dropped.
pub(crate) fn ui3() -> &'static str {
    static CSS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CSS.get_or_init(|| {
        UI3_SHEETS
            .iter()
            .flat_map(|sheet| sheet.lines())
            .filter(|line| !line.trim_start().starts_with("@import"))
            .flat_map(|line| [line, "\n"])
            .collect()
    })
}

pub(crate) fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn radio_tab(name: &str, value: &str, label: &str, checked: bool) -> String {
    format!(
        r#"<label class="jn2__tab"><input class="jn2__tab-r" type="radio" name="{}" value="{}"{}>{label}</label>"#,
        esc(name),
        esc(value),
        if checked { " checked" } else { "" },
    )
}

pub(crate) fn kv(k: &str, v: String) -> String {
    format!(
        r#"<div class="kv"><span class="k">{}</span>{v}</div>"#,
        esc(k)
    )
}

/// Headers keep a preview page from being cached while the scene under it
/// changes, and keep it out of a stranger's frame: the page's own scripts
/// send the token with every edit, so a cross-site iframe of `/` would be
/// a clickjacked editor.
pub(crate) fn html(body: String) -> Response {
    let mut response = (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
            (header::CACHE_CONTROL, "no-cache".to_string()),
        ],
        body,
    )
        .into_response();
    frame_only_here(response.headers_mut());
    response
}

/// `X-Frame-Options: SAMEORIGIN` and its CSP twin, on every page that
/// carries the token or a form token.
pub(crate) fn frame_only_here(headers: &mut axum::http::HeaderMap) {
    headers.insert(
        "x-frame-options",
        axum::http::HeaderValue::from_static("SAMEORIGIN"),
    );
    headers.insert(
        "content-security-policy",
        axum::http::HeaderValue::from_static("frame-ancestors 'self'"),
    );
}

/// `None` renders the bare mark — the CLI's standalone signing server has no
/// sections to offer.
pub(crate) struct Nav<'a> {
    pub active: &'a str,
    pub badge: &'a str,
    pub host: &'a str,
    /// The remembered account, drawn as a pill linking to /target; `None`
    /// draws the connect button.
    pub account: Option<String>,
    /// The page token the connect POST carries; gated exactly like the
    /// publish button, so rendering it to every reader gives a stranger
    /// nothing a loopback check does not take back.
    pub token: &'a str,
}

/// `0x` plus enough hex to recognize a wallet without a full line of it.
pub(crate) fn short_account(addr: &str) -> String {
    match addr.len() > 12 {
        true => format!("{}\u{2026}{}", &addr[..6], &addr[addr.len() - 4..]),
        false => addr.to_string(),
    }
}

const SECTIONS: [(&str, &str, &str); 5] = [
    ("preview", "/", "Preview"),
    ("scene", "/scene", "Scene"),
    ("storage", "/storage", "Storage"),
    ("target", "/target", "Target"),
    ("deploy", "/deploy", "Deploy"),
];

fn pgnav(prefix: &str, nav: &Nav) -> String {
    let mut out = String::from(r#"<nav class="pgnav" aria-label="Sections">"#);
    for (key, path, label) in SECTIONS {
        let href = if path == "/" && !prefix.is_empty() {
            prefix.to_string()
        } else {
            format!("{prefix}{path}")
        };
        let current = if *key == *nav.active {
            r#" aria-current="page""#
        } else {
            ""
        };
        let badge = match key {
            "deploy" => format!(
                r#"<span class="pgnav__badge" id="deploy-badge">{}</span>"#,
                esc(nav.badge)
            ),
            _ => String::new(),
        };
        out.push_str(&format!(
            r#"<a class="pgnav__lnk" href="{}"{current}>{label}{badge}</a>"#,
            esc(&href)
        ));
    }
    out.push_str("</nav>");
    match &nav.account {
        Some(addr) => out.push_str(&format!(
            r#"<span class="bar__acct bar__acct--split"><a class="btn btn--secondary btn--sm" href="{href}" title="{full}">{short}</a><form method="post" action="{action}"><input type="hidden" name="token" value="{tok}"><input type="hidden" name="address" value=""><button class="btn btn--secondary btn--sm" type="submit" title="Disconnect">×</button></form></span>"#,
            href = esc(&format!("{prefix}/target")),
            full = esc(addr),
            short = esc(&short_account(addr)),
            action = esc(&format!("{prefix}/target/address")),
            tok = esc(nav.token),
        )),
        None => out.push_str(&format!(
            r#"<span class="bar__acct bar__acct--split"><button class="btn btn--secondary btn--sm" id="bar-wallet" type="button" data-wallet>Connect Wallet</button><form method="post" action="{action}"><input type="hidden" name="token" value="{tok}"><button class="btn btn--secondary btn--sm" type="submit">Connect with DCL</button></form></span>"#,
            action = esc(&format!("{prefix}/target/connect")),
            tok = esc(nav.token),
        )),
    }
    if !nav.host.is_empty() {
        out.push_str(&format!(
            r#"<span class="u-pill u-pill--default jn2__host"><span class="u-dot u-dot--online"></span>{}</span>"#,
            esc(&nav
                .host
                .strip_prefix("127.0.0.1:")
                .map(|port| format!("localhost:{port}"))
                .unwrap_or_else(|| nav.host.to_string()))
        ));
    }
    out
}

pub(crate) fn document(
    title: &str,
    prefix: &str,
    extra_css: &str,
    skip_to: &str,
    skip_label: &str,
    nav: Option<&Nav>,
    body: &str,
) -> String {
    format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{t} — dcl-scene-cli preview</title>
<style>{ui3}{STYLE}{extra_css}</style>
</head>
<body>
<a class="skip" href="{skip_to}">{skip_label}</a>
<header class="bar">
  <div class="bar__mark"><span class="bar__dot"></span>DCL Scene CLI <span id="preview-connection" data-health-url="{health_url}" role="status" aria-live="polite"></span></div>
  {nav}
</header>
<section id="preview-problems" class="problems" data-problems-url="{problems_url}" aria-label="Preview problems" aria-live="polite" hidden></section>
<div class="page-feedback"><div id="page-errors" role="alert" aria-atomic="true"></div><div id="page-feedback" role="status" aria-live="polite" aria-atomic="true"></div></div>
{body}
</body>
</html>
"##,
        health_url = esc(&format!("{prefix}/about")),
        problems_url = esc(&format!("{prefix}{}", super::PROBLEMS_PATH)),
        ui3 = ui3(),
        t = esc(title),
        nav = nav.map(|n| pgnav(prefix, n)).unwrap_or_default(),
    )
}
