//! A recording opens with the recording player's effects.
use super::replay_packet_tests::record_and_open;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_protocol::packets::play::{self, Clientbound as C};

#[test]
#[ignore = "daily"]
fn a_recording_opens_with_the_players_effects() {
    with_client_game(|game| {
        game.init_remote_for_replay().unwrap();
        game.remote.as_mut().unwrap().entity_id = 1;
        for (name, amplifier, duration, flags) in [("night_vision", 0, 900, 6), ("speed", 1, -1, 1)]
        {
            let effect = game.remote_effect_network_id(name).unwrap();
            game.handle_packet(C::UpdateMobEffect(play::UpdateMobEffect {
                id: 1,
                effect,
                amplifier,
                duration,
                flags,
            }))
            .unwrap();
        }
        record_and_open(game, &[]);
        game.seek_studio_replay(0).unwrap();
        let effects: Vec<_> = game.potions.effects.list.iter().collect();
        let shown: Vec<_> = effects
            .iter()
            .map(|e| {
                (
                    e.id,
                    e.amplifier,
                    e.duration,
                    e.ambient,
                    e.visible,
                    e.show_icon,
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("night_vision", 0, 900, false, true, true),
                ("speed", 1, -1, true, false, false)
            ]
        );
    });
}
