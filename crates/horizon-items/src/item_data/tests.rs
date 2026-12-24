use super::*;
use crate::banner_layer::BannerLayer;

#[test]
fn set_components_applies_prototype_rules_before_accepting_the_patch() {
    let stairs = "minecraft:mud_brick_stairs";
    let bush = "minecraft:bush";
    let compass = "minecraft:compass";
    let mut items = crate::items::Items::empty();
    items.component_defaults = Arc::new(std::collections::HashMap::from([
        (
            stairs.to_owned(),
            patch(r#"{"minecraft:break_sound":"minecraft:entity.item.break"}"#),
        ),
        (bush.to_owned(), patch(r#"{"minecraft:use_effects":{}}"#)),
    ]));
    for (item, count, before, change, after) in [
        (
            stairs,
            1,
            r#"{"minecraft:break_sound":"minecraft:block.stone.break","minecraft:custom_data":{kept:1}}"#,
            r#"{"minecraft:break_sound":"entity.item.break"}"#,
            r#"{"minecraft:custom_data":{kept:1}}"#,
        ),
        (
            bush,
            1,
            r#"{"minecraft:custom_data":{temporary:1}}"#,
            r#"{"!minecraft:use_effects":{},"!minecraft:custom_data":{}}"#,
            r#"{"!minecraft:use_effects":{}}"#,
        ),
        (
            bush,
            1,
            r#"{"minecraft:custom_data":{kept:1},"minecraft:use_effects":{can_sprint:true}}"#,
            r#"{"minecraft:use_effects":{can_sprint:false}}"#,
            r#"{"minecraft:custom_data":{kept:1}}"#,
        ),
        (
            compass,
            8,
            "{}",
            r#"{"minecraft:max_stack_size":16b}"#,
            r#"{"minecraft:max_stack_size":16}"#,
        ),
        (
            compass,
            8,
            r#"{"minecraft:max_stack_size":16}"#,
            r#"{"minecraft:max_stack_size":100}"#,
            r#"{"minecraft:max_stack_size":16}"#,
        ),
        (
            compass,
            64,
            r#"{"minecraft:custom_data":{kept:1}}"#,
            r#"{"minecraft:max_stack_size":16,"minecraft:rarity":"rare"}"#,
            r#"{"minecraft:custom_data":{kept:1}}"#,
        ),
    ] {
        let mut stack = ItemStack::new(item, count);
        (stack.damage, stack.extra) = decode_components(Some(&Tag::Compound(patch(before))));
        apply_components_and_validate(&mut stack, &patch(change), &items);
        assert_eq!(stack.count, count, "{item}");
        assert_eq!(
            encode_components(&stack),
            Some(Tag::Compound(patch(after))),
            "{item}"
        );
    }
}

fn patch(snbt: &str) -> horizon_core::nbt::Compound {
    let (Tag::Compound(patch), _) = horizon_core::nbt::parse_snbt(snbt).unwrap() else {
        panic!("expected a component patch");
    };
    patch
}

#[test]
fn set_components_keeps_or_replaces_live_map_post_processing() {
    let items = crate::items::Items::empty();
    let mut map = ItemStack::new("minecraft:filled_map", 1);
    map.data_mut().map_post_processing = Some(1);
    for (change, expected) in [
        (r#"{custom_data:{kept:1}}"#, Some(1)),
        (r#"{map_post_processing:"lock"}"#, Some(0)),
        (r#"{"!map_post_processing":{}}"#, None),
    ] {
        apply_components_and_validate(&mut map, &patch(change), &items);
        assert_eq!(map.data().and_then(|d| d.map_post_processing), expected);
    }
}

#[test]
fn set_components_rejects_invalid_durability_or_contained_counts() {
    let items = crate::items::Items::empty();
    let mut stack = ItemStack::new("minecraft:compass", 1);
    let nested = r#"{id:"minecraft:compass",count:2,components:{"minecraft:max_stack_size":1}}"#;
    for invalid in [
        r#""minecraft:max_damage":1"#.to_owned(),
        format!(r#""minecraft:container":[{{slot:0,item:{nested}}}]"#),
        format!(r#""minecraft:charged_projectiles":[{nested}]"#),
        format!(r#""minecraft:bundle_contents":[{nested}]"#),
    ] {
        let snbt = format!(r#"{{"minecraft:rarity":"rare",{invalid}}}"#);
        apply_components_and_validate(&mut stack, &patch(&snbt), &items);
        assert_eq!(encode_components(&stack), None, "{invalid}");
    }
}

#[test]
fn set_components_rejects_unknown_ids_and_bad_shapes() {
    let items = crate::items::Items::empty();
    let before = patch(r#"{"minecraft:custom_data":{kept:1}}"#);
    let mut stack = ItemStack::new("minecraft:compass", 1);
    (stack.damage, stack.extra) = decode_components(Some(&Tag::Compound(before.clone())));
    for invalid in [
        r#"{"minecraft:map_color":255}"#,
        r#"{"!minecraft:map_color":{}}"#,
        r#"{"minecraft:pot_decorations":["minecraft:brick"]}"#,
        r#"{"!minecraft:custom_name":5}"#,
        r#"{"minecraft:use_remainder":5}"#,
        r#"{"minecraft:container":[5]}"#,
        r#"{"minecraft:container":[[1]]}"#,
        r#"{"minecraft:container":[{slot:5,item:{id:"stick",count:0}}]}"#,
    ] {
        apply_components_and_validate(&mut stack, &patch(invalid), &items);
        assert_eq!(
            encode_components(&stack),
            Some(Tag::Compound(before.clone())),
            "{invalid}"
        );
    }
}

#[test]
fn set_components_live_path_accepts_native_mod_component_types() {
    super::component_values::register_native_component_types(["nativetest:charge"]);
    let items = crate::items::Items::empty();
    let mut stack = ItemStack::new("minecraft:bundle", 1);
    apply_components_and_validate(&mut stack, &patch(r#"{"nativetest:charge":1}"#), &items);
    assert_eq!(
        encode_components(&stack),
        Some(Tag::Compound(patch(r#"{"nativetest:charge":1}"#)))
    );
}

#[test]
fn set_components_rejects_oversized_container_and_charged_projectiles() {
    let slots = |n: usize| {
        (0..n)
            .map(|i| format!(r#"{{slot:{},item:{{id:"minecraft:stone"}}}}"#, i % 256))
            .collect::<Vec<_>>()
            .join(",")
    };
    let reg = horizon_client_core::registries::Registries::default();
    let container = |n: usize| patch(&format!(r#"{{"minecraft:container":[{}]}}"#, slots(n)));
    assert!(component_values::validate_modifier_patch(&container(256), &reg).is_ok());
    let error = component_values::validate_modifier_patch(&container(257), &reg).unwrap_err();
    assert!(error.contains("List too big: 257 > 256"), "{error}");
    let projectiles = |n: usize| {
        patch(&format!(
            r#"{{"minecraft:charged_projectiles":[{}]}}"#,
            vec![r#"{id:"minecraft:arrow"}"#; n].join(",")
        ))
    };
    assert!(component_values::validate_modifier_patch(&projectiles(1024), &reg).is_ok());
    let error = component_values::validate_modifier_patch(&projectiles(1025), &reg).unwrap_err();
    assert!(error.contains("List too big: 1025 > 1024"), "{error}");
}

#[test]
fn set_components_accepts_registered_and_empty_array_components() {
    let mut items = crate::items::Items::empty();
    std::sync::Arc::make_mut(&mut items.component_registry)
        .persistent_components
        .push("sample:charge".into());
    let before = patch(r#"{"minecraft:custom_data":{kept:1}}"#);
    let mut stack = ItemStack::new("minecraft:bundle", 1);
    (stack.damage, stack.extra) = decode_components(Some(&Tag::Compound(before.clone())));
    // A type the runtime registry holds applies on the live path too.
    apply_components_and_validate(&mut stack, &patch(r#"{"sample:charge":1}"#), &items);
    assert_eq!(
        encode_components(&stack),
        Some(Tag::Compound(patch(
            r#"{"minecraft:custom_data":{kept:1},"sample:charge":1}"#
        )))
    );
    // An empty primitive array reads as an empty list, clearing the bundle.
    apply_components_and_validate(
        &mut stack,
        &patch(r#"{"minecraft:bundle_contents":[{id:"compass"}]}"#),
        &items,
    );
    assert_eq!(stack.data().unwrap().bundle_contents.len(), 1);
    let mut clear = horizon_core::nbt::Compound::new();
    clear.insert("minecraft:bundle_contents".into(), Tag::IntArray(vec![]));
    apply_components_and_validate(&mut stack, &clear, &items);
    assert!(stack.data().unwrap().bundle_contents.is_empty());
}

#[test]
fn contained_violations_name_the_first_oversized_child_in_vanilla_order() {
    let items = crate::items::Items::empty();
    // A compass stack of `count` carrying its own `max_stack_size`.
    let child = |count: u32, max_stack_size: i32| {
        let mut stack = ItemStack::new("minecraft:compass", count);
        stack.data_mut().other.push((
            "minecraft:max_stack_size".to_owned(),
            Tag::Int(max_stack_size),
        ));
        stack
    };
    let oversized =
        |count: u32| format!("Item stack with count of {count} was larger than maximum: 1");
    // Container first, then bundle contents, then charged projectiles.
    let mut all = ItemStack::new("minecraft:chest", 1);
    all.data_mut().container = vec![(0, child(2, 1))];
    all.data_mut().bundle_contents = vec![child(3, 1)];
    all.data_mut().charged = vec![child(4, 1)];
    assert_eq!(
        strict_contained_violation(&all, &items).as_deref(),
        Some(oversized(2).as_str())
    );
    all.data_mut().container.clear();
    assert_eq!(
        strict_contained_violation(&all, &items).as_deref(),
        Some(oversized(3).as_str())
    );
    all.data_mut().bundle_contents.clear();
    assert_eq!(
        strict_contained_violation(&all, &items).as_deref(),
        Some(oversized(4).as_str())
    );
    // Within the child's own maximum, and with no contents at all: fine.
    all.data_mut().charged = vec![child(4, 4)];
    assert_eq!(strict_contained_violation(&all, &items), None);
    all.data_mut().charged.clear();
    assert_eq!(strict_contained_violation(&all, &items), None);
    assert_eq!(
        strict_contained_violation(&ItemStack::new("minecraft:bundle", 1), &items),
        None
    );
    // Container children are named in slot order, not the order the
    // templates were written in.
    let mut unordered = ItemStack::new("minecraft:chest", 1);
    unordered.data_mut().container = vec![(1, child(3, 1)), (0, child(2, 1))];
    assert_eq!(
        strict_contained_violation(&unordered, &items).as_deref(),
        Some(oversized(2).as_str())
    );
}

#[test]
fn abbreviated_component_keys_decode_with_the_default_namespace() {
    // Vanilla's patch-key codec reads an unnamespaced key under
    // `minecraft:`, at the stack's own patch and in a nested template's.
    let stack = parse_stack(
        r#"{id:"minecraft:bundle",count:1,components:{bundle_contents:[
                {id:"minecraft:ender_pearl",count:17,components:{max_stack_size:32}}
            ]}}"#,
    )
    .unwrap()
    .expect("the bundle stack");
    let pearl = &stack.data().unwrap().bundle_contents[0];
    assert_eq!(pearl.count, 17);
    assert_eq!(pearl.own_max_stack_size(), Some(32));
    let items = crate::items::Items::empty();
    assert_eq!(strict_contained_violation(&stack, &items), None);
}

#[test]
fn set_components_keeps_overstacked_grandchild_templates() {
    let items = crate::items::Items::empty();
    let mut bundle = ItemStack::new("minecraft:bundle", 1);
    let change = patch(
        r#"{bundle_contents:[{id:"chest",components:{container:[{slot:0,item:{
            id:"compass",count:2,components:{max_stack_size:1}
        }}]}}]}"#,
    );
    apply_components_and_validate(&mut bundle, &change, &items);
    let chest = &bundle.data().unwrap().bundle_contents[0];
    let compass = &chest.data().unwrap().container[0].1;
    assert_eq!(&*compass.item, "minecraft:compass");
    assert_eq!(compass.count, 2);
    assert_eq!(compass.own_max_stack_size(), Some(1));
}

#[test]
fn set_components_validates_unqualified_item_templates() {
    let root = std::env::temp_dir().join(format!("h20490-item-templates-{}", std::process::id()));
    std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:ender_pearl":{"minecraft:max_stack_size":16}}"#,
    )
    .unwrap();
    let items = crate::items::Items::catalog(
        &root,
        &horizon_world::loot::PackOverlay::NONE,
        &horizon_world::item_defaults::read(&root).unwrap(),
    )
    .unwrap();
    std::fs::remove_dir_all(root).unwrap();
    for (item, invalid) in [
        (
            "minecraft:chest",
            r#"{"minecraft:container":[{slot:0,item:{id:"ender_pearl",count:17}}]}"#,
        ),
        (
            "minecraft:bundle",
            r#"{"minecraft:bundle_contents":[{id:"ender_pearl",count:17}]}"#,
        ),
        (
            "minecraft:bundle",
            r#"{bundle_contents:[{id:"compass",count:2,components:{max_stack_size:1}}]}"#,
        ),
        (
            "minecraft:bundle",
            r#"{bundle_contents:[{id:"compass",components:{max_stack_size:100}}]}"#,
        ),
        (
            "minecraft:chest",
            r#"{container:[{slot:0,item:{id:"compass",count:2,components:{max_stack_size:1}}}]}"#,
        ),
        (
            "minecraft:crossbow",
            r#"{charged_projectiles:[{id:"arrow",count:2,components:{max_stack_size:1}}]}"#,
        ),
    ] {
        let mut stack = ItemStack::new(item, 1);
        apply_components_and_validate(&mut stack, &patch(invalid), &items);
        assert_eq!(encode_components(&stack), None, "{invalid}");
    }
    let mut bundle = ItemStack::new("minecraft:bundle", 1);
    apply_components_and_validate(
        &mut bundle,
        &patch(r#"{"minecraft:bundle_contents":[{id:"ender_pearl",count:3},"ender_pearl"]}"#),
        &items,
    );
    let pearls = &bundle.data().unwrap().bundle_contents;
    assert_eq!(pearls.len(), 2);
    assert!(
        pearls
            .iter()
            .all(|pearl| &*pearl.item == "minecraft:ender_pearl")
    );
    let contents = crate::bundle::Contents::from_items(&items, pearls.clone()).unwrap();
    assert_eq!(contents.weight_fraction(), 0.25);

    apply_components_and_validate(
        &mut bundle,
        &patch(
            r#"{bundle_contents:[{id:"chest",components:{container:[{slot:0,item:{
                id:"compass",components:{max_stack_size:1b,custom_data:{max_stack_size:100}}
            }}]}}]}"#,
        ),
        &items,
    );
    let chest = &bundle.data().unwrap().bundle_contents[0];
    let compass = &chest.data().unwrap().container[0].1;
    assert_eq!(compass.own_max_stack_size(), Some(1));
    assert_eq!(
        encode_components(compass).unwrap(),
        Tag::Compound(patch(
            r#"{"minecraft:max_stack_size":1,"minecraft:custom_data":{max_stack_size:100}}"#
        )),
    );
}

#[test]
fn container_slots_keep_the_last_entry_for_a_slot_in_slot_order() {
    // `ItemContainerContents.fromSlots` treats the entries as an indexed
    // list: a repeated slot replaces the earlier item, and `asSlots`
    // writes the non-empty slots in slot order.
    let stack = parse_stack(
        r#"{id:"minecraft:chest",count:1,components:{container:[
                {slot:2,item:{id:"minecraft:dirt",count:2}},
                {slot:0,item:{id:"minecraft:stone",count:1}},
                {slot:0,item:{id:"minecraft:stone",count:3}}
            ]}}"#,
    )
    .unwrap()
    .expect("the chest stack");
    let decoded: Vec<_> = stack
        .data()
        .unwrap()
        .container
        .iter()
        .map(|(slot, item)| (*slot, item.count))
        .collect();
    assert_eq!(decoded, vec![(0, 3), (2, 2)]);
    assert_eq!(
        encode_components(&stack),
        Some(Tag::Compound(patch(
            r#"{"minecraft:container":[
                    {slot:0,item:{id:"minecraft:stone",count:3}},
                    {slot:2,item:{id:"minecraft:dirt",count:2}}
                ]}"#
        ))),
    );
}

#[test]
fn container_air_entries_are_empty_slots() {
    let stack = parse_stack(
        r#"{id:"minecraft:chest",count:1,components:{container:[
                {slot:0,item:{id:"minecraft:stone",count:1}},
                {slot:0,item:{id:"minecraft:air"}},
                {slot:1,item:{id:"minecraft:air"}},
                {slot:2,item:{id:"minecraft:dirt",count:2}}
            ]}}"#,
    )
    .unwrap()
    .expect("the chest stack");
    assert_eq!(
        stack
            .data()
            .unwrap()
            .container
            .iter()
            .map(|(slot, item)| (*slot, item.count))
            .collect::<Vec<_>>(),
        vec![(2, 2)],
    );
    assert_eq!(
        encode_components(&stack),
        Some(Tag::Compound(patch(
            r#"{"minecraft:container":[{slot:2,item:{id:"minecraft:dirt",count:2}}]}"#
        ))),
    );
}

