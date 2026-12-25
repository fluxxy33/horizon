use super::*;
use crate::buf::Codec;

/// `ClientboundTransferPacket` gained its properties map in 26.4: a 26.3 client gets the host
/// and port alone, and a 26.3 server's packet reads as one with no properties.
#[test]
fn a_transfer_has_properties_from_26_4_on() {
    use crate::packets::configuration::Transfer;
    let transfer = Transfer {
        host: "a.example".into(),
        port: 25566,
        properties: vec![("_id".into(), "x".into())],
    };
    let mut old = Writer::new();
    old.string("a.example");
    old.varint(25566);
    for (state, id, body) in [
        (
            State::Configuration,
            packet_ids::configuration::clientbound::TRANSFER,
            configuration::Clientbound::Transfer(transfer.clone()).encode(),
        ),
        (
            State::Play,
            packet_ids::play::clientbound::TRANSFER,
            play::Clientbound::Transfer(transfer.clone()).encode(),
        ),
    ] {
        let older = ServerVersion::V26_3.clientbound_id_down(state, id).unwrap();
        let s = ClientSession::new(ServerVersion::V26_3);
        s.writing.store(to_u8(state), Ordering::Release);
        let sent = s.clientbound(&body).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        assert_eq!(r.varint().unwrap(), older);
        assert_eq!(r.rest(), old.data);

        let session = crate::adapter::session::Session::new(ServerVersion::V26_3);
        let (up, payload) = crate::adapter::translate::clientbound(&session, state, id, &old.data)
            .unwrap()
            .unwrap();
        assert_eq!(up, id);
        let payload = payload.expect("rewritten");
        let mut r = Reader::new(&payload);
        assert_eq!(r.string(32767).unwrap(), "a.example");
        assert_eq!(r.varint().unwrap(), 25566);
        assert_eq!(r.rest(), [0]);
    }
}

#[test]
fn registry_entry_text_takes_the_1_21_4_compound_form() {
    use horizon_core::nbt::Tag;
    let styled = Tag::compound([
        ("text", Tag::String("x".into())),
        (
            "click_event",
            Tag::compound([
                ("action", Tag::String("run_command".into())),
                ("command", Tag::String("/a".into())),
            ]),
        ),
    ]);
    let send = |version: ServerVersion, packet: configuration::RegistryData| {
        let s = ClientSession::new(version);
        s.writing
            .store(to_u8(State::Configuration), Ordering::Release);
        let body = configuration::Clientbound::RegistryData(packet).encode();
        let out = s.clientbound(&body).unwrap().unwrap();
        let mut r = Reader::new(&out);
        r.varint().unwrap();
        configuration::RegistryData::read(&mut r).unwrap()
    };
    // 1.21.4 spells the event `clickEvent` with a `value`; the text stays a compound.
    let is_json_click = |value: &Tag| {
        matches!(value, Tag::Compound(_))
            && value.get("clickEvent").is_some()
            && value.get("click_event").is_none()
    };
    // trim_material: description takes 1.21.4's event spelling, stays for 1.21.5.
    let trim = |description: Tag| configuration::RegistryData {
        registry: "minecraft:trim_material".into(),
        entries: vec![configuration::RegistryEntry {
            data: Some(Tag::compound([("description", description)])),
            id: "minecraft:iron".into(),
        }],
    };
    let down = send(ServerVersion::V1_21_4, trim(styled.clone()));
    assert!(is_json_click(
        down.entries[0]
            .data
            .as_ref()
            .unwrap()
            .get("description")
            .unwrap()
    ));
    let stays = send(ServerVersion::V1_21_5, trim(styled.clone()));
    assert_eq!(
        stays.entries[0].data.as_ref().unwrap().get("description"),
        Some(&styled)
    );
    // painting_variant: title and author both convert.
    let painting = configuration::RegistryData {
        registry: "minecraft:painting_variant".into(),
        entries: vec![configuration::RegistryEntry {
            data: Some(Tag::compound([
                ("title", styled.clone()),
                ("author", styled.clone()),
            ])),
            id: "minecraft:kebab".into(),
        }],
    };
    let down = send(ServerVersion::V1_21_4, painting);
    let data = down.entries[0].data.as_ref().unwrap();
    assert!(is_json_click(data.get("title").unwrap()));
    assert!(is_json_click(data.get("author").unwrap()));
    // chat_type: both decoration styles convert.
    let deco = Tag::compound([("style", styled.clone())]);
    let chat_type = configuration::RegistryData {
        registry: "minecraft:chat_type".into(),
        entries: vec![configuration::RegistryEntry {
            data: Some(Tag::compound([("chat", deco.clone()), ("narration", deco)])),
            id: "minecraft:chat".into(),
        }],
    };
    let down = send(ServerVersion::V1_21_4, chat_type);
    let data = down.entries[0].data.as_ref().unwrap();
    assert!(is_json_click(
        data.get("chat").unwrap().get("style").unwrap()
    ));
    assert!(is_json_click(
        data.get("narration").unwrap().get("style").unwrap()
    ));
}

#[test]
fn a_1_20_2_set_jigsaw_block_gains_its_priorities() {
    use packet_ids::play::serverbound as sb;
    let s = ClientSession::new(ServerVersion::V1_20_2);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let old_id = (0..512)
        .find(|&id| {
            ServerVersion::V1_20_2.serverbound_id_up(State::Play, id) == Some(sb::SET_JIGSAW_BLOCK)
        })
        .unwrap();
    let mut w = Writer::new();
    w.i64(123456789);
    for name in [
        "minecraft:jigsaw",
        "minecraft:target",
        "minecraft:pool",
        "minecraft:air",
        "aligned",
    ] {
        w.string(name);
    }
    let (id, body) = s.serverbound(old_id, w.data.clone()).unwrap().unwrap();
    assert_eq!(id, sb::SET_JIGSAW_BLOCK);
    let p = play::SetJigsawBlock::read(&mut Reader::new(&body)).unwrap();
    assert_eq!(p.name, "minecraft:jigsaw");
    assert_eq!(p.joint, "aligned");
    assert_eq!((p.selection_priority, p.placement_priority), (0, 0));
    // Down again through the existing arm: the original legacy bytes.
    let legacy_session = crate::adapter::session::Session::new(ServerVersion::V1_20_2);
    let (_, back) = crate::adapter::translate::serverbound(
        &legacy_session,
        State::Play,
        sb::SET_JIGSAW_BLOCK,
        &body,
    )
    .unwrap()
    .unwrap();
    assert_eq!(back, w.data);
}

#[test]
fn a_minecarts_display_block_takes_the_clients_state_id() {
    use crate::entity_data::{Value, serializer};
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 42,
        uuid: 7,
        kind: crate::adapter::pinned_ids::entity_type::MINECART,
        position: [0.0; 3],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    });
    s.clientbound(&add.encode()).unwrap();
    let packet = play::Clientbound::SetEntityData(play::SetEntityData {
        id: 42,
        values: vec![(11, serializer::OPTIONAL_BLOCK_STATE, Value::Id(100))],
    });
    let sent = s.clientbound(&packet.encode()).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let out = play::SetEntityData::read(&mut r).unwrap();
    assert!(
        out.values.contains(&(8, serializer::INT, Value::Int(97))),
        "{:?}",
        out.values
    );
    assert!(
        out.values
            .contains(&(10, serializer::BOOLEAN, Value::Bool(true)))
    );
}

#[test]
fn a_cow_variant_id_is_the_identity_until_a_map_exists_then_renumbered() {
    use std::sync::Arc;
    let ids = ServerVersion::V1_21_4.ids().unwrap();
    let mut value = Value::Id(5);
    assert!(entity_value(ids, serializer::COW_VARIANT, &mut value));
    assert_eq!(value, Value::Id(5), "no map: the server's order stands");
    struct Cows;
    impl ids::SyncedIds for Cows {
        fn down(&self, registry: &str, id: i32) -> Option<i32> {
            match (registry, id) {
                ("minecraft:cow_variant", 5) => Some(7),
                _ => Some(id),
            }
        }
        fn up(&self, _registry: &str, id: i32) -> i32 {
            id
        }
    }
    let synced: Arc<dyn ids::SyncedIds> = Arc::new(Cows);
    let mut value = Value::Id(5);
    {
        let _writing = ids::synced(synced);
        assert!(entity_value(ids, serializer::COW_VARIANT, &mut value));
    }
    assert_eq!(value, Value::Id(7));
}

#[test]
fn a_1_21_1_container_close_window_id_200_reaches_the_pinned_server() {
    use packet_ids::play::serverbound as sb;
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let old_id = (0..512)
        .find(|&id| {
            ServerVersion::V1_21_1.serverbound_id_up(State::Play, id) == Some(sb::CONTAINER_CLOSE)
        })
        .unwrap();
    let (id, body) = s.serverbound(old_id, vec![200]).unwrap().unwrap();
    assert_eq!(id, sb::CONTAINER_CLOSE);
    assert_eq!(body, vec![0xc8, 0x01]);
}

#[test]
fn a_1_20_2_resource_pack_answer_gains_the_legacy_pack_id() {
    use packet_ids::{configuration::serverbound as cfg_sb, play::serverbound as sb};
    let find = |state, pinned| {
        (0..512)
            .find(|&id| ServerVersion::V1_20_2.serverbound_id_up(state, id) == Some(pinned))
            .unwrap()
    };
    for (state, pinned) in [
        (State::Configuration, cfg_sb::RESOURCE_PACK),
        (State::Play, sb::RESOURCE_PACK),
    ] {
        let s = ClientSession::new(ServerVersion::V1_20_2);
        s.reading.store(to_u8(state), Ordering::Release);
        let (id, body) = s
            .serverbound(find(state, pinned), vec![3])
            .unwrap()
            .unwrap();
        assert_eq!(id, pinned, "{state:?}");
        let p = crate::packets::configuration::ResourcePackResponse::read(&mut Reader::new(&body))
            .unwrap();
        assert_eq!((p.id, p.action), (0, 3), "{state:?}");
        assert!(
            s.serverbound(find(state, pinned), vec![9]).is_err(),
            "an action a 1.20.2 client cannot send refuses: {state:?}"
        );
    }
}

#[test]
fn a_1_20_3_container_button_click_ids_widen_to_varints() {
    use packet_ids::play::serverbound as sb;
    let s = ClientSession::new(ServerVersion::V1_20_3);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let old_id = (0..512)
        .find(|&id| {
            ServerVersion::V1_20_3.serverbound_id_up(State::Play, id)
                == Some(sb::CONTAINER_BUTTON_CLICK)
        })
        .unwrap();
    // Container byte 0xC8 is i8 -56, button 100: as VarInts the first id would
    // swallow the second byte as a continuation.
    let (id, body) = s.serverbound(old_id, vec![0xc8, 100]).unwrap().unwrap();
    assert_eq!(id, sb::CONTAINER_BUTTON_CLICK);
    let p = play::ContainerButtonClick::read(&mut Reader::new(&body)).unwrap();
    assert_eq!((p.container, p.button), (-56, 100));
    assert!(s.serverbound(old_id, vec![1, 2, 3]).is_err());
}
#[test]
fn an_older_clients_sign_update_reaches_26_3_with_the_side_after_the_lines() {
    let mut w = Writer::new();
    w.i64(0x1234);
    w.bool(false); // back side
    for line in ["a", "bb", "", "dddd"] {
        w.string(line);
    }
    let up = sign_update_up(&w.data).unwrap();
    let mut r = Reader::new(&up);
    assert_eq!(r.i64().unwrap(), 0x1234);
    for line in ["a", "bb", "", "dddd"] {
        assert_eq!(r.string(384).unwrap(), line);
    }
    assert_eq!(r.varint().unwrap(), 0);
    assert!(r.rest().is_empty());
    let packet = play::Serverbound::decode(packet_ids::play::serverbound::SIGN_UPDATE, &up);
    assert!(packet.is_ok(), "{packet:?}");
}

#[test]
fn a_1_21_4_clients_sign_update_goes_through_the_session_into_26_3s_layout() {
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let old_id = ServerVersion::V1_21_4
        .serverbound_id(State::Play, packet_ids::play::serverbound::SIGN_UPDATE)
        .unwrap();
    let mut w = Writer::new();
    w.i64(0x1234);
    w.bool(false); // back side
    for line in ["a", "bb", "", "dddd"] {
        w.string(line);
    }
    let (id, payload) = s.serverbound(old_id, w.data.clone()).unwrap().unwrap();
    assert_eq!(id, packet_ids::play::serverbound::SIGN_UPDATE);
    let play::Serverbound::SignUpdate(sign) = play::Serverbound::decode(id, &payload).unwrap()
    else {
        panic!("not a sign_update");
    };
    assert_eq!(sign.lines, ["a", "bb", "", "dddd"].map(String::from));
    assert!(!sign.front);
    // 26.3 refuses bytes after the lines, so the session refuses them too.
    w.data.push(0);
    assert!(s.serverbound(old_id, w.data).is_err());
}

/// `ClientboundExplodePacket` through 26.3: centre, radius, block count, then the optional knockback, which
/// 26.4 sends ahead as `add_entity_motion`.
#[test]
fn an_older_client_is_pushed_by_the_explosion() {
    use packet_ids::play::clientbound as cb;
    for version in [ServerVersion::V26_3, ServerVersion::V26_2] {
        let s = ClientSession::in_play(version);
        let push = [0.25, 1.5, -2.0];
        let motion = play::Clientbound::AddEntityMotion(play::AddEntityMotion {
            id: 1,
            impulse: push,
        });
        s.player.store(1, Ordering::Release);
        assert_eq!(s.clientbound(&motion.encode()).unwrap(), None);
        let blast = play::Clientbound::Explode(play::Explode {
            center: [1.0, 2.0, 3.0],
            radius: 4.0,
            block_count: 5,
            particle: Some(crate::entity_data::Particle {
                id: crate::adapter::pinned_ids::particle_type::EXPLOSION,
                data: None,
            }),
            sound: None,
            block_particles: Vec::new(),
        });
        let knockback = |body: Vec<u8>| {
            let mut r = Reader::new(&body);
            assert_eq!(
                r.varint().unwrap(),
                version
                    .clientbound_id_down(State::Play, cb::EXPLODE)
                    .unwrap()
            );
            r.bytes(32).unwrap();
            r.bool()
                .unwrap()
                .then(|| [(); 3].map(|()| r.f64().unwrap()))
        };
        let sent = s.clientbound(&blast.encode()).unwrap().unwrap();
        // `add_entity_motion` carries its vector as an LpVec3, which rounds it.
        let got = knockback(sent).expect("no knockback");
        assert!(
            got.iter().zip(push).all(|(a, b)| (a - b).abs() < 1e-3),
            "{version:?}: {got:?}"
        );
        // The next blast doesn't push again.
        let sent = s.clientbound(&blast.encode()).unwrap().unwrap();
        assert_eq!(knockback(sent), None, "{version:?}");
    }
}

/// A push that no explosion follows goes on as `set_entity_motion`, ahead of what came instead,
/// and no later explosion takes it.
#[test]
fn a_push_without_its_explosion_goes_out_as_motion() {
    use packet_ids::play::clientbound as cb;
    let s = ClientSession::in_play(ServerVersion::V26_3);
    s.player.store(1, Ordering::Release);
    assert_eq!(
        s.clientbound_all(&push(1, 0.5)).unwrap(),
        Vec::<Vec<u8>>::new()
    );
    let other = play::Clientbound::SetHeldSlot(play::SetHeldSlot { slot: 3 }).encode();
    let sent = s.clientbound_all(&other).unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(motion_of(&sent[0]), (1, 0.5));
    assert_eq!(packet_of(&sent[1]), id_26_3(cb::SET_HELD_SLOT));
    let sent = s.clientbound_all(&blast()).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(blast_push(&sent[0]), None);
}

/// Neither of two pushes is lost: the first goes on as motion, the explosion takes the second.
/// Another entity's is never held.
#[test]
fn a_second_push_does_not_overwrite_the_first() {
    let s = ClientSession::in_play(ServerVersion::V26_3);
    s.player.store(1, Ordering::Release);
    assert_eq!(
        s.clientbound_all(&push(1, 0.5)).unwrap(),
        Vec::<Vec<u8>>::new()
    );
    let sent = s.clientbound_all(&push(1, 1.5)).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(motion_of(&sent[0]), (1, 0.5));
    let sent = s.clientbound_all(&blast()).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(blast_push(&sent[0]), Some(1.5));
    let sent = s.clientbound_all(&push(9, 2.0)).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(motion_of(&sent[0]), (9, 2.0));
}

fn push(id: i32, y: f64) -> Vec<u8> {
    play::Clientbound::AddEntityMotion(play::AddEntityMotion {
        id,
        impulse: [0.0, y, 0.0],
    })
    .encode()
}

fn blast() -> Vec<u8> {
    play::Clientbound::Explode(play::Explode {
        center: [1.0, 2.0, 3.0],
        radius: 4.0,
        block_count: 5,
        particle: Some(crate::entity_data::Particle {
            id: crate::adapter::pinned_ids::particle_type::EXPLOSION,
            data: None,
        }),
        sound: None,
        block_particles: Vec::new(),
    })
    .encode()
}

fn packet_of(body: &[u8]) -> i32 {
    Reader::new(body).varint().unwrap()
}

fn id_26_3(id: i32) -> i32 {
    ServerVersion::V26_3
        .clientbound_id_down(State::Play, id)
        .unwrap()
}

/// A 26.3 client's `set_entity_motion`: the entity and its upward speed, to the LpVec3's rounding.
fn motion_of(body: &[u8]) -> (i32, f64) {
    let mut r = Reader::new(body);
    let id = r.varint().unwrap();
    assert_eq!(
        id,
        id_26_3(packet_ids::play::clientbound::SET_ENTITY_MOTION)
    );
    let m = play::SetEntityMotion::read(&mut r).unwrap();
    (m.id, (m.velocity[1] * 100.0).round() / 100.0)
}

fn blast_push(body: &[u8]) -> Option<f64> {
    let mut r = Reader::new(body);
    let id = r.varint().unwrap();
    assert_eq!(id, id_26_3(packet_ids::play::clientbound::EXPLODE));
    r.bytes(32).unwrap();
    r.bool().unwrap().then(|| {
        let v = [(); 3].map(|()| r.f64().unwrap());
        (v[1] * 100.0).round() / 100.0
    })
}

/// ServerboundSignUpdatePacket is the position, the four lines and the side in 26.3 and 26.4 alike, at id 62
/// of both packets reports (#27941).
#[test]
fn a_26_3_clients_sign_update_reaches_the_server_as_sent() {
    let s = ClientSession::in_play(ServerVersion::V26_3);
    for (side, front) in [(0, false), (1, true)] {
        let mut w = Writer::new();
        w.i64(0x1234);
        for line in ["a", "bb", "", "dddd"] {
            w.string(line);
        }
        w.varint(side);
        let (id, payload) = s.serverbound(62, w.data).unwrap().unwrap();
        let play::Serverbound::SignUpdate(sign) = play::Serverbound::decode(id, &payload).unwrap()
        else {
            panic!("not a sign_update");
        };
        assert_eq!(sign.lines, ["a", "bb", "", "dddd"].map(String::from));
        assert_eq!(sign.front, front);
    }
}

/// 26.3's `spectator_action` is its id 63, which 26.2 has as `swing`: neither a click on an entity (its
/// network id plus one) nor one on nothing (0) is read as an arm swing.
#[test]
fn a_26_3_client_spectating_an_entity_is_not_read_as_a_swing() {
    let s = ClientSession::in_play(ServerVersion::V26_3);
    for (payload, target) in [(vec![8], Some(7)), (vec![0], None)] {
        let (id, payload) = s.serverbound(63, payload).unwrap().unwrap();
        let play::Serverbound::SpectatorAction(action) =
            play::Serverbound::decode(id, &payload).unwrap()
        else {
            panic!("not a spectator_action");
        };
        assert_eq!(action.target, target);
    }
}

