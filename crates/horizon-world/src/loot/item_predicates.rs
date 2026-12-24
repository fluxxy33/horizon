//! `ItemPredicate`'s component side for loot: the exact `components` map and the
//! partial `predicates`, read against the saved components of a stack or a block entity.
//!
//! The same semantics as `/execute if items` (`commands/item_predicate.rs`), which
//! needs the item tables of a higher crate.

use super::{
    LootData, LootStack, bounds_f, custom_data_matches, int_bounds, json_tag, loot_id,
    loot_stack_from_template, loot_stack_template, nbt_predicate_tag,
};
use horizon_core::nbt::{Compound, Tag};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Components whose item defaults a predicate reads.
const READ: [&str; 11] = [
    "minecraft:bundle_contents",
    "minecraft:container",
    "minecraft:damage",
    "minecraft:firework_explosion",
    "minecraft:fireworks",
    "minecraft:jukebox_playable",
    "minecraft:max_damage",
    "minecraft:potion_contents",
    "minecraft:stored_enchantments",
    "minecraft:trim",
    "minecraft:writable_book_content",
];

/// The item defaults the predicates read.
#[derive(Default)]
pub(super) struct Defaults {
    items: HashMap<String, Vec<(&'static str, Tag)>>,
    /// Every component some item carries by default.
    known: HashSet<String>,
}
impl Defaults {
    pub(super) fn add(&mut self, item: &str, components: &Value) {
        let Some(components) = components.as_object() else {
            return;
        };
        for id in components.keys() {
            if !self.known.contains(id) {
                self.known.insert(id.clone());
            }
        }
        let read: Vec<_> = READ
            .iter()
            .filter_map(|id| Some((*id, json_tag(components.get(*id)?)?)))
            .collect();
        if !read.is_empty() {
            self.items.insert(item.to_owned(), read);
        }
    }
}

/// What a stack holds for one component.
enum Held {
    Is(Tag),
    Absent,
    /// An item default this table does not keep.
    Unknown,
}

/// The number a tag holds, whatever its width.
fn number(tag: &Tag) -> Option<f64> {
    Some(match tag {
        Tag::Byte(v) => f64::from(*v),
        Tag::Short(v) => f64::from(*v),
        Tag::Int(v) => f64::from(*v),
        Tag::Long(v) => *v as f64,
        Tag::Float(v) => f64::from(f32::from_bits(*v)),
        Tag::Double(v) => f64::from_bits(*v),
        _ => return None,
    })
}
fn text(tag: &Tag) -> Option<String> {
    match tag {
        Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}
/// A `Filterable`'s raw value.
fn raw(tag: &Tag) -> &Tag {
    tag.get("raw").unwrap_or(tag)
}
fn list(tag: Option<&Tag>) -> &[Tag] {
    match tag {
        Some(Tag::List(items)) => items,
        _ => &[],
    }
}
/// Two component values, whatever width their numbers were saved with.
fn same_value(a: &Tag, b: &Tag) -> bool {
    match (a, b) {
        (Tag::Compound(a), Tag::Compound(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|w| same_value(v, w)))
        }
        (Tag::List(a), Tag::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(a, b))
        }
        _ => match (number(a), number(b)) {
            (Some(a), Some(b)) => a == b,
            _ => a == b,
        },
    }
}
/// `CollectionPredicate.test`: `contains`, `count` and `size`.
fn collection<T>(p: &Value, items: &[T], test: impl Fn(&Value, &T) -> bool) -> bool {
    let rows = |key: &str| p[key].as_array().into_iter().flatten();
    rows("contains").all(|want| items.iter().any(|item| test(want, item)))
        && rows("count").all(|row| {
            let found = items.iter().filter(|item| test(&row["test"], item)).count();
            int_bounds(&row["count"], found as i32)
        })
        && int_bounds(&p["size"], items.len() as i32)
}
/// A field a predicate may leave out, else equal to what `have` says.
fn flag(p: &Value, key: &str, have: &Tag) -> bool {
    p[key]
        .as_bool()
        .is_none_or(|want| want == have.get(key).and_then(number).is_some_and(|n| n != 0.0))
}
/// `FireworkExplosionPredicate`.
fn explosion(p: &Value, have: &Tag) -> bool {
    p["shape"]
        .as_str()
        .is_none_or(|want| have.get("shape").and_then(text).as_deref() == Some(want))
        && flag(p, "has_twinkle", have)
        && flag(p, "has_trail", have)
}

