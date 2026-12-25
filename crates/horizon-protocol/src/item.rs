//! Item stacks on the wire (ItemStack.OPTIONAL_STREAM_CODEC): a count, the
//! item's registry id and a data component patch, plus the hashed form the
//! client sends back in container clicks (HashedStack).
use crate::adapter::stand_in;
use crate::{
    Result,
    adapter::{ids, pinned_ids::item::BARRIER},
    buf::{Codec, Reader, Writer, pack_block_pos, unpack_block_pos, varint_size},
};
use horizon_core::nbt::Tag;
use std::borrow::Cow;
use std::sync::Arc;

#[doc(hidden)]
pub mod custom;
mod hash;
mod skip;
mod trim;
pub(crate) mod v1_20_3;
pub(crate) mod v1_20_5;
mod v1_21_1;
mod v1_21_4;
mod v1_21_5;
mod v26_3;
pub use trim::{TrimHolder, TrimMaterial, TrimPattern};

pub use hash::{Names, NoNames};

/// How deep values may sit inside one another while an item is decoded: stacks in a stack's components (a
/// bundle in a bundle, a use_remainder's use_remainder) and a mob effect's hidden effects. Those codecs
/// call each other with no limit of their own. In vanilla a payload nested past the stack ends in a
/// StackOverflowError, which the decoder turns into a disconnect; in Rust a stack overflow aborts the
/// process, so a single packet from a peer would end the game, or a whole server and all its players.
/// Real items stay far below it (a survival bundle holds bundles about 16 deep at most).
const MAX_NESTING: u32 = 64;

thread_local! {
    static NESTING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// One level of [`MAX_NESTING`] while it lives. Counted per thread rather than in the [`Reader`], because a
/// delimited or rewritten component is read through a reader of its own.
struct Nested;
impl Nested {
    fn enter() -> Result<Self> {
        NESTING.with(|n| {
            let depth = n.get();
            if depth >= MAX_NESTING {
                return Err(crate::Error::new("item data nested too deeply"));
            }
            n.set(depth + 1);
            Ok(Nested)
        })
    }
}
impl Drop for Nested {
    fn drop(&mut self) {
        NESTING.with(|n| n.set(n.get() - 1));
    }
}

/// minecraft:data_component_type registry ids (26.4).
pub use crate::adapter::pinned_ids::data_component_type as component;

/// `EquipmentSlotGroup`'s serialized names by network id (`EquipmentSlotGroup.BY_ID`): the slot
/// group an [`component::ATTRIBUTE_MODIFIERS`] entry applies in.
pub const EQUIPMENT_SLOT_GROUPS: [&str; 11] = [
    "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
    "saddle",
];
/// `AttributeModifier.Operation`'s serialized names by network id (`Operation.BY_ID`).
pub const ATTRIBUTE_OPERATIONS: [&str; 3] =
    ["add_value", "add_multiplied_base", "add_multiplied_total"];

/// A written book's content (`WrittenBookContent.STREAM_CODEC`). The raw title
/// and pages are what a book shows; the filtered variants (`Filterable.filtered`,
/// which a server sends when chat filtering is on) are kept only so that the
/// component hashes as the server holds it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WrittenBook {
    pub title: String,
    pub title_filtered: Option<String>,
    pub author: String,
    pub generation: i32,
    /// Each page's text component.
    pub pages: Vec<Tag>,
    /// Each page's filtered variant: empty (none filtered) or one per page.
    pub pages_filtered: Vec<Option<Tag>>,
    pub resolved: bool,
}

/// The value of one patched data component. Components whose stream codec
/// Horizon does not implement make the whole stack (and packet) undecodable.
#[derive(Clone, Debug, PartialEq)]
pub enum Component {
    Int(i32),
    Unit,
    Bool(bool),
    Text(Tag),
    Nbt(Tag),
    Ident(String),
    Lore(Vec<Tag>),
    Enchantments(Vec<(i32, i32)>),
    AttackRange([f32; 6]),
    /// `PotionContents`: the potion's `minecraft:potion` id and the custom
    /// colour; the custom effects and name stay their encoded bytes.
    Potion {
        potion: Option<i32>,
        color: Option<i32>,
        rest: Vec<u8>,
    },
    Profile(Profile),
    CustomModelData {
        floats: Vec<f32>,
        flags: Vec<bool>,
        strings: Vec<String>,
        colors: Vec<i32>,
    },
    TooltipDisplay {
        split: bool,
        hide: bool,
        hidden: Vec<i32>,
    },
    /// `WritableBookContent`: the pages (raw text) and their filtered variants
    /// (empty, or one per page).
    WritableBook {
        pages: Vec<String>,
        filtered: Vec<Option<String>>,
    },
    WrittenBook(WrittenBook),
    /// `ChargedProjectiles`: a loaded crossbow's ammunition, as templates.
    Stacks(Vec<Stack>),
    /// `Fireworks`: flight duration and its explosions.
    Fireworks {
        flight: i32,
        explosions: Vec<FireworkExplosion>,
    },
    /// `FireworkExplosion` (a firework star).
    FireworkExplosion(FireworkExplosion),
    /// `LodestoneTracker`: the target's dimension and block, and whether it
    /// follows the lodestone.
    LodestoneTracker {
        target: Option<(String, [i32; 3])>,
        tracked: bool,
    },
    /// `ArmorTrim` naming its material and pattern by registry id (`trim_material`,
    /// `trim_pattern`); direct holders use [`Component::TrimDirect`].
    Trim {
        material: i32,
        pattern: i32,
    },
    /// ArmorTrim with a direct holder. Named-only trims keep `Trim` unchanged.
    TrimDirect {
        material: TrimHolder<TrimMaterial>,
        pattern: TrimHolder<TrimPattern>,
    },
    /// `SuspiciousStewEffects`: each entry's `minecraft:mob_effect` id and
    /// duration in ticks.
    StewEffects(Vec<(i32, i32)>),
    /// `InstrumentComponent` naming its instrument by `minecraft:instrument`
    /// registry id; a direct instrument stays [`Component::Raw`].
    Instrument(i32),
    /// `BannerPatternLayers`: each layer's `banner_pattern` registry id and
    /// its dye id (`DyeColor.getId`). A layer with a direct pattern has no
    /// registry name: that value stays [`Component::Raw`].
    BannerPatterns(Vec<(i32, i32)>),
    /// `painting/variant` naming its `painting_variant` by registry id; a
    /// direct variant stays [`Component::Raw`].
    PaintingVariant(i32),
    /// A component Horizon reads past without interpreting it: its encoded
    /// bytes, written back as they came.
    Raw(Vec<u8>),
}

/// `FireworkExplosion.STREAM_CODEC`: shape id, colors, fade colors, trail
/// and twinkle (FireworkExplosion.Shape's BY_ID order).
#[derive(Clone, Debug, PartialEq)]
pub struct FireworkExplosion {
    pub shape: i32,
    pub colors: Vec<i32>,
    pub fade: Vec<i32>,
    pub trail: bool,
    pub twinkle: bool,
}
impl FireworkExplosion {
    fn read(r: &mut Reader) -> Result<Self> {
        let ints = |r: &mut Reader| -> Result<Vec<i32>> { r.collect(1024, Reader::i32) };
        Ok(Self {
            shape: r.varint()?,
            colors: ints(r)?,
            fade: ints(r)?,
            trail: r.bool()?,
            twinkle: r.bool()?,
        })
    }
    fn write(&self, w: &mut Writer) {
        w.varint(self.shape);
        w.varint(self.colors.len() as i32);
        self.colors.iter().for_each(|c| w.i32(*c));
        w.varint(self.fade.len() as i32);
        self.fade.iter().for_each(|c| w.i32(*c));
        w.bool(self.trail);
        w.bool(self.twinkle);
    }
}

/// `n` elements read one at a time, reserving only a capped capacity up
/// front (see [`Reader::initial_capacity`]): a truncated packet claiming
/// many elements is refused as soon as its bytes run out, without first
/// allocating for all of them. A free function, not inline loops in
/// [`Component::read`], so the reading loop stays out of that recursive
/// function's debug frame (the nested-bundle stack tests measure it).
fn counted<T>(
    r: &mut Reader,
    n: usize,
    mut read: impl FnMut(&mut Reader) -> Result<T>,
) -> Result<Vec<T>> {
    let mut out = r.vec_for(n)?;
    for _ in 0..n {
        Reader::grow_charged(&mut out, n);
        out.push(read(r)?);
    }
    Ok(out)
}

/// `Filterable.streamCodec`: the raw value, then an optional filtered one.
fn filterable<T>(
    r: &mut Reader,
    value: impl Fn(&mut Reader) -> Result<T>,
) -> Result<(T, Option<T>)> {
    let raw = value(r)?;
    let filtered = if r.bool()? { Some(value(r)?) } else { None };
    Ok((raw, filtered))
}
/// The filtered variants of a list of pages, or none when no page has one.
fn filtered_variants<T>(pages: &mut Vec<(T, Option<T>)>) -> (Vec<T>, Vec<Option<T>>) {
    let any = pages.iter().any(|(_, f)| f.is_some());
    let (raw, filtered): (Vec<_>, Vec<_>) = pages.drain(..).unzip();
    (raw, if any { filtered } else { Vec::new() })
}

/// `ResolvableProfile`: an optional name and UUID and the profile's property
/// list, followed by `PlayerSkin.Patch`'s four optional textures.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: Option<String>,
    pub id: Option<u128>,
    pub properties: Vec<(String, String, Option<String>)>,
    pub skin: SkinPatch,
}
/// `PlayerSkin.Patch`: the optional body, cape and elytra texture ids and the
/// model type (`true` for slim).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkinPatch {
    pub body: Option<String>,
    pub cape: Option<String>,
    pub elytra: Option<String>,
    pub slim: Option<bool>,
}
impl SkinPatch {
    fn read(r: &mut Reader) -> Result<Self> {
        let texture = |r: &mut Reader| -> Result<Option<String>> {
            if r.bool()? {
                Ok(Some(r.string(32767)?))
            } else {
                Ok(None)
            }
        };
        let (body, cape, elytra) = (texture(r)?, texture(r)?, texture(r)?);
        let slim = if r.bool()? { Some(r.bool()?) } else { None };
        Ok(Self {
            body,
            cape,
            elytra,
            slim,
        })
    }
    fn write(&self, w: &mut Writer) {
        for texture in [&self.body, &self.cape, &self.elytra] {
            w.bool(texture.is_some());
            if let Some(texture) = texture {
                w.string(texture);
            }
        }
        w.bool(self.slim.is_some());
        if let Some(slim) = self.slim {
            w.bool(slim);
        }
    }
}
/// A text component written as-is, except for a client older than 1.21.5, whose click and
/// hover event spelling is 1.21.4's (`component_down`).
fn write_text_down(t: &Tag, w: &mut Writer) {
    if ids::quirks_written().components_before_1_21_5 {
        let mut t = t.clone();
        crate::adapter::client_session::text_down::component_down(&mut t);
        w.nbt(&t);
    } else {
        w.nbt(t);
    }
}