/// Every server-only/data-pack resource command argument rewrites to a server-completed string
/// for clients through 26.3, while built-in/synced arguments stay intact.
#[test]
fn server_only_command_registries_rewrite_to_strings_for_older_clients() {
    let resource_id = play::ARGUMENT_TYPES
        .iter()
        .position(|&n| n == "minecraft:resource")
        .unwrap() as i32;
    let resource_or_tag_id = play::ARGUMENT_TYPES
        .iter()
        .position(|&n| n == "minecraft:resource_or_tag")
        .unwrap() as i32;
    let str_bytes = |s: &str| {
        let mut w = Writer::new();
        w.string(s);
        w.data
    };
    // (parser, registry, has_child, expected fallback parser or None when kept native)
    let cases = [
        (
            resource_id,
            "minecraft:advancement",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:advancement",
            true,
            Some("minecraft:resource_location"),
        ),
        (
            resource_id,
            "minecraft:recipe",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:loot_table",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:predicate",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:item_modifier",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_or_tag_id,
            "minecraft:worldgen/structure",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_or_tag_id,
            "minecraft:worldgen/structure",
            true,
            Some("minecraft:function"),
        ),
        (
            resource_id,
            "minecraft:worldgen/template_pool",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:worldgen/feature",
            false,
            Some("minecraft:greedy_string"),
        ),
        (
            resource_id,
            "minecraft:dispense_behavior",
            false,
            Some("minecraft:greedy_string"),
        ),
        (resource_or_tag_id, "minecraft:mob_effect", false, None),
        (resource_or_tag_id, "minecraft:worldgen/biome", false, None),
    ];
    let child_idx = (cases.len() + 1) as i32;
    let mut nodes = vec![play::CommandNode {
        kind: 0,
        executable: false,
        restricted: false,
        children: (1..=cases.len() as i32).collect(),
        redirect: None,
        name: String::new(),
        parser: None,
        suggestions: None,
    }];
    for (i, &(parser, registry, has_child, _)) in cases.iter().enumerate() {
        nodes.push(play::CommandNode {
            kind: 2,
            executable: !has_child,
            restricted: false,
            children: if has_child {
                vec![child_idx]
            } else {
                Vec::new()
            },
            redirect: None,
            name: format!("arg{i}"),
            parser: Some((parser, str_bytes(registry))),
            suggestions: None,
        });
    }
    nodes.push(play::CommandNode {
        kind: 1,
        executable: true,
        restricted: false,
        children: Vec::new(),
        redirect: None,
        name: "criterion".into(),
        parser: None,
        suggestions: None,
    });
    let mut w = Writer::new();
    play::Commands::write(&play::Commands { nodes, root: 0 }, &mut w);
    for version in [
        ServerVersion::V26_3,
        ServerVersion::V26_2,
        ServerVersion::V1_21_11,
        ServerVersion::V1_20_6,
    ] {
        let s = ClientSession::new(version);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        let out = s
            .clientbound(&body(packet_ids::play::clientbound::COMMANDS, &w.data))
            .unwrap()
            .expect("commands rewritten");
        let mut r = Reader::new(&out);
        r.varint().unwrap();
        let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
        let decoded = play::Commands::read(&mut r).unwrap();
        assert_eq!(r.remaining(), 0, "{}", version.name());
        for (i, &(_, registry, has_child, expected)) in cases.iter().enumerate() {
            let node = &decoded.nodes[i + 1];
            if let Some(expected_parser) = expected {
                assert_eq!(
                    node.suggestions,
                    Some(play::NodeSuggestions::ask_server()),
                    "{} {registry} (child={has_child})",
                    version.name()
                );
                let (parser, props) = node.parser.as_ref().unwrap();
                assert_eq!(
                    play::ARGUMENT_TYPES[*parser as usize],
                    expected_parser,
                    "{} {registry} (child={has_child})",
                    version.name()
                );
                if has_child {
                    assert!(
                        props.is_empty(),
                        "{} {registry} fallback should carry no properties",
                        version.name()
                    );
                }
            } else {
                assert!(
                    node.suggestions.is_none(),
                    "{} {registry} should stay native",
                    version.name()
                );
            }
        }
    }
}

/// Every older client (26.3 down to 1.20.6) reads a 26.4 chunk with two biomes per section,
/// a renumbered block state, light masks, and a chunk-biome update without double conversion or
/// bypassing block-state/light translation.
#[test]
fn every_older_client_reads_a_26_4_chunk_and_biome_update_once() {
    use crate::chunk::{self, Paletted, Section, Strategy};
    let values: Vec<i32> = (0..chunk::BLOCKS)
        .map(|i| if (i >> 6) & 1 == 0 { 1 } else { 2 })
        .collect();
    let pinned_chest = 5543;
    let sections = vec![Section {
        non_empty: 4096,
        fluids: 0,
        states: Paletted::from_values(&vec![pinned_chest; chunk::BLOCKS], Strategy::Blocks, 16),
        biomes: Paletted::from_values(&values, Strategy::BlockBiomes, 7),
    }];
    let column = chunk::ChunkData {
        heightmaps: vec![(1, vec![0x0101; 37])],
        buffer: chunk::ChunkData::from_sections(&sections),
        block_entities: Vec::new(),
    };
    let mut w = Writer::new();
    w.i32(3);
    w.i32(-7);
    chunk::ChunkData::write(&column, &mut w);
    (0..4).for_each(|_| w.varint(0));
    let none: Vec<Vec<u8>> = Vec::new();
    chunk::Layers::write(&none, &mut w);
    chunk::Layers::write(&none, &mut w);

    let mut bw = Writer::new();
    let biome_pkt = play::ChunksBiomes {
        chunks: vec![play::ChunkBiomeData::from_biomes(
            [3, -7],
            &[Paletted::from_values(&values, Strategy::BlockBiomes, 7)],
        )],
    };
    play::ChunksBiomes::write(&biome_pkt, &mut bw);

    for version in [
        ServerVersion::V26_3,
        ServerVersion::V26_2,
        ServerVersion::V26_1,
        ServerVersion::V1_21_11,
        ServerVersion::V1_21_8,
        ServerVersion::V1_21_4,
        ServerVersion::V1_21_1,
        ServerVersion::V1_20_6,
    ] {
        let ids = version.ids().unwrap();
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);

        let id = packet_ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
        let sent = s
            .clientbound(&body(id, &w.data))
            .unwrap_or_else(|e| panic!("{}: {e}", version.name()))
            .expect("chunk packet");
        let mut r = Reader::new(&sent);
        assert_eq!(
            r.varint().unwrap(),
            version.clientbound_id_down(State::Play, id).unwrap()
        );
        assert_eq!((r.i32().unwrap(), r.i32().unwrap()), (3, -7));
        if version.at_most(ServerVersion::V1_21_4) {
            // 1.21.4 and older use NBT heightmaps.
            let _ = r.nbt().unwrap();
        } else {
            chunk::Heightmaps::read(&mut r).unwrap();
        }
        let buf = r.byte_array(r.remaining()).unwrap();
        let mut sr = Reader::new(&buf);
        assert_eq!(sr.i16().unwrap(), 4096);
        if !version.at_most(ServerVersion::V1_21_11) {
            assert_eq!(sr.i16().unwrap(), 0); // fluid count
        }
        let block_bits = if version.at_most(ServerVersion::V1_21_4) {
            ids.state_bits().0
        } else {
            0
        };
        let blocks = if version.at_most(ServerVersion::V1_21_4) {
            Paletted::read_prefixed(&mut sr, Strategy::Blocks, block_bits).unwrap()
        } else {
            Paletted::read(&mut sr, Strategy::Blocks, 0).unwrap()
        };
        let biomes = if version.at_most(ServerVersion::V1_21_4) {
            Paletted::read_prefixed(&mut sr, Strategy::Biomes, 0).unwrap()
        } else {
            Paletted::read(&mut sr, Strategy::Biomes, 0).unwrap()
        };
        assert_eq!(sr.remaining(), 0, "{}", version.name());
        let want_state = ids.block_state.down(pinned_chest).unwrap();
        assert_eq!(blocks.palette, vec![want_state], "{}", version.name());
        assert_eq!(biomes.bits, 1, "{}", version.name());
        assert_eq!(biomes.palette, vec![1, 2], "{}", version.name());
        assert_eq!(biomes.data.len(), 1, "{}", version.name());
        // Block entities count (0), then light data: 26.3 keeps byte arrays; <=26.2 uses long arrays.
        assert_eq!(r.varint().unwrap(), 0, "{}", version.name());
        for _ in 0..4 {
            assert_eq!(r.varint().unwrap(), 0, "{}", version.name());
        }
        assert_eq!(r.varint().unwrap(), 0, "{}", version.name());
        assert_eq!(r.varint().unwrap(), 0, "{}", version.name());
        assert_eq!(r.remaining(), 0, "{}", version.name());

        // Also verify CHUNKS_BIOMES is converted exactly once.
        let bid = packet_ids::play::clientbound::CHUNKS_BIOMES;
        let bsent = s
            .clientbound(&body(bid, &bw.data))
            .unwrap_or_else(|e| panic!("chunks_biomes {}: {e}", version.name()))
            .expect("chunks_biomes packet");
        let mut br = Reader::new(&bsent);
        assert_eq!(
            br.varint().unwrap(),
            version.clientbound_id_down(State::Play, bid).unwrap()
        );
        assert_eq!(br.varint().unwrap(), 1, "{}", version.name());
        let _pos = br.i64().unwrap();
        let bbuf = br.byte_array(br.remaining()).unwrap();
        let mut bsr = Reader::new(&bbuf);
        let bb = if version.at_most(ServerVersion::V1_21_4) {
            Paletted::read_prefixed(&mut bsr, Strategy::Biomes, 0).unwrap()
        } else {
            Paletted::read(&mut bsr, Strategy::Biomes, 0).unwrap()
        };
        assert_eq!(bsr.remaining(), 0, "{}", version.name());
        assert_eq!(bb.palette, vec![1, 2], "{}", version.name());
        assert_eq!(bb.data.len(), 1, "{}", version.name());
        assert_eq!(br.remaining(), 0, "{}", version.name());
    }
}

fn body(id: i32, payload: &[u8]) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(id);
    w.bytes(payload);
    w.data
}

fn in_play() -> ClientSession {
    let s = ClientSession::new(ServerVersion::V26_2);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    s
}

// Expected ids are read off the 26.2 and 26.4 packets and registries reports by hand, not from the
// generated tables.

/// 1.21.4 has no item 26.3 added (pinned 84 is one with a stand-in): update_recipes names only items
/// it has. Expected bytes by hand from 1.21.4's ClientboundUpdateRecipesPacket (a map of item lists, then
/// stonecutter entries of a HolderSet and a SlotDisplay).
#[test]
fn update_recipes_names_the_items_of_a_1_21_4_client() {
    use crate::packets::recipes::{HolderSet, SlotDisplay};
    let mut w = Writer::new();
    w.varint(1);
    w.string("minecraft:furnace_input");
    w.varint(2);
    w.varint(1035); // diamond; 836 in 1.21.4
    w.varint(84); // 1.21.4 lacks it
    w.varint(4);
    HolderSet::Items(vec![1035, 84]).write(&mut w);
    SlotDisplay::ItemStack(crate::item::Stack::new(1035, 2)).write(&mut w);
    HolderSet::Tag("minecraft:planks".into()).write(&mut w);
    SlotDisplay::Item(84).write(&mut w);
    HolderSet::Items(vec![84]).write(&mut w); // nothing left to input
    SlotDisplay::Item(1035).write(&mut w);
    // a result the client has no item for: kept, shown empty, so the positions stay aligned
    HolderSet::Items(vec![1035]).write(&mut w);
    SlotDisplay::Item(5000).write(&mut w);
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let id = packet_ids::play::clientbound::UPDATE_RECIPES;
    let sent = s.clientbound(&body(id, &w.data)).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let mut expected = vec![1, 23];
    expected.extend(b"minecraft:furnace_input");
    expected.extend([1, 0xc4, 0x06]);
    expected.push(3); // stonecutter recipes (the input-less one is not sent)
    expected.extend([2, 0xc4, 0x06]); // input: the diamond
    expected.extend([3, 2, 0xc4, 0x06, 0, 0]); // item_stack display (1.21.4's type 3): two diamonds
    expected.push(0);
    expected.push(16);
    expected.extend(b"minecraft:planks");
    expected.extend([2, 38]); // item display (1.21.4's type 2): pinned 84's stand-in
    expected.extend([2, 0xc4, 0x06]); // input: the diamond again
    expected.push(0); // empty display: its result has no item here
    assert_eq!(r.rest(), &expected[..]);
}

/// A recipe book entry written for a client: the stonecutter recipe `input` -> `result` (pinned item ids),
/// no group, no requirements, and the flags `0`.
fn book_add(entries: &[(i32, i32, i32)]) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(entries.len() as i32);
    for &(id, input, result) in entries {
        w.varint(id);
        w.varint(3);
        w.varint(4);
        w.varint(input);
        w.varint(4);
        w.varint(result);
        w.varint(0);
        w.varint(0);
        w.varint(0);
        w.bool(false);
        w.i8(0);
    }
    w.bool(false);
    w.data
}

/// `book_add`'s one stonecutter entry (id 1, planks to planks) with the requirements `requirements` writes
/// (the list's length first).
fn book_add_with(requirements: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    w.varint(1);
    w.varint(1);
    w.varint(3);
    w.varint(4);
    w.varint(75);
    w.varint(4);
    w.varint(75);
    w.varint(0);
    w.varint(0);
    w.varint(0);
    w.bool(true);
    requirements(&mut w);
    w.i8(0);
    w.bool(false);
    w.data
}

/// The same entry with requirements that are lists of items.
fn book_add_requirements(requirements: &[&[i32]]) -> Vec<u8> {
    book_add_with(|w| {
        w.varint(requirements.len() as i32);
        for items in requirements {
            w.varint(items.len() as i32 + 1);
            items.iter().for_each(|&i| w.varint(i));
        }
    })
}

fn book_down(version: ServerVersion, payload: &[u8]) -> Option<Vec<u8>> {
    match down(
        version,
        version.ids().unwrap(),
        State::Play,
        packet_ids::play::clientbound::RECIPE_BOOK_ADD,
        payload,
        7,
    )
    .unwrap()
    {
        Sent::Rewritten(b) => Some(b),
        Sent::Dropped => None,
        Sent::AsIs => panic!("untouched"),
    }
}

/// 1.21.8 (item display type 2): the recipe showing cinnabar (pinned 52, no counterpart and no stand-in) is
/// left out and the count follows; the planks recipe keeps its own number (pinned 75, 36 there).
#[test]
fn a_recipe_with_an_item_1_21_8_lacks_is_left_out_of_the_book() {
    let sent = book_down(ServerVersion::V1_21_8, &book_add(&[(1, 1, 52), (2, 1, 75)])).unwrap();
    // one entry: id 2, stonecutter, item 1, item 36, no group, category 0, no requirements, flags 0, no replace
    assert_eq!(sent, [1, 2, 3, 2, 1, 2, 36, 0, 0, 0, 0, 0, 0]);
    // Only entries with a missing item and no replacement: nothing to send.
    assert_eq!(
        book_down(ServerVersion::V1_21_8, &book_add(&[(1, 52, 1)])),
        None
    );
}

/// An ingredient of the "craftable" filter whose items the client all lacks (pinned 52, cinnabar) would be
/// written as an empty list, and 1.21.2 / 1.21.3 crash on it (tested on 1.21.8's ids): the entry is left out. One with an item left
/// keeps only that item.
#[test]
fn an_entry_with_an_ingredient_no_item_of_which_the_client_has_is_left_out() {
    let version = ServerVersion::V1_21_8;
    assert_eq!(
        book_down(version, &book_add_requirements(&[&[75], &[52]])),
        None
    );
    let sent = book_down(version, &book_add_requirements(&[&[52, 75]])).unwrap();
    // ... has requirements (1), one ingredient (1) of one item (2), its id, flags 0, no replace (0)
    let tail = &sent[sent.len() - 6..];
    assert_eq!(tail, [1, 1, 2, 36, 0, 0], "{sent:?}");
}

/// An explicit "craftable" ingredient names only the items the client has as they are. A stand-in (pinned
/// poplar planks, 84, shown as birch planks) would let the client count birch planks the server's recipe does
/// not take, and show the recipe as craftable.
#[test]
fn a_recipe_book_ingredient_names_no_stand_in() {
    let sent = book_down(ServerVersion::V1_21_8, &book_add_requirements(&[&[75, 84]])).unwrap();
    // ... has requirements (1), one ingredient (1) of one item (2), planks (36), flags 0, no replace (0)
    let tail = &sent[sent.len() - 6..];
    assert_eq!(tail, [1, 1, 2, 36, 0, 0], "{sent:?}");
}

/// 1.21.8 is shown pinned oak planks (75) as themselves and poplar planks (84) as a stand-in; the pinned
/// version is shown every item as itself.
#[test]
fn an_older_client_is_shown_an_item_as_itself_or_not() {
    assert!(ServerVersion::V1_21_8.shows_item(75));
    assert!(!ServerVersion::V1_21_8.shows_item(84));
    assert!(ServerVersion::Current.shows_item(84));
}

