//! Mobs that ride a mod's entity: they are saved in its record, but not under `Passengers`.
use super::*;
use crate::game::{
    commands::Target,
    general::save_load_tests::{record_tag, with_types},
    region_teleport_tests::on_server_stack,
    regions::tests as regions_tests,
};
use horizon_client::{
    chunk::Chunk,
    entity_nbt::{kind, uuid},
    items::ItemStack,
    mobs::Mob,
    save::LevelShape,
};
use horizon_core::{geometry::Vec3, nbt::Tag};
use std::sync::Arc;

const MOUNT: Uuid = [4, 4, 4, 1];
const RIDER: Uuid = [4, 4, 4, 2];
const CARGO: &str = "minecraft:diamond";

/// Three loaded columns, the mount in `mount` and an equipped pig in `rider`.
fn scene(g: &mut Game<'_>, mount: i32, rider: i32) -> (u32, u32) {
    g.world_root = g.save.root.clone();
    g.world.chunks.clear();
    for x in 0..3 {
        g.world.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
    }
    let tag = record_tag("mymod:robot", MOUNT, b"cargo", Vec::new());
    g.load_listed("mymod:robot", None, None, tag).unwrap();
    let robot = g.resident_entities.general.rows[0].id;
    let pig = g.take_entity_id();
    let pigs = g.res.mob_types().get("minecraft:pig").unwrap().clone();
    let mut mob = Mob::new(pig, pigs, Vec3::new(1.0, 64.0, 1.0), 0.0);
    mob.extra.equipment[0] = Some(ItemStack::new(CARGO, 1));
    g.mobs.push(mob);
    g.persist.uuids.insert(pig, RIDER);
    walk(g, Target::General(robot), mount);
    walk(g, Target::Mob(pig), rider);
    (robot, pig)
}

fn walk(g: &mut Game<'_>, who: Target, x: i32) {
    let x = f64::from(x * 16 + 1);
    match who {
        Target::Mob(id) => {
            let i = g.mobs.iter().position(|m| m.id == id).unwrap();
            g.mobs[i].position.x = x;
        }
        Target::General(id) => {
            let rows = &mut g.resident_entities.general.rows;
            rows.iter_mut().find(|r| r.id == id).unwrap().position.x = x;
        }
        _ => unreachable!(),
    }
}

fn mounts(g: &mut Game<'_>, rider: u32, vehicle: u32) {
    let (rider, vehicle) = (g.entity(rider).unwrap(), g.entity(vehicle).unwrap());
    assert!(g.entity_start_riding(rider, vehicle, true));
}

/// Every entity of the column a fresh reader finds: its UUID and its vehicle's.
fn disk(g: &Game<'_>, x: i32) -> Vec<(Uuid, Option<Uuid>)> {
    fn walk(tag: &Tag, vehicle: Option<Uuid>, out: &mut Vec<(Uuid, Option<Uuid>)>) {
        let id = uuid(tag).unwrap();
        out.push((id, vehicle));
        match kind(tag).unwrap().as_str() {
            "minecraft:minecart" => {}
            "mymod:robot" => {
                assert_eq!(tag.get("Payload"), Some(&Tag::ByteArray(b"cargo".to_vec())));
            }
            _ => {
                let stack = tag.get("equipment").and_then(|e| e.get("mainhand"));
                let stack = stack.expect("the pig lost its stack");
                assert_eq!(stack.get("id"), Some(&Tag::String(CARGO.into())));
                assert_eq!(stack.get("count"), Some(&Tag::Int(1)));
            }
        }
        for key in ["Passengers", "HorizonMobPassengers"] {
            if let Some(Tag::List(riders)) = tag.get(key) {
                riders.iter().for_each(|rider| walk(rider, Some(id), out));
            }
        }
    }
    g.save.flush().unwrap();
    let mut out = Vec::new();
    for tree in SaveDir::new(g.save.root.clone(), LevelShape::OVERWORLD).load_entities(x, 0) {
        walk(&tree, None, &mut out);
    }
    out.sort();
    out
}

const RIDDEN: [(Uuid, Option<Uuid>); 2] = [(MOUNT, None), (RIDER, Some(MOUNT))];