impl Component {
    /// The components that hold stacks, read here; every other one in [`Self::read_flat`]. This frame is on
    /// every nesting level of a stack, and a debug build reserves room for every local of every arm, so the
    /// long match stays off the recursion ([`MAX_NESTING`] levels must fit the network threads' stack).
    pub(crate) fn read(kind: i32, r: &mut Reader) -> Result<Self> {
        if kind == component::CONTAINER && ids::quirks().count_first_templates {
            return Ok(Self::Raw(read_legacy_container(r)?));
        }
        if matches!(
            kind,
            component::CHARGED_PROJECTILES | component::BUNDLE_CONTENTS
        ) {
            let n = r.count(1024)?;
            return Ok(Self::Stacks(
                (0..n).map(|_| Template::read(r)).collect::<Result<_>>()?,
            ));
        }
        // A block predicate's exact component matchers hold components, these among them.
        if matches!(kind, component::CAN_PLACE_ON | component::CAN_BREAK) {
            if let Some(bytes) = v1_21_5::read(kind, r)? {
                return Ok(Self::Raw(bytes));
            }
            let start = r.position();
            skip::component(kind, r)?;
            return Ok(Self::Raw(r.since(start).to_vec()));
        }
        Self::read_flat(kind, r)
    }

    #[inline(never)]
    fn read_flat(kind: i32, r: &mut Reader) -> Result<Self> {
        if kind == component::PROFILE && ids::quirks().optional_profile_fields {
            return read_optional_profile(r).map(Self::Profile);
        }
        if kind == component::BEES
            && matches!(ids::active(), Some((ids, ids::Way::Up)) if ids.quirks.bees_without_entity_type)
        {
            return read_untyped_bees(r).map(Self::Raw);
        }
        if (kind == component::ENTITY_DATA || kind == component::BLOCK_ENTITY_DATA)
            && let Some((active, ids::Way::Up)) = ids::active()
        {
            return typed_entity_data_up(kind, active, r).map(Self::Raw);
        }
        if let Some(bytes) = v1_21_5::read(kind, r)? {
            return Ok(Self::Raw(bytes));
        }
        Self::read_value(kind, r)
    }

    /// A component kept as its bytes, read past by its layout.
    fn read_raw(kind: i32, r: &mut Reader) -> Result<Self> {
        let start = r.position();
        skip::component(kind, r)?;
        Ok(Self::Raw(r.since(start).to_vec()))
    }