/// A 26.4 client names a game rule by identifier and its core pack as "26.4"; the pinned 26.4.1 reads the rule
/// by registry id (an unknown rule behind the escape id 59) and the pack as "26.4.1". Bytes built by hand.
#[test]
fn a_26_4_client_sends_the_rule_by_identifier_and_its_core_pack_by_its_release() {
    let s = ClientSession::new(ServerVersion::V26_4);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let sent = b"\x02\x18minecraft:keep_inventory\x04true\x0amymod:rule\x011".to_vec();
    let (id, body) = s
        .serverbound(packet_ids::play::serverbound::SET_GAME_RULE, sent)
        .unwrap()
        .unwrap();
    assert_eq!(id, packet_ids::play::serverbound::SET_GAME_RULE);
    assert_eq!(body, b"\x02\x12\x04true\x3b\x0amymod:rule\x011");

    s.reading
        .store(to_u8(State::Configuration), Ordering::Release);
    let (id, body) = s
        .serverbound(
            packet_ids::configuration::serverbound::SELECT_KNOWN_PACKS,
            b"\x01\x09minecraft\x04core\x0426.4".to_vec(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        id,
        packet_ids::configuration::serverbound::SELECT_KNOWN_PACKS
    );
    assert_eq!(body, b"\x01\x09minecraft\x04core\x0626.4.1");
}

/// 26.4's water (1) and lava (2) reach 26.3 as water (2) and lava (4) with their flowing forms (1, 3), which
/// 26.3's `#water` and `#lava` hold; empty (0) stays alone.
#[test]
fn an_older_client_gets_the_flowing_fluids_in_the_water_and_lava_tags() {
    let s = ClientSession::new(ServerVersion::V26_3);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    let tag = |name: &str, ids: Vec<i32>| configuration::TagEntry {
        name: name.into(),
        ids,
    };
    let tags = configuration::Clientbound::UpdateTags(configuration::UpdateTags {
        registries: vec![configuration::RegistryTags {
            registry: "minecraft:fluid".into(),
            tags: vec![
                tag("minecraft:water", vec![1]),
                tag("minecraft:lava", vec![2]),
                tag("horizon:test", vec![0, 1]),
            ],
        }],
    })
    .encode();
    let sent = s.clientbound(&tags).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let configuration::Clientbound::UpdateTags(t) = configuration::Clientbound::decode(
        packet_ids::configuration::clientbound::UPDATE_TAGS,
        r.rest(),
    )
    .unwrap() else {
        panic!("not update_tags");
    };
    let ids: Vec<Vec<i32>> = t.registries[0].tags.iter().map(|t| t.ids.clone()).collect();
    assert_eq!(ids, vec![vec![1, 2], vec![3, 4], vec![0, 1, 2]]);
}

/// A tag ingredient of the "craftable" filter that holds no item the client has (the session saw the item tags
/// of `update_tags`) is the same empty ingredient: the entry is left out; a tag with an item stays.
#[test]
fn an_entry_with_a_tag_ingredient_the_client_has_nothing_in_is_left_out() {
    let s = ClientSession::new(ServerVersion::V1_21_8);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    let tags = configuration::Clientbound::UpdateTags(configuration::UpdateTags {
        registries: vec![configuration::RegistryTags {
            registry: "minecraft:item".into(),
            tags: vec![
                configuration::TagEntry {
                    name: "minecraft:poplar_logs".into(),
                    ids: vec![52],
                },
                configuration::TagEntry {
                    name: "minecraft:planks".into(),
                    ids: vec![75],
                },
            ],
        }],
    })
    .encode();
    s.clientbound(&tags).unwrap().unwrap();
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let book = |name: &str| {
        let payload = book_add_with(|w| {
            w.varint(1);
            w.varint(0);
            w.string(name);
        });
        s.clientbound(&body(
            packet_ids::play::clientbound::RECIPE_BOOK_ADD,
            &payload,
        ))
        .unwrap()
    };
    assert_eq!(book("minecraft:poplar_logs"), None);
    assert!(book("minecraft:planks").is_some());
}

/// A tag-less list of items in a display reaches 1.21.2 to 26.1 as a composite of item displays; the
/// item it lacks (pinned 52, cinnabar) went out as the id -1, which the client refuses ("No value with id -1").
#[test]
fn an_item_list_display_leaves_out_the_items_an_older_client_lacks() {
    let list = |items: &[i32]| {
        let mut w = Writer::new();
        w.varint(1);
        w.varint(7);
        // stonecutter: the input is a list of items (type 6), the result planks, no station
        w.varint(3);
        w.varint(6);
        w.varint(items.len() as i32 + 1);
        items.iter().for_each(|&i| w.varint(i));
        w.varint(4);
        w.varint(75);
        w.varint(0);
        w.varint(0);
        w.varint(0);
        w.bool(false);
        w.i8(0);
        w.bool(false);
        w.data
    };
    // 1.21.8: composite 7 of one item display (2): planks 36 stays, the missing item is not listed
    let sent = book_down(ServerVersion::V1_21_8, &list(&[75, 52])).unwrap();
    assert_eq!(sent, [1, 7, 3, 7, 1, 2, 36, 2, 36, 0, 0, 0, 0, 0, 0]);
    // 26.1.2 (composite 9, item 4)
    let sent = book_down(ServerVersion::V26_1, &list(&[52, 75])).unwrap();
    assert_eq!(sent, [1, 7, 3, 10, 1, 4, 36, 4, 36, 0, 0, 0, 0, 0, 0]);
}

/// 26.1.2 (item display type 4) numbers items as in the registry report of 26.1.2: planks 36, cinnabar absent.
/// The ghost recipe of a missing item is not sent.
#[test]
fn a_recipe_with_an_item_26_1_lacks_is_left_out_of_book_and_ghost() {
    let sent = book_down(ServerVersion::V26_1, &book_add(&[(1, 52, 75), (2, 1, 75)])).unwrap();
    assert_eq!(sent, [1, 2, 3, 4, 1, 4, 36, 0, 0, 0, 0, 0, 0]);
    let ghost = |result: i32| {
        let mut w = Writer::new();
        w.varint(7);
        w.varint(3);
        w.varint(0);
        w.varint(4);
        w.varint(result);
        w.varint(0);
        down(
            ServerVersion::V26_1,
            ServerVersion::V26_1.ids().unwrap(),
            State::Play,
            packet_ids::play::clientbound::PLACE_GHOST_RECIPE,
            &w.data,
            7,
        )
        .unwrap()
    };
    assert!(matches!(ghost(52), Sent::Dropped));
    assert!(matches!(ghost(75), Sent::Rewritten(_)));
}

/// 1.21.2 to 1.21.11 know eight slot display types, numbered otherwise than the pinned eleven: the types
/// are renumbered, the three they lack show what they wrap, and the trim pattern is a display through 1.21.4.
/// Expected ids are read off the `slot_display` registry reports of 1.21.4 and 1.21.8.
#[test]
fn slot_displays_of_1_21_2_to_1_21_11_use_their_own_type_ids() {
    use crate::packets::recipes::{SlotDisplay as D, TrimPattern};
    let write = |version: ServerVersion, d: &D| {
        let mut w = Writer::new();
        let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
        d.write(&mut w);
        w.data
    };
    let b = |d: D| Box::new(d);
    let v8 = |d: &D| write(ServerVersion::V1_21_8, d);
    assert_eq!(v8(&D::Empty), [0]);
    assert_eq!(v8(&D::AnyFuel), [1]);
    assert_eq!(v8(&D::Composite(vec![D::Empty, D::AnyFuel])), [7, 2, 0, 1]);
    let mut tag = vec![4, 16];
    tag.extend(b"minecraft:planks");
    assert_eq!(
        v8(&D::Tag(crate::packets::recipes::HolderSet::Tag(
            "minecraft:planks".into()
        ))),
        tag
    );
    // Without with_any_potion, only_with_component and dyed: what they wrap (the target of a dye).
    assert_eq!(v8(&D::WithAnyPotion(b(D::AnyFuel))), [1]);
    assert_eq!(v8(&D::OnlyWithComponent(b(D::Empty), 5)), [0]);
    assert_eq!(
        v8(&D::Dyed {
            dye: b(D::Empty),
            target: b(D::AnyFuel)
        }),
        [1]
    );
    assert_eq!(
        v8(&D::WithRemainder {
            input: b(D::Empty),
            remainder: b(D::AnyFuel)
        }),
        [6, 0, 1]
    );
    let trim = D::SmithingTrim {
        base: b(D::Empty),
        material: b(D::AnyFuel),
        pattern: TrimPattern::Direct {
            asset: "a:b".into(),
            description: horizon_core::nbt::Tag::String("T".into()),
            decal: true,
        },
    };
    // 1.21.5 and later: type 5, base, material, then a holder (0, then the direct pattern).
    let mut expected = vec![5, 0, 1, 0, 3];
    expected.extend(b"a:b");
    expected.extend([8, 0, 1, b'T', 1]);
    assert_eq!(v8(&trim), expected);
    // Through 1.21.4 a trim display names its template, not its pattern: the client is shown the base.
    assert_eq!(write(ServerVersion::V1_21_4, &trim), [0]);
    // 26.1 and 26.2 number them as the pinned version does.
    assert_eq!(
        write(ServerVersion::V26_2, &D::WithAnyPotion(b(D::AnyFuel))),
        [2, 1]
    );
}

/// #15138: a 26.2 client is offered `minecraft:core` 26.2 (so it loads its own registry data), its
/// answer reaches the server as the pinned pack, and its biome registry loses `dappled_forest`.
#[test]
fn a_26_2_client_knows_its_own_core_pack_and_gets_its_own_biomes() {
    use packet_ids::configuration::{clientbound as cfg_cb, serverbound as cfg_sb};
    let s = ClientSession::new(ServerVersion::V26_2);
    s.reading
        .store(to_u8(State::Configuration), Ordering::Release);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    let pack = |version: &str| configuration::SelectKnownPacks {
        packs: vec![configuration::KnownPack {
            namespace: "minecraft".into(),
            id: "core".into(),
            version: version.into(),
        }],
    };
    let encode = |p: &configuration::SelectKnownPacks| {
        let mut w = Writer::new();
        configuration::SelectKnownPacks::write(p, &mut w);
        w.data
    };
    let sent = s
        .clientbound(&body(
            cfg_cb::SELECT_KNOWN_PACKS,
            &encode(&pack(crate::GAME_VERSION)),
        ))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let offered = configuration::SelectKnownPacks::read(&mut r).unwrap();
    assert_eq!(offered, pack("26.2"));
    let old_id = ServerVersion::V26_2
        .serverbound_id(State::Configuration, cfg_sb::SELECT_KNOWN_PACKS)
        .unwrap();
    let (pinned, reply) = s
        .serverbound(old_id, encode(&pack("26.2")))
        .unwrap()
        .unwrap();
    assert_eq!(pinned, cfg_sb::SELECT_KNOWN_PACKS);
    assert_eq!(
        configuration::SelectKnownPacks::read(&mut Reader::new(&reply)).unwrap(),
        pack(crate::GAME_VERSION)
    );
    let names = [
        "minecraft:badlands",
        "minecraft:dappled_forest",
        "minecraft:the_void",
    ];
    let mut w = Writer::new();
    configuration::RegistryData::write(
        &configuration::RegistryData {
            registry: "minecraft:worldgen/biome".into(),
            entries: names
                .iter()
                .map(|n| configuration::RegistryEntry {
                    id: (*n).into(),
                    data: None,
                })
                .collect(),
        },
        &mut w,
    );
    let sent = s
        .clientbound(&body(cfg_cb::REGISTRY_DATA, &w.data))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let biomes = configuration::RegistryData::read(&mut r).unwrap();
    assert_eq!(
        biomes
            .entries
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["minecraft:badlands", "minecraft:the_void"]
    );
}

#[test]
fn clients_without_a_core_pack_get_legacy_dimension_fields() {
    use packet_ids::configuration::clientbound as cfg_cb;

    let mut w = Writer::new();
    configuration::RegistryData::write(
        &configuration::RegistryData {
            registry: "minecraft:dimension_type".into(),
            entries: vec![configuration::RegistryEntry {
                id: "minecraft:custom_nether".into(),
                data: Some(horizon_core::nbt::Tag::compound([
                    (
                        "attributes",
                        horizon_core::nbt::Tag::compound([(
                            "minecraft:gameplay/water_evaporates",
                            horizon_core::nbt::Tag::Byte(1),
                        )]),
                    ),
                    ("skybox", horizon_core::nbt::Tag::String("none".into())),
                ])),
            }],
        },
        &mut w,
    );
    for version in [ServerVersion::V1_20_2, ServerVersion::V1_20_3] {
        let s = ClientSession::new(version);
        s.writing
            .store(to_u8(State::Configuration), Ordering::Release);
        let sent = s
            .clientbound(&body(cfg_cb::REGISTRY_DATA, &w.data))
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent);
        assert_eq!(
            r.varint().unwrap(),
            version
                .clientbound_id_down(State::Configuration, cfg_cb::REGISTRY_DATA)
                .unwrap()
        );
        let registry = configuration::RegistryData::read(&mut r).unwrap();
        let data = registry.entries[0].data.as_ref().unwrap();
        assert_eq!(
            data.get("ultrawarm"),
            Some(&horizon_core::nbt::Tag::Byte(1))
        );
        assert_eq!(data.get("natural"), Some(&horizon_core::nbt::Tag::Byte(0)));
        assert_eq!(
            data.get("piglin_safe"),
            Some(&horizon_core::nbt::Tag::Byte(0))
        );
        assert_eq!(
            data.get("has_raids"),
            Some(&horizon_core::nbt::Tag::Byte(1))
        );
        assert_eq!(
            data.get("bed_works"),
            Some(&horizon_core::nbt::Tag::Byte(1))
        );
        assert_eq!(
            data.get("respawn_anchor_works"),
            Some(&horizon_core::nbt::Tag::Byte(0))
        );
        assert_eq!(
            data.get("effects"),
            Some(&horizon_core::nbt::Tag::String(
                "minecraft:the_nether".into()
            ))
        );
    }
}

#[test]
fn the_current_client_keeps_its_core_pack() {
    use packet_ids::configuration::clientbound as cfg_cb;

    let mut w = Writer::new();
    configuration::SelectKnownPacks::write(
        &configuration::SelectKnownPacks {
            packs: vec![configuration::KnownPack {
                namespace: "minecraft".into(),
                id: "core".into(),
                version: crate::GAME_VERSION.into(),
            }],
        },
        &mut w,
    );
    let s = ClientSession::new(ServerVersion::Current);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    let sent = s
        .clientbound(&body(cfg_cb::SELECT_KNOWN_PACKS, &w.data))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&sent);
    assert_eq!(r.varint().unwrap(), cfg_cb::SELECT_KNOWN_PACKS);
    assert_eq!(
        configuration::SelectKnownPacks::read(&mut r).unwrap(),
        configuration::SelectKnownPacks {
            packs: vec![configuration::KnownPack {
                namespace: "minecraft".into(),
                id: "core".into(),
                version: crate::GAME_VERSION.into(),
            }],
        }
    );
}

/// An old client's advancements reach the icon renumbering through the session, with the layout switch off.
#[test]
fn an_old_clients_advancement_icon_is_renumbered_through_the_session() {
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let mut w = Writer::new();
    w.bool(true);
    w.varint(1);
    w.string("minecraft:a");
    w.bool(false);
    w.bool(true);
    w.nbt(&horizon_core::nbt::Tag::String("T".into()));
    w.nbt(&horizon_core::nbt::Tag::String("D".into()));
    // Cinnabar (pinned 40) has no 1.21.1 counterpart: a barrier.
    crate::item::Template::write(&crate::item::Stack::new(40, 1), &mut w);
    w.varint(0);
    w.i32(0);
    w.varint(0);
    w.bool(false);
    w.f32(0.0);
    w.f32(0.0);
    w.varint(0);
    w.varint(0);
    w.bool(true);
    let out = s
        .clientbound(&body(
            packet_ids::play::clientbound::UPDATE_ADVANCEMENTS,
            &w.data,
        ))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&out);
    r.varint().unwrap();
    r.bool().unwrap();
    r.varint().unwrap();
    r.string(64).unwrap();
    r.bool().unwrap();
    r.bool().unwrap();
    r.nbt().unwrap();
    r.nbt().unwrap();
    let icon = [(); 2].map(|_| r.varint().unwrap());
    assert_eq!(icon, [1, 443]);
}

/// The pinned packet a 26.3 client is sent, read back in 26.3's own numbering.
fn read_as_26_3(packet: &play::Clientbound) -> Vec<u8> {
    let s = ClientSession::in_play(ServerVersion::V26_3);
    let sent = s.clientbound(&packet.encode()).unwrap().unwrap();
    strip_id(sent)
}

/// White banner is item 1442 and `banner_patterns` component 75 in 26.4, 1417 and 74 in 26.3 (both
/// releases' registries reports). An icon 26.3 has no item for is its stand-in under the item's name: calcite
/// pillar (12) is shown as quartz pillar (559 there), with the name and the custom data added.
#[test]
fn a_26_3_advancement_icon_takes_its_item_and_component_ids() {
    use crate::item::{Component, Stack, component::BANNER_PATTERNS};
    let mut banner = Stack::new(1442, 1);
    banner
        .added
        .push((BANNER_PATTERNS, Component::BannerPatterns(Vec::new())));
    let icon = |icon: Stack| {
        let mut w = Writer::new();
        w.bool(true);
        w.varint(1);
        w.string("minecraft:a");
        w.bool(false);
        w.bool(true);
        w.nbt(&horizon_core::nbt::Tag::String("T".into()));
        w.nbt(&horizon_core::nbt::Tag::String("D".into()));
        crate::item::Template::write(&icon, &mut w);
        w.varint(0);
        w.i32(0);
        w.varint(0);
        w.bool(false);
        w.f32(1.0);
        w.f32(2.0);
        w.varint(0);
        w.varint(0);
        w.bool(true);
        let p = play::UpdateAdvancements::read(&mut Reader::new(&w.data)).unwrap();
        let sent = read_as_26_3(&play::Clientbound::UpdateAdvancements(p));
        let mut r = Reader::new(&sent);
        assert!(r.bool().unwrap());
        assert_eq!(r.varint().unwrap(), 1);
        assert_eq!(r.string(32767).unwrap(), "minecraft:a");
        assert!(!r.bool().unwrap() && r.bool().unwrap());
        r.nbt().unwrap();
        r.nbt().unwrap();
        // The item, its count, then how many components are added and removed.
        let head = [(); 4].map(|_| r.varint().unwrap());
        (head, r.rest().to_vec())
    };
    let (head, rest) = icon(banner);
    assert_eq!(head, [1417, 1, 1, 0]);
    assert_eq!(rest[0], 74);
    let (head, _) = icon(Stack::new(12, 1));
    assert_eq!(head, [559, 1, 2, 0]);
}

/// Every other packet that numbers items, blocks, entity types, particles or sounds for a 26.3 client.
#[test]
fn a_26_3_client_gets_recipes_stats_and_explosions_in_its_ids() {
    use crate::adapter::ids::{STAT_KILLED, STAT_MINED};
    use crate::adapter::pinned_ids::{entity_type, particle_type};
    let ids = ServerVersion::V26_3.ids().unwrap();

    // Items used (stat type 2) counts white banners; 26.3 has no frostbite to have killed.
    let sent = read_as_26_3(&play::Clientbound::AwardStats(play::AwardStats {
        stats: vec![
            (2, 1442, 3),
            (STAT_KILLED, entity_type::FROSTBITE, 1),
            (STAT_MINED, 332, 4),
        ],
    }));
    let stats = play::AwardStats::read(&mut Reader::new(&sent))
        .unwrap()
        .stats;
    assert_eq!(stats, [(2, 1417, 3), (STAT_MINED, 328, 4)]);

    let mut w = Writer::new();
    w.varint(1);
    w.string("minecraft:furnace_input");
    w.varint(1);
    w.varint(1442);
    w.varint(0);
    let recipes =
        play::Clientbound::decode(packet_ids::play::clientbound::UPDATE_RECIPES, &w.data).unwrap();
    let sent = read_as_26_3(&recipes);
    assert_eq!(sent[sent.len() - 4..], [1, 0x89, 0x0b, 0]);

    // The blast's own sound and the scattered particles.
    let sound = (400..2049)
        .find(|&id| ids.sound_event.down(id).is_some_and(|own| own != id))
        .unwrap();
    let scattered = |id| play::ExplosionParticle {
        particle: crate::entity_data::Particle { id, data: None },
        scaling: 1.0,
        speed: 0.5,
        weight: 1,
    };
    let sent = read_as_26_3(&play::Clientbound::Explode(play::Explode {
        center: [0.0; 3],
        radius: 4.0,
        block_count: 1,
        particle: Some(crate::entity_data::Particle {
            id: particle_type::EXPLOSION,
            data: None,
        }),
        sound: Some((sound, None)),
        // 26.3's 33 is 26.4's 34; it lacks 26.4's 31 (freezing), shown as snowflake (26.4's 104).
        block_particles: vec![scattered(34), scattered(31)],
    }));
    let mut r = Reader::new(&sent);
    for _ in 0..3 {
        r.f64().unwrap();
    }
    r.f32().unwrap();
    r.i32().unwrap();
    assert!(!r.bool().unwrap(), "no knockback");
    assert_eq!(r.varint().unwrap(), particle_type::EXPLOSION);
    assert_eq!(
        r.varint().unwrap() - 1,
        ids.sound_event.down(sound).unwrap()
    );
    assert_eq!(r.varint().unwrap(), 2, "both scattered particles are left");
    assert_eq!(r.varint().unwrap(), 33);
}

/// An item id no version has.
const NOBODYS: i32 = 5000;

/// 26.3 has 1658 items (its registries report), disconnects on any other id, and an item template
/// can't be empty: every 26.4 item goes through each packet that shows an item's crumbs.
#[test]
fn a_26_3_client_gets_no_unknown_item_in_a_particle_or_template() {
    use crate::adapter::pinned_ids::{item::BARRIER, particle_type};
    use crate::entity_data::{Particle, ParticleData};
    use crate::item::{Stack, Template};
    const ITEM_PARTICLE: i32 = 58;
    let ids = ServerVersion::V26_3.ids().unwrap();
    let own_particle = ids.particle_type.down(ITEM_PARTICLE).unwrap();
    let mut lacking = 0;
    // Every 26.4 item, and one no version has.
    for item in (0..1686).chain([NOBODYS]) {
        // The item itself, or what stands in for it.
        let own = down_or_substitute(ids.item, ids.substitutes.item, item);
        lacking += usize::from(item != NOBODYS && ids.item.down(item).is_none());
        // Where a template is written with nothing left out before: an item 26.3 knows.
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ids, ids::Way::Down);
            Template::write(&Stack::new(item, 1), &mut w);
        }
        let stack = w.data;
        let mut r = Reader::new(&stack);
        let written = r.varint().unwrap();
        assert!((0..1658).contains(&written), "item {written}");
        assert_eq!(Some(written), own.or(ids.item.down(BARRIER)));
        assert_eq!(r.varint().unwrap(), 1);
        let template = |r: &mut Reader| {
            assert_eq!(r.bytes(stack.len()).unwrap(), stack, "item {item}");
        };
        let crumbs = Particle {
            id: ITEM_PARTICLE,
            data: Some(ParticleData::Item(Stack::new(item, 1))),
        };

        let sent = read_as_26_3(&play::Clientbound::Explode(play::Explode {
            center: [0.0; 3],
            radius: 4.0,
            block_count: 1,
            particle: Some(crumbs.clone()),
            sound: None,
            block_particles: vec![play::ExplosionParticle {
                particle: crumbs.clone(),
                scaling: 1.0,
                speed: 0.5,
                weight: 1,
            }],
        }));
        // After the centre, the radius, the block count and the absent knockback.
        let mut r = Reader::new(&sent[33..]);
        let main = r.varint().unwrap();
        if own.is_some() {
            assert_eq!(main, own_particle);
            template(&mut r);
        } else {
            assert_eq!(main, particle_type::EXPLOSION);
        }
        assert_eq!(r.varint().unwrap(), 0, "a sound sent in full");
        assert_eq!(r.string(32767).unwrap(), "minecraft:intentionally_empty");
        assert!(!r.bool().unwrap());
        assert_eq!(r.varint().unwrap(), i32::from(own.is_some()), "scattered");
        if own.is_some() {
            assert_eq!(r.varint().unwrap(), own_particle);
            template(&mut r);
        }

        let level = play::Clientbound::LevelParticles(play::LevelParticles {
            particle: crumbs.clone(),
            override_limiter: false,
            always_show: false,
            pos: [0.0; 3],
            dist: [0.0; 3],
            max_speed: [0.0; 3],
            count: 1,
            randomization: 0,
        });
        let sent = ClientSession::in_play(ServerVersion::V26_3)
            .clientbound(&level.encode())
            .unwrap();
        assert_eq!(sent.is_some(), own.is_some(), "particles of item {item}");
        if let Some(sent) = sent {
            // The item particle's options end the packet.
            let mut w = Writer::new();
            w.varint(own_particle);
            w.bytes(&stack);
            assert!(sent.windows(w.data.len()).any(|part| part == w.data));
        }

        let mut value = Value::Particles(vec![crumbs]);
        entity_value(ids, 0, &mut value);
        let Value::Particles(kept) = value else {
            unreachable!()
        };
        assert_eq!(kept.len(), usize::from(own.is_some()));
    }
    assert_eq!(lacking, 28);
}

