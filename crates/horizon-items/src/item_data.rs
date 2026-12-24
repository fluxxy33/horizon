//! Item stack components beyond count and damage: enchantments, stored
//! (book) enchantments, `repair_cost`, `custom_name`, `potion_contents` and
//! `trim`, with their NBT form in vanilla's `components` compound.
#[path = "item_data/brewing_fuel.rs"]
pub mod brewing_fuel;
#[path = "item_data/component_values.rs"]
pub mod component_values;
#[path = "item_data/cooking_fuel.rs"]
pub mod cooking_fuel;
#[path = "item_data/custom_model_data.rs"]
pub mod custom_model_data;
#[path = "item_data/default_names.rs"]
pub mod default_names;
#[path = "item_data/ingredient_components.rs"]
pub mod ingredient_components;
use crate::items::{ItemInfo, ItemStack};
use horizon_core::equipment_slot::EquipmentSlot;
use horizon_core::nbt::{JavaString, Tag};
use std::collections::{BTreeMap, BTreeSet};

/// One item attribute modifier, as `ItemAttributeModifiers.Entry` holds it.
#[derive(Clone, Debug, PartialEq)]
pub struct ModifierRow {
    /// The attribute's id (`type` in the component): `minecraft:armor`.
    pub attribute: String,
    /// The modifier's id.
    pub id: String,
    pub amount: f64,
    /// `add_value`, `add_multiplied_base` or `add_multiplied_total`.
    pub operation: String,
    /// The `EquipmentSlotGroup` it applies in: `mainhand`, `armor`, `any`...
    pub slot: String,
    /// Coverage of a mod's named slot group, carried in memory from the
    /// mod API so evaluators apply the modifier only in covered slots.
    /// `None` is unrestricted. Not part of the stored component: a row
    /// read back from a stack has `None`.
    pub coverage: Option<BTreeSet<EquipmentSlot>>,
}
impl ModifierRow {
    pub fn new(attribute: &str, id: &str, amount: f64, operation: &str, slot: &str) -> Self {
        Self {
            attribute: attribute.to_owned(),
            id: id.to_owned(),
            amount,
            operation: operation.to_owned(),
            slot: slot.to_owned(),
            coverage: None,
        }
    }
    /// This row with named-group `coverage`.
    pub fn with_coverage(mut self, coverage: Option<BTreeSet<EquipmentSlot>>) -> Self {
        self.coverage = coverage;
        self
    }
}

/// `ItemAttributeModifiers.CODEC`: the entries of an `attribute_modifiers`
/// list (`type`, `id`, `amount`, `operation`, `slot` defaulting to `any`).
/// An entry missing a field is skipped.
pub fn modifier_rows(tag: &Tag) -> Vec<ModifierRow> {
    use horizon_client_core::nbt_value::{float, text};
    let Tag::List(entries) = tag else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|e| {
            Some(ModifierRow {
                attribute: horizon_world::datafix::dynamic::namespaced(&text(e.get("type"))?),
                id: horizon_world::datafix::dynamic::namespaced(&text(e.get("id"))?),
                amount: float(e.get("amount"))?,
                operation: text(e.get("operation"))?,
                slot: text(e.get("slot")).unwrap_or_else(|| "any".to_owned()),
                coverage: None,
            })
        })
        .collect()
}
use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

/// Enchantment id and level, in insertion order (kept for saving and sending; stacks compare
/// them as a map, see [`same_levels`]).
pub type Levels = Vec<(Arc<str>, u32)>;

/// Whether `levels` names an id twice (say, saved as both `minecraft:sharpness` and
/// `sharpness`): the lookup reads the first entry, saving keeps the last.
fn repeats_an_id(levels: &Levels) -> bool {
    levels
        .iter()
        .enumerate()
        .any(|(i, (id, _))| levels[..i].iter().any(|(seen, _)| seen == id))
}

/// `ItemEnchantments.equals`: vanilla keeps the levels in a map, so two lists with the same
/// enchantments at the same levels are equal in any order. A list repeating an id has no single
/// map (the lookup and the saved form disagree), so it only equals the very same list.
fn same_levels(a: &Levels, b: &Levels) -> bool {
    if repeats_an_id(a) || repeats_an_id(b) {
        return a == b;
    }
    a.len() == b.len() && a.iter().all(|entry| b.contains(entry))
}

/// A writable page's filtered text in a filtered list: an empty or short
/// list (or a `None` entry) has none for that page.
fn writable_filtered_at(filtered: &[Option<String>], i: usize) -> Option<&str> {
    filtered.get(i).and_then(Option::as_deref)
}
/// `Filterable` equality for writable pages: the raw pages are compared by
/// the caller, and their filtered halves page by page, so two books whose
/// pages differ only in filtered text are not equal (vanilla's record
/// `Filterable` equality), while an empty filtered list equals an all-`None`
/// one of the same length.
fn same_writable_filtered(a: &[Option<String>], b: &[Option<String>], pages: usize) -> bool {
    (0..pages).all(|i| writable_filtered_at(a, i) == writable_filtered_at(b, i))
}
/// The stored form of a decoded filtered list: empty when no page has
/// filtered text, otherwise one entry per page.
fn normalized_writable_filtered(
    mut filtered: Vec<Option<String>>,
    pages: usize,
) -> Vec<Option<String>> {
    filtered.truncate(pages);
    if filtered.iter().all(Option::is_none) {
        return Vec::new();
    }
    filtered.resize_with(pages, || None);
    filtered
}
/// A hash agreeing with [`same_levels`]: in no particular order for a list of distinct ids,
/// as the list is for one repeating an id.
fn hash_levels<H: Hasher>(levels: &Levels, state: &mut H) {
    if repeats_an_id(levels) {
        levels.hash(state);
        return;
    }
    let mut sorted: Vec<_> = levels.iter().collect();
    sorted.sort_unstable();
    sorted.hash(state);
}
pub mod trim;
pub use trim::Trim;

/// A stack's modelled and preserved components. Start with `Default` (or
/// `ItemStack::data_mut`) and use the fields and setters; component storage may
/// gain private decoded data alongside its saved form.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct StackData {
    /// An explicit zero damage component overriding a damaged prototype.
    damage_set: bool,
    /// `minecraft:enchantments`.
    pub enchantments: Levels,
    /// `minecraft:stored_enchantments` (enchanted books).
    pub stored_enchantments: Levels,
    /// `minecraft:repair_cost` (anvil prior-work penalty).
    pub repair_cost: u32,
    /// An explicit `minecraft:damage` of zero. The damage is outside
    /// `StackData`, and a non-damageable item's prototype has no such
    /// component, so its presence is part of the stack's components.
    pub explicit_zero_damage: bool,
    /// The original `minecraft:custom_name` component; plain text is derived
    /// when gameplay needs it, so styled names have one source of truth.
    pub custom_name: Option<Tag>,
    /// Full kinetic component with its typed rendering timing, decoded together.
    kinetic_weapon: Option<crate::kinetic_weapon::KineticComponent>,
    /// Saved consumable and its typed runtime value, replaced together.
    consumable: Option<Arc<ConsumableComponent>>,
    death_protection: Option<Arc<Vec<crate::items::ConsumeEffect>>>,
    /// `minecraft:potion_contents.potion`.
    pub potion: Option<Arc<str>>,
    /// The rest of `minecraft:potion_contents` (`custom_color`, `custom_effects`,
    /// `custom_name`), kept as saved.
    pub potion_extra: Vec<(String, Tag)>,
    /// `minecraft:trim`: (material, pattern).
    pub trim: Option<Trim>,
    /// `minecraft:container` (shulker boxes): the non-empty slots.
    pub container: Vec<(u8, ItemStack)>,
    /// `minecraft:charged_projectiles` (a loaded crossbow).
    pub charged: Vec<ItemStack>,
    /// `minecraft:fireworks`: flight duration and explosions (None: the
    /// item's default).
    pub fireworks: Option<(u8, Vec<crate::firework::FireworkExplosion>)>,
    /// `minecraft:map_id` (filled maps).
    pub map_id: Option<i32>,
    /// `minecraft:writable_book_content` pages: each page's raw text (the
    /// `Filterable<String>` half a writable book shows when editing).
    pub writable_pages: Vec<String>,
    /// Each writable page's filtered text (`Filterable::filtered`), one per
    /// page, or empty when no page has one. Kept apart from the raw pages so
    /// a server's filtered wording survives a round trip, as in vanilla's
    /// `WritableBookContent(List<Filterable<String>>)`.
    writable_filtered: Vec<Option<String>>,
    /// `minecraft:written_book_content`.
    pub written: Option<WrittenBook>,
    /// `minecraft:banner_patterns` (banners and shields).
    pub banner_patterns: Vec<crate::banner_layer::BannerLayer>,
    /// `minecraft:base_color` (a shield's dye).
    pub base_color: Option<Arc<str>>,
    /// The raid captain's banner: `minecraft:banner_patterns` with the
    /// ominous layers, its item name, rarity and hidden tooltip.
    pub ominous_banner: bool,
    /// `minecraft:ominous_bottle_amplifier` (None: the item's default, 0).
    pub ominous_amplifier: Option<u8>,
    /// `minecraft:dyed_color` (leather armour, wolf armour, ... as RGB).
    pub dyed_color: Option<i32>,
    /// `minecraft:firework_explosion` (a firework star).
    pub firework_explosion: Option<crate::firework::FireworkExplosion>,
    /// `minecraft:pot_decorations`: back, left, right, front sherds.
    pub pot_decorations: Option<Box<[Option<ItemStack>; 4]>>,
    /// `minecraft:bundle_contents`.
    pub bundle_contents: Vec<ItemStack>,
    /// `BundleContents.selectedItem`: runtime only, never saved or sent.
    pub bundle_selected: BundleSelected,
    /// `minecraft:suspicious_stew_effects`: (effect id, duration).
    pub stew_effects: Vec<(Arc<str>, i32)>,
    /// `minecraft:map_post_processing`: 0 lock, 1 scale.
    pub map_post_processing: Option<u8>,
    /// Components Horizon does not model (lore, custom data, item name,
    /// max stack size...), kept as their saved values in key order.
    pub other: Vec<(String, Tag)>,
    /// What the server sent for this stack, for sending it back unchanged.
    pub wire: Wire,
}
/// Field by field, except that the enchantment lists compare as maps ([`same_levels`]).
impl PartialEq for StackData {
    fn eq(&self, rhs: &Self) -> bool {
        let Self {
            damage_set,
            enchantments,
            stored_enchantments,
            repair_cost,
            explicit_zero_damage,
            custom_name,
            kinetic_weapon,
            consumable,
            death_protection,
            potion,
            potion_extra,
            trim,
            container,
            charged,
            fireworks,
            map_id,
            writable_pages,
            writable_filtered,
            written,
            banner_patterns,
            base_color,
            ominous_banner,
            ominous_amplifier,
            dyed_color,
            firework_explosion,
            pot_decorations,
            bundle_contents,
            bundle_selected,
            stew_effects,
            map_post_processing,
            other,
            wire,
        } = self;
        same_levels(enchantments, &rhs.enchantments)
            && same_levels(stored_enchantments, &rhs.stored_enchantments)
            && *damage_set == rhs.damage_set
            && *repair_cost == rhs.repair_cost
            && *explicit_zero_damage == rhs.explicit_zero_damage
            && *custom_name == rhs.custom_name
            && *kinetic_weapon == rhs.kinetic_weapon
            && *consumable == rhs.consumable
            && *death_protection == rhs.death_protection
            && *potion == rhs.potion
            && *potion_extra == rhs.potion_extra
            && *trim == rhs.trim
            && *container == rhs.container
            && *charged == rhs.charged
            && *fireworks == rhs.fireworks
            && *map_id == rhs.map_id
            && *writable_pages == rhs.writable_pages
            && same_writable_filtered(
                writable_filtered,
                &rhs.writable_filtered,
                writable_pages.len(),
            )
            && *written == rhs.written
            && *banner_patterns == rhs.banner_patterns
            && *base_color == rhs.base_color
            && *ominous_banner == rhs.ominous_banner
            && *ominous_amplifier == rhs.ominous_amplifier
            && *dyed_color == rhs.dyed_color
            && *firework_explosion == rhs.firework_explosion
            && *pot_decorations == rhs.pot_decorations
            && *bundle_contents == rhs.bundle_contents
            && *bundle_selected == rhs.bundle_selected
            && *stew_effects == rhs.stew_effects
            && *map_post_processing == rhs.map_post_processing
            && *other == rhs.other
            && *wire == rhs.wire
    }
}
impl Hash for StackData {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let Self {
            damage_set,
            enchantments,
            stored_enchantments,
            repair_cost,
            explicit_zero_damage,
            custom_name,
            kinetic_weapon,
            consumable,
            death_protection: _,
            potion,
            potion_extra,
            trim,
            container,
            charged,
            fireworks,
            map_id,
            writable_pages,
            writable_filtered,
            written,
            banner_patterns,
            base_color,
            ominous_banner,
            ominous_amplifier,
            dyed_color,
            firework_explosion,
            pot_decorations,
            bundle_contents,
            bundle_selected: _,
            stew_effects,
            map_post_processing,
            other,
            wire: _,
        } = self;
        damage_set.hash(state);
        hash_levels(enchantments, state);
        hash_levels(stored_enchantments, state);
        repair_cost.hash(state);
        explicit_zero_damage.hash(state);
        custom_name.hash(state);
        kinetic_weapon
            .as_ref()
            .map(|component| component.raw())
            .hash(state);
        consumable
            .as_ref()
            .map(|component| &component.raw)
            .hash(state);
        potion.hash(state);
        potion_extra.hash(state);
        trim.hash(state);
        container.hash(state);
        charged.hash(state);
        fireworks.hash(state);
        map_id.hash(state);
        writable_pages.hash(state);
        // The filtered half, per page, so the hash agrees with the equality
        // above whatever form (empty, short, padded) the list is in.
        for i in 0..writable_pages.len() {
            writable_filtered
                .get(i)
                .and_then(Option::as_deref)
                .hash(state);
        }
        written.hash(state);
        banner_patterns.hash(state);
        base_color.hash(state);
        ominous_banner.hash(state);
        ominous_amplifier.hash(state);
        dyed_color.hash(state);
        firework_explosion.hash(state);
        pot_decorations.hash(state);
        bundle_contents.hash(state);
        stew_effects.hash(state);
        map_post_processing.hash(state);
        // Includes the saved death_protection component. The decoded cache
        // may contain floats and is only used by exact equality.
        other.hash(state);
    }
}

/// A saved consumable decoded once for use animation, countdown and completion.
#[derive(Clone, Debug, PartialEq)]
struct ConsumableComponent {
    raw: Tag,
    value: crate::items::ItemConsumable,
}
/// A saved consumable or death-protection component as JSON for
/// `parse_consumable`/`parse_death_effects`. A saved mob-effect amplifier
/// is the codec's unsigned byte, which `tag_to_json` would turn into a
/// JSON boolean and lose its magnitude, so applied effects' amplifiers
/// are rewritten to ints first; numeric flags keep the boolean path.
fn consume_effects_json(raw: &Tag) -> serde_json::Value {
    fn amplifier_as_int(effect: &mut Tag) {
        let Tag::Compound(map) = effect else {
            return;
        };
        if let Some(Tag::Byte(amp)) = map.get(&JavaString::from("amplifier")).cloned() {
            map.insert(
                JavaString::from("amplifier"),
                Tag::Int(i32::from(amp as u8)),
            );
        }
        if let Some(hidden) = map.get_mut(&JavaString::from("hidden_effect")) {
            amplifier_as_int(hidden);
        }
    }
    let mut raw = raw.clone();
    if let Tag::Compound(map) = &mut raw {
        for field in ["on_consume_effects", "death_effects"] {
            if let Some(Tag::List(effects)) = map.get_mut(&JavaString::from(field)) {
                for effect in effects.iter_mut() {
                    let applied = matches!(effect, Tag::Compound(entries)
                        if consume_effect_kind(entries).as_deref() == Some("minecraft:apply_effects"));
                    if applied
                        && let Tag::Compound(entries) = effect
                        && let Some(Tag::List(instances)) =
                            entries.get_mut(&JavaString::from("effects"))
                    {
                        instances.iter_mut().for_each(amplifier_as_int);
                    }
                }
            }
        }
    }
    horizon_client_core::scoreboard::tag_to_json(&raw)
}
impl ConsumableComponent {
    fn new(raw: Tag) -> Option<Arc<Self>> {
        let mut value = crate::items::parse_consumable(&consume_effects_json(&raw)).ok()?;
        value.seconds = raw
            .get("consume_seconds")
            .and_then(crate::properties::component_float)
            .unwrap_or(1.6);
        value.particles = raw
            .get("has_consume_particles")
            .and_then(component_bool)
            .unwrap_or(true);
        Some(Arc::new(Self { raw, value }))
    }
}
/// The component patch a server sent for a stack, as the creative slot packet
/// writes it, and the stack Horizon decoded from it, to tell whether anything
/// changed since. Like vanilla's `BundleContents.selectedItem` it is left out
/// when stacks are compared.
#[derive(Clone, Debug, Default)]
pub struct Wire(Option<Arc<(ItemStack, Arc<[u8]>)>>);
impl Wire {
    pub fn new(decoded: ItemStack, patch: Arc<[u8]>) -> Self {
        Self(Some(Arc::new((decoded, patch))))
    }
    /// The server's patch, whether or not the stack changed since.
    pub fn patch(&self) -> Option<&[u8]> {
        self.0.as_deref().map(|(_, patch)| &**patch)
    }
}
impl PartialEq for Wire {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
/// A bundle's selected item index (-1: none). Like vanilla's
/// `BundleContents.equals` it is left out when stacks are compared.
#[derive(Clone, Copy, Debug)]
pub struct BundleSelected(pub i32);
impl Default for BundleSelected {
    fn default() -> Self {
        Self(-1)
    }
}
impl PartialEq for BundleSelected {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
/// The components `components_tag` writes from modelled fields.
const MODELLED: &[&str] = &[
    "minecraft:banner_patterns",
    "minecraft:base_color",
    "minecraft:bundle_contents",
    "minecraft:charged_projectiles",
    "minecraft:container",
    "minecraft:consumable",
    "minecraft:custom_name",
    "minecraft:damage",
    "minecraft:dyed_color",
    "minecraft:enchantments",
    "minecraft:firework_explosion",
    "minecraft:fireworks",
    "minecraft:kinetic_weapon",
    "minecraft:map_id",
    "minecraft:map_post_processing",
    "minecraft:ominous_bottle_amplifier",
    "minecraft:pot_decorations",
    "minecraft:potion_contents",
    "minecraft:repair_cost",
    "minecraft:stored_enchantments",
    "minecraft:suspicious_stew_effects",
    "minecraft:trim",
    "minecraft:writable_book_content",
    "minecraft:written_book_content",
];
impl StackData {
    pub fn custom_name_plain(&self) -> Option<String> {
        self.custom_name.as_ref().and_then(read_text)
    }

