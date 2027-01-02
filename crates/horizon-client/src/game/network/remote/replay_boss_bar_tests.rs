//! A recording opens with the boss bars on screen.
use super::replay_packet_tests::record_and_open;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_protocol::packets::play::{self, Clientbound as C};

#[test]
#[ignore = "daily"]
fn a_recording_opens_with_the_boss_bars_on_screen() {
    use horizon_core::nbt::Tag;
    use play::{BossAction, BossEvent};
    with_client_game(|game| {
        game.init_remote_for_replay().unwrap();
        let add = |name: &str, color, fog| BossAction::Add {
            name: Tag::String(name.into()),
            progress: 1.0,
            color,
            overlay: 2,
            darken: false,
            music: false,
            fog,
        };
        let rename = BossAction::UpdateName {
            name: Tag::String("Round 2".into()),
        };
        for (id, action) in [
            (9, add("Round 1", 4, true)),
            (3, add("Wither", 5, false)),
            (9, BossAction::UpdateProgress { progress: 0.25 }),
            (9, rename),
        ] {
            let event = BossEvent { id, action };
            game.handle_packet(C::BossEvent(event)).unwrap();
        }
        record_and_open(game, &[]);
        game.seek_studio_replay(0).unwrap();
        let bars = game.boss_overlay.bars(u128::MAX);
        let shown: Vec<_> = bars
            .iter()
            .map(|b| (b.name.plain(), b.progress, b.color, b.overlay))
            .collect();
        assert_eq!(
            shown,
            [
                ("Round 2".to_owned(), 0.25, 4, 2),
                ("Wither".to_owned(), 1.0, 5, 2)
            ]
        );
        assert!(game.boss_overlay.should_create_world_fog());
    });
}
