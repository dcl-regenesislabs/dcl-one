//! Scene rewards: a studio's scene pays players Credits from its
//! authoritative server, out of a program ops approved
//! (`credits.scene_reward_programs`, `docs/adr/2026-11-26-scene-credits-from-the-authoritative-server.md`).
//!
//! A program pins a world and a base parcel and names the wallets that may
//! deploy the scene that pays there. The amount, the ceiling, the caps, the
//! denylist and the calendar are the program's; the scene names only the
//! program, the recipient and its own outcome id. A paid reward is a
//! `grant` credit (`credits.ledger`), a `grant` entry in the studio's budget
//! and a receipt keyed by (program, outcome, recipient), written in one
//! transaction.
//!
//! A grant ([`Credits::prepare_scene_reward`], then
//! [`Credits::pay_scene_reward`]) is judged in this order:
//! 1. the program must exist (else `NOT_AUTHORIZED`);
//! 2. a reward already paid to this very scene (world, scene entity, base
//!    parcel) is answered with its receipt before anything else;
//! 3. a request from anywhere but the program's pin, or for a program that
//!    names no deployer, is `NOT_AUTHORIZED`, as is a Genesis City program
//!    without an approval that still describes it;
//! 4. the scene asking must be the one active at the pin, as the area that
//!    owns it says ([`SceneEvidence`]: a world's local publishes, Genesis
//!    City's content): one replaced, gone, denied or, in Genesis City, whose
//!    parcels are not exactly the approved footprint is `NOT_AVAILABLE`, one
//!    deployed by a wallet the program does not name `NOT_AUTHORIZED`; a node
//!    without that evidence attached pays nothing new (`NOT_AVAILABLE`);
//! 5. a reward an earlier deployment at the pin was paid is answered with its
//!    receipt;
//! 6. new rewards need `CREDITS_SCENE_REWARDS_ENABLED` (`NOT_AVAILABLE`);
//! 7. the player connected (`RECIPIENT_NOT_CONNECTED`), the program active
//!    (`PROGRAM_PAUSED`) and, for a calendar, the outcome a payable door
//!    (`OUTSIDE_SCHEDULE`);
//! 8. under the studio's row lock, then the program's, everything is judged
//!    again: the revision the request was prepared on (else `UNAVAILABLE`,
//!    and the scene retries), the observation, the receipt, the status,
//!    eligibility (deployers, denylist, then any role
//!    over the location: a world's owner here, its on-chain NAME holder and
//!    its deployment and streaming permission holders; in Genesis City any
//!    LAND or Estate role over the approved footprint, now and
//!    [`LAND_LOOKBACK_MINUTES`] ago), the NAME a program requiring one pays
//!    on (an owned NAME token not yet rewarded by this program that UTC
//!    reward day, whoever held it then; holding none is `REQUIREMENT_NOT_MET`),
//!    the program's ceiling and the
//!    studio's balance (`BUDGET_EXHAUSTED`), the program's day cap and the
//!    player's caps, and finally the private multi-accounting flag
//!    (`RECIPIENT_NOT_ELIGIBLE`) immediately before the payment writes.
//!
//! Evidence the node cannot gather or that is incomplete (an index not
//! current, a lookup that failed) is `UNAVAILABLE`: it neither proves a
//! recipient ineligible nor pays them. Every evidence read under the locks
//! runs on the grant's own transaction, never on a second pooled connection.
//!
//! The lock order is the studio grants' (`studio_grants.rs`): studio row,
//! then the program row, then the recipient's wallet row. Admin changes take
//! only the program row. Two requests for one reward run one after the
//! other, and the second answers the first's receipt.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::{Map, Value as JsonValue, json};
use sha2::{Digest, Sha256};
use sqlx::Row;
use sqlx::postgres::PgRow;

use super::admin_store::GrantRequest;
use super::store::Credits;
use super::studios::{USD_CENTS_PER_CREDIT, balance_cents, is_one_printable_line};
use crate::shared::authoritative_delegation::{DelegationScope, is_claim_parcel, is_claim_world};

/// The validator profile a Genesis City approval names.
pub const VALIDATOR_PROFILE: &str = "land-estate-roles-v2";
/// The pin policy every receipt is paid under: the scene a named deployer
/// deployed at the program's world and base parcel.
pub const PIN_POLICY: &str = "deployers-v1";
/// The Genesis City world name.
pub const GENESIS: &str = "main";
pub const MAX_DEPLOYERS: usize = 20;
pub const MAX_DENYLIST: usize = 1000;
pub const MAX_APPROVED_PARCELS: usize = 400;
/// A grant body is `{ recipient, outcomeId, recipientConnected }`.
pub const MAX_GRANT_BODY_BYTES: usize = 2048;
const ZERO_ADDRESS: &str = "0x0000000000000000000000000000000000000000";
/// How far back a Genesis City recipient's LAND and Estate roles are also
/// read: a role given up just before a reward still excludes it.
pub const LAND_LOOKBACK_MINUTES: i64 = 5;
/// The most NAME tokens of one recipient a grant considers, in token order.
pub const MAX_NAME_CANDIDATES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    pub start: NaiveDate,
    pub days: i32,
    pub grace_seconds: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub deployers_digest: String,
    pub base_parcel: String,
    pub parcels: Vec<String>,
    pub denylist_digest: String,
    pub requires_name: bool,
    pub validator: String,
    pub approved_by: String,
    pub approved_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub id: String,
    pub studio_id: String,
    pub name: String,
    pub world: String,
    pub base_parcel: String,
    pub deployers: Vec<String>,
    pub usd_cents_per_reward: i64,
    pub ceiling_cents: i64,
    pub issued_cents: i64,
    pub daily_limit: Option<i32>,
    pub player_daily_limit: i32,
    pub player_total_limit: Option<i32>,
    pub requires_name: bool,
    pub denylist: Vec<String>,
    pub calendar: Option<Calendar>,
    pub status: String,
    pub revision: i32,
    pub approval: Option<Approval>,
    pub created_by: String,
    pub created_ms: i64,
    pub updated_ms: i64,
}

impl Program {
    /// Whether the Genesis City approval still describes the program as it
    /// stands, under the profile this build judges by.
    pub fn approval_describes(&self) -> bool {
        self.approval.as_ref().is_some_and(|a| {
            a.deployers_digest == wallet_set_digest(&self.deployers)
                && a.base_parcel == self.base_parcel
                && a.denylist_digest == wallet_set_digest(&self.denylist)
                && a.requires_name
                && self.requires_name
                && a.validator == VALIDATOR_PROFILE
        })
    }