/// A decorated pot's sides: templates for 26.3, bare item ids for 26.2 and older, with a brick for a
/// bare side. The remainder of an eaten item is a stack that can't be empty.
#[test]
fn an_older_client_gets_no_unknown_item_in_a_pot_side_or_remainder() {
    use crate::adapter::pinned_ids::item::BARRIER;
    use crate::item::{Component, Slot, Stack, Template, component, write_value};
    const BRICK: i32 = 1166;
    let down = |version: ServerVersion, kind, pinned: &Writer| {
        let _down = ids::renumbering(version.ids().unwrap(), ids::Way::Down);
        let mut w = Writer::new();
        write_value(kind, &Component::Raw(pinned.data.clone()), &mut w);
        w.data
    };
    let bytes = |ids: &[i32]| {
        let mut w = Writer::new();
        ids.iter().for_each(|&id| w.varint(id));
        w.data
    };
    for item in 0..1686 {
        let mut stack = Writer::new();
        Template::write(&Stack::new(item, 1), &mut stack);
        // Back and right are bare.
        let mut pot = Writer::new();
        for side in [false, true, false, true] {
            pot.bool(side);
            if side {
                pot.bytes(&stack.data);
            }
        }
        let sent = down(ServerVersion::V26_3, component::POT_DECORATIONS, &pot);
        // 26.3 has, or is shown a stand-in for, every 26.4 item.
        let side = {
            let _down = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Down);
            let mut w = Writer::new();
            Template::write(&Stack::new(item, 1), &mut w);
            w.data
        };
        let expected = [&[0, 1][..], &side, &[0, 1], &side].concat();
        assert_eq!(sent, expected, "item {item} for 26.3");

        for version in [
            ServerVersion::V26_2,
            ServerVersion::V1_21_11,
            ServerVersion::V1_21_4,
        ] {
            let ids = version.ids().unwrap();
            let own = down_or_substitute(ids.item, ids.substitutes.item, item);
            let brick = ids.item.down(BRICK).unwrap();
            let side = own.unwrap_or(brick);
            assert_eq!(
                down(version, component::POT_DECORATIONS, &pot),
                bytes(&[4, brick, side, brick, side]),
                "item {item} for {version:?}"
            );
        }

        let ids = ServerVersion::V1_21_11.ids().unwrap();
        let own = down_or_substitute(ids.item, ids.substitutes.item, item)
            .or(ids.item.down(BARRIER))
            .unwrap();
        let sent = down(ServerVersion::V1_21_11, component::USE_REMAINDER, &stack);
        // The count, the item, then what a stand-in carries.
        assert!(sent.starts_with(&bytes(&[1, own])), "remainder {item}");
        let _down = ids::renumbering(ids, ids::Way::Down);
        let mut w = Writer::new();
        Slot::write(&Some(Stack::new(item, 1)), &mut w);
        if ids::item(item) >= 0 {
            assert_eq!(sent, w.data, "remainder {item}");
        }
    }
}

/// The client names a bundle's item by its place (`ServerboundSelectBundleItemPacket`), so one it lacks
/// is a barrier there, and an empty slot in a container; a crossbow leaves an unknown projectile out.
#[test]
fn an_older_client_keeps_the_places_in_a_bundle_and_container() {
    use crate::adapter::pinned_ids::item::BARRIER;
    use crate::item::{Component, Stack, Template, component, write_value};
    const APPLE: i32 = 900;
    // No stand-in either: every item 26.4 added has one.
    const LACKING: i32 = NOBODYS;
    for version in [
        ServerVersion::V26_3,
        ServerVersion::V26_2,
        ServerVersion::V1_21_11,
        ServerVersion::V1_21_4,
    ] {
        let ids = version.ids().unwrap();
        assert_eq!(ids.item.down(LACKING), None);
        let own = |item| ids.item.down(item).unwrap();
        let written = |kind, c: &Component| {
            let _down = ids::renumbering(ids, ids::Way::Down);
            let mut w = Writer::new();
            write_value(kind, c, &mut w);
            w.data
        };
        // The item first, or before 26.1 the count.
        let list = |stacks: &[(i32, i32)]| {
            let mut w = Writer::new();
            w.varint(stacks.len() as i32);
            for &(item, count) in stacks {
                let head = if ids.quirks.count_first_templates {
                    [count, item]
                } else {
                    [item, count]
                };
                head.iter().for_each(|&v| w.varint(v));
                w.bytes(&[0, 0]);
            }
            w.data
        };
        let stacks = Component::Stacks(vec![Stack::new(LACKING, 3), Stack::new(APPLE, 2)]);
        assert_eq!(
            written(component::BUNDLE_CONTENTS, &stacks),
            list(&[(own(BARRIER), 3), (own(APPLE), 2)]),
            "bundle for {version:?}"
        );
        assert_eq!(
            written(component::CHARGED_PROJECTILES, &stacks),
            list(&[(own(APPLE), 2)]),
            "crossbow for {version:?}"
        );

        // Container slots, pinned: each a flag, then its template.
        let mut slots = Writer::new();
        slots.varint(2);
        for item in [LACKING, APPLE] {
            slots.bool(true);
            Template::write(&Stack::new(item, 2), &mut slots);
        }
        let sent = written(component::CONTAINER, &Component::Raw(slots.data));
        let mut expected = Writer::new();
        expected.bytes(&[2, 0]);
        if !ids.quirks.stacks_in_components {
            expected.bool(true);
        }
        expected.bytes(&list(&[(own(APPLE), 2)])[1..]);
        assert_eq!(sent, expected.data, "container for {version:?}");
    }
}

#[test]
fn a_1_21_4_advancement_title_takes_the_old_spelling_through_the_session() {
    use horizon_core::nbt::Tag;
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let styled = Tag::compound([
        ("text", Tag::String("goal".into())),
        (
            "click_event",
            Tag::compound([
                ("action", Tag::String("open_url".into())),
                ("url", Tag::String("https://example.com".into())),
            ]),
        ),
    ]);
    let mut w = Writer::new();
    w.bool(true);
    w.varint(1);
    w.string("minecraft:a");
    w.bool(false);
    w.bool(true);
    w.nbt(&styled);
    w.nbt(&Tag::String("D".into()));
    crate::item::Template::write(&crate::item::Stack::new(1, 1), &mut w);
    w.varint(0);
    w.i32(0);
    w.varint(0);
    w.bool(false);
    w.f32(0.0);
    w.f32(0.0);
    w.varint(0);
    w.varint(0);
    w.bool(true);
    let out = s
        .clientbound(&body(
            packet_ids::play::clientbound::UPDATE_ADVANCEMENTS,
            &w.data,
        ))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&out);
    r.varint().unwrap();
    r.bool().unwrap();
    r.varint().unwrap();
    r.string(64).unwrap();
    r.bool().unwrap();
    r.bool().unwrap();
    let title = r.nbt().unwrap();
    assert!(title.get("clickEvent").is_some(), "{title:?}");
    assert!(title.get("click_event").is_none(), "{title:?}");
    r.nbt().unwrap();
    // The icon template: count, item, added and removed component counts.
    for _ in 0..4 {
        r.varint().unwrap();
    }
    r.varint().unwrap();
    r.i32().unwrap();
    r.f32().unwrap();
    r.f32().unwrap();
    r.varint().unwrap();
    r.bool().unwrap();
    r.varint().unwrap();
    r.varint().unwrap();
    assert_eq!(r.remaining(), 0, "the show flag is stripped");
}

#[test]
fn an_effect_an_older_client_lacks_is_not_sent() {
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let effect = |effect| {
        play::Clientbound::UpdateMobEffect(play::UpdateMobEffect {
            id: 1,
            effect,
            amplifier: 0,
            duration: 100,
            flags: 0,
        })
        .encode()
    };
    // Speed (0) is known to 1.21.1; pinned 39 was added after it (1.21.1 has 39 effects).
    assert!(s.clientbound(&effect(0)).unwrap().is_some());
    assert_eq!(s.clientbound(&effect(39)).unwrap(), None);
    let removed =
        play::Clientbound::RemoveMobEffect(play::RemoveMobEffect { id: 1, effect: 39 }).encode();
    assert_eq!(s.clientbound(&removed).unwrap(), None);
}

