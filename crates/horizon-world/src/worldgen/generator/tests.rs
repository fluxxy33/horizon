use super::super::biome_chunk::BiomeRegion;
use super::super::biome_chunks::CACHE_LIMIT;
use super::*;
use std::collections::HashMap;
#[test]
fn out_from_origin_preserves_order_and_handles_extreme_positive_steps() {
    assert_eq!(out_from_origin(4, 0, 8, 2), [4, 6, 2, 8, 0]);
    assert_eq!(out_from_origin(0, 0, 8, 3), [0, 3, 6]);
    assert_eq!(out_from_origin(8, 0, 8, 3), [8, 5, 2]);
    for (lower, upper) in [(-63, 320), (1, 256)] {
        for origin in [i32::MIN, 64, i32::MAX] {
            assert_eq!(
                out_from_origin(origin, lower, upper, i32::MAX),
                [origin.clamp(lower, upper)]
            );
        }
    }
    assert_eq!(
        out_from_origin(0, i32::MIN, i32::MAX, i32::MAX),
        [0, i32::MAX, -i32::MAX]
    );
    assert!(std::panic::catch_unwind(|| out_from_origin(0, 0, 8, 0)).is_err());
    assert!(std::panic::catch_unwind(|| out_from_origin(0, 8, 0, 1)).is_err());
}

#[test]
fn settings_default_states_read_the_26_3_block_state_form() {
    let facts = br#"{"states": [
            ["minecraft:stone", false, false, "x", "minecraft:stone"],
            ["minecraft:jigsaw", false, false, "x", {"id": "minecraft:jigsaw", "properties": {"orientation": "north_up"}}],
            ["minecraft:jigsaw", false, false, "x", {"id": "minecraft:jigsaw", "properties": {"orientation": "down_north"}}]
        ], "defaults": {"minecraft:stone": 0, "minecraft:jigsaw": 1}}"#;
    let (registry, _) = BlockRegistry::from_facts_json_bytes(facts).unwrap();
    let codec = crate::registry::BlockStateJsonCodec::new(&registry, Default::default()).unwrap();
    let read = |raw: Value| state(&codec, &raw).map(|id| id.0);
    assert_eq!(read(Value::from("minecraft:stone")).unwrap(), 0);
    assert_eq!(
        read(serde_json::json!({"id": "minecraft:jigsaw", "properties": {"orientation": "down_north"}}))
            .unwrap(),
        2
    );
    assert_eq!(
        read(serde_json::json!({"id": "minecraft:jigsaw"})).unwrap(),
        1
    );
    assert!(read(serde_json::json!({"properties": {}})).is_err());
}
#[test]
fn pack_tags_join_the_prepared_ones_and_broken_ones_are_dropped() {
    let raw = BTreeMap::from([(
        "minecraft:hill".to_owned(),
        r#"{"values":["minecraft:a"]}"#.to_owned(),
    )]);
    let known = |id: &str| id != "minecraft:gone";
    let mut ov = WorldgenOverrides::default();
    ov.add_tag(
        "biome_tags",
        "minecraft:hill",
        "file/p",
        r#"{"values":["minecraft:b"]}"#.into(),
    );
    ov.add_tag(
        "biome_tags",
        "p:broken",
        "file/p",
        r#"{"values":["minecraft:gone"]}"#.into(),
    );
    let mut dropped = Vec::new();
    let tags = build_tags(&raw, &ov, "biome_tags", &mut dropped, known).unwrap();
    assert_eq!(tags["minecraft:hill"], ["minecraft:a", "minecraft:b"]);
    assert!(!tags.contains_key("p:broken"));
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert!(dropped[0].contains("p:broken"));
    // Without packs the prepared tags must all resolve.
    let broken = BTreeMap::from([(
        "p:broken".to_owned(),
        r#"{"values":["minecraft:gone"]}"#.to_owned(),
    )]);
    let none = WorldgenOverrides::default();
    assert!(build_tags(&broken, &none, "biome_tags", &mut dropped, known).is_err());
}
#[test]
fn malformed_pack_block_tag_layers_are_skipped_without_clearing_valid_ones() {
    let raw = BTreeMap::from([
        (
            "minecraft:valid".to_owned(),
            r#"{"values":["minecraft:a"]}"#.to_owned(),
        ),
        (
            "minecraft:target".to_owned(),
            r#"{"values":["minecraft:x"]}"#.to_owned(),
        ),
    ]);
    let known = |id: &str| id != "minecraft:gone";
    let mut ov = WorldgenOverrides::default();
    ov.add_tag(
        "block_tags",
        "minecraft:valid",
        "file/p",
        r#"{"values":["minecraft:b"]}"#.into(),
    );
    ov.add_tag(
        "block_tags",
        "minecraft:target",
        "file/p",
        r#"{"replace":true,"values":[false]}"#.into(),
    );
    ov.add_tag(
        "block_tags",
        "p:broken",
        "file/p",
        r#"{"values":["minecraft:gone"]}"#.into(),
    );
    let mut dropped = Vec::new();
    let tags = build_tags(&raw, &ov, "block_tags", &mut dropped, known).unwrap();
    assert_eq!(tags["minecraft:valid"], ["minecraft:a", "minecraft:b"]);
    // The skipped replace layer cleared nothing.
    assert_eq!(tags["minecraft:target"], ["minecraft:x"]);
    // The unresolved tag is omitted on its own; its siblings built.
    assert!(!tags.contains_key("p:broken"));
    assert_eq!(dropped.len(), 2, "{dropped:?}");
    assert!(
        dropped
            .iter()
            .any(|w| w.contains("file/p") && w.contains("minecraft:target")),
        "{dropped:?}"
    );
    assert!(
        dropped.iter().any(|w| w.contains("p:broken")),
        "{dropped:?}"
    );
}
#[test]
fn malformed_prepared_biome_tags_are_skipped_and_valid_ones_still_load() {
    let raw = BTreeMap::from([
        (
            "minecraft:valid".to_owned(),
            r#"{"values":["minecraft:a"]}"#.to_owned(),
        ),
        // Not JSON at all: skipped, and no tag is left behind.
        ("minecraft:broken_json".to_owned(), "{".to_owned()),
        // Valid JSON whose file codec rejects it: skipped, leaving the
        // empty tag the loader created before decoding.
        (
            "minecraft:broken_codec".to_owned(),
            r#"{"values":[false]}"#.to_owned(),
        ),
    ]);
    let none = WorldgenOverrides::default();
    let mut dropped = Vec::new();
    let tags = build_tags(&raw, &none, "biome_tags", &mut dropped, |_| true).unwrap();
    assert_eq!(tags["minecraft:valid"], ["minecraft:a"]);
    assert!(!tags.contains_key("minecraft:broken_json"), "{tags:?}");
    assert!(tags["minecraft:broken_codec"].is_empty(), "{tags:?}");
    assert_eq!(dropped.len(), 2, "{dropped:?}");
    for id in ["minecraft:broken_json", "minecraft:broken_codec"] {
        assert!(
            dropped
                .iter()
                .any(|w| w.contains(id) && w.contains("vanilla")),
            "{dropped:?}"
        );
    }
    // A skipped file a sibling tag requires still trips the no-packs
    // unresolved check, naming the tag that cannot resolve.
    let referencing = BTreeMap::from([
        (
            "minecraft:uses".to_owned(),
            r##"{"values":["#minecraft:broken_json"]}"##.to_owned(),
        ),
        ("minecraft:broken_json".to_owned(), "{".to_owned()),
    ]);
    let error = build_tags(&referencing, &none, "biome_tags", &mut Vec::new(), |_| true)
        .unwrap_err()
        .to_string();
    assert!(error.contains("unresolved tag entries"), "{error}");
    assert!(error.contains("minecraft:uses"), "{error}");
}
#[test]
fn malformed_pack_biome_tag_layers_are_skipped_without_clearing_valid_ones() {
    let raw = BTreeMap::from([
        (
            "minecraft:valid".to_owned(),
            r#"{"values":["minecraft:a"]}"#.to_owned(),
        ),
        (
            "minecraft:target".to_owned(),
            r#"{"values":["minecraft:x"]}"#.to_owned(),
        ),
    ]);
    let mut ov = WorldgenOverrides::default();
    ov.add_tag(
        "biome_tags",
        "minecraft:valid",
        "file/p",
        r#"{"values":["minecraft:b"]}"#.into(),
    );
    ov.add_tag(
        "biome_tags",
        "minecraft:target",
        "file/p",
        r#"{"replace":true,"values":[false]}"#.into(),
    );
    ov.add_tag("biome_tags", "p:broken_json", "file/p", "{".into());
    let mut dropped = Vec::new();
    let tags = build_tags(&raw, &ov, "biome_tags", &mut dropped, |_| true).unwrap();
    assert_eq!(tags["minecraft:valid"], ["minecraft:a", "minecraft:b"]);
    // The skipped replace layer cleared nothing.
    assert_eq!(tags["minecraft:target"], ["minecraft:x"]);
    assert!(!tags.contains_key("p:broken_json"), "{tags:?}");
    assert_eq!(dropped.len(), 2, "{dropped:?}");
    for id in ["minecraft:target", "p:broken_json"] {
        assert!(
            dropped
                .iter()
                .any(|w| w.contains(id) && w.contains("file/p")),
            "{dropped:?}"
        );
    }
}

/// A worldgen fluid tag binds against every registered fluid, not the five
/// vanilla ids: a registered mod fluid (source and flowing) survives
/// `GeneratorData` loading intact, an unregistered id is dropped with the
/// tag builder's warning, and vanilla fluids still resolve.
#[test]
fn a_worldgen_fluid_tag_binds_against_registered_fluids() {
    crate::fluid::register_mod_fluid(crate::fluid::ModFluidType {
        id: "fluidtag:oil".into(),
        flowing_id: "fluidtag:flowing_oil".into(),
        bucket: None,
        rules: crate::fluid::ModFluidRules {
            tick_delay: 5,
            drop_off: 1,
            slope_find_distance: 4,
            converts_to_source: true,
        },
    })
    .expect("register test mod fluid");

    let dir = TempDirGuard::create("horizon-wg-fluid-tags");
    let block_specs: [(&str, bool, bool); 6] = [
        ("minecraft:air", true, false),
        ("minecraft:stone", false, false),
        ("minecraft:grass_block", false, false),
        ("minecraft:mycelium", false, false),
        ("minecraft:dirt", false, false),
        ("minecraft:bedrock", false, false),
    ];
    let states_json: Vec<Value> = block_specs
        .iter()
        .map(|&(name, air, fluid)| serde_json::json!([name, air, fluid, "x", name]))
        .collect();
    let defaults_json: serde_json::Map<String, Value> = block_specs
        .iter()
        .enumerate()
        .map(|(i, &(name, _, _))| (name.to_owned(), Value::from(i)))
        .collect();
    let facts_bytes = serde_json::to_vec(&serde_json::json!({
        "states": states_json,
        "defaults": defaults_json,
    }))
    .expect("serialize synthetic block facts");
    let (registry, _) =
        BlockRegistry::from_facts_json_bytes(&facts_bytes).expect("build block registry");
    let registry: &'static BlockRegistry = Box::leak(Box::new(registry));

    let flags: Vec<(bool, bool)> = block_specs
        .iter()
        .map(|&(_, air, fluid)| (air, fluid))
        .collect();
    dir.write_json("block_flags.json", &serde_json::json!(flags));
    dir.write_bundle(
        "block_tags.json",
        &[
            (
                "minecraft:blocks_motion_in_heightmap",
                serde_json::json!({"values": ["minecraft:stone"]}),
            ),
            (
                "minecraft:blocks_motion_in_heightmap_no_leaves",
                serde_json::json!({"values": ["minecraft:stone"]}),
            ),
            (
                "minecraft:uncarvable",
                serde_json::json!({"values": ["minecraft:bedrock"]}),
            ),
        ],
    );
    dir.write_bundle("biome_tags.json", &[]);
    dir.write_bundle("conditions.json", &[]);
    dir.write_bundle("carvers.json", &[]);
    dir.write_bundle("noises.json", &[]);
    dir.write_bundle("densities.json", &[]);
    dir.write_bundle("rules.json", &[]);
    dir.write_bundle("settings.json", &[]);
    dir.write_bundle("world_presets.json", &[]);
    dir.write_bundle("features.json", &[]);
    dir.write_bundle("placed_features.json", &[]);
    dir.write_bundle(
        "biomes.json",
        &[(
            "test:one",
            serde_json::json!({
                "temperature": 0.5,
                "downfall": 0.5,
                "has_precipitation": true,
                "carvers": []
            }),
        )],
    );
    dir.write_bundle(
        "fluid_tags.json",
        &[
            (
                "test:all_fluids",
                serde_json::json!({
                    "values": [
                        "minecraft:water",
                        "fluidtag:oil",
                        "fluidtag:flowing_oil"
                    ]
                }),
            ),
            (
                "test:gone_fluids",
                serde_json::json!({"values": ["fluidtag:gone"]}),
            ),
        ],
    );

    // A pack fluid tag makes the builder drop (not fail on) the
    // unregistered entry, leaving the warning this load reports.
    let mut ov = WorldgenOverrides::default();
    ov.add_tag(
        "fluid_tags",
        "test:extra",
        "file/p",
        r#"{"values":["minecraft:lava"]}"#.into(),
    );
    let data = GeneratorData::load_with(dir.path(), registry, &ov).expect("load synthetic data");

    let resources = data.feature_resources.as_ref().expect("feature resources");
    assert_eq!(
        resources.fluid_tags["test:all_fluids"],
        ["minecraft:water", "fluidtag:oil", "fluidtag:flowing_oil"]
    );
    assert_eq!(resources.fluid_tags["test:extra"], ["minecraft:lava"]);
    assert!(!resources.fluid_tags.contains_key("test:gone_fluids"));
    assert!(
        data.warnings()
            .iter()
            .any(|w| w.contains("fluid_tags") && w.contains("fluidtag:gone")),
        "{:?}",
        data.warnings()
    );
}
/// A pack's level on a generator nobody registered: opening it is an
/// error for the caller to report, and the noise levels still build.
#[test]
#[ignore = "daily"]
fn a_level_stem_naming_an_unknown_generator_is_an_error() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let mut ov = WorldgenOverrides::default();
    ov.set(
        overrides::DIMENSIONS,
        "test:gone",
        r#"{"type":"minecraft:overworld","generator":{"type":"test:gone"}}"#.to_owned(),
    );
    let data = GeneratorData::load_with(&root.join("worldgen"), registry, &ov).unwrap();
    let open = |dimension| {
        OverworldGenerator::for_world(data.clone(), 0, "minecraft:normal", dimension, false)
    };
    let error = open("test:gone").err().expect("no such generator");
    assert!(
        error
            .to_string()
            .contains("test:gone's generator test:gone is neither")
    );
    assert!(open("minecraft:overworld").is_ok());
}
#[test]
#[ignore = "daily"]
fn a_pack_level_stem_names_taller_noise_which_clamps_to_the_build_height() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let dir = root.join("worldgen");
    let vanilla = GeneratorData::load(&dir, registry).unwrap();
    let mut settings: Value =
        serde_json::from_str(&vanilla.settings["minecraft:overworld"]).unwrap();
    settings["noise"]["height"] = 2096.into();
    let preset: Value = serde_json::from_str(&vanilla.world_presets["minecraft:normal"]).unwrap();
    let mut stem = preset["dimensions"]["minecraft:overworld"].clone();
    stem["generator"]["settings"] = "horizon:tall".into();
    let mut ov = WorldgenOverrides::default();
    ov.set("settings", "horizon:tall", settings.to_string());
    ov.set(
        overrides::DIMENSIONS,
        "minecraft:overworld",
        stem.to_string(),
    );
    let packed = GeneratorData::load_with(&dir, registry, &ov).unwrap();
    assert!(packed.warnings().is_empty(), "{:?}", packed.warnings());
    let (asked, kept) = OverworldGenerator::new(packed, 0)
        .unwrap()
        .noise_clamped()
        .expect("the pack's noise reaches past the build height");
    assert_eq!((asked.min_y, asked.height), (-64, 2096));
    assert_eq!((kept.min_y, kept.height), (-64, 384));
    let plain = OverworldGenerator::new(vanilla, 0).unwrap();
    assert!(plain.noise_clamped().is_none());
}
/// `NoiseBasedChunkGenerator.getBaseHeight` falls back to the level's minimum Y: the
/// floating islands' noise (from Y 0) in the Overworld's range (from Y -64), with a density
/// that leaves every column air, answers -64 (#20696).
#[test]
#[ignore = "daily"]
fn an_empty_noise_column_above_the_level_floor_has_the_level_min_y_as_base_height() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
    let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
    let mut settings: Value =
        serde_json::from_str(&data.settings["minecraft:floating_islands"]).unwrap();
    assert_eq!(settings["noise"]["min_y"], 0);
    settings["noise_router"]["final_density"] = (-1.0).into();
    let pipeline = Arc::new(
        Pipeline::new(
            data,
            12345,
            XoroshiroRandom::new(12345),
            &preset["dimensions"]["minecraft:overworld"]["generator"],
            &settings,
            false,
            Some((-64, 384)),
            None,
        )
        .unwrap(),
    );
    let generator = OverworldGenerator {
        pipeline: pipeline.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    };
    let mut worker = generator.worker();
    for kind in [HeightmapType::WorldSurfaceWg, HeightmapType::OceanFloorWg] {
        assert_eq!(pipeline.base_height(&mut worker.state, 8, 8, kind), -64);
    }
}
#[test]
#[ignore = "daily"]
fn end_identity_surface_matches_normal_surface_and_rejects_custom_rules() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
    let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
    let settings: Value = serde_json::from_str(&data.settings["minecraft:end"]).unwrap();
    let mut pipeline = Pipeline::new(
        data.clone(),
        12345,
        LegacyRandom::new(12345),
        &preset["dimensions"]["minecraft:the_end"]["generator"],
        &settings,
        false,
        None,
        None,
    )
    .unwrap();
    let mut worker = OverworldGenerator::for_world(
        data.clone(),
        12345,
        "minecraft:normal",
        "minecraft:the_end",
        false,
    )
    .unwrap()
    .worker();
    assert!(pipeline.identity_end_surface(ChunkPos::new(0, 0)));
    for pos in [
        ChunkPos::new(0, 0),
        ChunkPos::new(128, 128),
        ChunkPos::new(-128, 192),
        ChunkPos::new(1_875_000, -1_875_000),
    ] {
        let actual = pipeline.generate(&mut worker.state, pos).unwrap();
        let rule = pipeline.rule.clone();
        // A singleton sequence evaluates the same block rule through the full surface path.
        pipeline.rule = MaterialRule::Sequence(vec![rule.clone()]);
        assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
        let expected = pipeline.generate(&mut worker.state, pos).unwrap();
        pipeline.rule = rule;
        assert_eq!(
            actual.terrain.generation_stage(),
            expected.terrain.generation_stage()
        );
        for section in 0..actual.terrain.height() as usize / 16 {
            assert_eq!(
                actual.terrain.section(section).unwrap().to_nbt().unwrap(),
                expected.terrain.section(section).unwrap().to_nbt().unwrap()
            );
        }
        for kind in HeightmapType::ALL {
            assert_eq!(
                actual.terrain.heightmap(kind).map(|m| m.raw_data()),
                expected.terrain.heightmap(kind).map(|m| m.raw_data())
            );
        }
        assert_eq!(
            actual.terrain.postprocessing(),
            expected.terrain.postprocessing()
        );
        assert_eq!(
            actual.terrain.block_ticks().pack(0),
            expected.terrain.block_ticks().pack(0)
        );
        assert_eq!(
            actual.terrain.fluid_ticks().pack(0),
            expected.terrain.fluid_ticks().pack(0)
        );
        assert_eq!(actual.block_entities, expected.block_entities);
        assert_eq!(actual.entities, expected.entities);
        assert_eq!(actual.structures(), expected.structures());
    }
    assert!(!pipeline.identity_end_surface(ChunkPos::new(i32::MAX, 0)));
    let old_rule = pipeline.rule.clone();
    pipeline.rule = MaterialRule::Block(registry.default_state("minecraft:stone").unwrap());
    assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
    pipeline.rule = old_rule;
    let old_fluid = pipeline.settings.default_fluid;
    pipeline.settings.default_fluid = registry.default_state("minecraft:stone").unwrap();
    assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
    pipeline.settings.default_fluid = old_fluid;
    let old_source = std::mem::replace(
        &mut pipeline.source,
        ResolvedBiomeSource::Fixed(super::super::biome_source::FixedBiomeSource {
            biome: "minecraft:the_end".into(),
        }),
    );
    assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
    pipeline.source = old_source;
    pipeline.aquifer = Some(std::array::from_fn(|_| {
        pipeline.router.get(RouterField::Erosion).clone()
    }));
    assert!(!pipeline.identity_end_surface(ChunkPos::new(0, 0)));
}

