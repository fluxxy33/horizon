//! A recording opens in the recording player's game mode.
use super::replay_packet_tests::record_and_open;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_protocol::packets::play::{self, Clientbound as C};

#[test]
#[ignore = "daily"]
fn a_recording_opens_in_the_players_game_mode() {
    with_client_game(|game| {
        game.init_remote_for_replay().unwrap();
        // CHANGE_GAME_MODE.
        game.handle_packet(C::GameEvent(play::GameEvent {
            event: 3,
            param: 1.0,
        }))
        .unwrap();
        record_and_open(game, &[]);
        game.seek_studio_replay(0).unwrap();
        assert_eq!(game.mode, horizon_core::game_mode::GameMode::Creative);
    });
}
