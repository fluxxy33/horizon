use super::*;
use std::io::Write;

#[test]
fn recarry_invalidates_the_verdict_before_replacing_content() {
    use crate::{
        inventory::Record,
        report::{self, Status},
    };

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("horizon-recarry-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("example.jar");
    let payload = br#"{"variants":{"":{"model":"example:block/stone"}}}"#;
    let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    zip.start_file(
        "assets/example/blockstates/stone.json",
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .unwrap();
    zip.write_all(payload).unwrap();
    zip.finish().unwrap();
    let work = dir.join("work");
    let out = work.join("mods/example");
    let verdict = out.join("harness/result.json");
    let info = crate::jar::JarInfo {
        mod_id: "example".into(),
        ..Default::default()
    };
    let run = |source: &Path| {
        carry(
            source,
            &info,
            &out,
            None,
            &|_| true,
            &Pack {
                loaded: &|_| true,
                mods: &|_| false,
            },
            &BTreeMap::new(),
        )
    };
    let records = [Record {
        key: "example".into(),
        class: "content".into(),
        tier: "data".into(),
        ..Default::default()
    }];
    let row = || report::build(&records, &work).pop().unwrap();
    run(&jar).unwrap();
    fs::create_dir_all(verdict.parent().unwrap()).unwrap();
    let green = br#"{"checks":{"blocks":{"passed":1,"failed":0}}}"#;
    let untouched = work.join("mods/untouched/harness/result.json");
    fs::create_dir_all(untouched.parent().unwrap()).unwrap();
    fs::write(&untouched, green).unwrap();
    for aggregate in [false, true] {
        let result = if aggregate {
            br#"{"passed":true,"checks":{"blocks":{"passed":1,"failed":0}}}"#.as_slice()
        } else {
            green.as_slice()
        };
        fs::write(&verdict, result).unwrap();
        assert_eq!(row().status, Status::Ported);
        run(&jar).unwrap();
        assert_eq!(row().status, Status::Partial);
        assert!(row().reason.contains("harness not run"));
        assert!(!verdict.exists());
        assert_eq!(fs::read(&untouched).unwrap(), green);
    }
    fs::write(&verdict, green).unwrap();
    // An invalid archive has not changed the old content, so its evidence stays valid.
    let bad = dir.join("invalid.jar");
    fs::write(&bad, b"not a zip").unwrap();
    assert!(run(&bad).is_err());
    assert_eq!(row().status, Status::Ported);
    assert_eq!(fs::read(&verdict).unwrap(), green);

    // Opening this ZIP succeeds, but reading its payload fails the CRC after mutation starts.
    let mut corrupt = fs::read(&jar).unwrap();
    let offset = corrupt
        .windows(payload.len())
        .position(|w| w == payload)
        .unwrap();
    corrupt[offset] ^= 1;
    fs::write(&bad, corrupt).unwrap();
    assert!(run(&bad).is_err());
    assert_eq!(row().status, Status::Partial);
    assert!(!verdict.exists());
    run(&jar).unwrap();
    fs::write(&verdict, green).unwrap();
    assert_eq!(row().status, Status::Ported);

    // An invalidation error must leave the carried content alone.
    fs::remove_file(&verdict).unwrap();
    fs::create_dir(&verdict).unwrap();
    let sentinel = out.join("carry/keep.txt");
    fs::write(&sentinel, b"keep").unwrap();
    assert!(run(&jar).is_err());
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
    fs::remove_dir_all(&dir).unwrap();
}

/// 1.21 named every data folder in the singular, tags' too; a jar holding only
/// the plural ones is made for 1.20 or older, whichever of them it ships.
#[test]
fn old_layout_reads_every_folder_1_21_renamed() {
    let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    for old in [
        "data/m/recipes/a.json",
        "data/m/loot_tables/blocks/a.json",
        "data/m/structures/a.nbt",
        "data/m/advancements/a.json",
        "data/m/tags/blocks/a.json",
        "data/c/tags/items/a.json",
        "data/m/tags/entity_types/a.json",
        "data/m/functions/a.mcfunction",
    ] {
        assert!(
            old_layout(&names(&[old, "assets/m/lang/en_us.json"])),
            "{old}"
        );
    }
    for new in [
        "data/m/recipe/a.json",
        "data/m/structure/a.nbt",
        "data/m/tags/block/a.json",
    ] {
        assert!(!old_layout(&names(&[new])), "{new}");
        // A stale plural folder beside the singular ones is a 1.21 jar.
        assert!(
            !old_layout(&names(&[new, "data/m/tags/blocks/a.json"])),
            "{new}"
        );
    }
    // A 1.20 jar with a tag folder misnamed in the singular (Prominence II's
    // forcemaster-class-mod: 49 files in plural folders, 3 in `tags/entity_type/`).
    assert!(old_layout(&names(&[
        "data/m/recipes/a.json",
        "data/m/recipes/b.json",
        "data/m/tags/items/a.json",
        "data/m/tags/entity_type/a.json",
    ])));
    // Folder entries are no files: a 1.21 jar listing its stale plural folders.
    assert!(!old_layout(&names(&[
        "data/m/recipes/",
        "data/m/tags/blocks/",
        "data/m/recipe/a.json",
    ])));
    // Folders 1.21 kept as they were say nothing either way.
    assert!(!old_layout(&names(&["data/m/worldgen/structure/a.json"])));
    assert!(!old_layout(&names(&["assets/m/lang/en_us.json"])));
}

/// Every folder 1.21 renamed, as the Minecraft Wiki's 24w19a and 24w21a notes list them,
/// maps to its singular name; folders 1.21 kept and folder entries map to nothing.
#[test]
fn renames_each_folder_1_21_renamed() {
    for (old, new) in [
        ("data/m/recipes/a.json", "data/m/recipe/a.json"),
        (
            "data/m/loot_tables/blocks/a.json",
            "data/m/loot_table/blocks/a.json",
        ),
        ("data/m/structures/a/b.nbt", "data/m/structure/a/b.nbt"),
        ("data/m/advancements/a.json", "data/m/advancement/a.json"),
        ("data/m/predicates/a.json", "data/m/predicate/a.json"),
        (
            "data/m/item_modifiers/a.json",
            "data/m/item_modifier/a.json",
        ),
        (
            "data/m/functions/a.mcfunction",
            "data/m/function/a.mcfunction",
        ),
        ("data/m/tags/blocks/a.json", "data/m/tags/block/a.json"),
        ("data/c/tags/items/a.json", "data/c/tags/item/a.json"),
        (
            "data/m/tags/entity_types/a.json",
            "data/m/tags/entity_type/a.json",
        ),
        ("data/m/tags/fluids/a.json", "data/m/tags/fluid/a.json"),
        (
            "data/m/tags/game_events/a.json",
            "data/m/tags/game_event/a.json",
        ),
        (
            "data/minecraft/tags/functions/load.json",
            "data/minecraft/tags/function/load.json",
        ),
    ] {
        assert_eq!(renamed_in_1_21(old).as_deref(), Some(new), "{old}");
    }
    for kept in [
        "data/m/recipe/a.json",
        "data/m/tags/block/a.json",
        "data/m/tags/worldgen/biome/a.json",
        "data/m/tags/blocksmith/a.json",
        "data/m/worldgen/structure/a.json",
        "data/m/recipes/",
        "assets/m/recipes/a.json",
    ] {
        assert_eq!(renamed_in_1_21(kept), None, "{kept}");
    }
}

fn write_jar(jar: &Path, files: &[(&str, &[u8])]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(jar).unwrap());
    for (name, body) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body).unwrap();
    }
    zip.finish().unwrap();
}

/// A mod's modifier that adds once per include becomes one file per add, beside its own;
/// one whose biomes no selector says exactly stays outside.
#[test]
fn mod_biome_modifiers_carry_exactly_or_stay_outside() {
    let dir = temp_dir("mod-biome-modifiers");
    let jar = dir.join("fish.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/neoforge/biome_modifier/sea.json",
                br##"{"type": "aquaculture:fish_spawn", "and": false,
                        "spawn": {"type": "example:cod", "weight": 5, "minCount": 1, "maxCount": 2},
                        "includeBiomes": ["#c:is_ocean", "#c:is_beach"],
                        "excludeBiomes": ["#c:is_cold"]}"##,
            ),
            (
                "data/example/neoforge/biome_modifier/cold_dungeon.json",
                br##"{"type": "repurposed_structures:additions_temperature_modifier",
                        "biomes": "#c:is_ocean", "feature": "example:dungeon",
                        "step": "underground_structures", "biome_temperature_allowed": "COLD"}"##,
            ),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    let read = |name: &str| -> Value {
        let file = out.join(format!(
            "carry/data/example/neoforge/biome_modifier/{name}.json"
        ));
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    };
    assert_eq!(read("sea")["biomes"]["values"][1], "#c:is_ocean");
    assert_eq!(read("sea_2")["biomes"]["values"][1], "#c:is_beach");
    assert_eq!(read("sea_2")["type"], "neoforge:add_spawns");
    assert!(
        report
            .unreadable
            .contains_key("data/example/neoforge/biome_modifier/cold_dungeon.json")
    );
    fs::remove_dir_all(&dir).unwrap();
}

