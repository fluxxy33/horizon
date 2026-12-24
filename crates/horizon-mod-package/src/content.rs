//! A content mod's `assets/` and `data/` (API 0.2, docs/modpacks.md): the
//! files it adds to the game's resource tree, and the blocks, items, mob
//! effects, entity types, menu types and processing machines it declares in
//! `data/<id>/horizon/{block,item,mob_effect,entity_type,menu,machine}/`.
//!
//! Content is data, not code: nothing here executes. What a mod
//! may add is fenced instead. Its own namespaces (its id and the ones its
//! manifest lists), plus additions to vanilla tags, to the convention
//! tags (`c`, which NeoForge and Fabric mods share), to the villagers'
//! work-block tags (`horizon:villager_secondary_poi/<job>`) and to the
//! golem-head tag (`horizon:golem_heads`). Paths are plain, files
//! and totals are capped, vanilla ids cannot be redefined, and no two mods
//! share a namespace ([`clash`]).
use crate::manifest::Manifest;
pub use horizon_core::arm_pose::ArmPose;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::{Path, PathBuf},
};

/// Content files per mod, bytes per file and bytes per mod. A big decoration mod carries
/// more than 65,536 files (about 87,000 in about 200 MiB), so the file count is
/// 2^18 and the bytes stay what bounds a mod. `MAX_FILE`/`MAX_TOTAL` remain the
/// primary byte-size guards; `HORIZON_MAX_CONTENT_FILES` overrides [`MAX_FILES`]
/// when set to a positive integer.
pub const MAX_FILES: usize = 1 << 18;
/// Environment override for the content-file cap. Parsed as a positive integer.
/// Invalid or zero values fall back to [`MAX_FILES`].
pub const MAX_FILES_ENV: &str = "HORIZON_MAX_CONTENT_FILES";
pub const MAX_FILE: u64 = 16 << 20;
pub const MAX_TOTAL: u64 = 512 << 20;

/// Returns the active content-file cap.
///
/// Default is [`MAX_FILES`]. `HORIZON_MAX_CONTENT_FILES` overrides it when set to a
/// positive integer; invalid values fall back to the default.
pub fn max_files() -> usize {
    parse_max_files(std::env::var(MAX_FILES_ENV).ok().as_deref())
}

fn parse_max_files(value: Option<&str>) -> usize {
    value
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(MAX_FILES)
}

/// Why the game would refuse a content file for what it is, not where it lies
/// ([`check_path`]): an executable, by its extension or its first bytes (a `#!`
/// script, an ELF, Mach-O, PE or wasm binary). A tool that writes content,
/// such as a port of a Java mod, leaves such a file out; the game refuses the
/// whole mod for one.
pub fn check_bytes(name: &str, bytes: &[u8]) -> Result<(), String> {
    crate::manifest::check_file(name, 0o100_644, || Ok(bytes)).map_err(|e| e.to_string())
}

/// Checks a content path: `assets/` or `data/`, then `/`-separated parts of
/// `[a-z0-9_.-]`, none of them `.` or `..` and none ending in `.` (vanilla's
/// resource-location characters, so the path means the same on every OS: Windows
/// drops a trailing dot). No part is a Windows device name or over 255 bytes either.
pub fn check_path(name: &str) -> Result<(), String> {
    let bad = || format!("{name:?} is not a plain assets/ or data/ path");
    let mut parts = name.split('/');
    if !matches!(parts.next(), Some("assets" | "data")) {
        return Err(bad());
    }
    let mut count = 0;
    for part in parts {
        count += 1;
        let chars_ok = part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b));
        if part.is_empty() || part.ends_with('.') || !chars_ok {
            return Err(bad());
        }
        if let Some(why) = crate::manifest::part_problem(part) {
            return Err(format!("{name:?}: {why}; rename it"));
        }
    }
    // assets/<namespace>/<file> at least.
    if count < 2 {
        return Err(bad());
    }
    Ok(())
}

/// The shared resource namespace fence for folders and native archives.
pub(crate) fn check_namespace(name: &str, manifest: &Manifest) -> Result<(), String> {
    let mut parts = name.splitn(3, '/');
    let (top, namespace, rest) = (
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
        parts.next().unwrap_or(""),
    );
    let id = manifest.id.as_str();
    let own = namespace == id;
    let owned = own || manifest.namespaces.iter().any(|n| n == namespace);
    // Vanilla's own files stay vanilla's; a mod may only add to its
    // tags and atlases, and to the convention tags mods share.
    let shared = matches!(namespace, "minecraft" | "c");
    let atlas = top == "assets" && namespace == "minecraft" && rest.starts_with("atlases/");
    // A vanilla item's model definition (`assets/minecraft/items/<item>.json`, one flat file per item): the
    // way to change how a vanilla item is drawn (use and eating animations, per-state models). The models
    // and textures it names may be the mod's own or vanilla's; the check does not restrict them.
    let item_definition = top == "assets"
        && namespace == "minecraft"
        && rest
            .strip_prefix("items/")
            .and_then(|file| file.strip_suffix(".json"))
            .is_some_and(|item| {
                !item.is_empty()
                    && item
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
    // The blocks each job's villagers also work at, which the villager brain reads: one
    // `<job>.json` per job, nothing deeper; the rest of the `horizon` namespace stays the game's.
    let villager_poi = top == "data"
        && namespace == "horizon"
        && rest
            .strip_prefix("tags/block/villager_secondary_poi/")
            .and_then(|file| file.strip_suffix(".json"))
            .is_some_and(|job| {
                !job.is_empty()
                    && job
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
    let golem_heads =
        top == "data" && namespace == "horizon" && rest == "tags/block/golem_heads.json";
    let allowed = owned
        || (top == "data" && shared && rest.starts_with("tags/"))
        || atlas
        || item_definition
        || villager_poi
        || golem_heads;
    if !allowed {
        return Err(format!(
            "{name}: a mod adds files in its own namespaces ({top}/{id}/ and those listed in namespaces), to vanilla and convention (c) tags, to the villagers' work-block tags (data/horizon/tags/block/villager_secondary_poi/<job>.json, <job> of [a-z0-9_]), to the golem-head tag (data/horizon/tags/block/golem_heads.json), to vanilla's atlases, or to a vanilla item's model definition (assets/minecraft/items/<item>.json)"
        ));
    }

    Ok(())
}

/// A vanilla identifier, `minecraft:path`.
/// `Identifier.isValidNamespace` and `isValidPath` on an id with both parts
/// given: `[a-z0-9_.-]`, and `/` in the path too.
pub fn namespaced_id(id: &str) -> bool {
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b);
    id.split_once(':').is_some_and(|(namespace, path)| {
        !namespace.is_empty()
            && !path.is_empty()
            && namespace.bytes().all(ok)
            && path.bytes().all(|b| ok(b) || b == b'/')
    })
}

fn vanilla_id(id: &str) -> bool {
    id.strip_prefix("minecraft:").is_some_and(|path| {
        !path.is_empty()
            && path
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_./-".contains(&b))
    })
}

/// What a declared block changes from its template; unset keeps the
/// template's value.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BlockProperties {
    /// Destroy time in seconds of hand mining (-1: unbreakable).
    pub hardness: Option<f32>,
    pub explosion_resistance: Option<f32>,
    /// Light emitted, 0 to 15.
    pub light: Option<u8>,
    /// `true`: the block's parts answer `light_emission`, the light a cell emits by where it is
    /// (`IBlockExtension.hasDynamicLightEmission`); `light` is a cell's without an answer.
    pub dynamic_light: Option<bool>,
    pub requires_tool: Option<bool>,
    pub friction: Option<f32>,
    /// A `MapColor` id, 0 to 61.
    pub map_color: Option<u8>,
    /// A vanilla block whose sounds this block uses.
    pub sounds: Option<String>,
    /// Which states tick randomly, whatever the template does (`isRandomlyTicking`).
    pub random_ticks: Option<RandomTicks>,
    /// How the block is drawn, whatever the template does (`BlockBehaviour.getRenderShape`).
    pub render_shape: Option<RenderShape>,
    /// Vanilla's piston push reaction, or the template's when unset.
    #[serde(default, deserialize_with = "deserialize_push_reaction")]
    pub push_reaction: Option<PushReaction>,
    /// `false`: the block occludes nothing, so its neighbours' faces are drawn and light passes
    /// it (`BlockBehaviour.Properties.noOcclusion`); unset or `true`: as its template.
    pub occludes: Option<bool>,
    /// `false`: the breaking crack (`destroy_stage_0..9`) is not drawn on the block, as for a
    /// block broken by use; unset or `true`, it is drawn. Only the overlay: the break and the
    /// destroy-progress packets are vanilla's.
    pub destroy_overlay: Option<bool>,
    /// Vanilla's `NoteBlockInstrument` constant name, or the template's when unset.
    #[serde(default, deserialize_with = "deserialize_note_instrument")]
    pub instrument: Option<NoteInstrument>,
    /// Whether lava can ignite this block (`BlockBehaviour.Properties.ignitedByLava`); unset
    /// inherits the template.
    pub ignited_by_lava: Option<bool>,
    /// Whether this block can be replaced by placement and features
    /// (`BlockBehaviour.Properties.replaceable`); unset inherits the template.
    pub replaceable: Option<bool>,
    /// `true`: hide faces against another state of the same block (`same_block`); `false`:
    /// disable same-block face skipping (`never`); unset inherits the template's render rule.
    pub skip_same_block_faces: Option<bool>,
    /// Whether this block conducts redstone power (`BlockBehaviour.Properties.isRedstoneConductor`);
    /// unset inherits the template.
    pub redstone_conductor: Option<bool>,
}

/// Vanilla's `NoteBlockInstrument`, by its constant's name.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NoteInstrument {
    Harp,
    Basedrum,
    Snare,
    Hat,
    Bass,
    Flute,
    Bell,
    Guitar,
    Chime,
    Xylophone,
    IronXylophone,
    CowBell,
    Didgeridoo,
    Bit,
    Banjo,
    Pling,
    Trumpet,
    TrumpetExposed,
    TrumpetOxidized,
    TrumpetWeathered,
    Zombie,
    Skeleton,
    Creeper,
    Dragon,
    WitherSkeleton,
    Piglin,
    CustomHead,
}

impl NoteInstrument {
    /// Every vanilla instrument, in `NoteBlockInstrument` declaration order.
    pub const ALL: [Self; 27] = [
        Self::Harp,
        Self::Basedrum,
        Self::Snare,
        Self::Hat,
        Self::Bass,
        Self::Flute,
        Self::Bell,
        Self::Guitar,
        Self::Chime,
        Self::Xylophone,
        Self::IronXylophone,
        Self::CowBell,
        Self::Didgeridoo,
        Self::Bit,
        Self::Banjo,
        Self::Pling,
        Self::Trumpet,
        Self::TrumpetExposed,
        Self::TrumpetOxidized,
        Self::TrumpetWeathered,
        Self::Zombie,
        Self::Skeleton,
        Self::Creeper,
        Self::Dragon,
        Self::WitherSkeleton,
        Self::Piglin,
        Self::CustomHead,
    ];

    /// The constant's name, as `block-behaviours.json` writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Harp => "HARP",
            Self::Basedrum => "BASEDRUM",
            Self::Snare => "SNARE",
            Self::Hat => "HAT",
            Self::Bass => "BASS",
            Self::Flute => "FLUTE",
            Self::Bell => "BELL",
            Self::Guitar => "GUITAR",
            Self::Chime => "CHIME",
            Self::Xylophone => "XYLOPHONE",
            Self::IronXylophone => "IRON_XYLOPHONE",
            Self::CowBell => "COW_BELL",
            Self::Didgeridoo => "DIDGERIDOO",
            Self::Bit => "BIT",
            Self::Banjo => "BANJO",
            Self::Pling => "PLING",
            Self::Trumpet => "TRUMPET",
            Self::TrumpetExposed => "TRUMPET_EXPOSED",
            Self::TrumpetOxidized => "TRUMPET_OXIDIZED",
            Self::TrumpetWeathered => "TRUMPET_WEATHERED",
            Self::Zombie => "ZOMBIE",
            Self::Skeleton => "SKELETON",
            Self::Creeper => "CREEPER",
            Self::Dragon => "DRAGON",
            Self::WitherSkeleton => "WITHER_SKELETON",
            Self::Piglin => "PIGLIN",
            Self::CustomHead => "CUSTOM_HEAD",
        }
    }
}

fn deserialize_note_instrument<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<NoteInstrument>, D::Error> {
    Option::<NoteInstrument>::deserialize(deserializer)
        .map_err(|e| serde::de::Error::custom(format!("instrument: {e}")))
}

/// Vanilla's `PushReaction`, by its constant's name.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PushReaction {
    PushPull,
    Push,
    Popped,
    Immoveable,
    IgnoreEntity,
}

impl PushReaction {
    /// The constant's name, as the block tables write it.
    pub fn name(self) -> &'static str {
        match self {
            Self::PushPull => "PUSH_PULL",
            Self::Push => "PUSH",
            Self::Popped => "POPPED",
            Self::Immoveable => "IMMOVEABLE",
            Self::IgnoreEntity => "IGNORE_ENTITY",
        }
    }
}

fn deserialize_push_reaction<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PushReaction>, D::Error> {
    Option::<PushReaction>::deserialize(deserializer)
        .map_err(|e| serde::de::Error::custom(format!("push_reaction: {e}")))
}

/// Vanilla's `RenderShape`, by its constant's name: `MODEL` puts the block model in the chunk
/// mesh, `ENTITYBLOCK_ANIMATED` leaves it out for a block whose parts are drawn every frame
/// (its block entity's drawing), and `INVISIBLE` draws nothing.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RenderShape {
    Model,
    EntityblockAnimated,
    Invisible,
}

impl RenderShape {
    /// The constant's name, as the block tables write it.
    pub fn name(self) -> &'static str {
        match self {
            RenderShape::Model => "MODEL",
            RenderShape::EntityblockAnimated => "ENTITYBLOCK_ANIMATED",
            RenderShape::Invisible => "INVISIBLE",
        }
    }
}

/// Which of a block's states get random ticks (`BlockBehaviour.isRandomlyTicking(state)`), so a
/// crop, sapling or soil on a template that doesn't tick still grows. The sections' random tick
/// counts follow it, and `native_random_tick` fires for the states it picks.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum RandomTicks {
    /// Every state (`true`), or none (`false`, for a template that ticks).
    All(bool),
    /// The states whose own state property `property` is one of `values`.
    States {
        property: String,
        values: Vec<String>,
    },
}

