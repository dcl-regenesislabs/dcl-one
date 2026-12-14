//! A campaign's content as the clients read it: the label in each locale,
//! the banner (art per locale, its accessible name, the call to action,
//! the fill behind the art), the accent and the theme. The operator writes
//! it typed; [`validate`] normalizes it or names what is wrong, so a
//! stored document always reads back as these types.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// The locales a campaign speaks: the web's language list (`SITES_LANGUAGES`
/// in the Sites chrome), which `tooling/tests/test_shop_campaign_locales.py`
/// pins this to. `en` is required; clients fall back to it.
pub const LOCALES: &[&str] = &["en", "es", "fr", "zh", "ko", "ja"];
const FALLBACK_LOCALE: &str = "en";

/// The themes clients know how to decorate (lights, snow, ...). A theme is
/// bundled code on every client, so a new one ships with them.
pub const THEMES: &[&str] = &["holidays", "halloween"];

/// Characters, after trimming.
pub const MAX_LABEL_CHARS: usize = 40;
pub const MAX_ALT_CHARS: usize = 200;
pub const MAX_CTA_LABEL_CHARS: usize = 40;
pub const MAX_CTA_URL_CHARS: usize = 2048;

/// The CTA target that opens the campaign's own page on each client.
pub const CTA_EVENT: &str = "event";

/// One text in several locales: keys from [`LOCALES`], `en` always present.
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename = "CampaignText")
)]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Localized(pub BTreeMap<String, String>);

impl Localized {
    pub fn en(text: &str) -> Self {
        Self(BTreeMap::from([(
            FALLBACK_LOCALE.to_string(),
            text.to_string(),
        )]))
    }

    pub fn fallback(&self) -> Option<&str> {
        self.0.get(FALLBACK_LOCALE).map(String::as_str)
    }
}

/// The art of one locale: the lettering is in the image, so each locale
/// has its own. `mobile` and `inWorld` fall back to `desktop`. Each is the
/// sha256 of an image uploaded to `/admin/campaign-images`.
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename = "CampaignBannerArt")
)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BannerArt {
    pub desktop: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mobile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_world: Option<String>,
}

#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename = "CampaignCta")
)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Cta {
    pub label: Localized,
    /// [`CTA_EVENT`] or an `https:` URL.
    pub target: String,
}

#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename = "CampaignCtaSide")
)]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CtaSide {
    Left,
    #[default]
    Right,
}

#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename = "CampaignBanner")
)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Banner {
    /// Keys from [`LOCALES`], `en` always present.
    pub images: BTreeMap<String, BannerArt>,
    /// The banner's accessible name, since its lettering is in the art.
    pub alt: Localized,
    #[serde(default)]
    pub cta: Option<Cta>,
    #[serde(default)]
    pub cta_side: CtaSide,
    /// `#rrggbb`, behind the art where it does not cover.
    #[serde(default)]
    pub background: Option<String>,
}

#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename = "CampaignAccent")
)]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Accent {
    pub from: String,
    pub to: String,
}

fn hex_colour(field: &str, value: &str) -> Result<String, String> {
    let lower = value.trim().to_ascii_lowercase();
    let ok = lower.len() == 7
        && lower.starts_with('#')
        && lower[1..].bytes().all(|b| b.is_ascii_hexdigit());
    if ok {
        Ok(lower)
    } else {
        Err(format!("{field} must be a #rrggbb colour"))
    }
}

fn locale_key(field: &str, key: &str) -> Result<(), String> {
    if LOCALES.contains(&key) {
        Ok(())
    } else {
        Err(format!(
            "{field} has an unknown locale {key:?} (known: {})",
            LOCALES.join(", ")
        ))
    }
}

pub fn localized(field: &str, value: &Localized, max_chars: usize) -> Result<Localized, String> {
    let mut out = BTreeMap::new();
    for (key, text) in &value.0 {
        locale_key(field, key)?;
        let text = text.trim();
        let chars = text.chars().count();
        if chars == 0 || chars > max_chars {
            return Err(format!(
                "{field}.{key} must be between 1 and {max_chars} characters"
            ));
        }
        if text.chars().any(char::is_control) {
            return Err(format!("{field}.{key} must not hold control characters"));
        }
        out.insert(key.clone(), text.to_string());
    }
    if !out.contains_key(FALLBACK_LOCALE) {
        return Err(format!("{field} must have an \"{FALLBACK_LOCALE}\" text"));
    }
    Ok(Localized(out))
}

pub fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn image_ref(field: &str, value: &str) -> Result<String, String> {
    let lower = value.trim().to_ascii_lowercase();
    if is_sha256_hex(&lower) {
        Ok(lower)
    } else {
        Err(format!(
            "{field} must be the sha256 of an uploaded campaign image"
        ))
    }
}