    #[inline(never)]
    fn read_value(kind: i32, r: &mut Reader) -> Result<Self> {
        use component::*;
        Ok(match kind {
            MAX_STACK_SIZE
            | MAX_DAMAGE
            | DAMAGE
            | RARITY
            | REPAIR_COST
            | MAP_ID
            | MAP_POST_PROCESSING
            | OMINOUS_BOTTLE_AMPLIFIER => Self::Int(r.varint()?),
            WRITABLE_BOOK_CONTENT => {
                let mut pages = r.collect(100, |r| filterable(r, |r| r.string(1024)))?;
                let (pages, filtered) = filtered_variants(&mut pages);
                Self::WritableBook { pages, filtered }
            }
            WRITTEN_BOOK_CONTENT => {
                let (title, title_filtered) = filterable(r, |r| r.string(32))?;
                let author = r.string(32767)?;
                let generation = r.varint()?;
                let n = r.count(r.remaining())?;
                let mut pages = counted(r, n, |r| filterable(r, |r| r.nbt()))?;
                let (pages, pages_filtered) = filtered_variants(&mut pages);
                Self::WrittenBook(WrittenBook {
                    title,
                    title_filtered,
                    author,
                    generation,
                    pages,
                    pages_filtered,
                    resolved: r.bool()?,
                })
            }
            DYED_COLOR => Self::Int(r.i32()?),
            UNBREAKABLE | CREATIVE_SLOT_LOCK => Self::Unit,
            ENCHANTMENT_GLINT_OVERRIDE => Self::Bool(r.bool()?),
            CUSTOM_NAME | ITEM_NAME => Self::Text(r.nbt()?),
            CUSTOM_DATA => Self::Nbt(r.nbt()?),
            // `item_model` and `tooltip_style` (which names the style's
            // `tooltip/<path>_background` and `_frame` sprites): an `Identifier`.
            ITEM_MODEL | TOOLTIP_STYLE => Self::Ident(r.string(32767)?),
            LORE => Self::Lore(r.collect(256, Reader::nbt)?),
            // SuspiciousStewEffects.Entry.STREAM_CODEC: MobEffect.STREAM_CODEC
            // (the registry id), then the duration, both varints.
            SUSPICIOUS_STEW_EFFECTS => {
                let n = r.count(r.remaining())?;
                Self::StewEffects(counted(r, n, |r| Ok((r.varint()?, r.varint()?)))?)
            }
            // An older client's enchantments in its own numbering are read as the pinned ones (ids::synced_up).
            ENCHANTMENTS | STORED_ENCHANTMENTS => {
                let n = r.count(r.remaining())?;
                Self::Enchantments(counted(r, n, |r| {
                    let e = ids::synced_up("minecraft:enchantment", r.varint()?);
                    Ok((e, r.varint()?))
                })?)
            }
            POTION_CONTENTS => {
                let potion = if r.bool()? { Some(r.varint()?) } else { None };
                let color = if r.bool()? { Some(r.i32()?) } else { None };
                let start = r.position();
                skip::potion_effects_and_name(r)?;
                // No custom effects and no name: an empty tail.
                let rest = match r.since(start) {
                    [0, 0] => Vec::new(),
                    bytes => bytes.to_vec(),
                };
                Self::Potion {
                    potion,
                    color,
                    rest,
                }
            }
            ATTACK_RANGE => {
                let mut values = [0.0f32; 6];
                for v in &mut values {
                    *v = r.f32()?;
                }
                Self::AttackRange(values)
            }
            PROFILE => {
                // Either<GameProfile, Partial>: the partial form carries
                // optional fields, the resolved one a UUID, a name and the
                // properties.
                let (name, id) = if r.u8()? == 0 {
                    let name = if r.bool()? { Some(r.string(64)?) } else { None };
                    let id = if r.bool()? { Some(r.uuid()?) } else { None };
                    (name, id)
                } else {
                    let id = Some(r.uuid()?);
                    let name = Some(r.string(64)?);
                    (name, id)
                };
                // PlayerSkin.Patch: three texture ids and the model type.
                Self::Profile(Profile {
                    name,
                    id,
                    properties: read_profile_properties(r, 1024, 32767)?,
                    skin: SkinPatch::read(r)?,
                })
            }
            CUSTOM_MODEL_DATA => {
                if ids::quirks().integer_custom_model_data {
                    return Ok(Self::CustomModelData {
                        floats: vec![r.varint()? as f32],
                        flags: Vec::new(),
                        strings: Vec::new(),
                        colors: Vec::new(),
                    });
                }
                let n = r.count(r.remaining())?;
                let floats = counted(r, n, |r| r.f32())?;
                let n = r.count(r.remaining())?;
                let flags = counted(r, n, |r| r.bool())?;
                let n = r.count(r.remaining())?;
                let strings = counted(r, n, |r| r.string(32767))?;
                let n = r.count(r.remaining())?;
                let colors = counted(r, n, |r| r.i32())?;
                Self::CustomModelData {
                    floats,
                    flags,
                    strings,
                    colors,
                }
            }
            TOOLTIP_DISPLAY => {
                let (split, hide) = if ids::active().is_some() {
                    (true, r.bool()?)
                } else {
                    (r.bool()?, r.bool()?)
                };
                let n = r.count(r.remaining())?;
                let mut hidden = r.vec_for(n)?;
                for _ in 0..n {
                    let raw = r.varint()?;
                    // An older server's numbering, and components the pinned version lacks hide nothing.
                    if ids::dropped_component(raw).is_none() {
                        Reader::grow_charged(&mut hidden, n);
                        hidden.push(ids::component(raw));
                    }
                }
                Self::TooltipDisplay {
                    split,
                    hide,
                    hidden,
                }
            }
            FIREWORKS => {
                let flight = r.varint()?;
                Self::Fireworks {
                    flight,
                    explosions: r.collect(256, FireworkExplosion::read)?,
                }
            }
            FIREWORK_EXPLOSION => Self::FireworkExplosion(FireworkExplosion::read(r)?),
            LODESTONE_TRACKER => {
                let target = if r.bool()? {
                    Some((r.string(32767)?, unpack_block_pos(r.i64()?)))
                } else {
                    None
                };
                Self::LodestoneTracker {
                    target,
                    tracked: r.bool()?,
                }
            }
            TRIM => {
                let material = TrimHolder::read(r, TrimMaterial::read)?;
                let pattern = TrimHolder::read(r, TrimPattern::read)?;
                match (material, pattern) {
                    (TrimHolder::Id(material), TrimHolder::Id(pattern)) => Self::Trim {
                        material: ids::synced_up("minecraft:trim_material", material),
                        pattern: ids::synced_up("minecraft:trim_pattern", pattern),
                    },
                    (material, pattern) => Self::TrimDirect { material, pattern },
                }
            }
            // InstrumentComponent.STREAM_CODEC: a holder, a reference's id plus one.
            // A direct instrument has no registry name: read past.
            INSTRUMENT => {
                let start = r.position();
                skip::component(INSTRUMENT, r)?;
                let bytes = r.since(start);
                let mut ids = Reader::new(bytes);
                match ids.varint() {
                    Ok(id @ 1..) if ids.remaining() == 0 => {
                        Self::Instrument(ids::synced_up("minecraft:instrument", id - 1))
                    }
                    _ => Self::Raw(bytes.to_vec()),
                }
            }
            // Holder<PaintingVariant>: a reference's id plus one, or 0 and
            // the variant itself (no registry name: read past).
            PAINTING_VARIANT => {
                let start = r.position();
                skip::component(PAINTING_VARIANT, r)?;
                let bytes = r.since(start);
                let mut ids = Reader::new(bytes);
                match ids.varint() {
                    Ok(id @ 1..) if ids.remaining() == 0 => {
                        Self::PaintingVariant(ids::synced_up("minecraft:painting_variant", id - 1))
                    }
                    _ => Self::Raw(bytes.to_vec()),
                }
            }
            // DyeColor.STREAM_CODEC: its id.
            BASE_COLOR => Self::Int(r.varint()?),
            // BannerPatternLayers.STREAM_CODEC: a list of a pattern holder (a
            // reference's id plus one, or 0 and the pattern itself) and a dye.
            BANNER_PATTERNS => {
                let start = r.position();
                skip::component(BANNER_PATTERNS, r)?;
                let bytes = r.since(start);
                match r.within_slice(bytes, |r| Ok(Self::banner_layers(r))) {
                    Ok(Some(layers)) => Self::BannerPatterns(layers),
                    _ => Self::Raw(bytes.to_vec()),
                }
            }
            other if custom::contains(other) => Self::Nbt(r.nbt()?),
            other => Self::read_raw(other, r)?,
        })
    }
    /// The layers of encoded `BannerPatternLayers` whose patterns are all
    /// registry references (`None` when one is direct), read from the packet's
    /// own reader (`within_slice`) so their storage charges its budget.
    fn banner_layers(r: &mut Reader) -> Option<Vec<(i32, i32)>> {
        let n = r.count(r.remaining() / 2).ok()?;
        let mut layers = r.vec_for(n).ok()?;
        for _ in 0..n {
            let pattern = r.varint().ok()?;
            let color = r.varint().ok()?;
            if pattern < 1 {
                return None;
            }
            Reader::grow_charged(&mut layers, n);
            layers.push((
                ids::synced_up("minecraft:banner_pattern", pattern - 1),
                color,
            ));
        }
        (r.remaining() == 0).then_some(layers)
    }
    pub(crate) fn write(&self, kind: i32, w: &mut Writer) {
        match self {
            Self::Raw(bytes) => {
                let legacy = raw_for_client(kind, bytes).ok().flatten();
                w.bytes(legacy.as_deref().unwrap_or(bytes));
            }
            // Nothing renumbered (a 26.3 client): written as they are, as the enchantments below.
            Self::BannerPatterns(layers) if !ids::synced_set() => {
                w.varint(layers.len() as i32);
                for (pattern, color) in layers {
                    w.varint(pattern + 1);
                    w.varint(*color);
                }
            }
            Self::BannerPatterns(layers) => {
                // A pattern an older client lacks is left out (ids::synced_down).
                let layers: Vec<(i32, i32)> = layers
                    .iter()
                    .filter_map(|(p, c)| {
                        ids::synced_down("minecraft:banner_pattern", *p).map(|p| (p, *c))
                    })
                    .collect();
                w.varint(layers.len() as i32);
                for (pattern, color) in layers {
                    w.varint(pattern + 1);
                    w.varint(color);
                }
            }
            Self::Trim { material, pattern } => {
                w.varint(ids::synced_down_or_first("minecraft:trim_material", *material) + 1);
                w.varint(ids::synced_down_or_first("minecraft:trim_pattern", *pattern) + 1);
            }
            Self::TrimDirect { material, pattern } => {
                if ids::quirks_written().trim_material_asset_group {
                    material.write(w, TrimMaterial::write_asset_group);
                } else {
                    material.write(w, TrimMaterial::write);
                }
                pattern.write(w, TrimPattern::write);
            }
            Self::Instrument(id) => {
                w.varint(ids::synced_down_or_first("minecraft:instrument", *id) + 1)
            }
            Self::PaintingVariant(id) => {
                w.varint(ids::synced_down_or_first("minecraft:painting_variant", *id) + 1)
            }
            Self::Int(v) if kind == component::DYED_COLOR => w.i32(*v),
            Self::Int(v) => w.varint(*v),
            Self::Unit => {}
            Self::Bool(v) => w.bool(*v),
            Self::Text(t) => write_text_down(t, w),
            Self::Nbt(t) => w.nbt(t),
            Self::Ident(s) => w.string(s),
            Self::Lore(lines) => {
                w.varint(lines.len() as i32);
                lines.iter().for_each(|l| write_text_down(l, w));
            }
            Self::Enchantments(list)
                if ids::synced_set()
                    && matches!(
                        kind,
                        component::ENCHANTMENTS | component::STORED_ENCHANTMENTS
                    ) =>
            {
                // An enchantment an older client lacks is left out (ids::synced_down).
                let list: Vec<(i32, i32)> = list
                    .iter()
                    .filter_map(|(e, l)| {
                        ids::synced_down("minecraft:enchantment", *e).map(|e| (e, *l))
                    })
                    .collect();
                w.varint(list.len() as i32);
                for (e, level) in list {
                    w.varint(e);
                    w.varint(level);
                }
            }
            Self::Enchantments(list) => {
                w.varint(list.len() as i32);
                for (e, level) in list {
                    w.varint(*e);
                    w.varint(*level);
                }
            }
            Self::StewEffects(list) => {
                // Written for an older client, an effect it lacks is left out (as mob-effect
                // packets drop it); shared effects keep their ids.
                let kept: Vec<&(i32, i32)> = match ids::active() {
                    Some((ids, ids::Way::Down)) => list
                        .iter()
                        .filter(|(e, _)| ids.mob_effect.down(*e).is_some())
                        .collect(),
                    _ => list.iter().collect(),
                };
                w.varint(kept.len() as i32);
                for (e, level) in kept {
                    w.varint(*e);
                    w.varint(*level);
                }
            }
            Self::AttackRange(values) => values.iter().for_each(|v| w.f32(*v)),
            Self::Potion {
                potion,
                color,
                rest,
            } => {
                // A potion an older client lacks goes out as none.
                let potion = potion.and_then(ids::potion_down);
                w.bool(potion.is_some());
                if let Some(id) = potion {
                    w.varint(id);
                }
                w.bool(color.is_some());
                if let Some(color) = color {
                    w.i32(*color);
                }
                // An empty tail is no custom effects and no name.
                if rest.is_empty() {
                    w.varint(0);
                    w.bool(false);
                } else if matches!(ids::active(), Some((_, ids::Way::Down))) {
                    // Written for an older client, custom effects it lacks drop out.
                    w.bytes(&potion_rest_down(rest).unwrap_or_else(|| rest.clone()));
                } else {
                    w.bytes(rest);
                }
            }
            Self::Profile(p) => {
                if matches!(ids::active(),Some((ids,ids::Way::Down)) if ids.quirks.optional_profile_fields)
                {
                    write_optional_profile(p, w);
                    return;
                }
                w.u8(0);
                write_optional_profile(p, w);
                p.skin.write(w);
            }
            Self::CustomModelData {
                floats,
                flags,
                strings,
                colors,
            } => {
                if matches!(ids::active(),Some((ids,ids::Way::Down)) if ids.quirks.integer_custom_model_data)
                {
                    w.varint(floats.first().copied().unwrap_or(0.0) as i32);
                    return;
                }
                w.varint(floats.len() as i32);
                floats.iter().for_each(|f| w.f32(*f));
                w.varint(flags.len() as i32);
                flags.iter().for_each(|f| w.bool(*f));
                w.varint(strings.len() as i32);
                strings.iter().for_each(|s| w.string(s));
                w.varint(colors.len() as i32);
                colors.iter().for_each(|c| w.i32(*c));
            }
            Self::TooltipDisplay {
                split,
                hide,
                hidden,
            } => {
                if ids::active().is_none() {
                    w.bool(*split);
                }
                w.bool(*hide);
                // Without the components an older client being written for lacks.
                let kept = || {
                    hidden
                        .iter()
                        .map(|h| ids::component(*h))
                        .filter(|h| *h >= 0)
                };
                w.varint(kept().count() as i32);
                kept().for_each(|h| w.varint(h));
            }
            Self::Stacks(stacks) => {
                // A client names a bundle's item by its place in the list, so there one it lacks keeps its
                // place as a barrier. Loaded projectiles have no such places.
                let kept = || {
                    stacks
                        .iter()
                        .filter(|s| kind != component::CHARGED_PROJECTILES || sendable_template(s))
                };
                w.varint(kept().count() as i32);
                kept().for_each(|s| Template::write(s, w));
            }
            Self::Fireworks { flight, explosions } => {
                w.varint(*flight);
                w.varint(explosions.len() as i32);
                explosions.iter().for_each(|e| e.write(w));
            }
            Self::FireworkExplosion(e) => e.write(w),
            Self::LodestoneTracker { target, tracked } => {
                w.bool(target.is_some());
                if let Some((dimension, pos)) = target {
                    w.string(dimension);
                    w.i64(pack_block_pos(*pos));
                }
                w.bool(*tracked);
            }
            Self::WritableBook { pages, filtered } => {
                w.varint(pages.len() as i32);
                for (i, page) in pages.iter().enumerate() {
                    w.string(page);
                    match filtered.get(i).and_then(Option::as_ref) {
                        Some(f) => {
                            w.bool(true);
                            w.string(f);
                        }
                        None => w.bool(false),
                    }
                }
            }
            Self::WrittenBook(b) => {
                w.string(&b.title);
                match &b.title_filtered {
                    Some(f) => {
                        w.bool(true);
                        w.string(f);
                    }
                    None => w.bool(false),
                }
                w.string(&b.author);
                w.varint(b.generation);
                w.varint(b.pages.len() as i32);
                for (i, page) in b.pages.iter().enumerate() {
                    write_text_down(page, w);
                    match b.pages_filtered.get(i).and_then(Option::as_ref) {
                        Some(f) => {
                            w.bool(true);
                            write_text_down(f, w);
                        }
                        None => w.bool(false),
                    }
                }
                w.bool(b.resolved);
            }
        }
    }
}

fn read_profile_properties(
    r: &mut Reader,
    count_limit: usize,
    name_limit: usize,
) -> Result<Vec<(String, String, Option<String>)>> {
    let n = r.count(count_limit)?;
    let mut out = r.vec_for(n)?;
    for _ in 0..n {
        let name = r.string(name_limit)?;
        let value = r.string(32767)?;
        let signature = if r.bool()? {
            Some(r.string(32767)?)
        } else {
            None
        };
        Reader::grow_charged(&mut out, n);
        out.push((name, value, signature));
    }
    Ok(out)
}

fn read_optional_profile(r: &mut Reader) -> Result<Profile> {
    let name = if r.bool()? { Some(r.string(16)?) } else { None };
    let id = if r.bool()? { Some(r.uuid()?) } else { None };
    Ok(Profile {
        name,
        id,
        properties: read_profile_properties(r, 16, 64)?,
        skin: SkinPatch::default(),
    })
}
fn write_optional_profile(p: &Profile, w: &mut Writer) {
    w.bool(p.name.is_some());
    if let Some(name) = &p.name {
        w.string(name);
    }
    w.bool(p.id.is_some());
    if let Some(id) = p.id {
        w.uuid(id);
    }
    w.varint(p.properties.len() as i32);
    for (name, value, signature) in &p.properties {
        w.string(name);
        w.string(value);
        w.bool(signature.is_some());
        if let Some(signature) = signature {
            w.string(signature);
        }
    }
}
fn read_legacy_container(r: &mut Reader) -> Result<Vec<u8>> {
    let n = r.count(256)?;
    let mut w = Writer::new();
    w.varint(n as i32);
    for _ in 0..n {
        let stack = Slot::read(r)?;
        w.bool(stack.is_some());
        if let Some(stack) = stack {
            let _pinned = ids::unrenumbered();
            Template::write(&stack, &mut w);
        }
    }
    Ok(w.data)
}
fn write_legacy_container(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(bytes);
    let mut w = Writer::new();
    let n = r.count(256)?;
    w.varint(n as i32);
    for _ in 0..n {
        let stack = if r.bool()? {
            Some({
                let _pinned = ids::unrenumbered();
                Template::read(&mut r)?
            })
        } else {
            None
        };
        write_slot(stack.as_ref(), &mut w);
    }
    Ok(w.data)
}
/// Bees as a client before 1.21.9 writes them (a creative slot, a click), read into the pinned layout: each occupant
/// gets the entity type VarInt of a bee (a bee nest holds nothing else); its entity data (a compound) and the two
/// tick counts are kept as they are. A pre-1.21.5 sender's embedded custom names are JSON strings, normalized to
/// components like [`v1_21_5::read`] does for the typed layouts it can still read. The reverse of
/// [`write_untyped_bees`].
fn read_untyped_bees(r: &mut Reader) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    let n = r.count(65536)?;
    w.varint(n as i32);
    for _ in 0..n {
        w.varint(crate::adapter::pinned_ids::entity_type::BEE);
        if ids::quirks().components_before_1_21_5 {
            let mut tag = r.nbt()?;
            crate::adapter::client_session::text_down::sign_text_up(&mut tag);
            w.nbt(&tag);
        } else {
            let start = r.position();
            r.nbt()?;
            w.bytes(r.since(start));
        }
        w.varint(r.varint()?);
        w.varint(r.varint()?);
    }
    Ok(w.data)
}