    pub fn to_json(&self) -> JsonValue {
        json!({
            "id": self.id,
            "studioId": self.studio_id,
            "name": self.name,
            "pin": { "world": self.world, "parcel": self.base_parcel },
            "deployers": self.deployers,
            "usdCentsPerReward": self.usd_cents_per_reward,
            "creditsPerReward": self.usd_cents_per_reward / USD_CENTS_PER_CREDIT,
            "ceilingCents": self.ceiling_cents,
            "ceilingCredits": self.ceiling_cents / USD_CENTS_PER_CREDIT,
            "issuedCents": self.issued_cents,
            "issuedCredits": self.issued_cents / USD_CENTS_PER_CREDIT,
            "dailyLimit": self.daily_limit,
            "playerDailyLimit": self.player_daily_limit,
            "playerTotalLimit": self.player_total_limit,
            "requiresName": self.requires_name,
            "denylist": self.denylist,
            "calendar": self.calendar.as_ref().map(|c| json!({
                "start": c.start.to_string(),
                "days": c.days,
                "graceSeconds": c.grace_seconds,
            })),
            "status": self.status,
            "revision": self.revision,
            "createdBy": self.created_by,
            "createdAt": self.created_ms,
            "updatedAt": self.updated_ms,
            "genesisApproval": self.approval.as_ref().map(|a| json!({
                "deployersDigest": a.deployers_digest,
                "baseParcel": a.base_parcel,
                "parcels": a.parcels,
                "denylistDigest": a.denylist_digest,
                "requiresName": a.requires_name,
                "validatorProfile": a.validator,
                "approvedBy": a.approved_by,
                "approvedAt": a.approved_ms,
            })),
        })
    }
}

/// SHA-256 (hex) of the wallets, lowercased, without repeats, sorted, one
/// per line.
pub fn wallet_set_digest(wallets: &[String]) -> String {
    let mut set: Vec<String> = wallets.iter().map(|w| w.to_ascii_lowercase()).collect();
    set.sort();
    set.dedup();
    hex::encode(Sha256::digest(set.join("\n").as_bytes()))
}

/// Why an admin write was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum ProgramError {
    Invalid(String),
    ProgramNotFound,
    StudioNotFound,
    RevisionConflict(i32),
    DeployersRequired,
    GenesisApprovalRequired,
    Internal(String),
}

impl From<sqlx::Error> for ProgramError {
    fn from(e: sqlx::Error) -> Self {
        Self::Internal(e.to_string())
    }
}

fn invalid(message: impl Into<String>) -> ProgramError {
    ProgramError::Invalid(message.into())
}

/// `0x` and 40 hex digits, lowercased.
pub fn parse_wallet(value: &JsonValue) -> Option<String> {
    let s = value.as_str()?;
    let hex = s.strip_prefix("0x")?;
    (hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase())
}

/// A parcel `x,y` as integers, written canonically.
pub fn canonical_parcel(raw: &str) -> Option<String> {
    if !is_claim_parcel(raw) {
        return None;
    }
    let (x, y) = raw.split_once(',')?;
    Some(format!(
        "{},{}",
        x.parse::<i64>().ok()?,
        y.parse::<i64>().ok()?
    ))
}

/// `main`, or a Decentraland world `<name>.dcl.eth`, lowercased.
fn parse_world(value: &JsonValue) -> Result<String, ProgramError> {
    let world = value
        .as_str()
        .map(str::to_ascii_lowercase)
        .filter(|w| w == GENESIS || (w.ends_with(".dcl.eth") && w.len() > 8 && is_claim_world(w)))
        .ok_or_else(|| invalid("world must be <name>.dcl.eth or main"))?;
    Ok(world)
}

fn parse_parcel(value: &JsonValue) -> Result<String, ProgramError> {
    value
        .as_str()
        .and_then(canonical_parcel)
        .ok_or_else(|| invalid("parcel must be \"x,y\""))
}