#[test]
#[ignore = "daily"]
fn uniform_surface_biomes_preserve_zoom_and_missing_corner_errors() {
    use super::super::biome_chunk::BiomeChunk;
    use std::convert::Infallible;

    for pos in [
        ChunkPos::new(0, 0),
        ChunkPos::new(-17, 23),
        ChunkPos::new(i32::MIN >> 4, i32::MAX >> 4),
    ] {
        for seed in [0, -1, i64::MIN] {
            for mixed in [false, true] {
                let mut chunks = Vec::new();
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        let mut chunk = BiomeChunk::new(
                            ChunkPos::new(pos.x + dx, pos.z + dz),
                            -64,
                            128,
                            BiomeId(7),
                        )
                        .unwrap();
                        chunk
                            .fill(-64, 63, |[x, y, z]| {
                                Ok::<_, Infallible>(if mixed {
                                    BiomeId(
                                        (x.div_euclid(3) + y.div_euclid(4) + z.div_euclid(2))
                                            .rem_euclid(5)
                                            as u32,
                                    )
                                } else {
                                    BiomeId(7)
                                })
                            })
                            .unwrap();
                        chunks.push(chunk);
                    }
                }
                let region = BiomeRegion::new(chunks, seed).unwrap();
                let mut cache = UniformSurfaceBiomes::new(pos, -64, 128);
                let mut hits = 0;
                for x in 0..16 {
                    for z in 0..16 {
                        // Include clamped Y, out-of-cache Y, and revisit each
                        // cached proof in the ordinary descending traversal.
                        for y in (-70..70).rev() {
                            let p = BlockPos::new(pos.x * 16 + x, y, pos.z * 16 + z);
                            let shortcut = cache.get(&region, p);
                            hits += usize::from(shortcut.is_some());
                            let actual = shortcut.map_or_else(|| region.biome(p).copied(), Ok);
                            assert_eq!(actual, region.biome(p).copied());
                        }
                    }
                }
                if !mixed && pos.x != i32::MIN >> 4 {
                    assert!(hits > 0);
                }
            }
        }
    }

    // Some unselected corners are missing. Probing them must neither invent
    // an error nor hide the original selected-corner error.
    let pos = ChunkPos::new(0, 0);
    let region =
        BiomeRegion::new(vec![BiomeChunk::new(pos, 0, 16, BiomeId(7)).unwrap()], -1).unwrap();
    let mut cache = UniformSurfaceBiomes::new(pos, 0, 16);
    let mut successes = 0;
    let mut failures = 0;
    for x in -2..18 {
        for z in -2..18 {
            let p = BlockPos::new(x, 7, z);
            let actual = cache
                .get(&region, p)
                .map_or_else(|| region.biome(p).copied(), Ok);
            assert_eq!(actual, region.biome(p).copied());
            successes += usize::from(actual.is_ok());
            failures += usize::from(actual.is_err());
        }
    }
    assert!(successes > 0 && failures > 0);
}

/// `SurfaceBiomeRegion::new` rejects neighbor chunks whose `(min_y, height)`
/// differs from the center chunk (as old-world `old_biomes` can produce) or
/// whose coordinates do not match their 3x3 slot, matching `BiomeRegion::new`.
/// For accepted neighborhoods, `SurfaceBiomeRegion` and `UniformSurfaceBiomes`
/// agree with `BiomeRegion` at every quart and block.
#[test]
fn surface_biome_region_rejects_mismatched_neighbor_ranges_and_matches_biome_region() {
    use std::convert::Infallible;

    let center = ChunkPos::new(-3, 5);
    let zoom = BiomeZoom::new(obfuscate_seed(42));
    let make_grid = |override_slot: Option<(usize, ChunkPos, i32, i32)>| {
        let mut slots: [Option<Arc<BiomeChunk<BiomeId>>>; 9] = Default::default();
        for (i, slot) in slots.iter_mut().enumerate() {
            let (pos, min_y, height) = match override_slot {
                Some((target, p, min_y, height)) if target == i => (p, min_y, height),
                _ => (
                    ChunkPos::new(center.x + (i % 3) as i32 - 1, center.z + (i / 3) as i32 - 1),
                    -64,
                    128,
                ),
            };
            let mut chunk = BiomeChunk::new(pos, min_y, height, BiomeId(0)).unwrap();
            chunk
                .fill(min_y, min_y + height - 1, |[qx, qy, qz]| {
                    Ok::<_, Infallible>(BiomeId(
                        (qx.wrapping_mul(3) + qy.wrapping_mul(7) + qz.wrapping_mul(5))
                            .rem_euclid(11) as u32,
                    ))
                })
                .unwrap();
            *slot = Some(Arc::new(chunk));
        }
        slots.map(Option::unwrap)
    };

    // Neighbor with different min_y (e.g. pre-1.18 old chunk starting at y = 0).
    let diff_min = make_grid(Some((0, ChunkPos::new(center.x - 1, center.z - 1), 0, 128)));
    assert_eq!(
        SurfaceBiomeRegion::new(center, diff_min, zoom).err(),
        Some(BiomeRegionError::InvalidChunks)
    );

    // Neighbor with different height (same min_y, taller or shorter build height).
    let diff_height = make_grid(Some((5, ChunkPos::new(center.x + 1, center.z), -64, 64)));
    assert_eq!(
        SurfaceBiomeRegion::new(center, diff_height, zoom).err(),
        Some(BiomeRegionError::InvalidChunks)
    );

    // Neighbor with both min_y and height differing (0..256 next to -64..64).
    let old_range = make_grid(Some((8, ChunkPos::new(center.x + 1, center.z + 1), 0, 256)));
    assert_eq!(
        SurfaceBiomeRegion::new(center, old_range, zoom).err(),
        Some(BiomeRegionError::InvalidChunks)
    );

    // Neighbor placed in the wrong slot (duplicate center position).
    let misplaced = make_grid(Some((1, center, -64, 128)));
    assert_eq!(
        SurfaceBiomeRegion::new(center, misplaced, zoom).err(),
        Some(BiomeRegionError::InvalidChunks)
    );

    // Matching 3x3 neighborhood agrees with BiomeRegion and UniformSurfaceBiomes
    // across every quart (including neighbor chunks and clamped Y) and every block.
    let valid = make_grid(None);
    let reference = BiomeRegion::new(
        valid.iter().map(|chunk| (**chunk).clone()).collect(),
        obfuscate_seed(42),
    )
    .unwrap();
    let region = SurfaceBiomeRegion::new(center, valid, zoom).unwrap();
    let mut cache = UniformSurfaceBiomes::new(center, -64, 128);
    for qx in (center.x - 1) * 4..(center.x + 2) * 4 {
        for qz in (center.z - 1) * 4..(center.z + 2) * 4 {
            for qy in -20..20 {
                assert_eq!(
                    region.noise_biome([qx, qy, qz]),
                    reference.noise_biome([qx, qy, qz]).ok().copied()
                );
            }
        }
    }
    for x in 0..16 {
        for z in 0..16 {
            for y in (-70..70).rev() {
                let p = BlockPos::new(center.x * 16 + x, y, center.z * 16 + z);
                let expected = *reference.biome(p).unwrap();
                assert_eq!(region.biome(p), Some(expected));
                let cached = cache.get(&region, p).or_else(|| region.biome(p));
                assert_eq!(cached, Some(expected));
            }
        }
    }
}

/// Reduced far detail paints only the top two blocks of a wide column
/// (`material_depth`). Vanilla's surface rules reach eight blocks down, so
/// Full detail layers dirt under grass; a tile 256 blocks across draws at
/// most a block or two of each column's face, so Reduced leaves the rest as
/// the default block. The second half of this test samples the same tile at
/// Full detail to prove the first half is discriminating, not vacuous.
#[test]
#[ignore = "daily"]
fn reduced_far_detail_paints_only_the_top_of_a_wide_column() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let generator = OverworldGenerator::without_structures(data, 1234).expect("generator");
    let mut worker = generator.worker();
    // The block a column holds at `y`, where its spans cover it.
    let at = |spans: &[(i32, i32, BlockStateId)], y: i32| {
        spans
            .iter()
            .find(|&&(low, high, _)| low <= y && y < high)
            .map(|&(_, _, state)| state)
    };
    // Two depths inside the eight vanilla rules reach, both below the two
    // Reduced keeps. Only columns whose spans cover both are compared, so a
    // cave or an overhang between them is never read as a painted layer.
    let layered = |grid: &[LodColumn]| {
        let mut compared = 0;
        let mut differing = 0;
        for (surface, spans) in grid {
            let Some(surface) = surface else { continue };
            let (Some(shallow), Some(deep)) =
                (at(spans, surface.height - 4), at(spans, surface.height - 8))
            else {
                continue;
            };
            compared += 1;
            differing += usize::from(shallow != deep);
        }
        (compared, differing)
    };
    // 16 columns 16 blocks apart: a level 4 tile, which the gate covers.
    let (compared, differing) = layered(&worker.lod_grid(0, 0, 16, 16, true).expect("reduced"));
    assert!(compared > 64, "only {compared} columns to compare");
    assert_eq!(
        differing, 0,
        "{differing} of {compared} reduced columns still carry a painted layer below depth 2"
    );
    let (compared, differing) = layered(&worker.lod_grid(0, 0, 16, 16, false).expect("full"));
    assert!(compared > 64, "only {compared} columns to compare");
    assert!(
        differing > 0,
        "Full detail painted no layer below depth 2 either, so the check above proves nothing"
    );
}
#[test]
#[ignore = "daily"]
fn far_surface_matches_undecorated_land_and_keeps_end_void() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let generator = OverworldGenerator::without_structures(data.clone(), 1234).expect("generator");
    let mut worker = generator.worker();
    let sample = worker.surface_sample(0, 0).expect("land");
    let (column_surface, spans) = worker.surface_column(0, 0);
    let column_surface = column_surface.expect("column land");
    assert_eq!(column_surface.height, sample.height);
    assert_eq!(column_surface.state, sample.state);
    assert_eq!(column_surface.water, sample.water);
    assert_eq!(column_surface.biome, sample.biome);
    assert!(spans.iter().all(|&(min, max, state)| {
        min < max && !generator.data().block_states().get(state).is_air()
    }));
    assert!(spans.windows(2).all(|pair| {
        pair[1].1 <= pair[0].0 && (pair[1].1 != pair[0].0 || pair[1].2 != pair[0].2)
    }));
    assert!(spans.iter().any(|&(min, max, state)| {
        min < sample.height && sample.height - 1 < max && state == sample.state
    }));
    assert!(sample.water.is_some_and(|(height, state)| {
        spans
            .iter()
            .any(|&(min, max, block)| min < height && height - 1 < max && block == state)
    }));
    let chunk = worker.generate_proto(ChunkPos::new(0, 0)).expect("terrain");
    assert_eq!(
        sample.water.map_or(sample.height, |(height, _)| height),
        chunk.surface_height(0, 0)
    );
    assert_eq!(sample.state, chunk.block(0, sample.height - 1, 0));
    assert!(
        sample.water.is_some(),
        "fixture includes underwater terrain"
    );
    let started = std::time::Instant::now();
    let mut exact = Vec::new();
    for z in 0..8 {
        for x in 0..8 {
            exact.push(worker.surface_column(-1024 + x * 32, z * 32));
        }
    }
    let dense_time = started.elapsed();
    let started = std::time::Instant::now();
    let direct = worker.lod_grid(-1024, 0, 32, 8, false).unwrap();
    for z in 0..8 {
        for x in 0..8 {
            let wx = -1024 + x * 32;
            let wz = z * 32;
            let (surface, spans) = &direct[(z * 8 + x) as usize];
            let expected = exact[(z * 8 + x) as usize].0;
            if let (Some(surface), Some(expected)) = (surface, expected) {
                assert!(
                    (surface.height - expected.height).abs() <= 32,
                    "coarse height exceeds its vertical resolution at {wx} {wz}: {} vs {}",
                    surface.height,
                    expected.height
                );
                assert!(spans.iter().any(|&(min, max, state)| min < surface.height
                    && surface.height - 1 < max
                    && state == surface.state));
            }
            assert!(spans.iter().all(|&(min, max, _)| min < max));
            assert!(spans.windows(2).all(|pair| pair[1].1 <= pair[0].0));
        }
    }
    eprintln!(
        "64 far columns: dense={dense_time:?}, direct32={:?}",
        started.elapsed()
    );
    let end =
        OverworldGenerator::for_dimension(data, 1234, "minecraft:normal", "minecraft:the_end")
            .expect("End generator");
    let mut worker = end.worker();
    assert!(worker.surface_sample(0, 0).is_some());
    assert!(worker.surface_sample(256, 0).is_none());
    let (surface, spans) = worker.surface_column(256, 0);
    assert!(surface.is_none());
    assert!(spans.is_empty());
    let (surface, spans) = worker
        .lod_grid(256, 0, 32, 1, false)
        .unwrap()
        .pop()
        .unwrap();
    assert!(
        surface.is_none() && spans.is_empty(),
        "direct sampling retains End void"
    );
}

#[test]
#[ignore = "daily"]
fn local_carver_cache_is_worker_owned_and_eviction_preserves_terrain() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
    let generator = OverworldGenerator::new(data.clone(), 12345).unwrap();
    let mut first = generator.worker();
    let mut second = generator.worker();
    let pos = ChunkPos::new(0, 0);
    let before = first.generate_proto(pos).unwrap();
    assert!(!first.state.carver_biomes.is_empty());
    assert!(second.state.carver_biomes.is_empty());
    second.generate_proto(pos).unwrap();
    assert_eq!(first.state.carver_biomes, second.state.carver_biomes);
    let expected = first.state.carver_biomes.clone();
    first.state.carver_biomes.clear();
    // Fill unrelated origins to force eviction on the next local miss.
    for x in 0..4096 {
        first.state.carver_biomes.insert((x, 100_000), BiomeId(0));
    }
    let after = first.generate_proto(pos).unwrap();
    assert_eq!(first.state.carver_biomes, expected);
    for y in -64..320 {
        for z in 0..16 {
            for x in 0..16 {
                assert_eq!(before.block(x, y, z), after.block(x, y, z));
                assert_eq!(before.biome_id_at(x, y, z), after.biome_id_at(x, y, z));
            }
        }
    }
    assert!(
        OverworldGenerator::new(data, -1)
            .unwrap()
            .worker()
            .state
            .carver_biomes
            .is_empty()
    );
    assert_eq!(second.state.carver_biomes, expected);
}

/// A level whose coordinate map moves every column 4096 blocks along X reads the terrain
/// height and biome a level without one has 4096 blocks further on.
#[test]
#[ignore = "daily"]
fn a_coordinate_map_moves_where_terrain_and_biomes_are_read() {
    let data = prepared_data();
    #[derive(Debug)]
    struct Shift;
    impl horizon_core::density::CoordinateMap for Shift {
        fn map(&self, x: i32, z: i32) -> [i32; 2] {
            [x + 4096, z]
        }
    }
    let preset: Value =
        serde_json::from_str(data.world_presets.get("minecraft:normal").unwrap()).unwrap();
    let stem = preset["dimensions"]["minecraft:overworld"].clone();
    let flat = OverworldGenerator::from_stem(data.clone(), 7, &stem, false, None, None, None, None)
        .expect("flat generator");
    let shifted = OverworldGenerator::from_stem(
        data,
        7,
        &stem,
        false,
        None,
        None,
        Some(Arc::new(Shift)),
        None,
    )
    .expect("mapped generator");
    let (mut flat, mut shifted) = (flat.worker(), shifted.worker());
    for x in [0, 37, 200, -515] {
        for z in [-50, 0, 80] {
            let a = flat
                .surface_sample(x + 4096, z)
                .map(|s| (s.height, s.biome));
            let b = shifted.surface_sample(x, z).map(|s| (s.height, s.biome));
            assert_eq!(a, b, "column {x} {z}");
            let quart = [[(x + 4096) >> 2, 16, z >> 2]];
            assert_eq!(
                flat.noise_biomes(&quart),
                shifted.noise_biomes(&[[x >> 2, 16, z >> 2]])
            );
        }
    }
}

/// The prepared worldgen data. Panics naming the missing bundle when this
/// checkout has none: its callers are `#[ignore = "daily"]` tests.
fn prepared_data() -> Arc<GeneratorData> {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data")
}

/// A superflat world decorates with what `adjustGenerationSettings` keeps of its biome
/// (26.3 bytecode): the lava lakes of `createLakesList` in the lakes step (0 and 1) when
/// `lakes` is on; the biome's own features with `features` on, but those of the two
/// structure steps (plains' monster rooms are underground structures); nothing of the
/// biome when every layer is air, unless the biome is the_void.
#[test]
#[ignore = "daily"]
fn a_superflat_world_keeps_what_adjust_generation_settings_keeps() {
    let data = prepared_data();
    use super::super::generator_decoration::{Decoration, FlatDecoration};
    let plains = ResolvedBiomeSource::Fixed(super::super::biome_source::FixedBiomeSource {
        biome: "minecraft:plains".into(),
    });
    let kept = |layer: &str, features, lakes, name: &str| {
        let void_gen = layer == "minecraft:air";
        let adjust = FlatDecoration::new(features, lakes, void_gen, false);
        let decoration = Decoration::new_with(&data, &plains, Some(adjust))
            .unwrap()
            .expect("decoration");
        decoration.seed(name).map(|(_, index, step)| (index, step))
    };
    let grass = "minecraft:grass_block";
    // The Overworld preset: lakes and features.
    assert_eq!(
        kept(grass, true, true, "minecraft:lake_lava_underground"),
        Some((0, 1))
    );
    assert_eq!(
        kept(grass, true, true, "minecraft:lake_lava_surface"),
        Some((1, 1))
    );
    assert_eq!(
        kept(grass, true, true, "minecraft:trees_plains").map(|s| s.1),
        Some(9)
    );
    assert_eq!(
        kept(grass, true, true, "minecraft:freeze_top_layer").map(|s| s.1),
        Some(10)
    );
    assert_eq!(kept(grass, true, true, "minecraft:monster_room"), None);
    // Lakes alone: no tree, no flower, no ore.
    assert_eq!(
        kept(grass, false, true, "minecraft:lake_lava_surface"),
        Some((1, 1))
    );
    assert_eq!(kept(grass, false, true, "minecraft:trees_plains"), None);
    assert_eq!(kept(grass, false, true, "minecraft:ore_iron_upper"), None);
    // Features alone: plains' own lakes step stays.
    assert_eq!(
        kept(grass, true, false, "minecraft:lake_lava_surface").map(|s| s.1),
        Some(1)
    );
    assert_eq!(
        kept(grass, true, false, "minecraft:ore_iron_upper").map(|s| s.1),
        Some(6)
    );
    // Neither: the steps run for structures, with no feature in them.
    assert_eq!(
        kept(grass, false, false, "minecraft:lake_lava_surface"),
        None
    );
    // Every layer air (`voidGen`) and a biome other than the_void: no biome features.
    assert_eq!(
        kept("minecraft:air", true, false, "minecraft:trees_plains"),
        None
    );
}

