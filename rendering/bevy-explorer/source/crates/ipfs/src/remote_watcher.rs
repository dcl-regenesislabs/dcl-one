use bevy::{
    asset::io::{AssetSourceEvent, AssetWatcher},
    prelude::*,
};

#[derive(Resource)]
pub struct RemoteWatcher {
    pub watch: tokio::sync::watch::Receiver<crossbeam_channel::Sender<AssetSourceEvent>>,
}

impl RemoteWatcher {
    pub fn builder(
        watch: tokio::sync::watch::Sender<crossbeam_channel::Sender<AssetSourceEvent>>,
    ) -> impl FnMut(crossbeam_channel::Sender<AssetSourceEvent>) -> Option<Box<dyn AssetWatcher>>
           + Send
           + Sync {
        move |sender: crossbeam_channel::Sender<AssetSourceEvent>| {
            let _ = watch.send(sender);
            None
        }
    }
}