impl RandomTicks {
    /// Whether a state ticks, `combo` being its values of the block's own state properties.
    pub fn applies(&self, combo: &[(String, String)]) -> bool {
        match self {
            RandomTicks::All(all) => *all,
            RandomTicks::States { property, values } => combo
                .iter()
                .any(|(name, value)| name == property && values.contains(value)),
        }
    }
}

/// Values selected by one property or an ordered tuple of state properties.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StateValues<T> {
    #[serde(default)]
    pub property: String,
    #[serde(default)]
    pub properties: Vec<String>,
    #[serde(default)]
    pub values: BTreeMap<String, T>,
    pub default: Option<T>,
}

/// Block-local boxes selected by one state property or an ordered tuple.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct BlockShapes(pub StateValues<Vec<[f64; 6]>>);

impl std::ops::Deref for BlockShapes {
    type Target = StateValues<Vec<[f64; 6]>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for BlockShapes {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
/// Light emitted by a state, as an integer from 0 to 15.
pub type StateLight = StateValues<u8>;

impl<T> StateValues<T> {
    pub fn property_names(&self) -> Vec<&str> {
        if self.property.is_empty() {
            self.properties.iter().map(String::as_str).collect()
        } else {
            vec![self.property.as_str()]
        }
    }

    fn check_selection(&self, label: &str) -> Result<(), String> {
        let names = self.property_names();
        if (!self.property.is_empty() && !self.properties.is_empty())
            || names.iter().any(|name| !state_name(name))
            || names.iter().collect::<BTreeSet<_>>().len() != names.len()
            || (names.is_empty() && !self.values.is_empty())
            || (self.values.is_empty() && self.default.is_none())
        {
            return Err(format!(
                "{label} needs distinct properties and values, or a default"
            ));
        }
        for key in self.values.keys() {
            let values: Vec<_> = key.split(',').collect();
            if values.len() != names.len() || values.iter().any(|value| !state_name(value)) {
                return Err(format!(
                    "invalid {label} key {key:?}: one value per property"
                ));
            }
        }
        Ok(())
    }
}

impl BlockShapes {
    fn check(&self) -> Result<(), String> {
        self.check_selection("shapes")?;
        for boxes in self.values.values().chain(self.default.iter()) {
            if boxes.iter().any(|bounds| {
                bounds.iter().any(|value| !value.is_finite())
                    || (0..3).any(|axis| bounds[axis] > bounds[axis + 3])
            }) {
                return Err("shape needs finite boxes with ordered bounds".into());
            }
        }
        Ok(())
    }
}

impl StateLight {
    fn check(&self) -> Result<(), String> {
        self.check_selection("state_light")?;
        if self
            .values
            .values()
            .chain(self.default.iter())
            .any(|value| *value > 15)
        {
            return Err("state_light values are integers 0 to 15".into());
        }
        Ok(())
    }
}

/// The querying entity class, captured by the real caller. Empty and position-only
/// queries have no entity and always use the ordinary shape tables.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum ShapeEntityKind {
    Item,
    Player,
    Living,
    Other,
}
impl ShapeEntityKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Player => "player",
            Self::Living => "living",
            Self::Other => "other",
        }
    }
}

/// A vanilla block's shape for one entity class: each state's own vanilla shape of the
/// same channel cut to a box, or a table of boxes by the block's vanilla state properties.
#[derive(Clone, Debug, PartialEq)]
pub enum VanillaShape {
    /// `{"clip": [minX,minY,minZ,maxX,maxY,maxZ]}`, in block units.
    Clip([f64; 6]),
    /// A shape table, as `shapes` takes it.
    Table(BlockShapes),
}

impl<'de> Deserialize<'de> for VanillaShape {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Clip {
            clip: [f64; 6],
        }
        let value = serde_json::Value::deserialize(d)?;
        if value.get("clip").is_some() {
            let Clip { clip } = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
            Ok(Self::Clip(clip))
        } else {
            serde_json::from_value(value)
                .map(Self::Table)
                .map_err(serde::de::Error::custom)
        }
    }
}

/// Entity-context outlines and collisions for vanilla blocks
/// (`data/<id>/horizon/vanilla_block_shapes/<name>.json`, or `mod_api::VanillaBlockShapes`
/// from code): a mod block's `outline_context_shapes` and `collision_context_shapes`, for
/// blocks no mod owns.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VanillaBlockShapes {
    /// `minecraft:<path>` block ids.
    pub blocks: Vec<String>,
    #[serde(default)]
    pub outline_context_shapes: BTreeMap<ShapeEntityKind, VanillaShape>,
    #[serde(default)]
    pub collision_context_shapes: BTreeMap<ShapeEntityKind, VanillaShape>,
}

impl VanillaBlockShapes {
    /// What can be checked without the vanilla registry: ids, boxes and tables. Whether each
    /// block exists, its tables' properties and its shape being static are checked at load.
    pub fn check(&self) -> Result<(), String> {
        if self.blocks.is_empty() {
            return Err("vanilla block shapes name no blocks".into());
        }
        let mut seen = BTreeSet::new();
        for block in &self.blocks {
            if !vanilla_id(block) {
                return Err(format!("{block:?} is not a minecraft: block id"));
            }
            if !seen.insert(block) {
                return Err(format!("{block} is named twice"));
            }
        }
        if self.outline_context_shapes.is_empty() && self.collision_context_shapes.is_empty() {
            return Err("vanilla block shapes declare no outline or collision".into());
        }
        for shape in self
            .outline_context_shapes
            .values()
            .chain(self.collision_context_shapes.values())
        {
            match shape {
                VanillaShape::Clip(bounds) => {
                    if bounds.iter().any(|value| !value.is_finite())
                        || (0..3).any(|axis| bounds[axis] > bounds[axis + 3])
                    {
                        return Err("clip needs a finite box with ordered bounds".into());
                    }
                }
                VanillaShape::Table(table) => table.check()?,
            }
        }
        Ok(())
    }
}

/// A state property a block declares on its own, beside its template's.
/// A block's states become the template's states times these values, so a
/// pipe can have a connection per side without a template that has one.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum StateProperty {
    /// `false` and `true`, in vanilla's spelling.
    Boolean,
    /// A list of values, in the order the state space is built in.
    Enum { values: Vec<String> },
}

impl StateProperty {
    /// Its values, in the order the state space is built in; a boolean's two
    /// come `false` first, as vanilla orders them.
    pub fn values(&self) -> Vec<&str> {
        match self {
            StateProperty::Boolean => vec!["false", "true"],
            StateProperty::Enum { values } => values.iter().map(String::as_str).collect(),
        }
    }
}

/// A vanilla state property's name, and a value's: lower case, digits and
/// underscores (`minecraft:oak_log` is `axis`, a repeater is `delay`).
fn state_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Vanilla's default suspicious stew effect duration in ticks (`SuspiciousStewEffects.DEFAULT_DURATION`).
pub const DEFAULT_SUSPICIOUS_STEW_DURATION: i32 = 160;

fn default_stew_duration() -> i32 {
    DEFAULT_SUSPICIOUS_STEW_DURATION
}

/// One effect entry in a block's `suspicious_stew_effects` (`SuspiciousStewEffects.Entry`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SuspiciousStewEffect {
    pub id: String,
    #[serde(default = "default_stew_duration")]
    pub duration: i32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockFile {
    template: String,
    #[serde(default)]
    growing_plant: Option<GrowingPlant>,
    #[serde(default)]
    properties: BlockProperties,
    shapes: Option<BlockShapes>,
    collision_shapes: Option<BlockShapes>,
    #[serde(default)]
    outline_context_shapes: BTreeMap<ShapeEntityKind, BlockShapes>,
    #[serde(default)]
    collision_context_shapes: BTreeMap<ShapeEntityKind, BlockShapes>,
    interaction_shapes: Option<BlockShapes>,
    state_light: Option<StateLight>,
    #[serde(default)]
    state_properties: BTreeMap<String, StateProperty>,
    #[serde(default)]
    default_state: BTreeMap<String, String>,
    #[serde(default)]
    connects_to: Option<String>,
    #[serde(default)]
    thickness: Option<f32>,
    #[serde(default)]
    wood_type: Option<String>,
    #[serde(default)]
    wall_block: Option<String>,
    attachment_direction: Option<String>,
    #[serde(default)]
    sign_text_color: Option<String>,
    #[serde(default)]
    sign_text_glow: Option<bool>,
    #[serde(default)]
    base_block: Option<String>,
    #[serde(default)]
    scaffolding_collision: bool,
    #[serde(default)]
    shapes_from_block_entity: bool,
    #[serde(default)]
    suspicious_stew_effects: Vec<SuspiciousStewEffect>,
    #[serde(default = "yes")]
    item: bool,
    #[serde(default = "yes")]
    use_block_description_prefix: bool,
    #[serde(default)]
    open_sound: Option<String>,
    #[serde(default)]
    close_sound: Option<String>,
    block_item: Option<String>,
    #[serde(default)]
    pick_item: Option<String>,
    #[serde(default)]
    components: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    menu: Option<String>,
}
fn yes() -> bool {
    true
}

/// A block the mod adds: a vanilla template's behaviour, states and shapes
/// under a new id, with `properties` applied. A mod's code declares one as a
/// `mod_api::Block` (`native_blocks`), whose `item` is true as a file's is.
/// Here `..Default::default()` leaves the rest as a file leaves it out, except
/// `item`, false: the engine's own blocks, such as a fluid's, have none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    /// `<mod id>:<path>`.
    pub id: String,
    /// The vanilla block it copies, `minecraft:<path>`.
    pub template: String,
    /// A custom growing-plant family, declared on its head block. The same
    /// pair is used for survival checks of both the head and body blocks.
    pub growing_plant: Option<GrowingPlant>,
    pub properties: BlockProperties,
    pub shapes: Option<BlockShapes>,
    pub collision_shapes: Option<BlockShapes>,
    /// Independent overrides for actual entity queries; omitted kinds use the defaults.
    pub outline_context_shapes: BTreeMap<ShapeEntityKind, BlockShapes>,
    pub collision_context_shapes: BTreeMap<ShapeEntityKind, BlockShapes>,
    /// Ray-face override; does not replace the outline hit point or create a hit.
    pub interaction_shapes: Option<BlockShapes>,
    /// Per-state emission; takes precedence over `properties.light`.
    pub state_light: Option<StateLight>,
    /// State properties of its own, which its template does not have.
    pub state_properties: BTreeMap<String, StateProperty>,
    /// State properties overlaid on the template default.
    pub default_state: BTreeMap<String, String>,
    /// Also add a block item with the same id.
    pub item: bool,
    /// Name the block's item by its own key (`item.<namespace>.<path>`) instead of
    /// the block's (`block.<namespace>.<path>`): the inverse of `use_block_description_prefix`,
    /// so `Default` leaves it false. Needs `item` true.
    pub own_item_name: bool,
    /// The sound event a fence gate plays opening, instead of its wood's
    /// (`WoodType.fenceGateOpen`); needs a `*_fence_gate` template.
    pub open_sound: Option<String>,
    /// The sound event a fence gate plays closing (`WoodType.fenceGateClose`).
    pub close_sound: Option<String>,
    /// The item this block is, for pick-block and `Block.asItem`, when
    /// it is not a block item of its own: an item of this mod or a vanilla
    /// one, checked to exist when the content loads. Needs `item` false.
    pub block_item: Option<String>,
    /// The item pick-block takes from this block (`getCloneItemStack`), when it is not
    /// the block's item: a mature crop picks its seed. An item of this mod or a vanilla
    /// one, checked to exist when the content loads. Absent is the block's item.
    pub pick_item: Option<String>,
    /// Its item's component patch, as an [`Item`]'s.
    pub components: BTreeMap<String, serde_json::Value>,
    /// The `menu/` type right-clicking the block opens, holding its slots in
    /// its block entity (`ModBlockEntity`). One of this mod's own, checked
    /// when the content loads; the block is a container of that many slots.
    pub menu: Option<String>,
    /// A connecting block (template `minecraft:chorus_plant`, a `PipeBlock`
    /// without the chorus plant's rules): the block tag, without `#`, whose
    /// blocks it joins besides itself (a cable's machines).
    pub connects_to: Option<String>,
    /// A connecting block's width in pixels (2 to 14): its shapes, the
    /// chorus plant's (10) when unset.
    pub thickness: Option<f32>,
    /// A sign's `WoodType` (template a vanilla sign), which names its editor's
    /// background: `<namespace>:<path>` a mod's texture, a bare name vanilla's.
    /// The template's when unset.
    pub wood_type: Option<String>,
    /// The wall form placed by this block's item, another block of this mod.
    /// Signs require the matching wall sign template.
    pub wall_block: Option<String>,
    /// `"down"` for a floor or `"up"` for a ceiling; requires `wall_block`.
    pub attachment_direction: Option<String>,
    /// A sign's new text colour (`SignBlockEntity.createDefaultSignText`): a `DyeColor` name,
    /// black when unset. Applies to a sign when it is placed, front and back.
    pub sign_text_color: Option<String>,
    /// Whether a new sign's text glows, false when unset.
    pub sign_text_glow: Option<bool>,
    /// The block farmland turns into; the template's base when unset.
    pub base_block: Option<String>,
    /// Whether this block uses scaffolding-style collision (stand on top, climb up, descend
    /// through like vanilla scaffolding).
    pub scaffolding_collision: bool,
    /// Whether its block entity publishes its outline and collision (`BlockEntityShapes`, its
    /// handle's `set_shapes`); the declared shapes stand until it does. Needs a block entity
    /// type that owns the block. False when unset.
    pub shapes_from_block_entity: bool,
    /// Suspicious stew effects supplied by this block (`SuspiciousEffectHolder`), in list order.
    pub suspicious_stew_effects: Vec<SuspiciousStewEffect>,
}

impl Block {
    /// Whether the block collides as scaffolding: declared so, or copied from vanilla's
    /// scaffolding, whose collision depends on who touches it and so has no other rule.
    pub fn collides_as_scaffolding(&self) -> bool {
        self.scaffolding_collision || self.template == "minecraft:scaffolding"
    }
}

/// The paired blocks and vertical direction of a content growing plant.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GrowingPlant {
    /// The declared growing-plant head block id.
    pub head: String,
    /// The declared growing-plant body block id.
    pub body: String,
    /// Direction in which the family grows.
    pub direction: GrowingPlantDirection,
    /// Whether the family refuses support blocks tagged `cannot_support_kelp`.
    #[serde(default)]
    pub kelp: bool,
}