/// Distinct lowercased wallets, sorted, at most `max`.
fn parse_wallets(value: &JsonValue, field: &str, max: usize) -> Result<Vec<String>, ProgramError> {
    let items = value
        .as_array()
        .ok_or_else(|| invalid(format!("{field} must be an array of wallets")))?;
    let mut wallets = items
        .iter()
        .map(|v| {
            parse_wallet(v).ok_or_else(|| invalid(format!("{field} must be an array of wallets")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    wallets.sort();
    wallets.dedup();
    if wallets.len() > max {
        return Err(invalid(format!("{field} names more than {max} wallets")));
    }
    Ok(wallets)
}

fn parse_int(value: &JsonValue, field: &str, min: i64, max: i64) -> Result<i64, ProgramError> {
    value
        .as_i64()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| invalid(format!("{field} must be an integer from {min} to {max}")))
}

fn parse_i32(value: &JsonValue, field: &str, min: i64, max: i64) -> Result<i32, ProgramError> {
    i32::try_from(parse_int(value, field, min, max)?)
        .map_err(|_| invalid(format!("{field} must be an integer from {min} to {max}")))
}

fn parse_optional_limit(value: &JsonValue, field: &str) -> Result<Option<i32>, ProgramError> {
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(parse_i32(value, field, 1, i64::from(i32::MAX))?))
}

fn parse_calendar(value: &JsonValue) -> Result<Option<Calendar>, ProgramError> {
    if value.is_null() {
        return Ok(None);
    }
    let map = value
        .as_object()
        .ok_or_else(|| invalid("calendar must be an object or null"))?;
    if let Some(key) = map
        .keys()
        .find(|k| !matches!(k.as_str(), "start" | "days" | "graceSeconds"))
    {
        return Err(invalid(format!("calendar.{key} is not a calendar field")));
    }
    let start = map
        .get("start")
        .and_then(JsonValue::as_str)
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .ok_or_else(|| invalid("calendar.start must be a date YYYY-MM-DD"))?;
    let days = parse_i32(
        map.get("days").unwrap_or(&JsonValue::Null),
        "calendar.days",
        1,
        366,
    )?;
    let grace_seconds = match map.get("graceSeconds") {
        None => 900,
        Some(v) => parse_i32(v, "calendar.graceSeconds", 0, 3600)?,
    };
    Ok(Some(Calendar {
        start,
        days,
        grace_seconds,
    }))
}

const PROGRAM_FIELDS: [&str; 13] = [
    "name",
    "world",
    "parcel",
    "deployers",
    "creditsPerReward",
    "ceilingCredits",
    "dailyLimit",
    "playerDailyLimit",
    "playerTotalLimit",
    "requiresName",
    "denylist",
    "calendar",
    "studioId",
];

/// Applies the program fields of `body` to `program`, refusing any other
/// field but `extra`. Answers whether the location, the deployers or the
/// denylist really changed, and whether `requiresName` was turned off.
fn apply_fields(
    program: &mut Program,
    body: &Map<String, JsonValue>,
    extra: &str,
) -> Result<(bool, bool, bool), ProgramError> {
    if let Some(key) = body
        .keys()
        .find(|k| k.as_str() != extra && !PROGRAM_FIELDS[..12].contains(&k.as_str()))
    {
        return Err(invalid(format!("{key} cannot be set here")));
    }
    let before = program.clone();
    if let Some(v) = body.get("name") {
        let name = v.as_str().map(str::trim).unwrap_or_default();
        if name.is_empty() || name.chars().count() > 80 || !is_one_printable_line(name) {
            return Err(invalid("name must be one line of 1 to 80 characters"));
        }
        name.clone_into(&mut program.name);
    }
    match (body.get("world"), body.get("parcel")) {
        (Some(world), Some(parcel)) => {
            program.world = parse_world(world)?;
            program.base_parcel = parse_parcel(parcel)?;
        }
        (None, None) => {}
        _ => return Err(invalid("world and parcel change together")),
    }
    if let Some(v) = body.get("deployers") {
        program.deployers = parse_wallets(v, "deployers", MAX_DEPLOYERS)?;
        if program.deployers.iter().any(|d| d == ZERO_ADDRESS) {
            return Err(invalid("deployers cannot name the zero address"));
        }
    }
    if let Some(v) = body.get("creditsPerReward") {
        program.usd_cents_per_reward =
            parse_int(v, "creditsPerReward", 1, 1000)? * USD_CENTS_PER_CREDIT;
    }
    if let Some(v) = body.get("ceilingCredits") {
        program.ceiling_cents =
            parse_int(v, "ceilingCredits", 1, 10_000_000)? * USD_CENTS_PER_CREDIT;
    }
    if let Some(v) = body.get("dailyLimit") {
        program.daily_limit = parse_optional_limit(v, "dailyLimit")?;
    }
    if let Some(v) = body.get("playerDailyLimit") {
        program.player_daily_limit = parse_i32(v, "playerDailyLimit", 1, i64::from(i32::MAX))?;
    }
    if let Some(v) = body.get("playerTotalLimit") {
        program.player_total_limit = parse_optional_limit(v, "playerTotalLimit")?;
    }
    if let Some(v) = body.get("requiresName") {
        program.requires_name = v
            .as_bool()
            .ok_or_else(|| invalid("requiresName must be a boolean"))?;
    }
    if let Some(v) = body.get("denylist") {
        program.denylist = parse_wallets(v, "denylist", MAX_DENYLIST)?;
    }
    if let Some(v) = body.get("calendar") {
        program.calendar = parse_calendar(v)?;
    }
    if program.ceiling_cents < program.usd_cents_per_reward {
        return Err(invalid("ceilingCredits must cover at least one reward"));
    }
    if program.ceiling_cents < program.issued_cents {
        return Err(invalid(
            "ceilingCredits cannot be below what the program already paid",
        ));
    }
    let moved = (before.world.as_str(), before.base_parcel.as_str())
        != (program.world.as_str(), program.base_parcel.as_str());
    let deployers_changed = before.deployers != program.deployers;
    let denylist_changed = before.denylist != program.denylist;
    let name_off = before.requires_name && !program.requires_name;
    Ok((moved || deployers_changed, denylist_changed, name_off))
}

/// A new program from a create body, paused, at revision 1.
pub fn parse_new_program(
    body: &Map<String, JsonValue>,
    actor: &str,
) -> Result<Program, ProgramError> {
    for field in [
        "studioId",
        "name",
        "world",
        "parcel",
        "creditsPerReward",
        "ceilingCredits",
    ] {
        if !body.contains_key(field) {
            return Err(invalid(format!("{field} is required")));
        }
    }
    let studio_id = body
        .get("studioId")
        .and_then(JsonValue::as_str)
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
        .ok_or_else(|| invalid("studioId must be a uuid"))?
        .to_string();
    let world = parse_world(&body["world"])?;
    let mut program = Program {
        id: String::new(),
        studio_id,
        name: String::new(),
        requires_name: world == GENESIS,
        world,
        base_parcel: String::new(),
        deployers: Vec::new(),
        usd_cents_per_reward: 0,
        ceiling_cents: 0,
        issued_cents: 0,
        daily_limit: None,
        player_daily_limit: 1,
        player_total_limit: None,
        denylist: Vec::new(),
        calendar: None,
        status: "paused".into(),
        revision: 1,
        approval: None,
        created_by: actor.into(),
        created_ms: 0,
        updated_ms: 0,
    };
    apply_fields(&mut program, body, "studioId")?;
    Ok(program)
}

/// `expectedRevision`, required on every change.
fn expected_revision(body: &Map<String, JsonValue>) -> Result<i32, ProgramError> {
    parse_i32(
        body.get("expectedRevision").unwrap_or(&JsonValue::Null),
        "expectedRevision",
        1,
        i64::from(i32::MAX),
    )
}

/// Applies an update body to `program` (already locked): bumps the
/// revision, and clears the approval and pauses as the module doc says.
pub fn apply_update(
    program: &mut Program,
    body: &Map<String, JsonValue>,
) -> Result<(), ProgramError> {
    if body.contains_key("studioId") {
        return Err(invalid("studioId cannot change"));
    }
    let expected = expected_revision(body)?;
    if expected != program.revision {
        return Err(ProgramError::RevisionConflict(program.revision));
    }
    let was_genesis = program.world == GENESIS;
    let (pin_changed, denylist_changed, name_off) =
        apply_fields(program, body, "expectedRevision")?;
    if pin_changed {
        program.approval = None;
        program.status = "paused".into();
    } else if denylist_changed || name_off {
        program.approval = None;
        if was_genesis || program.world == GENESIS {
            program.status = "paused".into();
        }
    }
    if program.world != GENESIS {
        program.approval = None;
    }
    program.revision += 1;
    Ok(())
}

/// Applies a status body: `active` needs a deployer and, in Genesis City, an
/// approval that still describes the program.
pub fn apply_status(
    program: &mut Program,
    body: &Map<String, JsonValue>,
) -> Result<(), ProgramError> {
    if let Some(key) = body
        .keys()
        .find(|k| !matches!(k.as_str(), "status" | "expectedRevision"))
    {
        return Err(invalid(format!("{key} cannot be set here")));
    }
    let status = match body.get("status").and_then(JsonValue::as_str) {
        Some(s @ ("active" | "paused")) => s.to_string(),
        _ => return Err(invalid("status must be active or paused")),
    };
    let expected = expected_revision(body)?;
    if expected != program.revision {
        return Err(ProgramError::RevisionConflict(program.revision));
    }
    if status == "active" {
        if program.deployers.is_empty() {
            return Err(ProgramError::DeployersRequired);
        }
        if program.world == GENESIS && !program.approval_describes() {
            return Err(ProgramError::GenesisApprovalRequired);
        }
    }
    program.status = status;
    program.revision += 1;
    Ok(())
}

/// Applies a Genesis City approval body: every value must be the program as
/// it stands.
pub fn apply_approval(
    program: &mut Program,
    body: &Map<String, JsonValue>,
    actor: &str,
    now_ms: i64,
) -> Result<(), ProgramError> {
    const FIELDS: [&str; 7] = [
        "expectedRevision",
        "parcel",
        "deployers",
        "parcels",
        "denylist",
        "requiresName",
        "validatorProfile",
    ];
    if let Some(key) = body.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(invalid(format!("{key} is not an approval field")));
    }
    if let Some(missing) = FIELDS.iter().find(|f| !body.contains_key(**f)) {
        return Err(invalid(format!("{missing} is required")));
    }
    let expected = expected_revision(body)?;
    if expected != program.revision {
        return Err(ProgramError::RevisionConflict(program.revision));
    }
    if program.world != GENESIS {
        return Err(invalid("only a Genesis City program is approved"));
    }
    if program.deployers.is_empty() || !program.requires_name {
        return Err(invalid(
            "the program must name a deployer and require a NAME",
        ));
    }
    if body["requiresName"] != JsonValue::Bool(true) {
        return Err(invalid("requiresName must be true"));
    }
    if body["validatorProfile"].as_str() != Some(VALIDATOR_PROFILE) {
        return Err(invalid(format!(
            "validatorProfile must be {VALIDATOR_PROFILE}"
        )));
    }
    if parse_parcel(&body["parcel"])? != program.base_parcel {
        return Err(invalid("parcel is not the program's base parcel"));
    }
    if parse_wallets(&body["deployers"], "deployers", MAX_DEPLOYERS)? != program.deployers {
        return Err(invalid("deployers are not the program's"));
    }
    if parse_wallets(&body["denylist"], "denylist", MAX_DENYLIST)? != program.denylist {
        return Err(invalid("denylist is not the program's"));
    }
    let items = body["parcels"]
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= MAX_APPROVED_PARCELS)
        .ok_or_else(|| {
            invalid(format!(
                "parcels must list 1 to {MAX_APPROVED_PARCELS} parcels"
            ))
        })?;
    let mut parcels = items
        .iter()
        .map(|v| {
            let parcel = parse_parcel(v)?;
            let (x, y) = parcel.split_once(',').unwrap_or_default();
            let (x, y) = (
                x.parse::<i64>().unwrap_or(i64::MAX),
                y.parse::<i64>().unwrap_or(i64::MAX),
            );
            if !((-150..=150).contains(&x) && (-150..=150).contains(&y)) {
                return Err(invalid("parcels must be Genesis City parcels"));
            }
            Ok(((x, y), parcel))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let count = parcels.len();
    parcels.sort();
    parcels.dedup();
    if parcels.len() != count {
        return Err(invalid("parcels must be distinct"));
    }
    if !parcels.iter().any(|(_, p)| *p == program.base_parcel) {
        return Err(invalid("parcels must include the base parcel"));
    }
    program.approval = Some(Approval {
        deployers_digest: wallet_set_digest(&program.deployers),
        base_parcel: program.base_parcel.clone(),
        parcels: parcels.into_iter().map(|(_, p)| p).collect(),
        denylist_digest: wallet_set_digest(&program.denylist),
        requires_name: true,
        validator: VALIDATOR_PROFILE.into(),
        approved_by: actor.into(),
        approved_ms: now_ms,
    });
    program.revision += 1;
    Ok(())
}

/// The UTC day a calendar door's outcome counts for, while it is payable at
/// `now`: from its midnight until the next one plus the grace.
pub fn calendar_door(
    calendar: &Calendar,
    outcome_id: &str,
    now: DateTime<Utc>,
) -> Option<NaiveDate> {
    let door = NaiveDate::parse_from_str(outcome_id, "%Y-%m-%d").ok()?;
    if door.to_string() != outcome_id {
        return None;
    }
    let index = (door - calendar.start).num_days();
    if !(0..i64::from(calendar.days)).contains(&index) {
        return None;
    }
    let opens = door.and_hms_opt(0, 0, 0)?.and_utc();
    let closes = opens + Duration::days(1) + Duration::seconds(i64::from(calendar.grace_seconds));
    (opens <= now && now < closes).then_some(door)
}

/// A scene's stable refusal, as the engine maps it (`GrantCreditsError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantRefusal {
    NotAvailable,
    InvalidRequest,
    RateLimited,
    Unavailable,
    NotAuthorized,
    RecipientNotConnected,
    ProgramPaused,
    OutsideSchedule,
    BudgetExhausted,
    ProgramCapReached,
    PlayerCapReached,
    RecipientNotEligible,
    RequirementNotMet,
}

impl GrantRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotAvailable => "NOT_AVAILABLE",
            Self::InvalidRequest => "INVALID_REQUEST",
            Self::RateLimited => "RATE_LIMITED",
            Self::Unavailable => "UNAVAILABLE",
            Self::NotAuthorized => "NOT_AUTHORIZED",
            Self::RecipientNotConnected => "RECIPIENT_NOT_CONNECTED",
            Self::ProgramPaused => "PROGRAM_PAUSED",
            Self::OutsideSchedule => "OUTSIDE_SCHEDULE",
            Self::BudgetExhausted => "BUDGET_EXHAUSTED",
            Self::ProgramCapReached => "PROGRAM_CAP_REACHED",
            Self::PlayerCapReached => "PLAYER_CAP_REACHED",
            Self::RecipientNotEligible => "RECIPIENT_NOT_ELIGIBLE",
            Self::RequirementNotMet => "REQUIREMENT_NOT_MET",
        }
    }

    pub fn status(self) -> u16 {
        match self {
            Self::InvalidRequest => 400,
            Self::NotAuthorized => 403,
            Self::NotAvailable => 404,
            Self::RateLimited => 429,
            Self::Unavailable => 503,
            _ => 409,
        }
    }
}

