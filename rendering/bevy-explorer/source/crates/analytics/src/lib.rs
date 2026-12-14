#![forbid(unsafe_code)]

mod badges;
mod commerce_wire;
pub mod crash;
pub mod data_definition;
pub mod feature_flags;
pub mod frame;
pub mod in_world;
pub mod loading;
pub mod metrics;
pub mod page_events;
pub mod primary_player_parcel_position;
mod reactions;
mod runtime;
pub mod segment_system;
mod settings_snapshot;
mod startup;

fn normalized_wire_name(name: &str) -> impl Iterator<Item = char> + '_ {
    name.chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .map(|c| c.to_ascii_lowercase())
}