/// A data pack's level stem with a `minecraft:flat` generator opens as `FlatLevelSource`:
/// superflat (so `spawnOriginalMobs` places nothing), over its own dimension type's build
/// range, with no layers (a void) and over a type wholly above the Overworld's noise range.
#[test]
#[ignore = "daily"]
fn a_pack_level_stem_with_a_flat_generator_opens_over_its_dimension_type() {
    let root = test_root();
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let mut ov = WorldgenOverrides::default();
    ov.set(
        overrides::DIMENSION_TYPES,
        "test:deep",
        r#"{"min_y":-128,"height":384,"logical_height":384}"#.to_owned(),
    );
    ov.set(
        overrides::DIMENSION_TYPES,
        "test:high",
        r#"{"min_y":512,"height":256,"logical_height":256}"#.to_owned(),
    );
    let flat = |ty: &str, layers: &str| {
        format!(
            r#"{{"type":"{ty}","generator":{{"type":"minecraft:flat","settings":{{"biome":"plains","layers":[{layers}]}}}}}}"#
        )
    };
    let stone = r#"{"block":"stone","height":1}"#;
    ov.set(
        overrides::DIMENSIONS,
        "test:floor",
        flat("test:deep", stone),
    );
    ov.set(overrides::DIMENSIONS, "test:void", flat("test:deep", ""));
    ov.set(overrides::DIMENSIONS, "test:high", flat("test:high", stone));
    let data = GeneratorData::load_with(&root.join("worldgen"), registry, &ov).unwrap();
    let open = |dimension| {
        OverworldGenerator::for_world(data.clone(), 0, "minecraft:normal", dimension, false)
    };
    let floor = open("test:floor").expect("a flat level stem opens");
    assert!(floor.is_flat(), "a flat stem's level is superflat");
    assert_eq!(
        floor.pipeline.level(),
        (-128, 384),
        "the stem's own build range"
    );
    assert!(
        open("test:void").is_ok(),
        "a flat stem with no layers opens"
    );
    let high = open("test:high").expect("a flat stem above the noise range opens");
    assert_eq!(high.pipeline.level(), (512, 256));
    assert!(
        !open("minecraft:overworld").unwrap().is_flat(),
        "the noise Overworld is not superflat"
    );
}

/// `FlatLevelGeneratorSettings.CODEC` over a level stem's settings: ids may leave out
/// `minecraft:`, `lakes`/`features` default to false and the biome to Plains; `layers` is
/// required, a layer's height is in `0..=4064` and their sum is at most 4064.
#[test]
fn flat_stem_settings_read_as_the_codec_reads_them() {
    let read =
        |json: &str| OverworldGenerator::flat_settings_of(&serde_json::from_str(json).unwrap());
    let s = read(
        r#"{"layers":[{"block":"bedrock","height":1},{"block":"minecraft:dirt","height":2}],
                "structure_overrides":"villages"}"#,
    )
    .unwrap();
    assert_eq!(
        s.layers,
        [
            ("minecraft:bedrock".into(), 1),
            ("minecraft:dirt".into(), 2)
        ]
    );
    assert_eq!(s.biome, "minecraft:plains");
    assert_eq!(
        s.structure_overrides,
        Some(vec!["minecraft:villages".into()])
    );
    assert!(!s.lakes && !s.features);
    assert_eq!(
        read(r#"{"layers":[],"biome":"the_void"}"#).unwrap().biome,
        "minecraft:the_void"
    );
    for refused in [
        r#"{}"#,
        r#"{"layers":[{"height":1}]}"#,
        r#"{"layers":[{"block":"stone"}]}"#,
        r#"{"layers":[{"block":"stone","height":-1}]}"#,
        r#"{"layers":[{"block":"stone","height":2147483647}]}"#,
        r#"{"layers":[{"block":"stone","height":4000},{"block":"dirt","height":65}]}"#,
    ] {
        assert!(read(refused).is_err(), "{refused}");
    }
    assert!(read(r#"{"layers":[{"block":"stone","height":4064}]}"#).is_ok());
}

/// A superflat Overworld of 331 layers (`bedrock,329*stone,grass_block`, top at Y 267):
/// `FlatLevelSource.getBaseHeight` reads layer indices up to `getMaxY()` (319) only, so a
/// structure's base height is Y 256, inside the stone (26.3 bytecode, #20690).
#[test]
#[ignore = "daily"]
fn a_superflat_base_height_reads_layers_up_to_the_top_y_as_an_index() {
    let root = test_root();
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let settings = FlatSettings {
        layers: vec![
            ("minecraft:bedrock".into(), 1),
            ("minecraft:stone".into(), 329),
            ("minecraft:grass_block".into(), 1),
        ],
        biome: "minecraft:plains".into(),
        structure_overrides: None,
        structure_candidates: None,
        features: false,
        lakes: false,
    };
    let pipeline =
        Arc::new(OverworldGenerator::flat_pipeline(data, 0, &settings, true).expect("flat"));
    let mut worker = OverworldGenerator {
        pipeline: pipeline.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    }
    .worker();
    for kind in [HeightmapType::WorldSurfaceWg, HeightmapType::OceanFloorWg] {
        assert_eq!(pipeline.base_height(&mut worker.state, 3, -7, kind), 256);
    }
    // `getBaseColumn` has no cap: the grass on top is still there.
    let column = pipeline.base_column(&mut worker.state, 3, -7, HeightmapType::WorldSurfaceWg);
    assert_eq!(column.iter().rposition(|&opaque| opaque), Some(330));
}

/// A superflat world's `*_WG` heightmaps stand primed over its layers when
/// the terrain stage ends (`FlatLevelSource.buildTerrain` writes through
/// `ChunkAccess.setBlockState` at `BIOMES`, whose `heightmapsAfter` is the
/// `*_WG` set), unlike a noise world's, which the section-writing fill
/// leaves unprimed for the first decoration read. A decoration-stage write
/// above the layers therefore leaves the `*_WG` maps (but not the final
/// maps) at the layer top.
#[test]
#[ignore = "daily"]
fn a_superflat_worldgen_heightmaps_are_primed_over_the_layers() {
    let root = test_root();
    let registry: &'static BlockRegistry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let settings = FlatSettings {
        layers: vec![
            ("minecraft:bedrock".into(), 1),
            ("minecraft:stone".into(), 3),
            ("minecraft:grass_block".into(), 1),
        ],
        biome: "minecraft:plains".into(),
        structure_overrides: None,
        structure_candidates: None,
        features: false,
        lakes: false,
    };
    let pipeline =
        Arc::new(OverworldGenerator::flat_pipeline(data, 0, &settings, false).expect("flat"));
    let mut worker = OverworldGenerator {
        pipeline,
        noise_clamped: None,
        chunk_shaper: None,
    }
    .worker();
    let mut chunk = worker
        .generate_proto(ChunkPos::new(0, 0))
        .expect("flat proto chunk generates");
    // Bedrock, three stone and the grass top occupy -64..=-60.
    let top = chunk
        .terrain
        .heightmap(HeightmapType::WorldSurfaceWg)
        .expect("superflat terrain primes the worldgen heightmaps")
        .first_available(0, 0)
        .unwrap();
    assert_eq!(top, -59);
    let stone = registry.default_state("minecraft:stone").unwrap();
    chunk.terrain.set_block_worldgen(0, -59, 0, stone).unwrap();
    assert_eq!(
        chunk
            .terrain
            .heightmap(HeightmapType::WorldSurfaceWg)
            .unwrap()
            .first_available(0, 0)
            .unwrap(),
        -59
    );
    assert_eq!(
        chunk
            .terrain
            .heightmap(HeightmapType::WorldSurface)
            .unwrap()
            .first_available(0, 0)
            .unwrap(),
        -58
    );
}

/// A recursive exclusion can visit the same set more than once.
/// Its ordered scan needs the whole table, even for a single start.
#[test]
#[ignore = "daily"]
fn mutually_excluding_rings_keep_all_candidates() {
    let mut data = prepared_data();
    let raw = Arc::get_mut(&mut data)
        .unwrap()
        .structure_resources
        .as_mut()
        .unwrap();
    let set = |distance: i32, other: &str| {
        serde_json::json!({
            "structures": [{"structure": "minecraft:stronghold", "weight": 1}],
            "placement": {
                "type": "minecraft:concentric_rings", "distance": distance,
                "spread": 3, "count": 3, "salt": 0, "preferred_biomes": [],
                "exclusion_zone": {"other_set": other, "chunk_count": 2}
            }
        })
        .to_string()
    };
    raw.sets = BTreeMap::from([
        ("test:inner".into(), set(32, "test:outer")),
        ("test:outer".into(), set(64, "test:inner")),
    ]);
    let generator = OverworldGenerator::new(data, 1234).expect("generator");
    let mut worker = generator.worker();
    // With no preferred biomes the positions stay at the ring centres.
    let first = ChunkPos::new(-99, -131);
    worker.structure_starts(first);
    let inner = worker
        .ring_positions_while("test:inner", &|| false)
        .expect("all candidates available without another search");
    assert_eq!(inner[0], first);
    assert_eq!(inner[1], ChunkPos::new(124, -16));
    assert_eq!(
        worker
            .ring_positions_while("test:outer", &|| false)
            .unwrap()
            .len(),
        3
    );
}

/// Seed 1234's strongholds where vanilla 26.3 puts them
/// (VanillaStructureStartOracle with HORIZON_RINGS). Each search sampled
/// its quarts through fresh resolvers, which broke climate ties their own
/// way: three of the 128 were up to 6 chunks off.
#[test]
#[ignore = "daily"]
fn stronghold_rings_match_vanilla() {
    let data = prepared_data();
    let generator = OverworldGenerator::new(data.clone(), 1234).expect("generator");
    let mut worker = generator.worker();
    // Generating one known stronghold must not force the entire table.
    let first = ChunkPos::new(-100, -125);
    let has_stronghold = |worker: &mut GeneratorWorker| {
        worker
            .structure_starts(first)
            .iter()
            .any(|s| s.name == "minecraft:stronghold")
    };
    assert!(has_stronghold(&mut worker));
    assert!(data.ring_cache.lock().unwrap()[0].1.get().is_none());
    let rings = worker
        .ring_positions("minecraft:strongholds")
        .expect("ring positions");
    assert_eq!(rings.len(), 128);
    for (i, x, z) in [
        (0, -100, -125),
        (1, 131, -12),
        (111, 1190, -560),
        (113, 1305, -112),
    ] {
        assert_eq!(rings[i], ChunkPos::new(x, z), "stronghold {i}");
    }
    worker.forget_structure_starts();
    assert!(has_stronghold(&mut worker));
}

/// Seed 8675309's giant ruined portal starts in chunk (-26, 23) and lies
/// wholly in (-26, 24): its own chunk still holds the start, as vanilla's
/// getAllStarts does, though no piece reaches it.
#[test]
#[ignore = "daily"]
fn a_chunk_holds_its_starts_whose_pieces_lie_elsewhere() {
    let data = prepared_data();
    let generator = OverworldGenerator::new(data, 8675309).expect("generator");
    let mut worker = generator.worker();
    let proto = worker
        .generate_proto(ChunkPos::new(-26, 23))
        .expect("proto");
    let own: Vec<_> = proto.own_starts().iter().map(|s| s.name.clone()).collect();
    assert!(
        own.iter().any(|n| n == "minecraft:ruined_portal_mountain"),
        "{own:?}"
    );
}

/// Chunks no ring search can end near are decided without the rings,
/// which stay unsearched, and get the starts they get with them.
#[test]
#[ignore = "daily"]
fn chunks_far_from_the_rings_do_not_search_them() {
    let data = prepared_data();
    let generator = OverworldGenerator::new(data.clone(), 4321).expect("generator");
    let mut worker = generator.worker();
    let summary = |worker: &mut GeneratorWorker, c: ChunkPos| -> Vec<(String, i32, i32)> {
        worker
            .structure_starts(c)
            .iter()
            .map(|s| (s.name.clone(), s.chunk.x, s.chunk.z))
            .collect()
    };
    let chunks: Vec<ChunkPos> = (-24..=24)
        .step_by(3)
        .flat_map(|x| (-24..=24).step_by(3).map(move |z| ChunkPos::new(x, z)))
        .collect();
    let before: Vec<_> = chunks.iter().map(|&c| summary(&mut worker, c)).collect();
    assert!(before.iter().any(|s| !s.is_empty()), "no starts to compare");
    let searched = || data.ring_cache.lock().unwrap()[0].1.get().is_some();
    assert!(!searched());
    let rings = worker
        .ring_positions("minecraft:strongholds")
        .expect("ring positions");
    assert_eq!(rings.len(), 128);
    assert!(searched());
    worker.forget_structure_starts();
    let after: Vec<_> = chunks.iter().map(|&c| summary(&mut worker, c)).collect();
    assert_eq!(before, after);
}

/// A map's structure search skips a chunk's starts when no wanted structure's start
/// piece and biome fit there (#8669). Over the candidate chunks of every random-spread
/// set around the camp TiesB2007's map went looking from, a skipped structure is never
/// one the chunk's full starts hold, and some are skipped.
#[test]
#[ignore = "daily"]
fn may_start_never_skips_a_start_the_chunk_holds() {
    let data = prepared_data();
    let generator = OverworldGenerator::new(data, -3292718948513116954).expect("generator");
    let mut worker = generator.worker();
    let (mut held, mut skipped) = (0, 0);
    for x in 212..332 {
        for z in -481..-361 {
            let chunk = ChunkPos::new(x, z);
            let checks = worker.may_start_answers(chunk);
            if checks.is_empty() {
                continue;
            }
            let starts: Vec<String> = (worker.structure_starts(chunk).iter())
                .map(|s| s.name.clone())
                .collect();
            for (name, may_start) in checks {
                if starts.contains(&name) {
                    assert!(
                        may_start,
                        "{name} starts in {chunk:?}, but its check skips it"
                    );
                    held += 1;
                } else if !may_start {
                    skipped += 1;
                }
            }
        }
    }
    assert!(held > 0 && skipped > 0, "held {held}, skipped {skipped}");
}

/// Generators of one seed and dimension share their ring positions;
/// another seed or generator gets its own, and old entries go.
#[test]
#[ignore = "daily"]
fn ring_positions_are_shared_by_seed_and_dimension() {
    let data = prepared_data();
    let first = OverworldGenerator::new(data.clone(), 1234).expect("generator");
    let again = OverworldGenerator::new(data.clone(), 1234).expect("generator");
    {
        let cache = data.ring_cache.lock().unwrap();
        assert_eq!(cache.len(), 1);
        // The cache's handle and the two generators'.
        assert_eq!(Arc::strong_count(&cache[0].1), 3);
    }
    drop((first, again));
    let a = data.rings_for(1, &serde_json::json!({ "settings": "a" }));
    assert!(Arc::ptr_eq(
        &a,
        &data.rings_for(1, &serde_json::json!({ "settings": "a" }))
    ));
    assert!(!Arc::ptr_eq(
        &a,
        &data.rings_for(2, &serde_json::json!({ "settings": "a" }))
    ));
    assert!(!Arc::ptr_eq(
        &a,
        &data.rings_for(1, &serde_json::json!({ "settings": "b" }))
    ));
    for seed in 10..10 + RING_CACHE_LIMIT as i64 {
        data.rings_for(seed, &serde_json::json!({ "settings": "a" }));
    }
    assert_eq!(data.ring_cache.lock().unwrap().len(), RING_CACHE_LIMIT);
    assert!(!Arc::ptr_eq(
        &a,
        &data.rings_for(1, &serde_json::json!({ "settings": "a" }))
    ));
}

/// Generators of every seed share their biome source's decoration, the
/// one the world screens' preload built; another dimension gets its own.
#[test]
#[ignore = "daily"]
fn decoration_is_shared_by_biome_source() {
    let data = prepared_data();
    data.prepare_decoration("minecraft:normal", "minecraft:overworld")
        .expect("decoration");
    let built = |i: usize| {
        let cache = data.decorations.lock().unwrap();
        let slot = cache[i].1.get().expect("built").clone();
        slot.expect("decoration").expect("feature resources")
    };
    let prepared = built(0);
    // The cache's handle and ours.
    assert_eq!(Arc::strong_count(&prepared), 2);
    let first = OverworldGenerator::new(data.clone(), 1234).expect("generator");
    let other = OverworldGenerator::new(data.clone(), -7).expect("generator");
    assert_eq!(Arc::strong_count(&prepared), 4);
    assert_eq!(data.decorations.lock().unwrap().len(), 1);
    let nether = OverworldGenerator::for_dimension(
        data.clone(),
        1234,
        "minecraft:normal",
        "minecraft:the_nether",
    )
    .expect("generator");
    assert_eq!(data.decorations.lock().unwrap().len(), 2);
    assert!(!Arc::ptr_eq(&prepared, &built(1)));
    drop((first, other, nether));
    assert_eq!(Arc::strong_count(&prepared), 2);
}

#[test]
fn parameter_reports_quantize_like_vanilla() {
    let report = r#"{"biomes":[{"biome":"minecraft:plains","parameters":{
            "temperature":[-0.45,-0.15],"humidity":[-1.0,-0.35],"continentalness":[-0.11,0.03],
            "erosion":[0.45,0.55],"depth":0.0,"weirdness":[-0.2633,-0.05],"offset":0.0}}]}"#;
    let table: Value = serde_json::from_str(&quantize_parameter_report(report).unwrap()).unwrap();
    assert_eq!(
        table,
        serde_json::json!([{"coordinates":[[-4500,-1500],[-10000,-3500],[-1100,300],
            [4500,5500],[0,0],[-2633,-500]],"offset":0,"biome":"minecraft:plains"}])
    );
    assert!(
        quantize_parameter_report(r#"{"biomes":[{"parameters":{"temperature":"x"}}]}"#).is_err()
    );
}
#[test]
fn neighbour_work_cleanup_keeps_active_keys_and_releases_idle_keys() {
    let work = ChunkWork::new();
    let first = work.at((0, 0));
    let held = first.lock().unwrap();
    let same = work.at((0, 0));
    assert!(Arc::ptr_eq(&first, &same));
    assert!(!Arc::ptr_eq(&first, &work.at((1, 0))));
    // Sweep many expired weak entries while a builder and a prospective
    // waiter retain their key. Cleanup must not split their coordination.
    for x in 1..8192 {
        drop(work.at((x, 1)));
    }
    assert!(
        work.0
            .iter()
            .map(|s| s.lock().unwrap().len())
            .sum::<usize>()
            <= 4096
    );
    assert!(Arc::ptr_eq(&same, &work.at((0, 0))));
    let weak = Arc::downgrade(&first);
    drop(held);
    drop((first, same));
    assert!(weak.upgrade().is_none());
    let next = work.at((0, 0));
    assert_eq!(Arc::strong_count(&next), 1);
}