/// Reads predicates with the tables at hand.
pub(super) struct Reader<'a> {
    /// The item defaults; None where a block predicate runs without them.
    pub data: Option<&'a LootData>,
    /// The ids a `HolderSet` names in a registry.
    pub sets: &'a dyn Fn(&str, &Value) -> Vec<String>,
}
impl Reader<'_> {
    fn held(&self, item: Option<&str>, patch: &Compound, id: &str) -> Held {
        if patch.contains_key(&format!("!{id}").as_str().into()) {
            return Held::Absent;
        }
        if let Some(tag) = patch.get(&id.into()) {
            return Held::Is(tag.clone());
        }
        // A block entity has no item defaults.
        let Some(item) = item else {
            return Held::Absent;
        };
        let Some(data) = self.data else {
            return Held::Unknown;
        };
        let defaults = &data.predicate_defaults;
        if let Some((_, tag)) = defaults
            .items
            .get(item)
            .and_then(|read| read.iter().find(|(read, _)| *read == id))
        {
            return Held::Is(tag.clone());
        }
        match id {
            "minecraft:enchantments" => Held::Is(Tag::Compound(Compound::new())),
            "minecraft:lore" => Held::Is(Tag::List(Vec::new())),
            "minecraft:attribute_modifiers" => {
                let rows = data.default_modifiers.get(item);
                Held::Is(super::attribute_modifiers_tag(
                    &[],
                    true,
                    rows.map_or(&[][..], Vec::as_slice),
                ))
            }
            _ if defaults.known.contains(id) && !READ.contains(&id) => Held::Unknown,
            _ => Held::Absent,
        }
    }

    /// `ItemPredicate.test`.
    pub(super) fn item(&self, p: &Value, stack: &LootStack) -> bool {
        let items = &p["items"];
        let item_ok = match self.data {
            _ if items.is_null() => true,
            Some(data) => data.item_in(&stack.item, items),
            None => (self.sets)("item", items).contains(&stack.item),
        };
        if !item_ok || !int_bounds(&p["count"], stack.count) {
            return false;
        }
        let empty = |key: &str| p[key].as_object().is_none_or(serde_json::Map::is_empty);
        if empty("components") && empty("predicates") {
            return true;
        }
        let patch = match loot_stack_template(stack) {
            Tag::Compound(mut template) => match template.remove(&"components".into()) {
                Some(Tag::Compound(patch)) => patch,
                _ => Compound::new(),
            },
            _ => Compound::new(),
        };
        let held = |id: &str| self.held(Some(&stack.item), &patch, id);
        p["components"]
            .as_object()
            .into_iter()
            .flatten()
            .all(|(id, want)| {
                let id = loot_id(id);
                let want = if id == "minecraft:custom_data" {
                    nbt_predicate_tag(want)
                } else {
                    json_tag(want)
                };
                match (held(&id), want) {
                    (Held::Unknown, _) => true,
                    (Held::Is(have), Some(want)) => match id.as_str() {
                        // `CustomData.equals` compares the tags' types too.
                        "minecraft:custom_data" => have == want,
                        "minecraft:enchantments" | "minecraft:stored_enchantments" => {
                            same_value(have.get("levels").unwrap_or(&have), &want)
                        }
                        _ => same_value(&have, &want),
                    },
                    _ => false,
                }
            })
            && self.partial(&p["predicates"], &held, stack.map)
    }

    /// `DataComponentMatchers.partial` for a block entity's collected components.
    pub(super) fn block_entity(&self, p: &Value, components: &Compound) -> bool {
        self.partial(p, &|id| self.held(None, components, id), false)
    }

    /// Whether every partial predicate holds. `map`: an exploration map still to be
    /// found, which will have its `map_id`.
    fn partial(&self, p: &Value, held: &dyn Fn(&str) -> Held, map: bool) -> bool {
        p.as_object()
            .into_iter()
            .flatten()
            .all(|(id, p)| self.partial_match(&loot_id(id), p, held, map))
    }

    fn partial_match(&self, id: &str, p: &Value, held: &dyn Fn(&str) -> Held, map: bool) -> bool {
        let in_set = |registry: &str, set: &Value, id: Option<String>| {
            set.is_null()
                || id.is_some_and(|id| {
                    let id = loot_id(&id);
                    (self.sets)(registry, set)
                        .iter()
                        .any(|member| loot_id(member) == id)
                })
        };
        let have = match held(id) {
            Held::Is(have) => have,
            Held::Unknown => return true,
            // The one predicate a missing component can meet.
            Held::Absent if id == "minecraft:custom_data" => {
                return custom_data_matches(p, None);
            }
            Held::Absent => return id == "minecraft:map_id" && map,
        };
        match id {
            "minecraft:custom_data" => match &have {
                Tag::Compound(data) => custom_data_matches(p, Some(data)),
                _ => false,
            },
            // DamagePredicate: `durability` is what the item has left.
            "minecraft:damage" => {
                let max = match held("minecraft:max_damage") {
                    Held::Is(max) => number(&max).unwrap_or(0.0) as i32,
                    _ => 0,
                };
                let damage = number(&have).unwrap_or(0.0) as i32;
                int_bounds(&p["durability"], max - damage) && int_bounds(&p["damage"], damage)
            }
            "minecraft:enchantments" | "minecraft:stored_enchantments" => {
                let levels: Vec<(String, i32)> = match have.get("levels").unwrap_or(&have) {
                    Tag::Compound(levels) => levels
                        .iter()
                        .filter_map(|(id, level)| {
                            Some((loot_id(&id.to_string_lossy()), number(level)? as i32))
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                p.as_array().into_iter().flatten().all(|entry| {
                    levels.iter().any(|(id, level)| {
                        in_set("enchantment", &entry["enchantments"], Some(id.clone()))
                            && int_bounds(&entry["levels"], *level)
                    })
                })
            }
            // PotionsPredicate. A potion's own effects are not in this crate's
            // tables: `effects` sees the custom ones.
            "minecraft:potion_contents" => {
                in_set(
                    "potion",
                    &p["potions"],
                    have.get("potion").or(Some(&have)).and_then(text),
                ) && collection(
                    &p["effects"],
                    list(have.get("custom_effects")),
                    |want, e| {
                        let id = e.get("id").and_then(text).map(|id| loot_id(&id));
                        let int = |key: &str| e.get(key).and_then(number).unwrap_or(0.0) as i32;
                        let shown = |key: &str, default: bool| {
                            e.get(key).and_then(number).map_or(default, |n| n != 0.0)
                        };
                        want.as_object().is_some_and(|map| {
                            map.iter().any(|(effect, want)| {
                                Some(loot_id(effect)) == id
                                    && int_bounds(&want["amplifier"], int("amplifier") & 255)
                                    && int_bounds(&want["duration"], int("duration"))
                                    && want["ambient"]
                                        .as_bool()
                                        .is_none_or(|w| w == shown("ambient", false))
                                    && want["visible"]
                                        .as_bool()
                                        .is_none_or(|w| w == shown("show_particles", true))
                            })
                        })
                    },
                )
            }
            "minecraft:container" | "minecraft:bundle_contents" => {
                let items: Vec<LootStack> = list(Some(&have))
                    .iter()
                    .filter_map(|entry| {
                        loot_stack_from_template(entry.get("item").unwrap_or(entry))
                    })
                    .filter(|item| !item.is_empty())
                    .collect();
                collection(&p["items"], &items, |want, item| {
                    super::nesting::enter().is_some_and(|_level| self.item(want, item))
                })
            }
            "minecraft:firework_explosion" => explosion(p, &have),
            "minecraft:fireworks" => {
                let flight = have.get("flight_duration").and_then(number);
                collection(&p["explosions"], list(have.get("explosions")), explosion)
                    && int_bounds(&p["flight_duration"], flight.unwrap_or(0.0) as i32 & 255)
            }
            "minecraft:writable_book_content" => {
                collection(&p["pages"], list(have.get("pages")), |want, page| {
                    text(raw(page)).as_deref() == want.as_str()
                })
            }
            "minecraft:written_book_content" => {
                let said = |key: &str| {
                    p[key].as_str().is_none_or(|want| {
                        have.get(key).and_then(|have| text(raw(have))).as_deref() == Some(want)
                    })
                };
                let generation = have.get("generation").and_then(number).unwrap_or(0.0);
                said("author")
                    && said("title")
                    && int_bounds(&p["generation"], generation as i32)
                    && flag(p, "resolved", &have)
                    && collection(&p["pages"], list(have.get("pages")), |want, page| {
                        json_tag(want).is_some_and(|want| same_value(raw(page), &want))
                    })
            }
            "minecraft:attribute_modifiers" => {
                collection(&p["modifiers"], list(Some(&have)), |want, row| {
                    let field = |key: &str| row.get(key).and_then(text);
                    in_set("attribute", &want["attribute"], field("type"))
                        && want["id"].as_str().is_none_or(|id| {
                            field("id").map(|id| loot_id(&id)) == Some(loot_id(id))
                        })
                        && row
                            .get("amount")
                            .and_then(number)
                            .is_some_and(|amount| bounds_f(&want["amount"], amount))
                        && want["operation"]
                            .as_str()
                            .is_none_or(|op| field("operation").as_deref() == Some(op))
                        && want["slot"]
                            .as_str()
                            .is_none_or(|slot| field("slot").as_deref().unwrap_or("any") == slot)
                })
            }
            "minecraft:trim" => {
                let part = |key: &str| have.get(key).and_then(text);
                in_set("trim_material", &p["material"], part("material"))
                    && in_set("trim_pattern", &p["pattern"], part("pattern"))
            }
            "minecraft:jukebox_playable" => in_set(
                "jukebox_song",
                &p["song"],
                have.get("song").or(Some(&have)).and_then(text),
            ),
            "minecraft:villager/variant" => in_set("villager_type", p, text(&have)),
            // Any other component id asks only whether the stack has it.
            _ => p.is_object(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Whether `predicate` holds for `item` carrying `components`, in a world whose
    /// pickaxe has 100 durability and whose disc plays "cat".
    fn holds(item: &str, components: Value, predicate: Value) -> bool {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "loot-item-predicates-{}-{}",
            std::process::id(),
            CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let items = json!({
            "minecraft:diamond_pickaxe": {"minecraft:damage": 0, "minecraft:max_damage": 100},
            "minecraft:music_disc_cat": {"minecraft:jukebox_playable": "minecraft:cat"},
            "minecraft:stone": {"minecraft:rarity": "common"},
        });
        std::fs::write(root.join("items.json"), items.to_string()).unwrap();
        let defaults = crate::item_defaults::read(&root).unwrap();
        let data = LootData::load(&root, &super::super::PackOverlay::NONE, &defaults).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let mut stack = LootStack::new(item);
        for (id, value) in components.as_object().unwrap() {
            match value.as_i64() {
                Some(damage) if id == "minecraft:damage" => stack.damage = damage as i32,
                _ => stack.components.push((id.clone(), json_tag(value))),
            }
        }
        data.item_matches(&predicate, &stack)
    }

    /// Each partial predicate on a stack that meets it and on one that does not.
    #[test]
    fn a_partial_predicate_reads_its_component() {
        let bundled = json!({"minecraft:bundle_contents": [
            {"id": "minecraft:apple", "count": 3}, {"id": "minecraft:stone"}]});
        let boxed = json!({"minecraft:container": [
            {"slot": 4, "item": {"id": "minecraft:apple", "count": 3}}]});
        let rocket = json!({"minecraft:fireworks": {"flight_duration": 2, "explosions": [
            {"shape": "star", "has_trail": true}]}});
        let book = json!({"minecraft:written_book_content": {
            "title": {"raw": "Log"}, "author": "Alex", "generation": 1, "pages": ["one"]}});
        let notes = json!({"minecraft:writable_book_content": {"pages": [{"raw": "one"}]}});
        let fast = json!({"minecraft:attribute_modifiers": [{"type": "minecraft:movement_speed",
            "id": "test:fast", "amount": 0.5, "operation": "add_value", "slot": "feet"}]});
        let potion = json!({"minecraft:potion_contents": {"potion": "minecraft:swiftness",
            "custom_effects": [{"id": "minecraft:speed", "amplifier": 1, "duration": 200}]}});
        let trim = json!({"minecraft:trim": {
            "material": "minecraft:gold", "pattern": "minecraft:rib"}});
        let stored = json!({"minecraft:stored_enchantments": {"minecraft:mending": 1}});
        let one = |id: &str, p: Value| json!({"predicates": {id: p}});
        let cases = [
            (
                "diamond_pickaxe",
                json!({"minecraft:damage": 60}),
                "damage",
                json!({"durability": {"max": 40}}),
                json!({"durability": {"min": 41}}),
            ),
            (
                "bundle",
                bundled,
                "bundle_contents",
                json!({"items": {"contains": [{"items": "minecraft:apple", "count": 3}]}}),
                json!({"items": {"size": 1}}),
            ),
            (
                "chest",
                boxed,
                "container",
                json!({"items": {"count": [{"test": {"items": "minecraft:apple"}, "count": 1}]}}),
                json!({"items": {"contains": [{"items": "minecraft:stone"}]}}),
            ),
            (
                "firework_rocket",
                rocket,
                "fireworks",
                json!({"flight_duration": 2, "explosions": {"contains": [{"has_trail": true}]}}),
                json!({"explosions": {"contains": [{"shape": "burst"}]}}),
            ),
            (
                "written_book",
                book,
                "written_book_content",
                json!({"title": "Log", "author": "Alex", "pages": {"contains": ["one"]}}),
                json!({"generation": 0}),
            ),
            (
                "writable_book",
                notes,
                "writable_book_content",
                json!({"pages": {"contains": ["one"]}}),
                json!({"pages": {"contains": ["two"]}}),
            ),
            (
                "stone",
                fast,
                "attribute_modifiers",
                json!({"modifiers": {"contains": [
                    {"attribute": "minecraft:movement_speed", "amount": {"min": 0.4}}]}}),
                json!({"modifiers": {"contains": [{"slot": "head"}]}}),
            ),
            (
                "potion",
                potion,
                "potion_contents",
                json!({"potions": "minecraft:swiftness",
                    "effects": {"contains": [{"minecraft:speed": {"amplifier": 1}}]}}),
                json!({"potions": "minecraft:healing"}),
            ),
            (
                "iron_helmet",
                trim,
                "trim",
                json!({"material": "minecraft:gold"}),
                json!({"pattern": "minecraft:wild"}),
            ),
            (
                "enchanted_book",
                stored,
                "stored_enchantments",
                json!([{"enchantments": "minecraft:mending"}]),
                json!([{"levels": 2}]),
            ),
            (
                "music_disc_cat",
                json!({}),
                "jukebox_playable",
                json!({"song": "minecraft:cat"}),
                json!({"song": "minecraft:far"}),
            ),
            // Any other component: only whether the stack has it.
            (
                "stone",
                json!({"minecraft:custom_name": "x"}),
                "custom_name",
                json!({}),
                json!(1),
            ),
        ];
        for (item, components, id, meets, fails) in cases {
            let item = format!("minecraft:{item}");
            let id = format!("minecraft:{id}");
            assert!(
                holds(&item, components.clone(), one(&id, meets.clone())),
                "{id} {meets}"
            );
            assert!(
                !holds(&item, components, one(&id, fails.clone())),
                "{id} {fails}"
            );
            // Without the component nothing matches; these items have it by default.
            if ![
                "minecraft:damage",
                "minecraft:jukebox_playable",
                "minecraft:attribute_modifiers",
            ]
            .contains(&&*id)
            {
                assert!(
                    !holds("minecraft:stick", json!({}), one(&id, json!({}))),
                    "{id}"
                );
            }
        }
    }

    /// `components` compares whole values, numbers by value.
    #[test]
    fn an_exact_component_must_be_on_the_stack() {
        let wand = json!({"components": {"minecraft:custom_model_data": {"floats": [7]}}});
        let model = |n: f64| json!({"minecraft:custom_model_data": {"floats": [n]}});
        assert!(holds("minecraft:stick", model(7.0), wand.clone()));
        assert!(!holds("minecraft:stick", model(8.0), wand.clone()));
        assert!(!holds("minecraft:stick", json!({}), wand));
    }

    /// A block predicate's `predicates` read the block entity's components.
    #[test]
    fn a_block_predicate_reads_the_block_entitys_contents() {
        let place = super::super::LootPlace {
            block: Some(super::super::LootBlockState {
                name: "minecraft:barrel".into(),
                properties: Default::default(),
            }),
            block_entity_components: json_tag(&json!({"minecraft:container": [
                {"slot": 0, "item": {"id": "minecraft:apple", "count": 3}}]})),
            ..Default::default()
        };
        let holds = |item: &str| {
            let p = json!({"predicates": {"minecraft:container":
                {"items": {"contains": [{"items": [item]}]}}}});
            super::super::block_predicate_matches(&p, &place, &|_, set| {
                set.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| Some(id.as_str()?.to_owned()))
                    .collect()
            })
        };
        assert!(holds("minecraft:apple"));
        assert!(!holds("minecraft:stone"));
    }
}
