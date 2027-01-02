//! A recording opens with the recording player's item cooldowns.
use super::replay_packet_tests::record_and_open;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_protocol::packets::play::{self, Clientbound as C};

#[test]
#[ignore = "daily"]
fn a_recording_opens_with_the_items_still_cooling_down() {
    with_client_game(|game| {
        game.init_remote_for_replay().unwrap();
        game.handle_packet(C::Cooldown(play::Cooldown {
            group: "minecraft:ender_pearl".into(),
            duration: 20,
        }))
        .unwrap();
        for _ in 0..5 {
            game.cooldowns.tick();
        }
        record_and_open(game, &[]);
        game.seek_studio_replay(0).unwrap();
        let left: Vec<_> = game.cooldowns.remaining().collect();
        assert_eq!(left, [(&"minecraft:ender_pearl".into(), 15)]);
    });
}