/// Emptying the shared caches (every worker idle) changes no chunk: the
/// chunks generated after it have the same blocks and biomes.
#[test]
#[ignore = "daily"]
fn released_caches_generate_the_same_chunks() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
    let generator_json = &preset["dimensions"]["minecraft:overworld"]["generator"];
    let settings: Value =
        serde_json::from_str(&data.settings[generator_json["settings"].as_str().unwrap()]).unwrap();
    let generator = OverworldGenerator {
        pipeline: Arc::new(
            Pipeline::new(
                data,
                12345,
                XoroshiroRandom::new(12345),
                generator_json,
                &settings,
                true,
                Some((-64, 384)),
                None,
            )
            .expect("pipeline"),
        ),
        noise_clamped: None,
        chunk_shaper: None,
    };
    let contents = |chunk: &ProtoChunk| {
        let (x0, z0) = (chunk.position().x * 16, chunk.position().z * 16);
        let mut out = Vec::new();
        for y in (-64..320).step_by(3) {
            for z in 0..16 {
                for x in 0..16 {
                    out.push(chunk.block(x0 + x, y, z0 + z).0);
                    out.push(chunk.biome_id_at(x0 + x, y, z0 + z).0);
                }
            }
        }
        out
    };
    let mut worker = generator.worker();
    let chunks = [
        ChunkPos::new(11, -11),
        ChunkPos::new(12, -11),
        ChunkPos::new(-3, 7),
    ];
    let before: Vec<_> = chunks
        .iter()
        .map(|&p| contents(&worker.generate_proto(p).unwrap()))
        .collect();
    assert!(generator.cache_census().biome_chunks > 0);
    generator.release_caches();
    worker.release();
    let census = generator.cache_census();
    assert_eq!((census.biome_chunks, census.carver_entries), (0, 0));
    // The other way round, so a neighbour's biomes come from the cache
    // where they were made before, and the reverse.
    for (&p, before) in chunks.iter().zip(&before).rev() {
        assert_eq!(
            &contents(&worker.generate_proto(p).unwrap()),
            before,
            "chunk {p:?}"
        );
    }
}

/// A chunk shaper's `keeps_piece` trims the structure starts: refused pieces are left out,
/// and a start whose first piece is refused goes.
#[test]
#[ignore = "daily"]
fn a_chunk_shaper_keeps_structures_out_of_its_shape() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let pipeline = || {
        let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
        let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
        let generator_json = preset["dimensions"]["minecraft:overworld"]["generator"].clone();
        let settings: Value =
            serde_json::from_str(&data.settings[generator_json["settings"].as_str().unwrap()])
                .unwrap();
        Arc::new(
            Pipeline::new(
                data,
                12345,
                XoroshiroRandom::new(12345),
                &generator_json,
                &settings,
                true,
                Some((-64, 384)),
                None,
            )
            .expect("pipeline"),
        )
    };
    #[derive(Debug)]
    struct Below(i32);
    impl horizon_core::chunk_shape::ChunkShaper for Below {
        fn shape(
            &self,
            _: i32,
            _: i32,
            _: &mut dyn FnMut(horizon_core::chunk_shape::ShapedRun<'_>),
        ) {
        }
        fn keeps_piece(&self, _: [i32; 3], max: [i32; 3]) -> bool {
            max[2] <= self.0
        }
    }
    let starts = |filter: Option<i32>| {
        let pipeline = pipeline();
        if let Some(z) = filter {
            pipeline.set_piece_filter(Arc::new(Below(z)));
        }
        let generator = OverworldGenerator {
            pipeline: pipeline.clone(),
            noise_clamped: None,
            chunk_shaper: None,
        };
        let mut worker = generator.worker();
        pipeline.structure_starts(&mut worker.state, ChunkPos::new(11, -11)) // ancient city
    };
    let all = starts(None);
    let city = all.first().expect("fixture must have a start");
    let first = city.pieces[0].bounding_box();
    let reach = city
        .pieces
        .iter()
        .map(|p| p.bounding_box().max[2])
        .max()
        .unwrap();
    assert!(
        reach > first.max[2],
        "fixture must reach past its first piece"
    );
    // Cut just past the first piece: it stays, the pieces beyond go.
    let cut = starts(Some(first.max[2]));
    let trimmed = cut
        .iter()
        .find(|s| s.name == city.name)
        .expect("start kept");
    assert!(trimmed.pieces.len() < city.pieces.len());
    assert!(
        trimmed
            .pieces
            .iter()
            .all(|p| p.bounding_box().max[2] <= first.max[2])
    );
    // Cut before the first piece: the start goes.
    let gone = starts(Some(first.max[2] - 1 - (first.max[2] - first.min[2])));
    assert!(gone.iter().all(|s| s.name != city.name));

    // A saved start stays whole wherever it falls among the chunk's starts: here the
    // ancient city, whose set comes first, is saved in a chunk that generates a start of a
    // later set, and a shaper that refuses every piece leaves the saved start alone and
    // drops the new one.
    let search = pipeline();
    let mut searcher = OverworldGenerator {
        pipeline: search.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    }
    .worker();
    let (chunk, new) = (0..64)
        .flat_map(|i| (0..64).map(move |j| ChunkPos::new(i - 32, j - 32)))
        .find_map(|chunk| {
            let found = search.structure_starts(&mut searcher.state, chunk);
            let new = found.first()?.clone();
            (found.len() == 1 && new.name != city.name).then_some((chunk, new))
        })
        .expect("a chunk with a start");
    // The city's saved tag, as if this chunk owned it (its pieces stay where they are).
    let saved = {
        let mut tag = city.save().unwrap();
        if let horizon_core::nbt::Tag::Compound(map) = &mut tag {
            map.insert("ChunkX".into(), horizon_core::nbt::Tag::Int(chunk.x));
            map.insert("ChunkZ".into(), horizon_core::nbt::Tag::Int(chunk.z));
        }
        let mut tags = horizon_core::nbt::Compound::new();
        tags.insert(city.name.as_str().into(), tag);
        tags
    };
    let tags = saved.clone();
    let filtered = pipeline();
    filtered.set_saved_starts(Arc::new(move |pos| (pos == chunk).then(|| tags.clone())));
    let generator = OverworldGenerator {
        pipeline: filtered.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    };
    // Without a shaper both are there, the saved one first.
    let got = filtered.structure_starts(&mut generator.worker().state, chunk);
    let names: Vec<_> = got.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, [city.name.as_str(), new.name.as_str()]);
    let filtered = pipeline();
    let tags = saved;
    filtered.set_saved_starts(Arc::new(move |pos| (pos == chunk).then(|| tags.clone())));
    filtered.set_piece_filter(Arc::new(Below(i32::MIN)));
    let generator = OverworldGenerator {
        pipeline: filtered.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    };
    let got = filtered.structure_starts(&mut generator.worker().state, chunk);
    let names: Vec<_> = got.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, [city.name.as_str()], "new {} trimmed", new.name);
    assert_eq!(
        got[0].pieces.len(),
        city.pieces.len(),
        "the saved start keeps every piece"
    );

    // A column's sampled surface carries the shaper's runs, as the finished chunk does.
    #[derive(Debug)]
    struct Columns;
    impl horizon_core::chunk_shape::ChunkShaper for Columns {
        fn shape(
            &self,
            cx: i32,
            cz: i32,
            fill: &mut dyn FnMut(horizon_core::chunk_shape::ShapedRun<'_>),
        ) {
            use horizon_core::chunk_shape::ShapedRun;
            if (cx, cz) != (0, 0) {
                return;
            }
            let run = |x, y, height, block| ShapedRun {
                x,
                z: 0,
                y,
                height,
                block,
            };
            // x 0: cleared, then a stone block from 10 to 20.
            fill(run(0, -64, 448, "minecraft:air"));
            fill(run(0, 10, 10, "minecraft:stone"));
            // x 1: cleared, then water from 30 to 40 over a stone floor at 29.
            fill(run(1, -64, 448, "minecraft:air"));
            fill(run(1, 29, 1, "minecraft:stone"));
            fill(run(1, 30, 10, "minecraft:water"));
            // x 3: nothing left.
            fill(run(3, -64, 448, "minecraft:air"));
            // x 4: stone above the build height (-64..320), which lays no block.
            fill(run(4, 400, 1, "minecraft:stone"));
        }
        fn keeps_piece(&self, _: [i32; 3], _: [i32; 3]) -> bool {
            true
        }
    }
    let pipeline = pipeline();
    let generator = OverworldGenerator {
        pipeline: pipeline.clone(),
        noise_clamped: None,
        chunk_shaper: Some(Arc::new(Columns)),
    };
    let mut worker = generator.worker();
    let registry = generator.data().registry;
    let state = |name| registry.default_state(name).unwrap();
    let shaped = |worker: &mut GeneratorWorker, x| {
        let sample = worker.surface_sample(x, 0).expect("generated surface");
        generator.shaped_surface(x, 0, sample)
    };
    let stone = shaped(&mut worker, 0).expect("a stone surface");
    assert_eq!(
        (stone.height, stone.state, stone.water),
        (20, state("minecraft:stone"), None)
    );
    let sea = shaped(&mut worker, 1).expect("a floor under water");
    assert_eq!((sea.height, sea.state), (30, state("minecraft:stone")));
    assert_eq!(sea.water, Some((40, state("minecraft:water"))));
    let plain = worker.surface_sample(2, 0).unwrap();
    let kept = shaped(&mut worker, 2).unwrap();
    assert_eq!(
        (kept.height, kept.state, kept.water),
        (plain.height, plain.state, plain.water)
    );
    assert!(
        shaped(&mut worker, 3).is_none(),
        "an emptied column has no surface"
    );
    let plain = worker.surface_sample(4, 0).unwrap();
    let above = shaped(&mut worker, 4).unwrap();
    assert_eq!(
        (above.height, above.state, above.water),
        (plain.height, plain.state, plain.water),
        "a run above the build height changes nothing"
    );
}