fn carry_alone(jar: &Path, out: &Path) -> Result<Report, String> {
    let info = crate::jar::JarInfo {
        mod_id: "example".into(),
        version: "1.0".into(),
        ..Default::default()
    };
    let pack = Pack {
        loaded: &|_| true,
        mods: &|_| false,
    };
    carry(jar, &info, out, None, &|_| true, &pack, &BTreeMap::new())
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("horizon-{tag}-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Without the oracle a slab, stairs, button or pressure plate is guessed from its
/// properties alone, which are oak's: one the jar tags `mineable/pickaxe` is stone's
/// instead, so it doesn't burn or press like wood. One without the tag stays oak.
#[test]
fn a_pickaxe_tagged_shape_is_carried_as_stone_not_oak() {
    let dir = temp_dir("stone-shapes");
    let jar = dir.join("shapes.jar");
    let slab = br#"{"variants":{"type=bottom":{"model":"minecraft:block/stone_slab"},"type=top":{"model":"minecraft:block/stone_slab_top"},"type=double":{"model":"minecraft:block/stone"}}}"#;
    let stairs = br#"{"variants":{"facing=north,half=bottom,shape=straight":{"model":"minecraft:block/stone_stairs"}}}"#;
    let button = br#"{"variants":{"face=floor,facing=north,powered=false":{"model":"minecraft:block/stone_button"}}}"#;
    let plate = br#"{"variants":{"powered=false":{"model":"minecraft:block/stone_pressure_plate"},"powered=true":{"model":"minecraft:block/stone_pressure_plate_down"}}}"#;
    write_jar(
        &jar,
        &[
            ("assets/example/blockstates/test_stone_slab.json", slab),
            ("assets/example/blockstates/test_stone_stairs.json", stairs),
            ("assets/example/blockstates/test_stone_button.json", button),
            ("assets/example/blockstates/test_stone_plate.json", plate),
            ("assets/example/blockstates/test_plank_slab.json", slab),
            (
                "data/minecraft/tags/block/mineable/pickaxe.json",
                br##"{"values":["example:test_stone_slab","example:test_stone_stairs","#example:stone_redstone"]}"##,
            ),
            (
                "data/example/tags/block/stone_redstone.json",
                br#"{"values":["example:test_stone_button",{"id":"example:test_stone_plate","required":false}]}"#,
            ),
        ],
    );
    let report = carry_alone(&jar, &dir.join("out")).unwrap();
    assert_eq!(report.blocks["test_stone_slab"], "minecraft:stone_slab");
    assert_eq!(report.blocks["test_stone_stairs"], "minecraft:stone_stairs");
    assert_eq!(report.blocks["test_stone_button"], "minecraft:stone_button");
    assert_eq!(
        report.blocks["test_stone_plate"],
        "minecraft:stone_pressure_plate"
    );
    assert_eq!(report.blocks["test_plank_slab"], "minecraft:oak_slab");
}

/// The pickaxe tag is followed as the game resolves tags: a bare `#path` is
/// `minecraft:`'s, a chain has no depth limit, a tag named twice is read once, and a tag's
/// `tags/block/` file wins over a stale `tags/blocks/` copy kept beside it.
#[test]
fn the_pickaxe_tag_resolves_as_the_game_resolves_tags() {
    let dir = temp_dir("pickaxe-tags");
    let jar = dir.join("tags.jar");
    let slab = br#"{"variants":{"type=bottom":{"model":"minecraft:block/stone_slab"}}}"#;
    let mut files: Vec<(String, Vec<u8>)> = vec![
        (
            "assets/example/blockstates/deep_slab.json".into(),
            slab.to_vec(),
        ),
        (
            "assets/example/blockstates/bare_slab.json".into(),
            slab.to_vec(),
        ),
        (
            "assets/example/blockstates/stale_slab.json".into(),
            slab.to_vec(),
        ),
        (
            "data/minecraft/tags/block/mineable/pickaxe.json".into(),
            br##"{"values":["#example:t0","#example:t0","#custom_stone"]}"##.to_vec(),
        ),
        (
            "data/minecraft/tags/block/custom_stone.json".into(),
            br#"{"values":["example:bare_slab"]}"#.to_vec(),
        ),
        (
            "data/minecraft/tags/blocks/mineable/pickaxe.json".into(),
            br#"{"values":["example:stale_slab"]}"#.to_vec(),
        ),
    ];
    for i in 0..12 {
        let next = if i < 11 {
            format!(r##"{{"values":["#example:t{}","#example:t0"]}}"##, i + 1)
        } else {
            r#"{"values":["example:deep_slab"]}"#.to_owned()
        };
        files.push((
            format!("data/example/tags/block/t{i}.json"),
            next.into_bytes(),
        ));
    }
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    write_jar(&jar, &refs);
    let report = carry_alone(&jar, &dir.join("out")).unwrap();
    assert_eq!(report.blocks["deep_slab"], "minecraft:stone_slab");
    assert_eq!(report.blocks["bare_slab"], "minecraft:stone_slab");
    assert_eq!(report.blocks["stale_slab"], "minecraft:oak_slab");
}

/// A jar made for 1.20 or older names its data folders as before 1.21 (`recipes/`,
/// `loot_tables/`, `tags/blocks/`), which 26.3 does not read. The carry moves them to
/// 1.21's names. Their JSON stays 1.20's (a recipe result naming `item`, which 26.3
/// skips), so the report counts the mod as partial and says why.
#[test]
fn a_jar_made_for_1_20_is_carried_under_1_21_folder_names_as_partial() {
    use crate::{
        inventory::Record,
        report::{self, Status},
    };

    let dir = temp_dir("old");
    let jar = dir.join("old.jar");
    let old_recipe = br#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:stone"}],"result":{"item":"example:stone"}}"#;
    let tag_1_20 = br#"{"values":["example:stone","example:old"]}"#;
    let tag_1_21 = br#"{"values":["example:stone"]}"#;
    write_jar(
        &jar,
        &[
            (
                "assets/example/blockstates/stone.json",
                br#"{"variants":{"":{"model":"example:block/stone"}}}"#,
            ),
            ("data/example/recipes/stone.json", old_recipe),
            (
                "data/example/recipes/cobble.json",
                br#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:stone"}],"result":{"id":"minecraft:cobblestone"}}"#,
            ),
            (
                "data/example/loot_tables/blocks/stone.json",
                br#"{"type":"minecraft:block","pools":[]}"#,
            ),
            ("data/example/structures/hut.nbt", b"\x0a\0\0\0"),
            ("data/example/advancements/root.json", br#"{"criteria":{}}"#),
            ("data/minecraft/tags/blocks/mineable/pickaxe.json", tag_1_20),
            // The same tag under 1.21's name too: that copy is the one the game reads.
            ("data/minecraft/tags/block/mineable/pickaxe.json", tag_1_21),
        ],
    );
    let work = dir.join("work");
    let out = work.join("mods/example");
    let report = carry_alone(&jar, &out).unwrap();
    assert!(report.old_layout);
    assert_eq!(report.folders_renamed, 5);
    let carried = out.join("carry/data");
    for moved in [
        "example/recipe/stone.json",
        "example/recipe/cobble.json",
        "example/loot_table/blocks/stone.json",
        "example/structure/hut.nbt",
        "example/advancement/root.json",
    ] {
        assert!(carried.join(moved).exists(), "{moved}");
    }
    for gone in [
        "example/recipes",
        "example/loot_tables",
        "example/structures",
    ] {
        assert!(!carried.join(gone).exists(), "{gone}");
    }
    let pickaxe = |folder: &str| {
        fs::read(carried.join(format!("minecraft/tags/{folder}/mineable/pickaxe.json"))).unwrap()
    };
    assert_eq!(pickaxe("block"), tag_1_21);
    assert_eq!(pickaxe("blocks"), tag_1_20);
    // The 1.20 result is kept as it was, not counted as upgraded.
    assert_eq!(report.recipes_upgraded, 1);
    assert_eq!(report.recipes_kept, ["stone.json"]);
    assert_eq!(report.recipes_old_result, 1);
    let stone: Value =
        serde_json::from_slice(&fs::read(carried.join("example/recipe/stone.json")).unwrap())
            .unwrap();
    assert_eq!(stone, serde_json::from_slice::<Value>(old_recipe).unwrap());

    let records = [Record {
        key: "example".into(),
        class: "content".into(),
        tier: "data".into(),
        jar: Some(jar.clone()),
        ..Default::default()
    }];
    // Even a green harness leaves it partial: it checks blocks and items only.
    let verdict = out.join("harness/result.json");
    fs::create_dir_all(verdict.parent().unwrap()).unwrap();
    fs::write(
        &verdict,
        br#"{"checks":{"blocks":{"passed":1,"failed":0}}}"#,
    )
    .unwrap();
    let rows = report::build(&records, &work);
    let row = &rows[0];
    assert_eq!(row.status, Status::Partial);
    assert!(row.old_layout);
    assert!(row.reason.contains("1.20 or older"), "{}", row.reason);
    assert!(!row.reason.contains("  "), "{}", row.reason);
    assert!(
        row.reason
            .contains("(1 recipe result names `item`, which 26.4 skips; NBT"),
        "{}",
        row.reason
    );
    let s = report::summary(&rows);
    assert_eq!((s.needing, s.carried, s.partial, s.later), (1, 1, 1, 0));

    // The recipe count is left out when no result names `item`, and plural past one.
    let report_file = out.join("carry-report.json");
    let carried_report: Value = serde_json::from_slice(&fs::read(&report_file).unwrap()).unwrap();
    for (n, says) in [(0, "(NBT in loot"), (2, "(2 recipe results name `item`")] {
        let mut c = carried_report.clone();
        c["recipes_old_result"] = json!(n);
        fs::write(&report_file, serde_json::to_vec(&c).unwrap()).unwrap();
        let reason = &report::build(&records, &work)[0].reason;
        assert!(reason.contains(says), "{reason}");
    }

    // An older build's report of the same jar carried nothing: not one Port can carry.
    fs::write(
        out.join("carry-report.json"),
        br#"{"old_layout":true,"copied":0}"#,
    )
    .unwrap();
    let rows = report::build(&records, &work);
    assert_eq!(rows[0].status, Status::NotYet);
    assert!(rows[0].plain.contains("1.20 or older"), "{}", rows[0].plain);
    let s = report::summary(&rows);
    assert_eq!((s.carried, s.ready, s.later), (0, 0, 1));
    fs::remove_dir_all(&dir).unwrap();
}

/// A 1.21 jar's stale plural folder is not moved over its singular one.
#[test]
fn a_1_21_jar_keeps_its_stale_plural_folder_where_it_is() {
    let dir = temp_dir("new");
    let jar = dir.join("new.jar");
    let (stale, current) = (br#"{"values":["a:b"]}"#, br#"{"values":["a:c"]}"#);
    write_jar(
        &jar,
        &[
            ("data/example/tags/items/gems.json", stale),
            ("data/example/tags/item/gems.json", current),
            ("data/example/tags/item/ores.json", current),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    assert!(!report.old_layout);
    assert_eq!(report.folders_renamed, 0);
    let tag = |folder: &str| {
        fs::read(out.join(format!("carry/data/example/tags/{folder}/gems.json"))).unwrap()
    };
    assert_eq!(tag("item"), current);
    assert_eq!(tag("items"), stale);
    fs::remove_dir_all(&dir).unwrap();
}

/// A 1.21.1 mod's carvers and configured features land in 26.3's folders
/// (`worldgen/carver`, `worldgen/feature`), the only ones the game reads,
/// with `config` unwrapped; its biomes name their carvers as a list, as
/// 26.3's codec reads them.
#[test]
fn worldgen_is_carried_in_26_3_folders_and_shape() {
    let dir = temp_dir("worldgen");
    let jar = dir.join("worldgen.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/worldgen/configured_carver/deep.json",
                br##"{"type": "minecraft:canyon", "config": {"probability": 0.02,
                        "y": {"absolute": 20}, "yScale": 3.0,
                        "replaceable": "#minecraft:overworld_carver_replaceables",
                        "lava_level": {"above_bottom": 8},
                        "vertical_rotation": 0.0, "shape": {"thickness": 2.0}}}"##,
            ),
            (
                "data/example/worldgen/configured_feature/ore.json",
                br#"{"type": "minecraft:ore", "config": {"size": 5,
                        "discard_chance_on_air_exposure": 0.0, "targets": []}}"#,
            ),
            (
                "data/example/worldgen/biome/glade.json",
                br#"{"has_precipitation": true, "temperature": 0.7, "downfall": 0.8,
                        "effects": {"water_color": 4159204}, "features": [],
                        "carvers": {"air": ["example:deep"]},
                        "spawners": {"monster": []}, "spawn_costs": {}}"#,
            ),
        ],
    );
    let out = dir.join("out");
    carry_alone(&jar, &out).unwrap();
    let worldgen = out.join("carry/data/example/worldgen");
    let read = |file: &str| -> Value {
        serde_json::from_slice(&fs::read(worldgen.join(file)).unwrap()).unwrap()
    };
    assert_eq!(
        read("carver/deep.json"),
        json!({"type": "minecraft:canyon", "probability": 0.02, "y": {"absolute": 20},
            "vertical_rotation": 0.0, "shape": {"thickness": 2.0, "y_scale": 3.0}})
    );
    assert_eq!(
        read("feature/ore.json"),
        json!({"type": "minecraft:ore", "size": 5,
            "discard_chance_on_air_exposure": 0.0, "targets": []})
    );
    let biome = read("biome/glade.json");
    assert_eq!(biome["carvers"], json!(["example:deep"]));
    assert_eq!(biome.get("spawners"), None);
    assert!(!worldgen.join("configured_carver").exists());
    assert!(!worldgen.join("configured_feature").exists());
    fs::remove_dir_all(&dir).unwrap();
}

/// A carver of the mod's own type is Java code the game can't run, and
/// one such carver refuses the world: it stays outside (read with its
/// comments, as the carry reads it), and the mod's biomes keep only the
/// carvers that were carried, dropping inline Java ones too. Another
/// namespace's Java override stays outside without taking vanilla's
/// carver out of the biomes.
#[test]
fn carvers_written_in_java_stay_outside_and_leave_the_biomes() {
    let dir = temp_dir("java-carvers");
    let jar = dir.join("java-carvers.jar");
    let crater = "data/example/worldgen/configured_carver/crater.json";
    let vent = "data/example/worldgen/configured_carver/vent.json";
    write_jar(
        &jar,
        &[
            (
                "data/example/worldgen/biome/moon.json",
                br#"{"has_precipitation": false, "temperature": 0.5, "downfall": 0.0,
                        "effects": {"water_color": 4159204}, "features": [],
                        "carvers": {"air": ["example:crater", "example:rift", "example:vent",
                            "minecraft:cave", {"type": "example:inline", "config": {}}]},
                        "spawners": {}, "spawn_costs": {}}"#,
            ),
            (
                vent,
                br#"{"type": /* the mod's */ "example:vent", "config": {"probability": 0.1}}"#,
            ),
            (
                "data/minecraft/worldgen/configured_carver/cave.json",
                br#"{"type": "example:caves", "config": {"probability": 0.2}}"#,
            ),
            (
                crater,
                br#"{"type": "example:crater", "config": {"probability": 0.1,
                        "y": {"absolute": 60}}}"#,
            ),
            (
                "data/example/worldgen/configured_carver/rift.json",
                br#"{"type": "minecraft:canyon", "config": {"probability": 0.02,
                        "y": {"absolute": 20}, "yScale": 3.0, "vertical_rotation": 0.0,
                        "shape": {"thickness": 2.0}}}"#,
            ),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    let worldgen = out.join("carry/data/example/worldgen");
    assert!(!worldgen.join("carver/crater.json").exists());
    assert!(worldgen.join("carver/rift.json").exists());
    assert!(out.join("outside").join(crater).exists());
    assert!(report.unreadable[crater].contains("example:crater"));
    assert!(report.unreadable[vent].contains("example:vent"));
    assert!(!worldgen.join("carver/vent.json").exists());
    let biome: Value =
        serde_json::from_slice(&fs::read(worldgen.join("biome/moon.json")).unwrap()).unwrap();
    assert_eq!(biome["carvers"], json!(["example:rift", "minecraft:cave"]));
    fs::remove_dir_all(&dir).unwrap();
}