impl GrowingPlant {
    pub fn direction_name(&self) -> &'static str {
        match self.direction {
            GrowingPlantDirection::Up => "up",
            GrowingPlantDirection::Down => "down",
        }
    }
}

/// The vertical direction of a growing plant.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GrowingPlantDirection {
    Up,
    Down,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreativeTabFile {
    title: String,
    icon: CreativeTabIconFile,
    items: Vec<CreativeTabIconFile>,
    before: Option<String>,
    after: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum CreativeTabIconFile {
    Item(String),
    Stack(CreativeTabIconStack),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreativeTabIconStack {
    id: String,
    #[serde(default)]
    components: BTreeMap<String, serde_json::Value>,
}

/// Where a creative-tab stack sits, so a refusal can name the icon or the item.
#[derive(Clone, Copy)]
enum CreativeTabSlot {
    Icon,
    Item(usize),
}

/// One creative-tab stack: a plain item id, or an id with components.
fn creative_tab_entry(
    name: &str,
    entry: CreativeTabIconFile,
    slot: CreativeTabSlot,
) -> Result<(String, Option<horizon_core::nbt::Tag>), String> {
    let id_like = |s: &str| {
        s.split_once(':')
            .is_some_and(|(n, p)| !n.is_empty() && !p.is_empty())
    };
    match entry {
        CreativeTabIconFile::Item(id) if id_like(&id) => Ok((id, None)),
        CreativeTabIconFile::Item(_) => Err(match slot {
            CreativeTabSlot::Icon => {
                format!("{name}: icon and items are item ids (namespace:path)")
            }
            CreativeTabSlot::Item(_) => {
                format!("{name}: items are item ids (namespace:path)")
            }
        }),
        CreativeTabIconFile::Stack(stack) => {
            let id_field = match slot {
                CreativeTabSlot::Icon => "icon.id".to_string(),
                CreativeTabSlot::Item(i) => format!("items[{i}].id"),
            };
            if !namespaced_id(&stack.id) {
                return Err(format!(
                    "{name}: {id_field} must be a valid item id (namespace:path)"
                ));
            }
            let components_field = match slot {
                CreativeTabSlot::Icon => "icon".to_string(),
                CreativeTabSlot::Item(i) => format!("items[{i}]"),
            };
            check_components(&stack.components, &[])
                .map_err(|e| format!("{name}: {components_field}: {e}"))?;
            let components = if stack.components.is_empty() {
                None
            } else {
                let fields = stack
                    .components
                    .iter()
                    .map(|(key, value)| (key.as_str(), value));
                let convert_field = match slot {
                    CreativeTabSlot::Icon => "icon.components".to_string(),
                    CreativeTabSlot::Item(i) => format!("items[{i}].components"),
                };
                let map = horizon_core::json_nbt::json_fields_to_compound(fields, 1)
                    .map_err(|e| format!("{name}: {convert_field}: {e}"))?;
                Some(horizon_core::nbt::Tag::Compound(map))
            };
            Ok((stack.id, components))
        }
    }
}

#[derive(Debug, Deserialize, PartialEq, horizon_mod_api_macros::Wire)]
#[wire(crate = ::mod_vocab::wire)]
#[serde(deny_unknown_fields)]
struct FluidFile {
    sprite: Option<String>,
    tint: Option<u32>,
    bucket_item: Option<String>,
    light_level: Option<u8>,
    world: Option<WorldFluid>,
}

/// What makes a fluid exist in the world: a block holding it, as `minecraft:water`'s does, and
/// how it flows. Each value defaults to water's, in `data/<id>/horizon/fluid/` as in code
/// (`Registrar::declare_world_fluid`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[wire(crate = ::mod_vocab::wire)]
#[serde(default, deny_unknown_fields)]
pub struct WorldFluid {
    /// Game ticks between two flow steps (`Fluid.getTickDelay`), 1 or more.
    pub tick_delay: i32,
    /// What it loses per block it flows (`FlowingFluid.getDropOff`), 1 to 7.
    pub drop_off: i32,
    /// How far it looks for a way down (`FlowingFluid.getSlopeFindDistance`), 1 to 4.
    pub slope_find_distance: i32,
    /// Whether two sources make a third (`FlowingFluid.canConvertToSource`). Off by default:
    /// water's comes from a game rule, which a mod's fluid does not read.
    pub source_conversion: bool,
    /// Whether it registers a filled bucket item (`<id>_bucket` unless `bucket_item` overrides it).
    pub bucket: bool,
    /// The flowing form's id in the fluid's namespace (`<namespace>:flowing_<path>` when unset).
    pub flowing: Option<String>,
}
impl Default for WorldFluid {
    fn default() -> Self {
        Self {
            tick_delay: 5,
            drop_off: 1,
            slope_find_distance: 4,
            source_conversion: false,
            bucket: true,
            flowing: None,
        }
    }
}
impl WorldFluid {
    /// Refuses values the simulation cannot run: no step, no spread, an unbounded search, or an
    /// invalid flowing identifier.
    pub fn check(&self) -> Result<(), String> {
        if self.tick_delay < 1 {
            return Err("tick_delay is 1 or more".into());
        }
        if !(1..=7).contains(&self.drop_off) {
            return Err("drop_off is 1 to 7".into());
        }
        if !(1..=4).contains(&self.slope_find_distance) {
            return Err("slope_find_distance is 1 to 4".into());
        }
        if let Some(flowing) = &self.flowing
            && !namespaced_id(flowing)
        {
            return Err("flowing is a namespaced identifier (namespace:path)".into());
        }
        Ok(())
    }
}

/// How a fluid the mod names looks on the client (`data/<id>/horizon/fluid/`), as
/// NeoForge's `IClientFluidTypeExtensions`: `getStillTexture` and `getTintColor`.
/// The fluid needs no block, so it can be a fluid only a tank holds.
#[derive(Clone, Debug, PartialEq, Eq, horizon_mod_api_macros::Wire)]
#[wire(crate = ::mod_vocab::wire)]
pub struct FluidLook {
    /// `<mod id>:<path>`.
    pub id: String,
    /// An atlas sprite id (`namespace:path`); none draws a flat square of the tint.
    pub sprite: Option<String>,
    /// `0xAARRGGBB`.
    pub tint: Option<u32>,
    /// The filled bucket item's id (`Fluid.getBucket`), when declared explicitly.
    pub bucket_item: Option<String>,
    /// Emitted light level (`FluidType.getLightLevel`), 0 to 15.
    pub light_level: u8,
    /// How it exists in the world; none for a fluid only a tank holds.
    pub world: Option<WorldFluid>,
}
impl FluidLook {
    /// The registry name of its flowing form: `world.flowing` when declared, else
    /// `<namespace>:flowing_<path>`.
    pub fn flowing_id(&self) -> String {
        if let Some(flowing) = self.world.as_ref().and_then(|w| w.flowing.as_deref()) {
            return flowing.to_owned();
        }
        match self.id.split_once(':') {
            Some((namespace, path)) => format!("{namespace}:flowing_{path}"),
            None => format!("flowing_{}", self.id),
        }
    }
    /// The generated filled bucket item a world fluid registers when `world.bucket` is true.
    pub fn bucket_id(&self) -> Option<String> {
        self.world.as_ref().filter(|world| world.bucket).map(|_| {
            self.bucket_item
                .clone()
                .unwrap_or_else(|| format!("{}_bucket", self.id))
        })
    }
    /// The block a world fluid is in the world: water's behaviour and states under its own id.
    pub fn world_block(&self) -> Option<Block> {
        self.world.as_ref().map(|_| Block {
            id: self.id.clone(),
            template: "minecraft:water".into(),
            ..Block::default()
        })
    }
    /// The item its bucket is: a water bucket's under its own id, leaving the empty bucket.
    pub fn world_bucket(&self) -> Option<Item> {
        self.bucket_id().map(|id| Item {
            id,
            template: "minecraft:water_bucket".into(),
            crafting_remainder: Some("minecraft:bucket".into()),
            ..Item::default()
        })
    }
}

/// What a world fluid draws with beyond its [`FluidLook`], as NeoForge's fluid models: registered
/// by a client mod in `register_fluid_models`. An unset sprite keeps the look's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FluidModel {
    /// The world fluid's id, `<mod id>:<path>`.
    pub fluid: String,
    /// The block atlas sprite on a surface at rest; the look's `sprite` when unset.
    pub still: Option<String>,
    /// The sprite on a surface that flows, and on its sides; `still` when unset.
    pub flowing: Option<String>,
    /// The sprite on sides against glass and leaves, as water's overlay; `flowing` when unset.
    pub overlay: Option<String>,
}

/// One item listed on a creative tab: a plain id, or a stack with components.
#[derive(Clone, Debug, PartialEq)]
pub struct CreativeTabItem {
    pub id: String,
    /// The stack's components compound, absent for an item-id-only entry.
    pub components: Option<horizon_core::nbt::Tag>,
}

/// A creative inventory tab the mod adds (`data/<id>/horizon/creative_tab/`):
/// its title, the item on its button, and its items in order. Items no mod
/// or vanilla registers are left out when the game loads.
#[derive(Clone, Debug, PartialEq)]
pub struct CreativeTab {
    /// `<mod id>:<path>`.
    pub id: String,
    pub title: String,
    pub icon: String,
    /// The icon stack's components compound, absent for an item-id-only icon.
    pub icon_components: Option<horizon_core::nbt::Tag>,
    pub items: Vec<CreativeTabItem>,
    /// An optional custom tab this one precedes.
    pub before: Option<String>,
    /// An optional custom tab this one follows.
    pub after: Option<String>,
}

/// Orders custom tabs by their declared constraints. Unavailable anchors in
/// other packages add no edges. Prefer the original order whenever multiple
/// tabs are ready to be placed; tab IDs and vanilla positions never change.
pub fn sort_creative_tabs(tabs: &mut [&CreativeTab]) -> Result<(), String> {
    if !tabs.iter().any(|t| t.before.is_some() || t.after.is_some()) {
        return Ok(());
    }
    let indices: BTreeMap<_, _> = tabs
        .iter()
        .enumerate()
        .map(|(i, tab)| (tab.id.as_str(), i))
        .collect();
    let mut successors = vec![Vec::new(); tabs.len()];
    let mut incoming = vec![0; tabs.len()];
    let mut edge = |before: usize, after: usize| {
        successors[before].push(after);
        incoming[after] += 1;
    };
    for (i, tab) in tabs.iter().enumerate() {
        if let Some(&j) = tab.before.as_deref().and_then(|id| indices.get(id)) {
            edge(i, j);
        }
        if let Some(&j) = tab.after.as_deref().and_then(|id| indices.get(id)) {
            edge(j, i);
        }
    }
    let mut ready: BTreeSet<_> = (0..tabs.len()).filter(|&i| incoming[i] == 0).collect();
    let mut ordered = Vec::with_capacity(tabs.len());
    while let Some(i) = ready.pop_first() {
        ordered.push(tabs[i]);
        for &j in &successors[i] {
            incoming[j] -= 1;
            if incoming[j] == 0 {
                ready.insert(j);
            }
        }
    }
    if ordered.len() != tabs.len() {
        let blocked = tabs
            .iter()
            .zip(incoming)
            .filter_map(|(tab, n)| (n > 0).then_some(tab.id.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!("creative tab ordering cycle blocks: {blocked}"));
    }
    tabs.copy_from_slice(&ordered);
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Rarity {
    Common,
    Uncommon,
    Rare,
    Epic,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemFile {
    template: String,
    max_stack_size: Option<u8>,
    rarity: Option<Rarity>,
    #[serde(default)]
    components: BTreeMap<String, serde_json::Value>,
    crafting_remainder: Option<String>,
    block: Option<String>,
    arm_pose: Option<ArmPose>,
    shrink_after_ticks: Option<std::num::NonZeroU16>,
}

/// An item the mod adds: a vanilla template item's components under a new
/// id, with these changed. A native mod may build one in code
/// (`native_items`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: String,
    /// The vanilla item it copies, `minecraft:<path>`.
    pub template: String,
    pub max_stack_size: Option<u8>,
    pub rarity: Option<Rarity>,
    /// A 26.3 data component patch over the template's: `!minecraft:<type>` removes one.
    pub components: BTreeMap<String, serde_json::Value>,
    /// What it leaves in the crafting grid (`Item.Properties.craftRemainder`):
    /// a vanilla item or one of the mod's own.
    pub crafting_remainder: Option<String>,
    /// The block placed by this item, if any.
    pub block: Option<String>,
    /// The arm pose a humanoid takes holding it, in place of vanilla's (`ArmPose`).
    pub arm_pose: Option<ArmPose>,
    /// Shrink by one on the logical server after this many uninterrupted use ticks.
    pub shrink_after_ticks: Option<std::num::NonZeroU16>,
}

/// `MobEffectCategory`.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EffectCategory {
    Beneficial,
    Harmful,
    Neutral,
}

/// One attribute modifier entry on a content mod's [`MobEffect`]
/// (`MobEffect.addAttributeModifier`), scaled by `amplifier + 1` while active.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EffectAttributeModifier {
    /// Target attribute registry id (`minecraft:movement_speed` or `<mod>:<path>`).
    pub attribute: String,
    /// Namespaced modifier id (`<mod>:<path>`).
    pub id: String,
    /// Modifier amount at amplifier 0 (multiplied by `amplifier + 1`).
    pub amount: f64,
    /// Vanilla operation name: `"add_value"`, `"add_multiplied_base"`, or `"add_multiplied_total"`.
    pub operation: String,
}

/// Valid `AttributeModifier.Operation` serialized names.
pub const ATTRIBUTE_MODIFIER_OPERATIONS: [&str; 3] =
    ["add_value", "add_multiplied_base", "add_multiplied_total"];

/// A mob effect the mod adds: what `new MobEffect(category, color)` takes.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MobEffect {
    /// `<mod id>:<path>`.
    #[serde(skip)]
    pub id: String,
    pub category: EffectCategory,
    /// RGB, `0x000000` to `0xFFFFFF`.
    pub color: u32,
    /// Where the effect sits in the HUD icons and the inventory's effect list
    /// (NeoForge's `IMobEffectExtension.getSortOrder`): compared where vanilla
    /// compares the colour, which it is when absent.
    #[serde(default)]
    pub sort_order: Option<i32>,
    /// Attribute modifiers attached to this effect (`MobEffect.addAttributeModifier`),
    /// scaled by `amplifier + 1` while active.
    #[serde(default)]
    pub attribute_modifiers: Vec<EffectAttributeModifier>,
}