/// Equal concurrent misses share one biome volume and the same mutable
/// structure pieces. Exercise cold ring startup before work coordination,
/// then cache eviction and explicit start invalidation with old Arcs alive.
#[test]
#[ignore = "daily"]
fn concurrent_neighbours_share_results_and_survive_invalidation() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(
        crate::level::data::load_registry(&root).expect("registry"),
    ));
    let data = GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
    let preset: Value = serde_json::from_str(&data.world_presets["minecraft:normal"]).unwrap();
    let generator_json = &preset["dimensions"]["minecraft:overworld"]["generator"];
    let settings: Value =
        serde_json::from_str(&data.settings[generator_json["settings"].as_str().unwrap()]).unwrap();
    let pipeline = Arc::new(
        Pipeline::new(
            data,
            12345,
            XoroshiroRandom::new(12345),
            generator_json,
            &settings,
            true,
            Some((-64, 384)),
            None,
        )
        .expect("pipeline"),
    );
    let generator = OverworldGenerator {
        pipeline: pipeline.clone(),
        noise_clamped: None,
        chunk_shaper: None,
    };
    let barrier = std::sync::Barrier::new(6);
    let pos = ChunkPos::new(11, -11); // ancient city for this seed
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..6)
            .map(|_| {
                scope.spawn(|| {
                    let mut worker = generator.worker();
                    barrier.wait();
                    let biomes = pipeline.biome_chunk(&mut worker.state, pos).unwrap();
                    let starts = pipeline.structure_starts(&mut worker.state, pos);
                    (biomes, starts)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    let (biomes, starts) = &results[0];
    assert!(!starts.is_empty(), "fixture must exercise shared pieces");
    for (b, s) in &results[1..] {
        assert!(Arc::ptr_eq(biomes, b));
        assert_eq!(starts.len(), s.len());
        for (first, other) in starts.iter().zip(s) {
            assert!(Arc::ptr_eq(first, other));
        }
    }
    // Two generations of other chunks push this one out of its cache shard.
    {
        let target_shard = shard_of((pos.x, pos.z), CACHE_SHARDS);
        let per_shard = (CACHE_LIMIT / CACHE_SHARDS).max(2);
        let mut inserted = 0usize;
        for x in 0.. {
            if shard_of((x, 10000), CACHE_SHARDS) == target_shard {
                pipeline.biome_cache.insert((x, 10000), biomes.clone());
                inserted += 1;
                if inserted >= per_shard {
                    break;
                }
            }
        }
        assert!(pipeline.biome_cache.len() <= CACHE_LIMIT);
    }
    let mut worker = generator.worker();
    let rebuilt = pipeline.biome_chunk(&mut worker.state, pos).unwrap();
    assert!(!Arc::ptr_eq(biomes, &rebuilt));
    assert!(pipeline.biome_cache.len() <= CACHE_LIMIT);
    for section in 0..24 {
        assert_eq!(biomes.section(section), rebuilt.section(section));
    }
    worker.forget_structure_starts();
    let fresh = worker.structure_starts(pos);
    assert_eq!(starts.len(), fresh.len());
    for (old, new) in starts.iter().zip(&fresh) {
        assert!(!Arc::ptr_eq(old, new));
        assert_eq!(old.name, new.name);
        assert_eq!(old.bounding_box, new.bounding_box);
    }
    let again = worker.structure_starts(pos);
    for (first, hit) in fresh.iter().zip(&again) {
        assert!(Arc::ptr_eq(first, hit));
    }
}

/// The resources the worldgen tests read.
fn test_root() -> std::path::PathBuf {
    std::env::var_os("HORIZON_TEST_RESOURCES")
        .or_else(|| std::env::var_os("HORIZON_RESOURCES"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1")
        })
}
#[test]
#[ignore = "daily"]
fn saved_starts_match_generated_layouts() {
    use super::super::structure::start::Piece;
    use horizon_core::nbt::Compound;
    let root =
        std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"));
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
    for seed in [12345, 1234] {
        for (dimension, names) in [
            (
                "minecraft:overworld",
                &[
                    "village_plains",
                    "village_desert",
                    "village_savanna",
                    "village_snowy",
                    "village_taiga",
                    "pillager_outpost",
                    "ancient_city",
                    "trail_ruins",
                    "trial_chambers",
                    "shipwreck",
                    "shipwreck_beached",
                    "ocean_ruin_warm",
                    "ocean_ruin_cold",
                    "igloo",
                    "ruined_portal",
                    "mansion",
                    "monument",
                    "mineshaft",
                    "stronghold",
                ][..],
            ),
            (
                "minecraft:the_nether",
                &["bastion_remnant", "nether_fossil", "fortress"][..],
            ),
            ("minecraft:the_end", &["end_city"][..]),
        ] {
            let generator = OverworldGenerator::for_dimension(
                data.clone(),
                seed,
                "minecraft:normal",
                dimension,
            )
            .unwrap();
            let mut worker = generator.worker();
            let mut originals = Vec::new();
            // A naturally generated area, including unsupported starts sharing its chunks.
            if seed == 12345 && dimension == "minecraft:overworld" {
                let starts = worker.structure_starts(ChunkPos::new(11, -11));
                assert!(starts.iter().any(|s| s.name == "minecraft:ancient_city"));
                originals.extend(starts);
            }
            for (i, name) in names.iter().enumerate() {
                let name = format!("minecraft:{name}");
                let pos = if dimension == "minecraft:the_end" {
                    ChunkPos::new(-15, -76)
                } else {
                    ChunkPos::new(i as i32 * 3, 0)
                };
                // A monument needs open ocean around it, which this small area may not
                // have: search a cell per spacing step. `structure_start` generates the
                // structure wherever its own checks pass, not only in the set's chunk.
                let search: Vec<ChunkPos> = if name == "minecraft:monument" {
                    (0..1024)
                        .map(|i| {
                            ChunkPos::new(pos.x + (i % 32 - 16) * 32, pos.z + (i / 32 - 16) * 32)
                        })
                        .collect()
                } else {
                    std::iter::once(pos)
                        .chain((1..64).map(|i| ChunkPos::new(pos.x + i % 8, pos.z + i / 8)))
                        .collect()
                };
                originals.push(
                    search
                        .into_iter()
                        .find_map(|pos| worker.structure_start(&name, pos))
                        .unwrap_or_else(|| panic!("{seed} {name}")),
                );
            }
            let mut saved = HashMap::<(i32, i32), Compound>::new();
            worker.forget_structure_starts();
            // A fortress start's first piece is built through the `BridgeCrossing`
            // constructor, so vanilla saves it as `nebcr`, which the registry reads
            // back as a plain bridge crossing: only the kind's name differs.
            let kinds = |s: String| s.replace("kind: Start,", "kind: BridgeCrossing,");
            for original in &mut originals {
                // Locating a generated start can increment its count. A nonzero value also
                // proves that loading did not silently fall back to seed-identical generation.
                if original.pieces.iter().all(|p| {
                    matches!(p, Piece::Pool(_))
                        || matches!(
                            p.type_name(),
                            "minecraft:shipwreck"
                                | "minecraft:orp"
                                | "minecraft:iglu"
                                | "minecraft:rupo"
                                | "minecraft:wmp"
                                | "minecraft:nefos"
                                | "minecraft:ecp"
                                | "minecraft:omb"
                        )
                        // The mineshaft, fortress and stronghold pieces read their own tags.
                        || ["minecraft:ms", "minecraft:ne", "minecraft:sh"]
                            .iter()
                            .any(|prefix| p.type_name().starts_with(prefix))
                }) {
                    Arc::get_mut(original)
                        .expect("uncached placement start")
                        .references = 3;
                }
                saved
                    .entry((original.chunk.x, original.chunk.z))
                    .or_default()
                    .insert(original.name.as_str().into(), original.save().unwrap());
            }
            generator.set_saved_starts(Arc::new(move |pos| saved.get(&(pos.x, pos.z)).cloned()));
            for original in &originals {
                let starts = worker.structure_starts(original.chunk);
                let loaded = starts
                    .iter()
                    .find(|s| s.name == original.name)
                    .expect("saved or fallback start");
                assert_eq!(
                    loaded.save(),
                    original.save(),
                    "{seed} {}: every saved field",
                    original.name
                );
                assert_eq!(
                    kinds(format!("{loaded:?}")),
                    kinds(format!("{original:?}")),
                    "{seed} {}: every runtime field",
                    original.name
                );
                let again = generator.worker().structure_starts(original.chunk);
                assert!(
                    again.iter().any(|s| Arc::ptr_eq(s, loaded)),
                    "workers share admitted starts"
                );
            }
        }
    }
}
/// The block registry the worldgen bundle needs. `GeneratorData` keeps it
/// for as long as the generator lives, so it is shared, not freed.
static TEST_REGISTRY: std::sync::LazyLock<BlockRegistry> =
    std::sync::LazyLock::new(|| crate::level::data::load_registry(&test_root()).expect("registry"));

/// The world presets with their own noise settings generate the terrain
/// those settings describe: the amplified and large-biome presets are not
/// the overworld's terrain under another name.
#[test]
#[ignore = "daily"]
fn world_presets_use_their_own_noise_settings() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let data = GeneratorData::load(&root.join("worldgen"), &TEST_REGISTRY).expect("worldgen data");
    let surface = |preset: &str| {
        let generator =
            OverworldGenerator::for_world(data.clone(), 1234, preset, "minecraft:overworld", false)
                .expect("generator");
        let mut worker = generator.worker();
        (0..32)
            .map(|i| {
                worker
                    .surface_sample(i * 137, i * 91)
                    .expect("surface")
                    .height
            })
            .collect::<Vec<_>>()
    };
    let normal = surface("minecraft:normal");
    assert!(normal.iter().all(|height| (0..384).contains(height)));
    assert_ne!(normal, surface("minecraft:amplified"));
    assert_ne!(normal, surface("minecraft:large_biomes"));
}

struct ProtoSnapshot {
    position: ChunkPos,
    stage: PreLightChunkStage,
    decorated: bool,
    min_y: i32,
    height: i32,
    sections: Vec<horizon_core::nbt::Tag>,
    biomes: Vec<[BiomeId; 64]>,
    heightmaps: Vec<Option<Vec<u64>>>,
    postprocessing: Vec<Vec<u16>>,
    block_ticks: Vec<horizon_core::ticks::SavedTick>,
    fluid_ticks: Vec<horizon_core::ticks::SavedTick>,
    block_entities: Vec<([i32; 3], horizon_core::nbt::Compound)>,
    entities: Vec<horizon_core::nbt::Compound>,
    structure_starts_len: usize,
}

impl ProtoSnapshot {
    fn of(chunk: &ProtoChunk) -> Self {
        let section_count = (chunk.terrain.height() / 16) as usize;
        assert!(
            chunk.terrain.section(section_count).is_none(),
            "unexpected extra terrain section"
        );
        let mut sections = Vec::with_capacity(section_count);
        let mut biomes = Vec::with_capacity(section_count);
        for idx in 0..section_count {
            sections.push(chunk.terrain.section(idx).unwrap().to_nbt().unwrap());
            biomes.push(*chunk.biomes.section(idx).unwrap());
        }
        let heightmaps = HeightmapType::ALL
            .into_iter()
            .map(|kind| chunk.terrain.heightmap(kind).map(|m| m.raw_data().to_vec()))
            .collect();
        Self {
            position: chunk.position(),
            stage: chunk.terrain.generation_stage(),
            decorated: chunk.decorated,
            min_y: chunk.terrain.min_y(),
            height: chunk.terrain.height(),
            sections,
            biomes,
            heightmaps,
            postprocessing: chunk.terrain.postprocessing().to_vec(),
            block_ticks: chunk.terrain.block_ticks().pack(0).to_vec(),
            fluid_ticks: chunk.terrain.fluid_ticks().pack(0).to_vec(),
            block_entities: chunk.block_entities.clone(),
            entities: chunk.entities.clone(),
            structure_starts_len: chunk.structure_starts.len(),
        }
    }
}

fn assert_proto_snapshot_equal(a: &ProtoSnapshot, b: &ProtoSnapshot, label: &str) {
    assert_eq!(a.position, b.position, "{label}: chunk position");
    assert_eq!(a.stage, b.stage, "{label}: generation stage");
    assert_eq!(a.decorated, b.decorated, "{label}: decorated flag");
    assert_eq!(a.min_y, b.min_y, "{label}: min_y");
    assert_eq!(a.height, b.height, "{label}: height");
    assert_eq!(a.sections.len(), b.sections.len(), "{label}: section count");
    for (idx, ((sa, sb), (ba, bb))) in a
        .sections
        .iter()
        .zip(&b.sections)
        .zip(a.biomes.iter().zip(&b.biomes))
        .enumerate()
    {
        assert_eq!(sa, sb, "{label}: section {idx} NBT");
        assert_eq!(ba, bb, "{label}: biome section {idx}");
    }
    for ((ha, hb), kind) in a
        .heightmaps
        .iter()
        .zip(&b.heightmaps)
        .zip(HeightmapType::ALL)
    {
        assert_eq!(ha, hb, "{label}: heightmap {kind:?}");
    }
    assert_eq!(
        a.postprocessing, b.postprocessing,
        "{label}: postprocessing"
    );
    assert_eq!(a.block_ticks, b.block_ticks, "{label}: block ticks");
    assert_eq!(a.fluid_ticks, b.fluid_ticks, "{label}: fluid ticks");
    assert_eq!(
        a.block_entities, b.block_entities,
        "{label}: block entities"
    );
    assert_eq!(a.entities, b.entities, "{label}: entities");
    assert_eq!(
        a.structure_starts_len, b.structure_starts_len,
        "{label}: structure starts count"
    );
}

fn assert_proto_chunk_byte_equal(a: &ProtoChunk, b: &ProtoChunk, label: &str) {
    assert_proto_snapshot_equal(&ProtoSnapshot::of(a), &ProtoSnapshot::of(b), label);
}

/// Private temporary directory created atomically with a non-recursive
/// `DirBuilder` (`0o700` on Unix) so a test fixture never reuses or deletes
/// a directory it did not create.
struct TempDirGuard(std::path::PathBuf);

impl TempDirGuard {
    fn create(prefix: &str) -> Self {
        use std::collections::hash_map::RandomState;
        use std::hash::BuildHasher;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        static SEQ: AtomicU64 = AtomicU64::new(0);

        let base = std::env::temp_dir();
        let pid = std::process::id();
        Self::create_with(&base, |attempt| {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let nonce = RandomState::new().hash_one((pid, seq, attempt, nanos));
            format!("{prefix}-{pid}-{seq}-{nanos:x}-{nonce:016x}")
        })
    }

    fn create_with(base: &Path, mut next_name: impl FnMut(u64) -> String) -> Self {
        let builder = Self::private_dir_builder();
        for attempt in 0..1024u64 {
            let path = base.join(next_name(attempt));
            match builder.create(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!(
                    "failed to create temporary directory {}: {err}",
                    path.display()
                ),
            }
        }
        panic!(
            "failed to create a unique temporary directory under {} after 1024 attempts",
            base.display()
        );
    }

    fn private_dir_builder() -> fs::DirBuilder {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            builder
        }
        #[cfg(not(unix))]
        {
            fs::DirBuilder::new()
        }
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn create_subdir(&self, name: &str) -> std::path::PathBuf {
        let path = self.0.join(name);
        Self::private_dir_builder()
            .create(&path)
            .unwrap_or_else(|err| {
                panic!(
                    "failed to create temporary subdirectory {}: {err}",
                    path.display()
                )
            });
        path
    }

    fn write_json(&self, rel: &str, value: &Value) {
        fs::write(
            self.path().join(rel),
            serde_json::to_vec(value).expect("serialize bundle file"),
        )
        .expect("write bundle file");
    }

    fn write_bundle(&self, rel: &str, entries: &[(&str, Value)]) {
        let map: serde_json::Map<String, Value> = entries
            .iter()
            .map(|(k, v)| {
                (
                    (*k).to_owned(),
                    Value::String(serde_json::to_string(v).expect("serialize bundle entry")),
                )
            })
            .collect();
        self.write_json(rel, &Value::Object(map));
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) struct SyntheticReuseFixture {
    pub(super) data: Arc<GeneratorData>,
    registry: &'static BlockRegistry,
    _dir: TempDirGuard,
}

pub(super) fn build_synthetic_reuse_data() -> SyntheticReuseFixture {
    use horizon_core::geometry::{Axis, VoxelShape};
    use horizon_core::nbt::{JavaString, Limits, NamedTag, Tag, write_named};
    static REGISTRY: OnceLock<&'static BlockRegistry> = OnceLock::new();
    static META: OnceLock<(
        Vec<Tag>,
        Vec<(bool, bool)>,
        Vec<i32>,
        Vec<(&'static str, i8)>,
    )> = OnceLock::new();

    let (states_nbt, flags, cached_shapes, block_props) = META.get_or_init(|| {
        let mut states_nbt = Vec::new();
        let mut defaults: Vec<(&'static str, i32)> = Vec::new();
        let mut flags = Vec::new();
        let mut cached_shapes = Vec::new();
        let mut block_props: Vec<(&'static str, i8)> = Vec::new();

        let mut add_simple = |name: &'static str, is_air: bool, is_solid: bool, prop_flags: i8| {
            let idx = states_nbt.len() as i32;
            states_nbt.push(Tag::compound([("id", Tag::String(name.into()))]));
            defaults.push((name, idx));
            flags.push((is_air, false));
            cached_shapes.push(i32::from(is_solid));
            block_props.push((name, prop_flags));
        };

        // Bit flags for block-properties.nbt:
        // 4 = replaceable, 8 = liquid, 16 = can_occlude.
        add_simple("minecraft:air", true, false, 4);
        add_simple("minecraft:void_air", true, false, 4);
        add_simple("minecraft:cave_air", true, false, 4);

        for solid_name in [
            "minecraft:stone",
            "minecraft:deepslate",
            "minecraft:bedrock",
            "minecraft:dirt",
            "minecraft:sand",
            "minecraft:gravel",
            "minecraft:coal_ore",
            "minecraft:iron_ore",
            "minecraft:raw_iron_block",
            "minecraft:tuff",
            "minecraft:cobblestone",
            "minecraft:end_stone",
            "minecraft:obsidian",
            "minecraft:ice",
            "minecraft:packed_ice",
            "minecraft:snow_block",
            "minecraft:chest",
            "minecraft:terracotta",
            "minecraft:orange_terracotta",
            "minecraft:yellow_terracotta",
            "minecraft:brown_terracotta",
            "minecraft:red_terracotta",
            "minecraft:white_terracotta",
            "minecraft:light_gray_terracotta",
        ] {
            add_simple(solid_name, false, true, 16);
        }

        add_simple("minecraft:torch", false, false, 0);

        for fluid_name in ["minecraft:water", "minecraft:lava"] {
            let first = states_nbt.len() as i32;
            defaults.push((fluid_name, first));
            for level in 0..16 {
                states_nbt.push(Tag::compound([
                    ("id", Tag::String(fluid_name.into())),
                    (
                        "properties",
                        Tag::compound([("level", Tag::String(level.to_string().as_str().into()))]),
                    ),
                ]));
                flags.push((false, true));
                cached_shapes.push(0);
            }
            block_props.push((fluid_name, 4 | 8));
        }

        for snowy_name in [
            "minecraft:grass_block",
            "minecraft:mycelium",
            "minecraft:podzol",
        ] {
            let first = states_nbt.len() as i32;
            defaults.push((snowy_name, first));
            for snowy in ["false", "true"] {
                states_nbt.push(Tag::compound([
                    ("id", Tag::String(snowy_name.into())),
                    (
                        "properties",
                        Tag::compound([("snowy", Tag::String(snowy.into()))]),
                    ),
                ]));
                flags.push((false, false));
                cached_shapes.push(1);
            }
            block_props.push((snowy_name, 16));
        }

        // minecraft:snow (layers 1..=8)
        {
            let first = states_nbt.len() as i32;
            defaults.push(("minecraft:snow", first));
            for layers in 1..=8 {
                states_nbt.push(Tag::compound([
                    ("id", Tag::String("minecraft:snow".into())),
                    (
                        "properties",
                        Tag::compound([(
                            "layers",
                            Tag::String(layers.to_string().as_str().into()),
                        )]),
                    ),
                ]));
                flags.push((false, false));
                cached_shapes.push(0);
            }
            block_props.push(("minecraft:snow", 4));
        }

        // minecraft:pale_moss_carpet (required by BlockPlacementBindings)
        {
            let mut default_idx = states_nbt.len() as i32;
            for bottom in ["false", "true"] {
                for north in ["none", "low", "tall"] {
                    for east in ["none", "low", "tall"] {
                        for south in ["none", "low", "tall"] {
                            for west in ["none", "low", "tall"] {
                                if bottom == "true"
                                    && north == "none"
                                    && east == "none"
                                    && south == "none"
                                    && west == "none"
                                {
                                    default_idx = states_nbt.len() as i32;
                                }
                                states_nbt.push(Tag::compound([
                                    ("id", Tag::String("minecraft:pale_moss_carpet".into())),
                                    (
                                        "properties",
                                        Tag::compound([
                                            ("bottom", Tag::String(bottom.into())),
                                            ("east", Tag::String(east.into())),
                                            ("north", Tag::String(north.into())),
                                            ("south", Tag::String(south.into())),
                                            ("west", Tag::String(west.into())),
                                        ]),
                                    ),
                                ]));
                                flags.push((false, false));
                                cached_shapes.push(0);
                            }
                        }
                    }
                }
            }
            defaults.push(("minecraft:pale_moss_carpet", default_idx));
            block_props.push(("minecraft:pale_moss_carpet", 0));
        }

        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states_nbt.clone())),
            (
                "defaults",
                Tag::compound(defaults.into_iter().map(|(k, v)| (k, Tag::Int(v)))),
            ),
        ]))
        .unwrap();
        let _ = REGISTRY.set(Box::leak(Box::new(registry)));
        (states_nbt, flags, cached_shapes, block_props)
    });
    let registry = *REGISTRY.get().unwrap();

    let guard = TempDirGuard::create("horizon-worker-reuse-test");
    let dir = guard.path();
    let blocks_dir = guard.create_subdir("blocks");

    let write_nbt = |path: &Path, tag: Tag| {
        let out = write_named(
            &NamedTag {
                name: JavaString::default(),
                tag,
            },
            Limits::default(),
        )
        .unwrap();
        std::fs::write(path, out).unwrap();
    };
    let shape_nbt = |shape: &VoxelShape, canonical: i8, occupied: Vec<u8>| {
        let (dmin, dmax) = shape.discrete_bounds();
        let axes = shape.cube_coordinate_axes();
        let cube_axes = i8::from(axes[0]) | (i8::from(axes[1]) << 1) | (i8::from(axes[2]) << 2);
        let coords = |axis| {
            Tag::LongArray(
                shape
                    .coordinates(axis)
                    .iter()
                    .map(|v| v.to_bits() as i64)
                    .collect(),
            )
        };
        Tag::compound([
            ("canonical", Tag::Byte(canonical)),
            ("x", coords(Axis::X)),
            ("y", coords(Axis::Y)),
            ("z", coords(Axis::Z)),
            ("occupied", Tag::ByteArray(occupied)),
            ("cube_axes", Tag::Byte(cube_axes)),
            ("discrete_min", Tag::IntArray(dmin.to_vec())),
            ("discrete_max", Tag::IntArray(dmax.to_vec())),
            ("cube", Tag::Byte(i8::from(shape.is_cube()))),
        ])
    };
    let shapes = vec![
        shape_nbt(&VoxelShape::empty(), 1, Vec::new()),
        shape_nbt(&VoxelShape::block(), 2, vec![1]),
    ];
    let collision_tag = |kind: Option<&str>| {
        let mut entries: Vec<(&str, Tag)> = vec![
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states_nbt.clone())),
            ("shapes", Tag::List(shapes.clone())),
            ("cached_shapes", Tag::IntArray(cached_shapes.clone())),
        ];
        if let Some(kind) = kind {
            entries.push(("Kind", Tag::String(kind.into())));
        }
        Tag::compound(entries)
    };
    write_nbt(
        &blocks_dir.join("cached-collision.nbt"),
        collision_tag(None),
    );
    write_nbt(
        &blocks_dir.join("cached-support.nbt"),
        collision_tag(Some("block_support")),
    );
    write_nbt(
        &blocks_dir.join("block-properties.nbt"),
        Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states_nbt.clone())),
            (
                "blocks",
                Tag::compound(
                    block_props
                        .iter()
                        .map(|&(name, bits)| (name, Tag::Byte(bits))),
                ),
            ),
            ("occlusion", collision_tag(None)),
        ]),
    );
    std::fs::write(
        blocks_dir.join("survival-rules.json"),
        r#"{"minecraft:snow":"SnowLayer","minecraft:torch":"CenterBelow"}"#,
    )
    .unwrap();
    std::fs::write(
        blocks_dir.join("survival-extra-definitions.json"),
        r#"{"ignition_odds":{},"fence_gates":[]}"#,
    )
    .unwrap();
    std::fs::write(
        blocks_dir.join("placement-definitions.json"),
        r#"{"double_plants":[],"mossy_carpets":[]}"#,
    )
    .unwrap();

    let write_json = |name: &str, value: Value| {
        std::fs::write(dir.join(name), serde_json::to_string(&value).unwrap()).unwrap();
    };
    let write_bundle = |name: &str, entries: &[(&str, Value)]| {
        let mut map = serde_json::Map::new();
        for (k, v) in entries {
            map.insert(
                (*k).to_owned(),
                Value::String(serde_json::to_string(v).unwrap()),
            );
        }
        std::fs::write(
            dir.join(name),
            serde_json::to_string(&Value::Object(map)).unwrap(),
        )
        .unwrap();
    };

    write_json("block_flags.json", serde_json::to_value(flags).unwrap());

    let noise_def = |base_octave: i32| {
        serde_json::json!({
            "base_octave": base_octave,
            "octave_count": 2,
            "base_amplitude": 1.0
        })
    };
    write_bundle(
        "noises.json",
        &[
            ("minecraft:clay_bands_offset", noise_def(-4)),
            ("minecraft:surface", noise_def(-4)),
            ("minecraft:surface_secondary", noise_def(-3)),
            ("minecraft:badlands_surface", noise_def(-4)),
            ("minecraft:badlands_pillar", noise_def(-3)),
            ("minecraft:badlands_pillar_roof", noise_def(-4)),
            ("minecraft:iceberg_surface", noise_def(-4)),
            ("minecraft:iceberg_pillar", noise_def(-3)),
            ("minecraft:iceberg_pillar_roof", noise_def(-4)),
            ("minecraft:aquifer_barrier", noise_def(-3)),
            ("minecraft:aquifer_fluid_level_floodedness", noise_def(-4)),
            ("minecraft:aquifer_fluid_level_spread", noise_def(-4)),
            ("minecraft:aquifer_lava", noise_def(-2)),
            ("minecraft:terrain", noise_def(-5)),
            ("minecraft:vein", noise_def(-3)),
        ],
    );
    write_bundle("densities.json", &[]);
    write_bundle("conditions.json", &[]);

    let surface_rule = serde_json::json!({
        "type": "minecraft:sequence",
        "sequence": [
            {
                "type": "minecraft:condition",
                "if_true": {
                    "type": "minecraft:vertical_gradient",
                    "random_name": "minecraft:bedrock_floor",
                    "true_at_and_below": {"above_bottom": 0},
                    "false_at_and_above": {"above_bottom": 4}
                },
                "then_run": {"type": "minecraft:block", "result_state": "minecraft:bedrock"}
            },
            {
                "type": "minecraft:condition",
                "if_true": {"type": "minecraft:above_preliminary_surface"},
                "then_run": {
                    "type": "minecraft:sequence",
                    "sequence": [
                        {
                            "type": "minecraft:condition",
                            "if_true": {
                                "type": "minecraft:stone_depth",
                                "offset": 0,
                                "add_surface_depth": false,
                                "secondary_depth_range": 0,
                                "surface_type": "floor"
                            },
                            "then_run": {
                                "type": "minecraft:sequence",
                                "sequence": [
                                    {
                                        "type": "minecraft:condition",
                                        "if_true": {
                                            "type": "minecraft:biome",
                                            "biome_is": ["minecraft:eroded_badlands"]
                                        },
                                        "then_run": {"type": "minecraft:bandlands"}
                                    },
                                    {
                                        "type": "minecraft:condition",
                                        "if_true": {
                                            "type": "minecraft:biome",
                                            "biome_is": ["minecraft:frozen_ocean"]
                                        },
                                        "then_run": {"type": "minecraft:block", "result_state": "minecraft:gravel"}
                                    },
                                    {
                                        "type": "minecraft:condition",
                                        "if_true": {
                                            "type": "minecraft:noise_threshold",
                                            "noise": "minecraft:surface",
                                            "min_threshold": 0.4,
                                            "max_threshold": 1.0
                                        },
                                        "then_run": {"type": "minecraft:block", "result_state": "minecraft:sand"}
                                    },
                                    {"type": "minecraft:block", "result_state": "minecraft:grass_block"}
                                ]
                            }
                        },
                        {
                            "type": "minecraft:condition",
                            "if_true": {
                                "type": "minecraft:stone_depth",
                                "offset": 2,
                                "add_surface_depth": true,
                                "secondary_depth_range": 0,
                                "surface_type": "floor"
                            },
                            "then_run": {"type": "minecraft:block", "result_state": "minecraft:dirt"}
                        }
                    ]
                }
            },
            {
                "type": "minecraft:ore_vein",
                "ore_block": "minecraft:iron_ore",
                "raw_ore_block": "minecraft:raw_iron_block",
                "filler_block": "minecraft:tuff",
                "raw_ore_chance": 0.2,
                "density": {
                    "type": "minecraft:mul",
                    "left": {
                        "type": "minecraft:gradient",
                        "axis": "y",
                        "from_coordinate": -32,
                        "to_coordinate": 8,
                        "from_value": 0.8,
                        "to_value": -0.2
                    },
                    "right": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:vein",
                        "xz_scale": 1.0,
                        "y_scale": 1.0
                    }
                },
                "richness": {
                    "type": "minecraft:noise",
                    "noise": "minecraft:vein",
                    "xz_scale": 2.0,
                    "y_scale": 2.0
                },
                "filler_gap": {
                    "type": "minecraft:noise",
                    "noise": "minecraft:surface_secondary",
                    "xz_scale": 1.0,
                    "y_scale": 1.0
                }
            },
            {
                "type": "minecraft:condition",
                "if_true": {
                    "type": "minecraft:vertical_gradient",
                    "random_name": "minecraft:deepslate",
                    "true_at_and_below": {"absolute": -4},
                    "false_at_and_above": {"absolute": 4}
                },
                "then_run": {"type": "minecraft:block", "result_state": "minecraft:deepslate"}
            },
            // Vanilla's overworld rule ends in stone; 26.4's fused fill
            // writes nothing where the rule returns null, so the
            // synthetic rule must be total or its underground is air.
            {"type": "minecraft:block", "result_state": "minecraft:stone"}
        ]
    });
    write_bundle(
        "rules.json",
        &[("minecraft:synthetic_surface", surface_rule)],
    );

    write_bundle(
        "carvers.json",
        &[
            (
                "minecraft:cave",
                serde_json::json!({
                    "type": "minecraft:cave",
                    "probability": 0.35,
                    "y": {
                        "type": "minecraft:uniform",
                        "min_inclusive": {"absolute": -24},
                        "max_inclusive": {"absolute": 48}
                    },
                    "count": 2,
                    "thickness": 1.0,
                    "room_vertical_radius_multiplier": 1.0,
                    "horizontal_radius_multiplier": 1.0,
                    "vertical_radius_multiplier": 1.0,
                    "floor_level": -0.7
                }),
            ),
            (
                "minecraft:canyon",
                serde_json::json!({
                    "type": "minecraft:canyon",
                    "probability": 0.25,
                    "y": {
                        "type": "minecraft:uniform",
                        "min_inclusive": {"absolute": -20},
                        "max_inclusive": {"absolute": 44}
                    },
                    "vertical_rotation": 0.0,
                    "shape": {
                        "distance_factor": 1.0,
                        "thickness": 1.0,
                        "width_smoothness": 3,
                        "horizontal_radius_factor": 1.0,
                        "vertical_radius_default_factor": 1.0,
                        "vertical_radius_center_factor": 0.0,
                        "y_scale": 3.0
                    }
                }),
            ),
        ],
    );

    let biome_features = serde_json::json!([
        [],
        [],
        [],
        [],
        [],
        [],
        ["minecraft:ore_coal"],
        [],
        [],
        ["minecraft:bonus_chest"],
        ["minecraft:freeze_top_layer"]
    ]);
    let biome_carvers = serde_json::json!(["minecraft:cave", "minecraft:canyon"]);
    write_bundle(
        "biomes.json",
        &[
            (
                "minecraft:plains",
                serde_json::json!({
                    "temperature": 0.8,
                    "downfall": 0.4,
                    "has_precipitation": true,
                    "carvers": biome_carvers,
                    "features": biome_features
                }),
            ),
            (
                "minecraft:snowy_taiga",
                serde_json::json!({
                    "temperature": -0.5,
                    "downfall": 0.4,
                    "has_precipitation": true,
                    "carvers": biome_carvers,
                    "features": biome_features
                }),
            ),
            (
                "minecraft:eroded_badlands",
                serde_json::json!({
                    "temperature": 2.0,
                    "downfall": 0.0,
                    "has_precipitation": false,
                    "carvers": biome_carvers,
                    "features": biome_features
                }),
            ),
            (
                "minecraft:frozen_ocean",
                serde_json::json!({
                    "temperature": 0.0,
                    "downfall": 0.5,
                    "has_precipitation": true,
                    "temperature_modifier": "frozen",
                    "carvers": biome_carvers,
                    "features": biome_features
                }),
            ),
        ],
    );
    write_bundle("biome_tags.json", &[]);

    let motion_blocks = serde_json::json!({
        "values": [
            "minecraft:stone",
            "minecraft:deepslate",
            "minecraft:bedrock",
            "minecraft:dirt",
            "minecraft:grass_block",
            "minecraft:mycelium",
            "minecraft:podzol",
            "minecraft:sand",
            "minecraft:gravel",
            "minecraft:coal_ore",
            "minecraft:iron_ore",
            "minecraft:raw_iron_block",
            "minecraft:tuff",
            "minecraft:cobblestone",
            "minecraft:end_stone",
            "minecraft:obsidian",
            "minecraft:ice",
            "minecraft:packed_ice",
            "minecraft:snow_block",
            "minecraft:chest",
            "minecraft:terracotta",
            "minecraft:orange_terracotta",
            "minecraft:yellow_terracotta",
            "minecraft:brown_terracotta",
            "minecraft:red_terracotta",
            "minecraft:white_terracotta",
            "minecraft:light_gray_terracotta"
        ]
    });
    write_bundle(
        "block_tags.json",
        &[
            (
                "minecraft:blocks_motion_in_heightmap",
                motion_blocks.clone(),
            ),
            (
                "minecraft:blocks_motion_in_heightmap_no_leaves",
                motion_blocks,
            ),
            (
                "minecraft:uncarvable",
                serde_json::json!({"values": ["minecraft:bedrock"]}),
            ),
            (
                "minecraft:cannot_support_snow_layer",
                serde_json::json!({"values": ["minecraft:ice", "minecraft:packed_ice"]}),
            ),
        ],
    );
    write_bundle(
        "fluid_tags.json",
        &[
            (
                "minecraft:water",
                serde_json::json!({"values": ["minecraft:water"]}),
            ),
            (
                "minecraft:lava",
                serde_json::json!({"values": ["minecraft:lava"]}),
            ),
        ],
    );

    write_bundle(
        "features.json",
        &[
            (
                "minecraft:ore_coal",
                serde_json::json!({
                    "type": "minecraft:ore",
                    "size": 8,
                    "discard_chance_on_air_exposure": 0.0,
                    "targets": [{
                        "target": {
                            "predicate_type": "minecraft:block_match",
                            "block": "minecraft:stone"
                        },
                        "state": "minecraft:coal_ore"
                    }]
                }),
            ),
            (
                "minecraft:bonus_chest",
                serde_json::json!({
                    "type": "minecraft:bonus_chest",
                    "config": {}
                }),
            ),
            (
                "minecraft:freeze_top_layer",
                serde_json::json!({
                    "type": "minecraft:freeze_top_layer",
                    "config": {}
                }),
            ),
        ],
    );
    write_bundle(
        "placed_features.json",
        &[
            (
                "minecraft:ore_coal",
                serde_json::json!({
                    "feature": "minecraft:ore_coal",
                    "placement": [
                        {"type": "minecraft:count", "count": 6},
                        {"type": "minecraft:in_square"},
                        {
                            "type": "minecraft:height_range",
                            "height": {
                                "type": "minecraft:uniform",
                                "min_inclusive": {"absolute": -32},
                                "max_inclusive": {"absolute": 48}
                            }
                        },
                        {"type": "minecraft:biome"}
                    ]
                }),
            ),
            (
                "minecraft:bonus_chest",
                serde_json::json!({
                    "feature": "minecraft:bonus_chest",
                    "placement": [
                        {"type": "minecraft:in_square"},
                        {"type": "minecraft:heightmap", "heightmap": "MOTION_BLOCKING_NO_LEAVES"},
                        {"type": "minecraft:biome"}
                    ]
                }),
            ),
            (
                "minecraft:freeze_top_layer",
                serde_json::json!({
                    "feature": "minecraft:freeze_top_layer",
                    "placement": [{"type": "minecraft:biome"}]
                }),
            ),
        ],
    );

    // Terrain oscillates across sea_level (32) and sea_level + 17 (49), so
    // warm/cold lakes, hills, caves, canyons, aquifers, and snow/ice all fire.
    let terrain_density = serde_json::json!({
        "type": "minecraft:add",
        "left": {
            "type": "minecraft:gradient",
            "axis": "y",
            "from_coordinate": 16,
            "to_coordinate": 60,
            "from_value": 1.0,
            "to_value": -1.0
        },
        "right": {
            "type": "minecraft:mul",
            "left": 0.75,
            "right": {
                "type": "minecraft:noise",
                "noise": "minecraft:terrain",
                "xz_scale": 1.0,
                "y_scale": 0.5
            }
        }
    });
    let surface_level = serde_json::json!({
        "type": "minecraft:add",
        "left": 38.0,
        "right": {
            "type": "minecraft:mul",
            "left": 14.0,
            "right": {
                "type": "minecraft:noise",
                "noise": "minecraft:terrain",
                "xz_scale": 1.0,
                "y_scale": 0.0
            }
        }
    });
    write_bundle(
        "settings.json",
        &[(
            "minecraft:synthetic_overworld",
            serde_json::json!({
                "sea_level": 32,
                "default_block": "minecraft:stone",
                "default_fluid": "minecraft:water",
                "legacy_random_source": false,
                "noise": {"min_y": -32, "height": 96},
                "noise_router": {
                    "temperature": 0.0,
                    "vegetation": 0.0,
                    "continents": 0.0,
                    "erosion": 0.0,
                    "depth": 0.0,
                    "ridges": 0.0,
                    "chunk_surface_level": surface_level,
                    "final_density": terrain_density
                },
                "aquifers": {
                    "barrier": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:aquifer_barrier",
                        "xz_scale": 1.0,
                        "y_scale": 0.5
                    },
                    "fluid_level_floodedness": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:aquifer_fluid_level_floodedness",
                        "xz_scale": 1.0,
                        "y_scale": 0.67
                    },
                    "fluid_level_spread": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:aquifer_fluid_level_spread",
                        "xz_scale": 1.0,
                        "y_scale": 0.714
                    },
                    "lava": {
                        "type": "minecraft:noise",
                        "noise": "minecraft:aquifer_lava",
                        "xz_scale": 1.0,
                        "y_scale": 1.0
                    },
                    "exclusion": 0.0,
                    "surface_level": surface_level
                },
                "material_rule": "minecraft:synthetic_surface"
            }),
        )],
    );
    write_bundle(
        "dimension_types.json",
        &[(
            "minecraft:overworld",
            serde_json::json!({"min_y": -32, "height": 96}),
        )],
    );
    // Scale = 2 gives 4-chunk-wide checkerboard tiles: interior centers are
    // uniform single-biome 3×3s while boundary centers span mixed biome bitsets.
    write_bundle(
        "world_presets.json",
        &[(
            "minecraft:normal",
            serde_json::json!({
                "dimensions": {
                    "minecraft:overworld": {
                        "type": "minecraft:overworld",
                        "generator": {
                            "type": "minecraft:noise",
                            "settings": "minecraft:synthetic_overworld",
                            "biome_source": {
                                "type": "minecraft:checkerboard",
                                "scale": 2,
                                "biomes": [
                                    "minecraft:plains",
                                    "minecraft:snowy_taiga",
                                    "minecraft:eroded_badlands",
                                    "minecraft:frozen_ocean"
                                ]
                            }
                        }
                    }
                }
            }),
        )],
    );

    let data = GeneratorData::load(dir, registry).unwrap();
    assert!(data.warnings().is_empty(), "{:?}", data.warnings());
    SyntheticReuseFixture {
        data,
        registry,
        _dir: guard,
    }
}

