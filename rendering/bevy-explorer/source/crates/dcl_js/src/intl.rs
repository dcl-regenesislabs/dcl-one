//! PROOF OF CONCEPT. `Intl` for a scene whose runtime has none of its own (a scene in the
//! interpreter guest, which carries no locale data). The two hosts answer from different
//! places, the native one from ICU4X and the web one from the browser's own `Intl`, so each puts
//! what answers into the scene's state, and `Intl/Ask` goes through it.

use dcl_component::proto_components::kernel::apis::IntlError;

/// The JavaScript error a request ends in.
#[derive(Debug)]
pub struct IntlFailure {
    /// Which error the scene is to be thrown; never `IeNone`.
    pub error: IntlError,
    pub message: String,
}

pub type IntlResult = Result<String, IntlFailure>;

/// How a host answers the guest's `Intl`: one request as JSON text, and the result as JSON
/// text. The requests are written down at the top of `wasm-guests/js-guest/src/intl.js`. A host
/// may keep the formatters it makes between requests, so there is one of these to a scene.
/// With a request goes the player's language as the engine last told the scene
/// (`runtime::player_language`), where it has: the language chosen in the settings, or the
/// system's.
pub struct IntlHost(Box<Answer>);

type Answer = dyn FnMut(&str, Option<&str>) -> IntlResult;

impl IntlHost {
    pub fn new(answer: impl FnMut(&str, Option<&str>) -> IntlResult + 'static) -> Self {
        Self(Box::new(answer))
    }

    pub fn answer(&mut self, request: &str, language: Option<&str>) -> IntlResult {
        (self.0)(request, language)
    }
}
