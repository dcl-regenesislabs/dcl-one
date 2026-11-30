use bevy::asset::io::{AssetSourceEvent, AssetWatcher};

pub struct ManyWatchers {
    #[allow(
        dead_code,
        reason = "This just holds the handles to the actual watchers"
    )]
    watchers: Vec<Box<dyn AssetWatcher>>,
}

impl ManyWatchers {
    pub fn builder(
        mut watcher_builders: Vec<
            Option<
                impl FnMut(
                        crossbeam_channel::Sender<AssetSourceEvent>,
                    ) -> Option<Box<dyn AssetWatcher>>
                    + Send
                    + Sync,
            >,
        >,
    ) -> impl FnMut(crossbeam_channel::Sender<AssetSourceEvent>) -> Option<Box<dyn AssetWatcher>>
           + Send
           + Sync {
        move |sender: crossbeam_channel::Sender<AssetSourceEvent>| {
            let watchers: Box<dyn AssetWatcher> = Box::new(Self {
                watchers: watcher_builders
                    .iter_mut()
                    .flatten()
                    .filter_map(|builder| (builder)(sender.clone()))
                    .collect(),
            });
            Some(watchers)
        }
    }
}

impl AssetWatcher for ManyWatchers {}