pub fn cta_target(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value == CTA_EVENT {
        return Ok(value.to_string());
    }
    if value.chars().count() > MAX_CTA_URL_CHARS {
        return Err(format!(
            "banner.cta.target must be at most {MAX_CTA_URL_CHARS} characters"
        ));
    }
    // What is stored is what was checked: the parsed URL, never the raw text (whose tabs and newlines the parser
    // drops), and never one with userinfo, whose host is not the one it reads as.
    match url::Url::parse(value) {
        Ok(u)
            if u.scheme() == "https"
                && u.host_str().is_some_and(|h| !h.is_empty())
                && u.username().is_empty()
                && u.password().is_none() =>
        {
            // The cap holds for what is stored: percent-encoding can lengthen the text that was sent.
            if u.as_str().chars().count() > MAX_CTA_URL_CHARS {
                return Err(format!(
                    "banner.cta.target must be at most {MAX_CTA_URL_CHARS} characters"
                ));
            }
            Ok(u.to_string())
        }
        _ => Err(format!(
            "banner.cta.target must be \"{CTA_EVENT}\" or an https URL"
        )),
    }
}

pub fn banner(value: &Banner) -> Result<Banner, String> {
    let mut images = BTreeMap::new();
    for (key, art) in &value.images {
        locale_key("banner.images", key)?;
        let field = |slot: &str| format!("banner.images.{key}.{slot}");
        images.insert(
            key.clone(),
            BannerArt {
                desktop: image_ref(&field("desktop"), &art.desktop)?,
                mobile: art
                    .mobile
                    .as_deref()
                    .map(|m| image_ref(&field("mobile"), m))
                    .transpose()?,
                in_world: art
                    .in_world
                    .as_deref()
                    .map(|m| image_ref(&field("inWorld"), m))
                    .transpose()?,
            },
        );
    }
    if !images.contains_key(FALLBACK_LOCALE) {
        return Err(format!(
            "banner.images must have an \"{FALLBACK_LOCALE}\" art"
        ));
    }
    let cta = value
        .cta
        .as_ref()
        .map(|c| {
            Ok::<_, String>(Cta {
                label: localized("banner.cta.label", &c.label, MAX_CTA_LABEL_CHARS)?,
                target: cta_target(&c.target)?,
            })
        })
        .transpose()?;
    Ok(Banner {
        images,
        alt: localized("banner.alt", &value.alt, MAX_ALT_CHARS)?,
        cta,
        cta_side: value.cta_side,
        background: value
            .background
            .as_deref()
            .map(|b| hex_colour("banner.background", b))
            .transpose()?,
    })
}

pub fn accent(value: &Accent) -> Result<Accent, String> {
    Ok(Accent {
        from: hex_colour("accent.from", &value.from)?,
        to: hex_colour("accent.to", &value.to)?,
    })
}

pub fn theme(value: &str) -> Result<String, String> {
    let value = value.trim();
    if THEMES.contains(&value) {
        Ok(value.to_string())
    } else {
        Err(format!(
            "theme must be one of {} or absent",
            THEMES.join(", ")
        ))
    }
}