/// YUNG's pools carry comments, which Minecraft's lenient reader skips;
/// the carry holds them as plain JSON. A comment marker inside a string
/// stays, and text that is not JSON without its comments is refused.
#[test]
fn reads_json_with_comments_as_minecraft_does() {
    let name = "data/m/worldgen/template_pool/bridge.json";
    let mut bytes = br#"{
  // Pillar w/ chance of unlit beacon
  "elements": [ /* one */ {"weight": 20, "location": "m:a//b#c"} ], # done
  "fallback": "minecraft:empty"
}"#
    .to_vec();
    assert_eq!(unreadable(name, &mut bytes), None);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        v,
        json!({"elements": [{"weight": 20, "location": "m:a//b#c"}],
            "fallback": "minecraft:empty"})
    );
    let mut plain = br#"{"a": "b\"//"}"#.to_vec();
    assert_eq!(unreadable(name, &mut plain), None);
    assert_eq!(plain, br#"{"a": "b\"//"}"#.to_vec());
    let mut broken = b"{\"a\": 1} trailing".to_vec();
    assert!(
        unreadable(name, &mut broken)
            .unwrap()
            .starts_with("does not parse")
    );
}

/// 26.3 predicates dispatch on `type`: a 1.21.1 predicate file keyed by
/// `condition`, or a list of conditions, is carried in 26.3's shape.
#[test]
fn predicate_files_are_carried_in_26_3_shape() {
    let dir = temp_dir("predicates");
    let jar = dir.join("predicates.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/predicate/ensnared.json",
                br##"{"condition":"minecraft:entity_properties","entity":"this","predicate":{"type":"#example:ignores"}}"##,
            ),
            (
                "data/example/predicate/both.json",
                br#"[{"condition":"minecraft:random_chance","chance":0.5},{"condition":"minecraft:survives_explosion"}]"#,
            ),
        ],
    );
    let out = dir.join("work/mods/example");
    let report = carry_alone(&jar, &out).unwrap();
    assert_eq!(report.predicates_upgraded, 2);
    let read = |name: &str| -> Value {
        let file = out.join(format!("carry/data/example/predicate/{name}.json"));
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    };
    let ensnared = read("ensnared");
    assert_eq!(
        ensnared,
        json!({"type": "minecraft:entity_properties", "entity": "this",
            "predicate": {"minecraft:entity_type": "#example:ignores"}})
    );
    let both = read("both");
    assert_eq!(both["type"], "minecraft:all_of");
    assert_eq!(both["terms"][0]["type"], "minecraft:random_chance");
    assert_eq!(both["terms"][1]["type"], "minecraft:survives_explosion");
    let _ = fs::remove_dir_all(&dir);
}

/// An advancement whose item predicate names a mod's own component or sub-predicate
/// stays outside, as vanilla refuses it; one with vanilla's alone is carried.
#[test]
fn advancements_naming_a_mods_item_predicates_stay_outside() {
    let mut canteen = br#"{"criteria": {"full": {"trigger": "minecraft:inventory_changed",
            "conditions": {"items": [{"predicates": {"m:full_canteen": {}}}]}}}}"#
        .to_vec();
    let why = unreadable("data/m/advancement/full_canteen.json", &mut canteen).unwrap();
    assert!(why.contains("m:full_canteen"), "{why}");
    let mut book = br#"{"criteria": {"book": {"trigger": "minecraft:inventory_changed",
            "conditions": {"items": [{"items": "m:guide", "components": {"m:book": "m:x"}}]}}}}"#
        .to_vec();
    assert!(unreadable("data/m/advancement/book.json", &mut book).is_some());
    let mut damaged = br#"{"criteria": {"worn": {"trigger": "minecraft:inventory_changed",
            "conditions": {"items": [{"predicates": {"minecraft:damage": {"durability": 1}}}]}}}}"#
        .to_vec();
    assert_eq!(
        unreadable("data/m/advancement/worn.json", &mut damaged),
        None
    );
}

