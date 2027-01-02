//! A recording opens with what a server sends with a level.
use super::replay_packet_tests::record_and_open;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_protocol::packets::play::{self, Clientbound as C};

#[test]
#[ignore = "daily"]
fn a_recording_opens_with_the_levels_border_spawn_and_tick_rate() {
    with_client_game(|game| {
        game.init_remote_for_replay().unwrap();
        for packet in [
            C::InitializeBorder(play::InitializeBorder {
                center_x: 8.0,
                center_z: -8.0,
                old_size: 200.0,
                new_size: 50.0,
                lerp_time: 600,
                absolute_max_size: 29_999_984,
                warning_blocks: 9,
                warning_time: 40,
            }),
            C::SetDefaultSpawnPosition(play::SetDefaultSpawnPosition {
                pos: play::GlobalPos {
                    dimension: "minecraft:overworld".into(),
                    pos: [-3, 70, 5],
                },
                yaw: 0.0,
                pitch: 0.0,
            }),
            C::TickingState(play::TickingState {
                rate: 40.0,
                frozen: true,
            }),
        ] {
            game.handle_packet(packet).unwrap();
        }
        record_and_open(game, &[]);
        game.seek_studio_replay(0).unwrap();
        let border = &game.border;
        assert_eq!(border.center(), [8.0, -8.0]);
        assert_eq!((border.size(), border.target_size()), (200.0, 50.0));
        assert_eq!((border.warning_distance, border.warning_time), (9, 40));
        let spawn = game.spawn.unwrap();
        assert_eq!([spawn.x, spawn.y, spawn.z], [-2.5, 70.0, 5.5]);
        assert_eq!((game.clock.rate(), game.clock.frozen()), (40.0, true));
    });
}
