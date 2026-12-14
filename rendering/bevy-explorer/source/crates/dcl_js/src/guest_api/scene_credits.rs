use super::prelude::*;
use crate::scene_credits;

pub const METHODS: &[&str] = &["GrantCredits"];
pub const SYNC: &[&str] = &[];

pub async fn call(state: Rc<RefCell<impl State>>, method: &str, request: &[u8]) -> Reply {
    match method {
        "GrantCredits" => {
            let request = decode::<proto::GrantCreditsRequest>(request)?;
            let asked = scene_credits::start_grant_credits(
                state,
                request.program_id,
                request.recipient,
                request.outcome_id,
            )
            .map_err(text)?;
            let answer = scene_credits::engine_answer(asked).await;
            Ok(proto::GrantCreditsResponse {
                ok: answer.ok,
                replayed: answer.replayed,
                receipt_id: answer.receipt_id,
                credits: answer.credits,
                error: answer.error,
            }
            .encode_to_vec())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}