/// A death message type or effects a mod added in Java become vanilla's
/// default; vanilla's own stay.
#[test]
fn damage_type_values_of_java_become_the_default() {
    let dir = temp_dir("death-messages");
    let jar = dir.join("damage.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/damage_type/melt.json",
                br#"{"message_id": "example.melt", "scaling": "never", "exhaustion": 0.1,
                        "effects": "example:pinch", "death_message_type": "example:melt"}"#,
            ),
            (
                "data/example/damage_type/drop.json",
                br#"{"message_id": "example.drop", "scaling": "never", "exhaustion": 0.1,
                        "effects": "burning", "death_message_type": "fall_variants"}"#,
            ),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    let read = |name: &str| -> Value {
        let file = out.join(format!("carry/data/example/damage_type/{name}.json"));
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    };
    assert_eq!(read("melt")["death_message_type"], "default");
    assert_eq!(read("melt")["effects"], "hurt");
    assert_eq!(read("drop")["death_message_type"], "fall_variants");
    assert_eq!(read("drop")["effects"], "burning");
    assert_eq!(
        report.damage_types_defaulted.keys().collect::<Vec<_>>(),
        ["death_message_type example:melt", "effects example:pinch"]
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// 26.3 reads every context-aware predicate of a criterion as one loot
/// condition; 1.21.1's list of conditions and its bare entity predicate
/// stop the advancement load.
#[test]
fn advancement_predicates_become_one_condition() {
    let mut a = json!({"criteria": {
        "sleep": {"trigger": "minecraft:slept_in_bed", "conditions": {"player": [
            {"condition": "minecraft:entity_properties", "entity": "this",
                "predicate": {"location": {"dimension": "m:sky"}}}]}},
        "tame": {"trigger": "minecraft:tame_animal",
            "conditions": {"entity": {"type": "minecraft:wolf"}}},
        "place": {"trigger": "minecraft:placed_block", "conditions": {"location": [
            {"condition": "minecraft:random_chance", "chance": 0.5},
            {"condition": "minecraft:survives_explosion"}]}},
        "strike": {"trigger": "minecraft:channeled_lightning", "conditions": {"victims": [
            [{"condition": "minecraft:entity_properties", "entity": "this",
                "predicate": {"type": "minecraft:creeper"}}]]}},
        "chain": {"trigger": "minecraft:inventory_changed",
            "conditions": {"items": [{"items": "minecraft:chain"}]}}}});
    assert!(upgrade_advancement(&mut a));
    let entity = |predicate: Value| json!({"type": "minecraft:entity_properties", "entity": "this", "predicate": predicate});
    let c = &a["criteria"];
    assert_eq!(
        c["sleep"]["conditions"]["player"],
        entity(json!({"minecraft:location": {"dimension": "m:sky"}}))
    );
    assert_eq!(
        c["tame"]["conditions"]["entity"],
        entity(json!({"minecraft:entity_type": "minecraft:wolf"}))
    );
    assert_eq!(
        c["place"]["conditions"]["location"],
        json!({"type": "minecraft:all_of", "terms": [
            {"type": "minecraft:random_chance", "chance": 0.5},
            {"type": "minecraft:survives_explosion"}]})
    );
    assert_eq!(
        c["strike"]["conditions"]["victims"],
        json!([entity(
            json!({"minecraft:entity_type": "minecraft:creeper"})
        )])
    );
    assert_eq!(
        c["chain"]["conditions"]["items"],
        json!([{"items": "minecraft:iron_chain"}])
    );
    // Already 26.3's: unchanged.
    assert!(!upgrade_advancement(&mut a));
    // A single condition stays one on the next pass, not an entity type of its name.
    let mut chance = json!({"criteria": {"luck": {"trigger": "minecraft:tick",
        "conditions": {"player": [{"condition": "minecraft:random_chance", "chance": 0.5}]}}}});
    assert!(upgrade_advancement(&mut chance));
    assert!(!upgrade_advancement(&mut chance));
    assert_eq!(
        chance["criteria"]["luck"]["conditions"]["player"],
        json!({"type": "minecraft:random_chance", "chance": 0.5})
    );
}

/// 26.3 has no `minecraft:reference`: the condition is the predicate's id.
/// A kind without a namespace is vanilla's, and upgraded as vanilla's.
#[test]
fn reference_conditions_become_ids_and_bare_kinds_vanillas() {
    let mut p = json!({"condition": "minecraft:inverted",
        "term": {"condition": "minecraft:reference", "name": "m:is_night"}});
    upgrade_predicate(&mut p);
    assert_eq!(
        p,
        json!({"type": "minecraft:inverted", "term": "m:is_night"})
    );
    let mut bare = json!({"condition": "entity_properties", "entity": "this",
        "predicate": {"type": "minecraft:zombie"}});
    upgrade_predicate(&mut bare);
    assert_eq!(
        bare,
        json!({"type": "minecraft:entity_properties", "entity": "this",
            "predicate": {"minecraft:entity_type": "minecraft:zombie"}})
    );
}

#[test]
fn enter_block_criteria_name_their_blocks() {
    let mut a = json!({"criteria": {
        "dive": {"trigger": "minecraft:enter_block",
            "conditions": {"block": "m:giant_lily_pad"}},
        "swim": {"trigger": "minecraft:enter_block",
            "conditions": {"blocks": ["minecraft:water"]}},
        "has": {"trigger": "minecraft:recipe_unlocked",
            "conditions": {"recipe": "m:boat"}}}});
    assert!(upgrade_advancement(&mut a));
    assert_eq!(
        a["criteria"]["dive"]["conditions"],
        json!({"blocks": "m:giant_lily_pad"})
    );
    assert_eq!(
        a["criteria"]["swim"]["conditions"],
        json!({"blocks": ["minecraft:water"]})
    );
    assert_eq!(
        a["criteria"]["has"]["conditions"],
        json!({"recipe": "m:boat"})
    );
    // Already 26.3's: unchanged.
    assert!(!upgrade_advancement(&mut a));
    assert!(!upgrade_advancement(&mut json!({"parent": "m:root"})));
}

#[test]
fn upgrades_ingredients() {
    let mut r = json!({"type": "minecraft:crafting_shaped", "pattern": ["##"],
        "key": {"#": {"item": "gem:gem"}, "s": {"tag": "c:rods/wooden"}},
        "result": {"id": "gem:gem_block", "count": 1}});
    assert!(upgrade_recipe(&mut r));
    assert_eq!(r["key"], json!({"#": "gem:gem", "s": "#c:rods/wooden"}));
    let mut custom = json!({"type": "gem:infuse", "ingredient": {"item": "gem:gem"}});
    assert!(!upgrade_recipe(&mut custom));
    let mut tag_list = json!({"type": "minecraft:smelting",
        "ingredient": [{"tag": "c:ores"}, {"item": "gem:gem"}]});
    assert!(!upgrade_recipe(&mut tag_list));
}

/// A recipe already in 26.3's form, as a mod made for 26.3 writes it, is
/// kept as it is and counted as one that loads: its list of items too.
#[test]
fn a_recipe_already_in_26_3_form_is_kept() {
    let list = json!(["minecraft:coal", "minecraft:charcoal"]);
    assert_eq!(ingredient(&list), Some(list.clone()));
    let mut torch = json!({"type": "minecraft:crafting_shaped", "pattern": ["X", "#"],
        "key": {"#": "minecraft:stick", "X": ["minecraft:coal", "minecraft:charcoal"]},
        "result": {"id": "m:torch", "count": 4}});
    let before = torch.clone();
    assert!(upgrade_recipe(&mut torch));
    assert_eq!(torch, before);
    // A tag still can't be in a list.
    assert_eq!(ingredient(&json!(["#c:coal", "minecraft:charcoal"])), None);
}

/// A nested reference to 1.21.1's built-in empty table becomes an empty
/// entry, with its weight.
#[test]
fn the_empty_loot_table_becomes_an_empty_entry() {
    let mut table = json!({"pools": [{"rolls": 1.0, "entries": [
        {"type": "minecraft:loot_table", "value": "minecraft:empty", "weight": 3},
        {"type": "minecraft:loot_table", "value": "m:other"}]}]});
    upgrade_loot(&mut table);
    assert_eq!(
        table["pools"][0]["entries"],
        json!([{"type": "minecraft:empty", "weight": 3},
            {"type": "minecraft:loot_table", "value": "m:other"}])
    );
}

/// 26.3 names a tag entry's tag in `items`, and refuses to open a world over a table still
/// using `name`. An item entry keeps its `name`, and custom data is the mod's own.
#[test]
fn loot_tag_entries_name_their_tag_in_items() {
    let mut table = json!({"pools": [{"rolls": 1.0, "entries": [
        {"type": "minecraft:tag", "name": "m:gems", "expand": true, "weight": 3},
        {"type": "minecraft:alternatives", "children": [
            {"type": "minecraft:group", "children": [
                {"type": "tag", "name": "m:gems", "expand": false}]},
            {"type": "minecraft:item", "name": "m:bag", "functions": [
                {"function": "minecraft:set_contents", "component": "minecraft:container",
                    "entries": [{"type": "minecraft:tag", "name": "c:ingots", "expand": true}]},
                {"function": "minecraft:set_components", "components": {
                    "minecraft:custom_data": {"pools": [{"entries": [{"type": "tag", "name": "quest_key"}]}]}}},
                {"function": "minecraft:set_custom_data",
                    "tag": {"pools": [{"entries": [{"type": "minecraft:tag", "name": "m:marker"}]}]}}]}]},
        {"type": "minecraft:loot_table", "value": {"pools": [{"rolls": 1.0, "entries": [
            {"type": "minecraft:tag", "name": "m:gems", "expand": true}]}]}}]}]});
    upgrade_loot(&mut table);
    assert_eq!(
        table["pools"][0]["entries"],
        json!([{"type": "minecraft:tag", "items": "#m:gems", "expand": true, "weight": 3},
            {"type": "minecraft:alternatives", "children": [
                {"type": "minecraft:group", "children": [
                    {"type": "tag", "items": "#m:gems", "expand": false}]},
                {"type": "minecraft:item", "name": "m:bag", "modifier": [
                    {"type": "minecraft:set_contents", "component": "minecraft:container",
                        "entries": [{"type": "minecraft:tag", "items": "#c:ingots", "expand": true}]},
                    {"type": "minecraft:set_components", "components": {
                        "minecraft:custom_data": {"pools": [{"entries": [{"type": "tag", "name": "quest_key"}]}]}}},
                    {"type": "minecraft:set_custom_data",
                        "tag": {"pools": [{"entries": [{"type": "minecraft:tag", "name": "m:marker"}]}]}}]}]},
            {"type": "minecraft:loot_table", "value": {"pools": [{"rolls": 1.0, "entries": [
                {"type": "minecraft:tag", "items": "#m:gems", "expand": true}]}]}}])
    );
    let done = table.clone();
    upgrade_loot(&mut table);
    assert_eq!(table, done, "a table already in 26.3's shape is left alone");
}

/// 26.3 has neither `block_state_property` nor a `reference` function, and refuses to open a
/// world over a table naming one; a `sequence` keeps its steps in `functions`.
#[test]
fn loot_names_26_3_dropped_are_rewritten() {
    let state = |old: bool| {
        if old {
            json!({"condition": "block_state_property", "block": "m:crop", "properties": {"age": {"min": "3"}}})
        } else {
            json!({"type": "minecraft:match_block", "blocks": "m:crop", "state": {"age": {"min": "3"}}})
        }
    };
    let mut table = json!({"pools": [{"rolls": 1.0, "entries": [],
        "conditions": [{"condition": "minecraft:inverted", "term": state(true)}]},
        {"rolls": 1.0, "entries": [],
        "conditions": [{"condition": "minecraft:any_of", "terms": [state(true),
            {"condition": "minecraft:block_state_property", "block": "m:crop"}]}]}],
        "functions": [{"function": "minecraft:reference", "name": "m:double_it"},
            {"function": "reference", "name": "m:bare"},
            {"function": "minecraft:sequence", "functions": [
                {"function": "minecraft:reference", "name": "m:inner"},
                {"function": "minecraft:set_count", "count": 2.0, "conditions": [state(true)]}]}]});
    upgrade_loot(&mut table);
    assert_eq!(
        table["pools"][0]["condition"],
        json!({"type": "minecraft:inverted", "term": state(false)})
    );
    assert_eq!(
        table["pools"][1]["condition"]["terms"],
        json!([state(false), {"type": "minecraft:match_block", "blocks": "m:crop"}])
    );
    assert_eq!(
        table["modifier"],
        json!(["m:double_it", "m:bare", {"type": "minecraft:sequence", "functions": ["m:inner",
            {"type": "minecraft:set_count", "count": 2.0, "condition": state(false)}]}])
    );
    let done = table.clone();
    upgrade_loot(&mut table);
    assert_eq!(table, done, "a table already in 26.3's shape is left alone");
    // A conditional reference has no 26.3 form as a bare id: its condition must not be lost.
    let mut conditional = json!({"functions": [{"function": "minecraft:reference", "name": "m:x",
        "conditions": [{"condition": "minecraft:survives_explosion"}]}]});
    upgrade_loot(&mut conditional);
    assert_eq!(
        conditional["modifier"][0]["condition"],
        json!({"type": "minecraft:survives_explosion"})
    );
}

#[test]
fn upgrades_loot_tables() {
    let mut slab = json!({"type": "minecraft:block", "pools": [{"rolls": 1.0, "entries": [{
        "type": "minecraft:item", "name": "m:slab",
        "functions": [{"function": "minecraft:set_count", "count": 2.0, "add": false,
            "conditions": [{"condition": "minecraft:block_state_property", "block": "m:slab",
                "properties": {"type": "double"}}]},
            {"function": "minecraft:explosion_decay"}]}]}]});
    upgrade_loot(&mut slab);
    assert_eq!(
        slab["pools"][0]["entries"][0]["modifier"][0],
        json!({"type": "minecraft:set_count", "count": 2.0, "add": false,
            "condition": {"type": "minecraft:match_block", "blocks": "m:slab",
                "state": {"type": "double"}}})
    );
    let silk = json!({"condition": "minecraft:match_tool", "predicate": {"predicates": {
        "minecraft:enchantments": [{"enchantments": "minecraft:silk_touch", "levels": {"min": 1}}]}}});
    let shears =
        json!({"condition": "minecraft:match_tool", "predicate": {"items": "minecraft:shears"}});
    let mut glass = json!({"pools": [{"conditions": [silk.clone()], "entries": []},
        {"conditions": [{"condition": "minecraft:any_of", "terms": [silk, shears]},
            {"condition": "minecraft:survives_explosion"}], "entries": []}]});
    upgrade_loot(&mut glass);
    assert_eq!(
        glass["pools"][0]["condition"],
        "minecraft:tool/can_silk_touch"
    );
    assert_eq!(
        glass["pools"][1]["condition"],
        json!({"type": "minecraft:all_of", "terms": [
            {"type": "minecraft:any_of", "terms": ["minecraft:tool/can_silk_touch", "minecraft:tool/can_shear"]},
            {"type": "minecraft:survives_explosion"}]})
    );
    // A loot table already in 26.3's shape stays as it is.
    let mut new = glass.clone();
    upgrade_loot(&mut new);
    assert_eq!(new, glass);
}

/// Entity predicates in 26.3's keys, as its own tables write them; the
/// 1.21 shape never matched in the game's loot code.
#[test]
fn entity_predicates_get_26_3_keys() {
    let mut t = json!({"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "m:hide",
    "functions": [{"function": "minecraft:furnace_smelt", "conditions": [{
        "condition": "minecraft:entity_properties", "entity": "this",
        "predicate": {"flags": {"is_on_fire": true}}}]}],
    "conditions": [
        {"condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"type": "minecraft:cow", "vehicle": {"type": "#minecraft:boats"},
                "type_specific": {"type": "minecraft:frog", "variant": "minecraft:warm"}}},
        {"condition": "minecraft:damage_source_properties", "predicate": {
            "source_entity": {"type": "minecraft:player", "equipment": {"mainhand": {"items": "minecraft:shears"}}},
            "is_direct": true}},
        {"condition": "minecraft:entity_properties", "entity": "attacker",
            "predicate": {"type_specific": {"type": "minecraft:slime", "size": {"min": 2}}}},
        {"condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"type_specific": {"type": "sheep", "sheared": false, "color": "black"}}}
    ]}]}]});
    upgrade_loot(&mut t);
    let e = &t["pools"][0]["entries"][0];
    assert_eq!(
        e["modifier"][0]["condition"]["predicate"],
        json!({"minecraft:flags": {"is_on_fire": true}})
    );
    let c = &e["condition"]["terms"];
    assert_eq!(
        c[0]["predicate"],
        json!({"minecraft:entity_type": "minecraft:cow",
            "minecraft:vehicle": {"minecraft:entity_type": "#minecraft:boats"},
            "minecraft:components": {"minecraft:frog/variant": "minecraft:warm"}})
    );
    assert_eq!(
        c[1]["predicate"],
        json!({"source_entity": {"minecraft:entity_type": "minecraft:player",
            "minecraft:equipment": {"mainhand": {"items": "minecraft:shears"}}}, "is_direct": true})
    );
    assert_eq!(
        c[2]["predicate"],
        json!({"minecraft:type_specific/cube_mob": {"size": {"min": 2}}})
    );
    assert_eq!(
        c[3]["predicate"],
        json!({"minecraft:type_specific/sheep": {"sheared": false},
            "minecraft:components": {"minecraft:sheep/color": "black"}})
    );
    // Already 26.3's shape: unchanged.
    let again = t.clone();
    upgrade_loot(&mut t);
    assert_eq!(t, again);
}

#[test]
fn types_bare_number_ranges() {
    // When Dungeons Arise's and Structory's chests: rolls and counts as
    // bare ranges, nested in each other or in a binomial.
    let mut chest = json!({"pools": [{"rolls": {"min": 1, "max": 2}, "bonus_rolls": 0,
        "entries": [{"type": "minecraft:item", "name": "minecraft:cod", "functions": [
            {"function": "minecraft:set_count", "count": {"min": 3, "max": {"min": 5, "max": 7}}},
            {"function": "minecraft:enchant_with_levels", "levels": {"type": "minecraft:binomial",
                "n": {"min": 1, "max": 3}, "p": 0.5}},
            {"function": "minecraft:limit_count", "limit": {"min": {"min": 0, "max": 1}, "max": 4}},
            {"function": "minecraft:set_count", "count": 2,
                "conditions": [{"condition": "minecraft:match_tool",
                    "predicate": {"count": {"min": 1, "max": 3}}}]}]}]}]});
    upgrade_loot(&mut chest);
    let uniform =
        |min: Value, max: Value| json!({"type": "minecraft:uniform", "min": min, "max": max});
    let pool = &chest["pools"][0];
    assert_eq!(pool["rolls"], uniform(json!(1), json!(2)));
    assert_eq!(pool["bonus_rolls"], 0);
    let modifiers = &pool["entries"][0]["modifier"];
    assert_eq!(
        modifiers[0]["count"],
        uniform(json!(3), uniform(json!(5), json!(7)))
    );
    assert_eq!(modifiers[1]["levels"]["n"], uniform(json!(1), json!(3)));
    // A range stays a range; its bounds are providers.
    assert_eq!(
        modifiers[2]["limit"],
        json!({"min": uniform(json!(0), json!(1)), "max": 4})
    );
    // An item predicate's count is a range too.
    assert_eq!(
        modifiers[3]["condition"]["predicate"]["count"],
        json!({"min": 1, "max": 3})
    );
    // Already typed, it stays as it is.
    let mut again = chest.clone();
    upgrade_loot(&mut again);
    assert_eq!(again, chest);
}

#[test]
fn renames_ids_vanilla_renamed() {
    let mut recipe = json!({"type": "minecraft:crafting_shaped", "pattern": ["c"],
        "key": {"c": {"item": "minecraft:chain"}}, "result": {"id": "m:sign", "count": 1}});
    assert!(renamed_ids(&mut recipe));
    assert_eq!(recipe["key"]["c"]["item"], "minecraft:iron_chain");
    let mut rule = json!({"input_predicate": {"predicate_type": "minecraft:block_match",
        "block": "minecraft:chain"}, "output_state": {"id": "minecraft:chain",
        "properties": {"axis": "y"}}});
    assert!(renamed_ids(&mut rule));
    assert_eq!(rule["input_predicate"]["block"], "minecraft:iron_chain");
    assert_eq!(rule["output_state"]["id"], "minecraft:iron_chain");
    // Only whole ids: other blocks and mods' own chains stay.
    let mut other = json!([
        "minecraft:chain_command_block",
        "m:chain",
        "minecraft:iron_chain"
    ]);
    assert!(!renamed_ids(&mut other));
}

#[test]
fn variant_models_are_the_ones_a_base_model_reaches() {
    let overrides = |edges: &[(&str, &str)]| {
        let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (from, to) in edges {
            map.entry((*from).into()).or_default().insert((*to).into());
        }
        map
    };
    let names = |set: BTreeSet<String>| set.into_iter().collect::<Vec<_>>();
    assert_eq!(
        names(variant_models(&overrides(&[
            ("gem", "glow"),
            ("glow", "bright")
        ]))),
        ["bright", "glow"]
    );
    assert!(variant_models(&overrides(&[("a", "b"), ("b", "a")])).is_empty());
    assert!(variant_models(&BTreeMap::new()).is_empty());
}