#[test]
fn container_air_entries_that_empty_the_component_encode_an_empty_list() {
    let stack = parse_stack(
        r#"{id:"minecraft:chest",count:1,components:{container:[
                {slot:0,item:{id:"minecraft:stone",count:1}},
                {slot:0,item:{id:"minecraft:air"}},
                {slot:1,item:{id:"minecraft:air"}},
                {slot:2,item:{id:"minecraft:dirt",count:2}},
                {slot:2,item:{id:"minecraft:air"}}
            ]}}"#,
    )
    .unwrap()
    .expect("the chest stack");
    assert!(stack.data().unwrap().container.is_empty());
    assert_eq!(
        encode_components(&stack),
        Some(Tag::Compound(patch(r#"{"minecraft:container":[]}"#))),
    );
}

/// `PatchedDataComponentMap.applyPatch`: values equal to the loaded prototype (whose
/// JSON numbers load as their narrowest tag) leave the patch; differing values,
/// removals of its components and components it lacks stay; a removal of one it lacks goes.
#[test]
fn values_equal_to_the_prototype_leave_the_patch() {
    let prototype = |json: serde_json::Value| {
        horizon_core::json_nbt::json_to_compound(json.as_object().unwrap()).unwrap()
    };
    let pickaxe = prototype(serde_json::json!({
        "minecraft:damage": 0, "minecraft:max_damage": 250,
        "minecraft:max_stack_size": 1, "minecraft:repair_cost": 0,
        "minecraft:enchantments": {}
    }));
    let built = |item: &str, snbt: &str, prototype: &horizon_core::nbt::Compound| {
        let patch = horizon_core::nbt::parse_snbt(snbt).unwrap().0;
        let (damage, extra) = decode_components_for_item(item, Some(&patch));
        let mut stack = ItemStack {
            stack_id: horizon_core::provenance::StackId::NONE,
            item: item.into(),
            count: 1,
            damage,
            extra,
        };
        drop_prototype_values(&mut stack, prototype);
        encode_components(&stack)
    };
    let snbt = |text: &str| Some(horizon_core::nbt::parse_snbt(text).unwrap().0);
    let iron = "minecraft:iron_pickaxe";
    for equal in [
        r#"{"minecraft:damage":0}"#,
        r#"{"minecraft:damage":0,"minecraft:max_damage":250}"#,
        r#"{"minecraft:repair_cost":0,"minecraft:max_stack_size":1}"#,
        r#"{"minecraft:enchantments":{}}"#,
    ] {
        assert_eq!(built(iron, equal, &pickaxe), None, "{equal}");
    }
    for kept in [
        r#"{"minecraft:damage":32}"#,
        r#"{"minecraft:max_damage":100}"#,
        r#"{"!minecraft:damage":{}}"#,
        r#"{"minecraft:custom_data":{keep:87}}"#,
    ] {
        assert_eq!(built(iron, kept, &pickaxe), snbt(kept), "{kept}");
    }
    assert_eq!(
        built(
            iron,
            r#"{"!minecraft:custom_name":{},"minecraft:custom_data":{keep:87}}"#,
            &pickaxe,
        ),
        snbt(r#"{"minecraft:custom_data":{keep:87}}"#)
    );
    assert_eq!(
        built(
            iron,
            r#"{"minecraft:damage":32,"minecraft:max_damage":250,"minecraft:custom_data":{keep:87}}"#,
            &pickaxe,
        ),
        snbt(r#"{"minecraft:damage":32,"minecraft:custom_data":{keep:87}}"#)
    );
    // Raw NBT keeps its tag types, also inside lists and compounds; a typed
    // float default that loads from JSON as an integer still equals the float.
    let raw = prototype(serde_json::json!({
        "minecraft:custom_data": {"k": 1, "l": [1]},
        "minecraft:minimum_attack_charge": 1
    }));
    let stick = "minecraft:stick";
    for kept in [
        r#"{"minecraft:custom_data":{k:1,l:[1b]}}"#,
        r#"{"minecraft:custom_data":{k:1s,l:[1b]}}"#,
        r#"{"minecraft:minimum_attack_charge":0.5f}"#,
    ] {
        assert_eq!(built(stick, kept, &raw), snbt(kept), "{kept}");
    }
    for equal in [
        r#"{"minecraft:custom_data":{k:1b,l:[1b]}}"#,
        r#"{"minecraft:minimum_attack_charge":1.0f}"#,
    ] {
        assert_eq!(built(stick, equal, &raw), None, "{equal}");
    }
    assert!(same_component_value(
        "minecraft:max_damage",
        &Tag::Int(250),
        &Tag::Short(250)
    ));
    assert!(!same_component_value(
        "minecraft:custom_data",
        &Tag::compound([("k", Tag::Int(1))]),
        &Tag::compound([("k", Tag::Byte(1))])
    ));
    // A nested stack's raw NBT stays exact inside an item-carrying component.
    let bundle = |k: Tag| {
        Tag::List(vec![Tag::compound([
            ("id", Tag::String("minecraft:stone".into())),
            ("count", Tag::Int(1)),
            (
                "components",
                Tag::compound([("minecraft:custom_data", Tag::compound([("k", k)]))]),
            ),
        ])])
    };
    assert!(!same_component_value(
        "minecraft:bundle_contents",
        &bundle(Tag::Byte(1)),
        &bundle(Tag::Int(1))
    ));
    // `Codec.INT` reads 250.5f as 250: the prototype's value, so it leaves the patch.
    assert!(same_component_value(
        "minecraft:max_damage",
        &Tag::Float(250.5f32.to_bits()),
        &Tag::Short(250)
    ));
    assert_eq!(
        built(iron, r#"{"minecraft:max_damage":250.5f}"#, &pickaxe),
        None
    );
    assert_eq!(
        built(iron, r#"{"minecraft:max_damage":251.5f}"#, &pickaxe),
        snbt(r#"{"minecraft:max_damage":251.5f}"#)
    );

    // The effective components: the prototype under the patch, removals out.
    let mut removed = ItemStack::new(iron, 1);
    removed
        .data_mut()
        .set_other("!minecraft:damage", Some(Tag::Compound(Default::default())));
    removed
        .data_mut()
        .set_other("minecraft:max_damage", Some(Tag::Int(100)));
    let effective = Tag::Compound(effective_components(&removed, Some(&pickaxe)));
    assert_eq!(effective.get("minecraft:damage"), None);
    assert_eq!(effective.get("minecraft:max_damage"), Some(&Tag::Int(100)));
    assert_eq!(
        effective.get("minecraft:max_stack_size"),
        Some(&Tag::Byte(1))
    );

    // A stick has no durability of its own: its patch's zero and maximum both stay.
    let stick = prototype(serde_json::json!({"minecraft:max_stack_size": 64}));
    let durable = r#"{"minecraft:damage":0,"minecraft:max_damage":20}"#;
    assert_eq!(built("minecraft:stick", durable, &stick), snbt(durable));

    // Runtime-only state survives the rebuild of the patch.
    let mut map = ItemStack::new("minecraft:filled_map", 1);
    map.data_mut()
        .set_other("minecraft:max_stack_size", Some(Tag::Int(64)));
    map.data_mut().map_post_processing = Some(1);
    let filled = prototype(serde_json::json!({"minecraft:max_stack_size": 64}));
    drop_prototype_values(&mut map, &filled);
    assert_eq!(encode_components(&map), None);
    assert_eq!(map.data().and_then(|d| d.map_post_processing), Some(1));
}

/// `ItemEnchantments.equals` compares a level map: the same enchantments in
/// another order are the same component, so the stacks stack, merge and match
/// (and hash alike); another level is still a different component.
#[test]
fn enchantments_compare_as_a_map_whatever_their_order() {
    let hash = |stack: &ItemStack| {
        let mut state = std::collections::hash_map::DefaultHasher::new();
        stack.hash_item_and_components(&mut state);
        state.finish()
    };
    for item in ["minecraft:diamond_sword", "minecraft:enchanted_book"] {
        let enchanted = |levels: &[(&str, u32)]| {
            let mut stack = ItemStack::new(item, 1);
            for (id, level) in levels {
                stack.enchant(id, *level);
            }
            stack
        };
        let a = enchanted(&[("minecraft:sharpness", 5), ("minecraft:unbreaking", 3)]);
        let b = enchanted(&[("minecraft:unbreaking", 3), ("minecraft:sharpness", 5)]);
        // Each keeps the order it was given in, for saving and sending.
        assert_ne!(
            a.crafting_enchantments(),
            b.crafting_enchantments(),
            "{item}"
        );
        assert!(a.same_item_same_components(&b), "{item}");
        assert!(a.matches(&b), "{item}");
        assert_eq!(hash(&a), hash(&b), "{item}");
        let c = enchanted(&[("minecraft:unbreaking", 2), ("minecraft:sharpness", 5)]);
        assert!(!a.same_item_same_components(&c), "{item}");
        let d = enchanted(&[("minecraft:sharpness", 5)]);
        assert!(!a.same_item_same_components(&d), "{item}");
    }
}

/// A list may repeat an id (the vectors are public; two spellings of one id
/// decode to one key). The lookup reads the first entry but the saved map
/// keeps the last, so such a list only equals the very same list, in order.
#[test]
fn a_list_repeating_an_id_only_equals_the_same_list() {
    let hash = |stack: &ItemStack| {
        let mut state = std::collections::hash_map::DefaultHasher::new();
        stack.hash_item_and_components(&mut state);
        state.finish()
    };
    let sword = |levels: &[(&str, u32)]| {
        let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
        stack.data_mut().enchantments = levels.iter().map(|(id, l)| (Arc::from(*id), *l)).collect();
        stack
    };
    let one_five = sword(&[("minecraft:sharpness", 1), ("minecraft:sharpness", 5)]);
    let five_one = sword(&[("minecraft:sharpness", 5), ("minecraft:sharpness", 1)]);
    let one = sword(&[("minecraft:sharpness", 1)]);
    assert!(!one_five.same_item_same_components(&five_one));
    assert!(!one_five.same_item_same_components(&one));
    assert!(!one.same_item_same_components(&one_five));
    let again = sword(&[("minecraft:sharpness", 1), ("minecraft:sharpness", 5)]);
    assert!(one_five.same_item_same_components(&again));
    assert_eq!(hash(&one_five), hash(&again));
    // Distinct ids in another order are still equal, and hash alike.
    let a = sword(&[("minecraft:sharpness", 1), ("minecraft:unbreaking", 3)]);
    let b = sword(&[("minecraft:unbreaking", 3), ("minecraft:sharpness", 1)]);
    assert!(a.same_item_same_components(&b));
    assert_eq!(hash(&a), hash(&b));
}

/// `set_banner_pattern` (and `set_components`) hand a banner's layers over
/// as a component; the renderer and the tooltip read `banner_patterns`, so
/// they have to come out of it.
#[test]
fn a_loot_banner_patterns_component_dresses_the_banner() {
    let mut stack = ItemStack::new("minecraft:white_banner", 1);
    stack.data_mut().set_loot_component(
        "minecraft:banner_patterns",
        &Some(
            horizon_core::json_nbt::json_to_tag(&serde_json::json!([
                {"pattern": "minecraft:stripe_bottom", "color": "red"},
                {"pattern": "minecraft:border", "color": "blue"},
            ]))
            .unwrap(),
        ),
    );
    let layers = &stack.data().expect("a component box").banner_patterns;
    assert_eq!(
        layers,
        &[
            BannerLayer::new("minecraft:stripe_bottom", "red"),
            BannerLayer::new("minecraft:border", "blue"),
        ]
    );
    // A null component takes them off again.
    stack
        .data_mut()
        .set_loot_component("minecraft:banner_patterns", &None);
    assert!(stack.data().is_none_or(|d| d.banner_patterns.is_empty()));
}

/// `set_book_cover` (and `set_components`) hand a written book's content
/// over as a component; the fields the tooltip and the reading screen read
/// have to come out of it, not just sit in `other` unread.
#[test]
fn a_loot_written_book_component_fills_the_book() {
    let mut stack = ItemStack::new("minecraft:written_book", 1);
    stack.data_mut().set_loot_component(
        "minecraft:written_book_content",
        &Some(
            horizon_core::json_nbt::json_to_tag(&serde_json::json!({
                "title": {"raw": "A Guide"},
                "author": "Cartographer",
                "generation": 2,
                "pages": [{"raw": "page one"}, {"raw": "page two"}],
            }))
            .unwrap(),
        ),
    );
    let book = stack
        .data()
        .and_then(|d| d.written.as_ref())
        .expect("content");
    assert_eq!(book.title, "A Guide");
    assert_eq!(book.author, "Cartographer");
    assert_eq!(book.generation, 2);
    assert_eq!(book.pages, ["page one", "page two"]);
    // A null component is no component.
    stack
        .data_mut()
        .set_loot_component("minecraft:written_book_content", &None);
    assert!(stack.data().is_none_or(|d| d.written.is_none()));
}

/// A stack's own `attribute_modifiers` replace its type's whole; a removed
/// component leaves none (`getOrDefault`).
#[test]
fn a_stacks_own_attribute_modifiers_replace_the_types() {
    let entry = |attribute: &str, id: &str, amount: f64, slot: Option<&str>| {
        let mut e = vec![
            ("type", Tag::String(attribute.into())),
            ("id", Tag::String(id.into())),
            ("amount", Tag::Double(amount.to_bits())),
            ("operation", Tag::String("add_value".into())),
        ];
        if let Some(slot) = slot {
            e.push(("slot", Tag::String(slot.into())));
        }
        Tag::compound(e)
    };
    let types = vec![ModifierRow::new(
        "minecraft:attack_damage",
        "minecraft:base_attack_damage",
        6.0,
        "add_value",
        "mainhand",
    )];
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    assert_eq!(&*stack.default_attribute_modifiers_or(&types), &types[..]);
    stack.data_mut().set_other(
        "minecraft:attribute_modifiers",
        Some(Tag::List(vec![
            entry("minecraft:armor", "test:plate", 2.0, Some("chest")),
            entry("minecraft:luck", "test:charm", 1.0, None),
            // No amount: not an entry.
            Tag::compound([("type", Tag::String("minecraft:luck".into()))]),
        ])),
    );
    let own = stack.default_attribute_modifiers_or(&types);
    assert_eq!(
        &*own,
        &[
            ModifierRow::new("minecraft:armor", "test:plate", 2.0, "add_value", "chest"),
            ModifierRow::new("minecraft:luck", "test:charm", 1.0, "add_value", "any"),
        ][..]
    );
    let mut removed = ItemStack::new("minecraft:diamond_sword", 1);
    removed.data_mut().set_other(
        "!minecraft:attribute_modifiers",
        Some(Tag::compound(Vec::<(&str, Tag)>::new())),
    );
    assert!(removed.default_attribute_modifiers_or(&types).is_empty());
    // `matches` also compares the count.
    let one = ItemStack::new("minecraft:diamond_sword", 1);
    assert!(one.matches(&ItemStack::new("minecraft:diamond_sword", 1)));
    assert!(!one.matches(&ItemStack::new("minecraft:diamond_sword", 2)));
    assert!(!one.matches(&stack));
}

#[test]
fn an_empty_enchanted_book_patch_is_elided_only_when_saved() {
    let stack = parse_stack(r#"{id:"minecraft:enchanted_book",count:1,components:{"minecraft:stored_enchantments":{}}}"#)
        .unwrap().unwrap();
    let live = components_tag(stack.damage, stack.data());
    assert!(
        live.as_ref()
            .unwrap()
            .get("minecraft:stored_enchantments")
            .is_some()
    );
    assert_eq!(
        crate::item_nbt::item_to_nbt(&stack),
        horizon_core::nbt::parse_snbt(r#"{id:"minecraft:enchanted_book",count:1}"#)
            .unwrap()
            .0,
    );
    assert_eq!(
        components_tag(stack.damage, stack.data()),
        live,
        "saving must not remove live presence"
    );
}

#[test]
fn nondefault_stored_enchantment_patches_are_preserved() {
    for (item, patch) in [
        ("minecraft:book", r#"{"minecraft:stored_enchantments":{}}"#),
        ("minecraft:stone", r#"{"minecraft:stored_enchantments":{}}"#),
        (
            "minecraft:enchanted_book",
            r#"{"minecraft:stored_enchantments":{"minecraft:sharpness":1}}"#,
        ),
        (
            "minecraft:enchanted_book",
            r#"{"!minecraft:stored_enchantments":{}}"#,
        ),
    ] {
        let expected = horizon_core::nbt::parse_snbt(patch).unwrap().0;
        let stack = parse_stack(&format!("{{id:'{item}',count:1,components:{patch}}}"))
            .unwrap()
            .unwrap();
        assert_eq!(encode_components(&stack), Some(expected), "{item}: {patch}");
    }
}

#[test]
fn an_empty_book_patch_keeps_unrelated_components() {
    let stack = parse_stack(r#"{id:"minecraft:enchanted_book",count:1,components:{"minecraft:stored_enchantments":{},"minecraft:custom_data":{keep:7}}}"#).unwrap().unwrap();
    let expected = horizon_core::nbt::parse_snbt(r#"{"minecraft:custom_data":{keep:7}}"#)
        .unwrap()
        .0;
    assert_eq!(encode_components(&stack), Some(expected));
}

#[test]
fn inline_trim_is_modeled_and_saved_without_raw_fallback() {
    let source = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:diamond_chestplate",count:1,components:{"minecraft:custom_data":{keep:284},"minecraft:trim":{material:{palette_id:"minecraft:gold",description:"Inline material"},pattern:{asset_id:"minecraft:coast",description:"Inline pattern",decal:0b}}}}"#).unwrap().0;
    let decoded = crate::item_nbt::item_from_nbt(&source).unwrap();
    let data = decoded.data().unwrap();
    assert!(
        data.trim.is_some(),
        "inline trim must be adopted into the actual model"
    );
    assert!(data.other("minecraft:trim").is_none(), "not a raw fallback");
    let mut fresh = ItemStack::new("minecraft:diamond_chestplate", 1);
    fresh.data_mut().trim = data.trim.clone();
    fresh.data_mut().set_other(
        "minecraft:custom_data",
        Some(Tag::compound([("keep", Tag::Int(284))])),
    );
    for stack in [&decoded, &fresh] {
        assert_eq!(
            components_tag(0, stack.data()),
            source.get("components").cloned()
        );
        assert_eq!(crate::item_nbt::item_to_nbt(stack), source);
    }
}

fn check_lodestone_saved_default(decoded: bool) {
    const TRACKER: &str = "minecraft:lodestone_tracker";
    const CUSTOM: &str = "minecraft:custom_data";
    let target = Tag::compound([
        ("dimension", Tag::String("minecraft:overworld".into())),
        ("pos", Tag::IntArray(vec![12, 200, 12])),
    ]);
    let custom = Tag::compound([("keep", Tag::Int(17))]);
    assert_eq!(
        encode_components(&ItemStack::new("minecraft:compass", 1)),
        None
    );
    let mut only_custom = ItemStack::new("minecraft:compass", 1);
    only_custom
        .data_mut()
        .set_other(CUSTOM, Some(custom.clone()));
    assert_eq!(
        encode_components(&only_custom),
        Some(Tag::compound([(CUSTOM, custom.clone())]))
    );
    // The valid false and absent controls precede the old true-default failure.
    for (tracked, has_target) in [
        (Some(false), true),
        (None, true),
        (Some(true), true),
        (Some(true), false),
    ] {
        let mut fields = Vec::new();
        let mut expected_fields = Vec::new();
        if has_target {
            fields.push(("target", target.clone()));
            expected_fields.push(("target", target.clone()));
        }
        if let Some(value) = tracked {
            fields.push(("tracked", Tag::Byte(i8::from(value))));
            if !value {
                expected_fields.push(("tracked", Tag::Byte(0)));
            }
        }
        let source = Tag::compound(fields);
        let input = Tag::compound([(TRACKER, source.clone()), (CUSTOM, custom.clone())]);
        let expected = Tag::compound([
            (TRACKER, Tag::compound(expected_fields)),
            (CUSTOM, custom.clone()),
        ]);
        let stack = if decoded {
            let (damage, extra) = decode_components(Some(&input));
            ItemStack {
                damage,
                extra,
                ..ItemStack::new("minecraft:compass", 1)
            }
        } else {
            let mut fresh = ItemStack::new("minecraft:compass", 1);
            assert!(fresh.extra.is_none());
            fresh.data_mut().set_other(TRACKER, Some(source.clone()));
            fresh.data_mut().set_other(CUSTOM, Some(custom.clone()));
            fresh
        };
        {
            assert_eq!(stack.data().unwrap().other(TRACKER), Some(&source));
            assert_eq!(encode_components(&stack), Some(expected.clone()));
            assert_eq!(components_tag(0, stack.data()), Some(input.clone()));
            let saved = crate::item_nbt::item_to_nbt(&stack);
            assert_eq!(saved.get("components"), Some(&expected));
            assert_eq!(
                saved.get("id"),
                Some(&Tag::String("minecraft:compass".into()))
            );
            assert_eq!(saved.get("count"), Some(&Tag::Int(1)));
            assert_eq!(stack.data().unwrap().other(TRACKER), Some(&source));
        }
    }
    let mut targetless = ItemStack::new("minecraft:compass", 1);
    targetless
        .data_mut()
        .set_other(TRACKER, Some(Tag::compound([("tracked", Tag::Byte(1))])));
    assert_eq!(
        encode_components(&targetless),
        Some(Tag::compound([(
            TRACKER,
            Tag::Compound(Default::default())
        )]))
    );
}

#[test]
fn lodestone_tracker_saved_default_decoded() {
    check_lodestone_saved_default(true);
}

#[test]
fn lodestone_tracker_saved_default_fresh_model() {
    check_lodestone_saved_default(false);
}

#[test]
fn numeric_damage_decodes_and_saves_as_a_modelled_int() {
    let keep = Tag::compound([("keep", Tag::Int(87))]);
    for (raw, expected) in [
        (None, 0),
        (Some(Tag::Byte(1)), 1),
        (Some(Tag::Short(1)), 1),
        (Some(Tag::Int(1)), 1),
        (Some(Tag::Long(4_294_967_297)), 1),
        (Some(Tag::Float(1.5_f32.to_bits())), 1),
        (Some(Tag::Double(2.75_f64.to_bits())), 2),
        (Some(Tag::Float((-0.5_f32).to_bits())), 0),
        (
            Some(Tag::Float(2_147_483_648_f32.to_bits())),
            i32::MAX as u32,
        ),
        (Some(Tag::Double(1.0e20_f64.to_bits())), i32::MAX as u32),
    ] {
        let mut entries = vec![("minecraft:custom_data", keep.clone())];
        if let Some(raw) = &raw {
            entries.push(("minecraft:damage", raw.clone()));
        }
        let (damage, extra) = decode_components(Some(&Tag::compound(entries)));
        let loaded = ItemStack {
            damage,
            extra,
            ..ItemStack::new("minecraft:diamond_pickaxe", 1)
        };
        assert_eq!(loaded.damage, expected, "{raw:?}");
        assert!(loaded.wire_patch().is_none());
        assert!(loaded.data().unwrap().other("minecraft:damage").is_none());
        let saved = crate::item_nbt::item_to_nbt(&loaded);
        assert_eq!(
            saved
                .get("components")
                .and_then(|c| c.get("minecraft:damage")),
            raw.is_some().then_some(&Tag::Int(expected as i32)),
            "{raw:?}"
        );
        assert_eq!(
            saved
                .get("components")
                .unwrap()
                .get("minecraft:custom_data"),
            Some(&keep)
        );
        // No retained source or wire patch: only modelled damage is saved.
        let mut fresh = ItemStack::new("minecraft:diamond_pickaxe", 1);
        fresh.damage = expected;
        fresh
            .data_mut()
            .set_other("minecraft:custom_data", Some(keep.clone()));
        fresh.data_mut().damage_set = expected == 0 && raw.is_some();
        assert_eq!(crate::item_nbt::item_to_nbt(&fresh), saved);
    }
}

#[test]
fn potion_custom_effect_icons_save_the_codec_default() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    for (flags, icon) in [
        ("", 1),
        (",show_icon:0b", 0),
        (",show_icon:1b", 1),
        (",show_particles:0b", 0),
        (",show_particles:0b,show_icon:0b", 0),
        (",show_particles:0b,show_icon:1b,ambient:1b", 1),
    ] {
        let contents = |amplifier: &str, suffix: &str| {
            format!(
                r#"{{potion:"minecraft:water",custom_color:123456,custom_effects:[{{id:"minecraft:speed",duration:100,amplifier:{amplifier}{suffix}}}]}}"#
            )
        };
        let input = parse(&format!(
            r#"{{"minecraft:potion_contents":{},"minecraft:custom_data":{{keep:7}}}}"#,
            contents("2", flags)
        ));
        // The saved amplifier is the codec's unsigned byte, not the
        // spelling it was decoded from.
        let expected = parse(&format!(
            r#"{{"minecraft:potion_contents":{},"minecraft:custom_data":{{keep:7}}}}"#,
            contents("2b", &format!("{flags},show_icon:{icon}b"))
        ));
        let (damage, extra) = decode_components(Some(&input));
        let decoded = ItemStack {
            damage,
            extra,
            ..ItemStack::new("minecraft:potion", 1)
        };
        assert_eq!(
            encode_components(&decoded),
            Some(expected.clone()),
            "decoded {flags}"
        );
        // Build a model directly, without decoded input or a retained raw patch.
        let mut fresh = ItemStack::new("minecraft:potion", 1);
        fresh.data_mut().potion = Some(Arc::from("minecraft:water"));
        let potion = input.get("minecraft:potion_contents").unwrap();
        for name in ["custom_color", "custom_effects"] {
            fresh
                .data_mut()
                .potion_extra
                .push((name.into(), potion.get(name).unwrap().clone()));
        }
        fresh.data_mut().set_other(
            "minecraft:custom_data",
            input.get("minecraft:custom_data").cloned(),
        );
        assert_eq!(encode_components(&fresh), Some(expected), "modeled {flags}");
    }
    assert!(encode_components(&ItemStack::new("minecraft:potion", 1)).is_none());
    let mut base = ItemStack::new("minecraft:potion", 1);
    base.data_mut().potion = Some(Arc::from("minecraft:water"));
    assert_eq!(
        encode_components(&base),
        Some(parse(
            r#"{"minecraft:potion_contents":{potion:"minecraft:water"}}"#
        ))
    );
}

#[test]
fn map_decoration_types_round_trip_with_default_namespaces() {
    let parse = |text| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let source = parse(
        r#"{"minecraft:map_decorations":{a:{type:"minecraft:mansion",x:10.5d,z:-20.0d,rotation:90.0f},"a+b":{type:"red_x",x:-1.25d,z:2.75d,rotation:-45.5f}},"minecraft:custom_data":{keep:7}}"#,
    );
    let expected = parse(
        r#"{"minecraft:map_decorations":{a:{type:"minecraft:mansion",x:10.5d,z:-20.0d,rotation:90.0f},"a+b":{type:"minecraft:red_x",x:-1.25d,z:2.75d,rotation:-45.5f}},"minecraft:custom_data":{keep:7}}"#,
    );
    let leading = parse(
        r#"{"minecraft:map_decorations":{a:{type:":mansion",x:10.5d,z:-20.0d,rotation:90.0f},"a+b":{type:":red_x",x:-1.25d,z:2.75d,rotation:-45.5f}},"minecraft:custom_data":{keep:7}}"#,
    );
    assert!(decode_components(None).1.is_none());
    for input in [&source, &expected, &leading] {
        let (damage, extra) = decode_components(Some(input));
        assert_eq!(
            extra.as_ref().unwrap().other("minecraft:map_decorations"),
            expected.get("minecraft:map_decorations")
        );
        let loaded = ItemStack {
            damage,
            extra,
            ..ItemStack::new("minecraft:filled_map", 1)
        };
        assert_eq!(encode_components(&loaded), Some(expected.clone()));
        // A fresh model has no original NBT or retained component source.
        let mut fresh = ItemStack::new("minecraft:filled_map", 1);
        assert!(fresh.extra.is_none());
        for id in ["minecraft:map_decorations", "minecraft:custom_data"] {
            fresh.data_mut().set_other(id, input.get(id).cloned());
        }
        assert_eq!(encode_components(&fresh), Some(expected.clone()));
        assert!(fresh.data().unwrap().map_id.is_none());
    }
}

#[test]
fn empty_map_decoration_patch_uses_filled_map_prototype() {
    let parse = |text| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let empty = parse(r#"{"minecraft:map_decorations":{}}"#);
    assert!(decode_components(None).1.is_none());
    assert!(encode_components(&ItemStack::new("minecraft:filled_map", 1)).is_none());
    let mut fresh = ItemStack::new("minecraft:filled_map", 1);
    fresh
        .data_mut()
        .other
        .push(("minecraft:map_decorations".into(), parse("{}")));
    // The value codec has no item prototype; only the saved patch elides it.
    assert_eq!(components_tag(0, fresh.data()), Some(empty.clone()));
    assert!(encode_components(&fresh).is_none());
    let (damage, extra) = decode_components(Some(&empty));
    let loaded = ItemStack {
        damage,
        extra,
        ..ItemStack::new("minecraft:filled_map", 1)
    };
    let saved = crate::item_nbt::item_to_nbt(&loaded);
    assert_eq!(saved, parse(r#"{id:"minecraft:filled_map",count:1}"#));
    let back = crate::item_nbt::item_from_nbt(&saved).unwrap();
    assert!(encode_components(&back).is_none());
    let keep = parse(r#"{"minecraft:map_decorations":{},"minecraft:custom_data":{keep:7}}"#);
    let (damage, extra) = decode_components(Some(&keep));
    let stack = ItemStack {
        damage,
        extra,
        ..ItemStack::new("minecraft:filled_map", 1)
    };
    assert_eq!(
        encode_components(&stack),
        Some(parse(r#"{"minecraft:custom_data":{keep:7}}"#))
    );
}

#[test]
fn nondefault_map_decoration_patches_round_trip() {
    let parse = |text| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let nonempty = parse(
        r#"{"minecraft:map_decorations":{"a+b":{type:"minecraft:red_x",x:-1.25d,z:2.75d,rotation:-45.5f}},"minecraft:custom_data":{keep:7}}"#,
    );
    let removed = parse(r#"{"!minecraft:map_decorations":{},"minecraft:custom_data":{keep:7}}"#);
    let empty = parse(r#"{"minecraft:map_decorations":{}}"#);
    for (item, components) in [
        ("minecraft:filled_map", &nonempty),
        ("minecraft:stone", &nonempty),
        ("minecraft:filled_map", &removed),
        ("minecraft:stone", &empty),
        ("minecraft:map", &empty),
    ] {
        let (damage, extra) = decode_components(Some(components));
        let stack = ItemStack {
            damage,
            extra,
            ..ItemStack::new(item, 1)
        };
        assert_eq!(
            encode_components(&stack),
            Some(components.clone()),
            "{item}"
        );
        let back = crate::item_nbt::item_from_nbt(&crate::item_nbt::item_to_nbt(&stack)).unwrap();
        assert_eq!(encode_components(&back), Some(components.clone()), "{item}");
    }
}

fn check_hive_saved_patch(decoded: bool) {
    let parse = |text| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let zero = parse(r#"{"minecraft:block_state":{honey_level:"0"}}"#);
    let keep =
        parse(r#"{"minecraft:block_state":{honey_level:"0"},"minecraft:custom_data":{keep:34}}"#);
    let custom = parse(r#"{"minecraft:custom_data":{keep:34}}"#);
    let one = parse(r#"{"minecraft:block_state":{honey_level:"1"}}"#);
    let empty = parse(r#"{"minecraft:block_state":{}}"#);
    let extra = parse(r#"{"minecraft:block_state":{honey_level:"0",facing:"south"}}"#);
    let removed = parse(r#"{"!minecraft:block_state":{},"minecraft:custom_data":{keep:34}}"#);
    for item in ["minecraft:beehive", "minecraft:bee_nest", "minecraft:stone"] {
        assert!(encode_components(&ItemStack::new(item, 1)).is_none());
        for source in [&zero, &keep, &one, &empty, &extra, &removed] {
            let mut stack = ItemStack::new(item, 1);
            if decoded {
                (stack.damage, stack.extra) = decode_components(Some(source));
            } else {
                // A fresh model, without retained source NBT.
                assert!(stack.extra.is_none());
                let Tag::Compound(entries) = source else {
                    unreachable!()
                };
                for (id, value) in entries {
                    stack
                        .data_mut()
                        .set_other(&id.to_string_lossy(), Some(value.clone()));
                }
            }
            let before = stack.data().cloned();
            assert_eq!(
                components_tag(stack.damage, stack.data()),
                Some(source.clone())
            );
            let saved = encode_components(&stack);
            // Saved patch canonicalization must not change live/unsaved values.
            assert_eq!(stack.data(), before.as_ref());
            assert_eq!(
                components_tag(stack.damage, stack.data()),
                Some(source.clone())
            );
            let expected = if item != "minecraft:stone" && source == &zero {
                None
            } else if item != "minecraft:stone" && source == &keep {
                Some(custom.clone())
            } else {
                Some(source.clone())
            };
            assert_eq!(saved, expected, "{item}, decoded={decoded}, {source:?}");
            let tag = crate::item_nbt::item_to_nbt(&stack);
            assert_eq!(tag.get("components"), expected.as_ref());
            let back = crate::item_nbt::item_from_nbt(&tag).unwrap();
            assert_eq!(encode_components(&back), expected);
        }
    }
}

fn check_max_stack_saved_prototype(decoded: bool) {
    use crate::items::Items;
    use horizon_world::loot::PackOverlay;
    let root =
        std::env::temp_dir().join(format!("h088-prototypes-{}-{decoded}", std::process::id()));
    std::fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    std::fs::write(root.join("items.json"), r#"{"minecraft:iron_helmet":{"minecraft:max_stack_size":1},"minecraft:stone":{"minecraft:max_stack_size":64},"minecraft:ender_pearl":{"minecraft:max_stack_size":16},"audit:changed":{"minecraft:max_stack_size":7},"audit:missing":{}}"#).unwrap();
    let items = Items::catalog(
        &root,
        &PackOverlay::NONE,
        &horizon_world::item_defaults::read(&root).unwrap(),
    )
    .unwrap();
    let parse = |text| horizon_core::nbt::parse_snbt(text).unwrap().0;
    for (id, prototype, has_default) in [
        ("minecraft:iron_helmet", 1, true),
        ("minecraft:stone", 64, true),
        ("minecraft:ender_pearl", 16, true),
        ("audit:changed", 7, true),
        ("audit:missing", 64, false),
        ("audit:unknown", 7, false),
    ] {
        assert!(encode_components_with_items(&ItemStack::new(id, 1), &items).is_none());
        for (key, value) in [
            ("minecraft:max_stack_size", Tag::Int(prototype)),
            ("minecraft:max_stack_size", Tag::Int(3)),
            ("!minecraft:max_stack_size", parse("{}")),
        ] {
            let input = Tag::compound([
                (key, value.clone()),
                ("minecraft:custom_data", parse("{keep:88}")),
            ]);
            let mut stack = ItemStack::new(id, 1);
            if decoded {
                (stack.damage, stack.extra) = decode_components(Some(&input));
            } else {
                assert!(stack.extra.is_none());
                stack.data_mut().set_other(key, Some(value.clone()));
                stack
                    .data_mut()
                    .set_other("minecraft:custom_data", Some(parse("{keep:88}")));
            }
            let before = stack.clone();
            assert_eq!(
                components_tag(stack.damage, stack.data()),
                Some(input.clone())
            );
            assert_eq!(
                encode_components(&stack),
                Some(input.clone()),
                "context-free API stays unchanged"
            );
            // A value equal to the prototype's drops, as does removing a
            // component the prototype lacks (`applyPatch`, here only
            // `audit:missing`, whose entry is empty); a value the
            // prototype does not give stays, as does anything of an item
            // with no prototype entry at all.
            let default =
                (key == "minecraft:max_stack_size" && value == Tag::Int(prototype) && has_default)
                    || (key.starts_with('!') && id == "audit:missing");
            let expected = if default {
                Some(parse(r#"{"minecraft:custom_data":{keep:88}}"#))
            } else {
                Some(input.clone())
            };
            assert_eq!(
                encode_components_with_items(&stack, &items),
                expected,
                "{id}, decoded={decoded}"
            );
            assert_eq!(
                crate::item_nbt::item_to_nbt_with_items(&stack, &items).get("components"),
                expected.as_ref()
            );
            assert_eq!(stack, before, "no live stack mutation");
            assert_eq!(components_tag(stack.damage, stack.data()), Some(input));
        }
        // Removing a sole default must also omit the empty components compound.
        let mut only = ItemStack::new(id, 1);
        only.data_mut()
            .set_other("minecraft:max_stack_size", Some(Tag::Int(prototype)));
        assert_eq!(
            encode_components_with_items(&only, &items).is_none(),
            has_default
        );
    }
    // Reload the same known item's prototype through the real catalog loader.
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:stone":{"minecraft:max_stack_size":7}}"#,
    )
    .unwrap();
    let changed = Items::catalog(
        &root,
        &PackOverlay::NONE,
        &horizon_world::item_defaults::read(&root).unwrap(),
    )
    .unwrap();
    assert_eq!(items.get("minecraft:stone").unwrap().max_stack, 64);
    assert_eq!(changed.get("minecraft:stone").unwrap().max_stack, 7);
    for size in [7, 64] {
        let mut stack = ItemStack::new("minecraft:stone", 1);
        stack
            .data_mut()
            .set_other("minecraft:max_stack_size", Some(Tag::Int(size)));
        assert_eq!(
            encode_components_with_items(&stack, &items).is_none(),
            size == 64
        );
        assert_eq!(
            encode_components_with_items(&stack, &changed).is_none(),
            size == 7
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn decoded_max_stack_saved_patch_uses_loaded_prototype() {
    check_max_stack_saved_prototype(true);
}
#[test]
fn modeled_max_stack_saved_patch_uses_loaded_prototype() {
    check_max_stack_saved_prototype(false);
}

/// A saved patch is the decoded values re-encoded by their codecs: a
/// float field spelled as a double saves as a float, an amplifier as a
/// byte, codec defaults (`dispensable`, a potion effect's ambient,
/// `seed`, empty pages) save nothing, a one-item holder set saves as
/// the bare reference and a remainder count of one saves nothing.
/// Identifier fields of `use_cooldown` and `container_loot` save namespaced.
#[test]
fn cooldown_group_and_loot_table_save_namespaced() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let got = canonical_component_value(
        "minecraft:use_cooldown",
        &parse(r#"{seconds:2.0f,cooldown_group:"group"}"#),
    );
    assert_eq!(
        got,
        parse(r#"{seconds:2.0f,cooldown_group:"minecraft:group"}"#)
    );
    let got = canonical_component_value(
        "minecraft:container_loot",
        &parse(r#"{loot_table:"chests/simple_dungeon"}"#),
    );
    assert_eq!(
        got,
        parse(r#"{loot_table:"minecraft:chests/simple_dungeon"}"#)
    );
}

#[test]
fn saved_components_take_their_codecs_tag_types() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let saved = |patch: &str| {
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:stone".into())),
            ("count", Tag::Int(1)),
            ("components", parse(patch)),
        ]);
        crate::item_nbt::item_from_nbt(&tag).unwrap()
    };
    let components = |stack: &ItemStack| {
        crate::item_nbt::item_to_nbt(stack)
            .get("components")
            .cloned()
    };
    assert_eq!(
        components(&saved(
            r#"{"minecraft:minimum_attack_charge":1.0d,"minecraft:potion_duration_scale":0.25d,"minecraft:use_cooldown":{seconds:0.5d}}"#
        )),
        Some(parse(
            r#"{"minecraft:minimum_attack_charge":1.0f,"minecraft:potion_duration_scale":0.25f,"minecraft:use_cooldown":{seconds:0.5f}}"#
        ))
    );
    assert_eq!(
        components(&saved(
            r#"{"minecraft:kinetic_weapon":{damage_multiplier:1.2d,delay_ticks:8,forward_movement:0.38d,dismount_conditions:{max_duration_ticks:50,min_speed:9.0d}}}"#
        )),
        Some(parse(
            r#"{"minecraft:kinetic_weapon":{damage_multiplier:1.2f,delay_ticks:8,forward_movement:0.38f,dismount_conditions:{max_duration_ticks:50,min_speed:9.0f}}}"#
        ))
    );
    assert_eq!(
        components(&saved(
            r#"{"minecraft:repairable":{items:["minecraft:stick"]},"minecraft:use_remainder":{id:"minecraft:bowl",count:1}}"#
        )),
        Some(parse(
            r#"{"minecraft:repairable":{items:"minecraft:stick"},"minecraft:use_remainder":{id:"minecraft:bowl"}}"#
        ))
    );
    // A nested template count above the default of one is kept.
    assert_eq!(
        components(&saved(
            r#"{"minecraft:use_remainder":{id:"minecraft:bowl",count:3}}"#
        )),
        Some(parse(
            r#"{"minecraft:use_remainder":{id:"minecraft:bowl",count:3}}"#
        ))
    );
    assert_eq!(
        components(&saved(
            r#"{"minecraft:weapon":{item_damage_per_attack:2,disable_blocking_for_seconds:5.0d},"minecraft:food":{nutrition:2,saturation:0.5d,can_always_eat:false},"minecraft:equippable":{slot:"head",dispensable:true}}"#
        )),
        Some(parse(
            r#"{"minecraft:weapon":{item_damage_per_attack:2,disable_blocking_for_seconds:5.0f},"minecraft:food":{nutrition:2,saturation:0.5f},"minecraft:equippable":{slot:"head"}}"#
        ))
    );
    assert_eq!(
        components(&saved(
            r#"{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",amplifier:1,duration:200,ambient:false,show_particles:true}]},"minecraft:container_loot":{loot_table:"minecraft:chests/simple_dungeon",seed:0},"minecraft:tooltip_display":{hide_tooltip:false,hidden_components:[]},"minecraft:writable_book_content":{pages:[]}}"#
        )),
        Some(parse(
            r#"{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",amplifier:1b,duration:200,show_icon:1b}]},"minecraft:container_loot":{loot_table:"minecraft:chests/simple_dungeon"},"minecraft:tooltip_display":{},"minecraft:writable_book_content":{}}"#
        ))
    );
    // An amplifier above 127 is the unsigned byte (200 saves as -56b).
    assert_eq!(
        components(&saved(
            r#"{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",amplifier:200,duration:40}]}}"#
        )),
        Some(parse(
            r#"{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",amplifier:-56b,duration:40,show_icon:1b}]}}"#
        ))
    );
}

/// Empty lists that are a codec's default save nothing (`death_effects`,
/// `custom_effects`, `custom_model_data`'s), a template's empty
/// components save nothing, and bare holder references (a mob effect
/// id, a potion id, a sound, a `#tag`) save namespaced.
#[test]
fn saved_components_omit_empty_default_lists_and_namespace_bare_ids() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let components = |patch: &str| {
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:stone".into())),
            ("count", Tag::Int(1)),
            ("components", parse(patch)),
        ]);
        let stack = crate::item_nbt::item_from_nbt(&tag).unwrap();
        crate::item_nbt::item_to_nbt(&stack)
            .get("components")
            .cloned()
    };
    assert_eq!(
        components(r#"{"minecraft:death_protection":{death_effects:[]}}"#),
        Some(parse(r#"{"minecraft:death_protection":{}}"#))
    );
    assert_eq!(
        components(
            r#"{"minecraft:potion_contents":{potion:"swiftness",custom_effects:[{id:"speed",duration:5}]}}"#
        ),
        Some(parse(
            r#"{"minecraft:potion_contents":{potion:"minecraft:swiftness",custom_effects:[{id:"minecraft:speed",duration:5,show_icon:1b}]}}"#
        ))
    );
    assert_eq!(
        components(r#"{"minecraft:potion_contents":{custom_effects:[]}}"#),
        Some(parse(r#"{"minecraft:potion_contents":{}}"#))
    );
    assert_eq!(
        components(r#"{"minecraft:use_remainder":{id:"bowl",components:{}}}"#),
        Some(parse(
            r#"{"minecraft:use_remainder":{id:"minecraft:bowl"}}"#
        ))
    );
    assert_eq!(
        components(r#"{"minecraft:kinetic_weapon":{sound:"entity.generic.eat"}}"#),
        Some(parse(
            r#"{"minecraft:kinetic_weapon":{sound:"minecraft:entity.generic.eat"}}"#
        ))
    );
    assert_eq!(
        components(r##"{"minecraft:repairable":{items:"#planks"}}"##),
        Some(parse(
            r##"{"minecraft:repairable":{items:"#minecraft:planks"}}"##
        ))
    );
    assert_eq!(
        components(r#"{"minecraft:custom_model_data":{floats:[],flags:[],strings:[],colors:[]}}"#),
        Some(parse(r#"{"minecraft:custom_model_data":{}}"#))
    );
    assert_eq!(
        components(r#"{"minecraft:custom_model_data":{floats:[],strings:["a"]}}"#),
        Some(parse(r#"{"minecraft:custom_model_data":{strings:["a"]}}"#))
    );
}

/// A saved applied effect's amplifier is an unsigned byte; reloading
/// it (consumable or death protection) keeps its magnitude, and a
/// mod's own consume-effect payload saves unchanged.
#[test]
fn saved_consume_effect_amplifiers_and_native_payloads_survive() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let stack = |patch: &str| {
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:stone".into())),
            ("count", Tag::Int(1)),
            ("components", parse(patch)),
        ]);
        crate::item_nbt::item_from_nbt(&tag).unwrap()
    };
    let applied = stack(
        r#"{"minecraft:consumable":{on_consume_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:speed",amplifier:2,duration:40}]}]},"minecraft:death_protection":{death_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:speed",amplifier:3,duration:40}]}]}}"#,
    );
    let saved = crate::item_nbt::item_to_nbt(&applied);
    assert_eq!(
        saved.get("components"),
        Some(&parse(
            r#"{"minecraft:consumable":{on_consume_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:speed",amplifier:2b,duration:40,show_icon:1b}]}]},"minecraft:death_protection":{death_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:speed",amplifier:3b,duration:40,show_icon:1b}]}]}}"#
        ))
    );
    let reloaded = crate::item_nbt::item_from_nbt(&saved).unwrap();
    let amplifier = |effect: &crate::items::ConsumeEffect| match effect {
        crate::items::ConsumeEffect::ApplyEffects { effects, .. } => effects[0].amplifier,
        _ => panic!("apply_effects"),
    };
    assert_eq!(amplifier(&reloaded.consumable(None).unwrap().effects[0]), 2);
    assert_eq!(amplifier(&reloaded.death_protection(None).unwrap()[0]), 3);
    let native = stack(
        r#"{"minecraft:consumable":{on_consume_effects:[{type:"example:custom",probability:1.0d,effects:["minecraft:speed"]}]}}"#,
    );
    assert_eq!(
        crate::item_nbt::item_to_nbt(&native).get("components"),
        Some(&parse(
            r#"{"minecraft:consumable":{on_consume_effects:[{type:"example:custom",probability:1.0d,effects:["minecraft:speed"]}]}}"#
        ))
    );
}

/// A live `components_tag` read of a nested template already carries the
/// codec's float (decode canonicalizes numeric tags).
#[test]
fn live_nested_templates_keep_live_spellings() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let tag = Tag::compound([
        ("id", Tag::String("minecraft:bundle".into())),
        ("count", Tag::Int(1)),
        (
            "components",
            parse(
                r#"{"minecraft:bundle_contents":[{id:"minecraft:stone",components:{"minecraft:use_cooldown":{seconds:0.5d}}}]}}"#,
            ),
        ),
    ]);
    let stack = crate::item_nbt::item_from_nbt(&tag).unwrap();
    assert_eq!(
        components_tag(stack.damage, stack.data()),
        Some(parse(
            r#"{"minecraft:bundle_contents":[{id:"minecraft:stone",components:{"minecraft:use_cooldown":{seconds:0.5f}}}]}}"#
        ))
    );
    assert_eq!(
        crate::item_nbt::item_to_nbt(&stack).get("components"),
        Some(&parse(
            r#"{"minecraft:bundle_contents":[{id:"minecraft:stone",components:{"minecraft:use_cooldown":{seconds:0.5f}}}]}}"#
        ))
    );
}

/// A byte `custom_color` and a float `show_particles` with no
/// `show_icon` save and reload to a stack that still matches.
#[test]
fn potion_colour_and_float_icon_match_after_save() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let tag = Tag::compound([
        ("id", Tag::String("minecraft:potion".into())),
        ("count", Tag::Int(1)),
        (
            "components",
            parse(
                r#"{"minecraft:potion_contents":{custom_color:1b,custom_effects:[{id:"minecraft:speed",show_particles:0.0f}]}}"#,
            ),
        ),
    ]);
    let stack = crate::item_nbt::item_from_nbt(&tag).unwrap();
    let saved = crate::item_nbt::item_to_nbt(&stack);
    let reloaded = crate::item_nbt::item_from_nbt(&saved).unwrap();
    assert!(stack.matches_saved(&reloaded));
}

/// Bare ids and sounds in a consumable's or death protection's typed
/// effects (`speed`, `entity.generic.eat`, a removed effect) save
/// namespaced; the planned stack still matches the reloaded one.
#[test]
fn consumable_and_death_bare_ids_match_after_save() {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let tag = Tag::compound([
        ("id", Tag::String("minecraft:stone".into())),
        ("count", Tag::Int(1)),
        (
            "components",
            parse(
                r#"{"minecraft:consumable":{sound:"entity.generic.eat",on_consume_effects:[{type:"minecraft:apply_effects",effects:[{id:"speed",duration:5}]},{type:"minecraft:play_sound",sound:"entity.generic.eat"},{type:"minecraft:remove_effects",effects:"haste"}]},"minecraft:death_protection":{death_effects:[{type:"minecraft:apply_effects",effects:[{id:"speed",amplifier:1,duration:5}]}]}}"#,
            ),
        ),
    ]);
    let stack = crate::item_nbt::item_from_nbt(&tag).unwrap();
    let saved = crate::item_nbt::item_to_nbt(&stack);
    assert_eq!(
        saved
            .get("components")
            .and_then(|components| components.get("minecraft:consumable"))
            .and_then(|consumable| consumable.get("sound")),
        Some(&Tag::String("minecraft:entity.generic.eat".into()))
    );
    let reloaded = crate::item_nbt::item_from_nbt(&saved).unwrap();
    assert!(stack.matches_saved(&reloaded));
}

/// An explicit `potion_duration_scale` equal to a pack prototype
/// (but not the vanilla lingering default) stays in the saved patch,
/// so a reloaded dropped stack keeps its scale.
#[test]
fn lingering_potion_scale_matching_a_pack_prototype_survives_save() {
    use crate::items::Items;
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let Tag::Compound(prototype) = parse(r#"{"minecraft:potion_duration_scale":0.5f}"#) else {
        panic!("prototype compound");
    };
    let mut items = Items::for_tests(Default::default());
    items.component_defaults = Arc::new(std::collections::HashMap::from([(
        "minecraft:lingering_potion".to_owned(),
        prototype,
    )]));
    let mut stack = ItemStack::new("minecraft:lingering_potion", 1);
    stack.data_mut().set_other(
        "minecraft:potion_duration_scale",
        Some(Tag::Float(0.5f32.to_bits())),
    );
    assert_eq!(
        encode_components_with_items(&stack, &items),
        Some(parse(r#"{"minecraft:potion_duration_scale":0.5f}"#))
    );
    let saved = crate::item_nbt::item_to_nbt_with_items(&stack, &items);
    let reloaded = crate::item_nbt::item_from_nbt(&saved).unwrap();
    assert_eq!(reloaded.potion_duration_scale(), 0.5);
}

/// A patch value equal to the item's prototype as the codec reads it
/// (doubles for the prototype's floats, spelled-out defaults) is no
/// part of the saved patch against that prototype, and cleaning a
/// stack the same way leaves nothing to save; a differing value stays.
#[test]
fn prototype_equal_values_leave_the_saved_patch_as_codecs_read() {
    use crate::items::Items;
    let prototype = horizon_core::json_nbt::json_to_compound(
        serde_json::json!({
            "minecraft:enchantable": {"value": 1},
            "minecraft:equippable": {"slot": "head"},
            "minecraft:attack_range": {"min_reach": 2.0, "max_reach": 4.5},
            "minecraft:attribute_modifiers": [
                {"type": "minecraft:attack_damage", "amount": 5.0, "id": "minecraft:base_attack_damage", "operation": "add_value", "slot": "mainhand"}
            ]
        })
        .as_object()
        .unwrap(),
    )
    .unwrap();
    let mut items = Items::for_tests(Default::default());
    items.component_defaults = Arc::new(std::collections::HashMap::from([(
        "minecraft:diamond_sword".to_owned(),
        prototype.clone(),
    )]));
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    let sword = |patch: &str| {
        crate::item_nbt::item_from_nbt(&Tag::compound([
            ("id", Tag::String("minecraft:diamond_sword".into())),
            ("count", Tag::Int(1)),
            ("components", parse(patch)),
        ]))
        .unwrap()
    };
    let equal = sword(
        r#"{"minecraft:enchantable":{value:1},"minecraft:equippable":{slot:"head",dispensable:true,swappable:true,damage_on_hurt:true},"minecraft:attack_range":{min_reach:2.0d,max_reach:4.5d},"minecraft:attribute_modifiers":[{type:"attack_damage",amount:5.0d,id:"base_attack_damage",operation:"add_value",slot:"mainhand"}]}"#,
    );
    assert_eq!(
        encode_components_with_items(&equal, &items),
        None,
        "every value is the prototype's as read"
    );
    let mut cleaned = equal.clone();
    assert!(clean_stack(&mut cleaned, &items.component_defaults));
    assert_eq!(encode_components(&cleaned), None);
    let changed = sword(
        r#"{"minecraft:equippable":{slot:"chest",dispensable:true},"minecraft:enchantable":{value:14}}"#,
    );
    assert_eq!(
        encode_components_with_items(&changed, &items),
        Some(parse(
            r#"{"minecraft:enchantable":{value:14},"minecraft:equippable":{slot:"chest"}}"#
        ))
    );
}
#[test]
fn decoded_hive_saved_patch_uses_whole_prototype() {
    check_hive_saved_patch(true);
}

#[test]
fn fresh_hive_saved_patch_uses_whole_prototype() {
    check_hive_saved_patch(false);
}

#[test]
fn an_absent_enchantments_component_is_not_enchantable() {
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    stack.data_mut().set_other(
        "!minecraft:enchantments",
        Some(horizon_core::nbt::Tag::compound(Vec::<(
            &str,
            horizon_core::nbt::Tag,
        )>::new())),
    );
    stack.enchant("minecraft:sharpness", 1);
    assert!(stack.enchantments().is_empty());
    let mut book = ItemStack::new("minecraft:enchanted_book", 1);
    book.data_mut().set_other(
        "!minecraft:stored_enchantments",
        Some(horizon_core::nbt::Tag::compound(Vec::<(
            &str,
            horizon_core::nbt::Tag,
        )>::new())),
    );
    book.enchant("minecraft:sharpness", 1);
    assert!(book.stored_enchantments().is_empty());
}

#[test]
fn components_round_trip() {
    let mut stack = ItemStack::new("minecraft:diamond_sword", 1);
    stack.damage = 12;
    stack.enchant("minecraft:sharpness", 3);
    stack.enchant("minecraft:unbreaking", 2);
    stack.data_mut().repair_cost = 3;
    stack.data_mut().custom_name = Some(Tag::String("Blade".into()));
    let tag = encode_components(&stack).expect("components");
    let (damage, extra) = decode_components(Some(&tag));
    assert_eq!(damage, 12);
    let back = ItemStack {
        damage,
        extra,
        ..ItemStack::new("minecraft:diamond_sword", 1)
    };
    assert_eq!(back.enchantment_level("minecraft:sharpness"), 3);
    assert_eq!(back.enchantment_level("minecraft:unbreaking"), 2);
    assert_eq!(back.repair_cost(), 3);
    assert_eq!(back.custom_name().as_deref(), Some("Blade"));
}

#[test]
fn enchantment_ids_without_a_namespace_are_minecraft_ones() {
    let levels = Tag::compound([
        ("knockback", Tag::Int(2)),
        ("minecraft:sharpness", Tag::Int(1)),
    ]);
    let components = Tag::compound([("minecraft:enchantments", levels)]);
    let (_, extra) = decode_components(Some(&components));
    let stack = ItemStack {
        extra,
        ..ItemStack::new("minecraft:wooden_sword", 1)
    };
    assert_eq!(stack.enchantment_level("minecraft:knockback"), 2);
    assert_eq!(stack.enchantment_level("minecraft:sharpness"), 1);
}

#[test]
fn invalid_enchantment_levels_leave_the_other_entries_intact() {
    for component in ["minecraft:enchantments", "minecraft:stored_enchantments"] {
        for level in [-1, 0, 256, i32::MAX] {
            let components = Tag::compound([
                ("minecraft:damage", Tag::Int(12)),
                (
                    component,
                    Tag::compound([("looting", Tag::Int(level)), ("sharpness", Tag::Int(3))]),
                ),
            ]);
            let (damage, extra) = decode_components(Some(&components));
            let data = extra.unwrap();
            let levels = if component == "minecraft:enchantments" {
                data.enchantments.clone()
            } else {
                data.stored_enchantments.clone()
            };
            assert_eq!(damage, 12);
            assert_eq!(levels, vec![(Arc::from("minecraft:sharpness"), 3)]);
        }
    }
}

#[test]
fn custom_name_reads_the_extra_spans() {
    let name = Tag::compound([
        (
            "extra",
            Tag::List(vec![
                Tag::compound([("text", Tag::String("Games ".into()))]),
                Tag::compound([("text", Tag::String("Right click".into()))]),
            ]),
        ),
        ("text", Tag::String("".into())),
    ]);
    let components = Tag::compound([("minecraft:custom_name", name)]);
    let (_, extra) = decode_components(Some(&components));
    assert_eq!(
        extra.and_then(|d| d.custom_name_plain()).as_deref(),
        Some("Games Right click")
    );
}

#[test]
fn plain_custom_name_is_saved_as_a_string() {
    // Component.tryCollapseToString: `{text:"Cool"}` is written "Cool";
    // a style or a sibling keeps the compound.
    let decode = |name: Tag| {
        let components = Tag::compound([("minecraft:custom_name", name)]);
        decode_components(Some(&components))
            .1
            .unwrap()
            .custom_name
            .clone()
    };
    let plain = Tag::compound([("text", Tag::String("Cool".into()))]);
    assert_eq!(decode(plain), Some(Tag::String("Cool".into())));
    let styled = Tag::compound([
        ("text", Tag::String("Cool".into())),
        ("color", Tag::String("red".into())),
    ]);
    assert_eq!(decode(styled.clone()), Some(styled));
    let mut data = StackData::default();
    data.set_other(
        "minecraft:custom_name",
        Some(Tag::compound([("text", Tag::String("Loot".into()))])),
    );
    assert_eq!(data.custom_name, Some(Tag::String("Loot".into())));
}

#[test]
fn rich_custom_name_is_the_single_saved_value_after_rename() {
    let name = Tag::compound([
        ("text", Tag::String("".into())),
        (
            "extra",
            Tag::List(vec![
                Tag::compound([
                    ("text", Tag::String("A".into())),
                    ("color", Tag::String("#ff0000".into())),
                ]),
                Tag::compound([
                    ("text", Tag::String("B".into())),
                    ("color", Tag::String("#0000ff".into())),
                ]),
            ]),
        ),
    ]);
    let components = Tag::compound([("minecraft:custom_name", name.clone())]);
    let (_, extra) = decode_components(Some(&components));
    let mut stack = ItemStack {
        extra,
        ..ItemStack::new("minecraft:stick", 1)
    };
    assert_eq!(stack.custom_name().as_deref(), Some("AB"));
    assert_eq!(encode_components(&stack), Some(components));
    stack
        .data_mut()
        .set_other("minecraft:custom_name", Some(Tag::String("Changed".into())));
    assert_eq!(stack.custom_name().as_deref(), Some("Changed"));
    assert_eq!(
        encode_components(&stack)
            .unwrap()
            .get("minecraft:custom_name"),
        Some(&Tag::String("Changed".into()))
    );
}

#[test]
fn loot_name_preserves_plain_and_styled_components() {
    let mut stack = ItemStack::new("minecraft:stone", 1);
    stack
        .data_mut()
        .set_loot_name("minecraft:custom_name", &serde_json::json!("Rock"));
    assert_eq!(
        encode_components(&stack)
            .unwrap()
            .get("minecraft:custom_name"),
        Some(&Tag::String("Rock".into()))
    );
    let styled = serde_json::json!({"text": "Rock", "color": "red"});
    stack
        .data_mut()
        .set_loot_name("minecraft:custom_name", &styled);
    assert_eq!(
        encode_components(&stack)
            .unwrap()
            .get("minecraft:custom_name"),
        Some(&horizon_client_core::scoreboard::json_to_tag(&styled))
    );
}

#[test]
fn loot_component_keeps_a_styled_custom_name() {
    let name = serde_json::json!({"text":"Prize","color":"#ff8800"});
    let mut stack = ItemStack::new("minecraft:stick", 1);
    stack.data_mut().set_loot_component(
        "minecraft:custom_name",
        &Some(horizon_core::json_nbt::json_to_tag(&name).unwrap()),
    );
    assert_eq!(stack.custom_name().as_deref(), Some("Prize"));
    let expected = horizon_client_core::scoreboard::json_to_tag(&name);
    assert_eq!(
        encode_components(&stack)
            .unwrap()
            .get("minecraft:custom_name"),
        Some(&expected)
    );
    stack
        .data_mut()
        .set_loot_component("minecraft:custom_name", &None);
    assert!(stack.custom_name().is_none());
}

/// A chest's `set_components` patch: a potion's contents land where
/// drinking and splashing read them, not only in its saved form, and the
/// components Horizon keeps as saved stay so.
#[test]
fn a_loot_component_horizon_models_lands_in_its_field() {
    use serde_json::json;
    let mut swift = ItemStack::new("minecraft:splash_potion", 1);
    swift.data_mut().set_loot_component(
        "minecraft:potion_contents",
        &Some(
            horizon_core::json_nbt::json_to_tag(&json!({"potion": "minecraft:swiftness"})).unwrap(),
        ),
    );
    assert_eq!(swift.potion(), Some("minecraft:swiftness"));
    let mut custom = ItemStack::new("minecraft:potion", 1);
    let data = custom.data_mut();
    data.set_loot_component(
        "minecraft:custom_data",
        &Some(horizon_core::json_nbt::json_to_tag(&json!({"page": 3})).unwrap()),
    );
    data.set_loot_component(
        "minecraft:damage",
        &Some(horizon_core::json_nbt::json_to_tag(&json!(5)).unwrap()),
    );
    let effects = json!({"custom_effects": [{"id": "minecraft:resistance", "amplifier": 1, "duration": 1800}]});
    data.set_loot_component(
        "minecraft:potion_contents",
        &Some(horizon_core::json_nbt::json_to_tag(&effects).unwrap()),
    );
    assert_eq!(
        custom.custom_potion_effects(),
        [("minecraft:resistance".to_owned(), 1800, 1)]
    );
    let data = custom.data().unwrap();
    assert!(data.other("minecraft:custom_data").is_some());
    assert!(
        data.other("minecraft:damage").is_some(),
        "a damage set before stays"
    );
    // Saved as the codec writes it: the patch's contents with the icon
    // flag, an unsigned-byte amplifier and an int duration.
    let saved = encode_components(&custom).unwrap();
    assert_eq!(
        saved.get("minecraft:potion_contents").unwrap(),
        &horizon_core::nbt::parse_snbt(
            r#"{"custom_effects":[{"id":"minecraft:resistance","amplifier":1b,"duration":1800,"show_icon":1b}]}"#
        )
        .unwrap()
        .0
    );
    // A null value takes the potion away again.
    swift
        .data_mut()
        .set_loot_component("minecraft:potion_contents", &None);
    assert_eq!(swift.potion(), None);
}

/// `MobEffectInstance.Details` stores `amplifier` as an unsigned byte:
/// a saved byte of -1 (255) or -56 (200) must not clamp to 0, matching
/// active-effect loading. Other numeric tags go through
/// `Number.byteValue` first, as the codec does.
#[test]
fn saved_custom_potion_amplifier_decodes_as_an_unsigned_byte() {
    let cases = [
        (None, 0),
        (Some(Tag::Byte(0)), 0),
        (Some(Tag::Byte(3)), 3),
        (Some(Tag::Byte(127)), 127),
        (Some(Tag::Byte(-128)), 128),
        (Some(Tag::Byte(-56)), 200),
        (Some(Tag::Byte(-1)), 255),
        (Some(Tag::Int(256)), 0),
        (Some(Tag::Int(-1)), 255),
        (Some(Tag::Long(9007199254740993)), 1),
        (Some(Tag::Float(1.75f32.to_bits())), 1),
        (Some(Tag::Double((-1.75f64).to_bits())), 255),
    ];
    for (value, expected) in cases {
        let mut effect = vec![
            ("id", Tag::String("minecraft:resistance".into())),
            ("duration", Tag::Int(1800)),
        ];
        if let Some(value) = value.clone() {
            effect.push(("amplifier", value));
        }
        let mut stack = ItemStack::new("minecraft:potion", 1);
        stack.data_mut().potion_extra.push((
            "custom_effects".into(),
            Tag::List(vec![Tag::compound(effect)]),
        ));
        assert_eq!(
            stack.custom_potion_effects(),
            [("minecraft:resistance".to_owned(), 1800, expected)],
            "{value:?}"
        );
    }
}

#[test]
fn written_book_pages_may_be_component_lists() {
    // A page as Hypixel sends it through ViaVersion: a list, not a compound.
    let page = Tag::List(vec![
        Tag::compound([("text", Tag::String("".into()))]),
        Tag::compound([("text", Tag::String("Please read ".into()))]),
        Tag::compound([("text", Tag::String("the rules".into()))]),
    ]);
    let book = Tag::compound([
        (
            "title",
            Tag::compound([("raw", Tag::String("Rules".into()))]),
        ),
        ("author", Tag::String("Server".into())),
        (
            "pages",
            Tag::List(vec![
                page,
                Tag::compound([("raw", Tag::String("Two".into()))]),
            ]),
        ),
    ]);
    let components = Tag::compound([("minecraft:written_book_content", book)]);
    let (_, extra) = decode_components(Some(&components));
    let pages = extra.and_then(|d| d.written.clone()).map(|w| w.pages);
    assert_eq!(
        pages,
        Some(vec!["Please read the rules".to_owned(), "Two".to_owned()])
    );
}

#[test]
fn banner_layers_and_shield_base_round_trip() {
    let mut stack = ItemStack::new("minecraft:shield", 1);
    stack.data_mut().base_color = Some(Arc::from("red"));
    stack.data_mut().banner_patterns = vec![
        crate::banner_layer::BannerLayer::new("minecraft:flower", "black"),
        crate::banner_layer::BannerLayer::new("minecraft:border", "white"),
    ];
    let tag = encode_components(&stack).expect("components");
    let (_, extra) = decode_components(Some(&tag));
    let extra = extra.expect("data");
    assert_eq!(extra.base_color.as_deref(), Some("red"));
    assert_eq!(extra.banner_patterns, stack.data().unwrap().banner_patterns);
}

#[test]
fn banner_pattern_patch_elides_only_the_prototype_value() {
    let key = "minecraft:banner_patterns";
    let empty = Tag::List(Vec::new());
    let patch = Tag::compound([(key, empty.clone())]);
    let (_, shield) = decode_components_for_item("minecraft:shield", Some(&patch));
    assert!(shield.is_none());
    for id in ["minecraft:stone", "example:white_banner"] {
        let mut stack = ItemStack::new(id, 1);
        (stack.damage, stack.extra) = decode_components_for_item(id, Some(&patch));
        assert_eq!(stack.data().unwrap().other(key), Some(&empty));
        assert_eq!(encode_components(&stack), Some(patch.clone()));
    }

    let mut banner = ItemStack::new("minecraft:white_banner", 1);
    banner.data_mut().set_other(key, Some(empty));
    assert!(encode_components(&banner).is_none());

    let removed = "!minecraft:banner_patterns";
    let patch = Tag::compound([(removed, Tag::Compound(Default::default()))]);
    (banner.damage, banner.extra) = decode_components_for_item(&banner.item, Some(&patch));
    assert_eq!(banner.data().unwrap().other(removed), patch.get(removed));
    assert_eq!(encode_components(&banner), Some(patch));
}

#[test]
fn ominous_items_round_trip() {
    let mut banner = ItemStack::new("minecraft:white_banner", 1);
    banner.data_mut().ominous_banner = true;
    let tag = encode_components(&banner).unwrap();
    assert!(tag.get("minecraft:banner_patterns").is_some());
    let (_, back) = decode_components(Some(&tag));
    let back = back.unwrap();
    assert!(back.ominous_banner);
    assert!(back.other("minecraft:tooltip_display").is_none());

    banner.data_mut().set_other(
        "minecraft:tooltip_display",
        Some(Tag::Compound(Default::default())),
    );
    let (_, custom_display) = decode_components(encode_components(&banner).as_ref());
    assert_eq!(
        custom_display.unwrap().other("minecraft:tooltip_display"),
        Some(&Tag::Compound(Default::default()))
    );
    let mut bottle = ItemStack::new("minecraft:ominous_bottle", 1);
    bottle.data_mut().ominous_amplifier = Some(3);
    let (_, back) = decode_components(encode_components(&bottle).as_ref());
    assert_eq!(back.unwrap().ominous_amplifier, Some(3));
}
#[test]
fn plain_stacks_have_no_components() {
    let stack = ItemStack::new("minecraft:stone", 64);
    assert!(encode_components(&stack).is_none());
    let mut named = stack.clone();
    named.data_mut();
    named.tidy();
    assert_eq!(named, stack);
}

#[test]
fn books_store_enchantments() {
    let mut book = ItemStack::new("minecraft:enchanted_book", 1);
    book.enchant("minecraft:mending", 1);
    assert!(book.enchantments().is_empty());
    assert_eq!(book.stored_enchantments().len(), 1);
    upgrade(
        &mut book.data_mut().stored_enchantments,
        "minecraft:mending",
        1,
    );
    assert_eq!(book.crafting_enchantments()[0].1, 1);
    let book = ItemStack::new("minecraft:book", 1).transmute("minecraft:enchanted_book", 1);
    assert!(book.extra.is_none());
}
#[test]
fn command_components_decode_fireworks() {
    let tag = command_components(
        "[fireworks={flight_duration:2,explosions:[{shape:large_ball,colors:[I;16711680],has_twinkle:true}]},damage=3]",
    )
    .unwrap();
    let (damage, data) = decode_components(Some(&tag));
    assert_eq!(damage, 3);
    let (flight, explosions) = data.unwrap().fireworks.clone().unwrap();
    assert_eq!(flight, 2);
    assert_eq!(
        explosions[0].shape,
        crate::firework::FireworkShape::LargeBall
    );
    assert_eq!(explosions[0].colors, vec![0xFF0000]);
    assert!(explosions[0].twinkle && !explosions[0].trail);
}

#[test]
fn command_components_rejects_bare_component_without_equals() {
    assert_eq!(
        command_components("[custom_data]"),
        Err("expected '='".to_string())
    );
    assert_eq!(
        command_components("[!tool,custom_data]"),
        Err("expected '='".to_string())
    );
}

#[test]
fn component_keys_with_a_leading_colon_use_the_default_namespace() {
    let tag = command_components("[:max_stack_size=1]").unwrap();
    assert_eq!(tag.get("minecraft:max_stack_size"), Some(&Tag::Int(1)));

    let tag = command_components(
        r#"[bundle_contents=[{id:"minecraft:end_stone",count:50,components:{":max_stack_size":1}}]]"#,
    )
    .unwrap();
    let (_, data) = decode_components(Some(&tag));
    assert_eq!(
        data.unwrap().bundle_contents[0].own_max_stack_size(),
        Some(1)
    );
}

#[test]
fn debug_stick_state_round_trips() {
    let mut stack = ItemStack::new("minecraft:debug_stick", 1);
    stack
        .data_mut()
        .set_debug_stick_property("minecraft:oak_stairs", "facing");
    stack
        .data_mut()
        .set_debug_stick_property("minecraft:oak_stairs", "half");
    stack
        .data_mut()
        .set_debug_stick_property("minecraft:stone", "axis");

    let tag = encode_components(&stack).expect("debug stick components");
    let (_, extra) = decode_components(Some(&tag));
    let data = extra.expect("debug stick state");
    assert_eq!(
        data.debug_stick_property("minecraft:oak_stairs").as_deref(),
        Some("half")
    );
    assert_eq!(
        data.debug_stick_property("minecraft:stone").as_deref(),
        Some("axis")
    );
    assert_eq!(data.debug_stick_property("minecraft:dirt"), None);
}

/// The modelled component IDs, as `decode_components` read them before the
/// single pass: one `BTreeMap` lookup per ID, whether or not the item
/// carries it.
fn baseline_decode_components(components: Option<&Tag>) -> (u32, Option<Arc<StackData>>) {
    let Some(c) = components else {
        return (0, None);
    };
    let damage =
        horizon_world::datafix::dynamic::as_int(c.get("minecraft:damage"), 0).max(0) as u32;
    let potion = match c.get("minecraft:potion_contents") {
        Some(Tag::String(s)) => Some(Arc::from(s.to_string_lossy().as_str())),
        Some(t) => t
            .get("potion")
            .and_then(string)
            .map(|s| Arc::from(s.as_str())),
        None => None,
    };
    let potion_extra = match c.get("minecraft:potion_contents") {
        Some(Tag::Compound(map)) => map
            .iter()
            .filter(|(k, _)| k.to_string_lossy() != "potion")
            .map(|(k, v)| (k.to_string_lossy(), v.clone()))
            .collect(),
        _ => Vec::new(),
    };
    let (writable_pages, writable_filtered) = c
        .get("minecraft:writable_book_content")
        .map_or_else(|| (Vec::new(), Vec::new()), writable_pages_from_tag);
    let mut data = StackData {
        damage_set: damage == 0 && c.get("minecraft:damage").is_some(),
        death_protection: c
            .get("minecraft:death_protection")
            .and_then(|raw| crate::items::parse_death_effects(&consume_effects_json(raw)).ok())
            .map(Arc::new),
        consumable: c
            .get("minecraft:consumable")
            .cloned()
            .and_then(ConsumableComponent::new),
        kinetic_weapon: c
            .get("minecraft:kinetic_weapon")
            .cloned()
            .map(crate::kinetic_weapon::KineticComponent::new),

        enchantments: read_levels(c.get("minecraft:enchantments")),
        stored_enchantments: read_levels(c.get("minecraft:stored_enchantments")),
        repair_cost: c
            .get("minecraft:repair_cost")
            .and_then(int)
            .unwrap_or(0)
            .max(0) as u32,
        explicit_zero_damage: damage == 0 && c.get("minecraft:damage").is_some(),
        custom_name: c
            .get("minecraft:custom_name")
            .filter(|tag| read_text(tag).is_some())
            .cloned()
            .map(collapsed_text),
        potion,
        potion_extra,
        map_id: c.get("minecraft:map_id").and_then(int).map(|v| v as i32),
        banner_patterns: crate::banner_layer::layers_from_nbt(c.get("minecraft:banner_patterns")),
        base_color: c
            .get("minecraft:base_color")
            .and_then(string)
            .map(|s| Arc::from(s.as_str())),
        writable_pages,
        writable_filtered,
        written: c
            .get("minecraft:written_book_content")
            .map(written_book_from_tag),
        fireworks: c.get("minecraft:fireworks").map(|f| {
            let flight = f
                .get("flight_duration")
                .and_then(int)
                .unwrap_or(0)
                .clamp(0, 255) as u8;
            let explosions = match f.get("explosions") {
                Some(Tag::List(list)) => list.iter().map(explosion_from).collect(),
                _ => Vec::new(),
            };
            (flight, explosions)
        }),
        firework_explosion: c.get("minecraft:firework_explosion").map(explosion_from),
        dyed_color: c
            .get("minecraft:dyed_color")
            .and_then(horizon_core::color::rgb_color_from_tag),
        pot_decorations: c
            .get("minecraft:pot_decorations")
            .map(|p| {
                let side = |name: &str| p.get(name).and_then(template_from);
                Box::new([side("back"), side("left"), side("right"), side("front")])
            })
            .filter(|sides| !all_bricks(sides)),
        bundle_contents: match c.get("minecraft:bundle_contents") {
            Some(Tag::List(list)) => list.iter().filter_map(template_from).collect(),
            _ => Vec::new(),
        },
        stew_effects: match c.get("minecraft:suspicious_stew_effects") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|e| {
                    Some((
                        Arc::from(e.get("id").and_then(string)?.as_str()),
                        e.get("duration").and_then(int).unwrap_or(160) as i32,
                    ))
                })
                .collect(),
            _ => Vec::new(),
        },
        map_post_processing: match c.get("minecraft:map_post_processing") {
            Some(Tag::String(s)) => Some(u8::from(s.to_string_lossy() != "lock")),
            Some(t) => int(t).map(|v| v.clamp(0, 1) as u8),
            None => None,
        },
        charged: match c.get("minecraft:charged_projectiles") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(crate::item_nbt::item_from_nbt)
                .collect(),
            _ => Vec::new(),
        },
        container: match c.get("minecraft:container") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|e| {
                    Some((
                        e.get("slot").and_then(int)?.clamp(0, 255) as u8,
                        template_from(e.get("item")?)?,
                    ))
                })
                .collect(),
            _ => Vec::new(),
        },
        ominous_banner: c
            .get("minecraft:item_name")
            .and_then(|n| n.get("translate"))
            .and_then(string)
            .as_deref()
            == Some("block.minecraft.ominous_banner")
            && matches!(
                c.get("minecraft:banner_patterns"),
                Some(Tag::List(layers)) if layers.len() == OMINOUS_LAYERS.len()),
        ominous_amplifier: c
            .get("minecraft:ominous_bottle_amplifier")
            .and_then(int)
            .map(|v| v.clamp(0, 4) as u8),
        trim: c.get("minecraft:trim").and_then(trim::from_nbt),
        bundle_selected: BundleSelected::default(),
        other: Vec::new(),
        wire: Wire::default(),
    };
    if let Tag::Compound(map) = c {
        for (k, v) in map {
            let key = k.to_string_lossy();
            let ominous_part = data.ominous_banner
                && (matches!(key.as_str(), "minecraft:item_name" | "minecraft:rarity")
                    || (key == "minecraft:tooltip_display" && v == &ominous_tooltip_display()));
            if key == "minecraft:stored_enchantments"
                && data.stored_enchantments.is_empty()
                && matches!(v, Tag::Compound(_))
            {
                data.other
                    .push((key, Tag::compound(Vec::<(&str, Tag)>::new())));
            } else if !MODELLED.contains(&key.as_str()) && !ominous_part {
                let value = canonical_other_component(&key, v);
                data.other.push((key, value));
            }
        }
        data.other.sort_by(|a, b| a.0.cmp(&b.0));
    }
    (damage, (!data.is_empty()).then(|| Arc::new(data)))
}
/// Components as saved: none, one kept ID, every modelled ID, and IDs the
/// model keeps in `other`, one of them with a non-ASCII unit.
fn component_cases() -> Vec<(&'static str, Tag)> {
    let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
    vec![
        ("not a compound", Tag::String("minecraft:damage".into())),
        ("empty", Tag::compound(Vec::<(&str, Tag)>::new())),
        (
            "one kept id",
            parse(r#"{"minecraft:custom_data":{fixture:"save batch"}}"#),
        ),
        (
            "every modelled id",
            parse(
                r#"{"minecraft:damage": 7,
                        "minecraft:potion_contents": {potion:"minecraft:water",custom_color:255,custom_effects:[{id:"minecraft:speed",duration:100,amplifier:1}]},
                        "minecraft:enchantments": {levels:{"minecraft:sharpness":3}},
                        "minecraft:stored_enchantments": {levels:{"minecraft:mending":1}},
                        "minecraft:repair_cost": 4,
                        "minecraft:custom_name": {text:"Blade",color:"red"},
                        "minecraft:map_id": 12,
                        "minecraft:banner_patterns": [{pattern:"minecraft:border",color:"blue"}],
                        "minecraft:base_color": "red",
                        "minecraft:writable_book_content": {pages:[{raw:"one"},{raw:"two",filtered:"2"}]},
                        "minecraft:written_book_content": {title:{raw:"T"},author:"A",generation:1,pages:[{raw:"p"}]},
                        "minecraft:fireworks": {flight_duration:2,explosions:[{shape:"large_ball",colors:[I;16711680],has_twinkle:true}]},
                        "minecraft:firework_explosion": {shape:"star",colors:[I;255]},
                        "minecraft:dyed_color": 16711680,
                        "minecraft:pot_decorations": {back:{id:"minecraft:brick"},front:{id:"minecraft:brick"}},
                        "minecraft:bundle_contents": [{id:"minecraft:stone",count:2}],
                        "minecraft:suspicious_stew_effects": [{id:"minecraft:poison",duration:100}],
                        "minecraft:map_post_processing": "lock",
                        "minecraft:charged_projectiles": [{id:"minecraft:arrow",count:1}],
                        "minecraft:container": [{slot:0,item:{id:"minecraft:stone",count:3}}],
                        "minecraft:ominous_bottle_amplifier": 2,
                        "minecraft:trim": {material:"minecraft:gold",pattern:"minecraft:coast"},
                        "minecraft:item_name": {translate:"block.minecraft.ominous_banner"},
                        "minecraft:rarity": "uncommon",
                        "minecraft:tooltip_display": {hide_tooltip:true}
                    }"#,
            ),
        ),
        (
            "unknown and non-ASCII ids",
            parse(
                r#"{"minecraft:custom_data":{keep:1},"minecraft:future_component":"x","minecraft:damage\u00e9":3}"#,
            ),
        ),
    ]
}
/// One pass over the compound decodes every shape the per-ID lookups did,
/// including IDs kept in `other` and keys that are not ASCII.
#[test]
fn one_pass_decode_matches_the_per_id_lookups() {
    for (name, tag) in component_cases() {
        assert_eq!(
            decode_components(Some(&tag)),
            baseline_decode_components(Some(&tag)),
            "{name}"
        );
    }
    assert_eq!(decode_components(None), baseline_decode_components(None));
}
/// `decode_components` against the per-ID lookups, over the cases above. 25
/// measured rounds alternate order and report the median microseconds per
/// call.
#[test]
#[ignore = "microbenchmark; run with --ignored --nocapture"]
fn benchmark_decode_components() {
    use std::{hint::black_box, time::Instant};
    for (name, tag) in component_cases() {
        let reps = 10_000;
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..25 {
            for optimized in [round % 2 == 0, round % 2 != 0] {
                let started = Instant::now();
                for _ in 0..reps {
                    if optimized {
                        black_box(decode_components(black_box(Some(&tag))));
                    } else {
                        black_box(baseline_decode_components(black_box(Some(&tag))));
                    }
                }
                if round > 0 {
                    times[usize::from(optimized)]
                        .push(started.elapsed().as_secs_f64() * 1e6 / f64::from(reps));
                }
            }
        }
        for t in &mut times {
            t.sort_by(f64::total_cmp);
        }
        let (base, new) = (times[0][times[0].len() / 2], times[1][times[1].len() / 2]);
        println!(
            "decode {name}: baseline {base:.3} us, new {new:.3} us, {:.2}x",
            base / new
        );
    }
}