    /// The saved kinetic component and its decoded rendering timing.
    pub fn kinetic_weapon(&self) -> Option<&crate::kinetic_weapon::KineticComponent> {
        self.kinetic_weapon.as_ref()
    }
    /// Each writable page's filtered text, one per page of
    /// [`Self::writable_pages`], or empty when no page has one.
    pub fn writable_filtered(&self) -> &[Option<String>] {
        &self.writable_filtered
    }
    /// Replace the writable pages with fresh, unfiltered ones: editing a
    /// book (or signing it away) sets new pages, so no filtered wording from
    /// the pages they replace survives (`ServerGamePacketListenerImpl`'s
    /// `updateBookContents`/`signBook` build new `Filterable` values).
    pub fn set_writable_pages(&mut self, pages: Vec<String>) {
        self.writable_pages = pages;
        self.writable_filtered = Vec::new();
    }
    /// Whether two stacks' writable pages carry the same filtered text.
    pub(crate) fn writable_filtered_matches(&self, other: &Self) -> bool {
        same_writable_filtered(
            &self.writable_filtered,
            &other.writable_filtered,
            self.writable_pages.len(),
        )
    }
    /// A preserved component's saved value.
    pub fn other(&self, id: &str) -> Option<&Tag> {
        if id == "minecraft:custom_name" {
            return self.custom_name.as_ref();
        }
        if id == "minecraft:kinetic_weapon" {
            return self.kinetic_weapon.as_ref().map(|k| k.raw());
        }
        if id == "minecraft:consumable" {
            return self.consumable.as_ref().map(|c| &c.raw);
        }
        self.other.iter().find(|(k, _)| k == id).map(|(_, v)| v)
    }
    /// Whether the stack's own data sets component `id`, read from the live fields: the same
    /// components `components_tag` saves, plus the transient ones it leaves out
    /// (`map_post_processing`), without encoding anything.
    pub fn sets_component(&self, id: &str) -> bool {
        if self.other.iter().any(|(key, _)| key == id) {
            return true;
        }
        match id {
            "minecraft:damage" => self.damage_set,
            "minecraft:enchantments" => !self.enchantments.is_empty(),
            "minecraft:stored_enchantments" => !self.stored_enchantments.is_empty(),
            "minecraft:repair_cost" => self.repair_cost > 0,
            "minecraft:custom_name" => self.custom_name.is_some(),
            "minecraft:potion_contents" => self.potion.is_some() || !self.potion_extra.is_empty(),
            "minecraft:trim" => self.trim.is_some(),
            "minecraft:map_id" => self.map_id.is_some(),
            "minecraft:banner_patterns" => self.ominous_banner || !self.banner_patterns.is_empty(),
            "minecraft:base_color" => self.base_color.is_some(),
            "minecraft:writable_book_content" => !self.writable_pages.is_empty(),
            "minecraft:written_book_content" => self.written.is_some(),
            "minecraft:fireworks" => self.fireworks.is_some(),
            "minecraft:firework_explosion" => self.firework_explosion.is_some(),
            "minecraft:dyed_color" => self.dyed_color.is_some(),
            "minecraft:pot_decorations" => self.pot_decorations.is_some(),
            "minecraft:bundle_contents" => !self.bundle_contents.is_empty(),
            "minecraft:suspicious_stew_effects" => !self.stew_effects.is_empty(),
            "minecraft:charged_projectiles" => !self.charged.is_empty(),
            "minecraft:ominous_bottle_amplifier" => self.ominous_amplifier.is_some(),
            "minecraft:container" => !self.container.is_empty(),
            "minecraft:map_post_processing" => self.map_post_processing.is_some(),
            // An ominous banner's implied components (`components_tag`).
            "minecraft:item_name" | "minecraft:rarity" | "minecraft:tooltip_display"
                if self.ominous_banner =>
            {
                true
            }
            _ => self.other(id).is_some(),
        }
    }
    /// `SetNameFunction.run`: retain a loot name as its original component.
    pub fn set_loot_name(&mut self, id: &str, text: &serde_json::Value) {
        let tag = horizon_client_core::scoreboard::json_to_tag(text);
        self.set_other(id, Some(tag));
    }
    /// Apply an ordered loot component patch without changing its NBT type.
    /// None removes the component. Trim retains its modelled representation.
    pub fn set_loot_component(&mut self, id: &str, value: &Option<Tag>) {
        let tag = value.clone();
        match id {
            // `set_banner_pattern` (and `set_components`) write the layers a
            // banner or shield wears; the renderer and the tooltip read them
            // from `banner_patterns`, not from a tag in `other`.
            "minecraft:banner_patterns" => {
                self.banner_patterns = crate::banner_layer::layers_from_nbt(tag.as_ref());
            }
            // `set_book_cover` (and `set_components`) write the book's title,
            // author, generation and pages as one component: the fields the
            // tooltip and the reading screen use come back out of it.
            "minecraft:written_book_content" => {
                self.written = tag.as_ref().map(written_book_from_tag);
            }
            "minecraft:trim" => {
                self.trim = tag.as_ref().and_then(trim::from_nbt);
            }
            // The scalar lives on ItemStack; retain explicit zero presence here
            // so a non-durable prototype can carry its own durability.
            "minecraft:damage" => {
                self.explicit_zero_damage = tag.as_ref().is_some_and(|value| {
                    horizon_world::datafix::dynamic::as_int(Some(value), 0) == 0
                });
                self.set_other(id, tag);
            }
            "minecraft:custom_name" => self.set_other(id, tag),
            _ if MODELLED.contains(&id) => {
                let mut saved = match components_tag(0, Some(self)) {
                    Some(Tag::Compound(c)) => c,
                    _ => Default::default(),
                };
                saved.remove(&JavaString::from(id));
                if let Some(tag) = tag {
                    saved.insert(JavaString::from(id), tag);
                }
                // A damage set before stays where it was: reading would take it.
                let damage = self.other("minecraft:damage").cloned();
                let (_, read) = decode_components(Some(&Tag::Compound(saved)));
                *self = read.map_or_else(Default::default, Arc::unwrap_or_clone);
                self.set_other("minecraft:damage", damage);
            }
            _ => self.set_other(id, tag),
        }
    }
    /// Set (or with None remove) a preserved component.
    /// This setter deliberately remains infallible. Invalid opaque effect payloads
    /// refuse replacement without changing either the previous raw value or cache.
    pub fn set_other(&mut self, id: &str, value: Option<Tag>) {
        if id == "minecraft:death_protection" {
            let replacement = match value.as_ref() {
                Some(raw) => match crate::items::parse_death_effects(&consume_effects_json(raw)) {
                    Ok(effects) => Some(Arc::new(effects)),
                    Err(_) => return,
                },
                None => None,
            };
            self.death_protection = replacement;
        }
        if id == "minecraft:consumable" {
            let replacement = match value {
                Some(raw) => match ConsumableComponent::new(raw) {
                    Some(component) => Some(component),
                    None => return,
                },
                None => None,
            };
            self.other.retain(|(k, _)| k != id);
            self.consumable = replacement;
            return;
        }
        self.other.retain(|(k, _)| k != id);
        if id == "minecraft:kinetic_weapon" {
            self.kinetic_weapon = value.map(crate::kinetic_weapon::KineticComponent::new);
            return;
        }
        if id == "minecraft:custom_name" {
            self.custom_name = value
                .filter(|tag| read_text(tag).is_some())
                .map(collapsed_text);
            return;
        }
        if let Some(v) = value {
            self.other.push((id.to_owned(), v));
            self.other.sort_by(|a, b| a.0.cmp(&b.0));
        }
    }
    /// `DebugStickState.properties().get(block)`: the property selected for
    /// `block` in `minecraft:debug_stick_state`.
    pub fn debug_stick_property(&self, block: &str) -> Option<String> {
        let Tag::Compound(map) = self.other("minecraft:debug_stick_state")? else {
            return None;
        };
        match map.get(&JavaString::from(block))? {
            Tag::String(property) => Some(property.to_string_lossy()),
            _ => None,
        }
    }
    /// `DebugStickState.withProperty(block, property)`.
    pub fn set_debug_stick_property(&mut self, block: &str, property: &str) {
        let mut map = match self.other("minecraft:debug_stick_state") {
            Some(Tag::Compound(map)) => map.clone(),
            _ => Default::default(),
        };
        map.insert(
            JavaString::from(block),
            Tag::String(JavaString::from(property)),
        );
        self.set_other("minecraft:debug_stick_state", Some(Tag::Compound(map)));
    }
}
/// `Raid.getBannerComponentPatch`: the ominous banner's pattern layers.
pub const OMINOUS_LAYERS: [(&str, &str); 8] = [
    ("rhombus", "cyan"),
    ("stripe_bottom", "light_gray"),
    ("stripe_center", "gray"),
    ("border", "light_gray"),
    ("stripe_middle", "black"),
    ("half_horizontal", "light_gray"),
    ("circle", "light_gray"),
    ("border", "black"),
];

/// The raid captain banner's default tooltip setting, stored by vanilla as a
/// component but represented by `StackData::ominous_banner` in Horizon.
fn ominous_tooltip_display() -> Tag {
    Tag::compound([(
        "hidden_components",
        Tag::List(vec![Tag::String("minecraft:banner_patterns".into())]),
    )])
}

/// `WrittenBookContent` with the pages as plain text.
#[derive(Clone, Debug, Default, PartialEq, Hash)]
pub struct WrittenBook {
    pub title: String,
    pub author: String,
    pub generation: u8,
    pub pages: Vec<String>,
    /// Each page's component when it is not a plain string, so that its
    /// click events survive; empty or one per page.
    pub page_tags: Vec<Tag>,
    /// `WrittenBookContent.resolved`: a book whose selectors and scores have
    /// been resolved is never resolved again.
    pub resolved: bool,
}
impl StackData {
    pub fn is_empty(&self) -> bool {
        self.wire.0.is_none() && *self == Self::default()
    }
}

/// `BlockItem.onDestroyed` (`ItemStack.onDestroyed` for a container item): the
/// stack's `container` is emptied and the stacks it held come back in slot
/// order — `ItemUtils.onContainerDestroyed` drops each where the entity lay.
pub fn destroyed_container(stack: &mut ItemStack) -> Vec<ItemStack> {
    // Read first: a write copies the components a clone still shares.
    if stack
        .extra
        .as_deref()
        .is_none_or(|data| data.container.is_empty())
    {
        return Vec::new();
    }
    let Some(data) = stack.extra.as_mut().map(Arc::make_mut) else {
        return Vec::new();
    };
    // `set(CONTAINER, ItemContainerContents.EMPTY)`: no slot left filled.
    let mut held = std::mem::take(&mut data.container);
    stack.tidy();
    // `nonEmptyItemCopyStream` walks the 256 slots in order.
    held.sort_by_key(|(slot, _)| *slot);
    held.into_iter().map(|(_, stack)| stack).collect()
}

/// `NbtOps.getBooleanValue`, used by boolean component codecs: every numeric tag
/// is true unless its double value is zero. In particular, fractions stay true.
pub fn component_bool(value: &Tag) -> Option<bool> {
    horizon_client_core::component_codec::nbt_bool(value)
}

/// `FoodProperties.DIRECT_CODEC`: required numeric nutrition/saturation and an
/// optional NbtOps boolean. Unknown fields are ignored; floats are unrestricted.
/// Reads borrowed NBT into the existing copyable value without allocating.
pub fn food_properties(
    value: &Tag,
) -> Result<horizon_world::food_properties::FoodProperties, &'static str> {
    if !matches!(value, Tag::Compound(_)) {
        return Err("food must be a map");
    }
    let nutrition = value
        .get("nutrition")
        .and_then(crate::properties::component_int)
        .ok_or("nutrition must be a number")?;
    if nutrition < 0 {
        return Err("nutrition must be non-negative");
    }
    let saturation = value
        .get("saturation")
        .and_then(crate::properties::component_float)
        .ok_or("saturation must be a number")?;
    let can_always_eat = value
        .get("can_always_eat")
        .map(component_bool)
        .unwrap_or(Some(false))
        .ok_or("can_always_eat must be a number")?;
    Ok(horizon_world::food_properties::FoodProperties {
        nutrition,
        saturation,
        can_always_eat,
    })
}

impl ItemStack {
    pub fn new(item: &str, count: u32) -> Self {
        Self::new_arc(Arc::from(item), count)
    }
    /// [`Self::new`] for an id already held as an `Arc` (a mob's worn item):
    /// the stack takes the very allocation instead of copying the id again.
    pub fn new_arc(item: Arc<str>, count: u32) -> Self {
        Self {
            item,
            count,
            damage: 0,
            extra: None,
            stack_id: horizon_core::provenance::StackId::NONE,
        }
    }
    /// `ItemStack.isEmpty`: the air stack, or a stack whose count has reached
    /// zero (a save or a mod can leave one).
    pub fn is_empty(&self) -> bool {
        self.count == 0 || &*self.item == "minecraft:air"
    }
    /// The stack `ItemStack.CODEC` reads from `tag` (`id`, `count`,
    /// `components`), as `item_nbt::item_from_nbt` does; None for air or an
    /// id that is no valid identifier. The id is not looked up in a registry.
    pub fn from_nbt(tag: &horizon_core::nbt::Compound) -> Option<Self> {
        crate::item_nbt::item_from_nbt(&Tag::Compound(tag.clone()))
    }
    pub fn data(&self) -> Option<&StackData> {
        self.extra.as_deref()
    }
    /// `ItemStack.is`: the stack holds `item`, whatever its count and components.
    pub fn is(&self, item: &str) -> bool {
        &*self.item == item
    }
    /// `ItemStack.get(DataComponents.TOOLTIP_STYLE)`: the `Identifier` naming
    /// the tooltip background and frame sprites (`tooltip/<path>_background`
    /// and `_frame`), from the stack's own patch first and then its item
    /// definition's default; None when absent or removed (`!minecraft:tooltip_style`).
    pub fn tooltip_style(&self, info: Option<&ItemInfo>) -> Option<String> {
        if let Some(data) = self.data() {
            if data.other("!minecraft:tooltip_style").is_some() {
                return None;
            }
            if let Some(value) = data.other("minecraft:tooltip_style") {
                return match value {
                    Tag::String(s) => Some(s.to_string_lossy()),
                    _ => None,
                };
            }
        }
        info.and_then(|info| info.tooltip_style.clone())
    }
    /// Whether the stack carries component `id`: its own data sets it, or its item has it by
    /// default and the stack's changes don't remove it (a `!id` entry). Reads the live
    /// components, so nothing is encoded.
    pub fn carries_component(&self, info: Option<&ItemInfo>, id: &str) -> bool {
        let data = self.data();
        let own = if id == "minecraft:damage" {
            self.damage > 0 || data.is_some_and(|d| d.sets_component(id))
        } else {
            data.is_some_and(|d| d.sets_component(id))
        };
        if own {
            return true;
        }
        if data.is_some_and(|d| d.other.iter().any(|(k, _)| k.strip_prefix('!') == Some(id))) {
            return false;
        }
        info.is_some_and(|info| info.components.iter().any(|c| c == id))
    }
    /// Death protection effects retained at patch or prototype load.
    pub fn death_protection<'a>(
        &'a self,
        info: Option<&'a ItemInfo>,
    ) -> Option<&'a [crate::items::ConsumeEffect]> {
        if let Some(data) = self.data() {
            if let Some(value) = &data.death_protection {
                return Some(value);
            }
            if data.other("!minecraft:death_protection").is_some()
                || data.other("minecraft:death_protection").is_some()
            {
                return None;
            }
        }
        info.and_then(|i| i.death_protection.as_deref())
    }
    /// Effective consumable, decoded when the patch/prototype is loaded, with no tick allocation.
    pub fn consumable<'a>(
        &'a self,
        info: Option<&'a ItemInfo>,
    ) -> Option<&'a crate::items::ItemConsumable> {
        if let Some(data) = self.data() {
            if data.other("!minecraft:consumable").is_some() {
                return None;
            }
            if let Some(consumable) = &data.consumable {
                return Some(&consumable.value);
            }
        }
        info.and_then(|item| item.consumable.as_ref())
    }
    /// `ItemStack.getMaxDamage`: the stack override, removal, or item default.
    pub fn max_damage(&self, info: Option<&ItemInfo>) -> i32 {
        if !self.carries_component(info, "minecraft:max_damage") {
            return 0;
        }
        self.data()
            .and_then(|data| data.other("minecraft:max_damage"))
            .map(|value| crate::properties::component_int(value).unwrap_or(0))
            .unwrap_or_else(|| info.map_or(0, |item| item.max_damage as i32))
    }
    /// `ItemStack.getDamageValue`: a live patch, removal, or cached prototype damage.
    /// Preserve an explicit zero patch when the prototype starts damaged.
    pub fn effective_damage(&self, info: Option<&ItemInfo>) -> i32 {
        if self.damage > 0 || self.data().is_some_and(|data| data.damage_set) {
            return self.damage as i32;
        }
        if let Some(data) = self.data() {
            if let Some(value) = data.other("minecraft:damage") {
                return crate::properties::component_int(value).unwrap_or(0).max(0);
            }
            if data.other("!minecraft:damage").is_some() {
                return 0;
            }
        }
        info.map_or(0, |item| item.damage)
    }
    /// The stack's own `max_stack_size` component: `Some(1)` when the stack
    /// removes it (`!minecraft:max_stack_size`, vanilla's `getOrDefault`
    /// default of 1), `None` when it leaves the item's.
    pub fn own_max_stack_size(&self) -> Option<u32> {
        let data = self.data();
        if data.is_some_and(|d| d.other("!minecraft:max_stack_size").is_some()) {
            return Some(1);
        }
        data.and_then(|d| d.other("minecraft:max_stack_size"))
            .and_then(crate::properties::component_int)
            .map(|size| size.clamp(1, 99) as u32)
    }
    /// `ItemInstance.getMaxStackSize`: the stack's own `max_stack_size`, else
    /// the item's. A removed component is vanilla's `getOrDefault` default of
    /// 1, not the item's size.
    pub fn max_stack_size(&self, items: &crate::items::Items) -> u32 {
        self.own_max_stack_size()
            .unwrap_or_else(|| items.get(&self.item).map_or(64, |i| i.max_stack))
    }
    /// The patch the server sent for this stack, while the stack is still what
    /// it decoded to (its count aside); None once anything else changed.
    pub fn wire_patch(&self) -> Option<Arc<[u8]>> {
        let (decoded, patch) = &**self.data()?.wire.0.as_ref()?;
        let none = StackData::default();
        (decoded.item == self.item
            && decoded.damage == self.damage
            && decoded.data().unwrap_or(&none) == self.data().unwrap_or(&none))
        .then(|| patch.clone())
    }
    pub fn data_mut(&mut self) -> &mut StackData {
        Arc::make_mut(self.extra.get_or_insert_default())
    }
    /// Drops an all-default component box so equal stacks compare equal.
    pub fn tidy(&mut self) {
        if self.extra.as_ref().is_some_and(|d| d.is_empty()) {
            self.extra = None;
        }
    }
    pub fn enchantments(&self) -> &[(Arc<str>, u32)] {
        self.data().map_or(&[], |d| &d.enchantments)
    }
    pub fn stored_enchantments(&self) -> &[(Arc<str>, u32)] {
        self.data().map_or(&[], |d| &d.stored_enchantments)
    }
    /// `IItemStackExtension.getAllEnchantments`: the enchantments gameplay
    /// sees on the stack, its `minecraft:enchantments` as the mods'
    /// `get_enchantment_level` leaves them. Borrowed when no mod changes
    /// them. Tooltips, the anvil, the grindstone, saves and the network read
    /// the component itself ([`Self::enchantments`]).
    pub fn all_enchantments(&self) -> std::borrow::Cow<'_, [(Arc<str>, u32)]> {
        let own = self.enchantments();
        match crate::native_enchantment_hooks::get_enchantment_level(self, None, own) {
            Some(levels) => std::borrow::Cow::Owned(levels),
            None => std::borrow::Cow::Borrowed(own),
        }
    }
    /// `EnchantmentHelper.getItemEnchantmentLevel` as NeoForge has it
    /// (`IItemStackExtension.getEnchantmentLevel`): the level gameplay sees,
    /// after the mods' `get_enchantment_level` (0 when absent).
    pub fn enchantment_level(&self, id: &str) -> u32 {
        let own = self.enchantments();
        match crate::native_enchantment_hooks::get_enchantment_level(self, Some(id), own) {
            Some(levels) => level_in(&levels, id),
            None => level_in(own, id),
        }
    }
    /// `EnchantmentHelper.getTagEnchantmentLevel`: the level in the stack's
    /// own `minecraft:enchantments`, without the mods (0 when absent).
    pub fn tag_enchantment_level(&self, id: &str) -> u32 {
        level_in(self.enchantments(), id)
    }
    /// The component an anvil/grindstone works on: stored for books.
    pub fn crafting_enchantments(&self) -> &[(Arc<str>, u32)] {
        if &*self.item == "minecraft:enchanted_book" {
            self.stored_enchantments()
        } else {
            self.enchantments()
        }
    }
    pub fn set_crafting_enchantments(&mut self, levels: Levels) {
        if &*self.item == "minecraft:enchanted_book" {
            self.data_mut().stored_enchantments = levels;
        } else {
            self.data_mut().enchantments = levels;
        }
        self.tidy();
    }
    /// `ItemStack.enchant`: upgrade to the higher level. Vanilla's
    /// `EnchantmentHelper.updateEnchantments` returns EMPTY when the component
    /// is absent, so a removal patch makes this a no-op.
    pub fn enchant(&mut self, id: &str, level: u32) {
        let book = &*self.item == "minecraft:enchanted_book";
        let removal = if book {
            "!minecraft:stored_enchantments"
        } else {
            "!minecraft:enchantments"
        };
        if self
            .data()
            .is_some_and(|data| data.other(removal).is_some())
        {
            return;
        }
        let data = self.data_mut();
        let list = if book {
            &mut data.stored_enchantments
        } else {
            &mut data.enchantments
        };
        upgrade(list, id, level);
    }
    pub fn has_any_enchantments(&self) -> bool {
        !self.enchantments().is_empty() || !self.stored_enchantments().is_empty()
    }
    /// `ItemStack.hasFoil`: an explicit `minecraft:enchantment_glint_override`
    /// component wins, then the item's default override (`item_glint`), then a
    /// `Item.isFoil` (enchantments, or a compass carrying a lodestone tracker).
    /// Stored book enchantments do not count.
    pub fn has_foil(&self, item_glint: Option<bool>) -> bool {
        let own = self
            .data()
            .and_then(|data| data.other("minecraft:enchantment_glint_override"))
            .and_then(component_bool);
        let removed = self.data().is_some_and(|data| {
            data.other("!minecraft:enchantment_glint_override")
                .is_some()
        });
        let override_glint = own.or(if removed { None } else { item_glint });
        let item_foil = crate::properties::item_foil(
            &self.item,
            self.data()
                .is_some_and(|data| data.other("minecraft:lodestone_tracker").is_some()),
            !self.enchantments().is_empty(),
        );
        crate::properties::foil(override_glint, item_foil)
    }
    pub fn repair_cost(&self) -> u32 {
        self.data().map_or(0, |d| d.repair_cost)
    }
    pub fn custom_name(&self) -> Option<String> {
        self.data()?.custom_name_plain()
    }
    /// Whether this stack or one of its contents has an identity.
    pub fn has_provenance(&self) -> bool {
        let mut tracked = false;
        self.visit_provenance(&mut |id| tracked |= id.is_tracked());
        tracked
    }

    /// Visit this item and its container and bundle contents in provenance order.
    pub fn visit_provenance(&self, visit: &mut impl FnMut(horizon_core::provenance::StackId)) {
        if self.count == 0 {
            return;
        }
        visit(self.stack_id);
        if let Some(data) = self.data() {
            for (_, child) in &data.container {
                child.visit_provenance(visit);
            }
            for child in &data.bundle_contents {
                child.visit_provenance(visit);
            }
        }
    }

    /// Edit the identity of each nonempty stack in the same order.
    pub fn edit_provenance(
        &mut self,
        edit: &mut impl FnMut(&mut horizon_core::provenance::StackId),
    ) {
        if self.count == 0 {
            return;
        }
        edit(&mut self.stack_id);
        // Only a stack that holds stacks has ids inside its components: no copy of shared
        // components for the rest.
        let nested = self
            .extra
            .as_deref()
            .is_some_and(|d| !d.container.is_empty() || !d.bundle_contents.is_empty());
        if nested && let Some(data) = self.extra.as_mut().map(Arc::make_mut) {
            for (_, child) in &mut data.container {
                child.edit_provenance(edit);
            }
            for child in &mut data.bundle_contents {
                child.edit_provenance(edit);
            }
        }
    }

    /// Non-empty slots of a `minecraft:container` component.
    pub fn container(&self) -> &[(u8, ItemStack)] {
        self.data().map_or(&[], |d| &d.container)
    }
    /// The `minecraft:custom_data` compound if present.
    pub fn custom_data(&self) -> Option<&horizon_core::nbt::Compound> {
        match self.data()?.other("minecraft:custom_data")? {
            Tag::Compound(map) => Some(map),
            _ => None,
        }
    }
    /// `ResolvableProfile.name`: a bare profile string or its `name` field.
    pub fn profile_name(&self) -> Option<String> {
        let profile = self.data()?.other("minecraft:profile")?;
        string(profile).or_else(|| profile.get("name").and_then(string))
    }
    /// `minecraft:item_name` in the current language (`getItemName`'s
    /// component). It stays in the patch as loaded, so a translatable name
    /// saves and reaches clients unchanged; the ominous banner's is modelled
    /// by `ominous_banner` instead.
    pub fn item_name(&self) -> Option<String> {
        self.item_name_text().map(|name| name.plain())
    }
    /// `getItemName`'s component as text: the stack's own `minecraft:item_name`, else the
    /// item's default where it is not its description id's ([`default_names`]).
    pub fn item_name_text(&self) -> Option<horizon_client_core::text::Text> {
        match self.data().and_then(|d| d.other("minecraft:item_name")) {
            Some(name) => Some(horizon_client_core::component::name_text(name)),
            None => default_names::of(&self.item),
        }
    }
    pub fn potion(&self) -> Option<&str> {
        self.data().and_then(|d| d.potion.as_deref())
    }
    /// `PotionContents.customEffects` as saved: (id, duration, amplifier). Both
    /// default to 0 like `MobEffectInstance.CODEC`. The amplifier is the
    /// codec's unsigned byte: a saved byte of -1 reads as 255, not 0.
    pub fn custom_potion_effects(&self) -> Vec<(String, i32, i32)> {
        let Some((_, Tag::List(list))) = self
            .data()
            .and_then(|d| d.potion_extra.iter().find(|(k, _)| k == "custom_effects"))
        else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|e| {
                Some((
                    string(e.get("id")?)?,
                    e.get("duration").and_then(int).unwrap_or(0) as i32,
                    e.get("amplifier")
                        .and_then(horizon_world::datafix::dynamic::as_number)
                        .map_or(0, |n| i32::from(n.byte_value() as u8)),
                ))
            })
            .collect()
    }
    /// `getOrDefault(DataComponents.POTION_DURATION_SCALE, 1.0F)` with the
    /// item's prototype default: 0.125 for a tipped arrow, 0.25 for a
    /// lingering potion, else 1. A removal patch leaves the lookup empty and
    /// the call's own 1.0 default applies.
    pub fn potion_duration_scale(&self) -> f32 {
        if self
            .data()
            .is_some_and(|d| d.other("!minecraft:potion_duration_scale").is_some())
        {
            return 1.0;
        }
        match self
            .data()
            .and_then(|d| d.other("minecraft:potion_duration_scale"))
        {
            Some(Tag::Float(bits)) => f32::from_bits(*bits),
            Some(Tag::Double(bits)) => f64::from_bits(*bits) as f32,
            Some(t) if int(t).is_some() => int(t).unwrap_or(1) as f32,
            _ => vanilla_potion_duration_scale(&self.item),
        }
    }
    pub fn with_potion(mut self, potion: &str) -> Self {
        self.data_mut().potion = Some(Arc::from(potion));
        self
    }
    /// `ItemStack.isSameItemSameComponents`.
    pub fn same_item_same_components(&self, other: &Self) -> bool {
        self.item == other.item && self.damage == other.damage && self.data() == other.data()
    }
    /// Hash candidates for `same_item_same_components`. Confirm a match with
    /// that comparison, since fingerprints can collide.
    pub fn hash_item_and_components(&self, state: &mut impl Hasher) {
        self.item.hash(state);
        self.damage.hash(state);
        self.extra.hash(state);
    }

    /// `ItemStack.matches`: the same item, count and components.
    pub fn matches(&self, other: &Self) -> bool {
        self.count == other.count && self.same_item_same_components(other)
    }
    /// `matches` apart from the wear: the same item, count and components but for the damage.
    /// What a worn stack's attribute modifiers read (the item, its `attribute_modifiers`, its
    /// enchantments) never depends on the durability, so equipment whose stacks match this
    /// way needs no new modifiers.
    pub fn matches_ignoring_damage(&self, other: &Self) -> bool {
        self.count == other.count && self.item == other.item && self.same_extra(other)
    }
    /// Check that a reloaded stack retains this stack's persistent data.
    pub fn matches_saved(&self, saved: &Self) -> bool {
        if self.count != saved.count || self.damage != saved.damage {
            return false;
        }
        if self.same_item_same_components(saved) {
            return true;
        }
        let mut planned = self.clone();
        let mut saved = saved.clone();
        normalize_saved_stack(&mut planned);
        normalize_saved_stack(&mut saved);
        planned.same_item_same_components(&saved)
    }

    /// `getOrDefault(DataComponents.ATTRIBUTE_MODIFIERS)`: the stack's own
    /// `attribute_modifiers` component when it has one (none at all when it
    /// removed the component), else its item type's. Borrowed unless the stack
    /// has its own list.
    pub fn default_attribute_modifiers<'a>(
        &self,
        items: &'a crate::items::Items,
    ) -> std::borrow::Cow<'a, [ModifierRow]> {
        self.default_attribute_modifiers_or(items.get(&self.item).map_or(&[], |i| &i.modifiers))
    }
    /// `default_attribute_modifiers` with the item type's list given: `default`.
    pub fn default_attribute_modifiers_or<'a>(
        &self,
        default: &'a [ModifierRow],
    ) -> std::borrow::Cow<'a, [ModifierRow]> {
        use std::borrow::Cow;
        if let Some(data) = self.data() {
            if data.other("!minecraft:attribute_modifiers").is_some() {
                return Cow::Borrowed(&[]);
            }
            if let Some(tag) = data.other("minecraft:attribute_modifiers") {
                return Cow::Owned(modifier_rows(tag));
            }
        }
        Cow::Borrowed(default)
    }
    /// `ItemStack.transmuteCopy`: another item keeping every component.
    pub fn transmute(&self, item: &str, count: u32) -> Self {
        let mut stack = Self {
            item: Arc::from(item),
            count,
            ..self.clone()
        };
        stack.tidy();
        stack
    }
}
/// `ItemEnchantments.getLevel`: `id`'s level in `list` (0 when absent).
fn level_in(list: &[(Arc<str>, u32)], id: &str) -> u32 {
    list.iter().find(|(e, _)| &**e == id).map_or(0, |(_, l)| *l)
}
/// `ItemEnchantments.Mutable.upgrade`.
pub fn upgrade(list: &mut Levels, id: &str, level: u32) {
    // ItemEnchantments.Mutable.upgrade: Math.min(level, 255).
    let level = level.min(255);
    if level == 0 {
        return;
    }
    match list.iter_mut().find(|(e, _)| &**e == id) {
        Some((_, l)) => *l = (*l).max(level),
        None => list.push((Arc::from(id), level)),
    }
}
/// `ItemEnchantments.Mutable.set` (level 0 removes).
pub fn set_level(list: &mut Levels, id: &str, level: u32) {
    // ItemEnchantments.Mutable.set: Math.min(level, 255).
    let level = level.min(255);
    if level == 0 {
        list.retain(|(e, _)| &**e != id);
    } else {
        match list.iter_mut().find(|(e, _)| &**e == id) {
            Some((_, l)) => *l = level,
            None => list.push((Arc::from(id), level)),
        }
    }
}