/// A pinned `entity_data`, `block_entity_data` or `bees` value with the name of each entity or block entity type put into
/// its compound as `id`, which is how a client before 1.21.9 reads them (`CustomData`: the compound's `id` is the type).
/// The type VarInts stay, for [`v1_21_5::write`] to renumber and for [`typed_entity_data_down`] and
/// [`write_untyped_bees`] to drop. A compound that already has an `id` keeps it. `None` for a client that reads the
/// type as a VarInt, for bytes that are not that layout and for a type without a name: the value then goes as it is.
fn with_type_names(kind: i32, bytes: &[u8]) -> Option<Vec<u8>> {
    use crate::adapter::pinned_ids::{block_entity_type, entity_type};
    if !ids::quirks_written().bees_without_entity_type {
        return None;
    }
    let names = if kind == component::BLOCK_ENTITY_DATA {
        block_entity_type::NAMES
    } else {
        entity_type::NAMES
    };
    let mut r = Reader::new(bytes);
    let mut w = Writer::new();
    let bees = kind == component::BEES;
    let count = if bees { r.count(65536).ok()? } else { 1 };
    if bees {
        w.varint(count as i32);
    }
    for _ in 0..count {
        let id = r.varint().ok()?;
        w.varint(id);
        let mut tag = r.nbt().ok()?;
        if tag.get("id").is_none()
            && let Tag::Compound(map) = &mut tag
        {
            let name = names.get(usize::try_from(id).ok()?)?;
            map.insert(
                horizon_core::nbt::JavaString::from("id"),
                Tag::String(horizon_core::nbt::JavaString::from(*name)),
            );
        }
        w.nbt(&tag);
        if bees {
            w.varint(r.varint().ok()?);
            w.varint(r.varint().ok()?);
        }
    }
    (r.remaining() == 0).then_some(w.data)
}

/// Bees for a client before 1.21.9: each occupant's entity type VarInt is left out, its entity data (a
/// compound) and the two tick counts are kept as they are.
fn write_untyped_bees(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(bytes);
    let mut w = Writer::new();
    let n = r.count(65536)?;
    w.varint(n as i32);
    for _ in 0..n {
        r.varint()?;
        let start = r.position();
        r.nbt()?;
        w.bytes(r.since(start));
        w.varint(r.varint()?);
        w.varint(r.varint()?);
    }
    Ok(w.data)
}

/// entity_data and block_entity_data for an older client, after `v1_21_5::write` renumbered the type id to the
/// client's registry (and put the text in the older form). From 1.21.9 both are TypedEntityData: the id, then the
/// compound, so they stay as they are. Before 1.21.9 (`bees_without_entity_type`) the id is left out and the
/// compound stands alone. `None` keeps the value as it is.
fn typed_entity_data_down(bytes: &[u8]) -> Option<Vec<u8>> {
    let Some((active, ids::Way::Down)) = ids::active() else {
        return None;
    };
    if !active.quirks.bees_without_entity_type {
        return Some(bytes.to_vec());
    }
    let mut r = Reader::new(bytes);
    r.varint().ok()?;
    let start = r.position();
    r.nbt().ok()?;
    if r.remaining() != 0 {
        return None;
    }
    Some(r.since(start).to_vec())
}

/// entity_data and block_entity_data from an older client, the way back of [`typed_entity_data_down`]. From 1.21.9
/// the client's registry id comes first and is renumbered to the pinned one (a client's type that has no pinned
/// counterpart is refused). Before 1.21.9 the client sends a bare compound that names its type only as text, and
/// the engine has no table from such a name to a pinned id, so that is refused instead of misread as a type id.
fn typed_entity_data_up(kind: i32, active: &ids::Ids, r: &mut Reader) -> Result<Vec<u8>> {
    if active.quirks.bees_without_entity_type {
        return Err(crate::Error::new("entity data without a type id"));
    }
    let id = r.varint()?;
    let start = r.position();
    r.nbt()?;
    let id = if kind == component::BLOCK_ENTITY_DATA {
        active.block_entity_type.up(id)
    } else {
        active.entity_type.up(id)
    }
    .ok_or_else(|| crate::Error::new("entity data type absent from the pinned registry"))?;
    let mut w = Writer::new();
    w.varint(id);
    w.bytes(r.since(start));
    Ok(w.data)
}
/// A direct instrument (holder 0) before 26.3 has no durability_damage VarInt after its range: sound,
/// use duration, range, then the description. Written this way for 1.21.2 to 26.2 (`Way::Down`); 1.21.1
/// and older take `v1_21_1::write_instrument`.
fn write_instrument_down(bytes: &[u8]) -> Option<Vec<u8>> {
    // Only before 26.3: a 26.3 client reads the durability damage too.
    if !matches!(ids::active(), Some((ids, ids::Way::Down))
        if !ids.quirks.components_before_1_21_2 && ids.quirks.tag_slot_display_is_id)
    {
        return None;
    }
    let mut r = Reader::new(bytes);
    if r.varint().ok()? != 0 {
        return None;
    }
    skip::sound(&mut r).ok()?;
    r.f32().ok()?;
    r.f32().ok()?;
    let durability = r.position();
    r.varint().ok()?;
    let mut w = Writer::new();
    w.bytes(&bytes[..durability]);
    w.bytes(r.rest());
    Some(w.data)
}

/// Whether `damage_resistant` is being written down as a bare `TagKey` string (1.21.2–1.21.11).
fn bare_tag_resistance_down() -> bool {
    matches!(
        ids::active(),
        Some((ids, ids::Way::Down))
            if ids.quirks.either_holders_and_tag_resistance && !ids.quirks.components_before_1_21_2
    )
}

/// Whether an added component can be represented on the wire for the version currently being
/// written. Components the older client lacks (`ids::component < 0`) or whose pinned value has
/// no wire representation in that version (such as a direct-list `damage_resistant` HolderSet
/// for 1.21.2–1.21.11 bare-tag clients) are dropped before the patch count is written rather
/// than emitted verbatim.
pub(crate) fn sendable_added(kind: i32, c: &Component) -> bool {
    if ids::component(kind) < 0 {
        return false;
    }
    if kind == component::DAMAGE_RESISTANT && bare_tag_resistance_down() {
        return matches!(c, Component::Raw(bytes) if write_tag_resistance(bytes).is_ok());
    }
    true
}

/// A pinned damage_resistant naming a tag (a 0, then the tag) as a 1.21.2–1.21.11 client reads it:
/// the bare tag (TagKey.streamCodec). Direct-list holder sets have no bare-tag form and are dropped
/// by [`sendable_added`] before the patch is written.
fn write_tag_resistance(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(bytes);
    if r.varint()? != 0 {
        return Err(crate::Error::new("damage resistance is not a tag"));
    }
    let tag = r.string(32767)?;
    if r.remaining() != 0 {
        return Err(crate::Error::new("damage resistance has trailing bytes"));
    }
    let mut w = Writer::new();
    w.string(&tag);
    Ok(w.data)
}

/// A component patch as `DelimitedSlot` writes it (both counts, then each
/// value behind its length), kept from a stack that was read so one nobody
/// edited goes back byte for byte. It is no part of a stack's equality.
#[derive(Clone, Debug, Default)]
pub struct WirePatch(pub Option<Arc<[u8]>>);
impl WirePatch {
    /// Whether a patch in this form sets component `kind`.
    pub fn adds(patch: &[u8], kind: i32) -> bool {
        let mut r = Reader::new(patch);
        let Ok(positive) = r.count(65536) else {
            return false;
        };
        if r.count(65536).is_err() {
            return false;
        }
        (0..positive).any(|_| {
            let Ok(k) = r.varint() else {
                return false;
            };
            let Ok(len) = r.count(r.remaining()) else {
                return false;
            };
            r.bytes(len).is_ok() && k == kind
        })
    }
}
/// The `negative` removed component types of a patch: an older server's component the pinned version
/// lacks ([`ids::dropped_component`]) is left out.
fn read_removed(r: &mut Reader, negative: usize) -> Result<Vec<i32>> {
    let mut removed = r.vec_for(negative)?;
    for _ in 0..negative {
        let raw = r.varint()?;
        if ids::dropped_component(raw).is_none() {
            Reader::grow_charged(&mut removed, negative);
            removed.push(ids::component(raw));
        }
    }
    Ok(removed)
}

/// An added component `raw` (the sender's id) and its value from `r`: its pinned id, the value, and the
/// value's bytes in the pinned layout. An older server's component the pinned version lacks is read past
/// (`None`), and one whose layout changed since that server's version is read in its layout.
pub(crate) fn read_added<'a>(
    raw: i32,
    r: &mut Reader<'a>,
) -> Result<Option<(i32, Component, std::borrow::Cow<'a, [u8]>)>> {
    // Every way a stack holds another passes through here.
    let _nested = Nested::enter()?;
    if let Some(name) = ids::dropped_component(raw) {
        skip_dropped(name, r)?;
        return Ok(None);
    }
    let kind = ids::component(raw);
    match older_layout(kind, r)? {
        Older::Dropped => Ok(None),
        Older::Rewritten(bytes) => {
            // Already in the pinned numbering.
            let _pinned = ids::pinned();
            let component = Component::read(kind, &mut Reader::new(&bytes))?;
            Ok(Some((kind, component, bytes.into())))
        }
        Older::Pinned => {
            let start = r.position();
            let component = Component::read(kind, r)?;
            Ok(Some((kind, component, r.since(start).into())))
        }
    }
}

/// How [`older_layout`] found a component of an older server.
enum Older {
    /// What is left of it reads as the pinned version's.
    Pinned,
    /// Read past: the pinned version can't hold it.
    Dropped,
    /// Read, and written again in the pinned layout.
    Rewritten(Vec<u8>),
}

/// `minecraft:brick` (26.4): an older pot's undecorated side.
const BRICK: i32 = 1166;

