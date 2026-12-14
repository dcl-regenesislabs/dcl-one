//! The SDK6 adapter: the SDK7 scene that runs a scene's original SDK6 JavaScript through
//! stock SDK7 components and `~system/*` modules.
//!
//! A scene whose metadata does not declare `runtimeVersion` 7 runs this file instead of its
//! own `main`. The bytes are compiled into the build, so starting such a scene makes no
//! request for them, and a scene behaves the same until the pin moves:
//! `sdk6-adapter.provenance.json` beside this module records the version, the SHA-256, the
//! source commit and the build that made them. To update, replace the three `sdk6_adapter/`
//! files together from a `decentraland/sdk6-adapter` release; the test below fails unless
//! the file is the one its record describes.
//!
//! A new version must also keep its `onStart` within the engine's send limit, which no test
//! here checks: a scene that sends more than `MAX_CRDT_SENDS_PER_TICK` (4, `dcl_js`) CRDT
//! batches in one tick is terminated. This version runs four engine updates in `onStart`, so
//! it sends exactly four; one more would terminate every SDK6 scene at start-up.
//!
//! The adapter keeps the legacy screen-space UI rules itself. The one thing it asks of the
//! host beyond the SDK7 surface is `~system/AdaptationLayerHelper.getTextureSize`, which it
//! uses to crop images to their source rect.

use std::sync::{Arc, LazyLock};

use common::structs::SceneJsFile;

const ADAPTER_JS: &str = include_str!("sdk6_adapter/sdk6-adapter.min.js");

static ADAPTER: LazyLock<Arc<String>> = LazyLock::new(|| Arc::new(ADAPTER_JS.to_owned()));

/// The adapter as scene code. Every SDK6 scene shares one copy of the text.
pub(crate) fn scene_js() -> SceneJsFile {
    SceneJsFile(ADAPTER.clone())
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    const PROVENANCE: &str = include_str!("sdk6_adapter/sdk6-adapter.provenance.json");

    #[test]
    fn embedded_adapter_is_the_recorded_build() {
        let sha256: String = Sha256::digest(ADAPTER_JS.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();

        let provenance: serde_json::Value = serde_json::from_str(PROVENANCE).unwrap();
        assert_eq!(provenance["sha256"], sha256);
        assert_eq!(provenance["bytes"], ADAPTER_JS.len());
    }

    #[test]
    fn scenes_share_one_copy() {
        assert!(Arc::ptr_eq(&scene_js().0, &scene_js().0));
    }
}