impl From<sqlx::Error> for GrantRefusal {
    fn from(error: sqlx::Error) -> Self {
        tracing::warn!(%error, "scene reward: database error");
        Self::Unavailable
    }
}

/// Private eligibility reasons belong only in server diagnostics.
fn ineligible(ask: &GrantAsk, reason: &'static str) -> GrantRefusal {
    let refusal = GrantRefusal::RecipientNotEligible;
    tracing::info!(
        program_id = %ask.program_id,
        outcome_id = %ask.outcome_id,
        recipient = %ask.recipient,
        code = refusal.code(),
        reason,
        "scene reward refused"
    );
    refusal
}

/// A reward paid, new or answered again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paid {
    pub replayed: bool,
    pub receipt_id: String,
    pub usd_cents: i64,
}

/// What one grant request asks, its location from the verified claim.
#[derive(Debug, Clone)]
pub struct GrantAsk {
    pub program_id: String,
    pub claim: DelegationScope,
    pub recipient: String,
    pub outcome_id: String,
    pub recipient_connected: bool,
}

/// The scene active at a parcel, as the area that owns it observes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneSeen {
    pub scene_id: String,
    /// Lowercased.
    pub deployer: String,
    pub base: Option<String>,
    pub parcels: Vec<String>,
    /// Published on this node (always so in Genesis City).
    pub local: bool,
}

/// A NAME token, as the NAME authority answers it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NameToken {
    pub contract: String,
    pub token_id: String,
}

/// The NAMEs a wallet holds, and the block the authority folded through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldNames {
    pub tokens: Vec<NameToken>,
    pub observed_block: Option<i64>,
}

/// Evidence the node could not gather now: neither eligible nor not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceUnknown(pub String);

impl From<EvidenceUnknown> for GrantRefusal {
    fn from(EvidenceUnknown(why): EvidenceUnknown) -> Self {
        tracing::warn!(why, "scene reward: evidence unavailable");
        Self::Unavailable
    }
}

/// What a grant is judged on that other areas own, attached by `serve`
/// (`src/serve_adapters.rs`). Every read runs on the caller's connection.
#[async_trait::async_trait]
pub trait SceneEvidence: Send + Sync {
    /// The newest scene of `world` covering `parcel`.
    async fn world_scene(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &str,
        parcel: &str,
    ) -> Result<Option<SceneSeen>, EvidenceUnknown>;