/// A newer server's four optional pot sides, rewritten with their items' pinned ids. Kept out of
/// [`older_layout`]: that frame is on every nesting level of a stack, and a debug build reserves room for
/// every local of every arm.
#[inline(never)]
fn pot_templates(r: &mut Reader, w: &mut Writer) -> Result<()> {
    for _ in 0..4 {
        let side = if r.bool()? {
            Some(Template::read(r)?)
        } else {
            None
        };
        w.bool(side.is_some());
        if let Some(side) = side {
            let _pinned = ids::pinned();
            Template::write(&side, w);
        }
    }
    Ok(())
}

/// Reads the start of a component `kind` (a pinned id) whose layout changed since the version of the
/// server whose packet is read on this thread ([`ids::quirks`]).
fn older_layout(kind: i32, r: &mut Reader) -> Result<Older> {
    use component::*;
    let quirks = ids::quirks();
    // An older server's typed entity data and holder sets (below) renumber and drop what the pinned
    // registries lack; the 26.3 bridge, which refuses it, is for the layouts of the rest.
    let renumbered_below = older_than_26_3()
        && matches!(
            kind,
            REPAIRABLE | ENTITY_DATA | BLOCK_ENTITY_DATA | BEES | MOB_VISIBILITY
        );
    if !renumbered_below && let Some(bytes) = v26_3::read(kind, r)? {
        return Ok(Older::Rewritten(bytes));
    }
    Ok(match kind {
        // EitherHolder.streamCodec: ByteBufCodecs.either(the holder, its ResourceKey), a flag set for the
        // holder, which then reads as the pinned one does. A key names an entry of the server's registry
        // that the pinned holder can't point to without its numbering.
        DAMAGE_TYPE
        | INSTRUMENT
        | PROVIDES_TRIM_MATERIAL
        | JUKEBOX_PLAYABLE
        | CHICKEN_VARIANT
        | ZOMBIE_NAUTILUS_VARIANT
            if quirks.either_holders_and_tag_resistance =>
        {
            if r.bool()? {
                Older::Pinned
            } else {
                r.string(32767)?;
                Older::Dropped
            }
        }
        // TagKey.streamCodec: the tag's id. A HolderSet names a tag behind a 0. provides_banner_patterns
        // is a bare tag too until 26.1 (1.21.5 to 1.21.11 clients).
        DAMAGE_RESISTANT | PROVIDES_BANNER_PATTERNS if quirks.either_holders_and_tag_resistance => {
            let tag = r.string(32767)?;
            let mut w = Writer::new();
            w.varint(0);
            w.string(&tag);
            Older::Rewritten(w.data)
        }
        // DamageResistant in the pinned HolderSet layout (26.1 and 26.2; older sends a bare tag, above):
        // its entries are damage types — a synchronised registry, not blocks — and take their pinned
        // synced ids here.
        DAMAGE_RESISTANT if ids::reading_older() => {
            let mut w = Writer::new();
            match r.varint()? {
                0 => {
                    w.varint(0);
                    w.string(&r.string(32767)?);
                }
                first => {
                    let n = usize::try_from(first)
                        .map_err(|_| crate::Error::new("negative holder set size"))?
                        - 1;
                    if n > r.remaining() {
                        return Err(crate::Error::new("holder set past the end"));
                    }
                    w.varint(first);
                    for _ in 0..n {
                        w.varint(ids::synced_up("minecraft:damage_type", r.varint()?));
                    }
                }
            }
            Older::Rewritten(w.data)
        }
        // Repairable: a HolderSet<Item> kept as its bytes and sent on as
        // they are, so its items take their pinned ids here.
        REPAIRABLE if ids::reading_older() => {
            Older::Rewritten(v1_21_5::renumber_item_holder_set(r)?)
        }
        // BlocksAttacks.bypassedBy: a bare tag, not the pinned HolderSet (1.21.5 to 1.21.11). The whole
        // component is read in that layout and written again in the pinned one.
        BLOCKS_ATTACKS if quirks.blocks_attacks_bypass_is_tag => {
            let start = r.position();
            skip::blocks_attacks_tag(r)?;
            Older::Rewritten(skip::blocks_attacks_bypass(r.since(start), true)?)
        }
        // PotDecorations holds items on every side. 26.2 and older sent a list of
        // item ids with brick for none; newer releases send four optional templates.
        // Always rebuild it so nested item ids are normalised while an older server is read.
        POT_DECORATIONS if quirks.pot_decorations_are_items || ids::reading_older() => {
            let mut w = Writer::new();
            if quirks.pot_decorations_are_items {
                let n = r.count(4)?;
                let items = (0..n)
                    .map(|_| r.varint().map(ids::item))
                    .collect::<Result<Vec<_>>>()?;
                for side in 0..4 {
                    match items.get(side).filter(|&&item| item != BRICK) {
                        Some(&item) => {
                            w.bool(true);
                            w.varint(item);
                            w.varint(1);
                            w.varint(0);
                            w.varint(0);
                        }
                        None => w.bool(false),
                    }
                }
            } else {
                pot_templates(r, &mut w)?;
            }
            Older::Rewritten(w.data)
        }
        // Before 1.21.9 these are bare compounds without the type VarInt (`bees_without_entity_type`):
        // read the way a direct client's are, not as a typed value.
        ENTITY_DATA | BLOCK_ENTITY_DATA
            if ids::reading_older() && quirks.bees_without_entity_type =>
        {
            match ids::active() {
                Some((active, _)) => Older::Rewritten(typed_entity_data_up(kind, active, r)?),
                None => Older::Pinned,
            }
        }
        BEES if ids::reading_older() && quirks.bees_without_entity_type => {
            Older::Rewritten(read_untyped_bees(r)?)
        }
        // TypedEntityData (entity_data, block_entity_data): the type id takes its pinned
        // numbering; the bundled compound passes through byte-identical.
        ENTITY_DATA if ids::reading_older() => {
            let ty = ids::entity_type(r.varint()?);
            let start = r.position();
            r.nbt()?;
            if ty < 0 {
                Older::Dropped
            } else {
                let mut w = Writer::new();
                w.varint(ty);
                w.bytes(r.since(start));
                Older::Rewritten(w.data)
            }
        }
        BLOCK_ENTITY_DATA if ids::reading_older() => {
            let ty = ids::block_entity_type(r.varint()?);
            let start = r.position();
            r.nbt()?;
            if ty < 0 {
                Older::Dropped
            } else {
                let mut w = Writer::new();
                w.varint(ty);
                w.bytes(r.since(start));
                Older::Rewritten(w.data)
            }
        }
        // Bees: each occupant's entity type takes its pinned numbering (an occupant with
        // none is left out); its data and tick counts pass through byte-identical.
        BEES if ids::reading_older() => {
            let n = r.count(r.remaining())?;
            let mut entries: Vec<Vec<u8>> = r.vec_for(n)?;
            for _ in 0..n {
                Reader::grow_charged(&mut entries, n);
                let ty = ids::entity_type(r.varint()?);
                let start = r.position();
                r.nbt()?;
                r.varint()?;
                r.varint()?;
                if ty >= 0 {
                    let mut entry = Writer::new();
                    entry.varint(ty);
                    entry.bytes(r.since(start));
                    r.charge(entry.data.len())?;
                    entries.push(entry.data);
                }
            }
            let mut w = Writer::new();
            w.varint(entries.len() as i32);
            for entry in entries {
                w.bytes(&entry);
            }
            Older::Rewritten(w.data)
        }
        // MobVisibility: its entity-type holder set takes pinned ids (types with none drop
        // out); the visibility passes through.
        MOB_VISIBILITY if ids::reading_older() => {
            let mut w = Writer::new();
            match r.varint()? {
                0 => {
                    w.varint(0);
                    w.string(&r.string(32767)?);
                }
                first => {
                    let n = usize::try_from(first)
                        .map_err(|_| crate::Error::new("negative holder set size"))?
                        - 1;
                    if n > r.remaining() {
                        return Err(crate::Error::new("holder set past the end"));
                    }
                    let mut types: Vec<i32> = r.vec_for(n)?;
                    for _ in 0..n {
                        Reader::grow_charged(&mut types, n);
                        let ty = ids::entity_type(r.varint()?);
                        if ty >= 0 {
                            types.push(ty);
                        }
                    }
                    w.varint(types.len() as i32 + 1);
                    for ty in types {
                        w.varint(ty);
                    }
                }
            }
            w.f32(r.f32()?);
            Older::Rewritten(w.data)
        }
        // Adventure predicates and tool rules: their block holder sets are kept as these bytes, so
        // their blocks (and partial matchers' component types) take their pinned ids here
        // (properties and NBT pass through).
        CAN_PLACE_ON | CAN_BREAK
            if ids::reading_older() && !ids::quirks().components_before_1_21_5 =>
        {
            let n = r.count(r.remaining())?;
            let mut w = Writer::new();
            w.varint(n as i32);
            for _ in 0..n {
                rewrite_block_predicate(r, &mut w)?;
            }
            Older::Rewritten(w.data)
        }
        TOOL if ids::reading_older() && !ids::quirks().components_before_1_21_5 => {
            let n = r.count(r.remaining())?;
            let mut w = Writer::new();
            w.varint(n as i32);
            for _ in 0..n {
                renumber_block_holder_set(r, &mut w)?;
                if r.bool()? {
                    w.bool(true);
                    w.f32(r.f32()?);
                } else {
                    w.bool(false);
                }
                if r.bool()? {
                    w.bool(true);
                    w.bool(r.bool()?);
                } else {
                    w.bool(false);
                }
            }
            w.f32(r.f32()?);
            w.varint(r.varint()?);
            w.bool(r.bool()?);
            Older::Rewritten(w.data)
        }
        // A value holding item stacks is kept as its bytes and sent on as they are: written again, its
        // items take their pinned ids and layout.
        USE_REMAINDER | SULFUR_CUBE_CONTENT if ids::reading_older() => {
            let stack = if quirks.stacks_in_components {
                Slot::read(r)?.ok_or_else(|| crate::Error::new("an empty use_remainder"))?
            } else {
                Template::read(r)?
            };
            let mut w = Writer::new();
            let _pinned = ids::pinned();
            Template::write(&stack, &mut w);
            Older::Rewritten(w.data)
        }
        // ItemContainerContents: up to 256 slots, each an optional template (ItemStack.OPTIONAL_STREAM_CODEC
        // before 26.1).
        CONTAINER if ids::reading_older() => {
            let n = r.count(256)?;
            let slots = (0..n)
                .map(|_| {
                    if quirks.stacks_in_components {
                        Slot::read(r)
                    } else if r.bool()? {
                        Template::read(r).map(Some)
                    } else {
                        Ok(None)
                    }
                })
                .collect::<Result<Vec<_>>>()?;
            let mut w = Writer::new();
            let _pinned = ids::pinned();
            w.varint(n as i32);
            for slot in &slots {
                w.bool(slot.is_some());
                if let Some(stack) = slot {
                    Template::write(stack, &mut w);
                }
            }
            Older::Rewritten(w.data)
        }
        _ => Older::Pinned,
    })
}