/// A 1.21.3 client's move_vehicle is three doubles and two floats (vanilla's ServerboundMoveVehiclePacket,
/// read by hand): no on_ground byte, which 26.3's layout ends with.
#[test]
fn a_1_21_3_clients_move_vehicle_gets_the_on_ground_byte() {
    let s = ClientSession::new(ServerVersion::V1_21_3);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    let old_id = ServerVersion::V1_21_3
        .serverbound_id(State::Play, packet_ids::play::serverbound::MOVE_VEHICLE)
        .unwrap();
    let mut w = Writer::new();
    for x in [1.5, -3.0, 4.5] {
        w.f64(x);
    }
    w.f32(90.0);
    w.f32(-10.0);
    let (id, payload) = s.serverbound(old_id, w.data).unwrap().unwrap();
    assert_eq!(id, packet_ids::play::serverbound::MOVE_VEHICLE);
    match play::Serverbound::decode(id, &payload).unwrap() {
        play::Serverbound::MoveVehicle(p) => {
            assert_eq!(p.position, [1.5, -3.0, 4.5]);
            assert_eq!((p.yaw, p.pitch, p.on_ground), (90.0, -10.0, true));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_1_21_3_pick_item_swaps_the_slot_into_the_held_hotbar_slot() {
    let s = ClientSession::new(ServerVersion::V1_21_3);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    // The server put the hand on hotbar slot 2.
    let mut w = Writer::new();
    w.varint(2);
    s.clientbound(&body(packet_ids::play::clientbound::SET_HELD_SLOT, &w.data))
        .unwrap();
    // pick_item (34 in 1.21.3) of inventory index 20.
    let mut w = Writer::new();
    w.varint(20);
    let (id, payload) = s.serverbound(34, w.data).unwrap().unwrap();
    assert_eq!(id, packet_ids::play::serverbound::CONTAINER_CLICK);
    let click = play::Serverbound::decode(id, &payload).unwrap();
    let play::Serverbound::ContainerClick(c) = click else {
        panic!("{click:?}");
    };
    assert_eq!((c.container, c.slot, c.button, c.input), (0, 20, 2, 2));
    // A hotbar index is the menu's 36 + index; the held one itself is nothing to swap.
    let mut w = Writer::new();
    w.varint(2);
    assert_eq!(s.serverbound(34, w.data).unwrap(), None);
    // 1.21.4 clients send no pick_item: 34 is not taken over for them.
    assert_eq!(old_pick_item_id(ServerVersion::V1_21_4), None);
    assert_eq!(old_pick_item_id(ServerVersion::V1_20_6), Some(32));
}

#[test]
fn a_1_21_1_client_is_sent_the_real_explosion_radius() {
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let body = play::Clientbound::Explode(play::Explode {
        center: [1.0, 2.0, 3.0],
        radius: 6.5,
        block_count: 12,
        particle: Some(crate::entity_data::Particle { id: 29, data: None }),
        sound: Some((-1, Some(("minecraft:entity.generic.explode".into(), None)))),
        block_particles: Vec::new(),
    })
    .encode();
    // Every older client is sent it (1.21.8 and older used to fail on reading it back).
    for v in ServerVersion::ALL {
        let t = ClientSession::new(v);
        t.writing.store(to_u8(State::Play), Ordering::Release);
        assert!(t.clientbound(&body).unwrap().is_some(), "{v:?}");
    }
    let sent = s.clientbound(&body).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    assert_eq!(
        [r.f64().unwrap(), r.f64().unwrap(), r.f64().unwrap()],
        [1.0, 2.0, 3.0]
    );
    // 1.21.1's strength, after the centre: 26.3's radius, not a guess.
    assert_eq!(r.f32().unwrap(), 6.5);
}

#[test]
fn each_direction_follows_its_own_switches() {
    let s = ClientSession::new(ServerVersion::V26_2);
    assert_eq!((s.reading(), s.writing()), (State::Login, State::Login));
    // The server finishes the login: it speaks configuration, the client still login.
    s.clientbound(&body(packet_ids::login::clientbound::LOGIN_FINISHED, &[]))
        .unwrap();
    assert_eq!(
        (s.reading(), s.writing()),
        (State::Login, State::Configuration)
    );
    s.serverbound(
        packet_ids::login::serverbound::LOGIN_ACKNOWLEDGED,
        Vec::new(),
    )
    .unwrap();
    assert_eq!(s.reading(), State::Configuration);
    // finish_configuration is 3 both ways in 26.2 as in 26.3.
    s.clientbound(&body(3, &[])).unwrap();
    s.serverbound(3, Vec::new()).unwrap();
    assert_eq!((s.reading(), s.writing()), (State::Play, State::Play));
}

/// 26.3's login_finished is the profile and the session id; 26.4's options byte isn't sent.
#[test]
fn an_older_clients_login_finished_has_no_options() {
    let profile = crate::packets::login::GameProfile {
        uuid: 7,
        name: "Old".into(),
        properties: vec![],
    };
    let finished =
        crate::packets::login::Clientbound::LoginFinished(crate::packets::login::LoginFinished {
            profile,
            session: 9,
            options: crate::crypto::OPTION_COMPRESSION,
        })
        .encode();
    let s = ClientSession::new(ServerVersion::V26_3);
    let sent = s.clientbound(&finished).unwrap().unwrap();
    // id 2, uuid 7, "Old", no properties, session 9.
    let mut want = vec![2];
    want.extend(7u128.to_be_bytes());
    want.extend([3, b'O', b'l', b'd', 0]);
    want.extend(9u128.to_be_bytes());
    assert_eq!(sent, want);
}

/// A 26.3 client reads a stepped move and position sync in its own layout (VecDelta.read and
/// PositionPath.Stepped's codec without `startImmediately`, the sync without the head yaw).
#[test]
fn a_26_3_client_gets_stepped_moves_in_its_layout() {
    let s = ClientSession::new(ServerVersion::V26_3);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let moved = play::Clientbound::MoveEntityPos(play::MoveEntityPos(play::MoveEntity {
        id: 7,
        delta: Some(play::VecDelta::Stepped(vec![([4096, 0, -2048], 1)], true)),
        rotation: None,
        on_ground: true,
    }));
    let sent = s.clientbound(&moved.encode()).unwrap().unwrap();
    let mut want = Writer::new();
    want.varint(
        ServerVersion::V26_3
            .clientbound_id_down(State::Play, packet_ids::play::clientbound::MOVE_ENTITY_POS)
            .unwrap(),
    );
    want.varint(7);
    want.varint(1 | 1 << 1);
    want.varint(1);
    [4096i16, 0, -2048].iter().for_each(|v| want.i16(*v));
    assert_eq!(sent, want.data, "move");
    let sync = play::Clientbound::EntityPositionSync(play::EntityPositionSync {
        id: 9,
        path: play::PositionPath::Stepped(vec![([1.0, 64.0, -3.5], 2)], true),
        yaw: 90.0,
        pitch: -10.0,
        head_yaw: 45.0,
        on_ground: true,
    });
    let sent = s.clientbound(&sync.encode()).unwrap().unwrap();
    let mut want = Writer::new();
    want.varint(
        ServerVersion::V26_3
            .clientbound_id_down(
                State::Play,
                packet_ids::play::clientbound::ENTITY_POSITION_SYNC,
            )
            .unwrap(),
    );
    want.varint(9);
    want.varint(1);
    want.varint(1);
    [1.0, 64.0, -3.5].iter().for_each(|v| want.f64(*v));
    want.varint(2);
    want.f32(90.0);
    want.f32(-10.0);
    want.bool(true);
    assert_eq!(sent, want.data, "sync");
    // 26.3 has swing_animation itself (26.2 swings through animate).
    let swing = play::Clientbound::SwingAnimation(play::SwingAnimation {
        id: 7,
        hand: 1,
        kind: 2,
        duration: 8,
    });
    let sent = s.clientbound(&swing.encode()).unwrap().unwrap();
    let mut want = Writer::new();
    want.varint(
        ServerVersion::V26_3
            .clientbound_id_down(State::Play, packet_ids::play::clientbound::SWING_ANIMATION)
            .unwrap(),
    );
    [7, 1, 2, 8].into_iter().for_each(|v| want.varint(v));
    assert_eq!(sent, want.data, "swing");
}

/// A falling block that landed (`FallingBlockEntity.tick`) is shown in the state `block_update` names:
/// an anvil is 13375 in 26.4.1 and 12962 in 26.3, deepslate 35891 and 33774. 26.3 has no icicle (35650, a
/// hanging tip) and shows pointed dripstone.
#[test]
fn a_26_3_client_gets_a_transient_block_in_its_own_states() {
    let pos = [1, -60, 3];
    for (state, own) in [(13375, 12962), (35891, 33774), (35650, 33573)] {
        let block = play::AddTransientBlock { pos, state };
        let sent = read_as_26_3(&play::Clientbound::AddTransientBlock(block));
        let shown = play::AddTransientBlock::read(&mut Reader::new(&sent)).unwrap();
        assert_eq!((shown.pos, shown.state), (pos, own), "state {state}");
    }
}

#[test]
fn a_1_21_11_client_gets_pinned_game_event_reasons() {
    let s = ClientSession::new(ServerVersion::V1_21_11);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    // Reasons 9, 10 (elder guardian) and 11 (immediate respawn) are enum ids, not
    // registry ids: they reach the older client unchanged.
    for event in [9u8, 10, 11] {
        let packet = play::Clientbound::GameEvent(play::GameEvent { event, param: 1.5 });
        let sent = s.clientbound(&packet.encode()).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap(); // the packet id, in 1.21.11's numbering
        let e = play::GameEvent::read(&mut r).unwrap();
        assert_eq!(e.event, event);
        assert_eq!(e.param, 1.5);
    }
}

#[test]
fn a_cooldown_for_a_1_21_1_client_takes_its_item_id_or_is_omitted() {
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let send = |group: &str| {
        let packet = play::Clientbound::Cooldown(play::Cooldown {
            group: group.into(),
            duration: 20,
        });
        s.clientbound(&packet.encode()).unwrap()
    };
    let sent = send("minecraft:ender_pearl").unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap(); // the packet id, in 1.21.1's numbering
    assert_eq!(r.varint().unwrap(), 993);
    assert_eq!(r.varint().unwrap(), 20);
    assert_eq!(r.remaining(), 0);
    // A group the client has no item for is omitted, not sent in the wrong layout.
    assert!(send("minecraft:no_such_item").is_none());
}

#[test]
fn a_1_20_2_client_gets_its_own_menu_ids_in_open_screen() {
    let s = ClientSession::new(ServerVersion::V1_20_2);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    for (pinned, older) in [(12, 10), (5, 5)] {
        let packet = play::Clientbound::OpenScreen(play::OpenScreen {
            container: 1,
            menu: pinned,
            title: horizon_core::nbt::Tag::String("Brewing Stand".into()),
        });
        let sent = s.clientbound(&packet.encode()).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap(); // the packet id, in 1.20.2's numbering
        let open = play::OpenScreen::read(&mut r).unwrap();
        assert_eq!(open.menu, older, "pinned menu {pinned}");
        assert_eq!(open.container, 1);
    }
}

#[test]
fn an_older_client_gets_only_the_brewing_stands_first_two_data_slots() {
    use packet_ids::play::clientbound as cb;
    let open = |s: &ClientSession, container: i32, menu: i32| {
        let screen = play::Clientbound::OpenScreen(play::OpenScreen {
            container,
            menu,
            title: horizon_core::nbt::Tag::String("Brewing Stand".into()),
        });
        s.clientbound(&screen.encode()).unwrap()
    };
    let data = |s: &ClientSession, container: i32, slot: i16| {
        let mut w = Writer::new();
        w.varint(container);
        w.i16(slot);
        w.i16(400);
        s.clientbound(&body(cb::CONTAINER_SET_DATA, &w.data))
            .unwrap()
    };
    let s = in_play();
    assert!(open(&s, 3, BREWING_STAND_MENU).is_some());
    // Brew time and fuel go; 26.3's total brew time and total fuel are left out.
    assert!(data(&s, 3, 0).is_some());
    assert!(data(&s, 3, 1).is_some());
    assert_eq!(data(&s, 3, 2), None);
    assert_eq!(data(&s, 3, 3), None);
    // A furnace (15) has four slots in every release: all of them go.
    assert!(open(&s, 4, 15).is_some());
    assert!(data(&s, 4, 3).is_some());
    // So do those of a container that is no longer the brewing stand.
    assert!(data(&s, 3, 2).is_some());
    // A 1.21.1 client (a byte window id) is cut the same way.
    let old = ClientSession::new(ServerVersion::V1_21_1);
    old.writing.store(to_u8(State::Play), Ordering::Release);
    assert!(open(&old, 5, BREWING_STAND_MENU).is_some());
    assert!(data(&old, 5, 1).is_some());
    assert_eq!(data(&old, 5, 3), None);
    // A 26.3 client has all four slots: the totals go to it.
    let new = ClientSession::new(ServerVersion::V26_3);
    new.writing.store(to_u8(State::Play), Ordering::Release);
    assert!(open(&new, 6, BREWING_STAND_MENU).is_some());
    assert!(data(&new, 6, 3).is_some());
}

#[test]
fn packets_are_renumbered_both_ways_and_unknown_ones_dropped() {
    let s = in_play();
    // keep_alive: 26.3's clientbound 45 is 26.2's 44; serverbound 28 in both.
    let sent = s
        .clientbound(&body(packet_ids::play::clientbound::KEEP_ALIVE, &[0; 8]))
        .unwrap()
        .unwrap();
    assert_eq!(sent[0], 44);
    assert_eq!(
        s.serverbound(28, vec![0; 8]).unwrap(),
        Some((packet_ids::play::serverbound::KEEP_ALIVE, vec![0; 8]))
    );
    // add_transient_block (37) is new in 26.3: not sent.
    let transient = packet_ids::play::clientbound::ADD_TRANSIENT_BLOCK;
    assert_eq!(s.clientbound(&body(transient, &[0; 9])).unwrap(), None);
    // 26.2's resource_pack (49) is 26.3's 50.
    assert_eq!(
        s.serverbound(49, vec![7]).unwrap(),
        Some((packet_ids::play::serverbound::RESOURCE_PACK, vec![7]))
    );
}

#[test]
fn a_26_2_main_hand_swing_is_a_punch_and_an_off_hand_one_nothing() {
    let s = in_play();
    // swing: 63 in 26.2, its hand a VarInt (0 main, 1 off); 26.3's punch has no payload.
    assert_eq!(
        s.serverbound(63, vec![0]).unwrap(),
        Some((packet_ids::play::serverbound::PUNCH, Vec::new()))
    );
    assert_eq!(s.serverbound(63, vec![1]).unwrap(), None);
}

#[test]
fn a_26_2_clients_respawn_has_its_game_types_as_bytes() {
    let s = in_play();
    let mut w = Writer::new();
    w.varint(0);
    w.string("minecraft:overworld");
    // 26.4: the game type a VarInt, the previous one as id + 1 (0 for none).
    w.varint(1);
    w.varint(0);
    w.bool(true);
    w.bool(false);
    w.varint(0);
    w.varint(63);
    w.i8(3);
    let sent = s
        .clientbound(&body(packet_ids::play::clientbound::RESPAWN, &w.data))
        .unwrap()
        .unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    let mut e = Writer::new();
    e.varint(0);
    e.string("minecraft:overworld");
    e.i64(0);
    e.u8(1);
    e.u8(0xff);
    e.bool(false);
    e.bool(true);
    e.bool(false);
    e.varint(0);
    e.varint(63);
    e.i8(3);
    assert_eq!(r.rest(), &e.data[..]);
}

#[test]
fn a_26_2_clients_stats_and_map_decorations_take_its_registry_ids() {
    let s = in_play();
    // custom stat bell_ring: 71 pinned, 70 in 26.2.
    let sent = s
        .clientbound(&body(
            packet_ids::play::clientbound::AWARD_STATS,
            &[1, 8, 71, 5],
        ))
        .unwrap()
        .unwrap();
    assert_eq!(&sent[1..], &[1, 8, 70, 5]);
    // A decoration 26.2 lacks (abandoned_camp, 35 pinned) is not drawn; banner_black (25) keeps its id.
    let map = |kind: i32| {
        play::Clientbound::MapItemData(play::MapItemData {
            map_id: 1,
            scale: 0,
            locked: false,
            decorations: Some(vec![play::MapDecoration {
                kind,
                x: 1,
                y: 2,
                rot: 3,
                name: None,
            }]),
            patch: None,
        })
        .encode()
    };
    let sent = s.clientbound(&map(25)).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    match play::MapItemData::read(&mut r) {
        Ok(m) => assert_eq!(m.decorations.unwrap().len(), 1),
        Err(e) => panic!("{e}"),
    }
    let sent = s.clientbound(&map(35)).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    assert_eq!(
        play::MapItemData::read(&mut r)
            .unwrap()
            .decorations
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn the_recipe_packets_of_a_1_21_1_client_are_not_passed_on() {
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let key = |id: i32| {
        let mut w = Writer::new();
        if id == 34 {
            w.varint(2);
        }
        w.string("minecraft:oak_planks");
        if id == 34 {
            w.bool(false);
        }
        w.data
    };
    // place_recipe is 34 and recipe_book_seen_recipe 41 in 1.21.1 (packets report); both name the recipe by key.
    assert_eq!(s.serverbound(34, key(34)).unwrap(), None);
    assert_eq!(s.serverbound(41, key(41)).unwrap(), None);
    // The settings packet is laid out alike and goes on (40 in 1.21.1, 47 pinned).
    assert_eq!(
        s.serverbound(40, vec![0, 1, 0]).unwrap(),
        Some((
            packet_ids::play::serverbound::RECIPE_BOOK_CHANGE_SETTINGS,
            vec![0, 1, 0]
        ))
    );
}

#[test]
fn a_26_2_digging_action_past_0_is_one_up() {
    let s = in_play();
    let action = |n: i32| {
        let mut w = Writer::new();
        w.varint(n);
        w.i64(crate::buf::pack_block_pos([1, 2, 3]));
        w.u8(1);
        w.varint(9);
        // player_action: 41 in both.
        let (id, payload) = s.serverbound(41, w.data).unwrap().unwrap();
        assert_eq!(id, packet_ids::play::serverbound::PLAYER_ACTION);
        match play::Serverbound::decode(id, &payload).unwrap() {
            play::Serverbound::PlayerAction(p) => {
                assert_eq!((p.pos, p.direction, p.sequence), ([1, 2, 3], 1, 9));
                p.action
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(action(0), 0); // start destroying
    assert_eq!(action(1), 2); // abort: 1 in 26.2, 2 in 26.3
    assert_eq!(action(2), 3); // stop destroying
    assert_eq!(action(6), 8); // swap held items: 6 in 26.2, 8 in 26.4
}

#[test]
fn a_26_3_swap_and_stab_are_one_up() {
    let s = ClientSession::new(ServerVersion::V26_3);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let action = |n: i32| {
        let mut w = Writer::new();
        w.varint(n);
        w.i64(crate::buf::pack_block_pos([1, 2, 3]));
        w.u8(1);
        w.varint(9);
        let sent = ServerVersion::V26_3
            .serverbound_id(State::Play, packet_ids::play::serverbound::PLAYER_ACTION)
            .unwrap();
        let (id, payload) = s.serverbound(sent, w.data).unwrap().unwrap();
        match play::Serverbound::decode(id, &payload).unwrap() {
            play::Serverbound::PlayerAction(p) => p.action,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(action(1), 1); // change_destroy_direction, same in both
    assert_eq!(action(5), 5); // release_use_item, same in both
    assert_eq!(action(7), 8); // swap held items: 7 in 26.3, 8 in 26.4
    assert_eq!(action(8), 9); // stab: 8 in 26.3, 9 in 26.4
}

/// An older client follows each accepted teleport with a move to the same place; 26.3 doesn't (its
/// accept carries the place), and two moves in one client tick are kicked as invalid movement.
#[test]
fn the_move_an_older_client_sends_after_accepting_a_teleport_is_not_passed_on() {
    let s = in_play();
    let p = play::Clientbound::PlayerPosition(play::PlayerPosition {
        teleport: 1,
        position: [100.5, 46.0, 100.5],
        delta: [0.0; 3],
        yaw: 180.0,
        pitch: 0.0,
        relatives: 0,
    });
    s.clientbound(&p.encode()).unwrap().unwrap();
    let mut w = Writer::new();
    w.varint(1);
    s.serverbound(0, w.data).unwrap().unwrap();
    let pos_rot = |x: f64| {
        let mut w = Writer::new();
        for v in [x, 46.0, 100.5] {
            w.f64(v);
        }
        w.f32(180.0);
        w.f32(0.0);
        w.u8(1);
        w.data
    };
    // move_player_pos_rot: 31 in both. The echo of the accepted place is not sent on...
    assert!(s.serverbound(31, pos_rot(100.5)).unwrap().is_none());
    // ...but the client's next real move is.
    assert!(s.serverbound(31, pos_rot(100.5)).unwrap().is_some());
    assert!(s.serverbound(31, pos_rot(101.0)).unwrap().is_some());
}

/// A 26.2 session that sent teleport 1 to (100.5, 46, 100.5), yaw 180, and read the client's accept.
fn accepted_teleport() -> ClientSession {
    let s = in_play();
    let p = play::Clientbound::PlayerPosition(play::PlayerPosition {
        teleport: 1,
        position: [100.5, 46.0, 100.5],
        delta: [0.0; 3],
        yaw: 180.0,
        pitch: 0.0,
        relatives: 0,
    });
    s.clientbound(&p.encode()).unwrap().unwrap();
    // accept_teleportation: 0 in both.
    s.serverbound(0, vec![1]).unwrap().unwrap();
    s
}

/// move_player_pos_rot (31 in both) to (x, 46, 100.5), yaw 180, pitch 0, on the ground.
fn pos_rot(x: f64) -> Vec<u8> {
    let mut w = Writer::new();
    for v in [x, 46.0, 100.5] {
        w.f64(v);
    }
    w.f32(180.0);
    w.f32(0.0);
    w.u8(1);
    w.data
}

#[test]
fn the_echo_move_is_dropped_with_other_packets_between_it_and_the_accept() {
    let s = accepted_teleport();
    // keep_alive (28 in both) and a main-hand swing (63 in 26.2, 26.3's punch 46) come first.
    assert_eq!(
        s.serverbound(28, vec![0; 8]).unwrap(),
        Some((28, vec![0; 8]))
    );
    assert_eq!(s.serverbound(63, vec![0]).unwrap(), Some((46, Vec::new())));
    assert_eq!(s.serverbound(31, pos_rot(100.5)).unwrap(), None);
    // The echo came: the same place again is a move of its own.
    assert!(s.serverbound(31, pos_rot(100.5)).unwrap().is_some());
}

#[test]
fn a_move_other_than_the_echo_goes_on_and_ends_the_wait_for_it() {
    let s = accepted_teleport();
    assert_eq!(
        s.serverbound(31, pos_rot(101.0)).unwrap(),
        Some((31, pos_rot(101.0)))
    );
    // Back at the accepted place a tick later: a real move, passed on.
    assert_eq!(
        s.serverbound(31, pos_rot(100.5)).unwrap(),
        Some((31, pos_rot(100.5)))
    );
    // A turn (move_player_rot: 32 in both) ends the wait too.
    let s = accepted_teleport();
    let mut w = Writer::new();
    w.f32(90.0);
    w.f32(0.0);
    w.u8(1);
    assert!(s.serverbound(32, w.data).unwrap().is_some());
    assert!(s.serverbound(31, pos_rot(100.5)).unwrap().is_some());
}

/// A session of `version` in play, its `minecraft:enchantment` registry sent as aqua_affinity, lunge,
/// mending (pinned 0, 1, 2).
fn with_enchantments(version: ServerVersion) -> ClientSession {
    let s = ClientSession::new(version);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    s.clientbound(&body(
        packet_ids::configuration::clientbound::REGISTRY_DATA,
        &enchantments(&[
            "minecraft:aqua_affinity",
            "minecraft:lunge",
            "minecraft:mending",
        ]),
    ))
    .unwrap()
    .unwrap();
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    s
}

fn enchantments(names: &[&str]) -> Vec<u8> {
    let mut w = Writer::new();
    configuration::RegistryData::write(
        &configuration::RegistryData {
            registry: "minecraft:enchantment".into(),
            entries: names
                .iter()
                .map(|n| configuration::RegistryEntry {
                    id: (*n).into(),
                    data: None,
                })
                .collect(),
        },
        &mut w,
    );
    w.data
}

/// 1.21.1 has no lunge: its mending is 1, 26.3's 2.
#[test]
fn a_1_21_1_creative_stack_takes_the_pinned_enchantment_after_one_it_lacks() {
    use crate::item::{Component, component};
    let s = with_enchantments(ServerVersion::V1_21_1);
    // set_creative_mode_slot (50 in 1.21.1): slot 36, one diamond_sword (838 in 1.21.1) with one
    // component, enchantments (9 in 1.21.1): mending (1) at level 3, shown in the tooltip.
    let mut w = Writer::new();
    w.i16(36);
    for v in [1, 838, 1, 0, 9, 1, 1, 3] {
        w.varint(v);
    }
    w.bool(true);
    let (id, payload) = s.serverbound(50, w.data).unwrap().unwrap();
    assert_eq!(id, 57);
    let play::Serverbound::SetCreativeModeSlot(p) =
        play::Serverbound::decode(id, &payload).unwrap()
    else {
        panic!("not a creative slot");
    };
    let stack = p.item.unwrap();
    // diamond_sword: 1073 in 26.4; enchantments: component 13.
    assert_eq!(stack.item, 1073);
    assert_eq!(
        stack.component(component::ENCHANTMENTS),
        Some(&Component::Enchantments(vec![(2, 3)]))
    );
}

/// A pig's saddle reaches a client through 1.21.4 as the boolean that release reads (17), after the set_equipment
/// whose only slot, the saddle, it has no slot for (so nothing else is sent). A 1.21.5 client gets the slot itself.
#[test]
fn a_saddle_reaches_a_client_through_1_21_4_as_the_boolean_it_reads() {
    use crate::adapter::pinned_ids::entity_type as entity;
    use crate::item::Stack;
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 42,
        uuid: 7,
        kind: entity::PIG,
        position: [0.0; 3],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    });
    let saddle = play::Clientbound::SetEquipment(play::SetEquipment {
        id: 42,
        slots: vec![(7, Some(Stack::new(1, 1)))],
    });
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    s.clientbound(&add.encode()).unwrap().unwrap();
    // Entity 42 as a VarInt, boolean 17 (serializer 8) set to true, the end of the list.
    let mapped = ServerVersion::V1_21_4
        .clientbound_id_down(State::Play, packet_ids::play::clientbound::SET_ENTITY_DATA)
        .unwrap();
    assert_eq!(
        s.clientbound_all(&saddle.encode()).unwrap(),
        [body(mapped, &[0x2a, 0x11, 0x08, 0x01, 0xff])]
    );
    let s = ClientSession::new(ServerVersion::V1_21_5);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    s.clientbound(&add.encode()).unwrap().unwrap();
    assert_eq!(s.clientbound_all(&saddle.encode()).unwrap().len(), 1);
}

/// A horse's saddle reaches a client through 1.21.4 as bit 4 of its flags byte (index 17), after the set_equipment
/// (which has no saddle slot for it), and stays through a later flags update; a new add_entity of the same id
/// (a level change) starts without it.
#[test]
fn a_horses_saddle_stays_a_flags_bit_for_a_client_through_1_21_4() {
    use crate::adapter::pinned_ids::entity_type as entity;
    use crate::item::Stack;
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 42,
        uuid: 7,
        kind: entity::HORSE,
        position: [0.0; 3],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    })
    .encode();
    let flags = |value: i8| {
        play::Clientbound::SetEntityData(play::SetEntityData {
            id: 42,
            // 26.3's index of the horse flags: 26.1 inserted a second AgeableMob boolean before it (17 in 1.21.4).
            values: vec![(18, serializer::BYTE, Value::Byte(value))],
        })
        .encode()
    };
    let saddle = |item: Option<Stack>| {
        play::Clientbound::SetEquipment(play::SetEquipment {
            id: 42,
            slots: vec![(7, item)],
        })
        .encode()
    };
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    s.clientbound(&add).unwrap().unwrap();
    // The byte before the list's end marker (0xff) is the flags.
    let flags_of = |sent: &[u8]| sent[sent.len() - 2];
    // Entity 42 as a VarInt, index 17 (0x11), the byte serializer (0), the saddle bit, the end.
    let mapped = ServerVersion::V1_21_4
        .clientbound_id_down(State::Play, packet_ids::play::clientbound::SET_ENTITY_DATA)
        .unwrap();
    assert_eq!(
        s.clientbound_all(&saddle(Some(Stack::new(1, 1)))).unwrap(),
        [body(mapped, &[0x2a, 0x11, 0x00, 0x04, 0xff])]
    );
    // A later update of the flags (tamed, 2) keeps the saddle bit.
    let sent = s.clientbound(&flags(2)).unwrap().unwrap();
    assert_eq!(flags_of(&sent), 2 | 4);
    // Taking the saddle off clears the bit and keeps the tamed one.
    assert_eq!(
        s.clientbound_all(&saddle(None)).unwrap(),
        [body(mapped, &[0x2a, 0x11, 0x00, 0x02, 0xff])]
    );
    // Saddled again, then the entity is added again (a level change): no saddle until the next equipment.
    s.clientbound_all(&saddle(Some(Stack::new(1, 1)))).unwrap();
    s.clientbound(&add).unwrap().unwrap();
    let sent = s.clientbound(&flags(2)).unwrap().unwrap();
    assert_eq!(flags_of(&sent), 2);
}

/// set_equipment with a saddle is read back and written again in the client's ids for clients through
/// 1.21.6 (they have no saddle slot): its enchantments are renumbered once, not twice.
#[test]
fn a_1_21_1_client_is_sent_its_own_enchantment_once() {
    use crate::item::{Component, Stack, component};
    let s = with_enchantments(ServerVersion::V1_21_1);
    let mut sword = Stack::new(1073, 1);
    sword.added.push((
        component::ENCHANTMENTS,
        Component::Enchantments(vec![(2, 3)]),
    ));
    let p = play::Clientbound::SetEquipment(play::SetEquipment {
        id: 4,
        // Main hand, and the saddle slot (7) 1.21.6 lacks.
        slots: vec![(0, Some(sword)), (7, Some(Stack::new(1073, 1)))],
    });
    let sent = s.clientbound(&p.encode()).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    // set_equipment: 91 in 1.21.1; entity 4, main hand (0, the last slot: the saddle is left out).
    assert_eq!(r.varint().unwrap(), 91);
    assert_eq!(r.varint().unwrap(), 4);
    assert_eq!(r.u8().unwrap(), 0);
    let stack = {
        let _up = ids::renumbering(ServerVersion::V1_21_1.ids().unwrap(), Way::Up);
        crate::item::Slot::read(&mut r).unwrap().unwrap()
    };
    // Mending is 1 in the client's numbering (renumbered twice, it was left out).
    assert_eq!(
        stack.component(component::ENCHANTMENTS),
        Some(&Component::Enchantments(vec![(1, 3)]))
    );
}

#[test]
fn a_registry_sent_again_without_removed_entries_is_no_longer_renumbered() {
    use ids::SyncedIds;
    let s = with_enchantments(ServerVersion::V1_21_1);
    let down = |id| {
        let maps = s.synced.lock().unwrap().clone();
        maps.down("minecraft:enchantment", id)
    };
    assert_eq!(down(2), Some(1));
    // A second configuration: the registry comes without lunge, nothing is removed from it.
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    let again = enchantments(&["minecraft:aqua_affinity", "minecraft:mending"]);
    let sent = s
        .clientbound(&body(
            packet_ids::configuration::clientbound::REGISTRY_DATA,
            &again,
        ))
        .unwrap()
        .unwrap();
    // registry_data: 7 in 1.21.1, sent as it is.
    assert_eq!(sent, body(7, &again));
    assert_eq!(down(2), Some(2));
}

/// A session of `version` in play after the server sent each of `registries` (name, entries by pinned id).
fn with_registries(version: ServerVersion, registries: &[(&str, &[&str])]) -> ClientSession {
    let s = ClientSession::new(version);
    s.writing
        .store(to_u8(State::Configuration), Ordering::Release);
    for (name, entries) in registries {
        let mut w = Writer::new();
        configuration::RegistryData::write(
            &configuration::RegistryData {
                registry: (*name).into(),
                entries: entries
                    .iter()
                    .map(|n| configuration::RegistryEntry {
                        id: (*n).into(),
                        data: None,
                    })
                    .collect(),
            },
            &mut w,
        );
        s.clientbound(&body(
            packet_ids::configuration::clientbound::REGISTRY_DATA,
            &w.data,
        ))
        .unwrap();
    }
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    s
}

#[test]
fn transformer_components_follow_the_filtered_26_3_registry() {
    use crate::item::{Component, Slot, Stack, component};
    let s = with_registries(
        ServerVersion::V26_3,
        &[(
            "minecraft:block_transformer",
            &["minecraft:axe", "minecraft:honeycomb", "minecraft:shovel"],
        )],
    );
    let maps = s.synced.lock().unwrap().clone();
    let table = ServerVersion::V26_3.ids().unwrap();
    let send = |id| {
        let _down = ids::renumbering(table, Way::Down);
        let _maps = ids::synced(maps.clone());
        let mut stack = Stack::new(1, 1);
        stack
            .added
            .push((component::BLOCK_TRANSFORMER, Component::Raw(vec![id])));
        let mut w = Writer::new();
        Slot::write(&Some(stack), &mut w);
        w.data
    };
    assert_eq!(send(1), [1, 1, 0, 0]);
    let shovel = send(2);
    assert_eq!(shovel, [1, 1, 1, 0, 43, 1]);
    let _up = ids::renumbering(table, Way::Up);
    let _maps = ids::synced_reading(maps);
    let stack = Slot::read(&mut Reader::new(&shovel)).unwrap().unwrap();
    assert_eq!(
        stack.component(component::BLOCK_TRANSFORMER),
        Some(&Component::Raw(vec![2]))
    );
}

/// The cat and frog variants of 26.3's registries are numbered by file name. 1.20.5 to 1.21.4 have both
/// registries built in (no registry_data is sent, they are in the release's `ABSENT`) and number them in
/// `CatVariants` / `FrogVariants` order: the vanilla `registries.json` reports of 1.20.6, 1.21.1, 1.21.3 and 1.21.4
/// all list tabby, black, red, siamese, british_shorthair, calico, persian, ragdoll, white, jellie, all_black and
/// temperate, warm, cold. A warm frog (pinned 2) was read as cold and every cat as another coat.
#[test]
fn a_cat_or_frog_variant_takes_the_built_in_number_of_a_client_through_1_21_4() {
    const CATS: [&str; 11] = [
        "minecraft:all_black",
        "minecraft:black",
        "minecraft:british_shorthair",
        "minecraft:calico",
        "minecraft:jellie",
        "minecraft:persian",
        "minecraft:ragdoll",
        "minecraft:red",
        "minecraft:siamese",
        "minecraft:tabby",
        "minecraft:white",
    ];
    const FROGS: [&str; 3] = ["minecraft:cold", "minecraft:temperate", "minecraft:warm"];
    let registries: [(&str, &[&str]); 2] = [
        ("minecraft:cat_variant", &CATS),
        ("minecraft:frog_variant", &FROGS),
    ];
    let tail = |s: &ClientSession, kind, id| {
        let data = play::Clientbound::SetEntityData(play::SetEntityData {
            id: 9,
            values: vec![(22, kind, Value::Id(id))],
        })
        .encode();
        let sent = s.clientbound(&data).unwrap().unwrap();
        sent[sent.len() - 2..].to_vec()
    };
    for version in [
        ServerVersion::V1_20_6,
        ServerVersion::V1_21_1,
        ServerVersion::V1_21_3,
        ServerVersion::V1_21_4,
    ] {
        let s = with_registries(version, &registries);
        // cold, temperate, warm -> 2, 0, 1
        for (pinned, own) in [(0, 2), (1, 0), (2, 1)] {
            assert_eq!(
                tail(&s, serializer::FROG_VARIANT, pinned),
                [own, 0xff],
                "frog {pinned} {version:?}"
            );
        }
        // all_black, red, tabby, white -> 10, 2, 0, 8
        for (pinned, own) in [(0, 10), (7, 2), (9, 0), (10, 8)] {
            assert_eq!(
                tail(&s, serializer::CAT_VARIANT, pinned),
                [own, 0xff],
                "cat {pinned} {version:?}"
            );
        }
    }
    // 1.21.5 synchronises both registries: the server's numbering stands.
    let s = with_registries(ServerVersion::V1_21_5, &registries);
    assert_eq!(tail(&s, serializer::FROG_VARIANT, 2), [2, 0xff]);
    assert_eq!(tail(&s, serializer::CAT_VARIANT, 9), [9, 0xff]);
}

/// `LevelEvent` 1010 (`JUKEBOX_SONG`'s start) carries the song's id: the registry id of a 1.21 to 26.1 client's
/// `jukebox_song` registry, which lacks `bounce` (and for 1.21.1 to 1.21.6 `lava_chicken` and `tears`) and so
/// numbers the entries after it one lower; the record item's id for 1.20.5/1.20.6, whose `LevelEventHandler`
/// still reads `Item.byId(data)` (the registry came with 1.21). Item ids from the 1.20.6 `registries.json`.
#[test]
fn a_jukebox_song_event_names_the_song_or_record_the_client_numbers() {
    let songs: &[&str] = &[
        "minecraft:11",
        "minecraft:bounce",
        "minecraft:cat",
        "minecraft:creator",
        "minecraft:relic",
    ];
    let event = |s: &ClientSession, kind, data| {
        let packet = play::Clientbound::LevelEvent(play::LevelEvent {
            kind,
            pos: [1, 2, 3],
            data,
            global: false,
        })
        .encode();
        let sent = s.clientbound(&packet).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        let _kind = r.i32().unwrap();
        let _pos = crate::buf::Pos::read(&mut r).unwrap();
        r.i32().unwrap()
    };
    for version in [ServerVersion::V1_21_1, ServerVersion::V1_21_8] {
        let s = with_registries(version, &[("minecraft:jukebox_song", songs)]);
        assert_eq!(event(&s, 1010, 0), 0, "{version:?}");
        assert_eq!(event(&s, 1010, 2), 1, "cat {version:?}");
        assert_eq!(event(&s, 1010, 4), 3, "relic {version:?}");
        // Other events keep their data.
        assert_eq!(event(&s, 1011, 4), 4, "{version:?}");
    }
    // 26.2 lacks nothing.
    let s = with_registries(ServerVersion::V26_2, &[("minecraft:jukebox_song", songs)]);
    assert_eq!(event(&s, 1010, 4), 4);
    let s = with_registries(ServerVersion::V1_20_6, &[("minecraft:jukebox_song", songs)]);
    assert_eq!(event(&s, 1010, 0), 1178, "music_disc_11");
    assert_eq!(event(&s, 1010, 2), 1169, "music_disc_cat");
    assert_eq!(event(&s, 1010, 4), 1181, "music_disc_relic");
    // creator is no disc of 1.20.6: it plays nothing (the first item, air).
    assert_eq!(event(&s, 1010, 3), 0);
    assert_eq!(event(&s, 1011, 4), 4);
}

/// 26.3 numbers `instrument` by file name (admire, call, dream, feel, ponder, seek, sing, yearn). 1.20.5 to 1.21.1
/// have the registry built in, in the order of their `registries.json` reports (ponder, sing, seek, feel, admire,
/// call, yearn, dream), and no registry_data is sent: a goat horn's `instrument` component named the wrong horn.
#[test]
fn a_goat_horn_names_the_instrument_a_client_through_1_21_1_numbers() {
    use crate::item::{Component, Stack, component};
    const INSTRUMENTS: [&str; 8] = [
        "minecraft:admire_goat_horn",
        "minecraft:call_goat_horn",
        "minecraft:dream_goat_horn",
        "minecraft:feel_goat_horn",
        "minecraft:ponder_goat_horn",
        "minecraft:seek_goat_horn",
        "minecraft:sing_goat_horn",
        "minecraft:yearn_goat_horn",
    ];
    for version in [ServerVersion::V1_20_6, ServerVersion::V1_21_1] {
        let s = with_registries(version, &[("minecraft:instrument", &INSTRUMENTS)]);
        let mut horn = Stack::new(1050, 1);
        horn.added
            .push((component::INSTRUMENT, Component::Instrument(0)));
        let mut yearn = Stack::new(1050, 1);
        yearn
            .added
            .push((component::INSTRUMENT, Component::Instrument(7)));
        let p = play::Clientbound::SetEquipment(play::SetEquipment {
            id: 4,
            slots: vec![(1, Some(horn)), (0, Some(yearn))],
        });
        let sent = s.clientbound(&p.encode()).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        assert_eq!(r.varint().unwrap(), 4);
        let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
        assert_eq!(r.u8().unwrap(), 1 | 0x80);
        let admire = crate::item::Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.u8().unwrap(), 0);
        let yearn = crate::item::Slot::read(&mut r).unwrap().unwrap();
        // admire is 4 and yearn 6 in the client's order (the component is the id plus one on the wire).
        assert_eq!(
            admire.component(component::INSTRUMENT),
            Some(&Component::Instrument(4)),
            "{version:?}"
        );
        assert_eq!(
            yearn.component(component::INSTRUMENT),
            Some(&Component::Instrument(6)),
            "{version:?}"
        );
    }
    // A client of 1.21.3 synchronises the registry: the server's numbering stands.
    let s = with_registries(
        ServerVersion::V1_21_3,
        &[("minecraft:instrument", &INSTRUMENTS)],
    );
    let mut horn = Stack::new(1050, 1);
    horn.added
        .push((component::INSTRUMENT, Component::Instrument(4)));
    let p = play::Clientbound::SetEquipment(play::SetEquipment {
        id: 4,
        slots: vec![(0, Some(horn))],
    });
    let sent = s.clientbound(&p.encode()).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap();
    r.varint().unwrap();
    r.u8().unwrap();
    let _up = ids::renumbering(ServerVersion::V1_21_3.ids().unwrap(), Way::Up);
    let horn = crate::item::Slot::read(&mut r).unwrap().unwrap();
    assert_eq!(
        horn.component(component::INSTRUMENT),
        Some(&Component::Instrument(4))
    );
}

/// The enchanting table's data slots 4 to 6 hold the registry id of the enchantment each offer's clue shows
/// (`EnchantmentMenu.enchantClue`, -1 for none), 7 to 9 the levels: the ids are the client's own numbering.
#[test]
fn an_enchanting_table_clue_names_the_enchantment_the_client_numbers() {
    use packet_ids::play::clientbound as cb;
    let enchantments: &[&str] = &[
        "minecraft:aqua_affinity",
        "minecraft:lunge",
        "minecraft:mending",
    ];
    let data = |s: &ClientSession, container: i32, slot: i16, value: i16| {
        let mut w = Writer::new();
        w.varint(container);
        w.i16(slot);
        w.i16(value);
        let sent = s
            .clientbound(&body(cb::CONTAINER_SET_DATA, &w.data))
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent[sent.len() - 4..]);
        (r.i16().unwrap(), r.i16().unwrap())
    };
    let open = |s: &ClientSession, container: i32, menu: i32| {
        let screen = play::Clientbound::OpenScreen(play::OpenScreen {
            container,
            menu,
            title: horizon_core::nbt::Tag::String("Enchant".into()),
        });
        s.clientbound(&screen.encode()).unwrap().unwrap();
    };
    for (version, mending, aqua) in [
        (ServerVersion::V1_21_1, 1, 0),
        (ServerVersion::V1_20_6, 40, 6),
    ] {
        let s = with_registries(version, &[("minecraft:enchantment", enchantments)]);
        open(&s, 3, ENCHANTMENT_MENU);
        assert_eq!(data(&s, 3, 4, 2), (4, mending), "{version:?}");
        assert_eq!(data(&s, 3, 6, 0), (6, aqua), "{version:?}");
        // lunge is no enchantment of these releases: no clue.
        assert_eq!(data(&s, 3, 5, 1), (5, -1), "{version:?}");
        // No offer, the cost and the level are not ids.
        assert_eq!(data(&s, 3, 4, -1), (4, -1), "{version:?}");
        assert_eq!(data(&s, 3, 0, 2), (0, 2), "{version:?}");
        assert_eq!(data(&s, 3, 7, 2), (7, 2), "{version:?}");
        // Another menu's data is its own.
        open(&s, 4, 15);
        assert_eq!(data(&s, 4, 4, 2), (4, 2), "{version:?}");
        assert_eq!(data(&s, 3, 4, 2), (4, 2), "{version:?} closed");
    }
}

/// A 1.21.3 session in play that was sent teleport 1 to (100.5, 46, 100.5), yaw 180, pitch 0.
fn teleported_1_21_3() -> ClientSession {
    let s = ClientSession::new(ServerVersion::V1_21_3);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let p = play::Clientbound::PlayerPosition(play::PlayerPosition {
        teleport: 1,
        position: [100.5, 46.0, 100.5],
        delta: [0.0; 3],
        yaw: 180.0,
        pitch: 0.0,
        relatives: 0,
    });
    s.clientbound(&p.encode()).unwrap().unwrap();
    s
}

/// 1.21.2 and 1.21.3 send the echo before the accept: move_player_pos_rot (29 in 1.21.3, 31 in 26.3),
/// accept_teleportation (0), then the tick's own move.
#[test]
fn a_1_21_3_echo_before_its_accept_is_dropped() {
    let s = teleported_1_21_3();
    assert_eq!(s.serverbound(29, pos_rot(100.5)).unwrap(), None);
    let (id, _) = s.serverbound(0, vec![1]).unwrap().unwrap();
    assert_eq!(id, 0);
    // The tick's move at the same place goes on: nothing waits after the accept.
    assert_eq!(
        s.serverbound(29, pos_rot(100.5)).unwrap(),
        Some((31, pos_rot(100.5)))
    );
}

#[test]
fn a_1_21_3_move_elsewhere_or_a_second_echo_before_the_accept_goes_on() {
    let s = teleported_1_21_3();
    // A move from before the client took the teleport.
    assert_eq!(
        s.serverbound(29, pos_rot(90.0)).unwrap(),
        Some((31, pos_rot(90.0)))
    );
    assert_eq!(s.serverbound(29, pos_rot(100.5)).unwrap(), None);
    // One echo per teleport.
    assert_eq!(
        s.serverbound(29, pos_rot(100.5)).unwrap(),
        Some((31, pos_rot(100.5)))
    );
}

/// 1.21.1 has no client_tick_end: one follows each of its moves. 26.3's client_tick_end is 13.
#[test]
fn a_1_21_1_move_is_followed_by_one_client_tick_end() {
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    // move_player_pos: 26 in 1.21.1, 30 in 26.3; x, y, z and the on-ground boolean.
    let mut w = Writer::new();
    for v in [1.0, 64.0, 2.0] {
        w.f64(v);
    }
    w.bool(true);
    let (id, _) = s.serverbound(26, w.data).unwrap().unwrap();
    assert_eq!(id, 30);
    assert_eq!(s.next_serverbound(), Some((13, Vec::new())));
    assert_eq!(s.next_serverbound(), None);
    // A keep-alive (24 in 1.21.1) is no move: nothing follows it.
    s.serverbound(24, vec![0; 8]).unwrap().unwrap();
    assert_eq!(s.next_serverbound(), None);
}

#[test]
fn a_1_21_4_move_is_followed_by_nothing() {
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    // move_player_pos: 28 in 1.21.4; x, y, z and the flags byte (on the ground).
    let mut w = Writer::new();
    for v in [1.0, 64.0, 2.0] {
        w.f64(v);
    }
    w.u8(1);
    let (id, _) = s.serverbound(28, w.data).unwrap().unwrap();
    assert_eq!(id, 30);
    assert_eq!(s.next_serverbound(), None);
}

#[test]
fn a_26_2_teleport_confirmation_states_where_the_teleport_put_the_client() {
    use play::relative as rel;
    let s = in_play();
    let teleport = |id: i32, position: [f64; 3], yaw: f32, relatives: i32| {
        let p = play::Clientbound::PlayerPosition(play::PlayerPosition {
            teleport: id,
            position,
            delta: [0.0; 3],
            yaw,
            pitch: 30.0,
            relatives,
        });
        s.clientbound(&p.encode()).unwrap().unwrap();
    };
    let accept = |id: i32| {
        let mut w = Writer::new();
        w.varint(id);
        // accept_teleportation: 0 in both.
        let (pinned, payload) = s.serverbound(0, w.data).unwrap().unwrap();
        assert_eq!(pinned, packet_ids::play::serverbound::ACCEPT_TELEPORTATION);
        match play::Serverbound::decode(pinned, &payload).unwrap() {
            play::Serverbound::AcceptTeleportation(p) => {
                assert_eq!(p.id, id);
                ([p.x, p.y, p.z], p.yaw, p.pitch)
            }
            other => panic!("{other:?}"),
        }
    };
    teleport(1, [8.5, -60.0, 8.5], 90.0, 0);
    assert_eq!(accept(1), ([8.5, -60.0, 8.5], 90.0, 30.0));
    // The client walks (move_player_pos: 30 in both), then is moved by (1, 2, 3) and turned by 10.
    let mut w = Writer::new();
    for v in [10.0, -60.0, 10.0] {
        w.f64(v);
    }
    w.u8(1);
    s.serverbound(30, w.data).unwrap().unwrap();
    teleport(
        2,
        [1.0, 2.0, 3.0],
        10.0,
        rel::X | rel::Y | rel::Z | rel::Y_ROT,
    );
    assert_eq!(accept(2), ([11.0, -58.0, 13.0], 100.0, 30.0));
    // An unknown id: where the client last was.
    assert_eq!(accept(7), ([11.0, -58.0, 13.0], 100.0, 30.0));
}

/// A client that never accepts gets only its last 64 teleports remembered, but accepting the last
/// one still lands where all of them, applied in order, put it (an old client applies each).
#[test]
fn a_teleport_let_go_of_still_counts_for_the_relative_ones_after_it() {
    use play::relative as rel;
    let s = in_play();
    let teleport = |id: i32, position: [f64; 3], yaw: f32, relatives: i32| {
        let p = play::Clientbound::PlayerPosition(play::PlayerPosition {
            teleport: id,
            position,
            delta: [0.0; 3],
            yaw,
            pitch: 0.0,
            relatives,
        });
        s.clientbound(&p.encode()).unwrap().unwrap();
    };
    teleport(1, [100.0, 64.0, 200.0], 10.0, 0);
    // 64 more, each one block east and turned by 2: with the first, 65 are sent.
    for id in 2..=65 {
        teleport(
            id,
            [1.0, 0.0, 0.0],
            2.0,
            rel::X | rel::Y | rel::Z | rel::Y_ROT,
        );
    }
    let mut w = Writer::new();
    w.varint(65);
    let (pinned, payload) = s.serverbound(0, w.data).unwrap().unwrap();
    match play::Serverbound::decode(pinned, &payload).unwrap() {
        play::Serverbound::AcceptTeleportation(p) => {
            assert_eq!(p.id, 65);
            assert_eq!([p.x, p.y, p.z], [164.0, 64.0, 200.0]);
            assert_eq!(p.yaw, 10.0 + 64.0 * 2.0);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn teleports_never_accepted_stay_capped_and_still_count_toward_the_place() {
    use play::relative as rel;
    let s = in_play();
    for id in 1..=200 {
        let p = play::Clientbound::PlayerPosition(play::PlayerPosition {
            teleport: id,
            position: [1.0, 0.0, 0.0],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: rel::X | rel::Y | rel::Z | rel::Y_ROT | rel::X_ROT,
        });
        s.clientbound(&p.encode()).unwrap().unwrap();
    }
    assert_eq!(s.teleports.lock().unwrap().len(), MAX_PENDING_TELEPORTS);
    // Accepting the last one applies all 200 moves of one block, the dropped ones included.
    let mut w = Writer::new();
    w.varint(200);
    let (pinned, payload) = s.serverbound(0, w.data).unwrap().unwrap();
    match play::Serverbound::decode(pinned, &payload).unwrap() {
        play::Serverbound::AcceptTeleportation(p) => assert_eq!(p.x, 200.0),
        other => panic!("{other:?}"),
    }
}

#[test]
fn block_states_the_client_lacks_get_a_stand_in() {
    let s = in_play();
    let update = |state: i32| {
        let p = play::Clientbound::BlockUpdate(play::BlockUpdate {
            pos: [1, 2, 3],
            state,
        });
        let sent = s.clientbound(&p.encode()).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        // block_update: 9 in 26.4, 8 in 26.2.
        assert_eq!(r.varint().unwrap(), 8);
        match play::Clientbound::decode(9, r.rest()).unwrap() {
            play::Clientbound::BlockUpdate(b) => b.state,
            other => panic!("{other:?}"),
        }
    };
    // chest's first state: 5543 in 26.4, 3987 in 26.2; grass_block 8 in both.
    assert_eq!(update(5543), 3987);
    assert_eq!(update(8), 8);
    // poplar_log axis=y (167, new in 26.3) shows as birch_log axis=y (146 in 26.4, 143 in 26.2).
    assert_eq!(update(167), 143);
    // shelf_mushroom (11640, new in 26.3) is solid: it shows as a brown_mushroom_block (9913 in 26.4, 7766 in
    // 26.2), not as the brown mushroom players would fall through.
    assert_eq!(update(11640), 7766);
}

#[test]
fn items_take_the_clients_ids_and_stand_ins() {
    use crate::item::Stack;
    let s = in_play();
    let slot = |item: i32| {
        let p = play::Clientbound::SetCursorItem(play::SetCursorItem {
            item: Some(Stack::new(item, 3)),
        });
        let sent = s.clientbound(&p.encode()).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        let mut payload = Reader::new(r.rest());
        crate::item::Slot::read(&mut payload).unwrap().unwrap().item
    };
    // diamond: 1035 in 26.4, 926 in 26.2.
    assert_eq!(slot(1035), 926);
    // poplar_planks (84, new in 26.3) shows as birch_planks (77 in 26.4, 65 in 26.2).
    assert_eq!(slot(84), 65);
    // ocean_monument_map (1263, new in 26.3) is a filled map: filled_map (1262 in 26.4, 1133 in 26.2).
    assert_eq!(slot(1263), 1133);
}

/// Every client through 1.21.6 was disconnected by the first equipment with a component ("NBT at byte 1"):
/// 1.21.6's step read the stacks, already in the client's ids, as pinned ones.
#[test]
fn equipment_with_components_reaches_every_older_client() {
    use crate::item::{Component, Stack, component};
    use horizon_core::nbt::Tag;
    let mut hat = Stack::new(1035, 1);
    hat.added.push((
        component::CUSTOM_NAME,
        Component::Text(Tag::String("Santa Hat".into())),
    ));
    hat.added
        .push((component::ENCHANTMENT_GLINT_OVERRIDE, Component::Bool(true)));
    let p = play::Clientbound::SetEquipment(play::SetEquipment {
        id: 4,
        slots: vec![(0, Some(hat.clone())), (5, Some(hat))],
    });
    for v in ServerVersion::ALL {
        if v == ServerVersion::Current || v.at_most(ServerVersion::V1_20_3) {
            continue;
        }
        let s = ClientSession::new(v);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        let sent = s.clientbound(&p.encode());
        assert!(matches!(sent, Ok(Some(_))), "{v:?}: {sent:?}");
    }
}

#[test]
fn an_entity_the_client_lacks_is_not_spawned() {
    let s = in_play();
    let add = |kind: i32| {
        play::Clientbound::AddEntity(play::AddEntity {
            id: 5,
            uuid: 1,
            kind,
            position: [0.0; 3],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        })
        .encode()
    };
    // cushion (33, new in 26.3) has no stand-in; poplar_boat (108) sails as birch_boat (12).
    assert_eq!(s.clientbound(&add(33)).unwrap(), None);
    let sent = s.clientbound(&add(108)).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    // add_entity: 1 in both.
    assert_eq!(r.varint().unwrap(), 1);
    match play::Clientbound::decode(1, r.rest()).unwrap() {
        play::Clientbound::AddEntity(e) => assert_eq!(e.kind, 12),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_creative_slot_from_the_client_takes_the_pinned_item() {
    let s = in_play();
    // set_creative_mode_slot: 26.2's 56 is 26.4's 57. Slot 36, three diamonds (926 in 26.2), no components.
    let mut w = Writer::new();
    w.i16(36);
    crate::item::DelimitedSlot::write(&Some(crate::item::Stack::new(926, 3)), &mut w);
    let (id, payload) = s.serverbound(56, w.data).unwrap().unwrap();
    assert_eq!(id, packet_ids::play::serverbound::SET_CREATIVE_MODE_SLOT);
    match play::Serverbound::decode(id, &payload).unwrap() {
        play::Serverbound::SetCreativeModeSlot(p) => {
            assert_eq!(p.item.map(|i| (i.item, i.count)), Some((1035, 3)));
        }
        other => panic!("{other:?}"),
    }
}

/// A client through 1.21.5 has no synchronised direction on hanging entities (1.21.6 added it at index 8):
/// an item frame's rotation (26.3's field 10) is its field 9 again and the direction is not sent. A real
/// 1.21.5 client left with "Invalid entity data item type for field 8" at the first item frame with an item.
#[test]
fn a_hanging_entitys_direction_is_not_sent_to_a_client_through_1_21_5() {
    use crate::adapter::pinned_ids::entity_type as entity;
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 469,
        uuid: 99,
        kind: entity::ITEM_FRAME,
        position: [85.5, 45.0, 69.5],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 1,
    });
    let data = play::Clientbound::SetEntityData(play::SetEntityData {
        id: 469,
        values: vec![
            (8, serializer::DIRECTION, Value::Id(1)),
            (10, serializer::INT, Value::Int(3)),
        ],
    });
    for (version, tail) in [
        // 1.21.6 has the direction: the rotation stays at 10.
        (ServerVersion::V1_21_6, &[10, 1, 3, 0xff][..]),
        // Entity id 469 as a VarInt, the rotation at 9 (an int, serializer 1), the end marker: nothing else.
        (ServerVersion::V1_21_5, &[0xd5, 0x03, 9, 1, 3, 0xff][..]),
        (ServerVersion::V1_21_4, &[0xd5, 0x03, 9, 1, 3, 0xff][..]),
        (ServerVersion::V1_21_1, &[0xd5, 0x03, 9, 1, 3, 0xff][..]),
        (ServerVersion::V1_20_6, &[0xd5, 0x03, 9, 1, 3, 0xff][..]),
    ] {
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        s.clientbound(&add.encode()).unwrap().unwrap();
        let sent = s.clientbound(&data.encode()).unwrap().unwrap();
        assert!(sent.ends_with(tail), "{version:?}: {sent:?}");
    }
}

/// 26.1's `spectate_entity` is its id 62 (the packets report: sign_update 61, spectate_entity 62, swing 63);
/// 26.3 has it as `spectator_action` at 63 (by network id, sign_update at 62).
#[test]
fn a_26_1_client_spectating_an_entity_reaches_the_server_by_network_id() {
    let s = ClientSession::new(ServerVersion::V26_1);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    s.entities.lock().unwrap().insert(7, (0, 0x42));
    let mut w = Writer::new();
    w.uuid(0x42);
    let (id, payload) = s.serverbound(62, w.data).unwrap().unwrap();
    assert_eq!(id, 63);
    // OptVarInt: the network id plus one.
    assert_eq!(payload, [8]);
    // An entity the client was never told of is dropped.
    let mut w = Writer::new();
    w.uuid(0x43);
    assert_eq!(s.serverbound(62, w.data).unwrap(), None);
    // The ids around it keep their numbers: 26.1's sign_update (61) is the pinned 62.
    assert_eq!(
        ServerVersion::V26_1.serverbound_id_up(State::Play, 61),
        Some(62)
    );
}

/// A real 1.20.6, 1.21.4 or 1.21.8 client given an absorption effect left with "Invalid entity data item type
/// for field 17 ... old=0(Byte), new=4.0(Float)": 26.3's Avatar has the main hand (15) and the skin parts (16),
/// its Player the absorption (17), the score (18) and the shoulders (19, 20); through 1.21.8 the Player has the
/// absorption (15), the score (16), the skin parts (17), the main hand (18) and the shoulders (19, 20, NBTs).
/// The local player is never sent an add_entity, so it is told apart by the login's entity id.
#[test]
fn a_player_s_own_fields_move_back_for_clients_through_1_21_8() {
    use crate::adapter::pinned_ids::entity_type as entity;
    let login = play::Clientbound::Login(play::Login {
        player_id: 7,
        hardcore: false,
        levels: vec!["minecraft:overworld".into()],
        max_players: 20,
        chunk_radius: 10,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: play::SpawnInfo {
            dimension_type: 0,
            dimension: "minecraft:overworld".into(),
            game_type: 1,
            previous_game_type: None,
            flat: true,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 63,
        },
        online_mode: true,
        enforces_secure_chat: false,
    });
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 9,
        uuid: 1,
        kind: entity::PLAYER,
        position: [0.0; 3],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    });
    let data = |id| {
        play::Clientbound::SetEntityData(play::SetEntityData {
            id,
            values: vec![
                (15, serializer::HUMANOID_ARM, Value::Id(1)),
                (16, serializer::BYTE, Value::Byte(0x7f)),
                (17, serializer::FLOAT, Value::Float(4.0)),
                (18, serializer::INT, Value::Int(5)),
                (19, serializer::OPTIONAL_UNSIGNED_INT, Value::Id(0)),
                (20, serializer::OPTIONAL_UNSIGNED_INT, Value::Id(0)),
            ],
        })
    };
    for version in [
        ServerVersion::V1_21_8,
        ServerVersion::V1_21_4,
        ServerVersion::V1_20_6,
    ] {
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        s.clientbound(&login.encode()).unwrap();
        s.clientbound(&add.encode()).unwrap();
        // main hand 18 (byte), skin parts 17 (byte), absorption 15 (float 4.0), score 16 (VarInt); then the
        // shoulders (19, 20), which carry no parrot: serializer 16 and an empty compound (0x0a, its end 0).
        let tail = [
            18, 0, 1, 17, 0, 0x7f, 15, 3, 0x40, 0x80, 0, 0, 16, 1, 5, 19, 16, 0x0a, 0, 20, 16,
            0x0a, 0, 0xff,
        ];
        for id in [7u8, 9] {
            let sent = s
                .clientbound(&data(i32::from(id)).encode())
                .unwrap()
                .unwrap();
            assert!(
                sent.ends_with(&[&[id][..], &tail[..]].concat()),
                "{version:?} {id}: {sent:?}"
            );
        }
    }
}

/// 1.21.10, 1.21.11 and 26.1 clients lack what 26.3 added: a new item or entity shows as its nearest older
/// equivalent (the way 26.2's and 1.21.8's tables do), not as nothing.
#[test]
fn a_1_21_10_to_26_1_client_is_shown_stand_ins_for_what_26_3_added() {
    use crate::item::Stack;
    for (version, planks, map) in [
        (ServerVersion::V1_21_10, 38, 1104),
        (ServerVersion::V1_21_11, 38, 1104),
        (ServerVersion::V26_1, 38, 1105),
    ] {
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        let slot = |item: i32| {
            let p = play::Clientbound::SetCursorItem(play::SetCursorItem {
                item: Some(Stack::new(item, 1)),
            });
            let sent = s.clientbound(&p.encode()).unwrap().unwrap();
            let mut r = Reader::new(&sent);
            r.varint().unwrap();
            let mut payload = Reader::new(r.rest());
            crate::item::Slot::read(&mut payload).unwrap().unwrap().item
        };
        // poplar_planks (84) is birch_planks, ocean_monument_map (1263) a filled_map
        assert_eq!(slot(84), planks, "{version:?}");
        assert_eq!(slot(1263), map, "{version:?}");
        let add = |kind: i32| {
            play::Clientbound::AddEntity(play::AddEntity {
                id: 5,
                uuid: 1,
                kind,
                position: [0.0; 3],
                velocity: [0.0; 3],
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: 0,
            })
            .encode()
        };
        // poplar_boat (108) sails as birch_boat (12); cushion (33) has no stand-in.
        let sent = s.clientbound(&add(108)).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        assert_eq!(play::AddEntity::read(&mut r).unwrap().kind, 12);
        assert_eq!(s.clientbound(&add(33)).unwrap(), None);
    }
}

/// `SoundSource.UI` (ordinal 10) first exists in 1.21.6: `FriendlyByteBuf.readEnum(SoundSource.class)` of
/// `ClientboundSoundPacket`, `ClientboundSoundEntityPacket` and `ClientboundStopSoundPacket` indexes
/// `getEnumConstants()` and throws for it on 1.21.5 and older, so those clients get `master` (0) instead.
#[test]
fn the_ui_sound_source_is_master_for_a_client_before_1_21_6() {
    let sound = |source| {
        play::Clientbound::Sound(play::Sound {
            sound: (-1, Some(("minecraft:ui.button.click".into(), None))),
            source,
            x: 1,
            y: 2,
            z: 3,
            volume: 1.0,
            pitch: 1.0,
            seed: 7,
        })
        .encode()
    };
    let entity = |source| {
        play::Clientbound::SoundEntity(play::SoundEntity {
            sound: (-1, Some(("minecraft:ui.button.click".into(), None))),
            source,
            id: 4,
            volume: 1.0,
            pitch: 1.0,
            seed: 7,
        })
        .encode()
    };
    let stop = |source| {
        play::Clientbound::StopSound(play::StopSound {
            source: Some(source),
            sound: None,
        })
        .encode()
    };
    for (version, expected) in [
        (ServerVersion::V1_20_2, 0),
        (ServerVersion::V1_20_3, 0),
        (ServerVersion::V1_20_6, 0),
        (ServerVersion::V1_21_1, 0),
        (ServerVersion::V1_21_3, 0),
        (ServerVersion::V1_21_4, 0),
        (ServerVersion::V1_21_5, 0),
        (ServerVersion::V1_21_6, 10),
        (ServerVersion::V1_21_11, 10),
    ] {
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        let read = |packet: Vec<u8>| {
            let sent = s.clientbound(&packet).unwrap().unwrap();
            let mut r = Reader::new(&sent);
            r.varint().unwrap();
            Reader::new(r.rest()).rest().to_vec()
        };
        let body = read(sound(10));
        let mut r = Reader::new(&body);
        let _holder = r.varint().unwrap();
        let _location = r.string(32767).unwrap();
        let _range = r.bool().unwrap();
        assert_eq!(r.varint().unwrap(), expected, "sound {version:?}");
        let body = read(entity(10));
        let mut r = Reader::new(&body);
        let _holder = r.varint().unwrap();
        let _location = r.string(32767).unwrap();
        let _range = r.bool().unwrap();
        assert_eq!(r.varint().unwrap(), expected, "sound_entity {version:?}");
        let body = read(stop(10));
        assert_eq!(body, [1, expected as u8], "stop_sound {version:?}");
        // A source the client has stays as it is.
        let body = read(stop(7));
        assert_eq!(body, [1, 7], "stop_sound {version:?}");
    }
}

/// A wolf variant is a registry-or-inline holder (the id plus one) for 1.21 to 1.21.4 and the id for the
/// rest: variant 2 ends the entity data as 3 or as 2.
#[test]
fn a_wolf_variant_is_a_holder_for_a_client_through_1_21_4() {
    let data = play::Clientbound::SetEntityData(play::SetEntityData {
        id: 9,
        values: vec![(22, serializer::WOLF_VARIANT, Value::Id(2))],
    })
    .encode();
    for (version, tail) in [
        (ServerVersion::V1_21_4, &[3, 0xff][..]),
        (ServerVersion::V1_21_3, &[3, 0xff][..]),
        (ServerVersion::V1_21_1, &[3, 0xff][..]),
        (ServerVersion::V1_21_5, &[2, 0xff][..]),
        (ServerVersion::V1_20_6, &[2, 0xff][..]),
    ] {
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        let sent = s.clientbound(&data).unwrap().unwrap();
        assert!(sent.ends_with(tail), "{version:?}: {sent:?}");
    }
}

/// An explosion's particle goes through the explode step, which reads it back in the client's layout and writes
/// it again: for a client through 1.21.8 `dragon_breath`, `effect`, `instant_effect` and `flash` carry no options
/// there either, so the sound after the particle stays where the client reads it.
#[test]
fn an_explosion_particle_keeps_no_options_for_a_client_through_1_21_8() {
    use crate::adapter::pinned_ids::particle_type;
    use crate::entity_data::{Particle, ParticleData as D};
    let send = |version, particle| {
        let packet = play::Clientbound::Explode(play::Explode {
            center: [1.0, 2.0, 3.0],
            radius: 3.0,
            block_count: 0,
            particle: Some(particle),
            sound: Some((-1, Some(("minecraft:entity.generic.explode".into(), None)))),
            block_particles: Vec::new(),
        })
        .encode();
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        s.clientbound(&packet).unwrap().unwrap()
    };
    for version in [ServerVersion::V1_21_5, ServerVersion::V1_21_8] {
        // A particle without options, as the reference: a one-byte id between the knockback flag and the sound.
        let reference = send(
            version,
            Particle {
                id: particle_type::EXPLOSION,
                data: None,
            },
        );
        for (id, data) in [
            (particle_type::DRAGON_BREATH, D::Scalar(1.0)),
            (particle_type::EFFECT, D::ColorPower(0x1122_3344, 1.0)),
            (
                particle_type::INSTANT_EFFECT,
                D::ColorPower(0x1122_3344, 1.0),
            ),
            (particle_type::FLASH, D::Color(0x1122_3344)),
        ] {
            let sent = send(
                version,
                Particle {
                    id,
                    data: Some(data),
                },
            );
            assert_eq!(sent.len(), reference.len(), "{version:?} {id}: {sent:?}");
            // everything after the particle id is the sound, which must come out whole
            let sound = &reference[27..];
            assert!(sent.ends_with(sound), "{version:?} {id}: {sent:?}");
        }
    }
}

/// Every particle with options, written for the clients before 1.21.2 (1.20.5 to 1.21.1 read the same bytes)
/// as their `ParticleTypes` read them, checked against the 1.20.6 and 1.21.1 client jars: the particle follows the
/// count, dust colours are three floats, `entity_effect` is one ARGB int, and `effect`, `instant_effect`,
/// `dragon_breath` and `flash` carry nothing. A particle they lack (`block_crumble`, `tinted_leaves`, `trail`)
/// is not sent. Each tail is the count (1), the particle's id and its options.
#[test]
fn an_explode_for_a_1_21_11_client_takes_its_particle_and_sound_ids() {
    use crate::adapter::ids::{self, Way};
    use crate::entity_data::{Particle, ParticleData as D};
    let packet = play::Clientbound::Explode(play::Explode {
        center: [1.0, 2.0, 3.0],
        radius: 3.0,
        block_count: 0,
        // 26.4's falling_dust (37) and entity.generic.explode (501).
        particle: Some(crate::entity_data::Particle {
            id: 37,
            data: Some(D::State(1000)),
        }),
        sound: Some((501, None)),
        block_particles: Vec::new(),
    })
    .encode();
    let s = ClientSession::new(ServerVersion::V1_21_11);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let sent = s.clientbound(&packet).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap(); // the packet id
    r.f64().unwrap();
    r.f64().unwrap();
    r.f64().unwrap();
    r.f32().unwrap(); // the radius
    r.i32().unwrap(); // the block count
    assert!(!r.bool().unwrap()); // no knockback
    // Back up through 1.21.11's numbering: the ids written must be its own.
    let _up = ids::renumbering(ServerVersion::V1_21_11.ids().unwrap(), Way::Up);
    let particle = Particle::read(&mut r).unwrap();
    assert_eq!(particle.id, 37);
    assert_eq!(particle.data, Some(D::State(1000)));
    let sound = play::SoundHolder::read(&mut r).unwrap();
    assert_eq!(sound, (501, None));
}

#[test]
fn an_explode_for_a_1_21_1_client_takes_its_particle_and_sound_ids() {
    use crate::entity_data::Particle;
    let packet = play::Clientbound::Explode(play::Explode {
        center: [1.0, 2.0, 3.0],
        radius: 2.0,
        block_count: 0,
        particle: Some(Particle { id: 30, data: None }),
        sound: Some((501, None)),
        block_particles: Vec::new(),
    })
    .encode();
    let s = ClientSession::new(ServerVersion::V1_21_1);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    let sent = s.clientbound(&packet).unwrap().unwrap();
    let mut r = Reader::new(&sent);
    r.varint().unwrap(); // the packet id, in 1.21.1's numbering
    r.f64().unwrap();
    r.f64().unwrap();
    r.f64().unwrap();
    r.f32().unwrap(); // strength
    assert_eq!(r.varint().unwrap(), 0); // no block records
    r.f32().unwrap();
    r.f32().unwrap();
    r.f32().unwrap(); // no motion
    assert_eq!(r.varint().unwrap(), 0); // block interaction
    // 1.21.1 numbers: explosion 22 (30 pinned), generic.explode 576 (501 pinned).
    assert_eq!((r.varint().unwrap(), r.varint().unwrap()), (22, 22));
    assert_eq!(r.varint().unwrap(), 577); // the sound, by id + 1
}

#[test]
fn particles_with_options_are_written_as_1_20_6_and_1_21_1_read_them() {
    use crate::entity_data::{Particle, ParticleData as D};
    let cases: [(i32, D, Option<&str>); 16] = [
        (1, D::State(1), Some(concat!("00000001", "01", "01"))),
        (2, D::State(1), Some(concat!("00000001", "02", "01"))),
        (37, D::State(1), Some(concat!("00000001", "1c", "01"))),
        (121, D::State(1), Some(concat!("00000001", "69", "01"))),
        (125, D::State(1), None),
        (
            28,
            D::Color(0x1122_3344),
            Some(concat!("00000001", "14", "11223344")),
        ),
        (47, D::Color(0x1122_3344), None),
        (53, D::Color(0x1122_3344), Some(concat!("00000001", "27"))),
        (
            21,
            D::ColorScale(0x0011_2233, 1.0),
            Some(concat!(
                "00000001", "0d", "3d888889", "3e088889", "3e4ccccd", "3f800000"
            )),
        ),
        (
            22,
            D::ColorScale2(0x0011_2233, 0x0044_5566, 1.0),
            Some(concat!(
                "00000001", "0e", "3d888889", "3e088889", "3e4ccccd", "3e888889", "3eaaaaab",
                "3ecccccd", "3f800000"
            )),
        ),
        (
            23,
            D::ColorPower(0x1122_3344, 1.0),
            Some(concat!("00000001", "0f")),
        ),
        (
            57,
            D::ColorPower(0x1122_3344, 1.0),
            Some(concat!("00000001", "2b")),
        ),
        (15, D::Scalar(1.0), Some(concat!("00000001", "07"))),
        (
            49,
            D::Scalar(0.5),
            Some(concat!("00000001", "23", "3f000000")),
        ),
        (115, D::Delay(3), Some(concat!("00000001", "63", "03"))),
        (60, D::Trail([1.0, 2.0, 3.0], 0x1122_3344, 20), None),
    ];
    for version in [ServerVersion::V1_20_6, ServerVersion::V1_21_1] {
        for (id, data, tail) in &cases {
            let packet = play::Clientbound::LevelParticles(play::LevelParticles {
                particle: Particle {
                    id: *id,
                    data: Some(data.clone()),
                },
                override_limiter: false,
                always_show: false,
                pos: [0.0; 3],
                dist: [0.0; 3],
                max_speed: [0.0; 3],
                count: 1,
                randomization: 0,
            })
            .encode();
            let s = ClientSession::new(version);
            s.reading.store(to_u8(State::Play), Ordering::Release);
            s.writing.store(to_u8(State::Play), Ordering::Release);
            let sent = s.clientbound(&packet).unwrap();
            let hex = sent.map(|b| b.iter().map(|x| format!("{x:02x}")).collect::<String>());
            match (tail, hex) {
                (Some(tail), Some(hex)) => {
                    // packet id, long distance flag, 3 doubles, 4 floats: 1 + 1 + 24 + 16 bytes of 2 digits
                    assert!(hex.starts_with("2900"), "{version:?} {id}: {hex}");
                    assert_eq!(&hex[(1 + 1 + 24 + 16) * 2..], *tail, "{version:?} {id}");
                }
                (None, None) => {}
                (tail, hex) => panic!("{version:?} {id}: {hex:?}, expected {tail:?}"),
            }
        }
    }
}

/// 1.21.9 gave `effect`, `instant_effect` and `dragon_breath` their options and `flash` its colour; 1.21.8 and
/// older read none (1.21.5 and 1.21.8 shown, as numbered there).
#[test]
fn effect_and_flash_options_start_with_1_21_9() {
    use crate::entity_data::{Particle, ParticleData as D};
    let send = |version, id, data| {
        let packet = play::Clientbound::LevelParticles(play::LevelParticles {
            particle: Particle {
                id,
                data: Some(data),
            },
            override_limiter: false,
            always_show: false,
            pos: [0.0; 3],
            dist: [0.0; 3],
            max_speed: [0.0; 3],
            count: 1,
            randomization: 0,
        })
        .encode();
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        let sent = s.clientbound(&packet).unwrap().unwrap();
        sent[sent.len() - 4..].to_vec()
    };
    let power = D::ColorPower(0x1122_3344, 1.0);
    let tail = |version, id, data| {
        let t = send(version, id, data);
        t.iter().map(|x| format!("{x:02x}")).collect::<String>()
    };
    // plain: the count and the particle id are the last bytes; with options the colour and power follow
    assert_eq!(tail(ServerVersion::V1_21_5, 23, power.clone()), "0000010f");
    assert_eq!(tail(ServerVersion::V1_21_8, 15, D::Scalar(1.0)), "00000107");
    assert_eq!(tail(ServerVersion::V1_21_8, 53, D::Color(7)), "00000129");
    assert_eq!(tail(ServerVersion::V1_21_10, 23, power), "3f800000");
    assert_eq!(tail(ServerVersion::V1_21_10, 53, D::Color(7)), "00000007");
}

/// 26.2 and older read a decorated pot's `sherds` as a list of the four item ids (26.3: a compound of
/// stack templates).
#[test]
fn a_decorated_pot_update_has_its_sherds_as_a_list_for_26_2_and_older() {
    use horizon_core::nbt::{Compound, JavaString, Tag};
    let text = |s: &str| Tag::String(JavaString::from(s));
    let mut front = Compound::new();
    front.insert(
        JavaString::from("id"),
        text("minecraft:angler_pottery_sherd"),
    );
    let mut sides = Compound::new();
    sides.insert(JavaString::from("front"), Tag::Compound(front));
    let mut root = Compound::new();
    root.insert(JavaString::from("sherds"), Tag::Compound(sides));
    let update = play::Clientbound::BlockEntityData(play::BlockEntityData {
        pos: [1, 64, 2],
        kind: 41,
        tag: Tag::Compound(root),
    })
    .encode();
    let list = Tag::List(vec![
        text("minecraft:brick"),
        text("minecraft:brick"),
        text("minecraft:brick"),
        text("minecraft:angler_pottery_sherd"),
    ]);
    for version in [
        ServerVersion::V26_2,
        ServerVersion::V26_1,
        ServerVersion::V1_21_11,
        ServerVersion::V1_21_5,
        ServerVersion::V1_20_6,
    ] {
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        let sent = s.clientbound(&update).unwrap().unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        let tag = play::BlockEntityData::read(&mut r).unwrap().tag;
        let Tag::Compound(root) = tag else {
            panic!("{version:?}")
        };
        assert_eq!(
            root.get(&JavaString::from("sherds")),
            Some(&list),
            "{version:?}"
        );
    }
    // a 26.3 client reads the compound
    let s = ClientSession::new(ServerVersion::Current);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    assert_eq!(s.clientbound(&update).unwrap().unwrap(), update);
}

/// 1.21.4 added the duration to the trail particle's options (TargetColorParticleOption, 1.21.2 and
/// 1.21.3: a target and a colour only).
#[test]
fn a_trail_particle_has_no_duration_for_a_1_21_3_client() {
    use crate::entity_data::{Particle, ParticleData};
    let trail = play::Clientbound::LevelParticles(play::LevelParticles {
        particle: Particle {
            id: 60,
            data: Some(ParticleData::Trail([1.5, 2.0, 3.0], 9, 40)),
        },
        override_limiter: false,
        always_show: false,
        pos: [0.0; 3],
        dist: [0.0; 3],
        max_speed: [0.0; 3],
        count: 1,
        randomization: 0,
    })
    .encode();
    for (version, tail) in [
        (ServerVersion::V1_21_3, &[0, 0, 0, 9][..]),
        (ServerVersion::V1_21_4, &[0, 0, 0, 9, 40][..]),
    ] {
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        let sent = s.clientbound(&trail).unwrap().unwrap();
        assert!(sent.ends_with(tail), "{version:?}: {sent:?}");
    }
}

/// A cushion (new in 26.3) is not spawned for an older client, but its entity data still arrives: its colour
/// uses serializer 43 (`DYE_COLOR`, added in 26.3), which no older client can read ("Unknown serializer type
/// 43" drops the connection). The value is left out; the rest of the packet goes through.
#[test]
fn a_dye_colour_value_never_reaches_an_older_client() {
    let data = play::Clientbound::SetEntityData(play::SetEntityData {
        id: 5,
        values: vec![
            (8, serializer::DYE_COLOR, Value::Id(14)),
            (0, serializer::BYTE, Value::Byte(0)),
        ],
    })
    .encode();
    for version in [
        ServerVersion::V26_2,
        ServerVersion::V1_21_11,
        ServerVersion::V1_21_5,
        ServerVersion::V1_20_6,
    ] {
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        let sent = s.clientbound(&data).unwrap().unwrap();
        // Entity id 5, index 0 as a byte (serializer 0) set to 0, the end marker: no index 8.
        assert!(sent.ends_with(&[5, 0, 0, 0, 0xff]), "{version:?}: {sent:?}");
    }
}

/// 1.21.2 split `boat` and `chest_boat` into one type per wood; a client through 1.21.1 knows the two
/// types (10 and 17) and takes the wood from entity data index 11 (Boat.Type's ordinal), where the
/// paddles and the bubble time move up by one.
#[test]
fn a_boat_of_any_wood_is_the_plain_boat_with_its_wood_for_a_client_through_1_21_1() {
    use crate::adapter::pinned_ids::entity_type as entity;
    use packet_ids::play::clientbound as cb;
    let add = |kind: i32| {
        play::Clientbound::AddEntity(play::AddEntity {
            id: 5,
            uuid: 1,
            kind,
            position: [0.0; 3],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        })
        .encode()
    };
    // (pinned type, the client's type, the wood)
    let cases = [
        (entity::ACACIA_BOAT, 10, 4),
        (entity::BAMBOO_RAFT, 10, 8),
        (entity::OAK_BOAT, 10, 0),
        (97, 10, 2),  // pale_oak_boat, a birch to this client
        (98, 17, 2),  // pale_oak_chest_boat
        (108, 10, 2), // poplar_boat
        (109, 17, 2), // poplar_chest_boat
        (entity::ACACIA_CHEST_BOAT, 17, 4),
        (entity::BAMBOO_CHEST_RAFT, 17, 8),
        (entity::OAK_CHEST_BOAT, 17, 0),
    ];
    for version in [ServerVersion::V1_21_1, ServerVersion::V1_20_6] {
        let data_id = version
            .clientbound_id_down(State::Play, cb::SET_ENTITY_DATA)
            .unwrap() as u8;
        for (pinned, old, wood) in cases {
            let s = ClientSession::new(version);
            s.reading.store(to_u8(State::Play), Ordering::Release);
            s.writing.store(to_u8(State::Play), Ordering::Release);
            let all = s.clientbound_all(&add(pinned)).unwrap();
            assert_eq!(all.len(), 2, "{version:?} {pinned}");
            let (main, extra) = (&all[0], &all[1]);
            let mut r = Reader::new(main);
            r.varint().unwrap();
            let spawned = play::AddEntity::read(&mut r).unwrap();
            assert_eq!(spawned.kind, old, "{version:?} {pinned}");
            // entity 5; index 11, serializer 1 (int), the wood, the end marker
            assert_eq!(*extra, [data_id, 5, 11, 1, wood as u8, 0xff]);
            // the paddles (11, 12) and the bubble time (13) take 1.21.1's indexes 12 to 14
            let paddles = play::Clientbound::SetEntityData(play::SetEntityData {
                id: 5,
                values: vec![
                    (11, serializer::BOOLEAN, Value::Bool(true)),
                    (13, serializer::INT, Value::Int(7)),
                ],
            })
            .encode();
            let sent = s.clientbound_all(&paddles).unwrap();
            assert_eq!(sent, [[data_id, 5, 12, 8, 1, 14, 1, 7, 0xff]]);
        }
    }
    // a 1.21.2 client has every wood as it is
    let s = ClientSession::new(ServerVersion::V1_21_3);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    assert_eq!(
        s.clientbound_all(&add(entity::ACACIA_BOAT)).unwrap().len(),
        1
    );
}

/// A client through 1.21.4 takes an orb's value from `add_experience_orb` (id 2), not from entity data:
/// the add waits for the data that follows it.
#[test]
fn an_experience_orb_is_added_with_its_value_for_a_client_through_1_21_4() {
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 41,
        uuid: 7,
        kind: EXPERIENCE_ORB,
        position: [1.0, 2.0, -3.0],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    })
    .encode();
    let data = play::Clientbound::SetEntityData(play::SetEntityData {
        id: 41,
        values: vec![(8, serializer::INT, Value::Int(7))],
    })
    .encode();
    let orb = |value: u8| {
        let mut w = Writer::new();
        w.varint(2);
        w.varint(41);
        for v in [1.0, 2.0, -3.0] {
            w.f64(v);
        }
        w.bytes(&[0, value]);
        w.data
    };
    for version in [
        ServerVersion::V1_21_4,
        ServerVersion::V1_21_1,
        ServerVersion::V1_20_6,
    ] {
        let s = ClientSession::new(version);
        s.reading.store(to_u8(State::Play), Ordering::Release);
        s.writing.store(to_u8(State::Play), Ordering::Release);
        assert!(s.clientbound_all(&add).unwrap().is_empty());
        assert_eq!(s.clientbound_all(&data).unwrap(), [orb(7)], "{version:?}");
        // with no data after it, another packet shows it with the value 0 first
        assert!(s.clientbound_all(&add).unwrap().is_empty());
        let gone = play::Clientbound::RemoveEntities(play::RemoveEntities { ids: vec![41] });
        let sent = s.clientbound_all(&gone.encode()).unwrap();
        assert_eq!(sent.len(), 2, "{version:?}");
        assert_eq!(sent[0], orb(0));
        // the data of another entity passes, and the orb still waits for its own
        let other = play::Clientbound::SetEntityData(play::SetEntityData {
            id: 99,
            values: vec![(8, serializer::INT, Value::Int(1))],
        })
        .encode();
        assert!(s.clientbound_all(&add).unwrap().is_empty());
        assert_eq!(s.clientbound_all(&other).unwrap().len(), 1, "{version:?}");
        assert_eq!(s.clientbound_all(&data).unwrap(), [orb(7)], "{version:?}");
    }
    // 1.21.5 and later have it as entity data: nothing waits
    let s = ClientSession::new(ServerVersion::V1_21_5);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    assert!(s.clientbound(&add).unwrap().is_some());
}

/// Other entities' data does not keep an orb waiting for long: past eight of them, the next shows the orb
/// with the value 0 first, so a burst of entity data alone cannot hide it.
#[test]
fn an_orb_waits_past_a_bounded_number_of_other_entities_data() {
    let add = play::Clientbound::AddEntity(play::AddEntity {
        id: 41,
        uuid: 7,
        kind: EXPERIENCE_ORB,
        position: [1.0, 2.0, -3.0],
        velocity: [0.0; 3],
        pitch: 0,
        yaw: 0,
        head_yaw: 0,
        data: 0,
    })
    .encode();
    let data = |id: i32, value: i32| {
        play::Clientbound::SetEntityData(play::SetEntityData {
            id,
            values: vec![(8, serializer::INT, Value::Int(value))],
        })
        .encode()
    };
    let orb = |value: u8| {
        let mut w = Writer::new();
        w.varint(2);
        w.varint(41);
        for v in [1.0, 2.0, -3.0] {
            w.f64(v);
        }
        w.bytes(&[0, value]);
        w.data
    };
    let s = ClientSession::new(ServerVersion::V1_21_4);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    assert!(s.clientbound_all(&add).unwrap().is_empty());
    for _ in 0..8 {
        assert_eq!(s.clientbound_all(&data(99, 1)).unwrap().len(), 1);
    }
    let sent = s.clientbound_all(&data(99, 1)).unwrap();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0], orb(0));
    // a new orb waits afresh
    assert!(s.clientbound_all(&add).unwrap().is_empty());
    assert_eq!(s.clientbound_all(&data(99, 1)).unwrap().len(), 1);
    assert_eq!(s.clientbound_all(&data(41, 7)).unwrap(), [orb(7)]);
}

/// A 1.20.5 to 1.21.1 client in the play state.
fn old_in_play(version: ServerVersion) -> ClientSession {
    let s = ClientSession::new(version);
    s.reading.store(to_u8(State::Play), Ordering::Release);
    s.writing.store(to_u8(State::Play), Ordering::Release);
    s
}

/// `ClientboundCooldownPacket` is `ByteBufCodecs.registry(Registries.ITEM)` and a VarInt in 1.20.5 to
/// 1.21.1 (an `Item`), and a `ResourceLocation` only from 1.21.2: the pinned group (the item's name) reaches
/// the client as that release's own item id.
#[test]
fn a_cooldown_group_reaches_a_1_21_1_client_as_its_item_id() {
    use crate::adapter::{v1_20_6_ids, v1_21_1_ids};
    for (version, names) in [
        (ServerVersion::V1_21_1, v1_21_1_ids::ITEM_NAMES),
        (ServerVersion::V1_20_6, v1_20_6_ids::ITEM_NAMES),
    ] {
        let s = old_in_play(version);
        let sent = s
            .clientbound(
                &play::Clientbound::Cooldown(play::Cooldown {
                    group: "minecraft:ender_pearl".into(),
                    duration: 20,
                })
                .encode(),
            )
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent);
        let id = version
            .clientbound_id_down(State::Play, packet_ids::play::clientbound::COOLDOWN)
            .unwrap();
        assert_eq!(r.varint().unwrap(), id, "{version:?}");
        let item = names.iter().position(|n| *n == "minecraft:ender_pearl");
        assert_eq!(Some(r.varint().unwrap() as usize), item, "{version:?}");
        assert_eq!(r.varint().unwrap(), 20, "{version:?}");
        assert_eq!(r.remaining(), 0, "{version:?}");
    }
}