fn levels_tag(levels: &Levels) -> Tag {
    Tag::compound(levels.iter().map(|(id, l)| (&**id, Tag::Int(*l as i32))))
}
fn int(t: &Tag) -> Option<i64> {
    match t {
        Tag::Byte(v) => Some(i64::from(*v)),
        Tag::Short(v) => Some(i64::from(*v)),
        Tag::Int(v) => Some(i64::from(*v)),
        Tag::Long(v) => Some(*v),
        _ => None,
    }
}
fn string(t: &Tag) -> Option<String> {
    match t {
        Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}
/// The persistent `ItemEnchantments` codec uses integer levels in 1..=255.
/// `TagValueInput.read` keeps the partial map when an entry fails decoding.
fn read_levels(t: Option<&Tag>) -> Levels {
    let Some(Tag::Compound(map)) = t else {
        return Vec::new();
    };
    // Pre-1.21.5 worlds wrap the map in {levels: {...}}.
    let map = match map.get(&JavaString::from("levels")) {
        Some(Tag::Compound(inner)) => inner,
        _ => map,
    };
    // The keys are enchantment Identifiers: `knockback` is `minecraft:knockback`.
    map.iter()
        .filter_map(|(k, v)| {
            let level = horizon_world::datafix::dynamic::as_number(v)?.int_value();
            if !(1..=255).contains(&level) {
                return None;
            }
            let id = horizon_world::datafix::dynamic::namespaced(&k.to_string_lossy());
            Some((Arc::from(id), level as u32))
        })
        .collect()
}
/// A text component as stored by vanilla: a plain string or `{"text": ...}`.
/// A `Filterable<String/Component>`: the value itself or `{raw: value}`.
/// `ComponentSerialization.CODEC`'s short form: a plain text component with
/// no style and no siblings is written as its string.
fn plain_component(t: &Tag) -> Tag {
    if let Tag::Compound(c) = t
        && let Some(text @ Tag::String(_)) = c.get(&"text".into())
        && c.iter().all(|(k, v)| {
            k.to_string_lossy() == "text"
                || (k.to_string_lossy() == "type"
                    && matches!(v, Tag::String(s) if s.to_string_lossy() == "text"))
        })
    {
        return text.clone();
    }
    t.clone()
}
/// `WrittenBookContent.CODEC`: the title and author as `Filterable` values,
/// the pages (each `{raw: component}`), the generation when it is not 0 and
/// the resolved flag when it is set.
fn written_book_tag(w: &WrittenBook) -> Tag {
    // Filterable values are saved as {raw: ..}.
    let raw = |t: Tag| Tag::compound([("raw", t)]);
    let pages = if w.page_tags.len() == w.pages.len() {
        w.page_tags.iter().cloned().map(raw).collect()
    } else {
        w.pages
            .iter()
            .map(|p| raw(Tag::String(p.as_str().into())))
            .collect()
    };
    let mut fields = vec![
        ("title", raw(Tag::String(w.title.as_str().into()))),
        ("author", Tag::String(w.author.as_str().into())),
    ];
    // `optionalFieldOf("pages", List.of())`: no pages, no field.
    if !w.pages.is_empty() {
        fields.push(("pages", Tag::List(pages)));
    }
    if w.generation != 0 {
        fields.push(("generation", Tag::Int(i32::from(w.generation))));
    }
    if w.resolved {
        fields.push(("resolved", Tag::Byte(1)));
    }
    Tag::compound(fields)
}

/// `WrittenBookContent` from its component: the title and author (a
/// `Filterable`'s raw text), the generation and the pages, whose component
/// tags are kept apart from their plain text for click events.
fn written_book_from_tag(b: &Tag) -> WrittenBook {
    WrittenBook {
        title: b.get("title").and_then(filterable_text).unwrap_or_default(),
        author: b.get("author").and_then(string).unwrap_or_default(),
        generation: b.get("generation").and_then(int).unwrap_or(0).clamp(0, 3) as u8,
        pages: match b.get("pages") {
            Some(Tag::List(pages)) => pages.iter().filter_map(filterable_text).collect(),
            _ => Vec::new(),
        },
        page_tags: match b.get("pages") {
            Some(Tag::List(pages)) => pages
                .iter()
                .map(|p| plain_component(p.get("raw").unwrap_or(p)))
                .collect(),
            _ => Vec::new(),
        },
        resolved: b.get("resolved").and_then(component_bool).unwrap_or(false),
    }
}

/// `WrittenBookContent.resolvePage`: the page's component with its selectors
/// and scores replaced by the text they name, recursing into `extra` and
/// `with`, and into a `show_text` hover's contents
/// (`ComponentUtils.resolveStyle` resolves the hover's text too).
fn resolve_page_tag(tag: &Tag, text: &mut impl FnMut(&Tag) -> Option<String>) -> Tag {
    // A component list resolves element by element (also inside a hover).
    if let Tag::List(list) = tag {
        return Tag::List(list.iter().map(|t| resolve_page_tag(t, text)).collect());
    }
    let Tag::Compound(c) = tag else {
        return tag.clone();
    };
    // A selector/score this node resolves to its text in place: its other
    // fields (style, siblings) stay and resolve below, as
    // `ComponentUtils.resolve` keeps the resolved component's style and
    // children.
    let mut out = c.clone();
    if let Some(resolved) = text(tag) {
        for key in ["selector", "score", "nbt"] {
            out.remove(&key.into());
        }
        out.insert("text".into(), Tag::String(resolved.as_str().into()));
    }
    for key in ["extra", "with"] {
        if let Some(Tag::List(list)) = out.get(&key.into()) {
            let list = list.iter().map(|t| resolve_page_tag(t, text)).collect();
            out.insert(key.into(), Tag::List(list));
        }
    }
    if let Some(hover) = out.get(&"hover_event".into()).cloned()
        && let Tag::Compound(mut hover) = hover
        && hover
            .get(&"action".into())
            .is_some_and(|a| a == &Tag::String("show_text".into()))
    {
        for key in ["value", "contents"] {
            if let Some(value) = hover.get(&key.into()).cloned() {
                hover.insert(key.into(), resolve_page_tag(&value, text));
            }
        }
        out.insert("hover_event".into(), Tag::Compound(hover));
    }
    Tag::Compound(out)
}

impl WrittenBook {
    /// `WrittenBookContent.resolve` and `markResolved`: every page's
    /// selectors and scores become their text, and the book is marked
    /// resolved. A page whose resolved text passes `WrittenBookContent`'s
    /// 32767-character limit (`resolvePage`) cancels the resolution, and the
    /// book is only marked resolved. True when the pages were rewritten.
    pub fn resolve(&mut self, mut text: impl FnMut(&Tag) -> Option<String>) -> bool {
        if self.resolved {
            return false;
        }
        self.resolved = true;
        if self.page_tags.len() != self.pages.len() {
            return false;
        }
        let mut pages = Vec::with_capacity(self.pages.len());
        let mut tags = Vec::with_capacity(self.page_tags.len());
        for tag in &self.page_tags {
            let resolved = resolve_page_tag(tag, &mut text);
            let plain = horizon_client_core::component::name_text(&resolved).plain();
            if plain.chars().count() > 32767 {
                return false;
            }
            pages.push(plain);
            tags.push(resolved);
        }
        self.pages = pages;
        self.page_tags = tags;
        true
    }
}

fn filterable_text(t: &Tag) -> Option<String> {
    match t.get("raw") {
        Some(raw) => read_text(raw),
        None => read_text(t),
    }
}
/// `WritableBookContent`'s pages from its component: every `Filterable`
/// page's raw text and its filtered variant when it has one (a plain string
/// page, or `{raw: ..}` with no `filtered`, has none). Pages with no raw
/// text are dropped, with their filtered half.
fn writable_pages_from_tag(b: &Tag) -> (Vec<String>, Vec<Option<String>>) {
    let Some(Tag::List(pages)) = b.get("pages") else {
        return (Vec::new(), Vec::new());
    };
    let pairs: Vec<(String, Option<String>)> = pages
        .iter()
        .filter_map(|p| {
            let raw = filterable_text(p)?;
            let filtered = p.get("filtered").and_then(read_text);
            Some((raw, filtered))
        })
        .collect();
    let filtered = normalized_writable_filtered(
        pairs.iter().map(|(_, filtered)| filtered.clone()).collect(),
        pairs.len(),
    );
    (pairs.into_iter().map(|(raw, _)| raw).collect(), filtered)
}
fn read_text(t: &Tag) -> Option<String> {
    match t {
        Tag::String(s) => Some(s.to_string_lossy()),
        // A component's root `text` may be empty with the visible words in
        // `extra` (every legacy display name ViaVersion produces looks like
        // this), so flatten the whole component instead of reading one key.
        // ComponentSerialization.CODEC also takes a list (its first element
        // styling the rest), as servers behind ViaVersion send book pages.
        Tag::Compound(_) | Tag::List(_) => {
            Some(horizon_client_core::component::name_text(t).plain())
        }
        _ => None,
    }
}

/// `Component.tryCollapseToString`: `ComponentSerialization.CODEC` writes
/// plain text with no style and no siblings as a bare string.
fn collapsed_text(tag: Tag) -> Tag {
    if let Tag::Compound(map) = &tag
        && let Some(Tag::String(text)) = tag.get("text")
        && map
            .iter()
            .all(|(key, value)| match key.to_string_lossy().as_str() {
                "text" => true,
                "type" => matches!(value, Tag::String(s) if s.to_string_lossy() == "text"),
                "extra" => matches!(value, Tag::List(l) if l.is_empty()),
                _ => false,
            })
    {
        return Tag::String(text.clone());
    }
    tag
}

/// A `FireworkExplosion` as vanilla's codec writes it (defaults omitted).
fn explosion_tag(e: &crate::firework::FireworkExplosion) -> Tag {
    let colors = |c: &[u32]| Tag::List(c.iter().map(|c| Tag::Int(*c as i32)).collect());
    let mut fields = vec![("shape", Tag::String(e.shape.name().into()))];
    if !e.colors.is_empty() {
        fields.push(("colors", colors(&e.colors)));
    }
    if !e.fade.is_empty() {
        fields.push(("fade_colors", colors(&e.fade)));
    }
    if e.trail {
        fields.push(("has_trail", Tag::Byte(1)));
    }
    if e.twinkle {
        fields.push(("has_twinkle", Tag::Byte(1)));
    }
    Tag::compound(fields)
}
fn explosion_from(e: &Tag) -> crate::firework::FireworkExplosion {
    let ints = |t: Option<&Tag>| match t {
        Some(Tag::IntArray(v)) => v.iter().map(|c| *c as u32).collect(),
        Some(Tag::ByteArray(v)) => v.iter().map(|&c| i32::from(c as i8) as u32).collect(),
        Some(Tag::LongArray(v)) => v.iter().map(|&c| c as i32 as u32).collect(),
        Some(Tag::List(v)) => v
            .iter()
            .filter_map(crate::properties::component_int)
            .map(|c| c as u32)
            .collect(),
        _ => Vec::new(),
    };
    crate::firework::FireworkExplosion {
        shape: crate::firework::FireworkShape::from_name(
            e.get("shape")
                .and_then(string)
                .as_deref()
                .map_or("small_ball", |s| s.strip_prefix("minecraft:").unwrap_or(s)),
        ),
        colors: ints(e.get("colors")),
        fade: ints(e.get("fade_colors")),
        trail: e.get("has_trail").and_then(component_bool).unwrap_or(false),
        twinkle: e
            .get("has_twinkle")
            .and_then(component_bool)
            .unwrap_or(false),
    }
}
/// An `ItemStackTemplate`: `{id, count?, components?}`. A live read keeps
/// the nested stack's spellings at every depth; only a saved read puts
/// them through the saved encoder's codec canonicalization.
fn template_tag(stack: &ItemStack, disk: bool, live: bool) -> Tag {
    let mut entries = vec![("id", Tag::String((&*stack.item).into()))];
    if stack.count != 1 {
        entries.push(("count", Tag::Int(stack.count as i32)));
    }
    let components = if live {
        components_tag_inner(stack.damage, stack.data(), true, disk, true)
    } else {
        encode_saved_components(stack, disk)
    };
    if let Some(components) = components {
        entries.push(("components", components));
    }
    crate::item_nbt::encode_stack_id(&mut entries, stack.stack_id, disk);
    Tag::compound(entries)
}
/// The pot prototype's decorations: a brick on every side.
pub fn all_bricks(sides: &[Option<ItemStack>; 4]) -> bool {
    sides.iter().all(|s| {
        s.as_ref()
            .is_some_and(|s| &*s.item == "minecraft:brick" && s.count == 1 && s.extra.is_none())
    })
}
/// Decodes an `ItemStackTemplate` (an id string, or `{id, count, components}`), as
/// brewing outputs and `show_item` hover events carry it; `None` when it doesn't decode.
pub fn template_from(tag: &Tag) -> Option<ItemStack> {
    decode_template(tag, false)
}

fn decode_template(tag: &Tag, disk: bool) -> Option<ItemStack> {
    use horizon_world::datafix::dynamic::namespaced;

    match tag {
        Tag::String(id) => Some(ItemStack::new(&namespaced(&id.to_string_lossy()), 1)),
        _ => {
            let id = namespaced(&tag.get("id").and_then(string)?);
            // `ItemStackTemplate.CODEC`: `count` is `ExtraCodecs.intRange(1, 99)`, so a
            // template outside it does not decode.
            let count = tag.get("count").and_then(int).unwrap_or(1);
            if !(1..=99).contains(&count) {
                return None;
            }
            let (damage, extra) = decode_stack_components(&id, tag.get("components"), disk);
            Some(ItemStack {
                item: Arc::from(id.as_str()),
                count: count as u32,
                damage,
                extra,
                stack_id: crate::item_nbt::decode_stack_id(tag, disk),
            })
        }
    }
}
/// The stack a `show_item` hover event holds (`HoverEvent.ShowItem`): its
/// `{id, count?, components?}` object.
pub fn stack_from_hover(event: &serde_json::Value) -> Option<ItemStack> {
    template_from(&horizon_client_core::scoreboard::json_to_tag(event))
}
/// Sorted-key, type-annotated text of a tag (the differential harnesses
/// print the same form from the vanilla side).
pub fn canon_tag(tag: &Tag) -> String {
    fn list(out: &mut String, prefix: &str, items: impl Iterator<Item = String>) {
        out.push_str(prefix);
        out.push_str(&items.collect::<Vec<_>>().join(","));
        out.push(']');
    }
    fn go(tag: &Tag, out: &mut String) {
        use std::fmt::Write as _;
        match tag {
            Tag::End => {}
            Tag::Byte(v) => write!(out, "{v}b").unwrap(),
            Tag::Short(v) => write!(out, "{v}s").unwrap(),
            Tag::Int(v) => write!(out, "{v}").unwrap(),
            Tag::Long(v) => write!(out, "{v}L").unwrap(),
            Tag::Float(v) => write!(out, "{}f", f32::from_bits(*v)).unwrap(),
            Tag::Double(v) => write!(out, "{}d", f64::from_bits(*v)).unwrap(),
            Tag::String(s) => write!(
                out,
                "\"{}\"",
                s.to_string_lossy()
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
            )
            .unwrap(),
            Tag::ByteArray(v) => list(out, "[B;", v.iter().map(|b| (*b as i8).to_string())),
            Tag::IntArray(v) => list(out, "[I;", v.iter().map(i32::to_string)),
            Tag::LongArray(v) => list(out, "[L;", v.iter().map(i64::to_string)),
            Tag::List(items) => {
                out.push('[');
                for (i, t) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    go(t, out);
                }
                out.push(']');
            }
            Tag::Compound(map) => {
                let mut keys: Vec<(String, &Tag)> =
                    map.iter().map(|(k, v)| (k.to_string_lossy(), v)).collect();
                keys.sort_by(|a, b| a.0.cmp(&b.0));
                out.push('{');
                for (i, (k, v)) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&k);
                    out.push(':');
                    go(v, out);
                }
                out.push('}');
            }
        }
    }
    let mut out = String::new();
    go(tag, &mut out);
    out
}
/// `canon_tag` of a stack as `ItemStack.CODEC` writes it; "-" for none.
pub fn canon_stack(stack: Option<&ItemStack>) -> String {
    stack.map_or_else(
        || "-".to_owned(),
        |s| canon_tag(&crate::item_nbt::item_to_nbt(s)),
    )
}
/// The stack of an SNBT `ItemStack.CODEC` compound; None for "-".
pub fn parse_stack(snbt: &str) -> Result<Option<ItemStack>, String> {
    if snbt == "-" {
        return Ok(None);
    }
    let (tag, _) = horizon_core::nbt::parse_snbt(snbt)?;
    Ok(crate::item_nbt::item_from_nbt(&tag))
}
/// `parse_stack` against the owning game's item prototypes (`item_from_nbt_in`).
pub fn parse_stack_in(
    snbt: &str,
    prototypes: &std::collections::HashMap<String, horizon_core::nbt::Compound>,
) -> Result<Option<ItemStack>, String> {
    if snbt == "-" {
        return Ok(None);
    }
    let (tag, _) = horizon_core::nbt::parse_snbt(snbt)?;
    Ok(crate::item_nbt::item_from_nbt_in(&tag, prototypes))
}
/// Keep the tag type produced by a vanilla scalar float codec.
fn canonical_float_tag(tag: &mut Tag) {
    if !matches!(tag, Tag::Float(_))
        && let Some(number) = horizon_world::datafix::dynamic::as_number(tag)
    {
        *tag = Tag::Float(number.float_value().to_bits());
    }
}