/// A `HolderSet<Block>` value renumbered to the pinned numbering, written to `w` as it is read: a
/// named tag passes through, a block with no pinned counterpart drops out of the set.
fn renumber_block_holder_set(r: &mut Reader, w: &mut Writer) -> Result<()> {
    match r.varint()? {
        0 => {
            w.varint(0);
            w.string(&r.string(32767)?);
        }
        first => {
            let n = usize::try_from(first)
                .map_err(|_| crate::Error::new("negative holder set size"))?
                - 1;
            if n > r.remaining() {
                return Err(crate::Error::new("holder set past the end"));
            }
            let mut blocks: Vec<i32> = r.vec_for(n)?;
            for _ in 0..n {
                Reader::grow_charged(&mut blocks, n);
                let id = r.varint()?;
                let mapped = match ids::active() {
                    Some((ids, ids::Way::Up)) => ids.block.up(id),
                    _ => Some(id),
                };
                if let Some(block) = mapped {
                    blocks.push(block);
                }
            }
            w.varint(blocks.len() as i32 + 1);
            for block in blocks {
                w.varint(block);
            }
        }
    }
    Ok(())
}

/// One adventure-mode predicate (`BlockPredicate`) rewritten with pinned block ids: the blocks
/// holder set renumbered, properties and NBT copied byte-identical, exact matchers read through
/// `read_added` (a matcher for a component the pinned version dropped is left out), and partial
/// matchers' component-type ids renumbered to the pinned numbering (their NBT payload copied
/// byte-identical; a matcher for a dropped component is left out). Predicate-type ids have no
/// remap table, so they pass through unchanged.
fn rewrite_block_predicate(r: &mut Reader, w: &mut Writer) -> Result<()> {
    if r.bool()? {
        w.bool(true);
        renumber_block_holder_set(r, w)?;
    } else {
        w.bool(false);
    }
    let start = r.position();
    skip::block_properties_and_nbt(r)?;
    w.bytes(r.since(start));
    let n = r.count(r.remaining())?;
    let mut entries: Vec<(i32, Vec<u8>)> = r.vec_for(n)?;
    for _ in 0..n {
        Reader::grow_charged(&mut entries, n);
        // Both guards stay: `read_added`'s frame alone overflows the network
        // stack before the depth limit on deeply nested matchers (CI
        // overflowed at one level per matcher; two levels refuse cleanly).
        let _nested = Nested::enter()?;
        let raw = r.varint()?;
        if let Some((kind, value, _bytes)) = read_added(raw, r)? {
            // Serialize the normalized value: read_added's bytes are the
            // sender's where the pinned layout gained fields (a pre-1.21.6
            // attribute modifier gains its Display.Default here).
            let mut bytes = Writer::new();
            {
                let _pinned = ids::pinned();
                write_value(kind, &value, &mut bytes);
            }
            let bytes = bytes.data;
            r.charge(bytes.len())?;
            entries.push((kind, bytes));
        }
    }
    w.varint(entries.len() as i32);
    for (kind, bytes) in entries {
        w.varint(kind);
        w.bytes(&bytes);
    }
    // Partial matchers: a predicate type (true) or a component type (false), then the
    // predicate as NBT. Component-type ids keep the sender's numbering in pinned Raw
    // bytes and are read back as pinned ids by the hasher, so renumber them like exact
    // matchers (dropping ones the pinned version lacks) while copying the NBT.
    let n = r.count(r.remaining())?;
    let mut partials: Vec<(bool, i32, Vec<u8>)> = r.vec_for(n)?;
    for _ in 0..n {
        Reader::grow_charged(&mut partials, n);
        let is_predicate = r.bool()?;
        let raw = r.varint()?;
        let tag_start = r.position();
        r.nbt()?;
        if is_predicate {
            let bytes = r.since(tag_start).to_vec();
            r.charge(bytes.len())?;
            partials.push((true, raw, bytes));
        } else if ids::dropped_component(raw).is_none() {
            let kind = ids::component(raw);
            if kind >= 0 {
                let bytes = r.since(tag_start).to_vec();
                r.charge(bytes.len())?;
                partials.push((false, kind, bytes));
            }
        }
    }
    w.varint(partials.len() as i32);
    for (is_predicate, kind, bytes) in partials {
        w.bool(is_predicate);
        w.varint(kind);
        w.bytes(&bytes);
    }
    Ok(())
}

/// Reads past the value of `name`, a data component an older server sent that the pinned version lacks
/// ([`ids::dropped_component`]), as that server writes it.
fn skip_dropped(name: &str, r: &mut Reader) -> Result<()> {
    match name {
        // MapItemColor.STREAM_CODEC: ByteBufCodecs.INT.
        "minecraft:map_color" => r.i32().map(drop),
        // SwingAnimation.STREAM_CODEC: SwingAnimationType's id, then the duration, both VAR_INT.
        "minecraft:swing_animation" => {
            r.varint()?;
            r.varint().map(drop)
        }
        _ => Err(crate::Error::new(format!(
            "{name}: a component the pinned version no longer has"
        ))),
    }
}

impl WirePatch {
    /// The components and removals a patch in this form holds, read as
    /// [`DelimitedSlot`] does.
    pub fn decode(patch: &[u8]) -> Result<(Vec<(i32, Component)>, Vec<i32>)> {
        let mut r = Reader::new(patch);
        let positive = r.count(65536)?;
        let negative = r.count(65536)?;
        let mut added = r.vec_for(positive)?;
        for _ in 0..positive {
            let raw = r.varint()?;
            let len = r.count(r.remaining())?;
            if let Some((kind, component, _)) = r.within(len, |r| read_added(raw, r))? {
                Reader::grow_charged(&mut added, positive);
                added.push((kind, component));
            }
        }
        Ok((added, read_removed(&mut r, negative)?))
    }
}
impl PartialEq for WirePatch {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A non-empty item stack.
#[derive(Clone, Debug)]
pub struct Stack {
    pub item: i32,
    pub count: i32,
    pub added: Vec<(i32, Component)>,
    pub removed: Vec<i32>,
    /// The patch as it was read; [`DelimitedSlot`] writes it in place of
    /// `added` and `removed` when set. Only for a stack nobody has edited.
    pub wire: WirePatch,
}
/// The derive's equality, but `removed` element by element: `Vec`'s is a
/// `memcmp`, which on two empty lists (nearly every stack, compared each tick
/// it is tracked) costs AVX-512 CPUs a suppressed fault each time.
impl PartialEq for Stack {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            item,
            count,
            added,
            removed,
            wire,
        } = self;
        *item == other.item
            && *count == other.count
            && *added == other.added
            && removed.iter().eq(&other.removed)
            && *wire == other.wire
    }
}
impl Stack {
    pub fn new(item: i32, count: i32) -> Self {
        Self {
            item,
            count,
            added: Vec::new(),
            removed: Vec::new(),
            wire: WirePatch::default(),
        }
    }
    pub fn component(&self, kind: i32) -> Option<&Component> {
        self.added.iter().find(|(k, _)| *k == kind).map(|(_, c)| c)
    }
    pub fn damage(&self) -> i32 {
        match self.component(component::DAMAGE) {
            Some(Component::Int(d)) => *d,
            _ => 0,
        }
    }
}
/// ItemStack.OPTIONAL_STREAM_CODEC: `None` is the empty stack (count 0).
pub struct Slot;
impl Codec<Option<Stack>> for Slot {
    fn read(r: &mut Reader) -> Result<Option<Stack>> {
        read_stack(r, false)
    }
    fn write(v: &Option<Stack>, w: &mut Writer) {
        write_slot(v.as_ref(), w);
    }
}
fn write_slot(v: Option<&Stack>, w: &mut Writer) {
    if v1_20_3::writing() {
        v1_20_3::write_stack(v.map(stand_in::mark).as_deref(), w);
        return;
    }
    if v1_21_1::writing() {
        v1_21_1::write_stack(v.map(stand_in::mark).as_deref(), w);
        return;
    }
    if v1_21_4::writing() {
        v1_21_4::write_stack(v.map(stand_in::mark).as_deref(), w);
        return;
    }
    // An item an older client has no stand-in for reaches it as nothing.
    let item = v.map_or(-1, |s| ids::item(s.item));
    let Some(s) = v.filter(|_| item >= 0) else {
        w.varint(0);
        return;
    };
    w.varint(s.count);
    w.varint(item);
    write_patch(&stand_in::mark(s), w);
}

/// A component value as the version being written for reads it. Values kept as their pinned bytes that hold
/// items (a pot's sides, a container's slots, a use remainder) are read again and written with that
/// version's item ids, and a pot's sides as 26.2's item ids when it reads them so
/// ([`ids::Quirks::pot_decorations_are_items`]). Written as they are when nothing is renumbered.
/// Whether a client through 1.21.4 reads a show-in-tooltip Boolean after this component's value (a stack writes it
/// itself). A trade cost's components are written bare, so they add it (true: shown) themselves.
pub(crate) fn has_tooltip_flag(kind: i32) -> bool {
    matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.components_before_1_21_5)
        && v1_21_4::TOOLTIP_FLAGS.contains(&kind)
}

/// A `PotionContents` tail (custom effects, then the custom name) rewritten for an older
/// client: effects with no counterpart there drop out (their hidden-effect details carry
/// no ids); the name passes through. `None` when the tail does not parse as written.
fn potion_rest_down(rest: &[u8]) -> Option<Vec<u8>> {
    fn details(r: &mut Reader) -> Option<()> {
        let _nested = Nested::enter().ok()?;
        r.varint().ok()?;
        r.varint().ok()?;
        r.bool().ok()?;
        r.bool().ok()?;
        r.bool().ok()?;
        if r.bool().ok()? {
            details(r)?;
        }
        Some(())
    }
    let (down, _) = ids::active()?;
    let mut r = Reader::new(rest);
    let n = r.count(rest.len()).ok()?;
    let mut entries: Vec<Vec<u8>> = r.vec_for(n).ok()?;
    for _ in 0..n {
        Reader::grow_charged(&mut entries, n);
        let effect = r.varint().ok()?;
        let start = r.position();
        details(&mut r)?;
        if let Some(mapped) = down.mob_effect.down(effect) {
            let mut entry = Writer::new();
            entry.varint(mapped);
            entry.bytes(r.since(start));
            r.charge(entry.data.len()).ok()?;
            entries.push(entry.data);
        }
    }
    let start = r.position();
    if r.bool().ok()? {
        r.string(32767).ok()?;
    }
    if r.remaining() != 0 {
        return None;
    }
    let mut w = Writer::new();
    w.varint(entries.len() as i32);
    for entry in entries {
        w.bytes(&entry);
    }
    w.bytes(r.since(start));
    Some(w.data)
}

pub(crate) fn write_value(kind: i32, c: &Component, w: &mut Writer) {
    write_prepared(kind, c, None, w);
}