/// One effect of a [`Potion`] (`MobEffectInstance`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PotionEffect {
    /// A mob effect id, vanilla's or a mod's.
    pub id: String,
    /// Ticks, -1 for ever.
    pub duration: i32,
    #[serde(default)]
    pub amplifier: u8,
}

/// A potion the mod adds: what `new Potion(name, effects...)` takes.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Potion {
    /// `<mod id>:<path>`.
    #[serde(skip)]
    pub id: String,
    /// The suffix of its `item.minecraft.potion.effect.<name>` keys, and the
    /// splash, lingering and tipped arrow ones. The file's path when absent.
    #[serde(default)]
    pub name: String,
    /// None makes a base potion, as vanilla's `awkward` is.
    #[serde(default)]
    pub effects: Vec<PotionEffect>,
}

/// Vanilla's `DyeColor` names, by id.
pub const DYE_COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "gray",
    "light_gray",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "black",
];

/// the vanilla entity types a mod's type may copy: thrown item
/// projectiles (`ThrowableItemProjectile`), then living mobs
/// ([`LIVING_TEMPLATES`]).
pub const ENTITY_TEMPLATES: [&str; 47] = [
    "minecraft:snowball",
    "minecraft:blaze",
    "minecraft:bogged",
    "minecraft:breeze",
    "minecraft:cat",
    "minecraft:cave_spider",
    "minecraft:creaking",
    "minecraft:creeper",
    "minecraft:drowned",
    "minecraft:elder_guardian",
    "minecraft:enderman",
    "minecraft:endermite",
    "minecraft:evoker",
    "minecraft:frostbite",
    "minecraft:ghast",
    "minecraft:giant",
    "minecraft:guardian",
    "minecraft:hoglin",
    "minecraft:husk",
    "minecraft:illusioner",
    "minecraft:magma_cube",
    "minecraft:parched",
    "minecraft:parrot",
    "minecraft:phantom",
    "minecraft:piglin",
    "minecraft:piglin_brute",
    "minecraft:pillager",
    "minecraft:ravager",
    "minecraft:shulker",
    "minecraft:silverfish",
    "minecraft:skeleton",
    "minecraft:slime",
    "minecraft:spider",
    "minecraft:stray",
    "minecraft:vex",
    "minecraft:villager",
    "minecraft:vindicator",
    "minecraft:wandering_trader",
    "minecraft:warden",
    "minecraft:witch",
    "minecraft:wither",
    "minecraft:wither_skeleton",
    "minecraft:wolf",
    "minecraft:zoglin",
    "minecraft:zombie",
    "minecraft:zombie_villager",
    "minecraft:zombified_piglin",
];

/// the [`ENTITY_TEMPLATES`] that are living mobs: a type copying one is a mob
/// of its template's class (NeoForge's `EntityType.Builder.of(Zombie::new,
/// ...)`), with its own default attributes (`EntityAttributeCreationEvent`).
/// Every hostile mob template is here — every vanilla `Monster` (`creeper`,
/// `enderman`, `stray`, `bogged`, `wither_skeleton`, `parched`, zombies,
/// skeletons, spiders, raiders, guardians and the rest) plus the other hostile
/// mobs (`ghast`, `hoglin`, `phantom`, `shulker`, `slime`, `magma_cube`) —
/// beside the neutral wandering trader (whose behaviour is all goals, which a
/// native mod can replace with `register_goals`) and villager (whose is its
/// brain), and the tameable cat, parrot and wolf (`TamableAnimal`): a type
/// copying one tames, sits and follows its owner.
pub const LIVING_TEMPLATES: [&str; 46] = [
    "minecraft:blaze",
    "minecraft:bogged",
    "minecraft:breeze",
    "minecraft:cat",
    "minecraft:cave_spider",
    "minecraft:creaking",
    "minecraft:creeper",
    "minecraft:drowned",
    "minecraft:elder_guardian",
    "minecraft:enderman",
    "minecraft:endermite",
    "minecraft:evoker",
    "minecraft:frostbite",
    "minecraft:ghast",
    "minecraft:giant",
    "minecraft:guardian",
    "minecraft:hoglin",
    "minecraft:husk",
    "minecraft:illusioner",
    "minecraft:magma_cube",
    "minecraft:parched",
    "minecraft:parrot",
    "minecraft:phantom",
    "minecraft:piglin",
    "minecraft:piglin_brute",
    "minecraft:pillager",
    "minecraft:ravager",
    "minecraft:shulker",
    "minecraft:silverfish",
    "minecraft:skeleton",
    "minecraft:slime",
    "minecraft:spider",
    "minecraft:stray",
    "minecraft:vex",
    "minecraft:villager",
    "minecraft:vindicator",
    "minecraft:wandering_trader",
    "minecraft:warden",
    "minecraft:witch",
    "minecraft:wither",
    "minecraft:wither_skeleton",
    "minecraft:wolf",
    "minecraft:zoglin",
    "minecraft:zombie",
    "minecraft:zombie_villager",
    "minecraft:zombified_piglin",
];

pub mod entity_sounds;
mod entity_type;
pub mod references;
pub use entity_type::EntityType;

/// A block entity type declared in code, with the blocks it supports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockEntityType {
    pub id: String,
    pub blocks: Vec<String>,
}

/// a menu type the mod adds (vanilla's `MenuType`, NeoForge's
/// `IMenuTypeExtension.create`): its container's slot count, the
/// `ContainerData` count its menu syncs, and its take-only slots
/// (`FurnaceResultSlot.mayPlace`). The slots come first in the menu, then the
/// player's 36, and a mod screen (`native_screen`) places them.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MenuType {
    /// `<mod id>:<path>`.
    #[serde(skip)]
    pub id: String,
    /// 1 to [`MAX_MENU_SLOTS`].
    pub slots: u16,
    /// 0 to [`MAX_MENU_SLOTS`].
    #[serde(default)]
    pub data_slots: u16,
    /// slots a player takes from but never puts into, each below `slots`.
    #[serde(default)]
    pub results: Vec<u16>,
    /// machine feed slots, each below `slots`, unique, and not a result or crafting slot.
    #[serde(default)]
    pub inputs: Vec<u16>,
    /// a crafting grid over some of the slots, which crafts as vanilla's
    /// crafting table does (`CraftingMenu`).
    #[serde(default)]
    pub crafting: Option<MenuCrafting>,
    /// slots that show other containers' slots instead of the block
    /// entity's, as a crafting station shows the chests beside it; a native
    /// mod names the containers (`native_menu_links`).
    #[serde(default)]
    pub links: Option<MenuLinks>,
    /// whether the menu appends the player's four worn armour slots (head to
    /// feet, `Inventory` 39..36) and off-hand slot (`Inventory` 40) after the
    /// 36 player inventory slots.
    #[serde(default)]
    pub player_equipment: bool,
}

/// a mod menu type's linked slots (`links`): `count` slots from `from` on,
/// which show the slots of the containers a native mod links them to
/// (`native_menu_links`), in order, rather than the block entity's. The
/// block entity never holds them; a linked slot with nothing behind it holds
/// nothing and takes nothing.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MenuLinks {
    /// the first linked slot.
    pub from: u16,
    /// how many slots, 1 or more.
    pub count: u16,
}

impl MenuLinks {
    fn range(&self) -> std::ops::Range<u32> {
        u32::from(self.from)..u32::from(self.from) + u32::from(self.count)
    }
}

/// a mod menu type's crafting grid (`crafting`): `size`x`size` slots from
/// `grid` on, row by row, and the slot that shows what they craft
/// (`ResultSlot`). The block entity holds the grid; the result is the
/// menu's, never in the block entity.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MenuCrafting {
    /// the grid's first slot.
    pub grid: u16,
    /// 2 (the inventory's grid) or 3 (a crafting table's); 3 by default.
    #[serde(default = "MenuCrafting::default_size")]
    pub size: u16,
    /// the result slot, outside the grid and not one of `results`.
    pub result: u16,
}

impl MenuCrafting {
    fn default_size() -> u16 {
        3
    }
}

/// the most container or data slots a mod menu type has, as many as a mod
/// container (`native_block_entity_container`) may.
pub const MAX_MENU_SLOTS: u16 = 256;

/// A processing machine a mod adds (`data/<id>/horizon/machine/`): the recipes
/// its block entity runs, read from a Java mod's own recipe type by the port
/// pack (`horizon-port-pack`). A block entity no native mod claims ticks from it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    /// `<mod id>:<path>`, from the file's name.
    #[serde(skip)]
    pub id: String,
    /// The recipes it runs, in file order.
    pub recipes: Vec<MachineRecipe>,
}

impl Machine {
    fn check(&self) -> Result<(), String> {
        if self.recipes.is_empty() {
            return Err("a machine has no recipes".into());
        }
        for (i, recipe) in self.recipes.iter().enumerate() {
            recipe.check().map_err(|e| format!("recipe {i}: {e}"))?;
        }
        Ok(())
    }
}

/// One recipe a machine runs: what goes in, what comes out, after `time` ticks
/// and `energy` FE.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineRecipe {
    /// Ingredient forms the game matches: an item id, `#tag`, or a list of item ids.
    pub inputs: Vec<serde_json::Value>,
    /// What it makes.
    pub outputs: Vec<MachineOutput>,
    /// Ticks of work, 1 or more.
    pub time: u32,
    /// FE the work takes, 0 for none.
    #[serde(default)]
    pub energy: u32,
}

impl MachineRecipe {
    fn check(&self) -> Result<(), String> {
        if self.inputs.is_empty() {
            return Err("no inputs".into());
        }
        for input in &self.inputs {
            check_machine_ingredient(input)?;
        }
        if self.outputs.is_empty() {
            return Err("no outputs".into());
        }
        for output in &self.outputs {
            if !namespaced_id(&output.id) {
                return Err(format!(
                    "output {:?} is not a namespaced item id",
                    output.id
                ));
            }
            if !(1..=99).contains(&output.count) {
                return Err(format!("{}: count is 1 to 99", output.id));
            }
            if let Some(chance) = output.chance
                && (!chance.is_finite() || !(0.0..=1.0).contains(&chance))
            {
                return Err(format!("{}: chance is 0 to 1", output.id));
            }
        }
        if self.time == 0 {
            return Err("time is 1 or more".into());
        }
        Ok(())
    }
}

/// One output of a machine recipe.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineOutput {
    /// Item id, in a mod's own namespace or vanilla's.
    pub id: String,
    /// 1 to 99.
    #[serde(default = "MachineOutput::one")]
    pub count: u32,
    /// 0 to 1: how often it is made; unset, every time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chance: Option<f32>,
}

impl MachineOutput {
    fn one() -> u32 {
        1
    }
}

/// An ingredient of a machine recipe: an item id, `#tag`, or a list of item ids.
fn check_machine_ingredient(v: &serde_json::Value) -> Result<(), String> {
    let item = |id: &str| !id.starts_with('#') && namespaced_id(id);
    match v {
        serde_json::Value::String(s) if s.starts_with('#') => {
            if namespaced_id(&s[1..]) {
                Ok(())
            } else {
                Err(format!("ingredient {v} is not a #tag of a namespaced item"))
            }
        }
        serde_json::Value::String(s) if namespaced_id(s) => Ok(()),
        serde_json::Value::Array(list)
            if !list.is_empty() && list.iter().all(|v| v.as_str().is_some_and(item)) =>
        {
            Ok(())
        }
        _ => Err(format!(
            "ingredient {v} is not an item id, a #tag or a list of item ids"
        )),
    }
}

#[derive(Debug, Clone)]
enum Source {
    Dir(PathBuf),
    #[cfg(not(target_arch = "wasm32"))]
    Zip(PathBuf),
    /// No files: content a native mod declares in code.
    Code,
}

/// A mod's content: its files and declarations.
#[derive(Debug)]
pub struct Content {
    source: Source,
    /// Every content file (`assets/...`, `data/...`), sorted.
    pub files: Vec<String>,
    pub blocks: Vec<Block>,
    /// Package-relative declaration file path (`data/<ns>/horizon/block/<path>.json`)
    /// for each file-declared block, keyed by block id. Code-declared blocks have none.
    pub block_files: BTreeMap<String, String>,
    pub items: Vec<Item>,
    pub effects: Vec<MobEffect>,
    /// Its potions, by id.
    pub potions: Vec<Potion>,
    /// Its creative inventory tabs, by id.
    pub creative_tabs: Vec<CreativeTab>,
    /// How its fluids look, by id.
    pub fluids: Vec<FluidLook>,
    pub entity_types: Vec<EntityType>,
    /// Block entity types declared by native code, not content files.
    pub block_entity_types: Vec<BlockEntityType>,
    pub menu_types: Vec<MenuType>,
    /// Processing machines its recipes run, by id.
    pub machines: Vec<Machine>,
    /// Entity-context shapes it gives vanilla blocks, from its files and its code.
    pub vanilla_shapes: Vec<VanillaBlockShapes>,
    /// The namespaces it owns: the mod id, then the manifest's `namespaces`.
    pub namespaces: Vec<String>,
}

/// Reads a mod's content files ([`Content::reader`]).
pub enum FileReader<'a> {
    Dir(&'a Path),
    #[cfg(not(target_arch = "wasm32"))]
    Zip(Box<zip::ZipArchive<std::fs::File>>),
}
impl FileReader<'_> {
    /// One content file's bytes.
    pub fn read(&mut self, name: &str) -> Result<Vec<u8>, String> {
        check_path(name)?;
        let reader: Box<dyn Read + '_> = match self {
            Self::Dir(root) => {
                Box::new(std::fs::File::open(root.join(name)).map_err(|e| format!("{name}: {e}"))?)
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::Zip(zip) => Box::new(zip.by_name(name).map_err(|e| format!("{name}: {e}"))?),
        };
        let mut out = Vec::new();
        reader
            .take(MAX_FILE + 1)
            .read_to_end(&mut out)
            .map_err(|e| format!("{name}: {e}"))?;
        if out.len() as u64 > MAX_FILE {
            return Err(format!("{name} is over {} MiB", MAX_FILE >> 20));
        }
        Ok(out)
    }
    /// A content file's path on disk, checked as [`read`](Self::read) checks it (the name,
    /// the size), for a caller that copies it without reading it; `None` in an archive.
    pub fn path(&self, name: &str) -> Result<Option<std::path::PathBuf>, String> {
        check_path(name)?;
        let root = match self {
            Self::Dir(root) => root,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Zip(_) => return Ok(None),
        };
        let path = root.join(name);
        let len = std::fs::metadata(&path)
            .map_err(|e| format!("{name}: {e}"))?
            .len();
        if len > MAX_FILE {
            return Err(format!("{name} is over {} MiB", MAX_FILE >> 20));
        }
        Ok(Some(path))
    }
}