/// Every image a banner names, once each.
pub fn image_refs(banner: &Banner) -> Vec<String> {
    let mut refs = BTreeSet::new();
    for art in banner.images.values() {
        refs.insert(art.desktop.clone());
        refs.extend(art.mobile.iter().cloned());
        refs.extend(art.in_world.iter().cloned());
    }
    refs.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const H: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const H2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn parse(v: serde_json::Value) -> Banner {
        serde_json::from_value(v).unwrap()
    }

    fn good() -> serde_json::Value {
        json!({
            "images": { "en": { "desktop": H, "mobile": H2 }, "es": { "desktop": H2.to_uppercase() } },
            "alt": { "en": " JollyDays ", "es": "JollyDays" },
            "cta": { "label": { "en": "Explore collection" }, "target": "event" },
            "ctaSide": "right",
            "background": "#1A0B2E"
        })
    }

    /// English first: every client falls back to it. `tooling/tests/test_shop_campaign_locales.py` pins the
    /// list to the web's.
    #[test]
    fn english_is_the_first_locale() {
        assert_eq!(LOCALES.first(), Some(&FALLBACK_LOCALE));
    }

    #[test]
    fn a_good_banner_normalizes() {
        let b = banner(&parse(good())).unwrap();
        assert_eq!(b.alt.0["en"], "JollyDays");
        assert_eq!(b.images["es"].desktop, H2, "lowercased");
        assert_eq!(b.background.as_deref(), Some("#1a0b2e"));
        assert_eq!(b.cta.unwrap().target, "event");
        assert_eq!(image_refs(&banner(&parse(good())).unwrap()), [H, H2]);
    }

    #[test]
    fn the_rejections_name_the_field() {
        let reject = |mutate: &dyn Fn(&mut serde_json::Value), needle: &str| {
            let mut v = good();
            mutate(&mut v);
            let err = banner(&parse(v)).unwrap_err();
            assert!(err.contains(needle), "{err:?} should mention {needle:?}");
        };
        reject(&|v| v["background"] = json!("#12345"), "banner.background");
        reject(&|v| v["background"] = json!("red"), "banner.background");
        reject(&|v| v["alt"]["pt"] = json!("x"), "unknown locale \"pt\"");
        reject(
            &|v| v["images"]["de"] = json!({ "desktop": H }),
            "unknown locale \"de\"",
        );
        reject(
            &|v| {
                v["alt"].as_object_mut().unwrap().remove("en");
            },
            "banner.alt must have an \"en\"",
        );
        reject(
            &|v| {
                v["images"].as_object_mut().unwrap().remove("en");
            },
            "banner.images must have an \"en\"",
        );
        reject(
            &|v| v["cta"]["label"] = json!({ "es": "Ver" }),
            "banner.cta.label must have an \"en\"",
        );
        reject(
            &|v| v["cta"]["target"] = json!("http://decentraland.org/shop"),
            "https URL",
        );
        reject(
            &|v| v["cta"]["target"] = json!("javascript:alert(1)"),
            "https URL",
        );
        reject(&|v| v["cta"]["target"] = json!("/shop/event"), "https URL");
        reject(
            &|v| v["images"]["en"]["desktop"] = json!("not-a-hash"),
            "banner.images.en.desktop",
        );
        reject(&|v| v["alt"]["en"] = json!("   "), "banner.alt.en");
        reject(
            &|v| v["alt"]["en"] = json!("x".repeat(MAX_ALT_CHARS + 1)),
            "banner.alt.en",
        );
        reject(&|v| v["alt"]["en"] = json!("a\u{7}b"), "control characters");
    }

    #[test]
    fn unknown_fields_and_shapes_do_not_parse() {
        let mut v = good();
        v["desktopTitle"] = json!("Hi");
        assert!(serde_json::from_value::<Banner>(v).is_err());
        let mut v = good();
        v["ctaSide"] = json!("middle");
        assert!(serde_json::from_value::<Banner>(v).is_err());
    }

    #[test]
    fn an_https_target_passes_and_the_theme_and_accent_are_checked() {
        assert!(cta_target("https://decentraland.org/blog/jollydays").is_ok());
        assert!(cta_target("https://").is_err());
        assert!(
            cta_target("https://decentraland.org@evil.example/").is_err(),
            "userinfo hides the real host"
        );
        assert!(cta_target("https://user:pass@decentraland.org/").is_err());
        assert_eq!(
            cta_target("https://decentraland.org/bl\tog\n").unwrap(),
            "https://decentraland.org/blog",
            "the stored target is the parsed one"
        );
        // Sent within the cap, stored past it: every é is six characters once percent-encoded.
        let encoded = format!("https://decentraland.org/{}", "é".repeat(1000));
        assert!(encoded.chars().count() <= MAX_CTA_URL_CHARS);
        assert!(cta_target(&encoded).unwrap_err().contains("at most"));
        assert_eq!(theme(" holidays ").unwrap(), "holidays");
        assert!(theme("christmas").is_err());
        let a = accent(&Accent {
            from: "#FF0000".into(),
            to: "#00ff00".into(),
        })
        .unwrap();
        assert_eq!(a.from, "#ff0000");
        assert!(
            accent(&Accent {
                from: "#ff0000".into(),
                to: "00ff00".into()
            })
            .unwrap_err()
            .contains("accent.to")
        );
    }

    #[test]
    fn a_label_is_bounded_and_needs_en() {
        let l = |v: serde_json::Value| serde_json::from_value::<Localized>(v).unwrap();
        assert!(localized("label", &l(json!({ "en": "JollyDays" })), MAX_LABEL_CHARS).is_ok());
        assert!(
            localized("label", &l(json!({ "es": "Fiestas" })), MAX_LABEL_CHARS)
                .unwrap_err()
                .contains("\"en\"")
        );
        assert!(
            localized(
                "label",
                &l(json!({ "en": "x".repeat(MAX_LABEL_CHARS + 1) })),
                MAX_LABEL_CHARS
            )
            .is_err()
        );
    }
}