/// [`write_value`] with a raw value's bytes for the client already worked out ([`raw_bytes`]), so a value is
/// converted once however many places use it.
fn write_prepared(kind: i32, c: &Component, raw: Option<&[u8]>, w: &mut Writer) {
    use component::*;
    let quirks = ids::quirks_written();
    let renumbered = matches!(ids::active(), Some((_, ids::Way::Down)));
    let held = match kind {
        POT_DECORATIONS | USE_REMAINDER | SULFUR_CUBE_CONTENT => true,
        // Before 26.1 these hold ItemStacks, written by another codec.
        CONTAINER => !quirks.stacks_in_components,
        // Before 26.1 a bare tag (see older_layout), without the HolderSet's 0.
        PROVIDES_BANNER_PATTERNS => quirks.either_holders_and_tag_resistance,
        _ => false,
    };
    // These are EitherHolders until 26.1 (the codecs go through EitherHolder.streamCodec in the 1.21.4, 1.21.5,
    // 1.21.8, 1.21.10 and 1.21.11 client jars): a flag set for the holder, which is what the pinned value is.
    // An instrument is a plain holder until 1.21.4 (its InstrumentComponent wrapper is 1.21.5's).
    let either = match kind {
        JUKEBOX_PLAYABLE
        | PROVIDES_TRIM_MATERIAL
        | DAMAGE_TYPE
        | CHICKEN_VARIANT
        | ZOMBIE_NAUTILUS_VARIANT => true,
        INSTRUMENT => !quirks.components_before_1_21_5,
        _ => false,
    };
    if renumbered && either && quirks.either_holders_and_tag_resistance {
        w.bool(true);
    }
    // A direct TrimMaterial is a MaterialAssetGroup for these clients, as the trim component's is
    // (`Component::TrimDirect`): the 26.3 palette form fails their decoder.
    if kind == PROVIDES_TRIM_MATERIAL
        && renumbered
        && quirks.trim_material_asset_group
        && let Component::Raw(bytes) = c
        && let Some(material) = direct_trim_material(bytes)
    {
        w.varint(0);
        material.write_asset_group(w);
        return;
    }
    // Before 1.21.2 a potion has no custom name, which the generic writer below adds (see v1_21_1::write_potion).
    if kind == POTION_CONTENTS && v1_21_1::writing() {
        let mut potion = Writer::new();
        if v1_21_1::write_potion(c, &mut potion).is_ok() {
            w.bytes(&potion.data);
            return;
        }
    }
    if !renumbered || !held {
        return match raw {
            Some(bytes) => w.bytes(bytes),
            None => c.write(kind, w),
        };
    }
    let pinned = {
        let _pinned = ids::pinned();
        let mut b = Writer::new();
        c.write(kind, &mut b);
        b.data
    };
    match value_down(kind, quirks, &pinned) {
        Ok(bytes) => w.bytes(&bytes),
        Err(_) => w.bytes(&pinned),
    }
}

/// The material of a pinned `provides_trim_material` holder that is direct (a 0, the palette id, the description);
/// None for a registry id or anything longer.
fn direct_trim_material(bytes: &[u8]) -> Option<TrimMaterial> {
    let mut r = Reader::new(bytes);
    if r.varint().ok()? != 0 {
        return None;
    }
    let material = TrimMaterial::read(&mut r).ok()?;
    (r.remaining() == 0).then_some(material)
}

/// A stack template as the pinned version wrote it.
fn read_pinned(r: &mut Reader) -> Result<Stack> {
    let _pinned = ids::pinned();
    Template::read(r)
}

/// The pinned bytes of an item-holding component (see [`write_value`]) in the numbering written now.
fn value_down(kind: i32, quirks: ids::Quirks, pinned: &[u8]) -> Result<Vec<u8>> {
    use component::*;
    let mut r = Reader::new(pinned);
    let mut w = Writer::new();
    match kind {
        // Back, left, right, front: each an optional template of one item.
        POT_DECORATIONS => {
            let mut sides = Vec::with_capacity(4);
            for _ in 0..4 {
                let side = if r.bool()? {
                    Some(read_pinned(&mut r)?)
                } else {
                    None
                };
                // A sherd the older side lacks leaves its side bare.
                sides.push(side.filter(sendable_template));
            }
            if quirks.pot_decorations_are_items {
                // ByteBufCodecs.registry(ITEM).apply(list(4)): a brick for an undecorated side.
                w.varint(4);
                for side in &sides {
                    w.varint(ids::item(side.as_ref().map_or(BRICK, |s| s.item)));
                }
            } else {
                for side in &sides {
                    w.bool(side.is_some());
                    if let Some(s) = side {
                        Template::write(s, &mut w);
                    }
                }
            }
        }
        CONTAINER => {
            let n = r.count(256)?;
            w.varint(n as i32);
            for _ in 0..n {
                let slot = r.bool()?;
                let stack = if slot {
                    Some(read_pinned(&mut r)?)
                } else {
                    None
                };
                // A stack the older side lacks leaves its slot empty.
                let stack = stack.filter(sendable_template);
                w.bool(stack.is_some());
                if let Some(s) = &stack {
                    Template::write(s, &mut w);
                }
            }
        }
        // Only held (see write_value) before 26.1: the tag's id, without the HolderSet's 0 in front.
        PROVIDES_BANNER_PATTERNS => {
            if r.varint()? != 0 {
                return Err(crate::Error::new("provides_banner_patterns is not a tag"));
            }
            w.string(&r.string(32767)?);
        }
        _ => {
            let stack = read_pinned(&mut r)?;
            if quirks.stacks_in_components {
                Slot::write(&Some(never_empty(&stack).into_owned()), &mut w);
            } else {
                Template::write(&stack, &mut w);
            }
        }
    }
    Ok(w.data)
}

/// A stack's components, without those an older client being written for lacks.
/// A raw component's bytes for the client being written: `Ok(None)` when they
/// go as they are, an error when the value has no form on its side.
/// Whether the version on the other side of the wire (the client written for, the server read from) is
/// older than 26.3.
pub(super) fn older_than_26_3() -> bool {
    matches!(ids::active(), Some((ids, _)) if ids.quirks.tag_slot_display_is_id)
}

/// Whether the client being written for is older than 26.3 (so it also lacks what 26.3 added).
pub(super) fn client_before_26_3() -> bool {
    matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.tag_slot_display_is_id)
}

fn raw_for_client(kind: i32, bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    if kind == component::CONTAINER
        && matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.count_first_templates)
    {
        return Ok(write_legacy_container(bytes).ok());
    }
    if kind == component::BEES
        && matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.bees_without_entity_type)
    {
        // A pre-1.21.5 client also reads the occupants' text as JSON strings: convert first (the
        // pinned type VarInts are still there), then leave those VarInts out.
        let named = with_type_names(kind, bytes);
        let source = named.as_deref().unwrap_or(bytes);
        let converted = match v1_21_5::write(kind, source)? {
            Some(converted) => converted,
            None => source.to_vec(),
        };
        return write_untyped_bees(&converted).map(Some);
    }
    if (kind == component::ENTITY_DATA || kind == component::BLOCK_ENTITY_DATA)
        && matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.bees_without_entity_type)
    {
        // The type is renumbered (and the pre-1.21.5 text converted) first; before 1.21.9 the
        // client reads no type at all, so a type its registry lacks is no reason to keep it.
        let named = with_type_names(kind, bytes);
        let source = named.as_deref().unwrap_or(bytes);
        return Ok(match v1_21_5::write(kind, source)? {
            Some(converted) => typed_entity_data_down(&converted),
            None => typed_entity_data_down(source),
        });
    }
    if kind == component::DAMAGE_RESISTANT && bare_tag_resistance_down() {
        // A direct-list holder set has no bare-tag form: an error, so it is left out.
        return write_tag_resistance(bytes).map(Some);
    }
    if kind == component::INSTRUMENT
        && let Some(bytes) = write_instrument_down(bytes)
    {
        return Ok(Some(bytes));
    }
    if let Some(bytes) = v1_21_5::write(kind, bytes)? {
        return Ok(Some(bytes));
    }
    v26_3::write(kind, bytes).transpose()
}

/// The bytes raw component `c` goes out as for the client being written (what [`Component::write`] writes for
/// it), `None` for any other component; an error when the value has no form on the client's side.
fn raw_bytes(kind: i32, c: &Component) -> Result<Option<Cow<'_, [u8]>>> {
    let Component::Raw(bytes) = c else {
        return Ok(None);
    };
    Ok(Some(match raw_for_client(kind, bytes)? {
        Some(converted) => Cow::Owned(converted),
        None => Cow::Borrowed(bytes.as_slice()),
    }))
}

/// The added components that can be written for the client, each with its raw bytes ([`raw_bytes`]): the id
/// exists there, and for an older client a raw value converts (one that doesn't is left out of the patch).
/// Each value is converted once and the result written: converting a 1.21.8 container writes its stacks'
/// patches, so converting once per check multiplied the work with every nesting level.
fn prepared(s: &Stack) -> Vec<(i32, &Component, Option<Cow<'_, [u8]>>)> {
    let down = matches!(ids::active(), Some((_, ids::Way::Down)));
    s.added
        .iter()
        .filter(|(kind, _)| ids::component(*kind) >= 0)
        .filter_map(|(kind, c)| match raw_bytes(*kind, c) {
            Ok(raw) => Some((*kind, c, raw)),
            Err(_) if down => None,
            Err(_) => Some((*kind, c, None)),
        })
        .collect()
}

fn write_patch(s: &Stack, w: &mut Writer) {
    let has = |kind: i32| ids::component(kind) >= 0;
    let added = prepared(s);
    w.varint(added.len() as i32);
    w.varint(s.removed.iter().filter(|k| has(**k)).count() as i32);
    for (kind, c, raw) in &added {
        w.varint(ids::component(*kind));
        write_prepared(*kind, c, raw.as_deref(), w);
    }
    for kind in s.removed.iter().filter(|k| has(**k)) {
        w.varint(ids::component(*kind));
    }
}

/// A stack of either optional codec: with `delimited` each component value
/// has a length in front (DataComponentPatch.DELIMITED_STREAM_CODEC). The
/// patch is also kept, in the delimited form, for [`Stack::wire`].
fn read_stack(r: &mut Reader, delimited: bool) -> Result<Option<Stack>> {
    let mut stack = read_stack_as_sent(r, delimited)?;
    if let Some(stack) = &mut stack {
        stand_in::restore(stack);
    }
    Ok(stack)
}