#[test]
#[ignore = "daily"]
fn a_mob_that_boarded_a_mods_entity_goes_to_its_record() {
    with_types(|g| {
        let (robot, pig) = scene(g, 1, 0);
        g.save_entities(true).unwrap();
        assert_eq!(
            (disk(g, 0), disk(g, 1)),
            (vec![(RIDER, None)], vec![RIDDEN[0]])
        );
        mounts(g, pig, robot);
        g.save_items_of(&[(0, 0)]);
        assert_eq!((disk(g, 0), disk(g, 1)), (vec![], RIDDEN.to_vec()));
    });
}

#[test]
#[ignore = "daily"]
fn a_mob_and_the_mods_entity_it_rides_stop_waiting_once_written() {
    with_types(|g| {
        let (robot, pig) = scene(g, 0, 0);
        mounts(g, pig, robot);
        g.save_entities(true).unwrap();
        walk(g, Target::General(robot), 1);
        walk(g, Target::Mob(pig), 1);
        let mut incoming = StoredItems::default();
        for id in [robot, pig] {
            g.persist.stored_items.move_to(id, &mut incoming);
        }
        g.persist.stored_items.crossed(&mut incoming);
        g.save_items_that_crossed();
        assert_eq!((disk(g, 0), disk(g, 1)), (vec![], RIDDEN.to_vec()));
        assert!(g.persist.stored_items.at_rest(&g.save), "still waits");
    });
}

