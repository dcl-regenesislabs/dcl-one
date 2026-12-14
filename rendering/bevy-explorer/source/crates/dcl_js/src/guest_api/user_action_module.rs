use super::prelude::*;
use crate::restricted_actions::op_teleport_to;

pub const METHODS: &[&str] = &["RequestTeleport"];
pub const SYNC: &[&str] = &[];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "RequestTeleport" => {
            let destination = decode::<proto::RequestTeleportRequest>(request)?.destination;
            let (x, y) = match destination.as_str() {
                "magic" | "crowd" => (0, 0),
                _ => parcel(&destination)
                    .ok_or_else(|| format!("teleportTo: invalid destination {destination}"))?,
            };
            op_teleport_to(state, Some(x), Some(y), None, None)
                .await
                .map_err(text)?;
            Ok(proto::RequestTeleportResponse {}.encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}

/// `x,y`, each a whole number that may be negative: what `/^\-?\d+\,\-?\d+$/` accepts.
fn parcel(destination: &str) -> Option<(i32, i32)> {
    let coordinate = |text: &str| {
        let digits = text.strip_prefix('-').unwrap_or(text);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        // wrapped as the op's own conversion of the number would
        text.parse::<i64>().ok().map(|value| value as i32)
    };
    let (x, y) = destination.split_once(',')?;
    Some((coordinate(x)?, coordinate(y)?))
}