/// A cooldown group that names no item (a `use_cooldown` group of a data pack) has no id a 1.21.1 client
/// could read: it is not sent, rather than the client dropping the connection over a string.
#[test]
fn a_cooldown_group_that_is_no_item_is_not_sent_to_a_1_21_1_client() {
    for version in [ServerVersion::V1_21_1, ServerVersion::V1_20_6] {
        let s = old_in_play(version);
        let sent = s
            .clientbound(
                &play::Clientbound::Cooldown(play::Cooldown {
                    group: "mypack:grapple".into(),
                    duration: 20,
                })
                .encode(),
            )
            .unwrap();
        assert_eq!(sent, None, "{version:?}");
    }
}

/// 1.21.1's `ServerPlayer` synchroniser sent the carried stack as `ClientboundContainerSetSlotPacket(-1,
/// stateId, -1, stack)` (the client's `containerMenu.setCarried`); 1.21.2's set_cursor_item replaced it.
#[test]
fn the_cursor_reaches_a_1_21_1_client_as_container_set_slot_minus_one() {
    for version in [ServerVersion::V1_21_1, ServerVersion::V1_20_6] {
        let s = old_in_play(version);
        let table = crate::adapter::pinned_ids::item::CRAFTING_TABLE;
        let old_item = version.ids().unwrap().item.down(table).unwrap();
        let sent = s
            .clientbound(
                &play::Clientbound::SetCursorItem(play::SetCursorItem {
                    item: Some(crate::item::Stack::new(table, 3)),
                })
                .encode(),
            )
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent);
        let id = version
            .clientbound_id_down(
                State::Play,
                packet_ids::play::clientbound::CONTAINER_SET_SLOT,
            )
            .unwrap();
        assert_eq!(r.varint().unwrap(), id, "{version:?}");
        assert_eq!(r.i8().unwrap(), -1, "{version:?}");
        let _state = r.varint().unwrap();
        assert_eq!(r.i16().unwrap(), -1, "{version:?}");
        assert_eq!(r.varint().unwrap(), 3, "{version:?}");
        assert_eq!(r.varint().unwrap(), old_item, "{version:?}");
        // An empty cursor is sent too: the client's cursor is cleared by it.
        let empty = s
            .clientbound(
                &play::Clientbound::SetCursorItem(play::SetCursorItem { item: None }).encode(),
            )
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&empty);
        assert_eq!(r.varint().unwrap(), id, "{version:?}");
        assert_eq!(r.i8().unwrap(), -1, "{version:?}");
        r.varint().unwrap();
        assert_eq!(r.i16().unwrap(), -1, "{version:?}");
        assert_eq!(r.varint().unwrap(), 0, "{version:?}");
        assert_eq!(r.remaining(), 0, "{version:?}");
    }
}

