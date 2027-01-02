//! A recording opens with the recording player's attributes.
use super::replay_packet_tests::record_and_open;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_protocol::packets::play::{self, Clientbound as C};

#[test]
#[ignore = "daily"]
fn a_recording_opens_with_the_players_own_attributes() {
    with_client_game(|game| {
        game.init_remote_for_replay().unwrap();
        let id = game.remote.as_ref().unwrap().entity_id;
        game.handle_packet(C::PlayerPosition(play::PlayerPosition {
            teleport: 0,
            position: [0.5, 64.0, 0.5],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: 0,
        }))
        .unwrap();
        let attribute = |name| game.motion.attributes.id(name).unwrap().registry_id();
        let set = |name, base| play::AttributeSnapshot {
            attribute: attribute(name),
            base,
            modifiers: Vec::new(),
        };
        let values = vec![
            set("minecraft:max_health", 40.0),
            set("minecraft:scale", 2.0),
        ];
        game.handle_packet(C::UpdateAttributes(play::UpdateAttributes { id, values }))
            .unwrap();
        record_and_open(game, &[]);
        game.seek_studio_replay(0).unwrap();
        let player = game.player.as_ref().unwrap();
        assert_eq!(player.attribute("minecraft:max_health").unwrap(), 40.0);
        assert_eq!(player.attribute("minecraft:scale").unwrap(), 2.0);
    });
}