/// Canonicalize only the numeric fields owned by these persistent codecs.
/// Other fields, including custom data, stay as supplied.
fn canonical_nested_number_tags(id: &str, value: &mut Tag) {
    fn float_field(value: &mut Tag, key: &str) {
        if let Some(tag) = value.get_mut(key) {
            canonical_float_tag(tag);
        }
    }

    match id {
        "minecraft:food" => float_field(value, "saturation"),
        "minecraft:use_cooldown" => float_field(value, "seconds"),
        "minecraft:tool" => {
            float_field(value, "default_mining_speed");
            if let Some(Tag::List(rules)) = value.get_mut("rules") {
                for rule in rules {
                    float_field(rule, "speed");
                }
            }
        }
        "minecraft:attribute_modifiers" => {
            if let Some(modifiers) = attribute_modifier_entries(value) {
                for modifier in modifiers {
                    if let Some(tag) = modifier.get_mut("amount")
                        && !matches!(tag, Tag::Double(_))
                        && let Some(number) = horizon_world::datafix::dynamic::as_number(tag)
                    {
                        *tag = Tag::Double(number.double_value().to_bits());
                    }
                }
            }
        }
        "minecraft:potion_contents" => {
            if let Some(Tag::List(effects)) = value.get_mut("custom_effects") {
                for effect in effects {
                    canonical_effect_amplifier(effect);
                }
            }
        }
        _ => {}
    }
}

fn attribute_modifier_entries(value: &mut Tag) -> Option<&mut [Tag]> {
    let list = match value {
        Tag::Compound(_) => value.get_mut("modifiers")?,
        Tag::List(_) => value,
        _ => return None,
    };
    match list {
        Tag::List(entries) => Some(entries),
        _ => None,
    }
}

/// The effect codec interprets the signed byte as an unsigned level (0..=255).
/// Leave malformed or out-of-range values alone rather than inventing a level.
fn canonical_effect_amplifier(effect: &mut Tag) {
    if let Some(tag) = effect.get_mut("amplifier")
        && !matches!(tag, Tag::Byte(_))
        && let Some(level) = int(tag).and_then(|n| u8::try_from(n).ok())
    {
        *tag = Tag::Byte(level as i8);
    }
}

/// `MapDecorations.Entry.CODEC`: the type is an `Identifier`, so a bare or leading-colon ID
/// uses the default resource namespace. Keep preserved entry keys and numeric tags intact;
/// this is not registry validation.
fn canonical_other_component(id: &str, tag: &Tag) -> Tag {
    let mut value = tag.clone();
    canonical_nested_number_tags(id, &mut value);
    if id == "minecraft:map_decorations"
        && let Tag::Compound(entries) = &mut value
    {
        for entry in entries.values_mut() {
            if let Some(Tag::String(kind)) = entry.get_mut("type") {
                let text = kind.to_string_lossy();
                if !text.is_empty()
                    && let Ok(id) = horizon_core::identifier::Identifier::parse(&text)
                {
                    *kind = id.to_string().as_str().into();
                }
            }
        }
    }
    // Codec defaults are elided on encode: an empty `death_effects` list
    // and an attribute modifier's default `slot:"any"`.
    match id {
        "minecraft:minimum_attack_charge" | "minecraft:potion_duration_scale" => {
            canonical_float_tag(&mut value);
        }
        "minecraft:death_protection" => {
            if let Tag::Compound(fields) = &mut value
                && matches!(fields.get(&JavaString::from("death_effects")), Some(Tag::List(effects)) if effects.is_empty())
            {
                fields.remove(&JavaString::from("death_effects"));
            }
        }
        "minecraft:attribute_modifiers" => {
            // Both the compound form and the retained bare-list form elide it.
            if let Some(modifiers) = attribute_modifier_entries(&mut value) {
                for modifier in modifiers.iter_mut() {
                    if let Some(Tag::String(slot)) = modifier.get("slot")
                        && slot.to_string_lossy() == "any"
                        && let Tag::Compound(entry) = modifier
                    {
                        entry.remove(&JavaString::from("slot"));
                    }
                }
            }
        }
        _ => {}
    }
    value
}