#[test]
fn templates_from_blockstate_properties() {
    let door =
        json!({"variants": {"facing=east,half=lower,hinge=left,open=false,powered=false": {}}});
    assert_eq!(
        template("gem_door", &properties(&door)),
        Some("minecraft:oak_door")
    );
    // Models that ignore `powered`: still a door.
    let door = json!({"variants": {"facing=east,half=lower,hinge=left,open=false": {}}});
    assert_eq!(
        template("gem_door", &properties(&door)),
        Some("minecraft:oak_door")
    );
    let trapdoor = json!({"variants": {"facing=east,half=top,open=false": {}}});
    assert_eq!(
        template("gem_trapdoor", &properties(&trapdoor)),
        Some("minecraft:oak_trapdoor")
    );
    let sides = json!({"multipart": [{"when": {"north": "true"}}, {"when": {"east": "true"}},
        {"when": {"south": "true"}}, {"when": {"west": "true"}}]});
    assert_eq!(
        template("gem_pane", &properties(&sides)),
        Some("minecraft:glass_pane")
    );
    assert_eq!(
        template("gem_fence", &properties(&sides)),
        Some("minecraft:oak_fence")
    );
    let fence = json!({"multipart": [{"apply": {}}, {"when": {"north": "true"}, "apply": {}},
        {"when": {"east": "true"}}, {"when": {"south": "true"}}, {"when": {"west": "true"}},
        {"when": {"OR": [{"waterlogged": "true"}]}}]});
    assert_eq!(
        template("gem_fence", &properties(&fence)),
        Some("minecraft:oak_fence")
    );
    assert_eq!(
        template("gem_block", &properties(&json!({"variants": {"": {}}}))),
        Some("minecraft:stone")
    );
    // Walls and vines have the same sides and up; their values tell them apart.
    let wall = json!({"multipart": [{"when": {"up": "true"}},
        {"when": {"north": "low"}}, {"when": {"east": "tall"}},
        {"when": {"south": "low"}}, {"when": {"west": "low"}}]});
    assert_eq!(
        block_template("gem_wall", &wall),
        Some("minecraft:cobblestone_wall")
    );
    let vine = json!({"multipart": [{"when": {"up": "true"}},
        {"when": {"up": "false", "north": "false", "east": "false", "south": "false",
            "west": "false"}}, {"when": {"north": "true"}}]});
    assert_eq!(block_template("gem_vine", &vine), Some("minecraft:vine"));
    let odd = json!({"variants": {"charge=1,mode=fast": {}}});
    assert_eq!(template("gem_core", &properties(&odd)), None);
    // 26.3 calls 1.21.1's chain the iron chain; `minecraft:chain` is no block.
    let chain = json!({"variants": {"waterlogged=false": {}}});
    assert_eq!(
        template("gem_track", &properties(&chain)),
        Some("minecraft:iron_chain")
    );
}

/// What the game would refuse in a content mod stays out of the carry, so
/// the rest of the mod loads: a helper script among the assets, and a block
/// whose template the game doesn't have.
#[test]
fn content_the_game_refuses_stays_out() {
    let dir = temp_dir("refused");
    let jar = dir.join("refused.jar");
    write_jar(
        &jar,
        &[
            (
                "assets/example/blockstates/track.json",
                br#"{"variants":{"waterlogged=false":{"model":"example:block/track"}}}"#,
            ),
            (
                "assets/example/blockstates/stone.json",
                br#"{"variants":{"":{"model":"example:block/stone"}}}"#,
            ),
            (
                "assets/example/textures/block/generate_colors.sh",
                b"#!/bin/sh\nmagick convert a.png b.png\n",
            ),
            ("assets/example/textures/block/stone.png", b"png"),
        ],
    );
    let out = dir.join("work/mods/example");
    let info = crate::jar::JarInfo {
        mod_id: "example".into(),
        ..Default::default()
    };
    let pack = Pack {
        loaded: &|_| true,
        mods: &|_| false,
    };
    let game_has = |b: &str| b != "minecraft:iron_chain";
    let report = carry(&jar, &info, &out, None, &game_has, &pack, &BTreeMap::new()).unwrap();
    let script = "assets/example/textures/block/generate_colors.sh";
    assert!(
        report.unreadable[script].contains("executable"),
        "{:?}",
        report.unreadable
    );
    assert!(!out.join("carry").join(script).exists());
    assert!(
        out.join("carry/assets/example/textures/block/stone.png")
            .exists()
    );
    assert_eq!(report.blocks["stone"], "minecraft:stone");
    assert!(
        report.blocks_unknown["track"].contains("minecraft:iron_chain"),
        "{:?}",
        report.blocks_unknown
    );
    assert!(
        !out.join("carry/data/example/horizon/block/track.json")
            .exists()
    );
    let _ = fs::remove_dir_all(&dir);
}

