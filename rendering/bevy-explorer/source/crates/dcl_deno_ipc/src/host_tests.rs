use super::*;
use bevy::ecs::entity::Entity;

#[tokio::test]
async fn outbound_size_limit_ends_only_the_scene() {
    SCENE_IPC_CONTEXT.set(Some(RequestContext {
        registry: Default::default(),
        close_sender: tokio::sync::mpsc::unbounded_channel().0,
        next_id: 1,
    }));
    let (mut writer, mut reader) = tokio::io::duplex(8192);
    let first = SceneId(Entity::from_raw(1));
    let second = SceneId(Entity::from_raw(2));

    write_scene_frame(
        &mut writer,
        first,
        SceneToEngine::SceneResponse(first, SceneResponse::Error("scene log ".repeat(20))),
        128,
    )
    .await
    .unwrap();
    write_scene_frame(
        &mut writer,
        second,
        SceneToEngine::SceneResponse(second, SceneResponse::WaitingForInspector),
        128,
    )
    .await
    .unwrap();
    drop(writer);

    let mut read = async || {
        let length = reader.read_u64_le().await.unwrap();
        let mut bytes = vec![0; usize::try_from(length).unwrap()];
        reader.read_exact(&mut bytes).await.unwrap();
        rmp_serde::from_slice::<SceneToEngine>(&bytes).unwrap()
    };
    assert!(matches!(
        read().await,
        SceneToEngine::SceneResponse(id, SceneResponse::Error(reason))
            if id == first && reason.contains("outbound IPC frame")
    ));
    assert!(matches!(
        read().await,
        SceneToEngine::SceneResponse(id, SceneResponse::WaitingForInspector) if id == second
    ));
}

#[test]
fn closing_reply_channels_restores_only_their_owners_capacity() {
    let mut channels = ReplyChannels::default();
    let limit = MAX_SCENE_IPC_CHANNELS as u64;
    assert!(channels.open(1, 0..limit));
    assert!(channels.open(2, limit..limit + 1));
    assert!(!channels.open(1, limit + 1..limit + 2));
    channels.close(0);
    assert!(channels.open(1, limit + 1..limit + 2));
    assert_eq!(channels.remove_scene(1).len(), MAX_SCENE_IPC_CHANNELS);
    assert_eq!(channels.remove_scene(2), [limit]);
}