/// A component value as its persistent codec writes it: numbers take the
/// codec's tag type (a `Codec.FLOAT` field is a float tag however it was
/// spelled, a `Codec.BOOL` a byte), fields equal to the codec's default are
/// omitted, and a holder set of one is the bare reference, not a list.
/// Anything the codec would not read as a number or boolean is left alone:
/// this only normalizes values a stack already carries, never validates.
fn canon_num_f64(tag: &Tag) -> Option<f64> {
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
fn canon_num_i64(tag: &Tag) -> Option<i64> {
    Some(match tag {
        Tag::Byte(v) => i64::from(*v),
        Tag::Short(v) => i64::from(*v),
        Tag::Int(v) => i64::from(*v),
        Tag::Long(v) => *v,
        Tag::Float(v) => f32::from_bits(*v) as i64,
        Tag::Double(v) => f64::from_bits(*v) as i64,
        _ => return None,
    })
}
fn float_field(map: &mut horizon_core::nbt::Compound, name: &str, default: Option<f32>) {
    let Some(value) = map.get(&JavaString::from(name)).cloned() else {
        return;
    };
    let Some(f) = crate::properties::component_float(&value) else {
        return;
    };
    if default.is_some_and(|d| f.to_bits() == d.to_bits()) {
        map.remove(&JavaString::from(name));
    } else {
        map.insert(JavaString::from(name), Tag::Float(f.to_bits()));
    }
}
fn int_field(map: &mut horizon_core::nbt::Compound, name: &str, default: Option<i64>) {
    let Some(value) = map.get(&JavaString::from(name)).cloned() else {
        return;
    };
    let Some(v) = crate::properties::component_int(&value) else {
        return;
    };
    if default.is_some_and(|d| i64::from(v) == d) {
        map.remove(&JavaString::from(name));
    } else {
        map.insert(JavaString::from(name), Tag::Int(v));
    }
}
fn long_field(map: &mut horizon_core::nbt::Compound, name: &str, default: Option<i64>) {
    let Some(value) = map.get(&JavaString::from(name)).cloned() else {
        return;
    };
    let Some(v) = canon_num_i64(&value) else {
        return;
    };
    if default.is_some_and(|d| v == d) {
        map.remove(&JavaString::from(name));
    } else {
        map.insert(JavaString::from(name), Tag::Long(v));
    }
}
fn bool_field(map: &mut horizon_core::nbt::Compound, name: &str, default: Option<bool>) {
    let Some(value) = map.get(&JavaString::from(name)).cloned() else {
        return;
    };
    let Some(b) = component_bool(&value) else {
        return;
    };
    if default == Some(b) {
        map.remove(&JavaString::from(name));
    } else {
        map.insert(JavaString::from(name), Tag::Byte(i8::from(b)));
    }
}
/// Component sound overrides save as optional holders, with a namespaced reference.
fn sound_field(map: &mut horizon_core::nbt::Compound, name: &str) {
    let Some(Tag::String(id)) = map.get_mut(&JavaString::from(name)) else {
        return;
    };
    let named = horizon_world::datafix::dynamic::namespaced(&id.to_string_lossy());
    *id = named.as_str().into();
}
/// `HolderSetCodec`: a tag reference or a single reference is the bare
/// string; several references are the list.
fn canon_holder_set(value: &Tag) -> Tag {
    match value {
        Tag::List(items) if items.len() == 1 => canon_holder_set(&items[0]),
        Tag::String(id) => {
            let text = id.to_string_lossy();
            // A tag reference namespaces the id after the '#', as
            // `TagKey.hashedCodec` writes it ("#planks" saves as
            // "#minecraft:planks").
            let (prefix, rest) = match text.strip_prefix('#') {
                Some(rest) => ("#", rest),
                None => ("", text.as_str()),
            };
            let named = horizon_world::datafix::dynamic::namespaced(rest);
            Tag::String(format!("{prefix}{named}").as_str().into())
        }
        Tag::List(items) => Tag::List(items.iter().map(canon_holder_set).collect()),
        _ => value.clone(),
    }
}
fn holder_field(map: &mut horizon_core::nbt::Compound, name: &str) {
    let Some(value) = map.get(&JavaString::from(name)).cloned() else {
        return;
    };
    map.insert(JavaString::from(name), canon_holder_set(&value));
}
fn name_field(map: &mut horizon_core::nbt::Compound, name: &str) {
    if let Some(Tag::String(id)) = map.get_mut(&JavaString::from(name)) {
        let named = horizon_world::datafix::dynamic::namespaced(&id.to_string_lossy());
        *id = named.as_str().into();
    }
}
/// `MobEffectInstance.Details`: amplifier is an unsigned byte defaulting to
/// 0, duration an int defaulting to 0, ambient false, show_particles true;
/// show_icon always saves (it follows show_particles when unset).
fn canon_mob_effect(value: &Tag) -> Tag {
    let Tag::Compound(map) = value else {
        return value.clone();
    };
    let mut map = map.clone();
    name_field(&mut map, "id");
    if let Some(v) = map
        .get(&JavaString::from("amplifier"))
        .cloned()
        .and_then(|amp| crate::properties::component_int(&amp))
        .filter(|v| (0..=255).contains(v))
    {
        if v == 0 {
            map.remove(&JavaString::from("amplifier"));
        } else {
            map.insert(JavaString::from("amplifier"), Tag::Byte((v as u8) as i8));
        }
    }
    int_field(&mut map, "duration", Some(0));
    bool_field(&mut map, "ambient", Some(false));
    bool_field(&mut map, "show_particles", Some(true));
    let shown = map
        .get(&JavaString::from("show_icon"))
        .and_then(component_bool)
        .or_else(|| {
            map.get(&JavaString::from("show_particles"))
                .and_then(component_bool)
        })
        .unwrap_or(true);
    map.insert(JavaString::from("show_icon"), Tag::Byte(i8::from(shown)));
    if let Some(hidden) = map.get(&JavaString::from("hidden_effect")).cloned() {
        let hidden = canon_mob_effect(&hidden);
        map.insert(JavaString::from("hidden_effect"), hidden);
    }
    Tag::Compound(map)
}
/// A consume effect's kind as `parse_consume_effect` resolves it: a bare
/// name or an empty namespace is `minecraft:`'s own.
fn consume_effect_kind(map: &horizon_core::nbt::Compound) -> Option<String> {
    let kind = map.get(&JavaString::from("type"))?;
    let Tag::String(kind) = kind else {
        return None;
    };
    let kind = kind.to_string_lossy();
    Some(match kind.split_once(':') {
        Some(("", path)) => format!("minecraft:{path}"),
        Some(_) => kind,
        None => format!("minecraft:{kind}"),
    })
}
/// A `ConsumeEffect`: dispatch on its kind before touching fields. Applied
/// effects are mob effect instances with a probability defaulting to 1;
/// removed ones are a holder set of effect ids. Every other kind, vanilla
/// or a mod's own, is an opaque payload and saves unchanged.
fn canon_consume_effect(value: &Tag) -> Tag {
    let Tag::Compound(map) = value else {
        return value.clone();
    };
    let mut map = map.clone();
    match consume_effect_kind(&map).as_deref() {
        Some("minecraft:apply_effects") => {
            if let Some(Tag::List(items)) = map.get(&JavaString::from("effects")).cloned() {
                let effects = Tag::List(
                    items
                        .iter()
                        .map(|effect| {
                            if matches!(effect, Tag::Compound(_)) {
                                canon_mob_effect(effect)
                            } else {
                                effect.clone()
                            }
                        })
                        .collect(),
                );
                map.insert(JavaString::from("effects"), effects);
            }
            float_field(&mut map, "probability", Some(1.0));
        }
        Some("minecraft:remove_effects") => {
            if let Some(effects) = map.get(&JavaString::from("effects")).cloned() {
                let effects = canon_holder_set(&effects);
                map.insert(JavaString::from("effects"), effects);
            }
        }
        Some("minecraft:play_sound") => {
            name_field(&mut map, "sound");
        }
        _ => {}
    }
    Tag::Compound(map)
}
fn canon_consume_effects(map: &mut horizon_core::nbt::Compound, name: &str) {
    if let Some(Tag::List(effects)) = map.get_mut(&JavaString::from(name)) {
        for effect in effects.iter_mut() {
            *effect = canon_consume_effect(effect);
        }
    }
}
/// An `ItemStackTemplate`: a count of one is the default and saves nothing,
/// and its components save as a patch does.
fn canon_template(value: &Tag) -> Tag {
    let Tag::Compound(map) = value else {
        return value.clone();
    };
    let mut map = map.clone();
    if let Some(count) = map.get(&JavaString::from("count")).cloned()
        && crate::properties::component_int(&count) == Some(1)
    {
        map.remove(&JavaString::from("count"));
    }
    name_field(&mut map, "id");
    if let Some(Tag::Compound(components)) = map.get(&JavaString::from("components")).cloned() {
        // `ItemStackTemplate`'s components default to the empty patch,
        // which saves nothing.
        match canonical_saved_components(components) {
            Tag::Compound(patch) if patch.is_empty() => {
                map.remove(&JavaString::from("components"));
            }
            saved => {
                map.insert(JavaString::from("components"), saved);
            }
        }
    }
    Tag::Compound(map)
}
fn canon_list(map: &mut horizon_core::nbt::Compound, name: &str, f: fn(&Tag) -> Tag) {
    if let Some(Tag::List(items)) = map.get_mut(&JavaString::from(name)) {
        items.iter_mut().for_each(|item| *item = f(item));
    }
}
/// One component value in the form its persistent codec writes. Unknown
/// components and non-compound spellings pass through unchanged.
pub fn canonical_component_value(key: &str, value: &Tag) -> Tag {
    use horizon_core::nbt::Compound;
    match key {
        "minecraft:minimum_attack_charge" | "minecraft:potion_duration_scale" => {
            crate::properties::component_float(value)
                .map_or_else(|| value.clone(), |f| Tag::Float(f.to_bits()))
        }
        "minecraft:ominous_bottle_amplifier" => {
            crate::properties::component_int(value)
                .map_or_else(|| value.clone(), Tag::Int)
        }
        "minecraft:enchantment_glint_override" => component_bool(value)
            .map_or_else(|| value.clone(), |b| Tag::Byte(i8::from(b))),
        "minecraft:attribute_modifiers" => match value {
            // `AttributeModifier`'s amount is a double; the slot defaults to `any`.
            Tag::List(entries) => Tag::List(
                entries
                    .iter()
                    .map(|entry| {
                        let Tag::Compound(map) = entry else {
                            return entry.clone();
                        };
                        let mut map = map.clone();
                        name_field(&mut map, "type");
                        name_field(&mut map, "id");
                        if let Some(amount) = map.get(&JavaString::from("amount")).cloned()
                            && let Some(amount) = canon_num_f64(&amount)
                        {
                            map.insert(
                                JavaString::from("amount"),
                                Tag::Double(amount.to_bits()),
                            );
                        }
                        if matches!(map.get(&JavaString::from("slot")), Some(Tag::String(slot)) if slot.to_string_lossy() == "any") {
                            map.remove(&JavaString::from("slot"));
                        }
                        Tag::Compound(map)
                    })
                    .collect(),
            ),
            _ => value.clone(),
        },
        "minecraft:use_remainder" => canon_template(value),
        "minecraft:suspicious_stew_effects" => match value {
            Tag::List(entries) => Tag::List(
                entries
                    .iter()
                    .map(|entry| {
                        let Tag::Compound(map) = entry else {
                            return entry.clone();
                        };
                        let mut map = map.clone();
                        name_field(&mut map, "id");
                        int_field(&mut map, "duration", Some(160));
                        Tag::Compound(map)
                    })
                    .collect(),
            ),
            _ => value.clone(),
        },
        _ => {
            let Tag::Compound(map) = value else {
                return value.clone();
            };
            let mut map: Compound = map.clone();
            match key {
                "minecraft:weapon" => {
                    int_field(&mut map, "item_damage_per_attack", Some(1));
                    float_field(&mut map, "disable_blocking_for_seconds", Some(0.0));
                }
                "minecraft:tool" => {
                    if let Some(Tag::List(rules)) = map.get_mut(&JavaString::from("rules")) {
                        for rule in rules.iter_mut() {
                            if let Tag::Compound(rule) = rule {
                                holder_field(rule, "blocks");
                                float_field(rule, "speed", None);
                                bool_field(rule, "correct_for_drops", None);
                            }
                        }
                    }
                    float_field(&mut map, "default_mining_speed", Some(1.0));
                    int_field(&mut map, "damage_per_block", Some(1));
                    bool_field(&mut map, "can_destroy_blocks_in_creative", Some(true));
                }
                "minecraft:food" => {
                    int_field(&mut map, "nutrition", None);
                    float_field(&mut map, "saturation", None);
                    bool_field(&mut map, "can_always_eat", Some(false));
                }
                "minecraft:equippable" => {
                    sound_field(&mut map, "equip_sound");
                    sound_field(&mut map, "shearing_sound");
                    holder_field(&mut map, "allowed_entities");
                    bool_field(&mut map, "dispensable", Some(true));
                    bool_field(&mut map, "swappable", Some(true));
                    bool_field(&mut map, "damage_on_hurt", Some(true));
                    bool_field(&mut map, "equip_on_interact", Some(false));
                    bool_field(&mut map, "can_be_sheared", Some(false));
                }
                "minecraft:consumable" => {
                    float_field(&mut map, "consume_seconds", Some(1.6));
                    if matches!(map.get(&JavaString::from("animation")), Some(Tag::String(a)) if a.to_string_lossy() == "eat") {
                        map.remove(&JavaString::from("animation"));
                    }
                    sound_field(&mut map, "sound");
                    bool_field(&mut map, "has_consume_particles", Some(true));
                    canon_consume_effects(&mut map, "on_consume_effects");
                    if matches!(map.get(&JavaString::from("on_consume_effects")), Some(Tag::List(e)) if e.is_empty()) {
                        map.remove(&JavaString::from("on_consume_effects"));
                    }
                }
                "minecraft:death_protection" => {
                    canon_consume_effects(&mut map, "death_effects");
                    if matches!(map.get(&JavaString::from("death_effects")), Some(Tag::List(e)) if e.is_empty())
                    {
                        map.remove(&JavaString::from("death_effects"));
                    }
                }
                "minecraft:tooltip_display" => {
                    bool_field(&mut map, "hide_tooltip", Some(false));
                    if let Some(Tag::List(hidden)) =
                        map.get_mut(&JavaString::from("hidden_components"))
                    {
                        for entry in hidden.iter_mut() {
                            if let Tag::String(id) = entry {
                                let named =
                                    horizon_world::datafix::dynamic::namespaced(&id.to_string_lossy());
                                *id = named.as_str().into();
                            }
                        }
                    }
                    if matches!(map.get(&JavaString::from("hidden_components")), Some(Tag::List(c)) if c.is_empty()) {
                        map.remove(&JavaString::from("hidden_components"));
                    }
                }
                "minecraft:container_loot" => {
                    name_field(&mut map, "loot_table");
                    long_field(&mut map, "seed", Some(0));
                }
                "minecraft:enchantable" => {
                    int_field(&mut map, "value", None);
                }
                "minecraft:repairable" => {
                    holder_field(&mut map, "items");
                }
                "minecraft:damage_resistant" => {
                    holder_field(&mut map, "types");
                }
                "minecraft:kinetic_weapon" => {
                    int_field(&mut map, "contact_cooldown_ticks", Some(10));
                    int_field(&mut map, "delay_ticks", Some(0));
                    for name in ["dismount_conditions", "knockback_conditions", "damage_conditions"] {
                        if let Some(Tag::Compound(condition)) = map.get_mut(&JavaString::from(name)) {
                            int_field(condition, "max_duration_ticks", None);
                            float_field(condition, "min_speed", Some(0.0));
                            float_field(condition, "min_relative_speed", Some(0.0));
                        }
                    }
                    float_field(&mut map, "forward_movement", Some(0.0));
                    float_field(&mut map, "damage_multiplier", Some(1.0));
                    name_field(&mut map, "sound");
                    name_field(&mut map, "hit_sound");
                }
                "minecraft:attack_range" => {
                    float_field(&mut map, "min_reach", Some(0.0));
                    float_field(&mut map, "max_reach", Some(3.0));
                    float_field(&mut map, "min_creative_reach", Some(0.0));
                    float_field(&mut map, "max_creative_reach", Some(5.0));
                    float_field(&mut map, "hitbox_margin", Some(0.3));
                    float_field(&mut map, "mob_factor", Some(1.0));
                }
                "minecraft:blocks_attacks" => {
                    float_field(&mut map, "block_delay_seconds", Some(0.0));
                    float_field(&mut map, "disable_cooldown_scale", Some(1.0));
                    holder_field(&mut map, "bypassed_by");
                    name_field(&mut map, "block_sound");
                    name_field(&mut map, "disabled_sound");
                    if let Some(Tag::List(reductions)) = map.get_mut(&JavaString::from("damage_reductions")) {
                        for reduction in reductions.iter_mut() {
                            if let Tag::Compound(reduction) = reduction {
                                float_field(reduction, "horizontal_blocking_angle", Some(90.0));
                                holder_field(reduction, "type");
                                float_field(reduction, "base", None);
                                float_field(reduction, "factor", None);
                            }
                        }
                        let is_default = reductions.len() == 1
                            && matches!(&reductions[0], Tag::Compound(one)
                                if one.len() == 2
                                    && one.get(&JavaString::from("base")) == Some(&Tag::Float(0.0f32.to_bits()))
                                    && one.get(&JavaString::from("factor")) == Some(&Tag::Float(1.0f32.to_bits())));
                        if is_default {
                            map.remove(&JavaString::from("damage_reductions"));
                        }
                    }
                    if let Some(Tag::Compound(damage)) = map.get_mut(&JavaString::from("item_damage")) {
                        float_field(damage, "threshold", None);
                        float_field(damage, "base", None);
                        float_field(damage, "factor", None);
                        let is_default = damage.get(&JavaString::from("threshold")) == Some(&Tag::Float(1.0f32.to_bits()))
                            && damage.get(&JavaString::from("base")) == Some(&Tag::Float(0.0f32.to_bits()))
                            && damage.get(&JavaString::from("factor")) == Some(&Tag::Float(1.0f32.to_bits()));
                        if is_default {
                            map.remove(&JavaString::from("item_damage"));
                        }
                    }
                }
                "minecraft:mob_visibility" => {
                    holder_field(&mut map, "targeting_entity_types");
                    float_field(&mut map, "visibility", None);
                }
                "minecraft:use_cooldown" => {
                    name_field(&mut map, "cooldown_group");
                    float_field(&mut map, "seconds", None);
                }
                "minecraft:use_effects" => {
                    bool_field(&mut map, "can_sprint", Some(false));
                    bool_field(&mut map, "interact_vibrations", Some(true));
                    float_field(&mut map, "speed_multiplier", Some(0.2));
                }
                "minecraft:attack_animation" | "minecraft:interact_animation" => {
                    if matches!(map.get(&JavaString::from("type")), Some(Tag::String(t)) if t.to_string_lossy() == "whack") {
                        map.remove(&JavaString::from("type"));
                    }
                    int_field(&mut map, "duration", Some(6));
                }
                "minecraft:potion_contents" => {
                    name_field(&mut map, "potion");
                    int_field(&mut map, "custom_color", None);
                    canon_list(&mut map, "custom_effects", canon_mob_effect);
                    if matches!(map.get(&JavaString::from("custom_effects")), Some(Tag::List(e)) if e.is_empty())
                    {
                        map.remove(&JavaString::from("custom_effects"));
                    }
                }
                "minecraft:writable_book_content" => {
                    if matches!(map.get(&JavaString::from("pages")), Some(Tag::List(p)) if p.is_empty()) {
                        map.remove(&JavaString::from("pages"));
                    }
                }
                "minecraft:custom_model_data" => {
                    if let Some(Tag::List(floats)) = map.get_mut(&JavaString::from("floats")) {
                        for f in floats.iter_mut() {
                            if let Some(v) = crate::properties::component_float(f) {
                                *f = Tag::Float(v.to_bits());
                            }
                        }
                    }
                    if let Some(Tag::List(flags)) = map.get_mut(&JavaString::from("flags")) {
                        for f in flags.iter_mut() {
                            if let Some(b) = component_bool(f) {
                                *f = Tag::Byte(i8::from(b));
                            }
                        }
                    }
                    if let Some(Tag::List(colors)) = map.get_mut(&JavaString::from("colors")) {
                        for c in colors.iter_mut() {
                            if let Some(v) = crate::properties::component_int(c) {
                                *c = Tag::Int(v);
                            }
                        }
                    }
                    // Each list is an optional codec field defaulting to
                    // empty; an empty list saves nothing.
                    for name in ["floats", "flags", "strings", "colors"] {
                        let key = JavaString::from(name);
                        if matches!(map.get(&key), Some(Tag::List(list)) if list.is_empty()) {
                            map.remove(&key);
                        }
                    }
                }
                _ => {}
            }
            Tag::Compound(map)
        }
    }
}

/// Every entry of a saved components compound in its codec's form, removals
/// (`!id`) left as they are.
fn canonical_saved_components(components: horizon_core::nbt::Compound) -> Tag {
    Tag::Compound(
        components
            .into_iter()
            .map(|(key, value)| {
                let id = key.to_string_lossy();
                let value = match id.strip_prefix('!') {
                    Some(_) => value,
                    None => canonical_component_value(&id, &value),
                };
                (key, value)
            })
            .collect(),
    )
}
/// The saved `DataComponentPatch.CODEC` compound, or None when default.
/// A filled map's empty decorations equal its prototype (`Items.mapProperties`).
pub fn encode_components(stack: &ItemStack) -> Option<Tag> {
    encode_saved_components(stack, false)
}

/// Only a saved item record propagates its disk scope to nested item records.
pub(crate) fn encode_saved_components(stack: &ItemStack, disk: bool) -> Option<Tag> {
    encode_stack_components(stack, true, disk)
}

/// Encode the extra patch for a snapshot whose typed scalar already carries damage.
/// This uses the same component codec and canonicalization as persistent stacks.
pub fn encode_extra_components(stack: &ItemStack) -> Option<Tag> {
    encode_stack_components(stack, false, false)
}

fn encode_stack_components(stack: &ItemStack, include_damage: bool, disk: bool) -> Option<Tag> {
    let mut components =
        components_tag_inner(stack.damage, stack.data(), include_damage, disk, false)?;
    // The saved patch is the decoded values re-encoded by their codecs:
    // typed numbers and omitted defaults, whatever spelling the stack held.
    if let Tag::Compound(entries) = components.clone() {
        components = canonical_saved_components(entries);
    }
    if let Some(tracker) = components.get_mut("minecraft:lodestone_tracker") {
        canonical_lodestone_tracker(tracker);
    }
    if let Some(key) = elided_prototype_key(&stack.item)
        && components
            .get(key)
            .is_some_and(|value| is_prototype_patch(key, value))
        && let Tag::Compound(entries) = &mut components
    {
        entries.remove(&JavaString::from(key));
        if entries.is_empty() {
            return None;
        }
    }
    Some(components)
}

/// LodestoneTracker.CODEC uses true when tracked is omitted.
fn canonical_lodestone_tracker(tracker: &mut Tag) {
    if let Tag::Compound(fields) = tracker {
        let tracked = JavaString::from("tracked");
        if fields.get(&tracked) == Some(&Tag::Byte(1)) {
            fields.remove(&tracked);
        }
    }
}

// These saved patches are redundant for their vanilla item prototypes.
fn elided_prototype_key(item: &str) -> Option<&'static str> {
    match item {
        "minecraft:filled_map" => Some("minecraft:map_decorations"),
        "minecraft:enchanted_book" => Some("minecraft:stored_enchantments"),
        "minecraft:writable_book" => Some("minecraft:writable_book_content"),
        "minecraft:beehive" | "minecraft:bee_nest" => Some("minecraft:block_state"),
        _ if has_empty_banner_patterns_prototype(item) => Some("minecraft:banner_patterns"),
        _ => None,
    }
}

/// `Items.BANNER` and `Items.SHIELD` both have `BannerPatternLayers.EMPTY`.
fn has_empty_banner_patterns_prototype(item: &str) -> bool {
    item == "minecraft:shield"
        || item
            .strip_prefix("minecraft:")
            .and_then(|id| id.strip_suffix("_banner"))
            .is_some_and(|color| horizon_mod_package::content::DYE_COLORS.contains(&color))
}

fn is_prototype_patch(key: &str, value: &Tag) -> bool {
    if key == "minecraft:banner_patterns" {
        return matches!(value, Tag::List(layers) if layers.is_empty());
    }
    let Tag::Compound(entries) = value else {
        return false;
    };
    // Items.WRITABLE_BOOK starts with WritableBookContent.EMPTY. Its codec
    // defaults omitted pages to an empty list.
    if key == "minecraft:writable_book_content" {
        return entries.is_empty()
            || (entries.len() == 1
                && matches!(value.get("pages"), Some(Tag::List(pages)) if pages.is_empty()));
    }
    if key == "minecraft:block_state" {
        entries.len() == 1
            && matches!(value.get("honey_level"), Some(Tag::String(level)) if level.to_string_lossy() == "0")
    } else {
        entries.is_empty()
    }
}

/// Normalize equivalent representations directly so a lossy codec cannot hide a change.
fn normalize_saved_stack(stack: &mut ItemStack) {
    let canonical_id = |id: &mut Arc<str>| {
        if let Ok(parsed) = horizon_core::identifier::Identifier::parse(id) {
            *id = parsed.to_string().into();
        }
    };
    canonical_id(&mut stack.item);
    let Some(data) = stack.extra.as_mut().map(Arc::make_mut) else {
        return;
    };
    data.wire = Wire::default();
    data.map_post_processing = None;
    if let Some(potion) = &mut data.potion {
        *potion = Arc::from(horizon_world::datafix::dynamic::namespaced(potion).as_str());
    }
    for (id, _) in &mut data.stew_effects {
        *id = Arc::from(horizon_world::datafix::dynamic::namespaced(id).as_str());
    }
    data.custom_name = data.custom_name.take().map(collapsed_text);
    for (id, _) in data
        .enchantments
        .iter_mut()
        .chain(&mut data.stored_enchantments)
    {
        canonical_id(id);
    }
    for (key, value) in &mut data.potion_extra {
        if key == "custom_effects"
            && let Tag::List(effects) = value
        {
            // `canon_mob_effect` resolves the icon from `show_particles`
            // itself, in whatever tag type it was spelled.
            effects.iter_mut().for_each(|e| *e = canon_mob_effect(e));
        } else if key == "custom_color"
            && let Some(color) = crate::properties::component_int(value)
        {
            // The saved form is an int tag (`int_field` in the potion
            // contents codec form); compare in that form.
            *value = Tag::Int(color);
        }
    }
    // The saved patch re-encodes modelled raws as their codecs write them;
    // a reloaded stack's raw is that form, so compare in that form too.
    // The typed value is re-parsed from the canonical raw, so ids and
    // sounds the codec namespaces do not stay bare beside it.
    if let Some(consumable) = &mut data.consumable {
        let consumable = Arc::make_mut(consumable);
        consumable.raw = canonical_component_value("minecraft:consumable", &consumable.raw);
        if let Some(reparsed) = ConsumableComponent::new(consumable.raw.clone()) {
            *consumable = Arc::unwrap_or_clone(reparsed);
        }
    }
    if let Some(kinetic) = &mut data.kinetic_weapon {
        *kinetic = crate::kinetic_weapon::KineticComponent::new(canonical_component_value(
            "minecraft:kinetic_weapon",
            kinetic.raw(),
        ));
    }
    data.potion_extra.sort_by(|a, b| a.0.cmp(&b.0));
    // A caller that set the raw pages directly may have left a filtered list
    // for other pages: keep one entry per page, none when all are unfiltered.
    let writable_pages = data.writable_pages.len();
    data.writable_filtered =
        normalized_writable_filtered(std::mem::take(&mut data.writable_filtered), writable_pages);
    if let Some(book) = &mut data.written {
        if book.page_tags.is_empty() {
            book.page_tags = book
                .pages
                .iter()
                .map(|page| Tag::String(page.as_str().into()))
                .collect();
        } else {
            book.page_tags = book.page_tags.iter().map(plain_component).collect();
        }
    }
    elide_prototype_fireworks(&stack.item, data);
    if data.pot_decorations.as_deref().is_some_and(all_bricks) {
        data.pot_decorations = None;
    }
    for nested in data
        .container
        .iter_mut()
        .map(|(_, stack)| stack)
        .chain(&mut data.charged)
        .chain(&mut data.bundle_contents)
        .chain(
            data.pot_decorations
                .iter_mut()
                .flat_map(|sides| sides.iter_mut().flatten()),
        )
    {
        normalize_saved_stack(nested);
    }
    if let Some(key) = elided_prototype_key(&stack.item) {
        data.other
            .retain(|(id, value)| id != key || !is_prototype_patch(key, value));
    }
    for (key, value) in &mut data.other {
        *value = canonical_component_value(key, value);
        match key.as_str() {
            "minecraft:map_decorations" => *value = canonical_other_component(key, value),
            "minecraft:minimum_attack_charge" | "minecraft:potion_duration_scale" => {
                canonical_float_tag(value);
            }
            // The save elides these codec defaults; comparison must see the
            // same forms or a reloaded stack would not match the saved one.
            "minecraft:death_protection" | "minecraft:attribute_modifiers" => {
                *value = canonical_other_component(key, value);
                crate::item_nbt::canonicalize_component_for_comparison(key, value);
            }
            "minecraft:lodestone_tracker" => canonical_lodestone_tracker(value),
            "minecraft:food" | "minecraft:use_cooldown" | "minecraft:tool" => {
                canonical_nested_number_tags(key, value);
            }
            _ => crate::item_nbt::canonicalize_component_for_comparison(key, value),
        }
    }
    // The typed death-protection effects are parsed from the raw in
    // `other`; re-parse them from its canonical form, as the consumable
    // above, so namespaced ids and sounds do not stay bare beside it.
    let death_raw = data
        .other
        .iter()
        .find(|(key, _)| key == "minecraft:death_protection")
        .map(|(_, value)| value.clone());
    if let Some(raw) = death_raw
        && let Ok(effects) = crate::items::parse_death_effects(&consume_effects_json(&raw))
    {
        data.death_protection = Some(Arc::new(effects));
    }
    data.other.sort_by(|a, b| a.0.cmp(&b.0));
    stack.tidy();
}