    /// The Genesis City scene active at `parcel`, `None` when denied.
    async fn genesis_scene(
        &self,
        conn: &mut sqlx::PgConnection,
        parcel: &str,
    ) -> Result<Option<SceneSeen>, EvidenceUnknown>;

    /// Whether `wallet` owns `world` (here or as its NAME on chain) or holds
    /// its deployment or streaming permission.
    async fn world_role(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &str,
        wallet: &str,
    ) -> Result<bool, EvidenceUnknown>;

    /// Whether `wallet` holds a LAND or Estate role over `parcels` now or
    /// `lookback` ago.
    async fn land_role(
        &self,
        conn: &mut sqlx::PgConnection,
        parcels: &[(i32, i32)],
        wallet: &str,
        lookback: Duration,
    ) -> Result<bool, EvidenceUnknown>;

    /// The NAMEs `wallet` holds, for an authorization, under the NAME
    /// publication the caller's transaction commits under.
    async fn held_names(
        &self,
        conn: &mut sqlx::PgConnection,
        wallet: &str,
    ) -> Result<HeldNames, EvidenceUnknown>;
}

/// The scene a grant is judged on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Observation {
    scene_id: String,
    deployer: String,
}

/// A request that passed every check outside the locks.
#[derive(Debug, Clone)]
pub struct Prepared {
    ask: GrantAsk,
    program: Program,
    observation: Observation,
    reward_day: NaiveDate,
}

pub enum Prepare {
    Answered(Paid),
    Ready(Box<Prepared>),
}

pub(crate) const PROGRAM_SELECT: &str = "SELECT id::text AS id, studio_id::text AS studio_id, name, world_name, base_parcel, deployers, \
    usd_cents_per_reward, ceiling_cents, issued_cents, daily_limit, player_daily_limit, player_total_limit, \
    requires_name, denylist, calendar_start, calendar_days, calendar_grace_seconds, status, revision, \
    approved_deployers_digest, approved_base_parcel, approved_parcels, approved_denylist_digest, \
    approved_requires_name, approved_validator, approved_by, \
    (extract(epoch FROM approved_at) * 1000)::bigint AS approved_ms, created_by, \
    (extract(epoch FROM created_at) * 1000)::bigint AS created_ms, \
    (extract(epoch FROM updated_at) * 1000)::bigint AS updated_ms \
    FROM credits.scene_reward_programs";

fn map_program(row: &PgRow) -> Program {
    let calendar = match (
        row.get::<Option<NaiveDate>, _>("calendar_start"),
        row.get::<Option<i32>, _>("calendar_days"),
    ) {
        (Some(start), Some(days)) => Some(Calendar {
            start,
            days,
            grace_seconds: row.get("calendar_grace_seconds"),
        }),
        _ => None,
    };
    let approval = row
        .get::<Option<String>, _>("approved_deployers_digest")
        .map(|deployers_digest| Approval {
            deployers_digest,
            base_parcel: row
                .get::<Option<String>, _>("approved_base_parcel")
                .unwrap_or_default(),
            parcels: row
                .get::<Option<Vec<String>>, _>("approved_parcels")
                .unwrap_or_default(),
            denylist_digest: row
                .get::<Option<String>, _>("approved_denylist_digest")
                .unwrap_or_default(),
            requires_name: row
                .get::<Option<bool>, _>("approved_requires_name")
                .unwrap_or_default(),
            validator: row
                .get::<Option<String>, _>("approved_validator")
                .unwrap_or_default(),
            approved_by: row
                .get::<Option<String>, _>("approved_by")
                .unwrap_or_default(),
            approved_ms: row.get::<Option<i64>, _>("approved_ms").unwrap_or_default(),
        });
    Program {
        id: row.get("id"),
        studio_id: row.get("studio_id"),
        name: row.get("name"),
        world: row.get("world_name"),
        base_parcel: row.get("base_parcel"),
        deployers: row.get("deployers"),
        usd_cents_per_reward: row.get("usd_cents_per_reward"),
        ceiling_cents: row.get("ceiling_cents"),
        issued_cents: row.get("issued_cents"),
        daily_limit: row.get("daily_limit"),
        player_daily_limit: row.get("player_daily_limit"),
        player_total_limit: row.get("player_total_limit"),
        requires_name: row.get("requires_name"),
        denylist: row.get("denylist"),
        calendar,
        status: row.get("status"),
        revision: row.get("revision"),
        approval,
        created_by: row.get("created_by"),
        created_ms: row.get("created_ms"),
        updated_ms: row.get("updated_ms"),
    }
}

/// The scene active at the program's pin, from the area that owns it.
async fn observe(
    evidence: &dyn SceneEvidence,
    conn: &mut sqlx::PgConnection,
    program: &Program,
) -> Result<Option<SceneSeen>, EvidenceUnknown> {
    if program.world == GENESIS {
        evidence.genesis_scene(conn, &program.base_parcel).await
    } else {
        evidence
            .world_scene(conn, &program.world, &program.base_parcel)
            .await
    }
}

/// Canonical parcels, sorted, without repeats; `None` when one is not one.
fn parcel_set(parcels: &[String]) -> Option<Vec<String>> {
    let mut set = parcels
        .iter()
        .map(|p| canonical_parcel(p))
        .collect::<Option<Vec<_>>>()?;
    set.sort();
    set.dedup();
    Some(set)
}

/// A canonical parcel as its coordinates.
fn coordinates(parcel: &str) -> Option<(i32, i32)> {
    let (x, y) = parcel.split_once(',')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

/// Judges the observation for `program` and the claimed scene.
fn judge_observation(
    program: &Program,
    claim_scene: &str,
    observed: Option<SceneSeen>,
) -> Result<Observation, GrantRefusal> {
    let Some(seen) = observed else {
        return Err(GrantRefusal::NotAvailable);
    };
    if !seen.local
        || seen.scene_id != claim_scene
        || seen.base.as_deref().and_then(canonical_parcel).as_deref() != Some(&program.base_parcel)
    {
        return Err(GrantRefusal::NotAvailable);
    }
    if program.world == GENESIS {
        // The footprint ops approved, exactly: a scene that grew, shrank or
        // moved onto other parcels is not the one approved.
        let approved = program
            .approval
            .as_ref()
            .and_then(|a| parcel_set(&a.parcels));
        if approved.is_none() || parcel_set(&seen.parcels) != approved {
            return Err(GrantRefusal::NotAvailable);
        }
    }
    if !program.deployers.contains(&seen.deployer) {
        return Err(GrantRefusal::NotAuthorized);
    }
    Ok(Observation {
        scene_id: seen.scene_id,
        deployer: seen.deployer,
    })
}

struct Receipt {
    ledger_id: String,
    usd_cents: i64,
    world: String,
    scene_id: String,
    base_parcel: String,
}

async fn receipt<'e, E: sqlx::PgExecutor<'e>>(
    executor: E,
    ask: &GrantAsk,
) -> Result<Option<Receipt>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT ledger_id::text AS ledger_id, usd_cents, world_name, scene_id, base_parcel \
         FROM credits.scene_reward_receipts \
         WHERE program_id = $1::uuid AND outcome_id = $2 AND recipient = $3",
    )
    .bind(&ask.program_id)
    .bind(&ask.outcome_id)
    .bind(&ask.recipient)
    .fetch_optional(executor)
    .await?;
    Ok(row.map(|r| Receipt {
        ledger_id: r.get("ledger_id"),
        usd_cents: r.get("usd_cents"),
        world: r.get("world_name"),
        scene_id: r.get("scene_id"),
        base_parcel: r.get("base_parcel"),
    }))
}