/// Why two content mods cannot be on together: a namespace both own (one's
/// id or listed namespace is the other's), which would mix their files.
/// `a` and `b` are (mod id, owned namespaces).
pub fn clash(a: (&str, &[String]), b: (&str, &[String])) -> Option<String> {
    let shared = a.1.iter().find(|ns| b.1.contains(ns))?;
    Some(format!(
        "mods {} and {} both use the namespace {shared}; turn one of them off",
        a.0, b.0
    ))
}

impl Content {
    /// The content of the mod at `path` (a `.hmod` or a mod folder).
    pub fn read(path: &Path, manifest: &Manifest) -> Result<Content, String> {
        Self::read_declaring(path, manifest, &[])
    }
    /// [`Content::read`] for a mod whose native code also declares items (`native_items`):
    /// a file's `crafting_remainder` may name one of those `declared` ids, which are not in the
    /// files.
    pub fn read_declaring(
        path: &Path,
        manifest: &Manifest,
        declared: &[String],
    ) -> Result<Content, String> {
        let (source, sized) = if path.is_dir() {
            (Source::Dir(path.to_owned()), folder_files(path)?)
        } else {
            #[cfg(target_arch = "wasm32")]
            return Err("archive I/O is unavailable on wasm32".into());
            #[cfg(not(target_arch = "wasm32"))]
            {
                let mut zip = open_zip(path)?;
                let mut out = Vec::new();
                for i in 0..zip.len() {
                    let entry = zip.by_index_raw(i).map_err(|e| e.to_string())?;
                    let name = entry.name().map_err(|e| e.to_string())?.into_owned();
                    // As `Package::read_zip`: the loader reads `\` as `/`, so no entry may
                    // name a path these checks would read differently.
                    let bare = name.strip_suffix('/').unwrap_or(&name);
                    if let Some(why) = crate::manifest::path_problem(bare) {
                        return Err(format!("invalid package path: {name:?}: {why}; rename it"));
                    }
                    if (name.starts_with("assets/") || name.starts_with("data/")) && !entry.is_dir()
                    {
                        out.push((name.to_owned(), entry.size()));
                    }
                }
                (Source::Zip(path.to_owned()), out)
            }
        };
        let mut files = Vec::with_capacity(sized.len());
        let mut total = 0u64;
        for (name, size) in sized {
            check_path(&name)?;
            if size > MAX_FILE {
                return Err(format!("{name} is over {} MiB", MAX_FILE >> 20));
            }
            total += size;
            files.push(name);
        }
        let max_files = max_files();
        if files.len() > max_files {
            return Err(format!("more than {max_files} content files"));
        }
        if total > MAX_TOTAL {
            return Err(format!("content is over {} MiB", MAX_TOTAL >> 20));
        }
        files.sort();
        files.dedup();
        let mut content = Content {
            source,
            files,
            blocks: Vec::new(),
            block_files: BTreeMap::new(),
            items: Vec::new(),
            effects: Vec::new(),
            potions: Vec::new(),
            creative_tabs: Vec::new(),
            fluids: Vec::new(),
            entity_types: Vec::new(),
            block_entity_types: Vec::new(),
            menu_types: Vec::new(),
            machines: Vec::new(),
            vanilla_shapes: Vec::new(),
            namespaces: manifest.owned_namespaces().map(str::to_owned).collect(),
        };
        content.check(manifest, declared)?;
        Ok(content)
    }

    /// Content with no files, for native declarations in `namespace`
    /// ([`Content::declare`]).
    pub fn declared(namespace: &str) -> Content {
        Content {
            source: Source::Code,
            files: Vec::new(),
            blocks: Vec::new(),
            block_files: BTreeMap::new(),
            items: Vec::new(),
            effects: Vec::new(),
            potions: Vec::new(),
            creative_tabs: Vec::new(),
            fluids: Vec::new(),
            entity_types: Vec::new(),
            block_entity_types: Vec::new(),
            menu_types: Vec::new(),
            machines: Vec::new(),
            vanilla_shapes: Vec::new(),
            namespaces: vec![namespace.to_owned()],
        }
    }

    /// Adds the vanilla block shapes a mod's code declares (`vanilla_block_shapes`), checked
    /// as declaration files are. All or nothing: on an error nothing is added.
    pub fn declare_vanilla_shapes(&mut self, shapes: &[VanillaBlockShapes]) -> Result<(), String> {
        for shape in shapes {
            shape.check()?;
        }
        self.vanilla_shapes.extend_from_slice(shapes);
        Ok(())
    }

    /// Adds blocks and items a native mod declares in code (`native_blocks`,
    /// `native_items`), checked as declaration files are: ids in any of this
    /// mod's owned namespaces (its id and manifest `namespaces`) and declared once
    /// with what it already has, a vanilla template, a crafting remainder
    /// that is vanilla or this mod's. All or nothing: on an error nothing is
    /// added.
    pub fn declare(&mut self, blocks: &[Block], items: &[Item]) -> Result<(), String> {
        let mut ids: BTreeSet<&str> = self
            .blocks
            .iter()
            .map(|b| b.id.as_str())
            .chain(self.items.iter().map(|i| i.id.as_str()))
            .collect();
        let mut item_ids: BTreeSet<&str> = self
            .blocks
            .iter()
            .filter(|b| b.item)
            .map(|b| b.id.as_str())
            .chain(self.items.iter().map(|i| i.id.as_str()))
            .collect();
        let in_own = |id: &str| {
            namespaced_id(id)
                && id
                    .split_once(':')
                    .is_some_and(|(ns, _)| self.namespaces.iter().any(|owned| owned == ns))
        };
        for block in blocks {
            let id = block.id.as_str();
            if !in_own(id) {
                return Err(format!(
                    "block {id:?} is not an id in owned namespaces {:?}",
                    self.namespaces
                ));
            }
            check_block(block).map_err(|e| format!("block {id}: {e}"))?;
            if !ids.insert(id) {
                return Err(format!("block {id} is declared twice"));
            }
            if block.item {
                item_ids.insert(id);
            }
        }
        let all: Vec<&Block> = self.blocks.iter().chain(blocks).collect();
        check_growing_plant_pairs(&all, &self.namespaces)?;
        check_wall_pairs(&all)?;
        for item in items {
            let id = item.id.as_str();
            if !in_own(id) {
                return Err(format!(
                    "item {id:?} is not an id in owned namespaces {:?}",
                    self.namespaces
                ));
            }
            check_item(item).map_err(|e| format!("item {id}: {e}"))?;
            if !item_ids.insert(id) {
                return Err(format!(
                    "item {id} is declared twice, or is also a block's item"
                ));
            }
        }
        for item in items {
            if let Some(rest) = &item.crafting_remainder
                && (rest == "minecraft:air"
                    || !vanilla_id(rest) && !item_ids.contains(rest.as_str()))
            {
                return Err(format!(
                    "item {}: crafting_remainder {rest:?} is not a vanilla item (minecraft:...) or one of this mod's",
                    item.id
                ));
            }
        }
        self.blocks.extend_from_slice(blocks);
        self.items.extend_from_slice(items);
        Ok(())
    }

    /// Where the files are read from: the mod's folder or its `.hmod`.
    pub fn source(&self) -> &Path {
        match &self.source {
            Source::Dir(path) => path,
            #[cfg(not(target_arch = "wasm32"))]
            Source::Zip(path) => path,
            Source::Code => Path::new(""),
        }
    }

    /// No files: a mod with code only.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The refusal of a `side = "server"` package whose files declare registry content
    /// (`data/<owned namespace>/horizon/`), naming the mod and the first such file: every client
    /// must have that content. Assets and data vanilla syncs itself (recipes, loot, tags) are
    /// allowed. None for a package of any other side.
    pub fn server_only_refusal(&self, manifest: &Manifest) -> Option<String> {
        if manifest.side != crate::manifest::Side::Server {
            return None;
        }
        let name = self.files.iter().find(|name| {
            let mut parts = name.splitn(3, '/');
            let (top, namespace, rest) = (parts.next(), parts.next(), parts.next());
            top == Some("data")
                && rest.is_some_and(|rest| rest.starts_with("horizon/"))
                && manifest
                    .owned_namespaces()
                    .any(|owned| Some(owned) == namespace)
        })?;
        Some(format!(
            "{}: a side = \"server\" mod carries {name}, which every client must have; \
             declare side = \"both\"",
            manifest.id
        ))
    }

    /// Package-relative declaration file path for a file-declared block, if any.
    pub fn block_file(&self, id: &str) -> Option<&str> {
        self.block_files.get(id).map(String::as_str)
    }

    /// One content file's bytes.
    pub fn file(&self, name: &str) -> Result<Vec<u8>, String> {
        self.reader()?.read(name)
    }