/// 1.21.1's `Inventory` sent a changed slot as `ClientboundContainerSetSlotPacket(-2, 0, slot, stack)`, which
/// the client puts into its own inventory by index (the same index as 1.21.2's set_player_inventory).
#[test]
fn an_inventory_slot_reaches_a_1_21_1_client_as_container_set_slot_minus_two() {
    for version in [ServerVersion::V1_21_1, ServerVersion::V1_20_6] {
        let s = old_in_play(version);
        let table = crate::adapter::pinned_ids::item::CRAFTING_TABLE;
        let old_item = version.ids().unwrap().item.down(table).unwrap();
        let sent = s
            .clientbound(
                &play::Clientbound::SetPlayerInventory(play::SetPlayerInventory {
                    slot: 40,
                    item: Some(crate::item::Stack::new(table, 2)),
                })
                .encode(),
            )
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent);
        let id = version
            .clientbound_id_down(
                State::Play,
                packet_ids::play::clientbound::CONTAINER_SET_SLOT,
            )
            .unwrap();
        assert_eq!(r.varint().unwrap(), id, "{version:?}");
        assert_eq!(r.i8().unwrap(), -2, "{version:?}");
        assert_eq!(r.varint().unwrap(), 0, "{version:?}");
        assert_eq!(r.i16().unwrap(), 40, "{version:?}");
        assert_eq!(r.varint().unwrap(), 2, "{version:?}");
        assert_eq!(r.varint().unwrap(), old_item, "{version:?}");
    }
}