/// The first NAME `recipient` holds, in token order, that `program` has not
/// rewarded on `day`, and the block the authority answered at. Holding none
/// is `REQUIREMENT_NOT_MET`; every one held already rewarded that day is
/// `PLAYER_CAP_REACHED`.
async fn unrewarded_name(
    evidence: &dyn SceneEvidence,
    conn: &mut sqlx::PgConnection,
    program: &str,
    day: NaiveDate,
    recipient: &str,
) -> Result<(NameToken, Option<i64>), GrantRefusal> {
    let mut held = evidence.held_names(conn, recipient).await?;
    held.tokens.sort();
    held.tokens.dedup();
    if held.tokens.len() > MAX_NAME_CANDIDATES {
        return Err(GrantRefusal::Unavailable);
    }
    if held.tokens.is_empty() {
        return Err(GrantRefusal::RequirementNotMet);
    }
    let contracts: Vec<&str> = held.tokens.iter().map(|t| t.contract.as_str()).collect();
    let ids: Vec<&str> = held.tokens.iter().map(|t| t.token_id.as_str()).collect();
    let used: Vec<(String, String)> = sqlx::query_as(
        "SELECT d.name_contract, d.name_token_id FROM credits.scene_reward_name_days d \
         JOIN unnest($3::text[], $4::text[]) AS t(contract, token_id) \
           ON d.name_contract = t.contract AND d.name_token_id = t.token_id \
         WHERE d.program_id = $1::uuid AND d.reward_day = $2",
    )
    .bind(program)
    .bind(day)
    .bind(&contracts)
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await?;
    let observed = held.observed_block;
    held.tokens
        .into_iter()
        .find(|t| {
            !used
                .iter()
                .any(|(c, id)| *c == t.contract && *id == t.token_id)
        })
        .map(|token| (token, observed))
        .ok_or(GrantRefusal::PlayerCapReached)
}

fn replay(receipt: Receipt) -> Paid {
    Paid {
        replayed: true,
        receipt_id: receipt.ledger_id,
        usd_cents: receipt.usd_cents,
    }
}