fn neighborhood_positions(center: ChunkPos) -> [ChunkPos; 9] {
    std::array::from_fn(|i| {
        ChunkPos::new(
            center.x.wrapping_add(i as i32 % 3 - 1),
            center.z.wrapping_add(i as i32 / 3 - 1),
        )
    })
}

fn verify_worker_reuse_on_centers(
    generator: &OverworldGenerator,
    centers: &[ChunkPos],
    passes: &[&[usize]],
) -> (Vec<[ProtoChunk; 9]>, Vec<DecorateStats>) {
    // Baseline: a brand-new GeneratorWorker for every proto chunk and every
    // decorated 3×3 neighborhood. Snapshot each proto chunk before decoration
    // so we verify both proto and decorated equality without generating the
    // baseline twice.
    let mut fresh_proto: BTreeMap<(i32, i32), ProtoSnapshot> = BTreeMap::new();
    let mut fresh_decorated: Vec<[ProtoChunk; 9]> = Vec::with_capacity(centers.len());
    let mut fresh_stats: Vec<DecorateStats> = Vec::with_capacity(centers.len());
    for &center in centers {
        let positions = neighborhood_positions(center);
        let mut region =
            std::array::from_fn(|i| generator.worker().generate_proto(positions[i]).unwrap());
        for (pos, chunk) in positions.iter().zip(region.iter()) {
            fresh_proto.insert((pos.x, pos.z), ProtoSnapshot::of(chunk));
        }
        let stats = generator.worker().decorate(&mut region).unwrap();
        fresh_decorated.push(region);
        fresh_stats.push(stats);
    }

    // Candidate: ONE reused GeneratorWorker across multiple shuffled passes
    // of both proto generation and decoration.
    let mut reused = generator.worker();
    let all_positions: Vec<ChunkPos> = centers
        .iter()
        .flat_map(|&c| neighborhood_positions(c))
        .collect();

    for (pass_idx, &center_order) in passes.iter().enumerate() {
        assert_eq!(center_order.len(), centers.len());
        let mut proto_order: Vec<usize> = (0..all_positions.len()).collect();
        let proto_len = proto_order.len();
        let stride = if pass_idx.is_multiple_of(2) { 7 } else { 11 };
        let offset = (pass_idx * 5 + 3) % proto_len;
        proto_order.sort_by_key(|&i| (i * stride + offset) % proto_len);

        let mut reused_proto: BTreeMap<(i32, i32), ProtoChunk> = BTreeMap::new();
        for idx in proto_order {
            let pos = all_positions[idx];
            let chunk = reused.generate_proto(pos).unwrap();
            assert_proto_snapshot_equal(
                &fresh_proto[&(pos.x, pos.z)],
                &ProtoSnapshot::of(&chunk),
                &format!("pass {pass_idx} proto ({}, {})", pos.x, pos.z),
            );
            reused_proto.insert((pos.x, pos.z), chunk);
        }

        for &center_idx in center_order {
            let center = centers[center_idx];
            let positions = neighborhood_positions(center);
            let mut region = std::array::from_fn(|i| {
                reused_proto
                    .remove(&(positions[i].x, positions[i].z))
                    .unwrap()
            });
            let stats = reused.decorate(&mut region).unwrap();
            assert_eq!(
                stats, fresh_stats[center_idx],
                "pass {pass_idx} decorate stats center ({}, {})",
                center.x, center.z
            );
            for (slot, (want, got)) in fresh_decorated[center_idx]
                .iter()
                .zip(region.iter())
                .enumerate()
            {
                assert_proto_chunk_byte_equal(
                    want,
                    got,
                    &format!(
                        "pass {pass_idx} decorated center ({}, {}) slot {slot}",
                        center.x, center.z
                    ),
                );
            }
        }
        assert_eq!(reused.state.decor_standins.len(), 9);
        assert!(!reused.state.decor_uniform_biomes.is_empty());
    }
    // Verify release() drops cached surface-rule, uniform-biome, and
    // decoration scratch state cleanly and subsequent generation still
    // matches fresh workers byte-for-byte.
    assert!(reused.state.surface_rule.is_some());
    reused.release();
    assert!(reused.state.surface_rule.is_none());
    assert!(reused.state.uniform_biomes.cells.is_empty());
    assert!(reused.state.decor_standins.is_empty());
    assert!(reused.state.decor_uniform_biomes.is_empty());
    if let Some(&center) = centers.last() {
        let chunk = reused.generate_proto(center).unwrap();
        assert_proto_snapshot_equal(
            &fresh_proto[&(center.x, center.z)],
            &ProtoSnapshot::of(&chunk),
            &format!("post-release proto ({}, {})", center.x, center.z),
        );
    }
    (fresh_decorated, fresh_stats)
}

#[test]
fn temp_dir_guard_retries_existing_paths_and_cleans_up_on_drop() {
    let outer = TempDirGuard::create("horizon-temp-guard-test");
    let outer_path = outer.path().to_path_buf();
    assert!(outer_path.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::symlink_metadata(&outer_path)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    let existing = outer.create_subdir("colliding");
    let sentinel = existing.join("keep.txt");
    fs::write(&sentinel, "sentinel").unwrap();

    let inner = TempDirGuard::create_with(outer.path(), |attempt| {
        if attempt == 0 {
            "colliding".to_owned()
        } else {
            format!("fresh-{attempt}")
        }
    });
    let inner_path = inner.path().to_path_buf();
    assert_eq!(inner_path, outer.path().join("fresh-1"));
    assert!(inner_path.is_dir());

    drop(inner);
    assert!(!inner_path.exists());
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "sentinel");

    drop(outer);
    assert!(!outer_path.exists());
}

#[test]
fn worker_reuse_matches_fresh_workers_for_proto_and_decorated_chunks() {
    let fixture = build_synthetic_reuse_data();
    let generator = OverworldGenerator::for_world(
        Arc::clone(&fixture.data),
        12345,
        "minecraft:normal",
        "minecraft:overworld",
        false,
    )
    .unwrap();

    // 3 disjoint 3×3 neighborhoods (27 proto chunks, 3 decorated regions)
    // covering all 4 biomes: uniform plains (1, 1), uniform snowy_taiga
    // (5, 1), and a mixed eroded_badlands + frozen_ocean boundary (7, 5).
    let centers = [
        ChunkPos::new(1, 1),
        ChunkPos::new(5, 1),
        ChunkPos::new(7, 5),
    ];
    let order_a = [2, 0, 1];
    let order_b = [1, 2, 0];
    let (decorated, decorate_stats) =
        verify_worker_reuse_on_centers(&generator, &centers, &[&order_a, &order_b]);
    for stats in &decorate_stats {
        assert_eq!(
            stats.failed, 0,
            "unexpected failed features: {:?}",
            stats.skipped
        );
        assert_eq!(
            stats.unsupported, 0,
            "unexpected unsupported features: {:?}",
            stats.skipped
        );
    }

    // Verify the synthetic world actually exercised surface rules, ores,
    // freezing/snow, and block entities so the equality test is non-vacuous.
    let coal_ore = fixture
        .registry
        .default_state("minecraft:coal_ore")
        .unwrap();
    let grass = fixture
        .registry
        .default_state("minecraft:grass_block")
        .unwrap();
    let deepslate = fixture
        .registry
        .default_state("minecraft:deepslate")
        .unwrap();
    let bedrock = fixture.registry.default_state("minecraft:bedrock").unwrap();
    let ice = fixture.registry.default_state("minecraft:ice").unwrap();
    let snow = fixture.registry.default_state("minecraft:snow").unwrap();
    let terracotta = fixture
        .registry
        .default_state("minecraft:terracotta")
        .unwrap();

    let mut saw_block_entities = false;
    let mut saw_coal_ore = false;
    let mut saw_grass = false;
    let mut saw_deepslate = false;
    let mut saw_bedrock = false;
    let mut saw_freeze_or_snow = false;
    let mut saw_terracotta = false;
    for region in &decorated {
        for chunk in region {
            if !chunk.block_entities.is_empty() {
                saw_block_entities = true;
            }
            let ox = chunk.position().x * 16;
            let oz = chunk.position().z * 16;
            for y in -32..64 {
                for lx in 0..16 {
                    for lz in 0..16 {
                        let b = chunk.terrain.block(ox + lx, y, oz + lz);
                        if b == coal_ore {
                            saw_coal_ore = true;
                        } else if b == grass {
                            saw_grass = true;
                        } else if b == deepslate {
                            saw_deepslate = true;
                        } else if b == bedrock {
                            saw_bedrock = true;
                        } else if b == ice || b == snow {
                            saw_freeze_or_snow = true;
                        } else if b == terracotta {
                            saw_terracotta = true;
                        }
                    }
                }
            }
        }
    }
    assert!(saw_block_entities, "expected bonus_chest block entities");
    assert!(saw_coal_ore, "expected ore_coal feature blocks");
    assert!(saw_grass, "expected grass_block from surface rule");
    assert!(saw_deepslate, "expected deepslate from surface rule");
    assert!(saw_bedrock, "expected bedrock from surface rule");
    assert!(
        saw_freeze_or_snow,
        "expected ice or snow from freeze_top_layer"
    );
    assert!(
        saw_terracotta,
        "expected terracotta from eroded_badlands bandlands"
    );
}