/// The world as one that opens it now loads it: these columns' entities, in this order.
fn reopen(g: &mut Game<'_>, columns: &[i32]) -> Box<Game<'static>> {
    g.save.flush().unwrap();
    let mut opened = regions_tests::spare_game(g);
    opened.world_root = g.world_root.clone();
    opened.save = Arc::new(SaveDir::new(g.save.root.clone(), LevelShape::OVERWORLD));
    for x in 0..3 {
        (opened.world.chunks).insert((x, 0), Arc::new(Chunk::empty(x, 0)));
    }
    for &x in columns {
        let tags = opened.save.load_entities(x, 0);
        opened.world.queue_entity_nbt((x, 0), tags);
        opened.spawn_loaded_entities();
    }
    opened
}

/// The live mobs with the pig's UUID: whether each has the diamond, and what it rides.
fn pigs(g: &Game<'_>) -> Vec<(bool, Option<u32>)> {
    (g.mobs.iter())
        .filter(|m| g.persist.uuids.get(&m.id) == Some(&RIDER))
        .map(|m| {
            let stack = m.extra.equipment[0].as_ref();
            (stack.is_some_and(|s| *s.item == *CARGO), m.extra.mount)
        })
        .collect()
}

/// The server dies before the column the robot left is saved.
#[test]
#[ignore = "daily"]
fn a_mob_that_boarded_a_mods_entity_is_there_after_a_kill() {
    on_server_stack(|| {
        with_types(|g| {
            let (robot, pig) = scene(g, 2, 0);
            g.save_entities(true).unwrap();
            walk(g, Target::General(robot), 1);
            mounts(g, pig, robot);
            g.save_items_of(&[(0, 0)]);
            assert_eq!(
                (disk(g, 0), disk(g, 1)),
                (vec![], RIDDEN.to_vec())
            );
            let mut opened = reopen(g, &[2, 1, 0]);
            assert_eq!(pigs(&opened), [(true, None)]);
            assert_eq!(opened.resident_entities.general.rows.len(), 1);
            opened.save_entities(true).unwrap();
            let mut all: Vec<_> = (0..3).flat_map(|x| disk(&opened, x)).collect();
            all.sort();
            assert_eq!(all, [RIDDEN[0], (RIDER, None)]);
        });
    });
}

/// The robot is live elsewhere when a column with its record loads: the pig and the other robot in that are only there.
#[test]
#[ignore = "daily"]
fn a_mob_on_a_mods_entity_that_is_not_loaded_is_loaded_without_it() {
    on_server_stack(|| {
        with_types(|g| {
            let (robot, pig) = scene(g, 0, 0);
            mounts(g, pig, robot);
            let mut ridden = g.command_target_nbt(Target::General(robot)).unwrap();
            if let Tag::Compound(fields) = &mut ridden {
                let mut other = record_tag("mymod:robot", OTHER, b"cargo", Vec::new());
                if let Tag::Compound(fields) = &mut other {
                    fields.insert("Pos".into(), doubles([17.0, 64.0, 1.0]));
                }
                fields.insert("Passengers".into(), Tag::List(vec![other]));
            }
            g.mobs.clear();
            g.persist.uuids.remove(&pig);
            g.world.queue_entity_nbt((1, 0), vec![ridden]);
            g.spawn_loaded_entities();
            assert_eq!(pigs(g), [(true, None)]);
            assert_eq!(g.resident_entities.general.rows.len(), 2);
            let pig = g.mobs[0].id;
            walk(g, Target::Mob(pig), 1);
            g.save_entities(true).unwrap();
            assert_eq!(
                (disk(g, 0), disk(g, 1)),
                (vec![RIDDEN[0]], vec![(RIDER, None), (OTHER, None)])
            );
        });
    });
}

const OUTER: Uuid = [4, 4, 4, 3];
const CART: Uuid = [4, 4, 4, 4];
const OTHER: Uuid = [4, 4, 4, 5];
const LAST: Uuid = [4, 4, 4, 6];

fn doubles(at: [f64; 3]) -> Tag {
    Tag::List(at.map(|v| Tag::Double(v.to_bits())).to_vec())
}

/// A saved cart in the second column with `rider` on it.
fn cart_with(rider: Tag) -> Tag {
    Tag::compound([
        ("id", Tag::String("minecraft:minecart".into())),
        ("UUID", Tag::IntArray(CART.to_vec())),
        ("Pos", doubles([20.5, 64.0, 1.5])),
        ("Passengers", Tag::List(vec![rider])),
    ])
}

/// A robot in the level is among others in the record of a cart: those stay in it. Whoever rode the robot rides the
/// cart.
#[test]
#[ignore = "daily"]
fn riders_of_a_mods_entity_that_is_not_loaded_in_a_cart_stay_in_the_carts_record() {
    on_server_stack(|| {
        for with_a_mob in [true, false] {
            with_types(|g| {
                let (robot, pig) = scene(g, 0, 0);
                mounts(g, pig, robot);
                let ridden = g.command_target_nbt(Target::General(robot)).unwrap();
                let mobs = ridden.get("HorizonMobPassengers").expect("no mob riders");
                let general = |uuid, riders| record_tag("mymod:robot", uuid, b"cargo", riders);
                let mount = general(MOUNT, vec![general(LAST, Vec::new())]);
                let mut root = general(OUTER, vec![mount, general(OTHER, Vec::new())]);
                if with_a_mob && let Tag::Compound(fields) = &mut root {
                    fields.insert("HorizonMobPassengers".into(), mobs.clone());
                }
                g.mobs.clear();
                g.persist.uuids.remove(&pig);
                (g.world).queue_entity_nbt((1, 0), vec![cart_with(root)]);
                g.spawn_loaded_entities();
                assert_eq!(g.carts.len(), 1);
                g.save_entities(true).unwrap();
                let stored = disk(g, 1);
                let vehicle = |who| stored.iter().find(|(id, _)| *id == who).map(|(_, on)| *on);
                assert_eq!(vehicle(CART), Some(None));
                assert_eq!(vehicle(OUTER), Some(Some(CART)));
                assert_eq!(vehicle(OTHER), Some(Some(OUTER)));
                assert_eq!(vehicle(LAST), Some(Some(CART)));
                assert_eq!(vehicle(RIDER), with_a_mob.then_some(Some(OUTER)));
            });
        }
    });
}

/// Its own position is not the vehicle's between two seat passes, nor on a vehicle in a chunk that does not tick.
#[test]
#[ignore = "daily"]
fn a_mob_unloads_with_the_mods_entity_it_rides_wherever_it_is_itself() {
    for (robot_in, gone) in [(1, 0), (0, 0)] {
        with_types(|g| {
            let (robot, pig) = scene(g, robot_in, 1 - robot_in);
            mounts(g, pig, robot);
            walk(g, Target::Mob(pig), 1 - robot_in);
            let keys = HashSet::from([(gone, 0)]);
            let unloaded = g.entity_chunks(&keys, true);
            g.save.save_entities(unloaded).unwrap();
            let stays = robot_in != gone;
            assert_eq!(pigs(g), vec![(true, Some(robot)); usize::from(stays)]);
            assert_eq!(
                g.resident_entities.general.rows.len(),
                usize::from(stays),
                "the robot in {robot_in}, {gone} unloads"
            );
            if stays {
                g.save_entities(true).unwrap();
            }
            let mut disks = [vec![], vec![]];
            disks[robot_in as usize] = RIDDEN.to_vec();
            assert_eq!([disk(g, 0), disk(g, 1)], disks);
        });
    }
}

const LIVE: Uuid = [4, 4, 4, 9];

/// The command only knows vanilla types, but a rider can be a mod's.
fn summoned(g: &mut Game<'_>, robot: i32, riders: &str) -> bool {
    g.run_command(&format!(
        "summon minecraft:minecart 8.5 70 8.5 {{Passengers:[{{id:\"mymod:robot\",\
         UUID:[I;5,5,5,{robot}],Motion:[0d,0d,0d],PayloadVersion:3s,Payload:[B;],\
         HorizonMobPassengers:[{riders}]}}]}}"
    ))
}

fn ready_for_commands(g: &mut Game<'_>) {
    g.options.dedicated = Some(Vec::new());
    g.build_registries();
    g.set_allow_commands(true);
    g.ui.difficulty = 2;
    (g.world.chunks).insert((0, 0), Arc::new(Chunk::empty(0, 0)));
}

#[test]
#[ignore = "daily"]
fn mobs_summoned_on_a_mods_entity_stand_where_it_does_and_are_not_finalized() {
    with_types(|g| {
        ready_for_commands(g);
        // Finalizing a skeleton gives it a bow.
        let nested =
            r#"{id:"minecraft:pig",Passengers:[{id:"minecraft:skeleton","horizon:finalize":1b}]}"#;
        assert!(summoned(g, 1, nested));
        assert_eq!(g.resident_entities.general.rows.len(), 1);
        let robot = g.resident_entities.general.rows[0].id;
        let mut kinds: Vec<_> = (g.mobs.iter())
            .map(|m| {
                assert_eq!(m.position, Vec3::new(8.5, 70.0, 8.5), "{}", m.kind.id);
                assert!(m.extra.equipment[0].is_none(), "finalized");
                (m.kind.id.to_string(), m.extra.mount == Some(robot))
            })
            .collect();
        kinds.sort();
        assert_eq!(
            kinds,
            [
                ("minecraft:pig".to_owned(), true),
                ("minecraft:skeleton".to_owned(), false)
            ]
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_summon_with_a_live_uuid_on_a_mods_entity_is_refused_whole() {
    with_types(|g| {
        ready_for_commands(g);
        let pig = g.take_entity_id();
        let pigs = g.res.mob_types().get("minecraft:pig").unwrap().clone();
        g.mobs
            .push(Mob::new(pig, pigs, Vec3::new(1.0, 64.0, 1.0), 0.0));
        g.persist.uuids.insert(pig, LIVE);
        let live = r#"{id:"minecraft:cow"},{id:"minecraft:pig",UUID:[I;4,4,4,9]}"#;
        assert!(!summoned(g, 2, live));
        assert!(g.carts.is_empty() && g.resident_entities.general.rows.is_empty());
        assert_eq!(g.mobs.len(), 1);
        assert!(g.persist.off_level.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn no_monster_is_summoned_on_a_mods_entity_in_peaceful() {
    with_types(|g| {
        ready_for_commands(g);
        g.ui.difficulty = 0;
        assert!(summoned(
            g,
            3,
            r#"{id:"minecraft:zombie"},{id:"minecraft:pig",Passengers:[{id:"minecraft:zombie"}]}"#
        ));
        let kinds: Vec<_> = g.mobs.iter().map(|m| m.kind.id.to_string()).collect();
        assert_eq!(kinds, ["minecraft:pig"]);
    });
}