impl Credits {
    pub async fn scene_reward_program(&self, id: &str) -> Result<Option<Program>, sqlx::Error> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{PROGRAM_SELECT} WHERE id = $1::uuid"
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.as_ref().map(map_program))
    }

    /// A page of programs, newest first, optionally for one studio, and
    /// how many there are.
    pub async fn scene_reward_programs(
        &self,
        studio_id: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<Program>, i64), sqlx::Error> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{PROGRAM_SELECT} WHERE $1::uuid IS NULL OR studio_id = $1::uuid \
             ORDER BY created_at DESC, id LIMIT $2 OFFSET $3"
        )))
        .bind(studio_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        let total: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM credits.scene_reward_programs WHERE $1::uuid IS NULL OR studio_id = $1::uuid",
        )
        .bind(studio_id)
        .fetch_one(&self.pool)
        .await?;
        Ok((rows.iter().map(map_program).collect(), total))
    }

    pub async fn create_scene_reward_program(
        &self,
        program: &Program,
    ) -> Result<Program, ProgramError> {
        let studio: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM credits.studios WHERE id = $1::uuid)")
                .bind(&program.studio_id)
                .fetch_one(&self.pool)
                .await?;
        if !studio {
            return Err(ProgramError::StudioNotFound);
        }
        let mut tx = self.pool.begin().await?;
        let id: String = sqlx::query_scalar(
            "INSERT INTO credits.scene_reward_programs \
                 (studio_id, name, world_name, base_parcel, deployers, usd_cents_per_reward, ceiling_cents, \
                  daily_limit, player_daily_limit, player_total_limit, requires_name, denylist, \
                  calendar_start, calendar_days, calendar_grace_seconds, created_by) \
             VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16) \
             RETURNING id::text",
        )
        .bind(&program.studio_id)
        .bind(&program.name)
        .bind(&program.world)
        .bind(&program.base_parcel)
        .bind(&program.deployers)
        .bind(program.usd_cents_per_reward)
        .bind(program.ceiling_cents)
        .bind(program.daily_limit)
        .bind(program.player_daily_limit)
        .bind(program.player_total_limit)
        .bind(program.requires_name)
        .bind(&program.denylist)
        .bind(program.calendar.as_ref().map(|c| c.start))
        .bind(program.calendar.as_ref().map(|c| c.days))
        .bind(program.calendar.as_ref().map_or(900, |c| c.grace_seconds))
        .bind(&program.created_by)
        .fetch_one(&mut *tx)
        .await?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{PROGRAM_SELECT} WHERE id = $1::uuid"
        )))
        .bind(&id)
        .fetch_one(&mut *tx)
        .await?;
        let created = map_program(&row);
        crate::shared::audit::record(
            &mut *tx,
            &crate::shared::audit::Entry::new(
                &program.created_by,
                super::store::AUDIT_DOMAIN,
                "scene_reward.program.create",
            )
            .target(Some(&id))
            .detail(json!({ "program": created.to_json() })),
        )
        .await?;
        tx.commit().await?;
        Ok(created)
    }

    /// Locks the program, applies `change` and saves every field it may
    /// have changed.
    pub async fn change_scene_reward_program(
        &self,
        id: &str,
        actor: &str,
        change: impl FnOnce(&mut Program) -> Result<(), ProgramError>,
    ) -> Result<Program, ProgramError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{PROGRAM_SELECT} WHERE id = $1::uuid FOR UPDATE"
        )))
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ProgramError::ProgramNotFound)?;
        let mut program = map_program(&row);
        let before = program.to_json();
        change(&mut program)?;
        let approval = program.approval.as_ref();
        sqlx::query(
            "UPDATE credits.scene_reward_programs SET name = $2, world_name = $3, base_parcel = $4, deployers = $5, \
                 usd_cents_per_reward = $6, ceiling_cents = $7, daily_limit = $8, player_daily_limit = $9, \
                 player_total_limit = $10, requires_name = $11, denylist = $12, calendar_start = $13, \
                 calendar_days = $14, calendar_grace_seconds = $15, status = $16, revision = $17, \
                 approved_deployers_digest = $18, approved_base_parcel = $19, approved_parcels = $20, \
                 approved_denylist_digest = $21, approved_requires_name = $22, approved_validator = $23, \
                 approved_by = $24, approved_at = CASE WHEN $18::text IS NULL THEN NULL \
                     ELSE timezone('UTC', to_timestamp($25::bigint / 1000.0)) END, \
                 updated_at = timezone('UTC', now()) \
             WHERE id = $1::uuid",
        )
        .bind(id)
        .bind(&program.name)
        .bind(&program.world)
        .bind(&program.base_parcel)
        .bind(&program.deployers)
        .bind(program.usd_cents_per_reward)
        .bind(program.ceiling_cents)
        .bind(program.daily_limit)
        .bind(program.player_daily_limit)
        .bind(program.player_total_limit)
        .bind(program.requires_name)
        .bind(&program.denylist)
        .bind(program.calendar.as_ref().map(|c| c.start))
        .bind(program.calendar.as_ref().map(|c| c.days))
        .bind(program.calendar.as_ref().map_or(900, |c| c.grace_seconds))
        .bind(&program.status)
        .bind(program.revision)
        .bind(approval.map(|a| &a.deployers_digest))
        .bind(approval.map(|a| &a.base_parcel))
        .bind(approval.map(|a| &a.parcels))
        .bind(approval.map(|a| &a.denylist_digest))
        .bind(approval.map(|a| a.requires_name))
        .bind(approval.map(|a| &a.validator))
        .bind(approval.map(|a| &a.approved_by))
        .bind(approval.map(|a| a.approved_ms))
        .execute(&mut *tx)
        .await?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{PROGRAM_SELECT} WHERE id = $1::uuid"
        )))
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        let updated = map_program(&row);
        crate::shared::audit::record(
            &mut *tx,
            &crate::shared::audit::Entry::new(
                actor,
                super::store::AUDIT_DOMAIN,
                "scene_reward.program.change",
            )
            .target(Some(id))
            .detail(json!({ "before": before, "after": updated.to_json() })),
        )
        .await?;
        tx.commit().await?;
        Ok(updated)
    }

    /// A page of a program's receipts, newest first, and how many there are.
    pub async fn scene_reward_receipts(
        &self,
        program_id: &str,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<JsonValue>, i64), sqlx::Error> {
        let rows = sqlx::query(
            "SELECT program_id::text AS program_id, outcome_id, recipient, ledger_id::text AS credit_id, usd_cents, \
                    world_name, scene_id, base_parcel, deployer, program_revision, reward_day, \
                    name_contract, name_token_id, name_observed_block, \
                    (extract(epoch FROM created_at) * 1000)::bigint AS created_ms \
             FROM credits.scene_reward_receipts WHERE program_id = $1::uuid \
             ORDER BY created_at DESC, outcome_id, recipient LIMIT $2 OFFSET $3",
        )
        .bind(program_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;
        let total: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM credits.scene_reward_receipts WHERE program_id = $1::uuid",
        )
        .bind(program_id)
        .fetch_one(&self.pool)
        .await?;
        let receipts = rows
            .iter()
            .map(|r| {
                let usd_cents: i64 = r.get("usd_cents");
                json!({
                    "programId": r.get::<String, _>("program_id"),
                    "outcomeId": r.get::<String, _>("outcome_id"),
                    "recipient": r.get::<String, _>("recipient"),
                    "creditId": r.get::<String, _>("credit_id"),
                    "usdCents": usd_cents,
                    "credits": usd_cents / USD_CENTS_PER_CREDIT,
                    "paidAt": {
                        "world": r.get::<String, _>("world_name"),
                        "sceneId": r.get::<String, _>("scene_id"),
                        "parcel": r.get::<String, _>("base_parcel"),
                    },
                    "programRevision": r.get::<i32, _>("program_revision"),
                    "rewardDay": r.get::<NaiveDate, _>("reward_day").to_string(),
                    "nameContract": r.get::<Option<String>, _>("name_contract"),
                    "nameTokenId": r.get::<Option<String>, _>("name_token_id"),
                    "observedBlock": r.get::<Option<i64>, _>("name_observed_block"),
                    "lookbackBlock": null,
                    "deployer": r.get::<String, _>("deployer"),
                    "pinPolicy": PIN_POLICY,
                    "createdAt": r.get::<i64, _>("created_ms"),
                })
            })
            .collect();
        Ok((receipts, total))
    }

    /// Steps 1 to 7 of the module doc, outside any lock.
    pub async fn prepare_scene_reward(
        &self,
        ask: GrantAsk,
        writes_enabled: bool,
        now: DateTime<Utc>,
    ) -> Result<Prepare, GrantRefusal> {
        let program = self
            .scene_reward_program(&ask.program_id)
            .await?
            .ok_or(GrantRefusal::NotAuthorized)?;
        let claim_parcel =
            canonical_parcel(&ask.claim.parcel).ok_or(GrantRefusal::NotAuthorized)?;
        let paid = receipt(&self.pool, &ask).await?;
        let same_scene = |paid: &Receipt| {
            (
                paid.world.as_str(),
                paid.scene_id.as_str(),
                paid.base_parcel.as_str(),
            ) == (
                ask.claim.world.as_str(),
                ask.claim.scene_id.as_str(),
                claim_parcel.as_str(),
            )
        };
        if let Some(paid) = paid.filter(same_scene) {
            return Ok(Prepare::Answered(replay(paid)));
        }
        if ask.claim.world != program.world
            || claim_parcel != program.base_parcel
            || program.deployers.is_empty()
        {
            return Err(GrantRefusal::NotAuthorized);
        }
        if program.world == GENESIS && !program.approval_describes() {
            return Err(GrantRefusal::NotAuthorized);
        }
        let evidence = self
            .scene_evidence
            .get()
            .cloned()
            .ok_or(GrantRefusal::NotAvailable)?;
        // One connection, given back before the grant's transaction takes
        // its own, so a pool of one never waits on itself.
        let observed = {
            let mut conn = self.pool.acquire().await?;
            observe(evidence.as_ref(), &mut conn, &program).await?
        };
        let observation = judge_observation(&program, &ask.claim.scene_id, observed)?;
        if let Some(paid) = receipt(&self.pool, &ask).await? {
            return Ok(Prepare::Answered(replay(paid)));
        }
        if !writes_enabled {
            return Err(GrantRefusal::NotAvailable);
        }
        if !ask.recipient_connected {
            return Err(GrantRefusal::RecipientNotConnected);
        }
        if program.status != "active" {
            return Err(GrantRefusal::ProgramPaused);
        }
        let reward_day = match &program.calendar {
            Some(calendar) => calendar_door(calendar, &ask.outcome_id, now)
                .ok_or(GrantRefusal::OutsideSchedule)?,
            None => now.date_naive(),
        };
        Ok(Prepare::Ready(Box::new(Prepared {
            ask,
            program,
            observation,
            reward_day,
        })))
    }

    /// Step 8 of the module doc: judges again under the locks and pays.
    pub async fn pay_scene_reward(&self, prepared: &Prepared) -> Result<Paid, GrantRefusal> {
        let Prepared {
            ask,
            program: seen,
            observation,
            reward_day,
        } = prepared;
        let evidence = self
            .scene_evidence
            .get()
            .cloned()
            .ok_or(GrantRefusal::NotAvailable)?;
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await?;
        let studio =
            sqlx::query("SELECT name, status FROM credits.studios WHERE id = $1::uuid FOR UPDATE")
                .bind(&seen.studio_id)
                .fetch_one(&mut *tx)
                .await?;
        let studio_name: String = studio.get("name");
        let studio_status: String = studio.get("status");
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{PROGRAM_SELECT} WHERE id = $1::uuid FOR UPDATE"
        )))
        .bind(&seen.id)
        .fetch_one(&mut *tx)
        .await?;
        let program = map_program(&row);
        if program.revision != seen.revision {
            return Err(GrantRefusal::Unavailable);
        }
        let observed = observe(evidence.as_ref(), &mut tx, &program).await?;
        if judge_observation(&program, &ask.claim.scene_id, observed).as_ref() != Ok(observation) {
            return Err(GrantRefusal::Unavailable);
        }
        if let Some(paid) = receipt(&mut *tx, ask).await? {
            tx.commit().await?;
            return Ok(replay(paid));
        }
        if program.status != "active" || studio_status != "active" {
            return Err(GrantRefusal::ProgramPaused);
        }
        if program.deployers.contains(&ask.recipient) {
            return Err(ineligible(ask, "program_deployer"));
        }
        if program.denylist.contains(&ask.recipient) {
            return Err(ineligible(ask, "program_denylist"));
        }
        let controls = if program.world == GENESIS {
            let parcels = program
                .approval
                .as_ref()
                .map(|a| {
                    a.parcels
                        .iter()
                        .map(|p| coordinates(p))
                        .collect::<Option<Vec<_>>>()
                })
                .unwrap_or_default()
                .filter(|parcels| !parcels.is_empty())
                .ok_or(GrantRefusal::Unavailable)?;
            evidence
                .land_role(
                    &mut tx,
                    &parcels,
                    &ask.recipient,
                    Duration::minutes(LAND_LOOKBACK_MINUTES),
                )
                .await?
        } else {
            evidence
                .world_role(&mut tx, &program.world, &ask.recipient)
                .await?
        };
        if controls {
            return Err(ineligible(ask, "location_controller"));
        }
        let name = if program.requires_name {
            Some(
                unrewarded_name(
                    evidence.as_ref(),
                    &mut tx,
                    &program.id,
                    *reward_day,
                    &ask.recipient,
                )
                .await?,
            )
        } else {
            None
        };
        let amount = program.usd_cents_per_reward;
        if program.issued_cents + amount > program.ceiling_cents
            || balance_cents(&mut tx, &program.studio_id)
                .await
                .map_err(|_| GrantRefusal::Unavailable)?
                < amount
        {
            return Err(GrantRefusal::BudgetExhausted);
        }
        if let Some(limit) = program.daily_limit {
            let day: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM credits.scene_reward_receipts \
                 WHERE program_id = $1::uuid AND reward_day = $2",
            )
            .bind(&program.id)
            .bind(reward_day)
            .fetch_one(&mut *tx)
            .await?;
            if day >= i64::from(limit) {
                return Err(GrantRefusal::ProgramCapReached);
            }
        }
        let player_day: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM credits.scene_reward_receipts \
             WHERE program_id = $1::uuid AND reward_day = $2 AND recipient = $3",
        )
        .bind(&program.id)
        .bind(reward_day)
        .bind(&ask.recipient)
        .fetch_one(&mut *tx)
        .await?;
        if player_day >= i64::from(program.player_daily_limit) {
            return Err(GrantRefusal::PlayerCapReached);
        }
        if let Some(limit) = program.player_total_limit {
            let player_total: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM credits.scene_reward_receipts \
                 WHERE program_id = $1::uuid AND recipient = $2",
            )
            .bind(&program.id)
            .bind(&ask.recipient)
            .fetch_one(&mut *tx)
            .await?;
            if player_total >= i64::from(limit) {
                return Err(GrantRefusal::PlayerCapReached);
            }
        }

        // Keep private account restrictions behind every public eligibility,
        // budget and cap check so an unpaid request cannot probe the flag.
        let flagged: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM credits.wallet_flags WHERE address = $1)",
        )
        .bind(&ask.recipient)
        .fetch_one(&mut *tx)
        .await?;
        if flagged {
            return Err(ineligible(ask, "wallet_flag"));
        }

        let credits = (amount / USD_CENTS_PER_CREDIT).to_string();
        let detail = json!({
            "address": ask.recipient,
            "studioId": program.studio_id,
            "studioName": studio_name,
            "sceneRewardProgramId": program.id,
            "outcomeId": ask.outcome_id,
        });
        let actor = format!("scene-reward:{}", program.id);
        let (_, ledger_id) = self
            .paid_credit_in_tx(
                &mut tx,
                GrantRequest {
                    address: &ask.recipient,
                    amount: &credits,
                    kind: "grant",
                    reason: Some(&program.name),
                    actor: Some(&actor),
                    idempotency_key: None,
                    detail: &detail,
                    studio_name: Some(&studio_name),
                },
            )
            .await
            .map_err(|error| {
                tracing::warn!(?error, "scene reward: the credit was not written");
                GrantRefusal::Unavailable
            })?;
        let ledger_id = ledger_id.ok_or(GrantRefusal::Unavailable)?;
        sqlx::query(
            "INSERT INTO credits.studio_budget_entries (studio_id, usd_cents, kind, ledger_id, note, created_by, created_at) \
             SELECT $1::uuid, $2, 'grant', $3, $4, $5, l.created_at FROM credits.ledger l WHERE l.id = $3",
        )
        .bind(&program.studio_id)
        .bind(-amount)
        .bind(ledger_id)
        .bind(&program.name)
        .bind(&actor)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO credits.scene_reward_receipts \
                 (program_id, outcome_id, recipient, ledger_id, usd_cents, world_name, scene_id, base_parcel, \
                  deployer, program_revision, reward_day, name_contract, name_token_id, name_observed_block) \
             VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
        )
        .bind(&program.id)
        .bind(&ask.outcome_id)
        .bind(&ask.recipient)
        .bind(ledger_id)
        .bind(amount)
        .bind(&program.world)
        .bind(&observation.scene_id)
        .bind(&program.base_parcel)
        .bind(&observation.deployer)
        .bind(program.revision)
        .bind(reward_day)
        .bind(name.as_ref().map(|(token, _)| &token.contract))
        .bind(name.as_ref().map(|(token, _)| &token.token_id))
        .bind(name.as_ref().and_then(|(_, block)| *block))
        .execute(&mut *tx)
        .await?;
        if let Some((token, _)) = &name {
            // The key, not only the program's row lock, keeps one NAME to one
            // reward of the program a day.
            sqlx::query(
                "INSERT INTO credits.scene_reward_name_days \
                     (program_id, reward_day, name_contract, name_token_id, outcome_id, recipient) \
                 VALUES ($1::uuid, $2, $3, $4, $5, $6)",
            )
            .bind(&program.id)
            .bind(reward_day)
            .bind(&token.contract)
            .bind(&token.token_id)
            .bind(&ask.outcome_id)
            .bind(&ask.recipient)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "UPDATE credits.scene_reward_programs SET issued_cents = issued_cents + $2 WHERE id = $1::uuid",
        )
        .bind(&program.id)
        .bind(amount)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Paid {
            replayed: false,
            receipt_id: ledger_id.to_string(),
            usd_cents: amount,
        })
    }
}