/// Far columns of a cold biome have snow only if its features lay it in the real chunks.
#[test]
fn far_samples_snow_only_in_biomes_that_freeze_their_top_layer() {
    // How many of the snowy taiga's dry far columns have snow, and how many there are.
    let snow = |steps: serde_json::Value| {
        let mut fixture = build_synthetic_reuse_data();
        let taiga = fixture.data.biome_id("minecraft:snowy_taiga").unwrap();
        let data = Arc::get_mut(&mut fixture.data).unwrap();
        let json = &mut data.biome_json[taiga.0 as usize];
        let mut biome: serde_json::Value = serde_json::from_str(json).unwrap();
        biome["features"] = steps;
        *json = biome.to_string();
        let resources = data.feature_resources.as_mut().unwrap();
        resources.placed.insert(
            "pack:frost".into(),
            r#"{"feature": {"type": "freeze_top_layer"}, "placement": []}"#.into(),
        );
        resources
            .feature_tags
            .insert("pack:cold".into(), r#"{"values": ["pack:frost"]}"#.into());
        let generator = OverworldGenerator::for_world(
            Arc::clone(&fixture.data),
            12345,
            "minecraft:normal",
            "minecraft:overworld",
            false,
        )
        .unwrap();
        let mut worker = generator.worker();
        let mut samples: Vec<_> = worker
            .lod_grid(0, 0, 16, 32, true)
            .unwrap()
            .into_iter()
            .filter_map(|(sample, _)| sample)
            .collect();
        samples.extend((0..32).filter_map(|i| worker.surface_sample(i * 16, i * 16)));
        samples.retain(|sample| sample.biome == taiga && sample.water.is_none());
        assert!(!samples.is_empty(), "no dry snowy taiga in the sample");
        let snowy = samples.iter().filter(|sample| sample.snows).count();
        (snowy, samples.len())
    };
    let (snowy, dry) = snow(serde_json::json!([["minecraft:freeze_top_layer"]]));
    assert_eq!(snowy, dry);
    assert_eq!(snow(serde_json::json!(["#pack:cold"])), (dry, dry));
    assert_eq!(snow(serde_json::json!([["minecraft:ore_coal"]])), (0, dry));
}

#[test]
fn decoration_error_preserves_caller_chunks_and_standin_pool() {
    let fixture = build_synthetic_reuse_data();
    let generator = OverworldGenerator::for_world(
        Arc::clone(&fixture.data),
        12345,
        "minecraft:normal",
        "minecraft:overworld",
        false,
    )
    .unwrap();

    // Populate the worker's recycled stand-in pool with 9 stand-ins from (1, 1).
    let mut worker = generator.worker();
    let positions_a = neighborhood_positions(ChunkPos::new(1, 1));
    let mut region_a = std::array::from_fn(|i| worker.generate_proto(positions_a[i]).unwrap());
    let _ = worker.decorate(&mut region_a).unwrap();
    assert_eq!(worker.state.decor_standins.len(), 9);
    assert!(!worker.state.decor_uniform_biomes.is_empty());

    // Build a second 3×3 neighborhood at (5, 1) and replace slot 0's terrain
    // with a terrain-stage chunk at the same position but mismatched height
    // (16 instead of 96). This passes the 3×3 position and stage checks and
    // trips the TerrainRegion::new InvalidChunks precondition check.
    let positions_b = neighborhood_positions(ChunkPos::new(5, 1));
    let mut bad_region = std::array::from_fn(|i| worker.generate_proto(positions_b[i]).unwrap());
    let min_y = bad_region[0].terrain.min_y();
    let mut mismatched = TerrainChunk::new(
        bad_region[0].position(),
        min_y,
        16,
        fixture.registry,
        fixture.data.block_states().clone(),
    )
    .unwrap();
    mismatched.set_generation_stage(PreLightChunkStage::Terrain);
    bad_region[0].terrain = mismatched;

    let before: Vec<ProtoSnapshot> = bad_region.iter().map(ProtoSnapshot::of).collect();
    let err = worker
        .decorate(&mut bad_region)
        .expect_err("mismatched chunk height must fail decoration");
    assert!(
        err.to_string().contains("InvalidChunks"),
        "unexpected error: {err}"
    );

    // Every caller chunk must remain byte-identical to its pre-call snapshot
    // (no recycled stand-ins from (1, 1) left in caller chunks).
    for (slot, (want, got)) in before.iter().zip(bad_region.iter()).enumerate() {
        assert_proto_snapshot_equal(
            want,
            &ProtoSnapshot::of(got),
            &format!("failed decorate slot {slot}"),
        );
    }
    assert_eq!(worker.state.decor_standins.len(), 9);

    // Subsequent decoration of a valid neighborhood on the same worker must
    // still match a fresh worker byte-for-byte.
    let mut fresh_region =
        std::array::from_fn(|i| generator.worker().generate_proto(positions_b[i]).unwrap());
    let fresh_stats = generator.worker().decorate(&mut fresh_region).unwrap();

    let mut reused_region = std::array::from_fn(|i| worker.generate_proto(positions_b[i]).unwrap());
    let reused_stats = worker.decorate(&mut reused_region).unwrap();
    assert_eq!(reused_stats, fresh_stats);
    for (slot, (want, got)) in fresh_region.iter().zip(reused_region.iter()).enumerate() {
        assert_proto_chunk_byte_equal(want, got, &format!("post-error slot {slot}"));
    }

    worker.release();
    assert!(worker.state.decor_standins.is_empty());
    assert!(worker.state.decor_uniform_biomes.is_empty());
}

#[test]
#[ignore = "daily"]
fn worker_reuse_matches_fresh_workers_on_overworld_bundle() {
    let root = crate::test_prepared::mandatory_prepared_root("worldgen/world_presets.json");
    let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
    let data = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
    let generator = OverworldGenerator::new(data, 12345).unwrap();
    let centers = [ChunkPos::new(0, 0), ChunkPos::new(3, 0)];
    let order_a = [1, 0];
    let order_b = [0, 1];
    let _ = verify_worker_reuse_on_centers(&generator, &centers, &[&order_a, &order_b]);
}

// Array order fixes the state IDs for both synthetic surface bundles.
const SURFACE_BLOCKS: [(&str, bool, bool); 20] = [
    ("minecraft:air", true, false),
    ("minecraft:void_air", true, false),
    ("minecraft:cave_air", true, false),
    ("minecraft:stone", false, false),
    ("minecraft:water", false, true),
    ("minecraft:lava", false, true),
    ("minecraft:grass_block", false, false),
    ("minecraft:mycelium", false, false),
    ("minecraft:dirt", false, false),
    ("minecraft:sand", false, false),
    ("minecraft:bedrock", false, false),
    ("minecraft:packed_ice", false, false),
    ("minecraft:snow_block", false, false),
    ("minecraft:terracotta", false, false),
    ("minecraft:orange_terracotta", false, false),
    ("minecraft:yellow_terracotta", false, false),
    ("minecraft:brown_terracotta", false, false),
    ("minecraft:red_terracotta", false, false),
    ("minecraft:white_terracotta", false, false),
    ("minecraft:light_gray_terracotta", false, false),
];

fn write_surface_blocks(dir: &TempDirGuard) -> &'static BlockRegistry {
    dir.create_subdir("blocks");

    let states_json: Vec<Value> = SURFACE_BLOCKS
        .iter()
        .map(|&(name, air, fluid)| {
            let state = if fluid {
                serde_json::json!({"id": name, "properties": {"level": "0"}})
            } else {
                serde_json::json!(name)
            };
            serde_json::json!([name, air, fluid, "x", state])
        })
        .collect();
    let defaults_json: serde_json::Map<String, Value> = SURFACE_BLOCKS
        .iter()
        .enumerate()
        .map(|(i, &(name, _, _))| (name.to_owned(), Value::from(i)))
        .collect();
    let facts_bytes = serde_json::to_vec(&serde_json::json!({
        "states": states_json,
        "defaults": defaults_json,
    }))
    .expect("serialize synthetic block facts");
    let (registry, _) =
        BlockRegistry::from_facts_json_bytes(&facts_bytes).expect("build block registry");
    let registry: &'static BlockRegistry = Box::leak(Box::new(registry));

    let flags: Vec<(bool, bool)> = SURFACE_BLOCKS
        .iter()
        .map(|&(_, air, fluid)| (air, fluid))
        .collect();
    dir.write_json("block_flags.json", &serde_json::json!(flags));

    let motion_blocks = serde_json::json!({
        "values": [
            "minecraft:stone",
            "minecraft:grass_block",
            "minecraft:dirt",
            "minecraft:sand",
            "minecraft:bedrock",
            "minecraft:water",
            "minecraft:lava"
        ]
    });
    dir.write_bundle(
        "block_tags.json",
        &[
            (
                "minecraft:blocks_motion_in_heightmap",
                motion_blocks.clone(),
            ),
            (
                "minecraft:blocks_motion_in_heightmap_no_leaves",
                motion_blocks,
            ),
            (
                "minecraft:uncarvable",
                serde_json::json!({"values": ["minecraft:bedrock"]}),
            ),
        ],
    );
    dir.write_bundle("biome_tags.json", &[]);
    dir.write_bundle("conditions.json", &[]);
    registry
}

#[test]
fn distant_surface_sample_does_not_alias_sliced_y_coordinates() {
    let dir = TempDirGuard::create("horizon-wg-surface-slice-y");
    let registry = write_surface_blocks(&dir);
    dir.write_bundle("carvers.json", &[]);

    // One shared cached Y-gradient read through Y=0 (temperature) and Y=4096 (depth).
    // Under a 12-bit packed Y cache key, both slices collide and resolve desert + sand
    // instead of plains + grass_block inside Pipeline::surface_sample.
    dir.write_bundle(
        "densities.json",
        &[(
            "test:shared_y_grad",
            serde_json::json!({
                "type": "minecraft:cache",
                "input": {
                    "type": "minecraft:gradient",
                    "axis": "y",
                    "from_coordinate": 0,
                    "to_coordinate": 4096,
                    "from_value": 0.0,
                    "to_value": 1.0
                }
            }),
        )],
    );

    let noise_names = [
        "minecraft:clay_bands_offset",
        "minecraft:surface",
        "minecraft:surface_secondary",
        "minecraft:badlands_surface",
        "minecraft:badlands_pillar",
        "minecraft:badlands_pillar_roof",
        "minecraft:iceberg_surface",
        "minecraft:iceberg_pillar",
        "minecraft:iceberg_pillar_roof",
    ];
    let noise_entries: Vec<(&str, Value)> = noise_names
        .iter()
        .map(|&name| (name, serde_json::json!({"base_octave": -4})))
        .collect();
    dir.write_bundle("noises.json", &noise_entries);

    dir.write_bundle(
        "biomes.json",
        &[
            (
                "minecraft:plains",
                serde_json::json!({
                    "temperature": 0.8,
                    "downfall": 0.4,
                    "has_precipitation": true,
                    "carvers": []
                }),
            ),
            (
                "minecraft:desert",
                serde_json::json!({
                    "temperature": 2.0,
                    "downfall": 0.0,
                    "has_precipitation": false,
                    "carvers": []
                }),
            ),
        ],
    );

    dir.write_bundle(
        "rules.json",
        &[(
            "test:surface",
            serde_json::json!({
                "type": "minecraft:sequence",
                "sequence": [
                    {
                        "type": "minecraft:condition",
                        "if_true": {
                            "type": "minecraft:stone_depth",
                            "offset": 0,
                            "add_surface_depth": false,
                            "secondary_depth_range": 0,
                            "surface_type": "floor"
                        },
                        "then_run": {
                            "type": "minecraft:sequence",
                            "sequence": [
                                {
                                    "type": "minecraft:condition",
                                    "if_true": {
                                        "type": "minecraft:biome",
                                        "biome_is": ["minecraft:desert"]
                                    },
                                    "then_run": {
                                        "type": "minecraft:block",
                                        "result_state": "minecraft:sand"
                                    }
                                },
                                {
                                    "type": "minecraft:block",
                                    "result_state": "minecraft:grass_block"
                                }
                            ]
                        }
                    }
                ]
            }),
        )],
    );

    dir.write_bundle(
        "settings.json",
        &[(
            "minecraft:overworld",
            serde_json::json!({
                "noise": {"min_y": 0, "height": 80},
                "sea_level": 24,
                "default_block": "minecraft:stone",
                "default_fluid": "minecraft:water",
                "legacy_random_source": false,
                "disable_mob_generation": true,
                "material_rule": "test:surface",
                "noise_router": {
                    "temperature": {
                        "type": "minecraft:slice",
                        "axis": "y",
                        "coordinate": 0,
                        "input": "test:shared_y_grad"
                    },
                    "vegetation": 0.25,
                    "continents": 0.25,
                    "erosion": 0.0,
                    "depth": {
                        "type": "minecraft:slice",
                        "axis": "y",
                        "coordinate": 4096,
                        "input": "test:shared_y_grad"
                    },
                    "ridges": 0.0,
                    "chunk_surface_level": 48.0,
                    "final_density": {
                        "type": "minecraft:gradient",
                        "axis": "y",
                        "from_coordinate": 0,
                        "to_coordinate": 80,
                        "from_value": 2.0,
                        "to_value": -1.2
                    }
                }
            }),
        )],
    );

    let point = |depth: f64| {
        serde_json::json!({
            "temperature": [0.0, 0.0],
            "humidity": [0.25, 0.25],
            "continentalness": [0.25, 0.25],
            "erosion": [0.0, 0.0],
            "depth": [depth, depth],
            "weirdness": [0.0, 0.0],
            "offset": 0.0
        })
    };
    dir.write_bundle(
        "world_presets.json",
        &[(
            "minecraft:normal",
            serde_json::json!({
                "dimensions": {
                    "minecraft:overworld": {
                        "type": "minecraft:overworld",
                        "generator": {
                            "type": "minecraft:noise",
                            "settings": "minecraft:overworld",
                            "biome_source": {
                                "type": "minecraft:multi_noise",
                                "biomes": [
                                    {"biome": "minecraft:plains", "parameters": point(1.0)},
                                    {"biome": "minecraft:desert", "parameters": point(0.0)}
                                ]
                            }
                        }
                    }
                }
            }),
        )],
    );

    let data = GeneratorData::load(dir.path(), registry).expect("load synthetic generator data");
    let plains_id = data.biome_id("minecraft:plains").expect("plains biome id");
    let grass_id = registry
        .default_state("minecraft:grass_block")
        .expect("grass_block state");
    let generator = OverworldGenerator::for_world(
        data,
        0x005E_ED19_537B_i64,
        "minecraft:normal",
        "minecraft:overworld",
        false,
    )
    .expect("build synthetic overworld generator");
    let mut worker = generator.worker();

    for (x, z) in [
        (12, -20),
        (-12, 20),
        (0, 0),
        ((1 << 26) + 12, -(1 << 26) - 20),
    ] {
        let sample = worker
            .surface_sample(x, z)
            .expect("distant surface sample at sliced-Y column");
        assert_eq!(
            sample.biome, plains_id,
            "surface_sample biome at ({x}, {z}) must distinguish Y=0 and Y=4096 slices"
        );
        assert_eq!(
            sample.state, grass_id,
            "surface_sample material rule at ({x}, {z}) must resolve plains grass_block"
        );
    }

    let sample = worker
        .surface_sample(12, -20)
        .expect("surface sample at (12, -20)");
    let chunk = worker
        .generate_proto(ChunkPos::new(0, -2))
        .expect("proto chunk at (0, -2)");
    assert_eq!(sample.biome, chunk.biome_id_at(12, sample.height - 1, -20));
    assert_eq!(sample.state, chunk.block(12, sample.height - 1, -20));

    // Point biome queries (`carver_context`) also remain uncached and distinguish Y=0 / Y=4096.
    let point_quarts = [
        [3, 0, -5],
        [3, 1024, -5],
        [1 << 24, -1024, -(1 << 24)],
        [0, 0, 0],
    ];
    let point_biomes = worker.noise_biomes(&point_quarts);
    assert_eq!(point_biomes.len(), point_quarts.len());
    for (quart, got) in point_quarts.into_iter().zip(point_biomes) {
        assert_eq!(got.as_deref(), Some("minecraft:plains"), "quart {quart:?}");
    }
}

#[test]
fn sharded_worldgen_caches_preserve_lookup_promotion_eviction_and_clear() {
    let same_shard_keys = |target_shard: usize, count: usize, y_offset: i32| -> Vec<(i32, i32)> {
        let mut keys = Vec::with_capacity(count);
        for x in 1.. {
            let key = (x, y_offset);
            if shard_of(key, CACHE_SHARDS) == target_shard {
                keys.push(key);
                if keys.len() == count {
                    break;
                }
            }
        }
        keys
    };
    let other_shard_key = |avoid_shard: usize| -> (i32, i32) {
        (1..)
            .map(|x| (x, -9999))
            .find(|&key| shard_of(key, CACHE_SHARDS) != avoid_shard)
            .unwrap()
    };

    // BiomeCache: hit in `now`, promote from `old` -> `now`, evict after two generations,
    // keep other shards intact, and drop everything on `clear`.
    let biome_cache = BiomeCache::new();
    let kept_key = (2, -3);
    let kept_shard = shard_of(kept_key, CACHE_SHARDS);
    let bystander_key = other_shard_key(kept_shard);
    let kept = Arc::new(BiomeChunk::new(ChunkPos::new(2, -3), -64, 64, BiomeId(7)).unwrap());
    let bystander = Arc::new(
        BiomeChunk::new(
            ChunkPos::new(bystander_key.0, bystander_key.1),
            -64,
            64,
            BiomeId(9),
        )
        .unwrap(),
    );
    biome_cache.insert(kept_key, kept.clone());
    biome_cache.insert(bystander_key, bystander.clone());
    assert!(Arc::ptr_eq(&biome_cache.get(&kept_key).unwrap(), &kept));

    let per_shard = (CACHE_LIMIT / CACHE_SHARDS).max(2);
    let half = per_shard / 2;
    let first_gen = same_shard_keys(kept_shard, half, 100);
    for &k in &first_gen {
        biome_cache.insert(k, kept.clone());
    }
    // `kept_key` rotated into `old` and must promote back to `now` on lookup.
    assert!(Arc::ptr_eq(&biome_cache.get(&kept_key).unwrap(), &kept));
    let (chunks, bytes) = biome_cache.census();
    assert!(chunks >= 2 && bytes > 0);
    // Two full generations of distinct keys in the same shard evict `kept_key`.
    let evict = same_shard_keys(kept_shard, per_shard, 200);
    for &k in &evict {
        biome_cache.insert(k, kept.clone());
    }
    assert!(biome_cache.get(&kept_key).is_none());
    assert!(Arc::ptr_eq(
        &biome_cache.get(&bystander_key).unwrap(),
        &bystander
    ));
    assert!(biome_cache.len() <= CACHE_LIMIT);
    biome_cache.clear();
    assert_eq!(biome_cache.len(), 0);
    assert_eq!(biome_cache.census().0, 0);

    // LatticeCache: hit, per-shard eviction without disturbing other shards, and `clear`.
    let lattice_cache = LatticeCache::new();
    let lat_key = (5, -9);
    let lat_shard = shard_of(lat_key, CACHE_SHARDS);
    let lat_bystander = other_shard_key(lat_shard);
    let sample = Arc::new(Vec::new());
    let sample_b = Arc::new(Vec::new());
    lattice_cache.insert(lat_key, sample.clone());
    lattice_cache.insert(lat_bystander, sample_b.clone());
    assert!(Arc::ptr_eq(&lattice_cache.get(&lat_key).unwrap(), &sample));
    let lat_cap = (LATTICE_CACHE_LIMIT / CACHE_SHARDS).max(1);
    for k in same_shard_keys(lat_shard, lat_cap, 300) {
        lattice_cache.insert(k, sample.clone());
    }
    assert!(lattice_cache.get(&lat_key).is_none());
    assert!(Arc::ptr_eq(
        &lattice_cache.get(&lat_bystander).unwrap(),
        &sample_b
    ));
    lattice_cache.clear();
    assert!(lattice_cache.get(&lat_bystander).is_none());

    // CarverCache: hit, per-shard eviction without disturbing other shards, and `clear`.
    let carver_cache = CarverCache::new();
    let carver_key = (1, 2);
    let carver_shard = shard_of(carver_key, CACHE_SHARDS);
    let carver_bystander = other_shard_key(carver_shard);
    carver_cache.insert(carver_key, BiomeId(11));
    carver_cache.insert(carver_bystander, BiomeId(13));
    assert_eq!(carver_cache.get(&carver_key), Some(BiomeId(11)));
    assert_eq!(carver_cache.len(), 2);
    let carver_cap = (CARVER_CACHE_LIMIT / CACHE_SHARDS).max(1);
    for k in same_shard_keys(carver_shard, carver_cap, 400) {
        carver_cache.insert(k, BiomeId(21));
    }
    assert!(carver_cache.get(&carver_key).is_none());
    assert_eq!(carver_cache.get(&carver_bystander), Some(BiomeId(13)));
    carver_cache.clear();
    assert_eq!(carver_cache.len(), 0);
}