fn read_stack_as_sent(r: &mut Reader, delimited: bool) -> Result<Option<Stack>> {
    if v1_20_3::reading() {
        return v1_20_3::read_stack(r);
    }
    if v1_21_1::reading() {
        return v1_21_1::read_stack(r);
    }
    if v1_21_4::reading() {
        return v1_21_4::read_stack(r);
    }
    let count = r.varint()?;
    if count <= 0 {
        return Ok(None);
    }
    let item = ids::item(r.varint()?);
    let positive = r.count(65536)?;
    let negative = r.count(65536)?;
    let mut added = r.vec_for(positive)?;
    let mut values = r.vec_for(positive)?;
    for _ in 0..positive {
        let raw = r.varint()?;
        let read = if delimited {
            let len = r.count(r.remaining())?;
            r.within(len, |component_reader| {
                let read = read_added(raw, component_reader)?;
                if read
                    .as_ref()
                    .is_some_and(|(kind, ..)| custom::contains(*kind))
                    && component_reader.remaining() != 0
                {
                    return Err(crate::Error::new("trailing custom component data"));
                }
                Ok(read)
            })?
        } else {
            read_added(raw, r)?
        };
        if let Some((kind, component, value)) = read {
            Reader::grow_charged(&mut values, positive);
            Reader::grow_charged(&mut added, positive);
            values.push(value);
            added.push((kind, component));
        }
    }
    let removed = read_removed(r, negative)?;
    // The wire patch is kept only when it is non-empty and no adapter is
    // renumbering (adapter bytes may still contain older ids; the patch is
    // rebuilt from normalized values): build it, at its exact size, only then.
    let wire = if (!added.is_empty() || !removed.is_empty()) && ids::active().is_none() {
        let capacity = varint_size(added.len() as i32)
            + varint_size(removed.len() as i32)
            + added
                .iter()
                .zip(&values)
                .map(|((kind, _), value)| {
                    varint_size(*kind) + varint_size(value.len() as i32) + value.len()
                })
                .sum::<usize>()
            + removed.iter().map(|kind| varint_size(*kind)).sum::<usize>();
        let mut patch = Writer {
            data: Vec::with_capacity(capacity),
            large_nbt: Vec::new(),
        };
        patch.varint(added.len() as i32);
        patch.varint(removed.len() as i32);
        for ((kind, _), value) in added.iter().zip(&values) {
            patch.varint(*kind);
            patch.byte_array(value);
        }
        removed.iter().for_each(|kind| patch.varint(*kind));
        Some(patch.data.into())
    } else {
        None
    };
    Ok(Some(Stack {
        item,
        count,
        added,
        removed,
        wire: WirePatch(wire),
    }))
}

/// ItemStack.OPTIONAL_UNTRUSTED_STREAM_CODEC (`SetCreativeModeSlot`): as [`Slot`],
/// but every component value goes behind its byte length
/// (DataComponentPatch.DELIMITED_STREAM_CODEC), so a server skips what it can't read.
pub struct DelimitedSlot;
impl Codec<Option<Stack>> for DelimitedSlot {
    fn read(r: &mut Reader) -> Result<Option<Stack>> {
        read_stack(r, true)
    }
    fn write(v: &Option<Stack>, w: &mut Writer) {
        if v1_20_3::writing() {
            v1_20_3::write_stack(v.as_ref().map(stand_in::mark).as_deref(), w);
            return;
        }
        if v1_21_1::writing() {
            v1_21_1::write_stack(v.as_ref().map(stand_in::mark).as_deref(), w);
            return;
        }
        if v1_21_4::writing() {
            v1_21_4::write_stack(v.as_ref().map(stand_in::mark).as_deref(), w);
            return;
        }
        // What the other side lacks (-1) is left out, as `write_slot` does: an item as an empty slot,
        // a component dropped from the patch.
        let item = v.as_ref().map_or(-1, |s| ids::item(s.item));
        let Some(s) = v.as_ref().filter(|_| item >= 0) else {
            w.varint(0);
            return;
        };
        w.varint(s.count);
        w.varint(item);
        let s = &*stand_in::mark(s);
        // The patch as read holds the pinned version's component ids: written again from the values when
        // they are being renumbered.
        if let Some(patch) = &s.wire.0
            && ids::active().is_none()
        {
            w.bytes(patch);
            return;
        }
        let has = |kind: i32| ids::component(kind) >= 0;
        let added = prepared(s);
        let removed: Vec<_> = s.removed.iter().filter(|k| has(**k)).collect();
        w.varint(added.len() as i32);
        w.varint(removed.len() as i32);
        for (kind, c, raw) in &added {
            w.varint(ids::component(*kind));
            let mut value = Writer::new();
            write_prepared(*kind, c, raw.as_deref(), &mut value);
            w.byte_array(&value.data);
        }
        for kind in removed {
            w.varint(ids::component(*kind));
        }
    }
}

/// ItemStackTemplate.STREAM_CODEC: the item, the count, then the patch.
pub struct Template;
impl Codec<Stack> for Template {
    fn read(r: &mut Reader) -> Result<Stack> {
        if ids::quirks().count_first_templates {
            return read_stack(r, false)?.ok_or_else(|| crate::Error::new("empty item template"));
        }
        let item = ids::item(r.varint()?);
        let count = r.varint()?;
        let positive = r.count(65536)?;
        let negative = r.count(65536)?;
        let mut added = r.vec_for(positive)?;
        for _ in 0..positive {
            let raw = r.varint()?;
            if let Some((kind, component, _)) = read_added(raw, r)? {
                Reader::grow_charged(&mut added, positive);
                added.push((kind, component));
            }
        }
        let removed = read_removed(r, negative)?;
        let mut stack = Stack {
            item,
            count,
            added,
            removed,
            wire: WirePatch::default(),
        };
        stand_in::restore(&mut stack);
        Ok(stack)
    }
    fn write(s: &Stack, w: &mut Writer) {
        let s = &*never_empty(s);
        if matches!(ids::active(),Some((ids,ids::Way::Down)) if ids.quirks.count_first_templates) {
            write_slot(Some(s), w);
            return;
        }
        w.varint(ids::item(s.item));
        w.varint(s.count);
        write_patch(&stand_in::mark(s), w);
    }
}

/// The stack to write where an older client takes no empty one and refuses an unknown item: a barrier of the
/// same count for an item it lacks.
pub(crate) fn never_empty(s: &Stack) -> Cow<'_, Stack> {
    match ids::active() {
        Some((_, ids::Way::Down)) if ids::item(s.item) < 0 => {
            Cow::Owned(Stack::new(BARRIER, s.count))
        }
        _ => Cow::Borrowed(s),
    }
}

/// Whether the side a template is written for has its item: the list, slot or pot side holding one it lacks
/// leaves it out.
fn sendable_template(s: &Stack) -> bool {
    ids::item(s.item) >= 0 || !matches!(ids::active(), Some((_, ids::Way::Down)))
}

/// HashedStack: what the client believes a slot holds. Component values are
/// sent as hashes ([`Hashed::create`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Hashed {
    pub item: i32,
    pub count: i32,
    pub added: Vec<(i32, i32)>,
    pub removed: Vec<i32>,
}
impl Hashed {
    /// The stack hashed without registry names: only components that hold no
    /// registry id get a hash (see [`Hashed::create`]).
    pub fn of(stack: &Stack) -> Self {
        Self::create(stack, &NoNames)
    }
}
pub struct HashedSlot;
impl Codec<Option<Hashed>> for HashedSlot {
    fn read(r: &mut Reader) -> Result<Option<Hashed>> {
        if !r.bool()? {
            return Ok(None);
        }
        // An older client's own item and component ids, as every other stack reader maps them.
        let item = ids::item(r.varint()?);
        let count = r.varint()?;
        let n = r.count(256)?;
        let added = (0..n)
            .map(|_| Ok((ids::component(r.varint()?), r.i32()?)))
            .collect::<Result<_>>()?;
        let n = r.count(256)?;
        let removed = (0..n)
            .map(|_| r.varint().map(ids::component))
            .collect::<Result<_>>()?;
        Ok(Some(Hashed {
            item,
            count,
            added,
            removed,
        }))
    }
    fn write(v: &Option<Hashed>, w: &mut Writer) {
        // As in `DelimitedSlot::write`: an item the other side lacks as no stack, its components left out.
        let item = v.as_ref().map_or(-1, |h| ids::item(h.item));
        let Some(h) = v.as_ref().filter(|_| item >= 0) else {
            w.bool(false);
            return;
        };
        w.bool(true);
        w.varint(item);
        w.varint(h.count);
        let added: Vec<(i32, i32)> = h
            .added
            .iter()
            .map(|(k, hash)| (ids::component(*k), *hash))
            .filter(|(k, _)| *k >= 0)
            .collect();
        w.varint(added.len() as i32);
        for (k, hash) in added {
            w.varint(k);
            w.i32(hash);
        }
        let removed: Vec<i32> = h
            .removed
            .iter()
            .map(|k| ids::component(*k))
            .filter(|k| *k >= 0)
            .collect();
        w.varint(removed.len() as i32);
        for k in removed {
            w.varint(k);
        }
    }
}

// Generated retained-allocation traversals; regenerate with protocol-retained-gen.
impl crate::retained::OwnedHeap for Nested {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for WrittenBook {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            title,
            title_filtered,
            author,
            generation,
            pages,
            pages_filtered,
            resolved,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(title))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(title_filtered))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(author))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(generation))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pages))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pages_filtered))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(resolved))
    }
}
impl crate::retained::OwnedHeap for Component {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::Int(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Unit => 0usize,
            Self::Bool(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Text(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Nbt(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Ident(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Lore(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Enchantments(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::AttackRange(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Potion {
                potion,
                color,
                rest,
            } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(potion))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(color))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(rest)),
            Self::Profile(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::CustomModelData {
                floats,
                flags,
                strings,
                colors,
            } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(floats))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(flags))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(strings))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(colors)),
            Self::TooltipDisplay {
                split,
                hide,
                hidden,
            } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(split))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(hide))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(hidden)),
            Self::WritableBook { pages, filtered } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pages))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(filtered)),
            Self::WrittenBook(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Stacks(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Fireworks { flight, explosions } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(flight))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(explosions)),
            Self::FireworkExplosion(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::LodestoneTracker { target, tracked } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(target))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(tracked)),
            Self::Trim { material, pattern } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(material))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pattern)),
            Self::TrimDirect { material, pattern } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(material))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pattern)),
            Self::StewEffects(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Instrument(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::BannerPatterns(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::PaintingVariant(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Raw(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
        }
    }
}
impl crate::retained::OwnedHeap for FireworkExplosion {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            shape,
            colors,
            fade,
            trail,
            twinkle,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(shape))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(colors))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(fade))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(trail))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(twinkle))
    }
}
impl crate::retained::OwnedHeap for Profile {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            name,
            id,
            properties,
            skin,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(name))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(id))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(properties))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(skin))
    }
}
impl crate::retained::OwnedHeap for SkinPatch {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            body,
            cape,
            elytra,
            slim,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(body))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(cape))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(elytra))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(slim))
    }
}
impl crate::retained::OwnedHeap for WirePatch {
    fn owned_heap_bytes(&self) -> usize {
        let Self(field_0) = self;
        0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
    }
}
impl crate::retained::OwnedHeap for Older {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::Pinned => 0usize,
            Self::Dropped => 0usize,
            Self::Rewritten(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
        }
    }
}
impl crate::retained::OwnedHeap for Stack {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            item,
            count,
            added,
            removed,
            wire,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(item))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(count))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(added))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(removed))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(wire))
    }
}
impl crate::retained::OwnedHeap for Slot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for DelimitedSlot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for Template {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for Hashed {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            item,
            count,
            added,
            removed,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(item))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(count))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(added))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(removed))
    }
}
impl crate::retained::OwnedHeap for HashedSlot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
// End generated retained traversals.

#[cfg(test)]
mod tests;
