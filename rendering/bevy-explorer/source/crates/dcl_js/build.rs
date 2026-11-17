//! The messages of the scene host's own services (`proto/`): what a guest's runtime asks of
//! the explorer on a scene's behalf. No scene calls them, so they are not in the protocol
//! (`library/protocol`), which is what scenes and the SDK are written against.

use std::path::Path;

fn main() -> std::io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("proto");
    println!("cargo:rerun-if-changed={}", root.display());
    let sources = ["http", "intl", "local_storage", "web_socket"]
        .map(|name| root.join(format!("{name}.proto")));
    prost_build::compile_protos(&sources, &[root])
}