#[test]
fn chunk_generation_is_independent_of_chunk_order_and_thread_count() {
    use std::sync::Barrier;

    #[derive(Debug, PartialEq, Eq)]
    struct ChunkSnapshot {
        blocks: Vec<u32>,
        biomes: Vec<u32>,
        heightmaps: Vec<(HeightmapType, Vec<i32>)>,
        own_starts: Vec<(String, [i32; 2], Vec<u8>)>,
        direct_starts: Vec<(String, [i32; 2], Vec<u8>)>,
        referenced_starts: Vec<(String, [i32; 2], [i32; 3], [i32; 3])>,
    }

    fn serialize_starts(
        starts: Vec<Arc<super::super::structure::start::StructureStart>>,
    ) -> Vec<(String, [i32; 2], Vec<u8>)> {
        starts
            .into_iter()
            .map(|start| {
                let tag = start.save().expect("synthetic structure start saves");
                let bytes =
                    horizon_core::nbt::write_network(&tag, horizon_core::nbt::Limits::default())
                        .expect("serialize structure start NBT");
                (start.name.clone(), [start.chunk.x, start.chunk.z], bytes)
            })
            .collect()
    }

    fn snapshot(worker: &mut GeneratorWorker, pos: ChunkPos) -> ChunkSnapshot {
        let mut chunk = worker
            .generate_proto(pos)
            .expect("synthetic proto chunk generates");
        // The `*_WG` maps are left unprimed after the terrain stage (vanilla
        // primes them on the first decoration read); prime them here, over
        // the terrain blocks, as that read would.
        for kind in HeightmapType::ALL {
            if chunk.terrain.heightmap(kind).is_none() {
                chunk.terrain.prime_heightmaps(&[kind]).unwrap();
            }
        }
        let direct_starts = serialize_starts(worker.structure_starts(pos));
        let min_y = chunk.terrain.min_y();
        let height = chunk.terrain.height();
        let sections = (height / 16) as usize;
        let mut blocks = Vec::with_capacity(sections * 4096);
        let mut section_blocks = [0u32; 4096];
        for section in 0..sections {
            let section_y = min_y + (section as i32) * 16;
            assert!(
                chunk.terrain.section_states(section_y, &mut section_blocks),
                "in-bounds section y={section_y}"
            );
            blocks.extend_from_slice(&section_blocks);
        }
        let mut biomes = Vec::with_capacity(sections * 64);
        for section in 0..sections {
            biomes.extend(
                chunk
                    .biomes()
                    .section(section)
                    .expect("in-bounds biome section")
                    .iter()
                    .map(|b| b.0),
            );
        }
        let heightmaps = HeightmapType::ALL
            .into_iter()
            .map(|kind| {
                let map = chunk
                    .terrain
                    .heightmap(kind)
                    .expect("primed proto heightmap");
                let mut values = Vec::with_capacity(256);
                for z in 0..16 {
                    for x in 0..16 {
                        values.push(map.first_available(x, z).expect("in-bounds heightmap"));
                    }
                }
                (kind, values)
            })
            .collect();
        let own_starts = serialize_starts(chunk.own_starts());
        let referenced_starts = chunk
            .structures()
            .into_iter()
            .map(|(name, start_chunk, min, max)| {
                (name.to_owned(), [start_chunk.x, start_chunk.z], min, max)
            })
            .collect();
        ChunkSnapshot {
            blocks,
            biomes,
            heightmaps,
            own_starts,
            direct_starts,
            referenced_starts,
        }
    }

    // Build a compact self-contained synthetic worldgen bundle exercising
    // multi-noise biomes, cached density functions, noise terrain, surface
    // rules, cave carving, and cross-chunk structure starts.
    let dir = TempDirGuard::create("horizon-wg-order-threads");
    let registry = write_surface_blocks(&dir);
    let state_count = registry.len();
    dir.write_bundle("densities.json", &[]);
    dir.write_bundle("template_pools.json", &[]);

    let rotate: Vec<[usize; 3]> = (0..state_count).map(|i| [i, i, i]).collect();
    let mirror: Vec<[usize; 2]> = (0..state_count).map(|i| [i, i]).collect();
    let full_block: Vec<bool> = SURFACE_BLOCKS
        .iter()
        .map(|&(_, air, fluid)| !air && !fluid)
        .collect();
    dir.write_json(
        "blocks/structure-blocks.json",
        &serde_json::json!({
            "rotate": rotate,
            "mirror": mirror,
            "full_block": full_block,
            "loot_containers": [],
            "block_entities": {},
        }),
    );

    let noise_names = [
        "minecraft:clay_bands_offset",
        "minecraft:surface",
        "minecraft:surface_secondary",
        "minecraft:badlands_surface",
        "minecraft:badlands_pillar",
        "minecraft:badlands_pillar_roof",
        "minecraft:iceberg_surface",
        "minecraft:iceberg_pillar",
        "minecraft:iceberg_pillar_roof",
        "minecraft:temperature",
        "minecraft:vegetation",
        "minecraft:continentalness",
        "minecraft:erosion",
        "minecraft:ridge",
        "minecraft:jagged",
    ];
    let noise_entries: Vec<(&str, Value)> = noise_names
        .iter()
        .map(|&name| (name, serde_json::json!({"base_octave": -4})))
        .collect();
    dir.write_bundle("noises.json", &noise_entries);

    dir.write_bundle(
        "carvers.json",
        &[(
            "minecraft:cave",
            serde_json::json!({
                "type": "minecraft:cave",
                "probability": 0.45,
                "count": {"type": "minecraft:uniform", "min_inclusive": 1, "max_inclusive": 2},
                "y": {
                    "type": "minecraft:uniform",
                    "min_inclusive": {"absolute": 8},
                    "max_inclusive": {"absolute": 44}
                },
                "thickness": {"type": "minecraft:uniform", "min_inclusive": 0.6, "max_exclusive": 1.4},
                "room_vertical_radius_multiplier": {"type": "minecraft:uniform", "min_inclusive": 0.5, "max_exclusive": 1.0},
                "horizontal_radius_multiplier": {"type": "minecraft:uniform", "min_inclusive": 0.6, "max_exclusive": 1.0},
                "vertical_radius_multiplier": {"type": "minecraft:uniform", "min_inclusive": 0.6, "max_exclusive": 1.0},
                "floor_level": {"type": "minecraft:uniform", "min_inclusive": -1.0, "max_exclusive": -0.5}
            }),
        )],
    );

    dir.write_bundle(
        "biomes.json",
        &[
            (
                "minecraft:plains",
                serde_json::json!({
                    "temperature": 0.8,
                    "downfall": 0.4,
                    "has_precipitation": true,
                    "carvers": ["minecraft:cave"]
                }),
            ),
            (
                "minecraft:desert",
                serde_json::json!({
                    "temperature": 2.0,
                    "downfall": 0.0,
                    "has_precipitation": false,
                    "carvers": ["minecraft:cave"]
                }),
            ),
            (
                "minecraft:swamp",
                serde_json::json!({
                    "temperature": 0.8,
                    "downfall": 0.9,
                    "has_precipitation": true,
                    "carvers": ["minecraft:cave"]
                }),
            ),
            (
                "minecraft:forest",
                serde_json::json!({
                    "temperature": 0.7,
                    "downfall": 0.8,
                    "has_precipitation": true,
                    "carvers": ["minecraft:cave"]
                }),
            ),
        ],
    );

    dir.write_bundle(
        "rules.json",
        &[(
            "test:surface",
            serde_json::json!({
                "type": "minecraft:sequence",
                "sequence": [
                    {
                        "type": "minecraft:condition",
                        "if_true": {
                            "type": "minecraft:stone_depth",
                            "offset": 0,
                            "add_surface_depth": false,
                            "secondary_depth_range": 0,
                            "surface_type": "floor"
                        },
                        "then_run": {
                            "type": "minecraft:sequence",
                            "sequence": [
                                {
                                    "type": "minecraft:condition",
                                    "if_true": {
                                        "type": "minecraft:biome",
                                        "biome_is": ["minecraft:desert"]
                                    },
                                    "then_run": {
                                        "type": "minecraft:block",
                                        "result_state": "minecraft:sand"
                                    }
                                },
                                {
                                    "type": "minecraft:block",
                                    "result_state": "minecraft:grass_block"
                                }
                            ]
                        }
                    },
                    {
                        "type": "minecraft:condition",
                        "if_true": {
                            "type": "minecraft:stone_depth",
                            "offset": 0,
                            "add_surface_depth": true,
                            "secondary_depth_range": 0,
                            "surface_type": "floor"
                        },
                        "then_run": {
                            "type": "minecraft:block",
                            "result_state": "minecraft:dirt"
                        }
                    }
                ]
            }),
        )],
    );

    dir.write_bundle(
        "settings.json",
        &[(
            "minecraft:overworld",
            serde_json::json!({
                "noise": {"min_y": 0, "height": 80},
                "sea_level": 24,
                "default_block": "minecraft:stone",
                "default_fluid": "minecraft:water",
                "legacy_random_source": false,
                "disable_mob_generation": true,
                "material_rule": "test:surface",
                "noise_router": {
                    "temperature": {
                        "type": "minecraft:cache",
                        "input": {
                            "type": "minecraft:add",
                            "left": {
                                "type": "minecraft:gradient",
                                "axis": "x",
                                "from_coordinate": -32,
                                "to_coordinate": 32,
                                "from_value": -1.0,
                                "to_value": 1.0
                            },
                            "right": {
                                "type": "minecraft:noise",
                                "noise": "minecraft:temperature",
                                "xz_scale": 1.0,
                                "y_scale": 0.0
                            }
                        }
                    },
                    "vegetation": {
                        "type": "minecraft:cache",
                        "input": {
                            "type": "minecraft:add",
                            "left": {
                                "type": "minecraft:gradient",
                                "axis": "z",
                                "from_coordinate": -32,
                                "to_coordinate": 32,
                                "from_value": -1.0,
                                "to_value": 1.0
                            },
                            "right": {
                                "type": "minecraft:noise",
                                "noise": "minecraft:vegetation",
                                "xz_scale": 1.0,
                                "y_scale": 0.0
                            }
                        }
                    },
                    "continents": {
                        "type": "minecraft:cache",
                        "input": {
                            "type": "minecraft:noise",
                            "noise": "minecraft:continentalness",
                            "xz_scale": 1.0,
                            "y_scale": 0.0
                        }
                    },
                    "erosion": {
                        "type": "minecraft:cache",
                        "input": {
                            "type": "minecraft:noise",
                            "noise": "minecraft:erosion",
                            "xz_scale": 1.0,
                            "y_scale": 0.0
                        }
                    },
                    "depth": {
                        "type": "minecraft:gradient",
                        "axis": "y",
                        "from_coordinate": 0,
                        "to_coordinate": 80,
                        "from_value": 1.0,
                        "to_value": -1.0
                    },
                    "ridges": {
                        "type": "minecraft:slice",
                        "axis": "y",
                        "coordinate": 4096,
                        "input": {
                            "type": "minecraft:cache",
                            "input": {
                                "type": "minecraft:noise",
                                "noise": "minecraft:ridge",
                                "xz_scale": 1.0,
                                "y_scale": 0.0
                            }
                        }
                    },
                    "chunk_surface_level": 48.0,
                    "final_density": {
                        "type": "minecraft:add",
                        "left": {
                            "type": "minecraft:interpolated",
                            "cell_size_xz": 4,
                            "cell_size_y": 8,
                            "input": {
                                "type": "minecraft:add",
                                "left": {
                                    "type": "minecraft:gradient",
                                    "axis": "y",
                                    "from_coordinate": 0,
                                    "to_coordinate": 80,
                                    "from_value": 2.0,
                                    "to_value": -1.2
                                },
                                "right": {
                                    "type": "minecraft:noise",
                                    "noise": "minecraft:jagged",
                                    "xz_scale": 0.5,
                                    "y_scale": 0.25
                                }
                            }
                        },
                        "right": {"type": "minecraft:beardifier"}
                    }
                }
            }),
        )],
    );

    let all_biomes = serde_json::json!([
        "minecraft:plains",
        "minecraft:desert",
        "minecraft:swamp",
        "minecraft:forest"
    ]);
    dir.write_bundle(
        "structures.json",
        &[
            (
                "minecraft:desert_pyramid",
                serde_json::json!({
                    "type": "minecraft:desert_pyramid",
                    "biomes": &all_biomes,
                    "step": "surface_structures",
                    "terrain_adaptation": "beard_thin"
                }),
            ),
            (
                "minecraft:swamp_hut",
                serde_json::json!({
                    "type": "minecraft:swamp_hut",
                    "biomes": &all_biomes,
                    "step": "surface_structures",
                    "terrain_adaptation": "none"
                }),
            ),
        ],
    );
    dir.write_bundle(
        "structure_sets.json",
        &[
            (
                "minecraft:desert_pyramids",
                serde_json::json!({
                    "structures": [{"structure": "minecraft:desert_pyramid", "weight": 1}],
                    "placement": {
                        "type": "minecraft:random_spread",
                        "salt": 14357617,
                        "spacing": 2,
                        "separation": 1
                    }
                }),
            ),
            (
                "minecraft:swamp_huts",
                serde_json::json!({
                    "structures": [{"structure": "minecraft:swamp_hut", "weight": 1}],
                    "placement": {
                        "type": "minecraft:random_spread",
                        "salt": 14357620,
                        "spacing": 2,
                        "separation": 1
                    }
                }),
            ),
        ],
    );

    let param = |t: [f64; 2], h: [f64; 2]| {
        serde_json::json!({
            "temperature": t,
            "humidity": h,
            "continentalness": [-1.0, 1.0],
            "erosion": [-1.0, 1.0],
            "depth": [-1.0, 1.0],
            "weirdness": [-1.0, 1.0],
            "offset": 0.0
        })
    };
    dir.write_bundle(
        "world_presets.json",
        &[(
            "minecraft:normal",
            serde_json::json!({
                "dimensions": {
                    "minecraft:overworld": {
                        "type": "minecraft:overworld",
                        "generator": {
                            "type": "minecraft:noise",
                            "settings": "minecraft:overworld",
                            "biome_source": {
                                "type": "minecraft:multi_noise",
                                "biomes": [
                                    {"biome": "minecraft:plains", "parameters": param([-1.0, 0.0], [-1.0, 0.0])},
                                    {"biome": "minecraft:desert", "parameters": param([0.0, 1.0], [-1.0, 0.0])},
                                    {"biome": "minecraft:swamp", "parameters": param([-1.0, 0.0], [0.0, 1.0])},
                                    {"biome": "minecraft:forest", "parameters": param([0.0, 1.0], [0.0, 1.0])}
                                ]
                            }
                        }
                    }
                }
            }),
        )],
    );

    let data = GeneratorData::load(dir.path(), registry).expect("load synthetic generator data");
    let seed = 0x005E_ED19_537A_i64;
    let new_generator = || {
        OverworldGenerator::for_world(
            data.clone(),
            seed,
            "minecraft:normal",
            "minecraft:overworld",
            true,
        )
        .expect("build synthetic overworld generator")
    };

    let mut order_a = Vec::with_capacity(16);
    for z in -2..2 {
        for x in -2..2 {
            order_a.push(ChunkPos::new(x, z));
        }
    }
    let mut order_b: Vec<ChunkPos> = order_a
        .iter()
        .copied()
        .rev()
        .filter(|pos| (pos.x + pos.z) & 1 != 0)
        .collect();
    order_b.extend(
        order_a
            .iter()
            .copied()
            .rev()
            .filter(|pos| (pos.x + pos.z) & 1 == 0),
    );
    assert_eq!(order_b.len(), order_a.len());
    assert_ne!(order_a, order_b);

    // Run 1: single worker in row-major order.
    let generator_a = new_generator();
    let mut worker_a = generator_a.worker();
    let mut results_a = BTreeMap::new();
    for &pos in &order_a {
        results_a.insert((pos.x, pos.z), snapshot(&mut worker_a, pos));
    }

    // Guard against vacuous passes: confirm biomes, surface blocks, and
    // structure starts/references are genuinely exercised across the grid.
    let mut seen_biomes = BTreeSet::new();
    let mut seen_blocks = BTreeSet::new();
    let mut total_own_starts = 0usize;
    let mut total_referenced_starts = 0usize;
    for snap in results_a.values() {
        assert_eq!(snap.own_starts, snap.direct_starts);
        seen_biomes.extend(snap.biomes.iter().copied());
        seen_blocks.extend(snap.blocks.iter().copied());
        total_own_starts += snap.own_starts.len();
        total_referenced_starts += snap.referenced_starts.len();
    }
    assert!(
        seen_biomes.len() >= 2,
        "expected multiple biomes across grid, got {seen_biomes:?}"
    );
    let grass_id = registry.default_state("minecraft:grass_block").unwrap().0;
    let sand_id = registry.default_state("minecraft:sand").unwrap().0;
    assert!(
        seen_blocks.contains(&grass_id) && seen_blocks.contains(&sand_id),
        "expected both grass_block and sand surface rules to trigger"
    );
    assert!(
        total_own_starts >= 4 && total_referenced_starts >= 4,
        "expected structure starts and references across grid, got own={total_own_starts} refs={total_referenced_starts}"
    );

    // Run 2: single worker in reversed checkerboard order on a fresh generator.
    let generator_b = new_generator();
    let mut worker_b = generator_b.worker();
    let mut results_b = BTreeMap::new();
    for &pos in &order_b {
        results_b.insert((pos.x, pos.z), snapshot(&mut worker_b, pos));
    }
    assert_eq!(
        results_b, results_a,
        "chunk output must be independent of chunk generation order"
    );

    // Run 3: 8 concurrent workers contending on a single fresh generator.
    let generator_c = new_generator();
    let barrier = Barrier::new(8);
    let results_c = Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for tid in 0..8 {
            let generator = &generator_c;
            let barrier = &barrier;
            let results_c = &results_c;
            let order = &order_a;
            scope.spawn(move || {
                let mut worker = generator.worker();
                barrier.wait();
                let mut local = Vec::new();
                for pos in order.iter().copied().skip(tid).step_by(8) {
                    local.push(((pos.x, pos.z), snapshot(&mut worker, pos)));
                }
                let mut out = results_c.lock().unwrap();
                for (key, snap) in local {
                    out.insert(key, snap);
                }
            });
        }
    });
    assert_eq!(
        results_c.into_inner().unwrap(),
        results_a,
        "chunk output must be identical across 1 vs 8 concurrent workers"
    );
}