    /// A reader of its content files. A packaged mod's archive is opened
    /// once for all of them (opening it reads its whole index).
    pub fn reader(&self) -> Result<FileReader<'_>, String> {
        reader_of(&self.source)
    }

    /// Where content may go, and the declarations.
    fn check(&mut self, manifest: &Manifest, declared: &[String]) -> Result<(), String> {
        let id = manifest.id.as_str();
        let mut blocks = Vec::new();
        let mut items = Vec::new();
        let mut effects = Vec::new();
        let mut potions = Vec::new();
        let mut tabs = Vec::new();
        let mut fluids = Vec::new();
        let mut types = Vec::new();
        let mut menus = Vec::new();
        let mut machines = Vec::new();
        let mut vanilla_shapes = Vec::new();
        for name in &self.files {
            let mut parts = name.splitn(3, '/');
            let (top, namespace, rest) = (
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
                parts.next().unwrap_or(""),
            );
            let owned = manifest.owned_namespaces().any(|owned| owned == namespace);
            check_namespace(name, manifest)?;
            let Some(decl) = (owned && top == "data")
                .then(|| rest.strip_prefix("horizon/"))
                .flatten()
            else {
                continue;
            };
            // A server package's registry declaration refuses the whole package by name
            // (`server_only_refusal`), so it is not parsed: a malformed one must not turn
            // that refusal into a skipped content error.
            if manifest.side == crate::manifest::Side::Server {
                continue;
            }
            let parse = |kind: &str| -> Option<String> {
                let path = decl
                    .strip_prefix(kind)?
                    .strip_prefix('/')?
                    .strip_suffix(".json")?;
                Some(format!("{namespace}:{path}"))
            };
            if let Some(block) = parse("block") {
                blocks.push((block, name.clone()));
            } else if let Some(item) = parse("item") {
                items.push((item, name.clone()));
            } else if let Some(effect) = parse("mob_effect") {
                effects.push((effect, name.clone()));
            } else if let Some(potion) = parse("potion") {
                potions.push((potion, name.clone()));
            } else if let Some(tab) = parse("creative_tab") {
                tabs.push((tab, name.clone()));
            } else if let Some(fluid) = parse("fluid") {
                fluids.push((fluid, name.clone()));
            } else if let Some(kind) = parse("entity_type") {
                types.push((kind, name.clone()));
            } else if let Some(menu) = parse("menu") {
                menus.push((menu, name.clone()));
            } else if let Some(machine) = parse("machine") {
                machines.push((machine, name.clone()));
            } else if parse("vanilla_block_shapes").is_some() {
                vanilla_shapes.push(name.clone());
            } else {
                return Err(format!(
                    "{name}: data/{id}/horizon/ holds block/, item/, mob_effect/, potion/, creative_tab/, fluid/, entity_type/, menu/, machine/ and vanilla_block_shapes/*.json only"
                ));
            }
        }
        // One reader for every declaration: opening a packaged mod reads its
        // whole index, so a reader per file made loading a big mod quadratic.
        let source = self.source.clone();
        let mut reader = reader_of(&source)?;
        for name in vanilla_shapes {
            let file: VanillaBlockShapes =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            file.check().map_err(|e| format!("{name}: {e}"))?;
            self.vanilla_shapes.push(file);
        }
        let mut ids = BTreeSet::new();
        for (block, name) in blocks {
            let file: BlockFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if file
                .connects_to
                .as_ref()
                .is_some_and(|t| !t.starts_with('#'))
            {
                return Err(format!(
                    "{name}: connects_to is a block tag, #namespace:path"
                ));
            }
            let block = Block {
                id: block,
                template: file.template,
                growing_plant: file.growing_plant,
                properties: file.properties,
                shapes: file.shapes,
                collision_shapes: file.collision_shapes,
                outline_context_shapes: file.outline_context_shapes,
                collision_context_shapes: file.collision_context_shapes,
                interaction_shapes: file.interaction_shapes,
                state_light: file.state_light,
                state_properties: file.state_properties,
                default_state: file.default_state,
                item: file.item,
                own_item_name: !file.use_block_description_prefix,
                open_sound: file.open_sound,
                close_sound: file.close_sound,
                block_item: file.block_item,
                pick_item: file.pick_item,
                components: file.components,
                menu: file.menu,
                connects_to: file
                    .connects_to
                    .map(|t| t.trim_start_matches('#').to_owned()),
                thickness: file.thickness,
                wood_type: file.wood_type,
                wall_block: file.wall_block,
                attachment_direction: file.attachment_direction,
                sign_text_color: file.sign_text_color,
                sign_text_glow: file.sign_text_glow,
                base_block: file.base_block,
                scaffolding_collision: file.scaffolding_collision,
                shapes_from_block_entity: file.shapes_from_block_entity,
                suspicious_stew_effects: file.suspicious_stew_effects,
            };
            check_block(&block).map_err(|e| format!("{name}: {e}"))?;
            if block.item {
                ids.insert(block.id.clone());
            }
            self.block_files.insert(block.id.clone(), name);
            self.blocks.push(block);
        }
        check_growing_plant_pairs(&self.blocks.iter().collect::<Vec<_>>(), &self.namespaces)?;
        // After every block, so a wall form may be declared in a later file.
        check_wall_pairs(&self.blocks.iter().collect::<Vec<_>>())?;
        let mut remainders = Vec::new();
        for (item, name) in items {
            let file: ItemFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            let item = Item {
                id: item,
                template: file.template,
                max_stack_size: file.max_stack_size,
                rarity: file.rarity,
                components: file.components,
                crafting_remainder: file.crafting_remainder,
                block: file.block,
                arm_pose: file.arm_pose,
                shrink_after_ticks: file.shrink_after_ticks,
            };
            check_item(&item).map_err(|e| format!("{name}: {e}"))?;
            if !ids.insert(item.id.clone()) {
                return Err(format!("{name}: {} is also a block's item", item.id));
            }
            if let Some(rest) = &item.crafting_remainder {
                remainders.push((name, rest.clone()));
            }
            self.items.push(item);
        }
        for (effect, name) in effects {
            let file: MobEffect =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if file.color > 0xFF_FFFF {
                return Err(format!("{name}: color is RGB, 0 to 16777215 (0xFFFFFF)"));
            }
            let mut seen_modifier_ids = BTreeSet::new();
            for m in &file.attribute_modifiers {
                if !namespaced_id(&m.attribute) {
                    return Err(format!(
                        "{name}: attribute_modifiers attribute {:?} must be a namespaced id",
                        m.attribute
                    ));
                }
                if !namespaced_id(&m.id) {
                    return Err(format!(
                        "{name}: attribute_modifiers id {:?} must be a namespaced id",
                        m.id
                    ));
                }
                if !m.amount.is_finite() {
                    return Err(format!(
                        "{name}: attribute_modifiers {:?} amount must be finite",
                        m.id
                    ));
                }
                if !ATTRIBUTE_MODIFIER_OPERATIONS.contains(&m.operation.as_str()) {
                    return Err(format!(
                        "{name}: attribute_modifiers {:?} unknown operation {:?} (expected one of add_value, add_multiplied_base, add_multiplied_total)",
                        m.id, m.operation
                    ));
                }
                if !seen_modifier_ids.insert(m.id.as_str()) {
                    return Err(format!(
                        "{name}: duplicate attribute_modifiers id {:?}",
                        m.id
                    ));
                }
            }
            self.effects.push(MobEffect { id: effect, ..file });
        }
        for (potion, name) in potions {
            let mut file: Potion =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            for e in &file.effects {
                if !namespaced_id(&e.id) {
                    return Err(format!(
                        "{name}: effects id {:?} must be a namespaced id",
                        e.id
                    ));
                }
                if e.duration < -1 {
                    return Err(format!(
                        "{name}: effects duration is in ticks, -1 for ever, not {}",
                        e.duration
                    ));
                }
            }
            if file.name.is_empty() {
                file.name = potion
                    .split_once(':')
                    .map_or(potion.as_str(), |(_, path)| path)
                    .to_owned();
            }
            self.potions.push(Potion { id: potion, ..file });
        }
        // After every item, so a remainder may be declared in a later file.
        for (name, rest) in remainders {
            if rest == "minecraft:air" {
                return Err(format!(
                    "{name}: crafting_remainder {rest:?} is no remainder (leave it out)"
                ));
            }
            if !vanilla_id(&rest) && !ids.contains(&rest) && !declared.contains(&rest) {
                return Err(format!(
                    "{name}: crafting_remainder {rest:?} is not a vanilla item (minecraft:...) or one of this mod's"
                ));
            }
        }
        for (tab, name) in tabs {
            let file: CreativeTabFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if !namespaced_id(&tab) {
                return Err(format!(
                    "{name}: expected a valid creative tab id (namespace:path)"
                ));
            }
            let (icon, icon_components) =
                creative_tab_entry(&name, file.icon, CreativeTabSlot::Icon)?;
            let mut items = Vec::with_capacity(file.items.len());
            for (index, entry) in file.items.into_iter().enumerate() {
                let (id, components) =
                    creative_tab_entry(&name, entry, CreativeTabSlot::Item(index))?;
                items.push(CreativeTabItem { id, components });
            }
            for (field, anchor) in [("before", &file.before), ("after", &file.after)] {
                if let Some(anchor) = anchor
                    && (!namespaced_id(anchor) || anchor.starts_with("minecraft:"))
                {
                    return Err(format!(
                        "{name}: {field} must name a custom tab (namespace:path)"
                    ));
                }
            }
            self.creative_tabs.push(CreativeTab {
                id: tab,
                title: file.title,
                icon,
                icon_components,
                items,
                before: file.before,
                after: file.after,
            });
        }
        if self
            .creative_tabs
            .iter()
            .any(|t| t.before.is_some() || t.after.is_some())
        {
            let mut tabs: Vec<_> = self.creative_tabs.iter().collect();
            let ids: BTreeSet<_> = tabs.iter().map(|t| t.id.as_str()).collect();
            for tab in &tabs {
                for (field, anchor) in [("before", &tab.before), ("after", &tab.after)] {
                    if let Some(anchor) = anchor
                        && let Some((namespace, _)) = anchor.split_once(':')
                        && manifest.owned_namespaces().any(|owned| owned == namespace)
                        && !ids.contains(anchor.as_str())
                    {
                        return Err(format!(
                            "{}: {field} names undeclared creative tab {anchor:?}",
                            tab.id
                        ));
                    }
                }
            }
            sort_creative_tabs(&mut tabs)?;
        }
        let mut fluid_names = BTreeSet::new();
        let mut block_ids: BTreeSet<String> = self.blocks.iter().map(|b| b.id.clone()).collect();
        let mut item_ids: BTreeSet<String> = self.items.iter().map(|i| i.id.clone()).collect();
        for (fluid, name) in fluids {
            let file: FluidFile =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if file.sprite.as_deref().is_some_and(|s| !namespaced_id(s)) {
                return Err(format!(
                    "{name}: sprite is an atlas sprite id (namespace:path)"
                ));
            }
            let light_level = file.light_level.unwrap_or(0);
            if light_level > 15 {
                return Err(format!("{name}: light_level is 0 to 15"));
            }
            let fluid_namespace = fluid.split_once(':').map(|(ns, _)| ns).unwrap_or("");
            if let Some(bucket_item) = &file.bucket_item {
                if !namespaced_id(bucket_item) {
                    return Err(format!(
                        "{name}: bucket_item is a namespaced identifier (namespace:path)"
                    ));
                }
                if file.world.as_ref().is_some_and(|w| w.bucket)
                    && bucket_item.split_once(':').map(|(ns, _)| ns) != Some(fluid_namespace)
                {
                    return Err(format!(
                        "{name}: bucket_item {bucket_item:?} must be in namespace {fluid_namespace:?} when world.bucket is true"
                    ));
                }
            }
            if let Some(world) = &file.world {
                world.check().map_err(|e| format!("{name}: world: {e}"))?;
                if let Some(flowing) = &world.flowing {
                    if flowing.split_once(':').map(|(ns, _)| ns) != Some(fluid_namespace) {
                        return Err(format!(
                            "{name}: world.flowing {flowing:?} must be in namespace {fluid_namespace:?}"
                        ));
                    }
                    if flowing == &fluid {
                        return Err(format!(
                            "{name}: world.flowing cannot be the fluid's own id {fluid:?}"
                        ));
                    }
                }
            }
            let look = FluidLook {
                id: fluid,
                sprite: file.sprite,
                tint: file.tint,
                bucket_item: file.bucket_item,
                light_level,
                world: file.world,
            };
            // Every registry name a fluid takes: its id, and its flowing form if it flows.
            if fluid_names.contains(&look.id)
                || (look.world.is_some() && fluid_names.contains(&look.flowing_id()))
            {
                return Err(format!("{name}: fluid name declared twice"));
            }
            if let Some(block) = look.world_block() {
                if !block_ids.insert(block.id.clone()) {
                    return Err(format!("{name}: block {} is declared twice", block.id));
                }
                self.blocks.push(block);
            }
            if let Some(item) = look.world_bucket() {
                if !item_ids.insert(item.id.clone()) {
                    return Err(format!("{name}: item {} is declared twice", item.id));
                }
                self.items.push(item);
            }
            fluid_names.insert(look.id.clone());
            if look.world.is_some() {
                fluid_names.insert(look.flowing_id());
            }
            self.fluids.push(look);
        }
        for (kind, name) in types {
            let file: EntityType =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            file.sounds.validate(&kind)?;
            if !ENTITY_TEMPLATES.contains(&file.template.as_str()) {
                return Err(format!(
                    "{name}: template {:?} is not one of {ENTITY_TEMPLATES:?}",
                    file.template
                ));
            }
            if file.is_living() {
                // a mob is spawned, not thrown: nothing throws it, and its
                // attack is its `minecraft:attack_damage`.
                if file.item.is_some() || file.damage != 0.0 {
                    return Err(format!(
                        "{name}: a living type has no item or damage (its template is {})",
                        file.template
                    ));
                }
                for (attribute, value) in &file.attributes {
                    let id_like = attribute
                        .split_once(':')
                        .is_some_and(|(n, p)| !n.is_empty() && !p.is_empty());
                    if !id_like {
                        return Err(format!(
                            "{name}: attribute {attribute:?} is an attribute id (namespace:path)"
                        ));
                    }
                    if !value.is_finite() {
                        return Err(format!("{name}: attribute {attribute} is a finite number"));
                    }
                }
                for pt in &file.passenger_attachments {
                    if !pt.iter().all(|f| f.is_finite()) {
                        return Err(format!("{name}: passenger attachments are finite numbers"));
                    }
                }
                file.validate_box(&name)?;
                file.validate_baby_and_experience(&name)?;
                self.entity_types.push(EntityType { id: kind, ..file });
                continue;
            }
            if !file.attributes.is_empty() {
                return Err(format!(
                    "{name}: only a living type has attributes (its template is {})",
                    file.template
                ));
            }
            file.validate_thrown_attachments_and_sounds(&name)?;
            let Some(item) = &file.item else {
                return Err(format!(
                    "{name}: a thrown type names the item that throws it"
                ));
            };
            // its own item, so no vanilla item loses its use to it.
            if !ids.contains(item) {
                return Err(format!(
                    "{name}: item {item:?} is not one of this mod's items"
                ));
            }
            if self
                .entity_types
                .iter()
                .any(|t| t.item.as_ref() == Some(item))
            {
                return Err(format!(
                    "{name}: item {item:?} already throws another entity type"
                ));
            }
            if !(file.damage.is_finite() && file.damage >= 0.0) {
                return Err(format!("{name}: damage is 0 or more"));
            }
            self.entity_types.push(EntityType { id: kind, ..file });
        }
        for (menu, name) in menus {
            let file: MenuType =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            if !(1..=MAX_MENU_SLOTS).contains(&file.slots) || file.data_slots > MAX_MENU_SLOTS {
                return Err(format!(
                    "{name}: slots is 1 to {MAX_MENU_SLOTS}, data_slots 0 to {MAX_MENU_SLOTS}"
                ));
            }
            let mut seen = BTreeSet::new();
            for &r in &file.results {
                if r >= file.slots {
                    return Err(format!(
                        "{name}: result {r} is past the last slot, {}",
                        file.slots - 1
                    ));
                }
                if !seen.insert(r) {
                    return Err(format!("{name}: result {r} is listed twice"));
                }
            }
            let mut seen_inputs = BTreeSet::new();
            for &i in &file.inputs {
                if i >= file.slots {
                    return Err(format!(
                        "{name}: input {i} is past the last slot, {}",
                        file.slots - 1
                    ));
                }
                if !seen_inputs.insert(i) {
                    return Err(format!("{name}: input {i} is listed twice"));
                }
                if seen.contains(&i) {
                    return Err(format!("{name}: input {i} is also a result"));
                }
            }
            if let Some(c) = file.crafting {
                let end = u32::from(c.grid) + u32::from(c.size) * u32::from(c.size);
                if !matches!(c.size, 2 | 3) {
                    return Err(format!("{name}: crafting size is 2 or 3"));
                }
                if end > u32::from(file.slots) || c.result >= file.slots {
                    return Err(format!(
                        "{name}: the crafting grid and result are slots below {}",
                        file.slots
                    ));
                }
                if (u32::from(c.grid)..end).contains(&u32::from(c.result)) {
                    return Err(format!("{name}: the crafting result is in its grid"));
                }
                if file
                    .results
                    .iter()
                    .any(|&r| r == c.result || (u32::from(c.grid)..end).contains(&u32::from(r)))
                {
                    return Err(format!(
                        "{name}: results lists a crafting slot (the result is take-only already)"
                    ));
                }
                if file
                    .inputs
                    .iter()
                    .any(|&i| i == c.result || (u32::from(c.grid)..end).contains(&u32::from(i)))
                {
                    return Err(format!("{name}: inputs lists a crafting slot"));
                }
            }
            if let Some(l) = file.links {
                let linked = l.range();
                if l.count == 0 || linked.end > u32::from(file.slots) {
                    return Err(format!(
                        "{name}: links are 1 or more slots below {}",
                        file.slots
                    ));
                }
                if file.results.iter().any(|&r| linked.contains(&u32::from(r))) {
                    return Err(format!("{name}: results lists a linked slot"));
                }
                if let Some(c) = file.crafting {
                    let end = u32::from(c.grid) + u32::from(c.size) * u32::from(c.size);
                    if linked.contains(&u32::from(c.result))
                        || (u32::from(c.grid)..end).any(|s| linked.contains(&s))
                    {
                        return Err(format!("{name}: links overlap the crafting slots"));
                    }
                }
            }
            self.menu_types.push(MenuType { id: menu, ..file });
        }
        for (machine, name) in machines {
            let file: Machine =
                serde_json::from_slice(&reader.read(&name)?).map_err(|e| format!("{name}: {e}"))?;
            file.check().map_err(|e| format!("{name}: {e}"))?;
            self.machines.push(Machine {
                id: machine,
                ..file
            });
        }
        // After every menu, so a block may name one declared in a later file.
        let menu_ids: BTreeSet<&str> = self.menu_types.iter().map(|m| m.id.as_str()).collect();
        for block in &self.blocks {
            if let Some(menu) = &block.menu
                && !menu_ids.contains(menu.as_str())
            {
                return Err(format!(
                    "{}: menu {menu:?} is not one of this mod's menu/ declarations",
                    block.id
                ));
            }
        }
        Ok(())
    }
}

