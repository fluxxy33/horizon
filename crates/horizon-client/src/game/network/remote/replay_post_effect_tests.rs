//! A recording opens with the post effects the server put on screen.
use super::replay_packet_tests::record_and_open;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_protocol::packets::play::{self, Clientbound as C};

#[test]
#[ignore = "daily"]
fn a_recording_opens_with_the_servers_post_effects() {
    with_client_game(|game| {
        game.init_remote_for_replay().unwrap();
        let effects = vec!["minecraft:invert".to_owned()];
        game.handle_packet(C::PostEffects(play::PostEffects {
            effects: effects.clone(),
        }))
        .unwrap();
        record_and_open(game, &[]);
        game.seek_studio_replay(0).unwrap();
        assert_eq!(game.post_effects, effects);
    });
}
