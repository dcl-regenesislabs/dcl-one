//! What the tester sees while the ghost plays, apart from the ghost: the player's own avatar not
//! drawn, and the ghost's trajectory drawn ([`super::gizmos`]). Each is off until the debug panel
//! or `/self_replica` turns it on, and off again once `/self_replica stop` ends the run
//! ([`release`]). None changes anything else: input, movement, what is sent and the ghost stay as
//! they are.

use bevy::prelude::*;
use common::structs::HidePlayerAvatar;
use serde_json::{json, Value};

#[derive(Debug, Default)]
pub(super) struct View {
    pub(super) hide_avatar: bool,
    /// The ghost's trajectory is drawn.
    pub(super) gizmos: bool,
}

impl View {
    pub(super) fn json(&self) -> Value {
        json!({
            "hideAvatar": self.hide_avatar,
            "gizmos": self.gizmos,
        })
    }
}

/// Draw the player's avatar again and stop drawing the ghost's trajectory.
pub(super) fn release(commands: &mut Commands, view: &mut View, player: Option<Entity>) {
    if let Some(player) = player.filter(|_| view.hide_avatar) {
        commands.entity(player).try_remove::<HidePlayerAvatar>();
    }
    *view = View::default();
}

/// Stop drawing the player's avatar, or draw it again ([`HidePlayerAvatar`]).
pub(super) fn hide_avatar(
    commands: &mut Commands,
    view: &mut View,
    player: Option<Entity>,
    on: bool,
) -> Result<(), String> {
    let Some(player) = player else {
        return Err("there is no player to hide".to_owned());
    };
    if on {
        commands.entity(player).try_insert(HidePlayerAvatar);
    } else {
        commands.entity(player).try_remove::<HidePlayerAvatar>();
    }
    view.hide_avatar = on;
    Ok(())
}
