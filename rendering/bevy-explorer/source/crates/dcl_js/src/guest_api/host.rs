//! What a guest's runtime asks of the host's own loop: a turn of it, for a scene's
//! `setImmediate`.

use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

use super::prelude::*;

pub const METHODS: &[&str] = &["NextTurn"];
pub const SYNC: &[&str] = &[];

pub async fn call(_: Rc<RefCell<impl State>>, method: &str, _: &[u8]) -> Reply {
    match method {
        // Answered with nothing, once the host has had a turn. The native host asks a call for
        // its answer as the call is made, and next when the guest has stopped to wait, with the
        // other calls that have finished by then. The web host answers this one itself, from a
        // task of the worker's: there a future is asked again without the worker's loop turning.
        "NextTurn" => {
            NextTurn { asked: false }.await;
            Ok(Vec::new())
        }
        _ => unreachable!("a method in METHODS and not here"),
    }
}

/// Not ready the first time it is asked, and ready from then on.
struct NextTurn {
    asked: bool,
}

impl Future for NextTurn {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        if std::mem::replace(&mut self.asked, true) {
            return Poll::Ready(());
        }
        context.waker().wake_by_ref();
        Poll::Pending
    }
}