/// A freezing splash potion (46) in an inventory slot reaches both clients with no base potion, and with its
/// colour and custom effect. 26.3 also gets the custom name, which 1.21.1 has no field for.
#[test]
fn a_freezing_potion_in_a_slot_keeps_its_colour_effect_and_name() {
    use crate::item::{Component, Slot, Stack, component::POTION_CONTENTS};
    const SPLASH_POTION: i32 = 1467;
    let contents = |potion: Option<i32>, name: Option<&str>| {
        let mut rest = Writer::new();
        // One effect (5), level 1 for 100 ticks: not ambient, with particles and an icon, hiding none.
        for v in [1, 5, 0, 100] {
            rest.varint(v);
        }
        for v in [false, true, true, false] {
            rest.bool(v);
        }
        rest.bool(name.is_some());
        if let Some(name) = name {
            rest.string(name);
        }
        Component::Potion {
            potion,
            color: Some(0x0011_2233),
            rest: rest.data,
        }
    };
    for (version, name) in [
        (ServerVersion::V26_3, Some("Frost")),
        (ServerVersion::V1_21_1, None),
    ] {
        let mut potion = Stack::new(SPLASH_POTION, 1);
        potion
            .added
            .push((POTION_CONTENTS, contents(Some(46), Some("Frost"))));
        let packet = play::Clientbound::SetPlayerInventory(play::SetPlayerInventory {
            slot: 0,
            item: Some(potion),
        });
        let sent = old_in_play(version)
            .clientbound(&packet.encode())
            .unwrap()
            .unwrap();
        let mut r = Reader::new(&sent);
        r.varint().unwrap();
        if version == ServerVersion::V1_21_1 {
            // container_set_slot: the window, the state and the slot.
            r.i8().unwrap();
            r.varint().unwrap();
            r.i16().unwrap();
        } else {
            r.varint().unwrap();
        }
        let stack = {
            let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
            Slot::read(&mut r).unwrap().unwrap()
        };
        assert_eq!((stack.item, stack.count), (SPLASH_POTION, 1), "{version:?}");
        assert_eq!(
            stack.component(POTION_CONTENTS),
            Some(&contents(None, name)),
            "{version:?}"
        );
        assert_eq!(r.remaining(), 0, "{version:?}");
    }
}

/// An enchanted stack sent as the cursor or an inventory slot reaches a 1.21.1 client with its enchantments
/// renumbered once: `slot_sync` copies the stack bytes and `down` renumbers them, so mending (the client's 1,
/// 26.3's 2) is neither dropped as the pinned 1 nor sent as another enchantment.
#[test]
fn an_enchanted_cursor_and_inventory_slot_keep_their_enchantments() {
    use crate::item::{Component, Stack, component};
    let s = with_enchantments(ServerVersion::V1_21_1);
    let sword = || {
        let mut sword = Stack::new(1050, 1);
        sword.added.push((
            component::ENCHANTMENTS,
            Component::Enchantments(vec![(2, 3)]),
        ));
        sword
    };
    let sent = [
        s.clientbound(
            &play::Clientbound::SetCursorItem(play::SetCursorItem {
                item: Some(sword()),
            })
            .encode(),
        )
        .unwrap()
        .unwrap(),
        s.clientbound(
            &play::Clientbound::SetPlayerInventory(play::SetPlayerInventory {
                slot: 40,
                item: Some(sword()),
            })
            .encode(),
        )
        .unwrap()
        .unwrap(),
    ];
    for (sent, container) in sent.iter().zip([-1, -2]) {
        let mut r = Reader::new(sent);
        let id = ServerVersion::V1_21_1
            .clientbound_id_down(
                State::Play,
                packet_ids::play::clientbound::CONTAINER_SET_SLOT,
            )
            .unwrap();
        assert_eq!(r.varint().unwrap(), id);
        assert_eq!(r.i8().unwrap(), container);
        r.varint().unwrap();
        r.i16().unwrap();
        let stack = {
            let _up = ids::renumbering(ServerVersion::V1_21_1.ids().unwrap(), Way::Up);
            crate::item::Slot::read(&mut r).unwrap().unwrap()
        };
        assert_eq!(
            stack.component(component::ENCHANTMENTS),
            Some(&Component::Enchantments(vec![(1, 3)])),
            "window {container}"
        );
    }
}