/// A small NeoForge jar carried over is a content mod Horizon loads.
#[test]
fn carried_jar_is_a_content_mod() {
    let dir = std::env::temp_dir().join(format!("horizon-port-pack-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("gem-1.0.jar");
    let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    let files: &[(&str, &str)] = &[
        (
            "META-INF/neoforge.mods.toml",
            "license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\ndisplayName = \"Gem\"\n",
        ),
        ("com/example/gem/Gem.class", "not real bytecode"),
        (
            "assets/gem/blockstates/gem_block.json",
            r#"{"variants": {"": {"model": "gem:block/gem_block"}}}"#,
        ),
        (
            "assets/gem/blockstates/gem_door.json",
            r#"{"variants": {"facing=east,half=lower,hinge=left,open=false,powered=false": {"model": "gem:block/gem_door"}}}"#,
        ),
        (
            "assets/gem/blockstates/gem_core.json",
            r#"{"variants": {"charge=1": {"model": "gem:block/gem_core"}}}"#,
        ),
        (
            "assets/gem/models/item/gem.json",
            r#"{"parent": "minecraft:item/generated", "textures": {"layer0": "gem:item/gem"},
                    "overrides": [{"predicate": {"minecraft:trim_type": 0.1}, "model": "gem:item/gem_glowing"}]}"#,
        ),
        // A look the gem's model switches to, not an item of its own.
        (
            "assets/gem/models/item/gem_glowing.json",
            r#"{"parent": "gem:item/gem"}"#,
        ),
        (
            "assets/gem/models/item/gem_block.json",
            r#"{"parent": "gem:block/gem_block"}"#,
        ),
        ("assets/gem/textures/item/gem.png", "png"),
        ("assets/gem/lang/en_us.json", r#"{"item.gem.gem": "Gem"}"#),
        (
            "data/gem/recipe/gem_block.json",
            r####"{"type": "minecraft:crafting_shaped", "pattern": ["###", "###", "###"],
                    "key": {"#": {"item": "gem:gem"}}, "result": {"id": "gem:gem_block", "count": 1}}"####,
        ),
        (
            "data/gem/recipe/infuse.json",
            r#"{"type": "gem:infuse", "ingredient": {"item": "gem:gem"}}"#,
        ),
        (
            "data/gem/loot_table/blocks/gem_block.json",
            r#"{"type": "minecraft:block", "pools": []}"#,
        ),
        (
            "data/minecraft/tags/block/mineable/pickaxe.json",
            r#"{"values": ["gem:gem_block"]}"#,
        ),
        ("data/c/tags/item/gems.json", r#"{"values": ["gem:gem"]}"#),
        (
            "data/gem/lithostitched/worldgen_modifier/houses.json",
            r#"{"type": "lithostitched:add_template_pool_elements",
                    "template_pools": "minecraft:village/plains/houses",
                    "elements": [{"weight": 2, "element": {"element_type": "minecraft:single_pool_element",
                    "location": "gem:hut", "projection": "rigid",
                    "processors": {"processors": [{"processor_type": "lithostitched:block_swap"}]}}}]}"#,
        ),
        (
            "data/minecraft/tags/worldgen/biome/has_structure/village_plains.json",
            r#"{"replace": true, "values": []}"#,
        ),
        // What the game would refuse: vanilla skips these files alone.
        ("assets/gem/lang/ry_UA.json", r#"{"item.gem.gem": "Gem"}"#),
        ("data/gem/tags/item/empty.json", ""),
        (
            "assets/gem/lang/de_de.json",
            "\u{feff}{\"item.gem.gem\": \"Juwel\"}",
        ),
    ];
    for (name, text) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();

    let info = crate::jar::read(&jar).unwrap();
    assert_eq!(
        (info.mod_id.as_str(), info.license.as_str()),
        ("gem", "MIT")
    );
    assert_eq!(info.census.classes, 1);
    let out = dir.join("work/mods/gem");
    let report = carry(
        &jar,
        &info,
        &out,
        None,
        &|_| true,
        &Pack {
            loaded: &|_| true,
            mods: &|_| false,
        },
        &BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(report.copied, 16);
    let unreadable: Vec<&str> = report.unreadable.keys().map(String::as_str).collect();
    assert_eq!(
        unreadable,
        [
            "assets/gem/lang/ry_UA.json",
            "data/gem/tags/item/empty.json"
        ]
    );
    assert_eq!(report.outside.len(), 2);
    // A vanilla tag that replaces is kept as it is: the game honours it.
    let replacing: Value = serde_json::from_slice(
        &fs::read(
            out.join("carry/data/minecraft/tags/worldgen/biome/has_structure/village_plains.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(replacing, json!({"replace": true, "values": []}));
    assert!(!out.join("carry/data/gem/tags/item/empty.json").exists());
    // A byte-order mark is dropped, the file kept.
    assert_eq!(
        fs::read(out.join("carry/assets/gem/lang/de_de.json")).unwrap()[0],
        b'{'
    );
    assert_eq!((report.recipes_upgraded, report.recipes_kept.len()), (1, 1));
    assert_eq!(report.item_definitions_added, 2);
    assert_eq!(report.blocks["gem_door"], "minecraft:oak_door");
    assert_eq!(report.blocks["gem_block"], "minecraft:stone");
    assert_eq!(
        report.blocks_unknown.keys().collect::<Vec<_>>(),
        ["gem_core"]
    );
    assert_eq!(report.items, 1);
    let carried = out.join("carry");
    assert!(!carried.join("com").exists());
    let recipe: Value =
        serde_json::from_slice(&fs::read(carried.join("data/gem/recipe/gem_block.json")).unwrap())
            .unwrap();
    assert_eq!(recipe["key"]["#"], "gem:gem");
    // A lithostitched pool addition, as a file the game merges, upgraded
    // as the mod's own pools are.
    let added: Value = serde_json::from_slice(
        &fs::read(carried.join("data/gem/worldgen/template_pool/horizon_added/houses.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        added["horizon:add_to"],
        json!(["minecraft:village/plains/houses"])
    );
    assert_eq!(
        added["elements"][0]["element"]["processors"],
        json!({"processors": []})
    );
    assert_eq!(
        report.worldgen_types.added_to["minecraft:village/plains/houses"],
        1
    );

    // Horizon's own reader accepts it: blocks and items declared, files fenced.
    let package = horizon_mod_package::Package::read(&carried).unwrap();
    let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
    let blocks: Vec<&str> = content.blocks.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(blocks, ["gem:gem_block", "gem:gem_door"]);
    assert_eq!(content.items.len(), 1);
    assert_eq!(content.items[0].id, "gem:gem");
    fs::remove_dir_all(&dir).unwrap();
}

/// A loot table naming an item the carry left out stays outside, wherever it names it;
/// tables with only declared items, vanilla's items or tags are carried.
#[test]
fn loot_tables_naming_an_undeclared_item_stay_outside() {
    let dir = temp_dir("loot-unregistered");
    let jar = dir.join("loot.jar");
    let entry = |name: &str, more: &str| {
        String::from(
            r#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:alternatives", "children": [{"type": "minecraft:item", "name": "NAME"MORE}]}]}]}"#
        )
        .replace("NAME", name)
        .replace("MORE", more)
    };
    let tool = |items: &str| {
        String::from(
            r#", "conditions": [{"condition": "minecraft:match_tool", "predicate": {"items": ITEMS}}]"#
        )
        .replace("ITEMS", items)
    };
    let set = r#", "functions": [{"function": "minecraft:set_item", "item": "example:ghost"}]"#;
    // Custom data is the mod's own: an `items` in it isn't a predicate's.
    let data = r#", "functions": [{"function": "minecraft:set_components", "components": {"minecraft:custom_data": {"items": "example:ghost"}}}, {"function": "minecraft:set_custom_data", "tag": {"items": "example:ghost"}}]"#;
    let tables = [
        ("dust", entry("example:dust", ""), true),
        ("dirt", entry("minecraft:dirt", ""), true),
        (
            "tagged",
            entry("example:dust", &tool("\"#example:ghost\"")),
            true,
        ),
        ("folder", entry("example:materials/dust", ""), true),
        ("data", entry("example:dust", data), true),
        ("ghost", entry("example:ghost", ""), false),
        ("nested/set", entry("example:dust", set), false),
        (
            "tool",
            entry("example:dust", &tool("\"example:ghost\"")),
            false,
        ),
        (
            "tools",
            entry("example:dust", &tool("[\"example:ghost\"]")),
            false,
        ),
    ]
    .map(|(name, table, kept)| {
        (
            format!("data/example/loot_table/blocks/{name}.json"),
            table,
            kept,
        )
    });
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    let mut files = vec![
        ("assets/example/models/item/dust.json", model),
        ("assets/example/models/item/materials/dust.json", model),
    ];
    files.extend(
        tables
            .iter()
            .map(|(name, table, _)| (name.as_str(), table.as_bytes())),
    );
    write_jar(&jar, &files);
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    for (name, _, kept) in &tables {
        assert_eq!(out.join("carry").join(name).exists(), *kept, "{name}");
        assert_eq!(out.join("outside").join(name).exists(), !kept, "{name}");
        assert_eq!(
            report.loot_tables_unregistered.contains(name),
            !kept,
            "{name}"
        );
    }
    assert!(report.recipes_unregistered.is_empty());
    fs::remove_dir_all(&dir).unwrap();
}

/// A table naming one of the mod's own tables that isn't carried (moved out, unreadable or
/// not in the jar) goes out too, however long the chain; one naming a carried table, or
/// another namespace's, stays.
#[test]
fn loot_tables_naming_a_table_not_carried_stay_outside() {
    let dir = temp_dir("loot-nested");
    let jar = dir.join("nested.jar");
    let table = |entry: &str| {
        format!(r#"{{"type": "minecraft:chest", "pools": [{{"rolls": 1, "entries": [{entry}]}}]}}"#)
    };
    let nests = |value: &str| {
        table(&format!(
            r#"{{"type": "minecraft:loot_table", "value": {value}}}"#
        ))
    };
    let dust = |function: &str| {
        table(&format!(
            r#"{{"type": "minecraft:item", "name": "example:dust", "functions": [{function}]}}"#
        ))
    };
    let tables = [
        ("bad", table(r#"{"type": "minecraft:item", "name": "example:ghost"}"#), false),
        ("good", dust(""), true),
        // The names run against the chain, so no walk order moves it in one pass.
        ("a_third", nests(r#""example:chests/b_second""#), false),
        ("b_second", nests(r#""example:chests/c_first""#), false),
        ("c_first", nests(r#""example:bad""#), false),
        ("list", nests(r#"["example:good", "example:bad"]"#), false),
        ("inline", nests(&nests(r#""example:bad""#)), false),
        (
            "container",
            dust(r#"{"type": "minecraft:set_loot_table", "loot_table_id": "example:bad"}"#),
            false,
        ),
        ("nests_broken", nests(r#""example:broken""#), false),
        ("nests_absent", nests(r#""example:absent""#), false),
        ("nests_good", nests(r#""example:good""#), true),
        ("nests_vanilla", nests(r#""minecraft:chests/simple_dungeon""#), true),
        ("cycle", nests(r#""example:chests/cycle""#), true),
        (
            "data",
            dust(r#"{"function": "minecraft:set_custom_data", "tag": {"type": "minecraft:loot_table", "value": "example:bad"}}"#),
            true,
        ),
    ]
    .map(|(name, table, kept)| {
        let folder = if ["bad", "good"].contains(&name) { "" } else { "chests/" };
        (format!("data/example/loot_table/{folder}{name}.json"), table, kept)
    });
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    let mut files = vec![
        ("assets/example/models/item/dust.json", model),
        ("data/example/loot_table/broken.json", b"{"),
    ];
    files.extend(
        tables
            .iter()
            .map(|(name, table, _)| (name.as_str(), table.as_bytes())),
    );
    write_jar(&jar, &files);
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    for (name, _, kept) in &tables {
        assert_eq!(out.join("carry").join(name).exists(), *kept, "{name}");
        assert_eq!(out.join("outside").join(name).exists(), !kept, "{name}");
        assert_eq!(
            report.loot_tables_unregistered.contains(name),
            !kept,
            "{name}"
        );
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// A recipe or loot table naming one of the mod's own data components (a content mod declares
/// none) is moved out like one naming an undeclared item: the game refuses the whole pack for
/// it. Vanilla components and another namespace's stay.
#[test]
fn own_data_components_move_out() {
    let dir = temp_dir("own-components");
    let jar = dir.join("own-components.jar");
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    let files: [(&str, &[u8], bool); 9] = [
        (
            "data/example/recipe/filled.json",
            br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle", "components": {"example:contents": {"amount": 250}}}}"#,
            false,
        ),
        (
            "data/example/recipe/emptied.json",
            br#"{"type": "minecraft:crafting_shapeless", "ingredients": [{"item": "example:bottle", "components": {"!example:contents": {}}}], "result": {"id": "minecraft:glass_bottle"}}"#,
            false,
        ),
        (
            "data/example/recipe/named.json",
            br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle", "components": {"minecraft:custom_name": "'Bottle'"}}}"#,
            true,
        ),
        (
            "data/example/recipe/plain.json",
            br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle"}}"#,
            true,
        ),
        (
            "data/example/loot_table/blocks/filled.json",
            br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "example:bottle", "functions": [{"function": "minecraft:set_components", "components": {"example:contents": {"amount": 1}}}]}]}]}"#,
            false,
        ),
        (
            "data/example/recipe/tagged.json",
            br#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:glass_bottle"], "result": {"id": "example:bottle", "components": {"minecraft:custom_data": {"components": {"example:contents": 1}}}}}"#,
            true,
        ),
        (
            "data/example/loot_table/blocks/tagged.json",
            br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "example:bottle", "functions": [{"function": "minecraft:set_custom_data", "tag": {"components": {"example:contents": 1}}}]}]}]}"#,
            true,
        ),
        (
            "data/example/loot_table/blocks/sheared.json",
            br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "conditions": [{"condition": "minecraft:entity_properties", "entity": "this", "predicate": {"components": {"example:contents": {}}}}], "entries": [{"type": "minecraft:item", "name": "example:bottle"}]}]}"#,
            false,
        ),
        (
            "data/example/loot_table/blocks/plain.json",
            br#"{"type": "minecraft:block", "pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "example:bottle"}]}]}"#,
            true,
        ),
    ];
    let mut all = vec![("assets/example/models/item/bottle.json", model)];
    all.extend(files.iter().map(|(name, bytes, _)| (*name, *bytes)));
    write_jar(&jar, &all);
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    for (name, _, kept) in &files {
        assert_eq!(out.join("carry").join(name).exists(), *kept, "{name}");
        assert_eq!(out.join("outside").join(name).exists(), !kept, "{name}");
        let rel = name.to_string();
        let moved = report.recipes_unregistered.contains(&rel)
            || report.loot_tables_unregistered.contains(&rel);
        assert_eq!(moved, !kept, "{name}");
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// A jar version the game can't read (none at all, as a NeoForge `${file.jarVersion}` with no
/// `Implementation-Version` gives, or one that isn't semver) is written so the game's manifest
/// reader takes the carried mod, keeping the jar's text; a readable one is kept as it is.
#[test]
fn a_jar_version_the_game_cant_read_is_made_readable() {
    let dir = temp_dir("jar-version");
    let jar = dir.join("version.jar");
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    write_jar(&jar, &[("assets/example/models/item/dust.json", model)]);
    for (version, written) in [
        ("", "0.0.0"),
        ("0.22.0A02-1.21.1", "0.22.0+0-22-0A02-1-21-1"),
        ("1.21.1-1.4.2", "1.21.1-1.4.2"),
        ("2.0", "2.0"),
        ("99999999999999999999.0", "0.0.0+99999999999999999999-0"),
    ] {
        let info = crate::jar::JarInfo {
            mod_id: "example".into(),
            version: version.into(),
            ..Default::default()
        };
        let pack = Pack {
            loaded: &|_| true,
            mods: &|_| false,
        };
        let out = dir.join(format!("out-{written}"));
        carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
        let text = fs::read_to_string(out.join("carry/horizon-mod.toml")).unwrap();
        let manifest = horizon_mod_package::Manifest::parse(&text);
        assert!(manifest.is_ok(), "{version:?}: {manifest:?}");
        assert_eq!(manifest.unwrap().version, written, "{version:?}");
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// A mod's own processing recipes become machine declarations the content
/// loader reads, grouped by recipe type; another mod's type stays out, and a
/// recipe the game would refuse (an undeclared result) leaves its machine out.
#[test]
fn machine_recipes_become_machine_declarations() {
    let dir = temp_dir("machines");
    let jar = dir.join("machines.jar");
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    write_jar(
        &jar,
        &[
            ("assets/example/models/item/crusher.json", model),
            ("assets/example/models/item/dust.json", model),
            (
                "assets/example/blockstates/crusher.json",
                br#"{"variants": {"": {"model": "example:block/crusher"}}}"#,
            ),
            (
                "data/example/recipe/crushing/iron.json",
                br#"{"type": "example:crushing", "ingredients": [{"item": "example:dust"}], "result": {"id": "example:dust", "count": 2}, "processing_time": 100, "energy": 20}"#,
            ),
            (
                "data/example/recipe/crushing/gold.json",
                br#"{"type": "example:crushing", "ingredients": [{"tag": "c:raw_materials"}], "result": {"item": "example:dust"}, "processing_time": 60}"#,
            ),
            (
                "data/example/recipe/crushing/ghost.json",
                br#"{"type": "example:crushing", "ingredients": [{"item": "example:dust"}], "result": {"id": "example:ghost"}, "processing_time": 10}"#,
            ),
            (
                "data/example/recipe/from_ghost.json",
                br#"{"type": "minecraft:crafting_shapeless", "ingredients": [{"item": "example:ghost"}], "result": {"id": "example:dust"}}"#,
            ),
            (
                "data/example/recipe/shaped_ghost.json",
                br##"{"type": "minecraft:crafting_shaped", "pattern": ["#"], "key": {"#": {"item": "example:ghost"}}, "result": {"id": "example:dust"}}"##,
            ),
            (
                "data/example/recipe/other.json",
                br#"{"type": "other:crushing", "ingredients": [{"item": "example:dust"}], "result": {"id": "example:dust"}, "time": 10}"#,
            ),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    assert_eq!((report.machines, report.machine_recipes), (1, 2));
    assert_eq!(
        report.recipes_unregistered,
        [
            "data/example/recipe/crushing/ghost.json",
            "data/example/recipe/from_ghost.json",
            "data/example/recipe/shaped_ghost.json",
        ]
    );
    // Converted machine recipes are no longer reported as kept unknown types.
    assert!(
        !report
            .recipes_kept
            .iter()
            .any(|f| f == "crushing/iron.json" || f == "crushing/gold.json")
    );
    assert!(report.recipes_kept.iter().any(|f| f == "other.json"));
    let machine: Value = serde_json::from_slice(
        &fs::read(out.join("carry/data/example/horizon/machine/crushing.json")).unwrap(),
    )
    .unwrap();
    let recipes = machine["recipes"].as_array().unwrap();
    assert_eq!(recipes.len(), 2);
    assert_eq!(recipes[0]["inputs"], json!(["example:dust"]));
    assert_eq!(recipes[0]["time"], 100);
    assert_eq!(recipes[0]["energy"], 20);
    assert_eq!(
        recipes[1]["outputs"],
        json!([{"id": "example:dust", "count": 1}])
    );
    // The content loader reads it as a machine.
    let carried = out.join("carry");
    let package = horizon_mod_package::Package::read(&carried).unwrap();
    let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
    assert_eq!(content.machines.len(), 1);
    assert_eq!(content.machines[0].id, "example:crushing");
    fs::remove_dir_all(&dir).unwrap();
}

/// Without the oracle every item is a stick: the ones the vanilla armour tags name (directly
/// or through the mod's own tag) are worn in their slot, one to a stack.
#[test]
fn armour_the_vanilla_armour_tags_name_is_worn_in_its_slot() {
    let dir = temp_dir("armor");
    let jar = dir.join("armor.jar");
    let model: &[u8] = br#"{"parent": "minecraft:item/generated"}"#;
    write_jar(
        &jar,
        &[
            ("assets/example/models/item/hat.json", model),
            ("assets/example/models/item/robe.json", model),
            ("assets/example/models/item/gem.json", model),
            (
                "data/minecraft/tags/item/head_armor.json",
                br#"{"values": ["example:hat"]}"#,
            ),
            (
                "data/minecraft/tags/item/chest_armor.json",
                br##"{"values": ["#example:armors/chest"]}"##,
            ),
            (
                "data/example/tags/item/armors/chest.json",
                br#"{"values": [{"id": "example:robe", "required": false}]}"#,
            ),
        ],
    );
    let out = dir.join("work/mods/example");
    carry_alone(&jar, &out).unwrap();
    let decl = |m: &str| -> Value {
        let f = out.join(format!("carry/data/example/horizon/item/{m}.json"));
        serde_json::from_slice(&fs::read(f).unwrap()).unwrap()
    };
    let worn = |slot: &str| {
        json!({"template": "minecraft:stick", "max_stack_size": 1,
            "components": {"minecraft:equippable": {"slot": slot}}})
    };
    let (hat, robe, gem) = (decl("hat"), decl("robe"), decl("gem"));
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(hat, worn("head"));
    assert_eq!(robe, worn("chest"));
    assert_eq!(gem, json!({"template": "minecraft:stick"}));
}

/// A mod shipping its files under other names than its id: the
/// namespaces its own files name are its, compat files for other mods
/// and a pack mod's namespace stay outside.
#[test]
fn claims_the_namespaces_its_files_name() {
    let dir = std::env::temp_dir().join(format!("horizon-port-pack-ns-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("towers-1.0.jar");
    let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    let files: &[(&str, &str)] = &[
        (
            "META-INF/neoforge.mods.toml",
            "license = \"MIT\"\n[[mods]]\nmodId = \"towers\"\nversion = \"1.0\"\n",
        ),
        // Its tag addition names its structure; the structure names its pool.
        (
            "data/minecraft/tags/worldgen/structure/village.json",
            r#"{"values": ["towers_wg:tower"]}"#,
        ),
        (
            "data/towers_wg/worldgen/structure/tower.json",
            r#"{"type": "minecraft:jigsaw", "start_pool": "kaisyn:tower/start"}"#,
        ),
        ("data/kaisyn/structure/tower.nbt", "nbt"),
        (
            "data/towers_wg/tags/worldgen/biome/has_tower.json",
            r#"{"replace": true, "values": ["minecraft:plains"]}"#,
        ),
        (
            "assets/kaisyn/blockstates/brick.json",
            r#"{"variants": {}}"#,
        ),
        // Compat for a mod outside the pack, named by nothing of its own.
        ("data/wares/loot_table/crate.json", r#"{"pools": []}"#),
        // Tags for a mod outside the pack, named by its own model: no claim.
        (
            "data/create/tags/block/brittle.json",
            r#"{"values": ["kaisyn:brick"]}"#,
        ),
        (
            "assets/kaisyn/models/block/brick.json",
            r#"{"parent": "create:block/casing"}"#,
        ),
        // A pack mod's config naming the mod's sets, and a loader's file.
        (
            "data/cristel/config/towers.json",
            r#"{"sets": ["towers_wg:towns"]}"#,
        ),
        (
            "data/neoforge/loot_modifiers/global.json",
            r#"{"entries": ["towers_wg:x"]}"#,
        ),
    ];
    for (name, text) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let info = crate::jar::read(&jar).unwrap();
    let out = dir.join("work/mods/towers");
    let pack = Pack {
        loaded: &|_| true,
        mods: &|m| m == "cristel",
    };
    let report = carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
    assert_eq!(report.namespaces, ["kaisyn", "towers_wg"]);
    assert_eq!(report.worldgen, 2);
    assert_eq!(
        report.outside,
        [
            "data/wares/loot_table/crate.json",
            "data/create/tags/block/brittle.json",
            "data/cristel/config/towers.json",
            "data/neoforge/loot_modifiers/global.json",
        ]
    );
    // No block is declared from another namespace's blockstate.
    assert!(report.blocks.is_empty());
    let carried = out.join("carry");
    let package = horizon_mod_package::Package::read(&carried).unwrap();
    assert_eq!(package.manifest.namespaces, ["kaisyn", "towers_wg"]);
    let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
    assert!(
        content
            .files
            .contains(&"data/kaisyn/structure/tower.nbt".to_owned())
    );
    assert!(content.blocks.is_empty());
    // Its own tag that replaces is the same tag added to.
    let tag: Value = serde_json::from_slice(
        &fs::read(carried.join("data/towers_wg/tags/worldgen/biome/has_tower.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(tag, json!({"values": ["minecraft:plains"]}));
    fs::remove_dir_all(&dir).unwrap();
}

/// A biome modifier that names its biomes by the loader's convention tags
/// (`#c:is_overworld`) brings those tags along, as a structure does: the
/// game has no loader to supply them and skips a modifier whose tag it
/// doesn't know, so the mod's ores never generate.
#[test]
fn biome_modifiers_bring_the_convention_tags_they_name() {
    let dir = temp_dir("modifier-conventions");
    let jar = dir.join("ores.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/neoforge/biome_modifier/tin.json",
                br##"{"type": "neoforge:add_features", "biomes": "#c:is_overworld",
                        "features": "example:tin_ore", "step": "underground_ores"}"##,
            ),
            (
                "data/example/forge/biome_modifier/nether_tin.json",
                br##"{"type": "forge:add_features", "biomes": "#c:is_nether",
                        "features": "example:nether_tin_ore", "step": "underground_ores"}"##,
            ),
        ],
    );
    let biomes = BTreeMap::from([
        (
            "is_overworld".to_owned(),
            json!({"values": ["minecraft:plains"]}),
        ),
        (
            "is_nether".to_owned(),
            json!({"values": ["minecraft:nether_wastes"]}),
        ),
        (
            "is_end".to_owned(),
            json!({"values": ["minecraft:the_end"]}),
        ),
    ]);
    let conventions = BTreeMap::from([("worldgen/biome".to_owned(), biomes)]);
    let info = crate::jar::JarInfo {
        mod_id: "example".into(),
        ..Default::default()
    };
    let pack = Pack {
        loaded: &|_| true,
        mods: &|_| false,
    };
    let out = dir.join("out");
    let report = carry(&jar, &info, &out, None, &|_| true, &pack, &conventions).unwrap();
    let tags = out.join("carry/data/c/tags/worldgen/biome");
    let tag = |t: &str| -> Value {
        serde_json::from_slice(&fs::read(tags.join(format!("{t}.json"))).unwrap()).unwrap()
    };
    assert_eq!(tag("is_overworld"), json!({"values": ["minecraft:plains"]}));
    assert_eq!(
        tag("is_nether"),
        json!({"values": ["minecraft:nether_wastes"]})
    );
    assert!(!tags.join("is_end.json").exists());
    assert_eq!(report.convention_biome_tags, 2);
    fs::remove_dir_all(&dir).unwrap();
}

/// Recipes, and the mod's own item tags, that name the loader's own convention item tags
/// (`#c:dusts/redstone`, whose members are vanilla's) bring them along with the tags they
/// include, since the game has no loader to supply them; a tag the mod holds itself gets the
/// loader's members added, as NeoForge merges them, unless it replaces. Renamed vanilla ids
/// are 26.3's.
#[test]
fn recipes_bring_the_loader_convention_item_tags_they_name() {
    let dir = temp_dir("item-conventions");
    let jar = dir.join("machines.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/recipe/press.json",
                br##"{"type": "minecraft:crafting_shapeless", "ingredients": ["#c:dusts",
                        "#c:ingots/copper", "#c:chains", "#c:gems/diamond", "#c:rods/wooden",
                        "#c:conductive"], "result": {"id": "example:press"}}"##,
            ),
            (
                "data/c/tags/item/conductive.json",
                br##"{"values": ["example:wire", "#c:nuggets/copper"]}"##,
            ),
            (
                "data/c/tags/item/ingots/copper.json",
                br##"{"values": ["example:copper_ingot"]}"##,
            ),
            (
                "data/c/tags/item/gems/diamond.json",
                br##"{"replace": true, "values": ["example:diamond"]}"##,
            ),
            (
                "data/c/tags/item/rods/wooden.json",
                br##"["example:stick"]"##,
            ),
        ],
    );
    let items = BTreeMap::from([
        (
            "dusts".to_owned(),
            json!({"values": ["#c:dusts/redstone", "#c:dusts/glowstone"]}),
        ),
        (
            "dusts/redstone".to_owned(),
            json!({"values": ["minecraft:redstone"]}),
        ),
        (
            "dusts/glowstone".to_owned(),
            json!({"values": ["minecraft:glowstone_dust"]}),
        ),
        (
            "ingots/copper".to_owned(),
            json!({"values": ["minecraft:copper_ingot"]}),
        ),
        ("chains".to_owned(), json!({"values": ["minecraft:chain"]})),
        (
            "rods/wooden".to_owned(),
            json!({"values": ["minecraft:stick"]}),
        ),
        (
            "gems/diamond".to_owned(),
            json!({"values": ["minecraft:diamond"]}),
        ),
        (
            "storage_blocks/redstone".to_owned(),
            json!({"values": ["minecraft:redstone_block"]}),
        ),
        (
            "nuggets".to_owned(),
            json!({"values": ["#c:nuggets/copper"]}),
        ),
        (
            "nuggets/copper".to_owned(),
            json!({"values": ["minecraft:copper_nugget"]}),
        ),
    ]);
    let conventions = BTreeMap::from([("item".to_owned(), items)]);
    let info = crate::jar::JarInfo {
        mod_id: "example".into(),
        ..Default::default()
    };
    let pack = Pack {
        loaded: &|_| true,
        mods: &|_| false,
    };
    let out = dir.join("out");
    let report = carry(&jar, &info, &out, None, &|_| true, &pack, &conventions).unwrap();
    let tags = out.join("carry/data/c/tags/item");
    let tag = |t: &str| -> Value {
        serde_json::from_slice(&fs::read(tags.join(format!("{t}.json"))).unwrap()).unwrap()
    };
    assert_eq!(
        tag("dusts"),
        json!({"values": ["#c:dusts/redstone", "#c:dusts/glowstone"]})
    );
    assert_eq!(
        tag("dusts/redstone"),
        json!({"values": ["minecraft:redstone"]})
    );
    assert_eq!(
        tag("dusts/glowstone"),
        json!({"values": ["minecraft:glowstone_dust"]})
    );
    assert_eq!(
        tag("ingots/copper"),
        json!({"values": ["example:copper_ingot", "minecraft:copper_ingot"]}),
        "the mod's own members, then the loader's"
    );
    assert_eq!(tag("chains"), json!({"values": ["minecraft:iron_chain"]}));
    assert_eq!(
        fs::read(tags.join("rods/wooden.json")).unwrap(),
        br##"["example:stick"]"##,
        "a file that isn't a tag object is the mod's as shipped"
    );
    assert_eq!(
        tag("gems/diamond"),
        json!({"replace": true, "values": ["example:diamond"]}),
        "a replacing tag is the mod's alone"
    );
    assert_eq!(
        tag("nuggets/copper"),
        json!({"values": ["minecraft:copper_nugget"]}),
        "included by the mod's own c:conductive"
    );
    assert!(
        !tags.join("storage_blocks/redstone.json").exists(),
        "named by no recipe"
    );
    assert!(
        !tags.join("nuggets.json").exists(),
        "named by no recipe or tag"
    );
    assert_eq!(report.convention_item_tags, 6);
    fs::remove_dir_all(&dir).unwrap();
}

/// Overrides make looks of the mod's own models only, and never of an item it registers.
#[test]
fn override_targets_lose_their_definition_only_when_they_are_looks() {
    let dir = std::env::temp_dir().join(format!("horizon-port-pack-looks-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("gem-1.0.jar");
    let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    for (name, text) in [
        (
            "META-INF/neoforge.mods.toml",
            "license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\n",
        ),
        (
            "assets/gem/models/item/gem.json",
            r#"{"overrides": [{"model": "gem:item/look"}, {"model": "gem:item/shard"},
                    {"model": "minecraft:item/vanilla_named"}, {"model": "item/unqualified"},
                    {"model": "other:item/foreign"}]}"#,
        ),
        ("assets/gem/models/item/look.json", "{}"),
        ("assets/gem/models/item/shard.json", "{}"),
        ("assets/gem/models/item/vanilla_named.json", "{}"),
        ("assets/gem/models/item/unqualified.json", "{}"),
        ("assets/gem/models/item/foreign.json", "{}"),
        (
            "assets/gem/models/item/left.json",
            r#"{"overrides": [{"model": "gem:item/right"}]}"#,
        ),
        (
            "assets/gem/models/item/right.json",
            r#"{"overrides": [{"model": "gem:item/left"}]}"#,
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let info = crate::jar::read(&jar).unwrap();
    let pack = Pack {
        loaded: &|_| true,
        mods: &|_| false,
    };
    let facts: Facts = serde_json::from_value(json!({"blocks": {}, "items": {
        "gem:shard": {"class": "net.minecraft.world.item.Item", "max_stack_size": 64, "rarity": "common"}}}))
    .unwrap();
    let defined = |out: &Path, m: &str| {
        out.join(format!("carry/assets/gem/items/{m}.json"))
            .exists()
    };
    let out = dir.join("with-facts");
    carry(
        &jar,
        &info,
        &out,
        Some(&facts),
        &|_| true,
        &pack,
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(!defined(&out, "look"));
    for m in [
        "gem",
        "shard",
        "vanilla_named",
        "unqualified",
        "foreign",
        "left",
        "right",
    ] {
        assert!(defined(&out, m), "{m}");
    }
    let out = dir.join("no-facts");
    carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
    assert!(!defined(&out, "look"));
    assert!(!defined(&out, "shard"));
    assert!(defined(&out, "left") && defined(&out, "right"));
    fs::remove_dir_all(&dir).unwrap();
}

/// The oracle's recipes that passed `neoforge:conditions` are upgraded like any vanilla recipe;
/// recipes absent from the oracle stay outside.
#[test]
fn conditional_recipes_are_the_ones_neoforge_loaded() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-port-pack-conditions-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("gem-1.0.jar");
    let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    let recipe = |flag: &str| {
        json!({"type": "minecraft:stonecutting", "ingredient": {"item": "minecraft:stone"},
            "result": {"id": "minecraft:stone_slab", "count": 2},
            "neoforge:conditions": [{"type": "gem:flag", "flag": flag}]})
        .to_string()
    };
    let other_mod =
        json!({"type": "minecraft:stonecutting", "ingredient": {"item": "minecraft:stone"},
        "result": {"id": "minecraft:stone_slab", "count": 2},
        "neoforge:conditions": [{"type": "neoforge:mod_loaded", "modid": "absent"}]})
        .to_string();
    for (name, text) in [
        (
            "META-INF/neoforge.mods.toml",
            "license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\n".to_owned(),
        ),
        ("data/gem/recipe/on.json", recipe("on")),
        ("data/gem/recipe/off.json", recipe("off")),
        ("data/gem/recipe/other.json", other_mod),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let info = crate::jar::read(&jar).unwrap();
    let pack = Pack {
        loaded: &|m| m == "gem",
        mods: &|_| false,
    };
    let facts: Facts = serde_json::from_value(json!({"blocks": {}, "items": {},
        "recipes": {"gem:on": {"type": "minecraft:stonecutting"}}}))
    .unwrap();
    let out = dir.join("with-facts");
    let report = carry(
        &jar,
        &info,
        &out,
        Some(&facts),
        &|_| true,
        &pack,
        &BTreeMap::new(),
    )
    .unwrap();
    let on: Value =
        serde_json::from_slice(&fs::read(out.join("carry/data/gem/recipe/on.json")).unwrap())
            .unwrap();
    assert_eq!(on["ingredient"], json!("minecraft:stone"));
    assert!(on.get("neoforge:conditions").is_none());
    assert_eq!(
        report.recipes_off,
        ["data/gem/recipe/off.json", "data/gem/recipe/other.json"]
    );
    assert!(!out.join("carry/data/gem/recipe/off.json").exists());
    // Without the oracle: NeoForge's own conditions are read, a mod's own can't be.
    let out = dir.join("no-facts");
    let report = carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
    assert_eq!(
        report.recipes_off,
        [
            "data/gem/recipe/on.json",
            "data/gem/recipe/off.json",
            "data/gem/recipe/other.json"
        ]
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// Seeds place a block of another name (`BlockItem.getBlock`): the item is carried binding that block,
/// and an item whose block is left out stays out.
#[test]
fn items_place_their_block_of_another_name() {
    let dir = std::env::temp_dir().join(format!("horizon-port-pack-seeds-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("gem-1.0.jar");
    let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    zip.start_file(
        "META-INF/neoforge.mods.toml",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\n")
        .unwrap();
    zip.finish().unwrap();
    let info = crate::jar::read(&jar).unwrap();
    let block = |class: &str, item: &str| {
        json!({"class": [class, "net.minecraft.world.level.block.Block"], "properties": {}, "default": "",
            "item": item, "explosion_resistance": 3.0, "friction": 0.6, "speed_factor": 1.0,
            "jump_factor": 1.0, "states": {"": {"hardness": 2.0, "emission": 0, "requires_tool": false,
                "map_color_id": 13, "sound": {"break": "wood"}, "outline": [[0, 0, 0, 1, 1, 1]],
                "collision": [[0, 0, 0, 1, 1, 1]]}}})
    };
    let seeds = |b: &str| {
        json!({"class": "net.minecraft.world.item.ItemNameBlockItem", "max_stack_size": 64,
            "rarity": "common", "block": b})
    };
    let facts: Facts = serde_json::from_value(json!({
        "blocks": {
            "minecraft:oak_planks": block("net.minecraft.world.level.block.Block", "minecraft:oak_planks"),
            "gem:cabbages": block("gem.Cabbages", "gem:cabbage_seeds"),
        },
        "items": {"gem:cabbage_seeds": seeds("gem:cabbages"), "gem:lost_seeds": seeds("gem:lost")}
    }))
    .unwrap();
    let pack = Pack {
        loaded: &|_| true,
        mods: &|_| false,
    };
    let out = dir.join("out");
    let report = carry(
        &jar,
        &info,
        &out,
        Some(&facts),
        &|_| true,
        &pack,
        &BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(
        report.items_unknown.keys().collect::<Vec<_>>(),
        ["lost_seeds"]
    );
    let carried = out.join("carry");
    let package = horizon_mod_package::Package::read(&carried).unwrap();
    let content = horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
    let item = content
        .items
        .iter()
        .find(|i| i.id == "gem:cabbage_seeds")
        .unwrap();
    assert_eq!(item.block.as_deref(), Some("gem:cabbages"));
    fs::remove_dir_all(&dir).unwrap();
}

/// A block lower than its template is carried with its own boxes, and one that can be walked through
/// with none to collide with.
#[test]
fn blocks_are_carried_with_their_own_shapes() {
    let dir = std::env::temp_dir().join(format!("horizon-port-pack-shapes-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("gem-1.0.jar");
    let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    zip.start_file(
        "META-INF/neoforge.mods.toml",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\n")
        .unwrap();
    zip.finish().unwrap();
    let info = crate::jar::read(&jar).unwrap();
    let block = |class: &str, item: &str, outline: &Value, collision: &Value| {
        json!({"class": [class, "net.minecraft.world.level.block.Block"], "properties": {}, "default": "",
            "item": item, "explosion_resistance": 3.0, "friction": 0.6, "speed_factor": 1.0,
            "jump_factor": 1.0, "states": {"": {"hardness": 2.0, "emission": 0, "requires_tool": false,
                "map_color_id": 13, "sound": {"break": "wood"}, "outline": outline,
                "collision": collision}}})
    };
    let item = |b: &str| {
        json!({"class": "net.minecraft.world.item.BlockItem", "max_stack_size": 64,
            "rarity": "common", "block": b})
    };
    let (cube, low) = (json!([[0, 0, 0, 1, 1, 1]]), json!([[0, 0, 0, 1, 0.5, 1]]));
    let facts: Facts = serde_json::from_value(json!({
        "blocks": {
            "minecraft:oak_planks":
                block("net.minecraft.world.level.block.Block", "minecraft:oak_planks", &cube, &cube),
            "gem:bench": block("gem.Bench", "gem:bench", &low, &low),
            "gem:curtain": block("gem.Curtain", "gem:curtain", &low, &json!([])),
            "gem:crate": block("gem.Crate", "gem:crate", &cube, &cube),
        },
        "items": {"gem:bench": item("gem:bench"), "gem:curtain": item("gem:curtain"),
            "gem:crate": item("gem:crate")}
    }))
    .unwrap();
    let pack = Pack {
        loaded: &|_| true,
        mods: &|_| false,
    };
    let out = dir.join("out");
    carry(
        &jar,
        &info,
        &out,
        Some(&facts),
        &|_| true,
        &pack,
        &BTreeMap::new(),
    )
    .unwrap();
    // What was written loads as a content mod.
    let carried = out.join("carry");
    let package = horizon_mod_package::Package::read(&carried).unwrap();
    horizon_mod_package::Content::read(&carried, &package.manifest).unwrap();
    let shapes = |name: &str| {
        let file = carried.join(format!("data/gem/horizon/block/{name}.json"));
        let v: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        (v.get("shapes").cloned(), v.get("collision_shapes").cloned())
    };
    let only = |boxes: Value| Some(json!({ "default": boxes }));
    assert_eq!(shapes("bench"), (only(low.clone()), None));
    assert_eq!(shapes("curtain"), (only(low), only(json!([]))));
    assert_eq!(shapes("crate"), (None, None));
    fs::remove_dir_all(&dir).unwrap();
}

/// A jar entry whose name escapes through a Windows separator writes
/// nothing: not into `carry`, not into `outside`, nowhere.
#[test]
fn entry_names_cannot_escape_the_output() {
    let dir = std::env::temp_dir().join(format!("horizon-port-pack-esc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("evil-1.0.jar");
    let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    for (name, text) in [
        (
            "META-INF/neoforge.mods.toml",
            "license = \"MIT\"\n[[mods]]\nmodId = \"evil\"\nversion = \"1.0\"\n",
        ),
        ("data/evil/recipe/..\\..\\..\\evil.json", "{}"),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let info = crate::jar::read(&jar).unwrap();
    let out = dir.join("work/mods/evil");
    let pack = Pack {
        loaded: &|_| true,
        mods: &|_| false,
    };
    let report = carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
    assert_eq!(report.copied, 0);
    assert!(report.outside.is_empty());
    assert!(!dir.join("evil.json").exists());
    fs::remove_dir_all(&dir).unwrap();
}

/// A 1.21.1 model drawing vanilla's chain is carried with 26.3's
/// `iron_chain` model and texture; other ids that start alike stay.
#[test]
fn carried_models_name_the_renamed_chain() {
    let dir = std::env::temp_dir().join(format!("horizon-port-pack-chain-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("pulley-1.0.jar");
    let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    for (name, text) in [
        (
            "META-INF/neoforge.mods.toml",
            "license = \"MIT\"\n[[mods]]\nmodId = \"pulley\"\nversion = \"1.0\"\n",
        ),
        (
            "assets/pulley/models/block/pulley.json",
            r#"{"parent": "block/chain", "textures": {"0": "minecraft:block/chain",
                    "1": "item/chain", "2": "pulley:block/chain",
                    "3": "minecraft:block/chain_command_block_back"}}"#,
        ),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let info = crate::jar::read(&jar).unwrap();
    let out = dir.join("work/mods/pulley");
    let pack = Pack {
        loaded: &|_| true,
        mods: &|_| false,
    };
    carry(&jar, &info, &out, None, &|_| true, &pack, &BTreeMap::new()).unwrap();
    let model: Value = serde_json::from_slice(
        &fs::read(out.join("carry/assets/pulley/models/block/pulley.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        model,
        json!({"parent": "minecraft:block/iron_chain", "textures": {
            "0": "minecraft:block/iron_chain", "1": "minecraft:item/iron_chain",
            "2": "pulley:block/chain", "3": "minecraft:block/chain_command_block_back"}})
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// Tom's Simple Storage writes `"uvlock": "true"`: 1.21.1 read a block state variant with Gson, which
/// took strings for booleans and numbers; 26.3's codec does not, and the whole block state failed.
#[test]
fn block_state_variants_take_strings_as_their_booleans_and_numbers() {
    let mut state = json!({"multipart": [{"apply": {"uvlock": "true", "x": "90",
        "model": "t:block/cable"}, "when": {"x": "1", "down": "false"}}],
        "variants": {"": [{"model": "t:a", "y": 180, "weight": "3"}]}});
    assert!(renamed_assets(&mut state));
    assert_eq!(
        state,
        json!({"multipart": [{"apply": {"uvlock": true, "x": 90, "model": "t:block/cable"},
            "when": {"x": "1", "down": "false"}}],
            "variants": {"": [{"model": "t:a", "y": 180, "weight": 3}]}})
    );
}

/// 1.21.1's farmland template (`dirt` and `top`) is 26.3's `template_cube_bottom_top_indented`, whose
/// dirt is its `side` and `bottom` (26.3's farmland model).
#[test]
fn farmland_template_is_26_3s_indented_cube() {
    let mut model = json!({"parent": "block/template_farmland",
        "textures": {"dirt": "minecraft:block/gravel", "top": "m:block/raked"}});
    assert!(renamed_assets(&mut model));
    assert_eq!(
        model,
        json!({"parent": "minecraft:block/template_cube_bottom_top_indented", "textures": {
            "dirt": "minecraft:block/gravel", "side": "minecraft:block/gravel",
            "bottom": "minecraft:block/gravel", "top": "m:block/raked"}})
    );
}
