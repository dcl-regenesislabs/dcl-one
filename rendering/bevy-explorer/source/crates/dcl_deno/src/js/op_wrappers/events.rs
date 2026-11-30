use crate::js::errors::OpError;
use crate::js::plain::JsPlain;
use dcl_js::events::Event;
use deno_core::{op2, OpDecl, OpState};
use std::{cell::RefCell, rc::Rc};

// list of op declarations
pub fn ops() -> Vec<OpDecl> {
    vec![op_subscribe(), op_unsubscribe(), op_send_batch()]
}

#[op2]
async fn op_subscribe(state: Rc<RefCell<OpState>>, #[string] id: String) -> Result<(), OpError> {
    Ok(dcl_js::events::op_subscribe_checked(state, id).await?)
}

#[op2(fast)]
fn op_unsubscribe(state: &mut OpState, #[string] id: &str) {
    dcl_js::events::op_unsubscribe(state, id)
}

#[op2]
fn op_send_batch(state: &mut OpState) -> JsPlain<Vec<Event>> {
    JsPlain(dcl_js::events::op_send_batch(state))
}