/// Namespaced component types, removals as `{}`, and none of `fields`,
/// which the file sets with its own keys.
fn check_components(
    components: &BTreeMap<String, serde_json::Value>,
    fields: &[&str],
) -> Result<(), String> {
    for (key, value) in components {
        let (removed, kind) = match key.strip_prefix('!') {
            Some(kind) => (true, kind),
            None => (false, key.as_str()),
        };
        if !namespaced_id(kind) {
            return Err(format!("component {key:?} must be namespaced and valid"));
        }
        if let Some(own) = kind
            .strip_prefix("minecraft:")
            .filter(|k| fields.contains(k))
        {
            return Err(format!("component {key:?}: set {own} instead"));
        }
        if removed && !value.as_object().is_some_and(|o| o.is_empty()) {
            return Err(format!("component {key:?}: a removal's value is {{}}"));
        }
    }
    Ok(())
}

/// An item's fields, as a file or code gives them.
fn check_item(item: &Item) -> Result<(), String> {
    if !vanilla_id(&item.template) {
        return Err(format!(
            "template {:?} is not a vanilla item (minecraft:...)",
            item.template
        ));
    }
    if item.block.as_ref().is_some_and(|id| !namespaced_id(id)) {
        return Err("block must be a namespaced block id".into());
    }
    if item.max_stack_size.is_some_and(|n| !(1..=99).contains(&n)) {
        return Err("max_stack_size is 1 to 99".into());
    }
    if let Some(block) = &item.block
        && (!namespaced_id(block)
            || block.split_once(':').map(|(ns, _)| ns) != item.id.split_once(':').map(|(ns, _)| ns)
                && !vanilla_id(block))
    {
        return Err("block is a vanilla block or a block in this item's namespace".into());
    }
    // Carry emits the action on an inert template. Inheriting a consumable
    // or adding another use component would give the item two finish paths.
    if item.shrink_after_ticks.is_some()
        && (item.template != "minecraft:stick"
            || item.block.is_some()
            || !item.components.is_empty())
    {
        return Err(
            "shrink_after_ticks requires minecraft:stick without a block or component patch".into(),
        );
    }
    check_components(&item.components, &["max_stack_size", "rarity"])
}

/// A block's fields, as a file or code gives them (`connects_to` without
/// its `#`).
fn check_block(file: &Block) -> Result<(), String> {
    if !vanilla_id(&file.template) {
        return Err(format!(
            "template {:?} is not a vanilla block (minecraft:...)",
            file.template
        ));
    }
    for shapes in file
        .shapes
        .iter()
        .chain(file.collision_shapes.iter())
        .chain(file.outline_context_shapes.values())
        .chain(file.collision_context_shapes.values())
        .chain(file.interaction_shapes.iter())
    {
        shapes.check()?;
    }
    if let Some(light) = &file.state_light {
        light.check()?;
    }
    for (name, property) in &file.state_properties {
        if !state_name(name) {
            return Err(format!(
                "state property {name:?} is lower case letters, digits and underscores"
            ));
        }
        if name == "waterlogged" && !matches!(property, StateProperty::Boolean) {
            return Err("state property \"waterlogged\" must be boolean".into());
        }
        let values = property.values();
        if values.is_empty() {
            return Err(format!("state property {name:?} needs a value"));
        }
        let mut seen = BTreeSet::new();
        for value in values {
            if !state_name(value) {
                return Err(format!(
                    "state property {name:?}: value {value:?} is lower case letters, digits and underscores"
                ));
            }
            if !seen.insert(value) {
                return Err(format!("state property {name:?}: value {value:?} repeats"));
            }
        }
    }
    for key in file.default_state.keys() {
        if !state_name(key) {
            return Err(format!(
                "default_state key {key:?} is lower case letters, digits and underscores"
            ));
        }
    }
    let p = &file.properties;
    if let Some(RandomTicks::States { property, values }) = &p.random_ticks {
        let declared = file
            .state_properties
            .get(property)
            .map(StateProperty::values);
        if declared.is_none_or(|all| {
            values.is_empty() || values.iter().any(|v| !all.contains(&v.as_str()))
        }) {
            return Err(format!(
                "random_ticks needs values of the block's own state property {property:?} (state_properties)"
            ));
        }
    }
    let finite = |v: Option<f32>| v.is_none_or(f32::is_finite);
    if !finite(p.hardness) || !finite(p.explosion_resistance) || !finite(p.friction) {
        return Err("hardness, explosion_resistance and friction are numbers".into());
    }
    if p.hardness.is_some_and(|h| h < 0.0 && h != -1.0) {
        return Err("hardness is 0 or more, or -1 (unbreakable)".into());
    }
    if p.explosion_resistance.is_some_and(|r| r < 0.0) {
        return Err("explosion_resistance is 0 or more".into());
    }
    if p.friction.is_some_and(|f| !(0.0..=2.0).contains(&f)) {
        return Err("friction is 0 to 2".into());
    }
    if p.light.is_some_and(|l| l > 15) {
        return Err("light is 0 to 15".into());
    }
    if p.map_color.is_some_and(|c| c > 61) {
        return Err("map_color is a MapColor id, 0 to 61".into());
    }
    if p.sounds.as_deref().is_some_and(|s| !vanilla_id(s)) {
        return Err("sounds names a vanilla block (minecraft:...)".into());
    }
    if !file.item && !file.components.is_empty() {
        return Err("item is false, so the block has no item to take components".into());
    }
    if !file.item && file.own_item_name {
        return Err("item is false, so the block has no item to name".into());
    }
    check_components(&file.components, &[])?;
    // A block file has no `max_stack_size` / `rarity` keys, so those two take the same checks here.
    if let Some(n) = file.components.get("minecraft:max_stack_size")
        && !n.as_u64().is_some_and(|n| (1..=99).contains(&n))
    {
        return Err("component \"minecraft:max_stack_size\" is an integer 1 to 99".into());
    }
    if let Some(r) = file.components.get("minecraft:rarity")
        && serde_json::from_value::<Rarity>(r.clone()).is_err()
    {
        return Err("component \"minecraft:rarity\" is common, uncommon, rare or epic".into());
    }
    if let Some(tag) = &file.connects_to {
        if file.template != "minecraft:chorus_plant" {
            return Err("connects_to needs template minecraft:chorus_plant (a PipeBlock)".into());
        }
        let id = tag.as_str();
        let valid = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-./".contains(c))
        };
        if !id
            .split_once(':')
            .is_some_and(|(ns, path)| valid(ns) && valid(path))
        {
            return Err("connects_to is a block tag, #namespace:path".into());
        }
    }
    match file.thickness {
        Some(_) if file.connects_to.is_none() => {
            return Err("thickness is a connecting block's (connects_to)".into());
        }
        Some(t) if !(2.0..=14.0).contains(&t) => return Err("thickness is 2 to 14 pixels".into()),
        Some(_) if file.shapes.is_some() => {
            return Err("thickness sets the shapes, so a block has one or the other".into());
        }
        _ => {}
    }
    if let Some(base) = &file.base_block {
        if file.template != "minecraft:farmland" {
            return Err("base_block needs template minecraft:farmland".into());
        }
        if !namespaced_id(base) {
            return Err("base_block is a block id, namespace:path".into());
        }
    }
    if let Some(family) = &file.growing_plant {
        if file.id != family.head {
            return Err("growing_plant must be declared on its head block".into());
        }
        if !namespaced_id(&family.head) || !namespaced_id(&family.body) {
            return Err("growing_plant head and body are namespaced block ids".into());
        }
        if family.head == family.body {
            return Err("growing_plant head and body must be different blocks".into());
        }
        if growing_plant_body_template(&file.template).is_none() {
            return Err("growing_plant needs a vanilla growing-plant head template".into());
        }
    }
    // Every vanilla `SignBlock`'s id ends in `_sign`, and no other block's does.
    let sign = file.template.ends_with("_sign");
    if let Some(wood) = &file.wood_type {
        if !sign {
            return Err("wood_type needs a vanilla sign template".into());
        }
        let (namespace, path) = wood.split_once(':').unwrap_or(("minecraft", wood));
        if !namespaced_id(&format!("{namespace}:{path}"))
            || check_path(&format!("assets/{namespace}/{path}")).is_err()
        {
            return Err("wood_type is a name, or namespace:path, in lower case".into());
        }
    }
    if let Some(color) = &file.sign_text_color {
        if !sign {
            return Err("sign_text_color needs a vanilla sign template".into());
        }
        if !DYE_COLORS.contains(&color.as_str()) {
            return Err("sign_text_color is a DyeColor name, such as white or light_blue".into());
        }
    }
    if file.sign_text_glow.is_some() && !sign {
        return Err("sign_text_glow needs a vanilla sign template".into());
    }
    for effect in &file.suspicious_stew_effects {
        if effect.duration <= 0 {
            return Err(format!(
                "suspicious_stew_effects duration for {:?} must be positive",
                effect.id
            ));
        }
        let qualified = if effect.id.contains(':') {
            std::borrow::Cow::Borrowed(effect.id.as_str())
        } else {
            std::borrow::Cow::Owned(format!("minecraft:{}", effect.id))
        };
        if !namespaced_id(&qualified) {
            return Err(format!(
                "suspicious_stew_effects id {:?} is a mob effect id, namespace:path",
                effect.id
            ));
        }
    }
    for (key, sound) in [
        ("open_sound", &file.open_sound),
        ("close_sound", &file.close_sound),
    ] {
        let Some(sound) = sound else { continue };
        if !file.template.ends_with("_fence_gate") {
            return Err(format!(
                "{key} needs a fence gate template (minecraft:*_fence_gate), not {}",
                file.template
            ));
        }
        if !namespaced_id(sound) {
            return Err(format!(
                "{key} {sound:?} is a sound event id, namespace:path"
            ));
        }
    }
    if let Some(item) = &file.block_item {
        if item == "none" {
            return Err("block_item is an item id; a block with no item is \"item\": false".into());
        }
        if file.item {
            return Err(
                "block_item is the item this block yields instead of its own, and item is true"
                    .into(),
            );
        }
        if !namespaced_id(item) {
            return Err("block_item is an item id, namespace:path".into());
        }
    }
    if let Some(item) = &file.pick_item
        && !namespaced_id(item)
    {
        return Err("pick_item is an item id, namespace:path".into());
    }
    if let Some(wall) = &file.wall_block {
        if sign && file.template.contains("_wall_") {
            return Err("wall_block needs a standing or ceiling sign, not a wall sign".into());
        }
        if !file.item {
            return Err("wall_block is where the item places the block, and item is false".into());
        }
        if !namespaced_id(wall) {
            return Err("wall_block is a block id, namespace:path".into());
        }
    }
    if let Some(direction) = file.attachment_direction.as_deref() {
        if file.wall_block.is_none() || !matches!(direction, "down" | "up") {
            return Err(
                "attachment_direction needs wall_block and must be \"down\" or \"up\"".into(),
            );
        }
        if sign && (direction == "up") != file.template.ends_with("_hanging_sign") {
            return Err("attachment_direction must match the sign template".into());
        }
    }
    Ok(())
}

fn growing_plant_body_template(head_template: &str) -> Option<&'static str> {
    match head_template {
        "minecraft:kelp" => Some("minecraft:kelp_plant"),
        "minecraft:cave_vines" => Some("minecraft:cave_vines_plant"),
        "minecraft:twisting_vines" => Some("minecraft:twisting_vines_plant"),
        "minecraft:weeping_vines" => Some("minecraft:weeping_vines_plant"),
        _ => None,
    }
}

fn check_growing_plant_pairs(blocks: &[&Block], namespaces: &[String]) -> Result<(), String> {
    let mut body_owners = BTreeMap::new();
    for head in blocks {
        let Some(family) = &head.growing_plant else {
            continue;
        };
        let body_is_owned = family
            .body
            .split_once(':')
            .is_some_and(|(namespace, _)| namespaces.iter().any(|owned| owned == namespace));
        if !body_is_owned {
            return Err(format!(
                "{}: growing_plant body {} must be one of this mod's blocks",
                head.id, family.body
            ));
        }
        if let Some(previous_head) = body_owners.insert(family.body.as_str(), head.id.as_str()) {
            return Err(format!(
                "{}: growing_plant body {} is already assigned to {previous_head}",
                head.id, family.body
            ));
        }
        let body = blocks
            .iter()
            .find(|block| block.id == family.body)
            .ok_or_else(|| {
                format!(
                    "{}: growing_plant body {} is not declared",
                    head.id, family.body
                )
            })?;
        let expected_template = growing_plant_body_template(&head.template)
            .expect("check_block validates growing_plant head templates");
        if body.template != expected_template {
            return Err(format!(
                "{}: growing_plant body {} must use template {expected_template}",
                head.id, family.body
            ));
        }
        if body.item || body.block_item.is_some() || body.pick_item.is_some() {
            return Err(format!(
                "{}: growing_plant body {} has no item, so it sets \"item\": false and no block_item or pick_item",
                head.id, family.body
            ));
        }
    }
    Ok(())
}

/// A wall form is owned by exactly one block item in the same mod. A wall form
/// cannot itself be a primary form, so chains and cycles are invalid.
fn check_wall_pairs(blocks: &[&Block]) -> Result<(), String> {
    // First block of each id, as `iter().find` would return it.
    let mut by_id: BTreeMap<&str, &Block> = BTreeMap::new();
    for block in blocks {
        by_id.entry(block.id.as_str()).or_insert(*block);
    }
    let mut paired = BTreeMap::new();
    for primary in blocks {
        let Some(wall) = &primary.wall_block else {
            continue;
        };
        let id = &primary.id;
        if id == wall {
            return Err(format!("{id}: wall_block must be a distinct block"));
        }
        let Some(block) = by_id.get(wall.as_str()).copied() else {
            return Err(format!(
                "{id}: wall_block {wall} is not one of this mod's blocks"
            ));
        };
        let form = if primary.template.ends_with("_hanging_sign") {
            Some("_wall_hanging_sign")
        } else {
            primary.template.ends_with("_sign").then_some("_wall_sign")
        };
        if let Some(form) = form
            && !block.template.ends_with(form)
        {
            return Err(format!(
                "{id}: wall_block {wall} needs a template ending in {form}"
            ));
        }
        if block.wall_block.is_some() {
            return Err(format!(
                "{id}: wall_block {wall} cannot itself declare wall_block"
            ));
        }
        if block.block_item.is_some() {
            return Err(format!(
                "{id}: wall_block {wall} shares the primary block's item, so it declares no block_item"
            ));
        }
        if block.pick_item.is_some() {
            return Err(format!(
                "{id}: wall_block {wall} picks the primary block's item, so it declares no pick_item"
            ));
        }
        if block.item {
            return Err(format!(
                "{id}: wall_block {wall} shares the primary block's item, so its own \"item\" is false"
            ));
        }
        fn text(b: &Block) -> (&str, bool) {
            (
                b.sign_text_color.as_deref().unwrap_or("black"),
                b.sign_text_glow.unwrap_or(false),
            )
        }
        if form.is_some() && text(primary) != text(block) {
            return Err(format!(
                "{id}: wall_block {wall} declares a different sign_text_color or sign_text_glow"
            ));
        }
        if let Some(other) = paired.insert(wall, id) {
            return Err(format!(
                "{id}: wall_block {wall} is already paired with {other}"
            ));
        }
    }
    Ok(())
}

