mod utils;

use std::{
    path::Path,
    time::{Duration, Instant},
};

use dcl_component::proto_components::sdk::development::{
    UpdateModelType, ws_scene_message::Message as PreviewMessage,
};

use crate::utils::*;

#[cfg(not(unix))]
compile_error!("This test uses unix specific tools");

/// Debounce time of the of sdk-commands.
///
/// # Note
/// Keep in sync with the time in the sdk-commands
const DEBOUNCE_DURATION: u64 = 800;

enum FileModifications {
    Create(&'static str),
    Update(&'static str),
    Remove(&'static str),
}

enum Expectiation {
    UpdateScene,
    UpdateModel(&'static str, UpdateModelType),
}

/// Adding a txt file should send UpdateScene
#[tokio::test]
async fn adding_new_txt_file() {
    tokio::select! {
        _ = runner(
            &[],
            &[FileModifications::Create("assets/a.txt")],
            &[Expectiation::UpdateScene]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Adding a png file should send UpdateScene
#[tokio::test]
async fn adding_new_png_file() {
    tokio::select! {
        _ = runner(
            &[],
            &[FileModifications::Create("assets/a.png")],
            &[Expectiation::UpdateScene]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Adding a glb file should send UpdateModel with type UmtChange
#[tokio::test]
async fn adding_new_glb_file() {
    tokio::select! {
        _ = runner(
            &[],
            &[FileModifications::Create("assets/a.glb")],
            &[Expectiation::UpdateModel("assets/a.glb", UpdateModelType::UmtChange)]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Adding a txt file should send UpdateScene
#[tokio::test]
async fn adding_multiple_new_txt_file() {
    tokio::select! {
        _ = runner(
            &[],
            &[
                FileModifications::Create("assets/a.txt"),
                FileModifications::Create("assets/b.txt"),
                FileModifications::Create("assets/c.txt"),
            ],
            &[Expectiation::UpdateScene]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Adding multiple png file should send a single UpdateScene
#[tokio::test]
async fn adding_multiple_new_png_file() {
    tokio::select! {
        _ = runner(
            &[],
            &[
                FileModifications::Create("assets/a.png"),
                FileModifications::Create("assets/b.png"),
                FileModifications::Create("assets/c.png")
            ],
            &[Expectiation::UpdateScene]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Adding multiple glb file should send a single UpdateModel with type UmtChange
#[tokio::test]
async fn adding_multiple_new_glb_file() {
    tokio::select! {
        _ = runner(
            &[],
            &[
                FileModifications::Create("assets/a.glb"),
                FileModifications::Create("assets/b.glb"),
                FileModifications::Create("assets/c.glb")
            ],
            &[Expectiation::UpdateModel("assets/c.glb", UpdateModelType::UmtChange)]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Updating a txt file should send UpdateScene
#[tokio::test]
async fn updating_txt_file() {
    tokio::select! {
        _ = runner(
            &["assets/a.txt"],
            &[FileModifications::Update("assets/a.txt")],
            &[Expectiation::UpdateScene]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Updating a png file should send UpdateScene
#[tokio::test]
async fn updating_png_file() {
    tokio::select! {
        _ = runner(
            &["assets/a.png"],
            &[FileModifications::Update("assets/a.png")],
            &[Expectiation::UpdateScene]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Updating a glb file should send UpdateModel with type UmtChange
#[tokio::test]
async fn updating_glb_file() {
    tokio::select! {
        _ = runner(
            &["assets/a.glb"],
            &[FileModifications::Update("assets/a.glb")],
            &[Expectiation::UpdateModel("assets/a.glb", UpdateModelType::UmtChange)]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Updating multiple txt file should send UpdateScene
#[tokio::test]
async fn updating_multiple_txt_file() {
    tokio::select! {
        _ = runner(
            &["assets/a.txt", "assets/b.txt", "assets/c.txt"],
            &[
                FileModifications::Update("assets/a.txt"),
                FileModifications::Update("assets/b.txt"),
                FileModifications::Update("assets/c.txt")
            ],
            &[Expectiation::UpdateScene]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Updating multiple png file should send UpdateScene
#[tokio::test]
async fn updating_multiple_png_file() {
    tokio::select! {
        _ = runner(
            &["assets/a.png", "assets/b.png", "assets/c.png"],
            &[
                FileModifications::Update("assets/a.png"),
                FileModifications::Update("assets/b.png"),
                FileModifications::Update("assets/c.png")
            ],
            &[Expectiation::UpdateScene]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Updating multiple glb file should send UpdateModel with type UmtChange
#[tokio::test]
async fn updating_multiple_glb_file() {
    tokio::select! {
        _ = runner(
            &["assets/a.glb", "assets/b.glb", "assets/c.glb"],
            &[
                FileModifications::Update("assets/a.glb"),
                FileModifications::Update("assets/b.glb"),
                FileModifications::Update("assets/c.glb")
            ],
            &[Expectiation::UpdateModel("assets/c.glb", UpdateModelType::UmtChange)]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Removing a txt file should send UpdateScene
#[tokio::test]
async fn removing_txt_file() {
    tokio::select! {
        _ = runner(
            &["assets/a.txt"],
            &[FileModifications::Remove("assets/a.txt")],
            &[Expectiation::UpdateScene]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Removing a png file should send UpdateScene
#[tokio::test]
async fn removing_png_file() {
    tokio::select! {
        _ = runner(
            &["assets/a.png"],
            &[FileModifications::Remove("assets/a.png")],
            &[Expectiation::UpdateScene]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Adding a glb file should send UpdateModel with type UmtRemove
#[tokio::test]
async fn removing_glb_file() {
    tokio::select! {
        _ = runner(
            &["assets/a.glb"],
            &[FileModifications::Remove("assets/a.glb")],
            &[Expectiation::UpdateModel("assets/a.glb", UpdateModelType::UmtRemove)]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Removing multiple txt files should return a single UpdateScene
#[tokio::test]
async fn removing_multiple_txt() {
    tokio::select! {
        _ = runner(
            &["assets/a.txt", "assets/b.txt", "assets/c.txt"],
            &[
                FileModifications::Remove("assets/a.txt"),
                FileModifications::Remove("assets/b.txt"),
                FileModifications::Remove("assets/c.txt")
            ],
            &[
                Expectiation::UpdateScene
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Removing multiple png files should return a single UpdateScene
#[tokio::test]
async fn removing_multiple_png() {
    tokio::select! {
        _ = runner(
            &["assets/a.png", "assets/b.png", "assets/c.png"],
            &[
                FileModifications::Remove("assets/a.png"),
                FileModifications::Remove("assets/b.png"),
                FileModifications::Remove("assets/c.png")
            ],
            &[
                Expectiation::UpdateScene
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Removing multiple glb files should return a single UpdateModel
#[tokio::test]
async fn removing_multiple_glb() {
    tokio::select! {
        _ = runner(
            &["assets/a.glb", "assets/b.glb", "assets/c.glb"],
            &[
                FileModifications::Remove("assets/a.glb"),
                FileModifications::Remove("assets/b.glb"),
                FileModifications::Remove("assets/c.glb")
            ],
            &[
                Expectiation::UpdateModel("assets/a.glb", UpdateModelType::UmtRemove),
                Expectiation::UpdateModel("assets/b.glb", UpdateModelType::UmtRemove),
                Expectiation::UpdateModel("assets/c.glb", UpdateModelType::UmtRemove)
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Removing multiple files of varied extensions (glb not included)
/// should return a single UpdateScene
#[tokio::test]
async fn removing_multiple_files_no_glb() {
    tokio::select! {
        _ = runner(
            &["assets/a.txt", "assets/b.png", "assets/c.wav"],
            &[
                FileModifications::Remove("assets/a.txt"),
                FileModifications::Remove("assets/b.png"),
                FileModifications::Remove("assets/c.wav")
            ],
            &[
                Expectiation::UpdateScene
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// Removing multiple files of varied extensions (glb included)
/// should return a UpdateModel
#[tokio::test]
async fn removing_multiple_files_with_glb() {
    tokio::select! {
        _ = runner(
            &["assets/a.txt", "assets/b.png", "assets/c.wav", "assets/d.glb"],
            &[
                FileModifications::Remove("assets/a.txt"),
                FileModifications::Remove("assets/b.png"),
                FileModifications::Remove("assets/c.wav"),
                FileModifications::Remove("assets/d.glb")
            ],
            &[
                Expectiation::UpdateModel("assets/d.glb", UpdateModelType::UmtRemove)
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// [Variant A] Removing multiple files of varied extensions (glb included)
/// should return a UpdateModel followed by a UpdateScene
#[tokio::test]
async fn removing_multiple_files_with_glb_variant_a() {
    tokio::select! {
        _ = runner(
            &["assets/a.txt", "assets/b.png", "assets/c.wav", "assets/d.glb"],
            &[
                FileModifications::Remove("assets/d.glb"),
                FileModifications::Remove("assets/c.wav"),
                FileModifications::Remove("assets/b.png"),
                FileModifications::Remove("assets/a.txt")
            ],
            &[
                Expectiation::UpdateModel("assets/d.glb", UpdateModelType::UmtRemove),
                Expectiation::UpdateScene,
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// [Variant B] Removing multiple files of varied extensions (glb included)
/// should return a UpdateModel
#[tokio::test]
async fn removing_multiple_files_with_glb_variant_b() {
    tokio::select! {
        _ = runner(
            &["assets/d.glb", "assets/c.wav", "assets/b.png", "assets/a.txt"],
            &[
                FileModifications::Remove("assets/a.txt"),
                FileModifications::Remove("assets/b.png"),
                FileModifications::Remove("assets/c.wav"),
                FileModifications::Remove("assets/d.glb")
            ],
            &[
                Expectiation::UpdateModel("assets/d.glb", UpdateModelType::UmtRemove)
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// [Variant C] Removing multiple files of varied extensions (glb included)
/// should return a UpdateModel
#[tokio::test]
async fn removing_multiple_files_with_glb_variant_c() {
    tokio::select! {
        _ = runner(
            &["assets/d.glb", "assets/c.wav", "assets/b.png", "assets/a.txt"],
            &[
                FileModifications::Remove("assets/d.glb"),
                FileModifications::Remove("assets/c.wav"),
                FileModifications::Remove("assets/b.png"),
                FileModifications::Remove("assets/a.txt")
            ],
            &[
                Expectiation::UpdateModel("assets/d.glb", UpdateModelType::UmtRemove),
                Expectiation::UpdateScene
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// [Variant D] Removing multiple files of varied extensions (glb included)
/// should return a UpdateModel followed by a UpdateScene
#[tokio::test]
async fn removing_multiple_files_with_glb_variant_d() {
    tokio::select! {
        _ = runner(
            &["assets/a.glb", "assets/b.wav", "assets/c.png", "assets/d.txt"],
            &[
                FileModifications::Remove("assets/a.glb"),
                FileModifications::Remove("assets/b.wav"),
                FileModifications::Remove("assets/c.png"),
                FileModifications::Remove("assets/d.txt")
            ],
            &[
                Expectiation::UpdateModel("assets/a.glb", UpdateModelType::UmtRemove),
                Expectiation::UpdateScene
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// [Variant E] Removing multiple files of varied extensions (glb included)
/// should return a UpdateModel followed by a UpdateScene
#[tokio::test]
async fn removing_multiple_files_with_glb_variant_e() {
    tokio::select! {
        _ = runner(
            &["assets/a.glb", "assets/b.wav", "assets/c.png", "assets/d.txt"],
            &[
                FileModifications::Remove("assets/d.txt"),
                FileModifications::Remove("assets/c.png"),
                FileModifications::Remove("assets/b.wav"),
                FileModifications::Remove("assets/a.glb")
            ],
            &[
                Expectiation::UpdateModel("assets/a.glb", UpdateModelType::UmtRemove),
                Expectiation::UpdateScene,
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// [Variant F] Removing multiple files of varied extensions (glb included)
/// should return a UpdateModel followed by a UpdateScene
#[tokio::test]
async fn removing_multiple_files_with_glb_variant_f() {
    tokio::select! {
        _ = runner(
            &["assets/d.txt", "assets/c.png", "assets/b.wav", "assets/a.glb"],
            &[
                FileModifications::Remove("assets/a.glb"),
                FileModifications::Remove("assets/b.wav"),
                FileModifications::Remove("assets/c.png"),
                FileModifications::Remove("assets/d.txt")
            ],
            &[
                Expectiation::UpdateModel("assets/a.glb", UpdateModelType::UmtRemove),
                Expectiation::UpdateScene
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

/// [Variant G] Removing multiple files of varied extensions (glb included)
/// should return a UpdateModel followed by a UpdateScene
#[tokio::test]
async fn removing_multiple_files_with_glb_variant_g() {
    tokio::select! {
        _ = runner(
            &["assets/d.txt", "assets/c.png", "assets/b.wav", "assets/a.glb"],
            &[
                FileModifications::Remove("assets/d.txt"),
                FileModifications::Remove("assets/c.png"),
                FileModifications::Remove("assets/b.wav"),
                FileModifications::Remove("assets/a.glb")
            ],
            &[
                Expectiation::UpdateModel("assets/a.glb", UpdateModelType::UmtRemove),
                Expectiation::UpdateScene
            ]
        ) => {},
        _ = tokio::time::sleep(Duration::from_secs(30)) => {
            panic!("Test timeout")
        }
    };
}

async fn runner(
    initial_files: &[&'static str],
    file_modifications: &[FileModifications],
    expectations: &[Expectiation],
) {
    init_logger();

    let Ok(test_folder) =
        TestFolder::new(Path::new("test_scene")).inspect_err(|err| log::error!("{err}"))
    else {
        panic!("Failed to create test folder.");
    };
    log::debug!("Created test folder at {test_folder}");

    for initial_file in initial_files {
        if test_folder.touch_file(Path::new(initial_file)).is_err() {
            drop(test_folder);
            panic!("Failed to create initial files in test folder");
        }
    }

    let Ok(test_server) = TestServer::new(&test_folder)
        .await
        .inspect_err(|err| log::error!("{err}"))
    else {
        drop(test_folder);
        panic!("Failed to start test server.");
    };
    log::debug!("Created test server at port {}", test_server.port());

    let Ok(mut test_websocket) = TestWebsocket::new(test_server.port())
        .await
        .inspect_err(|err| log::error!("{err}"))
    else {
        test_server.kill().await;
        drop(test_folder);
        panic!("Failed to connect websocket.");
    };

    let start = Instant::now();
    for file_modification in file_modifications {
        match file_modification {
            FileModifications::Create(path) => {
                if let Err(err) = test_folder.touch_file(Path::new(path)) {
                    log::error!("{err}");
                    drop(test_websocket);
                    test_server.kill().await;
                    drop(test_folder);
                    panic!("Failed to create new file in test folder");
                }
            }
            FileModifications::Update(path) => {
                if let Err(err) = test_folder.update_file(Path::new(path)) {
                    log::error!("{err}");
                    drop(test_websocket);
                    test_server.kill().await;
                    drop(test_folder);
                    panic!("Failed to update file in test folder");
                }
            }
            FileModifications::Remove(path) => {
                if let Err(err) = test_folder.remove_file(Path::new(path)) {
                    log::error!("{err}");
                    drop(test_websocket);
                    test_server.kill().await;
                    drop(test_folder);
                    panic!("Failed to remove file from test folder");
                }
            }
        }
    }
    log::debug!(
        "Modifications took {}ms",
        (Instant::now() - start).as_millis()
    );

    tokio::time::sleep(Duration::from_millis(DEBOUNCE_DURATION)).await;

    let expectation_res = test_expectations(&mut test_websocket, expectations).await;

    drop(test_websocket);
    test_server.kill().await;
    drop(test_folder);

    if let Err(err) = expectation_res {
        log::error!("{err}");
        panic!("Preview messages did not match");
    }
}

async fn test_expectations(
    test_websocket: &mut TestWebsocket,
    expectations: &[Expectiation],
) -> Result<(), anyhow::Error> {
    for (i, expectation) in expectations.iter().enumerate() {
        let Some(message) = test_websocket.next_message().await else {
            return Err(anyhow::Error::msg("No websocket messages."));
        };
        let message = message?;

        match expectation {
            Expectiation::UpdateScene => {
                if !matches!(message, PreviewMessage::UpdateScene(_)) {
                    return Err(anyhow::Error::msg(format!(
                        "Message {i} mismatched. Got {:?}",
                        message
                    )));
                }
            }
            Expectiation::UpdateModel(src, update_model_type) => {
                let PreviewMessage::UpdateModel(update_model) = message else {
                    return Err(anyhow::Error::msg(format!(
                        "Message {i} was not a `UpdateModel`."
                    )));
                };

                if update_model.r#type() != *update_model_type {
                    return Err(anyhow::Error::msg(format!(
                        "UpdateModel {i} was not of type {update_model_type:?}."
                    )));
                }
                if update_model.src != *src {
                    return Err(anyhow::Error::msg(format!(
                        "Wrong src on UpdateModel message {i}. {} != {src}",
                        update_model.src
                    )));
                }
            }
        }
    }

    if let Some(message) = next_message_with_timeout(test_websocket, 5).await {
        Err(anyhow::Error::msg(format!(
            "Received a message after the end of the test. '{message:?}"
        )))
    } else {
        Ok(())
    }
}

async fn next_message_with_timeout(
    test_websocket: &mut TestWebsocket,
    timeout: u64,
) -> Option<Result<PreviewMessage, anyhow::Error>> {
    tokio::select! {
        message = test_websocket.next_message() => {
            message
        }
        _ = tokio::time::sleep(Duration::from_secs(timeout)) => {
            None
        }
    }
}