/// Saved patch with the loaded item's prototype available.
/// Context-free callers and the live `components_tag` view stay unchanged.
pub fn encode_components_with_items(stack: &ItemStack, items: &crate::items::Items) -> Option<Tag> {
    let mut components = encode_saved_components(stack, horizon_core::provenance::in_disk_codec())?;
    // `PatchedDataComponentMap` holds no value equal to the item's prototype
    // (`applyPatch` on the way in, `set` after): the saved patch against the
    // loaded prototype drops them all, removals of components it lacks too.
    if let Some(prototype) = items.component_defaults.get(&*stack.item)
        && let Tag::Compound(entries) = &mut components
    {
        prototype_patch_for_item(&stack.item, entries, prototype);
        return (!entries.is_empty()).then_some(Tag::Compound(entries.clone()));
    }
    let Some(prototype) = items.get(&stack.item) else {
        return Some(components);
    };
    // PatchedDataComponentMap.set removes values equal to the prototype.
    let same_stack_size = prototype
        .components
        .iter()
        .any(|id| id == "minecraft:max_stack_size")
        && matches!(components.get("minecraft:max_stack_size"), Some(Tag::Int(size))
            if *size > 0 && *size as u32 == prototype.max_stack);
    // A durable prototype carries DAMAGE 0 (`Item.Properties.durability`), so the
    // explicit zero `components_tag` keeps for a stack-declared MAX_DAMAGE equals it.
    // A pack's MAX_DAMAGE-only or pre-damaged prototype has no such value.
    let same_damage = prototype.damage == 0
        && prototype
            .components
            .iter()
            .any(|id| id == "minecraft:damage")
        && matches!(components.get("minecraft:damage"), Some(Tag::Int(0)));
    if let Tag::Compound(entries) = &mut components {
        if same_stack_size {
            entries.remove(&JavaString::from("minecraft:max_stack_size"));
        }
        if same_damage {
            entries.remove(&JavaString::from("minecraft:damage"));
        }
        if entries.is_empty() {
            return None;
        }
    }
    Some(components)
}
/// `encode_components` from the damage value and extra components.
pub fn components_tag(damage: u32, data: Option<&StackData>) -> Option<Tag> {
    components_tag_inner(damage, data, true, false, true)
}

fn components_tag_inner(
    damage: u32,
    data: Option<&StackData>,
    include_damage: bool,
    disk: bool,
    live: bool,
) -> Option<Tag> {
    let template = |stack: &ItemStack| template_tag(stack, disk, live);
    let mut entries: Vec<(&str, Tag)> = Vec::new();
    // Explicit damage patches survive even at zero; a custom max damage can
    // also make its saved zero meaningful.
    if include_damage
        && (damage > 0
            || data.is_some_and(|data| {
                data.damage_set
                    || (data.explicit_zero_damage && data.other("minecraft:max_damage").is_some())
            }))
    {
        entries.push(("minecraft:damage", Tag::Int(damage as i32)));
    }
    if let Some(d) = data {
        if !d.enchantments.is_empty() {
            entries.push(("minecraft:enchantments", levels_tag(&d.enchantments)));
        }
        if !d.stored_enchantments.is_empty() {
            entries.push((
                "minecraft:stored_enchantments",
                levels_tag(&d.stored_enchantments),
            ));
        }
        if d.repair_cost > 0 {
            entries.push(("minecraft:repair_cost", Tag::Int(d.repair_cost as i32)));
        }
        if let Some(name) = &d.custom_name {
            entries.push(("minecraft:custom_name", name.clone()));
        }
        if let Some(consumable) = &d.consumable {
            entries.push(("minecraft:consumable", consumable.raw.clone()));
        }
        if let Some(kinetic) = &d.kinetic_weapon {
            entries.push(("minecraft:kinetic_weapon", kinetic.raw().clone()));
        }
        if d.potion.is_some() || !d.potion_extra.is_empty() {
            let potion = d
                .potion
                .as_ref()
                .map(|p| ("potion", Tag::String((&**p).into())));
            let extra = d.potion_extra.iter().map(|(k, v)| (k.as_str(), v.clone()));
            entries.push((
                "minecraft:potion_contents",
                Tag::compound(potion.into_iter().chain(extra)),
            ));
        }
        if let Some(trim) = &d.trim {
            entries.push(("minecraft:trim", trim::to_nbt(trim)));
        }
        if let Some(id) = d.map_id {
            entries.push(("minecraft:map_id", Tag::Int(id)));
        }
        if !d.banner_patterns.is_empty() {
            entries.push((
                "minecraft:banner_patterns",
                crate::banner_layer::layers_to_nbt(&d.banner_patterns),
            ));
        }
        if let Some(color) = &d.base_color {
            entries.push(("minecraft:base_color", Tag::String((&**color).into())));
        }
        // Filterable values are saved as {raw: ..}, with the filtered half
        // alongside when a page has one (`Filterable.codec`'s record form).
        let raw = |t: Tag| Tag::compound([("raw", t)]);
        if !d.writable_pages.is_empty() {
            let pages = d
                .writable_pages
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let raw = raw(Tag::String(p.as_str().into()));
                    match writable_filtered_at(&d.writable_filtered, i) {
                        Some(filtered) => Tag::compound([
                            ("raw", Tag::String(p.as_str().into())),
                            ("filtered", Tag::String(filtered.into())),
                        ]),
                        None => raw,
                    }
                })
                .collect();
            entries.push((
                "minecraft:writable_book_content",
                Tag::compound([("pages", Tag::List(pages))]),
            ));
        }
        if let Some(w) = &d.written {
            entries.push(("minecraft:written_book_content", written_book_tag(w)));
        }
        if let Some((flight, explosions)) = &d.fireworks {
            let mut fields = Vec::new();
            if *flight != 0 {
                fields.push(("flight_duration", Tag::Byte(*flight as i8)));
            }
            if !explosions.is_empty() {
                fields.push((
                    "explosions",
                    Tag::List(explosions.iter().map(explosion_tag).collect()),
                ));
            }
            entries.push(("minecraft:fireworks", Tag::compound(fields)));
        }
        if let Some(e) = &d.firework_explosion {
            entries.push(("minecraft:firework_explosion", explosion_tag(e)));
        }
        if let Some(color) = d.dyed_color {
            entries.push(("minecraft:dyed_color", Tag::Int(color)));
        }
        if let Some(sides) = &d.pot_decorations {
            let mut sherds = Vec::new();
            for (name, side) in ["back", "left", "right", "front"].iter().zip(sides.iter()) {
                if let Some(stack) = side {
                    sherds.push((*name, template(stack)));
                }
            }
            entries.push(("minecraft:pot_decorations", Tag::compound(sherds)));
        }
        if !d.bundle_contents.is_empty() {
            entries.push((
                "minecraft:bundle_contents",
                Tag::List(d.bundle_contents.iter().map(template).collect()),
            ));
        }
        if !d.stew_effects.is_empty() {
            entries.push((
                "minecraft:suspicious_stew_effects",
                Tag::List(
                    d.stew_effects
                        .iter()
                        .map(|(id, duration)| {
                            // The codec leaves out the default duration (160).
                            let mut e = vec![("id", Tag::String((&**id).into()))];
                            if *duration != 160 {
                                e.push(("duration", Tag::Int(*duration)));
                            }
                            Tag::compound(e)
                        })
                        .collect(),
                ),
            ));
        }
        // minecraft:map_post_processing is transient: ItemStack.CODEC never
        // saves it (only the network carries it).
        if !d.charged.is_empty() {
            entries.push((
                "minecraft:charged_projectiles",
                Tag::List(d.charged.iter().map(template).collect()),
            ));
        }
        if d.ominous_banner {
            let layer = |pattern: &str, color: &str| {
                Tag::compound([
                    (
                        "pattern",
                        Tag::String(format!("minecraft:{pattern}").as_str().into()),
                    ),
                    ("color", Tag::String(color.into())),
                ])
            };
            entries.push((
                "minecraft:banner_patterns",
                Tag::List(OMINOUS_LAYERS.iter().map(|(p, c)| layer(p, c)).collect()),
            ));
            if d.other("minecraft:tooltip_display").is_none() {
                entries.push(("minecraft:tooltip_display", ominous_tooltip_display()));
            }
            entries.push((
                "minecraft:item_name",
                Tag::compound([(
                    "translate",
                    Tag::String("block.minecraft.ominous_banner".into()),
                )]),
            ));
            entries.push(("minecraft:rarity", Tag::String("uncommon".into())));
        }
        if let Some(a) = d.ominous_amplifier {
            entries.push(("minecraft:ominous_bottle_amplifier", Tag::Int(i32::from(a))));
        }
        if !d.container.is_empty() {
            let slots = d
                .container
                .iter()
                .map(|(slot, stack)| {
                    Tag::compound([
                        ("slot", Tag::Int(i32::from(*slot))),
                        ("item", template(stack)),
                    ])
                })
                .collect();
            entries.push(("minecraft:container", Tag::List(slots)));
        }
    }
    let mut out: horizon_core::nbt::Compound = entries
        .into_iter()
        .map(|(k, v)| (JavaString::from(k), v))
        .collect();
    if let Some(d) = data {
        for (k, v) in &d.other {
            out.entry(JavaString::from(k.as_str()))
                .or_insert_with(|| canonical_other_component(k, v));
        }
    }
    (!out.is_empty()).then_some(Tag::Compound(out))
}
/// The ASCII bytes of an NBT key, in `buf`. Every component ID is ASCII; a key
/// with any other unit cannot be one of them and needs no comparison.
fn ascii_key<'a>(key: &JavaString, buf: &'a mut [u8; 64]) -> Option<&'a str> {
    let units = &key.0;
    if units.len() > buf.len() {
        return None;
    }
    for (slot, &unit) in buf.iter_mut().zip(units) {
        if unit > 0x7f {
            return None;
        }
        *slot = unit as u8;
    }
    std::str::from_utf8(&buf[..units.len()]).ok()
}
/// The saved tags of the component IDs `decode_components` models, found in one
/// pass over the compound. Reading them one at a time built a key and walked the
/// tree for every ID, present or not, and most items carry one or two.
#[derive(Default)]
struct Seen<'a> {
    damage: Option<&'a Tag>,
    potion_contents: Option<&'a Tag>,
    enchantments: Option<&'a Tag>,
    stored_enchantments: Option<&'a Tag>,
    repair_cost: Option<&'a Tag>,
    custom_name: Option<&'a Tag>,
    map_id: Option<&'a Tag>,
    banner_patterns: Option<&'a Tag>,
    base_color: Option<&'a Tag>,
    writable_book_content: Option<&'a Tag>,
    written_book_content: Option<&'a Tag>,
    fireworks: Option<&'a Tag>,
    firework_explosion: Option<&'a Tag>,
    dyed_color: Option<&'a Tag>,
    pot_decorations: Option<&'a Tag>,
    bundle_contents: Option<&'a Tag>,
    suspicious_stew: Option<&'a Tag>,
    map_post_processing: Option<&'a Tag>,
    charged_projectiles: Option<&'a Tag>,
    container: Option<&'a Tag>,
    item_name: Option<&'a Tag>,
    amplifier: Option<&'a Tag>,
    trim: Option<&'a Tag>,
}
impl<'a> Seen<'a> {
    fn read(c: &'a Tag) -> Self {
        let Tag::Compound(map) = c else {
            return Self::default();
        };
        let mut seen = Self::default();
        let mut buf = [0u8; 64];
        for (key, value) in map {
            match ascii_key(key, &mut buf) {
                Some("minecraft:damage") => seen.damage = Some(value),
                Some("minecraft:potion_contents") => seen.potion_contents = Some(value),
                Some("minecraft:enchantments") => seen.enchantments = Some(value),
                Some("minecraft:stored_enchantments") => seen.stored_enchantments = Some(value),
                Some("minecraft:repair_cost") => seen.repair_cost = Some(value),
                Some("minecraft:custom_name") => seen.custom_name = Some(value),
                Some("minecraft:map_id") => seen.map_id = Some(value),
                Some("minecraft:banner_patterns") => seen.banner_patterns = Some(value),
                Some("minecraft:base_color") => seen.base_color = Some(value),
                Some("minecraft:writable_book_content") => seen.writable_book_content = Some(value),
                Some("minecraft:written_book_content") => seen.written_book_content = Some(value),
                Some("minecraft:fireworks") => seen.fireworks = Some(value),
                Some("minecraft:firework_explosion") => seen.firework_explosion = Some(value),
                Some("minecraft:dyed_color") => seen.dyed_color = Some(value),
                Some("minecraft:pot_decorations") => seen.pot_decorations = Some(value),
                Some("minecraft:bundle_contents") => seen.bundle_contents = Some(value),
                Some("minecraft:suspicious_stew_effects") => seen.suspicious_stew = Some(value),
                Some("minecraft:map_post_processing") => seen.map_post_processing = Some(value),
                Some("minecraft:charged_projectiles") => seen.charged_projectiles = Some(value),
                Some("minecraft:container") => seen.container = Some(value),
                Some("minecraft:item_name") => seen.item_name = Some(value),
                Some("minecraft:ominous_bottle_amplifier") => seen.amplifier = Some(value),
                Some("minecraft:trim") => seen.trim = Some(value),
                _ => {}
            }
        }
        seen
    }
}
/// Damage and extra components from a stack's `components` compound.
pub fn decode_components(components: Option<&Tag>) -> (u32, Option<Arc<StackData>>) {
    decode_component_patch(components, None, false)
}