fn reader_of(source: &Source) -> Result<FileReader<'_>, String> {
    Ok(match source {
        Source::Dir(root) => FileReader::Dir(root),
        #[cfg(not(target_arch = "wasm32"))]
        Source::Zip(path) => FileReader::Zip(Box::new(open_zip(path)?)),
        Source::Code => FileReader::Dir(Path::new("")),
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn open_zip(path: &Path) -> Result<zip::ZipArchive<std::fs::File>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(file).map_err(|e| e.to_string())
}

/// Files under `dir`, relative to `root` with `/` separators. Symbolic links
/// are not followed: a mod folder holds its own files.
pub(crate) fn folder_files(root: &Path) -> Result<Vec<(String, u64)>, String> {
    let mut out = Vec::new();
    let max_files = max_files();
    for top in ["assets", "data"] {
        walk(root, &root.join(top), &mut out, max_files)?;
    }
    Ok(out)
}

fn walk(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, u64)>,
    max_files: usize,
) -> Result<(), String> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if !m.is_dir() => {
            return Err(format!(
                "{}: unsupported file type in a content mod",
                dir.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    }
    let read = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in read {
        let path = entry.map_err(|e| e.to_string())?.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.is_dir() {
            walk(root, &path, out, max_files)?;
        } else if meta.is_file() {
            let rel = path.strip_prefix(root).map_err(|e| e.to_string())?;
            let parts: Option<Vec<&str>> = rel.iter().map(|p| p.to_str()).collect();
            let name = parts.ok_or_else(|| format!("{} is not UTF-8", rel.display()))?;
            out.push((name.join("/"), meta.len()));
        } else {
            return Err(format!(
                "{}: unsupported file type in a content mod",
                path.display()
            ));
        }
        if out.len() > max_files {
            return Err(format!("more than {max_files} content files"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod large_content_tests {
    use super::*;
    use crate::manifest::{Manifest, Package, Rules};

    fn manifest() -> Manifest {
        Manifest::parse_with(
            r#"
id = "bigmod"
name = "Big Mod"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#,
            Rules::Current,
        )
        .unwrap()
    }

    fn write_marker(root: &Path) {
        let path = root.join("data/bigmod/horizon/item/marker.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, br#"{"template":"minecraft:paper"}"#).unwrap();
    }

    fn write_fillers(root: &Path, count: usize) {
        let dir = root.join("assets/bigmod/filler");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..count {
            std::fs::write(dir.join(format!("{i}.txt")), b"").unwrap();
        }
    }

    fn make_folder(name: &str, fillers: usize) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "horizon-bigmod-{}-{}-{name}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_marker(&dir);
        write_fillers(&dir, fillers);
        dir
    }

    #[test]
    #[ignore = "daily"]
    fn folder_content_over_65536_files_loads() {
        let dir = make_folder("folder-70k", 70_000);
        let content = Content::read(&dir, &manifest()).unwrap();
        assert!(
            content
                .files
                .iter()
                .any(|f| f == "data/bigmod/horizon/item/marker.json")
        );
        assert!(
            content
                .files
                .iter()
                .any(|f| f == "assets/bigmod/filler/69999.txt")
        );
        assert!(content.files.len() >= 70_001);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    #[ignore = "daily"]
    fn hmod_content_over_65536_files_loads() {
        let dir = make_folder("hmod-70k", 70_000);
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        for entry in walkdir(&dir) {
            let rel = entry
                .strip_prefix(&dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            files.push((rel, std::fs::read(&entry).unwrap()));
        }
        let manifest_text = r#"
id = "bigmod"
name = "Big Mod"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#;
        let bytes = Package::write_files(
            manifest_text,
            &files
                .iter()
                .map(|(n, b)| (n.as_str(), b.as_slice()))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let out = std::env::temp_dir().join(format!("horizon-bigmod-{}.hmod", std::process::id()));
        std::fs::write(&out, &bytes).unwrap();
        let pkg = Package::read(&out).unwrap();
        let content = Content::read(&out, &pkg.manifest).unwrap();
        assert!(
            content
                .files
                .iter()
                .any(|f| f == "data/bigmod/horizon/item/marker.json")
        );
        assert_eq!(content.items.len(), 1);
        assert_eq!(content.items[0].id, "bigmod:marker");
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_file(out);
    }

    fn walkdir(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                out.extend(walkdir(&path));
            } else if meta.is_file() {
                out.push(path);
            }
        }
        out
    }

    #[test]
    fn content_file_limit_parse_fallbacks() {
        assert_eq!(parse_max_files(None), MAX_FILES);
        assert_eq!(parse_max_files(Some("200001")), 200001);
        assert_eq!(parse_max_files(Some("0")), MAX_FILES);
        assert_eq!(parse_max_files(Some("nope")), MAX_FILES);
    }

    /// Invoked in a separate process by `content_file_limit_boundary_is_enforced`
    /// with `HORIZON_MAX_CONTENT_FILES` set only for the child; reports each
    /// enforcement path's verdict on stderr as `PROBE folder=.. package=.. content=..`.
    #[test]
    fn content_file_limit_child_probe() {
        let Some(dir) = std::env::var_os("HORIZON_CONTENT_LIMIT_PROBE_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let fillers: usize = std::env::var("HORIZON_CONTENT_LIMIT_PROBE_FILLERS")
            .unwrap()
            .parse()
            .unwrap();
        write_marker(&dir);
        write_fillers(&dir, fillers);
        let verdict = |r: &Result<(), String>| if r.is_ok() { "ok" } else { "err" };
        let folder = Content::read(&dir, &manifest()).map(|_| ());
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        for entry in walkdir(&dir) {
            let rel = entry
                .strip_prefix(&dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            files.push((rel, std::fs::read(&entry).unwrap()));
        }
        // Build the zip directly: Package::write_files self-validates and would
        // refuse the over-cap archive before Package::read ever sees it.
        let manifest_text = r#"
id = "bigmod"
name = "Big Mod"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#;
        let bytes = {
            use std::io::Write;
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(crate::manifest::MANIFEST, options).unwrap();
            zip.write_all(manifest_text.as_bytes()).unwrap();
            for (name, data) in &files {
                zip.start_file(name.as_str(), options).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap().into_inner()
        };
        let out = dir.with_extension("hmod");
        std::fs::write(&out, &bytes).unwrap();
        let fallback = manifest();
        let (package, content) = match Package::read(&out) {
            Ok(pkg) => {
                let content = Content::read(&out, &pkg.manifest).map(|_| ());
                (Ok(()), content)
            }
            Err(e) => (Err(e), Content::read(&out, &fallback).map(|_| ())),
        };
        eprintln!(
            "PROBE folder={} package={} content={}",
            verdict(&folder),
            verdict(&package),
            verdict(&content)
        );
        let _ = std::fs::remove_file(out);
    }

    #[test]
    #[ignore = "daily"]
    fn content_file_limit_boundary_is_enforced() {
        // Cap 2: marker + 1 filler is exactly the cap (accept); +2 fillers is
        // cap plus one (reject), through folder loading, archive loading and
        // package validation, each in a subprocess with its own env override.
        for (fillers, expected) in [(1usize, "ok"), (2, "err")] {
            let dir = make_folder("limit-boundary", 0);
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "content::large_content_tests::content_file_limit_child_probe",
                    "--nocapture",
                ])
                .env(MAX_FILES_ENV, "2")
                .env("HORIZON_CONTENT_LIMIT_PROBE_DIR", &dir)
                .env("HORIZON_CONTENT_LIMIT_PROBE_FILLERS", fillers.to_string())
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(output.status.success(), "{text}");
            let probe = format!("PROBE folder={expected} package={expected} content={expected}");
            assert!(text.contains(&probe), "fillers={fillers}: {text}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn duplicate_and_invalid_paths_still_rejected() {
        let dir = make_folder("invalid", 0);
        std::fs::write(dir.join("assets/bigmod/BadName.txt"), b"").unwrap();
        let err = Content::read(&dir, &manifest()).unwrap_err();
        assert!(err.contains("not a plain assets/ or data/ path") || err.contains("rename it"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn oversized_file_still_rejected() {
        let dir = make_folder("oversized", 0);
        let path = dir.join("assets/bigmod/big.bin");
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(MAX_FILE + 1).unwrap();
        let err = Content::read(&dir, &manifest()).unwrap_err();
        assert!(err.contains("is over"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn total_size_still_rejected() {
        // MAX_TOTAL is 512MiB; create files whose declared sizes exceed it by using sparse? set_len works.
        let dir = make_folder("total", 0);
        for i in 0..33 {
            let p = dir.join(format!("assets/bigmod/filler/{i}.bin"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            let f = std::fs::File::create(&p).unwrap();
            f.set_len(16 * 1024 * 1024).unwrap(); // 16MiB each, 33 files = 528MiB
        }
        let err = Content::read(&dir, &manifest()).unwrap_err();
        assert!(err.contains("content is over") || err.contains("is over"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    #[ignore = "daily"]
    fn perf_scan_100k_files() {
        let dir = make_folder("perf-100k", 100_000);
        let start = std::time::Instant::now();
        let content = Content::read(&dir, &manifest()).unwrap();
        let elapsed = start.elapsed();
        eprintln!("scanned {} files in {:?}", content.files.len(), elapsed);
        assert!(content.files.len() >= 100_001);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod waterlogged_tests;

#[cfg(test)]
mod context_shape_tests {
    use super::*;
    #[test]
    fn context_shape_selectors_and_tables_are_validated() {
        for selector in ["item", "player", "living", "other"] {
            for channel in ["outline_context_shapes", "collision_context_shapes"] {
                let text = format!(
                    r#"{{"template":"minecraft:stone","{channel}":{{"{selector}":{{"default":[]}}}}}}"#
                );
                let _: BlockFile = serde_json::from_str(&text).unwrap();
            }
        }
        for selector in ["none", "Item", "minecraft:item", "entity"] {
            let text = format!(
                r#"{{"template":"minecraft:stone","collision_context_shapes":{{"{selector}":{{"default":[]}}}}}}"#
            );
            assert!(serde_json::from_str::<BlockFile>(&text).is_err());
        }
        let mut block = Block {
            template: "minecraft:stone".into(),
            ..Default::default()
        };
        let bad = BlockShapes(StateValues {
            property: String::new(),
            properties: vec![],
            values: BTreeMap::new(),
            default: Some(vec![[1., 0., 0., 0., 1., 1.]]),
        });
        block
            .outline_context_shapes
            .insert(ShapeEntityKind::Player, bad.clone());
        assert!(check_block(&block).is_err());
        block.outline_context_shapes.clear();
        block
            .collision_context_shapes
            .insert(ShapeEntityKind::Item, bad.clone());
        assert!(check_block(&block).is_err());
        block.collision_context_shapes.clear();
        block.interaction_shapes = Some(bad);
        assert!(check_block(&block).is_err());
    }

    #[test]
    fn block_file_parses_scaffolding_collision_flag() {
        let plain: BlockFile =
            serde_json::from_str(r#"{"template":"minecraft:iron_block"}"#).unwrap();
        assert!(!plain.scaffolding_collision);
        let scaffold: BlockFile = serde_json::from_str(
            r#"{"template":"minecraft:iron_block","scaffolding_collision":true}"#,
        )
        .unwrap();
        assert!(scaffold.scaffolding_collision);
    }

    #[test]
    fn block_file_use_block_description_prefix_defaults_true_and_requires_item() {
        let plain: BlockFile =
            serde_json::from_str(r#"{"template":"minecraft:iron_block"}"#).unwrap();
        assert!(plain.use_block_description_prefix);
        let own: BlockFile = serde_json::from_str(
            r#"{"template":"minecraft:iron_block","use_block_description_prefix":false}"#,
        )
        .unwrap();
        assert!(!own.use_block_description_prefix);
        let invalid = Block {
            id: "bridges:oak/log_bridge".into(),
            template: "minecraft:iron_block".into(),
            item: false,
            own_item_name: true,
            ..Default::default()
        };
        assert!(
            check_block(&invalid)
                .unwrap_err()
                .contains("no item to name")
        );
    }

    #[test]
    fn block_file_parses_and_validates_suspicious_stew_effects() {
        let plain: BlockFile = serde_json::from_str(r#"{"template":"minecraft:poppy"}"#).unwrap();
        assert!(plain.suspicious_stew_effects.is_empty());

        let flower: BlockFile = serde_json::from_str(
            r#"{"template":"minecraft:poppy","suspicious_stew_effects":[{"id":"minecraft:night_vision","duration":100},{"id":"glowing"}]}"#,
        )
        .unwrap();
        assert_eq!(
            flower.suspicious_stew_effects,
            vec![
                SuspiciousStewEffect {
                    id: "minecraft:night_vision".into(),
                    duration: 100,
                },
                SuspiciousStewEffect {
                    id: "glowing".into(),
                    duration: DEFAULT_SUSPICIOUS_STEW_DURATION,
                },
            ]
        );

        let mut block = Block {
            id: "test:bad_flower".into(),
            template: "minecraft:poppy".into(),
            suspicious_stew_effects: vec![SuspiciousStewEffect {
                id: "BAD:ID".into(),
                duration: 160,
            }],
            ..Default::default()
        };
        assert!(check_block(&block).is_err());

        block.suspicious_stew_effects = flower.suspicious_stew_effects;
        assert!(check_block(&block).is_ok());
        for duration in [0, -1] {
            block.suspicious_stew_effects[0].duration = duration;
            assert!(check_block(&block).unwrap_err().contains("duration"));
        }
    }
}

#[cfg(test)]
#[path = "fluid_wire_tests.rs"]
mod fluid_wire_tests;
