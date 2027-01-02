//! A recording opens with the maps the client holds.
use super::replay_packet_tests::record_and_open;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_protocol::packets::play::{self, Clientbound as C};

#[test]
#[ignore = "daily"]
fn a_recording_opens_with_the_maps_the_client_holds() {
    with_client_game(|game| {
        game.init_remote_for_replay().unwrap();
        let builtin = &game.remote.as_ref().unwrap().builtin;
        let kinds = builtin.get("minecraft:map_decoration_type").unwrap();
        let kind = kinds.id("minecraft:red_x").unwrap();
        game.handle_packet(C::MapItemData(play::MapItemData {
            map_id: 12,
            scale: 2,
            locked: true,
            decorations: Some(vec![play::MapDecoration {
                kind,
                x: -20,
                y: 30,
                rot: 8,
                name: None,
            }]),
            patch: Some(play::MapPatch {
                start_x: 126,
                start_y: 127,
                width: 2,
                height: 1,
                colors: vec![17, 34],
            }),
        }))
        .unwrap();
        record_and_open(game, &[]);
        game.seek_studio_replay(0).unwrap();
        let map = game.maps.data.get(12).expect("the map");
        let mut colors = vec![0; 128 * 128];
        colors[128 * 128 - 2..].copy_from_slice(&[17, 34]);
        assert_eq!(map.colors, colors);
        assert_eq!((map.scale, map.locked), (2, true));
        let [mark] = &map.decorations[..] else {
            panic!("{} marks", map.decorations.len());
        };
        assert_eq!(mark.sprite, "map/decorations/red_x");
        assert_eq!((mark.x, mark.y, mark.rot), (-20, 30, 8));
    });
}
