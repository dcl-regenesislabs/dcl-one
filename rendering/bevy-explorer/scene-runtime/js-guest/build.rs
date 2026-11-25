use std::{env, path::PathBuf, process::Command};

// The services a scene reaches through `~system/*`. Their descriptors are all this guest
// knows about them: it turns a call's argument into the request message, and the reply into an
// object, by walking these.
const APIS: [&str; 15] = [
    "adaptation_layer_helper",
    "comms_api",
    "communications_controller",
    "engine_api",
    "environment_api",
    "ethereum_controller",
    "players",
    "portable_experiences",
    "restricted_actions",
    "runtime",
    "scene",
    "signed_fetch",
    "testing",
    "user_action_module",
    "user_identity",
];

// The scene host's own services, which this guest's runtime calls and a scene does not: `fetch`
// and `WebSocket` are over the first two, `Intl` over the third and `localStorage` over the
// last.
const HOST_APIS: [&str; 4] = ["http", "web_socket", "intl", "local_storage"];

fn main() {
    // the interpreter recurses on this module's own stack
    println!("cargo:rustc-link-arg-cdylib=-zstack-size=4194304");

    println!("cargo:rerun-if-env-changed=DCL_ONE_ROOT");
    println!("cargo:rerun-if-env-changed=PROTOC");
    let root = env::var("DCL_ONE_ROOT").expect("DCL_ONE_ROOT: build from inside the repository");
    let root = PathBuf::from(root);
    let proto = root.join("library/protocol/proto");
    println!("cargo:rerun-if-changed={}", proto.display());
    let host = root.join("rendering/bevy-explorer/source/crates/dcl_js/proto");
    println!("cargo:rerun-if-changed={}", host.display());
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("scene_api.bin");
    let status = Command::new(env::var("PROTOC").unwrap_or_else(|_| "protoc".to_owned()))
        .arg(format!("--proto_path={}", proto.display()))
        .arg(format!("--proto_path={}", host.display()))
        .arg(format!("--descriptor_set_out={}", out.display()))
        .arg("--include_imports")
        .args(
            APIS.iter()
                .map(|api| proto.join(format!("decentraland/kernel/apis/{api}.proto"))),
        )
        .args(
            HOST_APIS
                .iter()
                .map(|api| host.join(format!("{api}.proto"))),
        )
        .status()
        .expect("protoc, to describe the scene API");
    assert!(status.success(), "protoc failed");

    // The messages the SDK's components are, which is how the native core (`ecs.rs`) writes
    // a component's value as bytes.
    let components = proto.join("decentraland/sdk/components");
    let mut files = std::fs::read_dir(&components)
        .expect("the SDK's component protos")
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "proto")
        })
        .collect::<Vec<_>>();
    files.sort();
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("sdk_components.bin");
    let status = Command::new(env::var("PROTOC").unwrap_or_else(|_| "protoc".to_owned()))
        .arg(format!("--proto_path={}", proto.display()))
        .arg(format!("--descriptor_set_out={}", out.display()))
        .arg("--include_imports")
        .args(files)
        .status()
        .expect("protoc, to describe the SDK's components");
    assert!(status.success(), "protoc failed");
}