fn decode_component_patch(
    components: Option<&Tag>,
    item: Option<&str>,
    disk: bool,
) -> (u32, Option<Arc<StackData>>) {
    let Some(c) = components else {
        return (0, None);
    };
    // A patch written by hand (command SNBT, a nested template's
    // `components`) may abbreviate `minecraft:`; vanilla's patch-key codec
    // parses the key as an identifier with the default namespace, so
    // `{max_stack_size:32}` is `minecraft:max_stack_size`. Saved and wire
    // patches always carry the namespace and are left untouched.
    let normalized;
    let c = match c {
        Tag::Compound(map)
            if map.keys().any(|k| {
                let key = k.to_string_lossy();
                let id = key.strip_prefix('!').unwrap_or(&key);
                !id.is_empty() && horizon_world::datafix::dynamic::namespaced(id) != id
            }) =>
        {
            normalized = Tag::Compound(
                map.iter()
                    .map(|(k, v)| {
                        let key = k.to_string_lossy();
                        let (bang, id) = match key.strip_prefix('!') {
                            Some(rest) => ("!", rest),
                            None => ("", key.as_str()),
                        };
                        let key = if id.is_empty() {
                            JavaString::from(key.as_str())
                        } else {
                            let id = horizon_world::datafix::dynamic::namespaced(id);
                            JavaString::from(format!("{bang}{id}").as_str())
                        };
                        (key, v.clone())
                    })
                    .collect(),
            );
            &normalized
        }
        other => other,
    };
    let seen = Seen::read(c);
    let template = |tag: &Tag| decode_template(tag, disk);
    // NbtOps.getNumberValue supplies a boxed number; Codec.INT truncates its value.
    let damage = horizon_world::datafix::dynamic::as_int(seen.damage, 0).max(0) as u32;
    let potion = match seen.potion_contents {
        Some(Tag::String(s)) => Some(Arc::from(s.to_string_lossy().as_str())),
        Some(t) => t
            .get("potion")
            .and_then(string)
            .map(|s| Arc::from(s.as_str())),
        None => None,
    };
    let potion_extra = match seen.potion_contents {
        Some(Tag::Compound(map)) => map
            .iter()
            .filter(|(k, _)| k.to_string_lossy() != "potion")
            .map(|(k, v)| (k.to_string_lossy(), v.clone()))
            .collect(),
        _ => Vec::new(),
    };
    let (writable_pages, writable_filtered) = seen
        .writable_book_content
        .map_or_else(|| (Vec::new(), Vec::new()), writable_pages_from_tag);
    let mut data = StackData {
        damage_set: damage == 0 && c.get("minecraft:damage").is_some(),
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
        map_id: seen.map_id.and_then(crate::properties::component_int),
        banner_patterns: crate::banner_layer::layers_from_nbt(c.get("minecraft:banner_patterns")),
        base_color: c
            .get("minecraft:base_color")
            .and_then(string)
            .map(|s| Arc::from(s.as_str())),
        writable_pages,
        writable_filtered,
        written: seen.written_book_content.map(written_book_from_tag),
        fireworks: seen.fireworks.map(|f| {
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
        firework_explosion: seen.firework_explosion.map(explosion_from),
        dyed_color: seen
            .dyed_color
            .and_then(horizon_core::color::rgb_color_from_tag),
        pot_decorations: seen
            .pot_decorations
            .map(|p| {
                let side = |name: &str| p.get(name).and_then(template);
                Box::new([side("back"), side("left"), side("right"), side("front")])
            })
            .filter(|sides| !all_bricks(sides)),
        bundle_contents: match seen.bundle_contents {
            Some(Tag::List(list)) => list.iter().filter_map(template).collect(),
            _ => Vec::new(),
        },
        stew_effects: match seen.suspicious_stew {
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
        map_post_processing: match seen.map_post_processing {
            Some(Tag::String(s)) => Some(u8::from(s.to_string_lossy() != "lock")),
            Some(t) => int(t).map(|v| v.clamp(0, 1) as u8),
            None => None,
        },
        charged: match seen.charged_projectiles {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|tag| crate::item_nbt::decode_item(tag, |_| None, disk))
                .collect(),
            _ => Vec::new(),
        },
        container: match seen.container {
            // `ItemContainerContents` is an indexed list: a repeated slot
            // overwrites the earlier entry, and `asSlots` writes the result in
            // slot order.
            Some(Tag::List(list)) => {
                let mut slots = BTreeMap::new();
                for entry in list {
                    let Some(slot) = entry.get("slot").and_then(int) else {
                        continue;
                    };
                    let Some(item) = entry.get("item").and_then(template) else {
                        continue;
                    };
                    let slot = slot.clamp(0, 255) as u8;
                    if item.is_empty() {
                        // `container` holds non-empty slots only; an air
                        // template clears the slot instead of being saved.
                        slots.remove(&slot);
                        continue;
                    }
                    slots.insert(slot, item);
                }
                slots.into_iter().collect()
            }
            _ => Vec::new(),
        },
        ominous_banner: seen
            .item_name
            .and_then(|n| n.get("translate"))
            .and_then(string)
            .as_deref()
            == Some("block.minecraft.ominous_banner")
            && matches!(
                seen.banner_patterns,
                Some(Tag::List(layers)) if layers.len() == OMINOUS_LAYERS.len()),
        ominous_amplifier: seen
            .amplifier
            .and_then(crate::properties::component_int)
            .filter(|v| (0..=4).contains(v))
            .map(|v| v as u8),
        trim: seen.trim.and_then(trim::from_nbt),
        bundle_selected: BundleSelected::default(),
        other: Vec::new(),
        wire: Wire::default(),
    };
    if let Tag::Compound(map) = c {
        for (k, v) in map {
            let key = k.to_string_lossy();
            // These modelled components can use a raw marker for an explicit
            // empty value. Do not keep one for the item's own prototype (or
            // confuse it with a `!` removal).
            if matches!(
                key.as_str(),
                "minecraft:banner_patterns" | "minecraft:writable_book_content"
            ) && item.and_then(elided_prototype_key) == Some(key.as_str())
                && is_prototype_patch(&key, v)
            {
                continue;
            }
            if MODELLED.contains(&key.as_str())
                && key != "minecraft:damage"
                && !data.sets_component(&key)
            {
                // An empty typed container keeps the raw list in `other` so
                // an unrepresented or malformed patch round-trips. Drop the
                // entries the decoder did represent, including air entries
                // that cleared a slot, so the encoder cannot write them back.
                let value = if key == "minecraft:container" {
                    match v {
                        Tag::List(list) => Tag::List(
                            list.iter()
                                .filter(|entry| {
                                    entry.get("slot").and_then(int).is_none()
                                        || entry.get("item").and_then(template).is_none()
                                })
                                .cloned()
                                .collect(),
                        ),
                        _ => canonical_other_component(&key, v),
                    }
                } else {
                    canonical_other_component(&key, v)
                };
                data.other.push((key.clone(), value));
            }
            let ominous_part = data.ominous_banner
                && (matches!(key.as_str(), "minecraft:item_name" | "minecraft:rarity")
                    || (key == "minecraft:tooltip_display" && v == &ominous_tooltip_display()));
            // An explicitly empty stored_enchantments still counts as present
            // (`ItemStack.has`); the list is modelled, so keep a marker.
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

/// `decode_components` with the item id known, so a component value equal to
/// the item's prototype is left out the way `PatchedDataComponentMap.applyPatch`
/// leaves it out of the patch.
pub fn decode_components_for_item(
    item: &str,
    components: Option<&Tag>,
) -> (u32, Option<Arc<StackData>>) {
    decode_stack_components(item, components, false)
}

pub(crate) fn decode_stack_components(
    item: &str,
    components: Option<&Tag>,
    disk: bool,
) -> (u32, Option<Arc<StackData>>) {
    let (damage, mut extra) = decode_component_patch(components, Some(item), disk);
    if let Some(data) = extra.as_mut().map(Arc::make_mut) {
        elide_prototype_fireworks(item, data);
        if data.is_empty() {
            extra = None;
        }
    }
    (damage, extra)
}

/// The item prototypes of one game, by item id (`Items::component_defaults`).
pub type ItemPrototypes = std::collections::HashMap<String, horizon_core::nbt::Compound>;

/// A saved stack as the game that owns `prototypes` takes it in (`ItemStack.CODEC`
/// decodes through `applyPatch`): [`drop_prototype_values`] against its item's prototype.
/// True when something left the patch.
pub fn clean_stack(stack: &mut ItemStack, prototypes: &ItemPrototypes) -> bool {
    prototypes
        .get(&*stack.item)
        .is_some_and(|prototype| drop_prototype_values(stack, prototype))
}

/// [`clean_stack`] on each of `stacks`; true when one changed.
pub fn clean_stacks<'a>(
    stacks: impl IntoIterator<Item = &'a mut ItemStack>,
    prototypes: &ItemPrototypes,
) -> bool {
    stacks.into_iter().fold(false, |changed, stack| {
        clean_stack(stack, prototypes) | changed
    })
}

/// `PatchedDataComponentMap.applyPatch` and `set`: a component whose value
/// equals the item's `prototype` (`Items::component_defaults`) is no part of
/// the stack's patch, nor is the removal of a component it lacks. Differing
/// values and removals of its own components stay. Call this where a
/// stack is built with the item registry at hand. The context-free codecs
/// have no prototype to compare against. True when something left the patch.
pub fn drop_prototype_values(
    stack: &mut ItemStack,
    prototype: &horizon_core::nbt::Compound,
) -> bool {
    let Some(Tag::Compound(mut patch)) = components_tag(stack.damage, stack.data()) else {
        return false;
    };
    if !prototype_patch_for_item(&stack.item, &mut patch, prototype) {
        return false;
    }
    let old = stack.extra.take();
    let patch = (!patch.is_empty()).then_some(Tag::Compound(patch));
    (stack.damage, stack.extra) = decode_components_for_item(&stack.item, patch.as_ref());
    // Runtime-only state is not part of the saved patch.
    if let Some(old) = old
        && (old.map_post_processing.is_some()
            || old.bundle_selected.0 != BundleSelected::default().0)
    {
        let data = stack.data_mut();
        data.map_post_processing = old.map_post_processing;
        data.bundle_selected = old.bundle_selected;
    }
    true
}

/// The scale `potion_duration_scale()` falls back to with no patch entry:
/// the vanilla per-item default, whatever a pack prototype says.
fn vanilla_potion_duration_scale(item: &str) -> f32 {
    match item {
        "minecraft:tipped_arrow" => 0.125,
        "minecraft:lingering_potion" => 0.25,
        _ => 1.0,
    }
}
fn potion_scale_differs_from_vanilla(item: &str, value: &Tag) -> bool {
    crate::properties::component_float(value)
        .is_some_and(|f| f.to_bits() != vanilla_potion_duration_scale(item).to_bits())
}
fn potion_scale_to_keep(item: &str, patch: &horizon_core::nbt::Compound) -> Option<Tag> {
    patch
        .get(&JavaString::from("minecraft:potion_duration_scale"))
        .filter(|value| potion_scale_differs_from_vanilla(item, value))
        .cloned()
}
/// [`prototype_patch`] for one item, keeping an explicit
/// `potion_duration_scale` that differs from the vanilla fallback: a pack
/// prototype may carry that same value, but the reader restores the
/// vanilla fallback, not the pack's, when the patch entry is gone.
pub(crate) fn prototype_patch_for_item(
    item: &str,
    patch: &mut horizon_core::nbt::Compound,
    prototype: &horizon_core::nbt::Compound,
) -> bool {
    let before = patch.clone();
    let keep = potion_scale_to_keep(item, patch);
    prototype_patch(patch, prototype);
    if let Some(value) = keep {
        patch.insert(JavaString::from("minecraft:potion_duration_scale"), value);
    }
    *patch != before
}

/// The `applyPatch` rule on a saved patch: drop each value equal to the
/// prototype's, and each removal of a component the prototype lacks. True
/// when something was dropped.
pub fn prototype_patch(
    patch: &mut horizon_core::nbt::Compound,
    prototype: &horizon_core::nbt::Compound,
) -> bool {
    let before = patch.len();
    patch.retain(|key, value| keep_patch_entry(key, value, Some(prototype)));
    patch.len() != before
}

fn keep_patch_entry(
    key: &JavaString,
    value: &Tag,
    prototype: Option<&horizon_core::nbt::Compound>,
) -> bool {
    let id = key.to_string_lossy();
    if let Some(removed) = id.strip_prefix('!') {
        return prototype.is_some_and(|p| p.contains_key(&JavaString::from(removed)));
    }
    prototype
        .and_then(|p| p.get(key))
        .is_none_or(|default| !same_component_value(&id, value, default))
}

/// `ItemStack.applyComponentsAndValidate`: commit a patch only when the
/// resulting components and the original count pass `validateStrict`.
pub fn apply_components_and_validate(
    stack: &mut ItemStack,
    patch: &horizon_core::nbt::Compound,
    items: &crate::items::Items,
) {
    let Ok(patch) = component_values::decode_live_patch(patch, &items.component_registry) else {
        return;
    };
    let prototype = items.component_defaults.get(&*stack.item);
    let mut merged = match components_tag(stack.damage, stack.data()) {
        Some(Tag::Compound(components)) => components,
        _ => Default::default(),
    };
    let replaces_bundle = patch.contains_key(&JavaString::from("minecraft:bundle_contents"))
        || patch.contains_key(&JavaString::from("!minecraft:bundle_contents"));
    let replaces_post_processing = patch
        .contains_key(&JavaString::from("minecraft:map_post_processing"))
        || patch.contains_key(&JavaString::from("!minecraft:map_post_processing"));
    for (key, value) in patch {
        let id = key.to_string_lossy();
        let opposite = match id.strip_prefix('!') {
            Some(id) => JavaString::from(id),
            None => JavaString::from(format!("!{id}").as_str()),
        };
        merged.remove(&opposite);
        if keep_patch_entry(&key, &value, prototype)
            || (id == "minecraft:potion_duration_scale"
                && potion_scale_differs_from_vanilla(&stack.item, &value))
        {
            merged.insert(key, value);
        } else {
            merged.remove(&key);
        }
    }
    let tag = Tag::Compound(merged);
    let (damage, extra) = decode_components_for_item(&stack.item, Some(&tag));
    let mut candidate = ItemStack {
        item: stack.item.clone(),
        count: stack.count,
        damage,
        extra,
        stack_id: stack.stack_id,
    };
    if let Some(old) = stack.data() {
        if let Some(post_processing) = old.map_post_processing
            && !replaces_post_processing
        {
            candidate.data_mut().map_post_processing = Some(post_processing);
        }
        if old.bundle_selected.0 != BundleSelected::default().0 && !replaces_bundle {
            candidate.data_mut().bundle_selected = old.bundle_selected;
        }
    }
    if validate_strict(&candidate, items) {
        *stack = candidate;
    }
}

/// `ItemStack.validateComponents`' contained-stack rules, in vanilla's
/// order: `minecraft:container` sizes (in slot order, as
/// `ItemContainerContents.nonEmptyItems` iterates them),
/// `minecraft:bundle_contents` sizes then its weight,
/// `minecraft:charged_projectiles` sizes. The message is vanilla's
/// (`ItemStack.validateContainedItemSizes`, and
/// `BundleContents.computeContentWeight`'s overflow error). Only the
/// immediate templates are checked: `ItemStackTemplate.create` validates
/// a child when the template becomes a stack.
pub fn strict_contained_violation(
    stack: &ItemStack,
    items: &crate::items::Items,
) -> Option<String> {
    let data = stack.data()?;
    let oversized = |child: &ItemStack| {
        let max = child.max_stack_size(items);
        (child.count > max).then(|| {
            format!(
                "Item stack with count of {} was larger than maximum: {}",
                child.count, max
            )
        })
    };
    let mut slots: Vec<&(u8, ItemStack)> = data.container.iter().collect();
    slots.sort_by_key(|(slot, _)| *slot);
    for (_, child) in slots {
        if let Some(message) = oversized(child) {
            return Some(message);
        }
    }
    for child in &data.bundle_contents {
        if let Some(message) = oversized(child) {
            return Some(message);
        }
    }
    if !crate::bundle::valid_contents_weight(items, &data.bundle_contents) {
        return Some("Excessive total bundle weight".to_owned());
    }
    for child in &data.charged {
        if let Some(message) = oversized(child) {
            return Some(message);
        }
    }
    None
}

/// `ItemStack.validateStrict`: check the effective size, durability and
/// contained stacks before accepting an edited stack.
fn validate_strict(stack: &ItemStack, items: &crate::items::Items) -> bool {
    let max = stack.max_stack_size(items);
    stack.count <= max
        && (max <= 1 || !stack.carries_component(items.get(&stack.item), "minecraft:max_damage"))
        && strict_contained_violation(stack, items).is_none()
}

/// Whether two values of component `key` are equal as its codec reads them.
/// The scalar number components decode with `Codec.INT` / `Codec.FLOAT`
/// (`Number.intValue`, `floatValue`): a loaded prototype keeps JSON's
/// narrowest tag (`250` is a short) and `250.5f` decodes to 250. The break
/// sound's registry reference accepts the default namespace and `use_effects`
/// compares decoded fields. Other components compare as their codecs save
/// them ([`canonical_component_value`]).
pub fn same_component_value(key: &str, a: &Tag, b: &Tag) -> bool {
    let int = |tag: &Tag| match tag {
        Tag::Byte(v) => Some(i32::from(*v)),
        Tag::Short(v) => Some(i32::from(*v)),
        Tag::Int(v) => Some(*v),
        // Java's `long.intValue` wraps; `(int)` of a float or double saturates.
        Tag::Long(v) => Some(*v as i32),
        Tag::Float(bits) => Some(f32::from_bits(*bits) as i32),
        Tag::Double(bits) => Some(f64::from_bits(*bits) as i32),
        _ => None,
    };
    let float = |tag: &Tag| match tag {
        Tag::Float(bits) => Some(f32::from_bits(*bits)),
        Tag::Double(bits) => Some(f64::from_bits(*bits) as f32),
        Tag::Long(v) => Some(*v as f32),
        _ => int(tag).map(|v| v as f32),
    };
    match key {
        "minecraft:damage"
        | "minecraft:max_damage"
        | "minecraft:max_stack_size"
        | "minecraft:repair_cost"
        | "minecraft:map_id"
        | "minecraft:ominous_bottle_amplifier" => {
            matches!((int(a), int(b)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:minimum_attack_charge" => {
            matches!((float(a), float(b)), (Some(a), Some(b)) if a == b)
        }
        "minecraft:potion_duration_scale" => {
            a == b
                || matches!((float(a), float(b)), (Some(a), Some(b)) if a.to_bits() == b.to_bits())
        }
        "minecraft:food"
        | "minecraft:use_cooldown"
        | "minecraft:tool"
        | "minecraft:attribute_modifiers"
        | "minecraft:potion_contents" => {
            if a == b {
                return true;
            }
            let (mut a, mut b) = (a.clone(), b.clone());
            canonical_nested_number_tags(key, &mut a);
            canonical_nested_number_tags(key, &mut b);
            a == b || canonical_component_value(key, &a) == canonical_component_value(key, &b)
        }
        "minecraft:break_sound" => a == b || component_values::identifier_equal(Some(a), Some(b)),
        "minecraft:use_effects" => matches!(
            (ingredient_components::use_effects(a), ingredient_components::use_effects(b)),
            (Ok(a), Ok(b)) if a == b
        ),
        // Equal as the codec reads them: a double where the prototype holds
        // a float, a spelled-out default, or a one-element holder list are
        // the same value once both sides save alike.
        _ => canonical_component_value(key, a) == canonical_component_value(key, b),
    }
}

/// The stack's effective components (`ItemStack.getComponents`): the
/// prototype with the stack's patch over it, its removals taken out.
pub fn effective_components(
    stack: &ItemStack,
    prototype: Option<&horizon_core::nbt::Compound>,
) -> horizon_core::nbt::Compound {
    let mut components = prototype.cloned().unwrap_or_default();
    if let Some(Tag::Compound(patch)) = encode_components(stack) {
        for (key, value) in patch {
            match key.to_string_lossy().strip_prefix('!') {
                Some(removed) => {
                    components.remove(&JavaString::from(removed));
                }
                None => {
                    components.insert(key, value);
                }
            }
        }
    }
    components
}

/// `PatchedDataComponentMap.applyPatch` leaves a component out of the patch
/// when it equals the item prototype. `Items.FIREWORK_ROCKET` carries
/// `Fireworks(1, [])`, so that exact value is the prototype's, not the
/// stack's; the same value on any other item is the stack's own component.
pub(crate) fn elide_prototype_fireworks(item: &str, data: &mut StackData) {
    if item == "minecraft:firework_rocket" && data.fireworks == Some((1, Vec::new())) {
        data.fireworks = None;
    }
}

/// The `[id=value,...]` component list of an item argument (`ItemParser`)
/// as a `components` compound, retaining `!id` removal patches.
pub fn command_components(text: &str) -> Result<Tag, String> {
    let inner = text
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .ok_or("expected '['")?;
    let mut entries = horizon_core::nbt::Compound::new();
    let mut rest = inner.trim_start();
    while !rest.is_empty() {
        let end = rest.find(['=', ',']).unwrap_or(rest.len());
        let key = rest[..end].trim();
        rest = &rest[end..];
        if let Some(value) = rest.strip_prefix('=') {
            let (tag, used) = horizon_core::nbt::parse_snbt(value)?;
            let id = horizon_world::datafix::dynamic::namespaced(key);
            entries.insert(JavaString::from(id.as_str()), tag);
            rest = &value[used..];
        } else if let Some(key) = key.strip_prefix('!') {
            let id = format!("!{}", horizon_world::datafix::dynamic::namespaced(key));
            entries.insert(
                JavaString::from(id.as_str()),
                Tag::compound([] as [(&str, Tag); 0]),
            );
        } else {
            return Err("expected '='".to_string());
        }
        rest = rest.trim_start();
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_start();
    }
    Ok(Tag::Compound(entries))
}
#[cfg(test)]
mod tests;

#[cfg(test)]
mod carried_component_tests {
    use super::*;

    #[test]
    fn saved_nested_numbers_use_their_component_codec_types() {
        let stack = parse_stack(r#"
            {id:"minecraft:stick",count:1,components:{
                "minecraft:food":{nutrition:3,saturation:0.25d},
                "minecraft:use_cooldown":{seconds:2,cooldown_group:"example:group"},
                "minecraft:tool":{default_mining_speed:2,rules:[{blocks:"minecraft:stone",speed:4d}]},
                "minecraft:attribute_modifiers":[{type:"minecraft:attack_damage",id:"example:bonus",amount:3,operation:"add_value",slot:"any"}],
                "minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",duration:20,amplifier:200}]}
            }}
        "#).unwrap().unwrap();
        let saved = encode_components(&stack).unwrap();
        let get = |id| saved.get(id).unwrap();
        assert_eq!(
            get("minecraft:food").get("saturation"),
            Some(&Tag::Float(0.25_f32.to_bits()))
        );
        assert_eq!(get("minecraft:food").get("nutrition"), Some(&Tag::Int(3)));
        assert_eq!(
            get("minecraft:use_cooldown").get("seconds"),
            Some(&Tag::Float(2.0_f32.to_bits()))
        );
        let tool = get("minecraft:tool");
        assert_eq!(
            tool.get("default_mining_speed"),
            Some(&Tag::Float(2.0_f32.to_bits()))
        );
        let Some(Tag::List(rules)) = tool.get("rules") else {
            panic!("tool rules")
        };
        assert_eq!(rules[0].get("speed"), Some(&Tag::Float(4.0_f32.to_bits())));
        let Tag::List(modifiers) = get("minecraft:attribute_modifiers") else {
            panic!("attribute modifiers")
        };
        assert_eq!(
            modifiers[0].get("amount"),
            Some(&Tag::Double(3.0_f64.to_bits()))
        );
        assert_eq!(modifiers[0].get("slot"), None);
        let Some(Tag::List(effects)) = get("minecraft:potion_contents").get("custom_effects")
        else {
            panic!("custom effects")
        };
        assert_eq!(effects[0].get("amplifier"), Some(&Tag::Byte(-56)));
        let nbt = crate::item_nbt::item_to_nbt(&stack);
        let reloaded = crate::item_nbt::item_from_nbt(&nbt).unwrap();
        assert_eq!(
            reloaded.custom_potion_effects(),
            [("minecraft:speed".into(), 20, 200)]
        );
    }

    #[test]
    fn nested_food_with_equivalent_numeric_tag_is_not_saved_over_prototype() {
        let Tag::Compound(prototype) = Tag::compound([(
            "minecraft:food",
            Tag::compound([
                ("nutrition", Tag::Int(3)),
                ("saturation", Tag::Float(0.25_f32.to_bits())),
            ]),
        )]) else {
            unreachable!()
        };
        let prototypes =
            std::collections::HashMap::from([("minecraft:apple".to_owned(), prototype)]);
        let stack = parse_stack_in(
            r#"{id:"minecraft:apple",count:1,components:{"minecraft:food":{nutrition:3,saturation:0.25d}}}"#,
            &prototypes,
        ).unwrap().unwrap();
        assert_eq!(encode_components(&stack), None);
    }

    #[test]
    fn saved_scalar_float_components_use_float_tags() {
        let stack = parse_stack(r#"{id:"minecraft:nether_gold_ore",count:1,components:{"minecraft:potion_duration_scale":0.25d,"minecraft:minimum_attack_charge":1,"example:raw":2d}}"#)
            .unwrap()
            .unwrap();
        let saved = encode_components(&stack).unwrap();
        assert_eq!(
            saved.get("minecraft:potion_duration_scale"),
            Some(&Tag::Float(0.25_f32.to_bits()))
        );
        assert_eq!(
            saved.get("minecraft:minimum_attack_charge"),
            Some(&Tag::Float(1.0_f32.to_bits()))
        );
        assert_eq!(
            saved.get("example:raw"),
            Some(&Tag::Double(2.0_f64.to_bits()))
        );
    }

    #[test]
    fn potion_duration_scale_equal_to_prototype_is_not_saved() {
        let id = "minecraft:honey_bottle";
        let component = "minecraft:potion_duration_scale";
        let Tag::Compound(prototype) = Tag::compound([(component, Tag::Float(1.0_f32.to_bits()))])
        else {
            unreachable!();
        };
        let prototypes = std::collections::HashMap::from([(id.to_owned(), prototype)]);
        let equal = parse_stack_in(
            r#"{id:"minecraft:honey_bottle",count:1,components:{"minecraft:potion_duration_scale":1d}}"#,
            &prototypes,
        )
        .unwrap()
        .unwrap();
        assert_eq!(encode_components(&equal), None);

        let distinct = parse_stack_in(
            r#"{id:"minecraft:honey_bottle",count:1,components:{"minecraft:potion_duration_scale":0.5d}}"#,
            &prototypes,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            encode_components(&distinct).unwrap().get(component),
            Some(&Tag::Float(0.5_f32.to_bits()))
        );
    }

    #[test]
    fn invalid_payload_replacements_leave_existing_component_unchanged() {
        for (id, field) in [
            ("minecraft:consumable", "on_consume_effects"),
            ("minecraft:death_protection", "death_effects"),
        ] {
            let good = Tag::compound([(
                field,
                Tag::List(vec![Tag::compound([
                    ("type", Tag::String("example:charge".into())),
                    ("amount", Tag::Int(42)),
                ])]),
            )]);
            let bad = Tag::compound([(
                field,
                Tag::List(vec![Tag::compound([
                    ("type", Tag::String("example:charge".into())),
                    ("amount", Tag::End),
                ])]),
            )]);
            let mut data = StackData::default();
            data.set_other(id, Some(good.clone()));
            let consumable = data.consumable.clone();
            let death = data.death_protection.clone();
            data.set_other(id, Some(bad));
            assert_eq!(data.other(id), Some(&good));
            if let Some(before) = consumable {
                assert!(Arc::ptr_eq(&before, data.consumable.as_ref().unwrap()));
            }
            if let Some(before) = death {
                assert!(Arc::ptr_eq(
                    &before,
                    data.death_protection.as_ref().unwrap()
                ));
            }
            data.set_other(id, None);
            assert!(data.other(id).is_none());
        }
    }

    #[test]
    fn death_payload_is_decoded_once_and_replaced_with_component() {
        use crate::items::ConsumeEffect;
        let component = Tag::compound([(
            "death_effects",
            Tag::List(vec![Tag::compound([
                ("type", Tag::String("example:charge".into())),
                ("amount", Tag::Int(42)),
            ])]),
        )]);
        let patch = Tag::compound([("minecraft:death_protection", component.clone())]);
        let (_, extra) = decode_components(Some(&patch));
        let mut stack = ItemStack::new("minecraft:stick", 1);
        stack.extra = extra;
        let copied = stack.clone();
        let (ConsumeEffect::Native { data: a, .. }, ConsumeEffect::Native { data: b, .. }) = (
            &stack.death_protection(None).unwrap()[0],
            &copied.death_protection(None).unwrap()[0],
        ) else {
            panic!("native effect")
        };
        assert!(Arc::ptr_eq(a, b));
        assert_eq!(a.get("amount"), Some(&Tag::Byte(42)));
        assert_eq!(components_tag(0, stack.data()), Some(patch));
        stack
            .data_mut()
            .set_other("minecraft:death_protection", Some(component));
        assert!(matches!(
            &stack.death_protection(None).unwrap()[0],
            ConsumeEffect::Native { .. }
        ));
        stack
            .data_mut()
            .set_other("minecraft:death_protection", None);
        assert!(stack.death_protection(None).is_none());
    }

    #[test]
    fn damage_keeps_a_canonical_int_including_explicit_zero() {
        for damage in [0, 5] {
            let original = Tag::compound([("minecraft:damage", Tag::Int(damage))]);
            let (decoded, extra) = decode_components(Some(&original));
            assert_eq!(decoded, damage as u32);
            let encoded = components_tag(decoded, extra.as_deref());
            assert_eq!(encoded, Some(original));
        }
        let removed = Tag::compound([("!minecraft:damage", Tag::Compound(Default::default()))]);
        let (damage, extra) = decode_components(Some(&removed));
        assert_eq!(components_tag(damage, extra.as_deref()), Some(removed));
    }

    #[test]
    fn extra_snapshot_codec_omits_typed_damage_but_preserves_the_patch() {
        for damage in [0, 5] {
            let original = Tag::compound([("minecraft:damage", Tag::Int(damage))]);
            let (damage, extra) = decode_components(Some(&original));
            let stack = ItemStack {
                damage,
                extra,
                ..ItemStack::new("minecraft:iron_sword", 1)
            };
            assert_eq!(encode_extra_components(&stack), None);
            assert_eq!(encode_components(&stack), Some(original));
        }
        let patch = Tag::compound([
            ("minecraft:damage", Tag::Int(5)),
            (
                "minecraft:custom_name",
                Tag::String(JavaString::from("Snapshot")),
            ),
            ("!minecraft:consumable", Tag::Compound(Default::default())),
        ]);
        let (damage, extra) = decode_components(Some(&patch));
        let stack = ItemStack {
            damage,
            extra,
            ..ItemStack::new("minecraft:iron_sword", 1)
        };
        let mut expected = patch;
        if let Tag::Compound(entries) = &mut expected {
            entries.remove(&JavaString::from("minecraft:damage"));
        }
        assert_eq!(encode_extra_components(&stack), Some(expected));
    }

    #[test]
    fn explicit_empty_and_preserved_values_are_carried() {
        let original = Tag::compound([(
            "minecraft:potion_contents",
            Tag::Compound(Default::default()),
        )]);
        let (_, extra) = decode_components(Some(&original));
        let mut stack = ItemStack::new("minecraft:stick", 1);
        stack.extra = extra;
        assert!(stack.carries_component(None, "minecraft:potion_contents"));
        assert_eq!(components_tag(0, stack.data()), Some(original));
        stack
            .data_mut()
            .set_other("minecraft:potion_contents", None);
        assert!(!stack.carries_component(None, "minecraft:potion_contents"));
        stack
            .data_mut()
            .set_other("minecraft:repair_cost", Some(Tag::Int(5)));
        assert!(stack.carries_component(None, "minecraft:repair_cost"));
        assert_eq!(
            components_tag(0, stack.data())
                .unwrap()
                .get("minecraft:repair_cost"),
            Some(&Tag::Int(5))
        );
        stack
            .data_mut()
            .set_loot_component("minecraft:repair_cost", &Some(Tag::Int(5)));
        assert!(stack.carries_component(None, "minecraft:repair_cost"));
    }

    #[test]
    #[ignore = "daily"]
    fn default_component_presence_and_removal() {
        let items = crate::items::prepared_items().expect("prepared item resources");
        let info = items.get("minecraft:stick").expect("stick");
        let component = info.components.first().expect("default component");
        let mut stack = ItemStack::new("minecraft:stick", 1);
        assert!(stack.carries_component(Some(info), component));
        stack.data_mut().set_other(
            &format!("!{component}"),
            Some(Tag::Compound(Default::default())),
        );
        assert!(!stack.carries_component(Some(info), component));
    }

    /// `map_post_processing` is transient: a stack carries it while `components_tag` saves
    /// nothing for it, so a presence check reads the live field.
    #[test]
    fn a_transient_component_is_carried_but_not_saved() {
        let mut map = ItemStack::new("minecraft:filled_map", 1);
        map.data_mut().map_post_processing = Some(1);
        assert!(map.carries_component(None, "minecraft:map_post_processing"));
        assert!(!map.carries_component(None, "minecraft:enchantments"));
        assert!(components_tag(map.damage, map.data()).is_none());
    }

    /// A removed default is not carried; a stack's own value is.
    #[test]
    fn a_removed_component_is_not_carried() {
        let mut stack = ItemStack::new("minecraft:stick", 1);
        stack
            .data_mut()
            .set_other("!minecraft:lore", Some(Tag::String("removed".into())));
        assert!(!stack.carries_component(None, "minecraft:lore"));
        stack
            .data_mut()
            .set_other("minecraft:custom_data", Some(Tag::String("kept".into())));
        assert!(stack.carries_component(None, "minecraft:custom_data"));
    }
}

#[cfg(test)]
mod charged_projectile_template_tests {
    use super::*;

    #[test]
    fn charged_templates_omit_default_count_and_keep_components() {
        for count in [1, 2] {
            let mut projectile = ItemStack::new("minecraft:arrow", count);
            let marker = Tag::compound([("audit", Tag::Int(7))]);
            projectile
                .data_mut()
                .other
                .push(("minecraft:custom_data".into(), marker.clone()));
            let mut outer = ItemStack::new("minecraft:crossbow", 1);
            outer.data_mut().charged.push(projectile.clone());
            outer.data_mut().other.push((
                "minecraft:custom_data".into(),
                Tag::compound([("audit", Tag::Int(9))]),
            ));
            let encoded = encode_components(&outer).unwrap();
            let Tag::List(list) = encoded.get("minecraft:charged_projectiles").unwrap() else {
                panic!("projectile list")
            };
            assert_eq!(list.len(), 1);
            assert_eq!(
                list[0].get("count"),
                (count != 1).then_some(Tag::Int(count as i32)).as_ref()
            );
            assert_eq!(
                list[0]
                    .get("components")
                    .unwrap()
                    .get("minecraft:custom_data"),
                Some(&marker)
            );
            assert_eq!(
                encoded.get("minecraft:custom_data"),
                Some(&Tag::compound([("audit", Tag::Int(9))]))
            );
            // Generic ItemStack/inventory encoding retains its required count.
            assert_eq!(
                crate::item_nbt::item_to_nbt(&projectile).get("count"),
                Some(&Tag::Int(count as i32))
            );
            let (_, decoded) = decode_components(Some(&encoded));
            let restored = decoded.unwrap();
            assert_eq!(restored.charged[0].count, count);
            assert_eq!(
                restored.charged[0]
                    .data()
                    .unwrap()
                    .other("minecraft:custom_data"),
                Some(&marker)
            );
        }
    }
}

#[cfg(test)]
mod written_book_tests {
    use super::*;

    /// `WrittenBookContent.resolve`/`markResolved`: each page's selectors and
    /// scores become their text, the book is marked resolved, and a resolved
    /// book is left alone.
    #[test]
    fn a_written_books_pages_resolve_selectors_and_scores() {
        let selector = Tag::compound([("selector", Tag::String("@p".into()))]);
        let score = Tag::compound([(
            "score",
            Tag::compound([
                ("name", Tag::String("*".into())),
                ("objective", Tag::String("kills".into())),
            ]),
        )]);
        let mut book = WrittenBook {
            title: "t".into(),
            author: "a".into(),
            pages: vec!["@p".into(), "score".into(), "plain".into()],
            page_tags: vec![selector, score, Tag::String("plain".into())],
            resolved: false,
            ..Default::default()
        };
        let mut asked = 0;
        let changed = book.resolve(|tag| {
            asked += 1;
            if tag.get("selector").is_some() {
                return Some("Steve".into());
            }
            tag.get("score").map(|_| "7".into())
        });
        assert!(changed, "the pages were rewritten");
        assert!(book.resolved, "the book is marked resolved");
        assert_eq!(asked, 2, "a plain page is not asked");
        assert_eq!(book.pages, ["Steve", "7", "plain"]);
        assert_eq!(
            book.page_tags[0],
            Tag::compound([("text", Tag::String("Steve".into()))])
        );
        // A resolved book is never resolved again.
        assert!(!book.resolve(|_| Some("other".into())));
        assert_eq!(book.pages, ["Steve", "7", "plain"]);
    }

    /// `ComponentUtils.resolveStyle`: a selector inside a page's `show_text`
    /// hover resolves to its text, like one in the page itself, keeping the
    /// node's other fields and resolving its siblings.
    #[test]
    fn a_written_books_hover_selector_resolves() {
        let page = Tag::compound([
            ("text", Tag::String("Hi".into())),
            (
                "hover_event",
                Tag::compound([
                    ("action", Tag::String("show_text".into())),
                    (
                        "value",
                        Tag::compound([
                            ("selector", Tag::String("@p".into())),
                            ("color", Tag::String("gold".into())),
                            (
                                "extra",
                                Tag::List(vec![Tag::compound([(
                                    "selector",
                                    Tag::String("@a".into()),
                                )])]),
                            ),
                        ]),
                    ),
                ]),
            ),
        ]);
        let mut book = WrittenBook {
            title: "t".into(),
            author: "a".into(),
            pages: vec!["Hi".into()],
            page_tags: vec![page],
            resolved: false,
            ..Default::default()
        };
        assert!(book.resolve(|tag| { tag.get("selector").is_some().then(|| "Steve".to_owned()) }));
        let hover = book.page_tags[0].get("hover_event").unwrap();
        assert_eq!(
            hover.get("value"),
            Some(&Tag::compound([
                ("text", Tag::String("Steve".into())),
                ("color", Tag::String("gold".into())),
                (
                    "extra",
                    Tag::List(vec![Tag::compound([("text", Tag::String("Steve".into()))])]),
                ),
            ]))
        );
    }

    /// `WrittenBookContent.resolvePage`: a page whose resolved text passes
    /// 32767 characters cancels the resolution, and the raw pages stay.
    #[test]
    fn an_over_long_resolved_page_leaves_the_pages_raw() {
        let mut book = WrittenBook {
            pages: vec!["x".into()],
            page_tags: vec![Tag::compound([("selector", Tag::String("@p".into()))])],
            ..Default::default()
        };
        let changed = book.resolve(|_| Some("y".repeat(32768)));
        assert!(!changed);
        assert!(book.resolved, "the book is still marked resolved");
        assert_eq!(book.pages, ["x"], "the raw pages stay");
    }

    /// `WrittenBookContent.CODEC` keeps the resolved flag through a save and a
    /// load.
    #[test]
    fn a_resolved_book_round_trips_its_flag() {
        let book = WrittenBook {
            title: "T".into(),
            author: "A".into(),
            pages: vec!["hi".into()],
            page_tags: vec![Tag::String("hi".into())],
            resolved: true,
            ..Default::default()
        };
        let tag = written_book_tag(&book);
        assert_eq!(tag.get("resolved"), Some(&Tag::Byte(1)));
        assert_eq!(written_book_from_tag(&tag), book);
        let unresolved = WrittenBook {
            resolved: false,
            ..book
        };
        assert_eq!(written_book_tag(&unresolved).get("resolved"), None);
    }

    /// `ItemStackTemplate.CODEC` reads `count` with `intRange(1, 99)`: outside it
    /// the template is rejected, absent it is 1.
    #[test]
    fn a_template_count_outside_one_to_ninety_nine_is_rejected() {
        let template = |count: Option<i32>| {
            let mut fields = vec![("id", Tag::String("minecraft:stone".into()))];
            if let Some(count) = count {
                fields.push(("count", Tag::Int(count)));
            }
            template_from(&Tag::compound(fields)).map(|s| s.count)
        };
        assert_eq!(template(None), Some(1));
        assert_eq!(template(Some(1)), Some(1));
        assert_eq!(template(Some(99)), Some(99));
        assert_eq!(template(Some(0)), None);
        assert_eq!(template(Some(100)), None);
        assert_eq!(template(Some(-1)), None);
    }

    /// `ItemStack.isEmpty`: the air stack or a count of zero.
    #[test]
    fn an_item_stack_is_empty_after_air_or_a_zero_count() {
        assert!(ItemStack::new("minecraft:air", 1).is_empty());
        assert!(ItemStack::new("minecraft:stone", 0).is_empty());
        assert!(!ItemStack::new("minecraft:stone", 1).is_empty());
    }
}

#[cfg(test)]
mod writable_book_tests {
    use super::*;

    fn data_with_pages(pages: &str) -> Arc<StackData> {
        let patch = Tag::compound([(
            "minecraft:writable_book_content",
            horizon_core::nbt::parse_snbt(&format!("{{pages:[{pages}]}}"))
                .unwrap()
                .0,
        )]);
        decode_components(Some(&patch)).1.expect("a writable book")
    }

    /// `Filterable.codec` reads a plain string, `{raw: ..}` and
    /// `{raw: .., filtered: ..}` as the same page shape, and encodes always
    /// in the record form, `filtered` added only when a page has one.
    #[test]
    fn writable_pages_round_trip_their_filtered_text() {
        let data = data_with_pages(r#""plain",{raw:"raw"},{raw:"hi",filtered:"**"}"#);
        assert_eq!(data.writable_pages, ["plain", "raw", "hi"]);
        assert_eq!(
            data.writable_filtered(),
            [None, None, Some("**".to_string())].as_slice()
        );
        let saved = components_tag(0, Some(&data)).expect("saved components");
        let pages = saved
            .get("minecraft:writable_book_content")
            .and_then(|b| b.get("pages"))
            .cloned();
        assert_eq!(
            pages,
            Some(Tag::List(vec![
                Tag::compound([("raw", Tag::String("plain".into()))]),
                Tag::compound([("raw", Tag::String("raw".into()))]),
                Tag::compound([
                    ("raw", Tag::String("hi".into())),
                    ("filtered", Tag::String("**".into())),
                ]),
            ]))
        );
        // And the saved form loads back to the same data.
        assert_eq!(decode_components(Some(&saved)).1, Some(data));
    }

    /// `Filterable` is a record: pages differing only in filtered text are
    /// different books, so they do not compare (or stack) equal.
    #[test]
    fn writable_books_differing_only_in_filtered_text_are_not_equal() {
        let filtered = data_with_pages(r#"{raw:"hi",filtered:"**"}"#);
        let plain = data_with_pages(r#""hi""#);
        assert_eq!(plain.writable_pages, filtered.writable_pages);
        assert_ne!(plain, filtered);
        // The same book in the other two page shapes still compares equal.
        assert_eq!(plain, data_with_pages(r#"{raw:"hi"}"#));
        assert_eq!(filtered, data_with_pages(r#"{raw:"hi",filtered:"**"}"#));
    }

    /// Editing a writable book sets fresh pages: the filtered wording of the
    /// pages they replace does not survive.
    #[test]
    fn setting_new_writable_pages_clears_the_filtered_text() {
        let mut data = Arc::unwrap_or_clone(data_with_pages(r#"{raw:"hi",filtered:"**"}"#));
        data.set_writable_pages(vec!["hi".into(), "again".into()]);
        assert_eq!(data.writable_pages, ["hi", "again"]);
        assert!(data.writable_filtered().is_empty(), "no filtered text");
        assert_eq!(
            data,
            Arc::unwrap_or_clone(data_with_pages(r#""hi","again""#))
        );
    }
}

#[cfg(test)]
#[path = "item_data/tooltip_style_tests.rs"]
mod tooltip_style_tests;
