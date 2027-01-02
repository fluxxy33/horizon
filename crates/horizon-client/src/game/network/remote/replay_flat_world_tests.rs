//! A recording opens with the kind of world it was made in.
use super::replay_packet_tests::record_and_open;
use crate::game::native_entity_refs::tests::with_client_game;

#[test]
#[ignore = "daily"]
fn a_recording_keeps_the_flat_worlds_horizon_and_sea_level() {
    with_client_game(|game| {
        game.init_remote_for_replay().unwrap();
        let level = horizon_core::LevelKey::parse("minecraft:overworld").unwrap();
        horizon_world::level::register_sea_level(level, -63);
        game.remote.as_mut().unwrap().flat = true;
        record_and_open(game, &[]);
        game.seek_studio_replay(0).unwrap();
        let sea_level = horizon_world::level::sea_level_of(level);
        horizon_world::level::remove_sea_level(level);
        assert!(game.remote.as_ref().unwrap().flat);
        assert_eq!(sea_level, -63);
    });
}
