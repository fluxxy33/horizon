//! Production noise-chunk generation for one dimension of a world preset.
//!
//! `GeneratorData` holds seed-independent resources parsed once from a bundle
//! directory (see `GeneratorData::load`). `OverworldGenerator` binds a world seed
//! and is shared across threads; each thread owns a `GeneratorWorker`.
//! `generate_proto` runs vanilla's BIOMES and TERRAIN statuses (noise fill with
//! aquifers, material surface, carvers) and primes the post-terrain heightmaps.
//! `decorate` runs the FEATURES status for the center of a 3×3 neighborhood with
//! whatever feature algorithms are implemented; structures are not generated.
use super::{
    DecodeError,
    anchor::WorldGenerationContext,
    aquifer::{
        AquiferConfig, AquiferField, AquiferSamplers, DisabledAquifer, GlobalFluidPicker,
        NoiseBasedAquifer, RegistryAquiferBlockStates,
    },
    biome::BiomeId,
    biome_chunk::{BiomeChunk, BiomeRegionError, BlockBiomeChunk, bake_block_biomes},
    biome_chunks::BiomeChunks,
    biome_source::{BiomeSourceCatalog, ResolvedBiomeSource, regions::RegionLayout},
    biome_temperature::{BiomeTemperature, BiomeTemperatureSettings, Precipitation},
    carver::{CarverCatalog, WorldCarver, generate_carving_mask_seeded},
    carving::{CarvingBlocks, apply_carving_mask_shared},
    climate::{ClimateSampler, decode_parameter, quantize},
    decode_noise,
    density::DensityRegistry,
    generator_structures::Starts,
    material_condition::{
        CompiledSurfaceRule, MaterialConditionRegistry, MaterialConditions, MaterialDensitySources,
        MaterialRule, MaterialRuleError, MaterialRuleLibrary, MaterialSurfaceQueries,
    },
    material_extensions::{ExtensionBlocks, ExtensionNoises, MaterialExtensions},
    material_stage::{
        FusedTerrainInputs, SurfaceInputs, TopMaterialInputs, build_surface_shared,
        build_terrain_fused,
    },
    material_surface::{ClayBandBlocks, MaterialSurface, SurfaceGrid},
    overrides::{self, WorldgenOverrides},
    router::{NoiseRouter, RouterField, RouterSamplers},
    settings::NoiseSettings,
    spawn_finder::{SpawnTargetPoint, find_spawn_position},
    tags::TagDefinitions,
    terrain::{PreLightChunkStage, TerrainAquifer, TerrainBlockStates, TerrainChunk, fill_noise},
};
use crate::{
    heightmap::{HeightmapState, HeightmapType},
    registry::{BlockRegistry, BlockStateId},
};
use horizon_core::chunk_alias::LevelAlias;
use horizon_core::{
    biome::{BiomeZoom, obfuscate_seed},
    density::{DensitySampler, LatticeSamples, SamplerContext},
    fast_hash::FxHashMap,
    noise::{DensityVolume, Noise},
    position::{BlockPos, ChunkPos},
    random::{LegacyRandom, PositionalRandom, RandomSource, XoroshiroRandom},
};
use serde_json::Value;
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    sync::{Arc, Mutex, OnceLock, RwLock},
};

#[derive(Debug)]
pub enum GeneratorError {
    Io(io::Error),
    Decode(DecodeError),
    /// A resource is missing or inconsistent with the block registry.
    Resource(String),
    /// A world names a resource (its kind and id) that nothing loaded has.
    Missing(&'static str, String),
    /// A mod's or a data pack's dimension type whose build range is not usable.
    BuildRange(String),
    /// A generation stage failed; the chunk is incomplete.
    Stage(&'static str, String),
}
impl std::fmt::Display for GeneratorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Decode(e) => e.fmt(f),
            Self::Resource(e) => write!(f, "invalid generator resources: {e}"),
            Self::Missing(kind, id) => {
                write!(f, "invalid generator resources: missing {kind} {id}")?;
                if let Some(namespace) = added_namespace(id) {
                    write!(
                        f,
                        ": the mod or data pack that adds \"{namespace}\" is not installed, \
                         or its file was left out (see horizon-mod-content-warnings.txt)"
                    )?;
                }
                Ok(())
            }
            Self::BuildRange(id) => write!(
                f,
                "invalid generator resources: dimension type {id} has no valid min_y and height: \
                 update or fix the mod or data pack that adds it"
            ),
            Self::Stage(stage, e) => write!(f, "{stage} failed: {e}"),
        }
    }
}
impl std::error::Error for GeneratorError {}
impl GeneratorError {
    /// Whether what is missing or unusable is a mod's or a data pack's, not the game's.
    pub fn is_added_resource(&self) -> bool {
        match self {
            Self::Missing(_, id) => added_namespace(id).is_some(),
            Self::BuildRange(_) => true,
            _ => false,
        }
    }
}
/// The build range of a level stem's `type`. One that is gone with its mod, or
/// unusable, must not give the level another build height: its saved chunks would
/// be cut to it. A vanilla type that a pack breaks keeps vanilla's.
pub(super) fn checked_height(
    types: &BTreeMap<String, String>,
    ty: &Value,
) -> Result<overrides::LevelHeight, GeneratorError> {
    overrides::LevelHeight::of_level_type(ty, types).ok_or_else(|| match ty {
        Value::String(id) => {
            let id = horizon_core::identifier::parse_or_keep(id);
            if types.contains_key(&id) {
                GeneratorError::BuildRange(id)
            } else {
                GeneratorError::Missing("dimension type", id)
            }
        }
        Value::Object(_) => GeneratorError::BuildRange("(inline)".to_owned()),
        _ => GeneratorError::BuildRange(ty.to_string()),
    })
}
/// The namespace of `id` when it is not vanilla's (which an empty one is).
pub fn added_namespace(id: &str) -> Option<&str> {
    let (namespace, _) = id.split_once(':')?;
    (!matches!(namespace, "" | "minecraft")).then_some(namespace)
}
impl From<io::Error> for GeneratorError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<DecodeError> for GeneratorError {
    fn from(e: DecodeError) -> Self {
        Self::Decode(e)
    }
}
impl From<serde_json::Error> for GeneratorError {
    fn from(e: serde_json::Error) -> Self {
        Self::Decode(e.into())
    }
}
fn stage<E: std::fmt::Display>(name: &'static str) -> impl FnOnce(E) -> GeneratorError {
    move |e| GeneratorError::Stage(name, e.to_string())
}
fn resource(message: impl Into<String>) -> GeneratorError {
    GeneratorError::Resource(message.into())
}

/// Heightmap-relevant block behavior, one entry per registry state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GenBlockState {
    pub air: bool,
    pub air_block: bool,
    pub fluid: bool,
    pub motion: bool,
    pub no_leaves: bool,
}
impl HeightmapState for GenBlockState {
    fn is_air(self) -> bool {
        self.air
    }
    fn is_air_block(self) -> bool {
        self.air_block
    }
    fn has_fluid(self) -> bool {
        self.fluid
    }
    fn blocks_motion_in_heightmap(self) -> bool {
        self.motion
    }
    fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
        self.no_leaves
    }
}
/// Shared, cheaply cloned state table bound into every generated chunk.
#[derive(Clone, Debug)]
pub struct GenBlockStates(Arc<[GenBlockState]>);
impl GenBlockStates {
    pub fn get(&self, id: BlockStateId) -> GenBlockState {
        self.0.get(id.0 as usize).copied().unwrap_or_default()
    }
}
impl TerrainBlockStates for GenBlockStates {
    type State = GenBlockState;
    fn heightmap_state(&self, id: BlockStateId) -> GenBlockState {
        self.get(id)
    }
}

/// The seed-independent resources, at the path the internals list names.
pub mod data;
pub use data::GeneratorData;
#[cfg(test)]
use data::{RING_CACHE_LIMIT, build_tags};
mod noise_settings;
use noise_settings::DecodedNoiseSettings;
/// Convert a data-generator `biome_parameters` report into the quantized
/// preset table format, using vanilla's float `quantizeCoord`.
pub(crate) fn quantize_parameter_report(json: &str) -> Result<String, GeneratorError> {
    let report: Value = serde_json::from_str(json)?;
    let float = |v: &Value| -> Result<i64, GeneratorError> {
        let text = v.to_string();
        text.parse::<f32>()
            .map(quantize)
            .map_err(|_| resource("biome parameter value"))
    };
    let mut entries = Vec::new();
    for entry in report["biomes"]
        .as_array()
        .ok_or_else(|| resource("biome parameter report"))?
    {
        let parameters = &entry["parameters"];
        let mut coordinates = Vec::new();
        for key in [
            "temperature",
            "humidity",
            "continentalness",
            "erosion",
            "depth",
            "weirdness",
        ] {
            let value = &parameters[key];
            coordinates.push(match value.as_array() {
                Some(range) if range.len() == 2 => {
                    serde_json::json!([float(&range[0])?, float(&range[1])?])
                }
                None if value.is_number() => {
                    let v = float(value)?;
                    serde_json::json!([v, v])
                }
                _ => return Err(resource("biome parameter interval")),
            });
        }
        entries.push(serde_json::json!({
            "coordinates": coordinates,
            "offset": float(&parameters["offset"])?,
            "biome": entry["biome"],
        }));
    }
    Ok(Value::Array(entries).to_string())
}
/// `load` on a thread of its own ("Worldgen loader").
fn loading<T: Send + 'static>(
    load: impl FnOnce() -> T + Send + 'static,
) -> io::Result<std::thread::JoinHandle<T>> {
    std::thread::Builder::new()
        .name("Worldgen loader".into())
        .spawn(load)
}
/// A loading thread's result; its panic goes on in this thread.
fn joined<T>(thread: std::thread::JoinHandle<T>) -> T {
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// A generated chunk with its quart biomes. Blocks and heightmaps live in
/// `terrain`; after `generate_proto` it is at the TERRAIN status with the
/// WORLD_SURFACE(_WG), OCEAN_FLOOR(_WG) and MOTION_BLOCKING(_NO_LEAVES)
/// heightmaps primed. Fluid positions scheduled for postprocessing are kept in
/// `terrain.postprocessing()`.
pub struct ProtoChunk {
    pub terrain: TerrainChunk<'static, GenBlockStates>,
    biomes: Arc<BiomeChunk<BiomeId>>,
    baked_biomes: Arc<BlockBiomeChunk<BiomeId>>,
    data: Arc<GeneratorData>,
    decorated: bool,
    /// Block-entity data placed by structures and template features, in
    /// placement order (positions are absolute block coordinates).
    pub block_entities: Vec<([i32; 3], horizon_core::nbt::Compound)>,
    /// Structure starts referencing this chunk (STRUCTURE_REFERENCES).
    pub(super) structure_starts: Vec<Arc<super::structure::start::StructureStart>>,
    /// The starts made in this chunk (STRUCTURE_STARTS), also those none of
    /// whose pieces reach it (a giant ruined portal next door).
    own_starts: Starts,
    /// Starts across an aliased edge that reach this chunk ([`Self::add_across_references`]).
    across_references: Vec<Arc<super::structure::start::StructureStart>>,
    /// Entities placed by structures (`ProtoChunk.addEntity`), as NBT with
    /// absolute `Pos`.
    pub entities: Vec<horizon_core::nbt::Compound>,
    /// Unmodelled root keys retained from a saved proto chunk.
    pub saved_root: horizon_core::nbt::Compound,
    full: bool,
}
impl ProtoChunk {
    /// Its own heap bytes by part (`horizon-ctl memory`): packed blocks,
    /// section palettes and lists, heightmaps, other terrain data, biomes,
    /// and the box with its structure lists (the starts it shares not counted).
    pub fn heap_bytes(&self) -> [usize; 6] {
        let [storage, lists, heightmaps, other] = self.terrain.heap_bytes();
        [
            storage,
            lists,
            heightmaps,
            other,
            self.biomes.heap_bytes() + self.baked_biomes.heap_bytes(),
            std::mem::size_of::<Self>()
                + self.block_entities.capacity()
                    * std::mem::size_of::<([i32; 3], horizon_core::nbt::Compound)>()
                + self.structure_starts.capacity() * std::mem::size_of::<usize>()
                + self.entities.capacity() * std::mem::size_of::<horizon_core::nbt::Compound>(),
        ]
    }
    pub fn position(&self) -> ChunkPos {
        self.terrain.position()
    }
    pub fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        self.terrain.block(x, y, z)
    }
    /// Move this chunk `[dx, dz]` chunks with everything it holds at absolute positions (ticks,
    /// block entity data, entities): a stored chunk stands in for an alias of itself while a
    /// region across an aliased edge decorates, then moves back.
    pub fn shift_chunks(&mut self, [dx, dz]: [i32; 2]) {
        if dx == 0 && dz == 0 {
            return;
        }
        self.terrain.shift_chunks([dx, dz]);
        Arc::make_mut(&mut self.biomes).shift_chunks([dx, dz]);
        let (bx, bz) = (dx * 16, dz * 16);
        for (pos, _) in &mut self.block_entities {
            pos[0] += bx;
            pos[2] += bz;
        }
        for entity in &mut self.entities {
            if let Some(horizon_core::nbt::Tag::List(pos)) = entity.get_mut(&"Pos".into()) {
                for (i, by) in [(0, bx), (2, bz)] {
                    if let Some(horizon_core::nbt::Tag::Double(bits)) = pos.get_mut(i) {
                        *bits = (f64::from_bits(*bits) + f64::from(by)).to_bits();
                    }
                }
            }
            // A hanging entity's attachment moves with it (`block_pos`, or the old `TileX`/`TileZ`).
            if let Some(horizon_core::nbt::Tag::IntArray(at)) = entity.get_mut(&"block_pos".into())
                && at.len() == 3
            {
                at[0] += bx;
                at[2] += bz;
            }
            for (key, by) in [("TileX", bx), ("TileZ", bz)] {
                if let Some(horizon_core::nbt::Tag::Int(at)) = entity.get_mut(&key.into()) {
                    *at += by;
                }
            }
        }
    }
    /// Lay `shaper`'s runs over this chunk (`chunk_shaper::chunk_shaper_for`), as its last
    /// generation step: each block of a run is set to its block's default state, the parts
    /// outside the chunk or its height are left out, and a block the registry doesn't know is
    /// skipped. The block entity data of a block a run covers goes, even where a later run
    /// puts the same block back.
    pub fn shape(&mut self, shaper: &dyn horizon_core::chunk_shape::ChunkShaper) {
        let pos = self.position();
        let data = Arc::clone(&self.data);
        let (x0, z0) = (pos.x * 16, pos.z * 16);
        let (min_y, max_y) = (
            self.terrain.min_y(),
            self.terrain.min_y() + self.terrain.height(),
        );
        // The block entity data positions a run covers.
        let mut covered = vec![false; self.block_entities.len()];
        let entities = &self.block_entities;
        let terrain = &mut self.terrain;
        shaper.shape(pos.x, pos.z, &mut |run| {
            if !(x0..x0 + 16).contains(&run.x) || !(z0..z0 + 16).contains(&run.z) {
                return;
            }
            let Some(state) = data.registry.default_state(run.block) else {
                return;
            };
            let top = (i64::from(run.y) + i64::from(run.height)).min(i64::from(max_y)) as i32;
            let bottom = run.y.max(min_y);
            for y in bottom..top {
                let _ = terrain.set_block_worldgen(run.x, y, run.z, state);
            }
            for (covered, (p, _)) in covered.iter_mut().zip(entities) {
                *covered |= p[0] == run.x && p[2] == run.z && (bottom..top).contains(&p[1]);
            }
        });
        let mut covered = covered.into_iter();
        self.block_entities
            .retain(|_| !covered.next().unwrap_or(false));
    }
    pub fn block_name(&self, x: i32, y: i32, z: i32) -> &str {
        &self
            .data
            .registry
            .state(self.block(x, y, z))
            .expect("registered state")
            .name
    }
    /// Stored quart biome (4×4×4 cell) containing this block, without the
    /// client's biome zoom. X/Z wrap to this chunk; Y clamps to its range.
    pub fn biome_id_at(&self, x: i32, y: i32, z: i32) -> BiomeId {
        *self.biomes.noise_biome([x >> 2, y >> 2, z >> 2])
    }
    pub fn biome_at(&self, x: i32, y: i32, z: i32) -> &str {
        self.data.biome_name(self.biome_id_at(x, y, z))
    }
    pub fn biomes(&self) -> &BiomeChunk<BiomeId> {
        &self.biomes
    }
    pub fn noise_biome_sections(&self) -> impl Iterator<Item = &[BiomeId; 64]> {
        (0..).map_while(|index| self.biomes.section(index))
    }
    pub fn replace_noise_biomes(&mut self, sections: Vec<[BiomeId; 64]>) {
        let mut replacement = BiomeChunk::new(
            self.position(),
            self.biomes.quart_range().0 * 4,
            self.terrain.height(),
            BiomeId(0),
        )
        .expect("existing biome bounds");
        for (index, values) in sections.into_iter().enumerate() {
            replacement.set_section(index, values);
        }
        self.biomes = Arc::new(replacement);
    }
    pub fn baked_biomes(&self) -> &BlockBiomeChunk<BiomeId> {
        &self.baked_biomes
    }
    pub fn data(&self) -> &Arc<GeneratorData> {
        &self.data
    }
    /// Structure starts referencing this chunk: (structure id, start chunk,
    /// inclusive bounding box min/max).
    pub fn structures(&self) -> Vec<(&str, ChunkPos, [i32; 3], [i32; 3])> {
        self.structure_starts
            .iter()
            .chain(&self.across_references)
            .map(|s| {
                (
                    s.name.as_str(),
                    s.chunk,
                    s.bounding_box.min,
                    s.bounding_box.max,
                )
            })
            .collect()
    }
    pub fn is_decorated(&self) -> bool {
        self.decorated
    }
    /// The structure starts this chunk holds itself (`structures.starts`).
    pub fn own_starts(&self) -> Vec<Arc<super::structure::start::StructureStart>> {
        self.own_starts.to_vec()
    }
    /// Also restores a saved proto chunk that was decorated before it was saved.
    pub fn set_decorated(&mut self) {
        self.decorated = true;
    }
    /// Undoes [`Self::set_decorated`] after a structures-only pass, so the full decoration still
    /// runs (the pass for the starts across an aliased edge).
    pub fn clear_decorated(&mut self) {
        self.decorated = false;
    }
    /// Keeps a reference to each of `starts`, which reach this chunk from across an aliased
    /// edge. Decoration and terrain don't read these: the structures-only pass places them.
    pub fn add_across_references(
        &mut self,
        starts: Vec<Arc<super::structure::start::StructureStart>>,
    ) {
        for start in starts {
            let known = self.structure_starts.iter().chain(&self.across_references);
            if !known
                .into_iter()
                .any(|s| s.name == start.name && s.chunk == start.chunk)
            {
                self.across_references.push(start);
            }
        }
    }
    /// Puts `starts` in place of the starts referencing this chunk, returning the old ones.
    pub fn replace_structure_starts(
        &mut self,
        starts: Vec<Arc<super::structure::start::StructureStart>>,
    ) -> Vec<Arc<super::structure::start::StructureStart>> {
        std::mem::replace(&mut self.structure_starts, starts)
    }
    /// Whether this stands for a full chunk in a decoration region ([`Self::set_full`]).
    pub fn is_full(&self) -> bool {
        self.full
    }
    /// Marks this as a full chunk standing in a decoration region (`ImposterProtoChunk`
    /// with `allowWrites` false): ordinary feature writes leave it as it is.
    pub fn set_full(&mut self) {
        self.full = true;
    }
    /// Highest non-air block + 1 in the column (WORLD_SURFACE).
    pub fn surface_height(&self, x: i32, z: i32) -> i32 {
        self.terrain
            .heightmap(HeightmapType::WorldSurface)
            .and_then(|map| map.first_available(x & 15, z & 15).ok())
            .unwrap_or(self.terrain.min_y())
    }
}

/// Per-noise-settings values resolved from the dimension's generator JSON.
struct Settings {
    noise_min_y: i32,
    noise_height: i32,
    /// The dimension type's build range (LevelHeightAccessor): proto chunks,
    /// their heightmaps and the decoration region span it, while the noise
    /// only fills `noise_min_y..noise_min_y + noise_height`.
    level_min_y: i32,
    level_height: i32,
    sea_level: i32,
    default_block: BlockStateId,
    default_fluid: BlockStateId,
    legacy: bool,
    /// `NoiseGeneratorSettings.disableMobGeneration`: whether the generator
    /// spawns the creature packs it would otherwise add to every chunk it
    /// builds (`spawnOriginalMobs`). The End's preset is the only shipped one
    /// that turns it on.
    disable_mob_generation: bool,
}

/// What a [`Pipeline`] and its siblings share: the level's seeded samplers, rules and data, which
/// never change once the level is built, and the caches of what those compute (a chunk's biomes,
/// the density lattice and the carver origins' biomes depend on the seed and the position alone).
struct PipelineCore<R: RandomSource> {
    data: Arc<GeneratorData>,
    seed: i64,
    /// The level's dimension id (`minecraft:overworld`), threaded into decoration.
    dimension: Option<String>,
    settings: Settings,
    root: R::Positional,
    router: RouterSamplers,
    climate: ClimateSampler,
    aquifer: Option<[Arc<dyn DensitySampler>; 6]>,
    rule: MaterialRule,
    preliminary: Arc<dyn DensitySampler>,
    source: ResolvedBiomeSource,
    surface: MaterialSurface<R::Positional>,
    noises: BTreeMap<String, Arc<dyn Noise>>,
    extensions: MaterialExtensions<R::Positional>,
    /// The level's coordinate map (`coordinate_map::coordinate_map_for`), for what reads chunks, not columns.
    coordinate_map: Option<Arc<dyn horizon_core::density::CoordinateMap>>,
    picker: GlobalFluidPicker,
    zoom: BiomeZoom,
    biome_cache: BiomeCache,
    /// The terrain density's cell lattice each biome chunk's climate volume
    /// sampled, for the noise fill of this chunk and its -X/-Z neighbours.
    lattice_cache: LatticeCache,
    /// Preliminary surface levels the aquifers of neighbouring chunks share.
    surface_levels: Arc<super::aquifer::SurfaceLevels>,
    biome_work: ChunkWork,
    carver_cache: CarverCache,
    pub(super) decoration: Option<Arc<super::generator_decoration::Decoration>>,
    /// The structure pieces alone, for the chunks a mod owns that run structures but no features
    /// while the level's decoration is vanilla's whole.
    pub(super) decoration_pieces: Option<Arc<super::generator_decoration::Decoration>>,
    /// The noise settings' `spawn_target` points.
    spawn_target: Vec<SpawnTargetPoint>,
    /// Optional server salt mixed into placed-feature decoration seeding (`0` = vanilla).
    feature_seed_salt: std::sync::atomic::AtomicI64,
    /// The noise settings' `debug_functions`: label and sampler.
    debug_density: Vec<(String, Arc<dyn DensitySampler>)>,
    spawn_position: std::sync::OnceLock<[i32; 2]>,
    /// A superflat world: its layers stand where the noise terrain would.
    flat: Option<FlatLayers>,
    /// A mod's chunk generator: its terrain stands where the noise would.
    mod_terrain: Option<mod_terrain::ModTerrain>,
    /// What the level was built from, so the same level can be built again under another seed
    /// ([`OverworldGenerator::reseeded`]). Unset for a flat or a mod's terrain.
    recipe: std::sync::OnceLock<Arc<Recipe>>,
}
/// The seed-bound pipeline for one random-source kind.
///
/// The level (`core`) is shared by [`Pipeline::sibling`]s: they are separate generators over the
/// same level, as if each were built from scratch, but hold the samplers, tables and caches once.
/// What stays a pipeline's own is what generation changes in ways a neighbour must not see: its
/// structure starts (their pieces carry one-shot placement flags) and its manual structure
/// definitions. The old world it blends with is given once, before it has siblings.
struct Pipeline<R: RandomSource> {
    core: Arc<PipelineCore<R>>,
    pub(super) structures: Option<super::generator_structures::StructureState>,
    /// Definitions for explicit placement when automatic structure starts are off.
    manual_structures: std::sync::OnceLock<Option<super::generator_structures::StructureState>>,
    /// The chunks an older version generated, which new chunks blend with.
    old_world: std::sync::OnceLock<Arc<dyn super::blending::OldWorld>>,
}
impl<R: RandomSource> std::ops::Deref for Pipeline<R> {
    type Target = PipelineCore<R>;
    fn deref(&self) -> &PipelineCore<R> {
        &self.core
    }
}
/// Changing the level is for building it: once a sibling holds it the level is fixed.
impl<R: RandomSource> std::ops::DerefMut for Pipeline<R> {
    fn deref_mut(&mut self) -> &mut PipelineCore<R> {
        Arc::get_mut(&mut self.core).expect("a pipeline is only changed before it has siblings")
    }
}
/// The inputs of [`OverworldGenerator::from_stem`] other than the data and the seed.
struct Recipe {
    stem: Value,
    with_structures: bool,
    regions: Option<Arc<RegionLayout>>,
    coordinate_map: Option<Arc<dyn horizon_core::density::CoordinateMap>>,
    /// The level's dimension, so a reseeded generator asks for its chunk shaper again
    /// (`chunk_shaper::chunk_shaper_for`) under the new seed.
    dimension: Option<String>,
}
/// Carver origins whose biome is kept.
const CARVER_CACHE_LIMIT: usize = 65536;
/// What a generator's shared caches hold ([`OverworldGenerator::cache_census`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct CacheCensus {
    /// Chunks in the biome cache, and their bytes.
    pub biome_chunks: usize,
    pub biome_bytes: usize,
    /// Carver origins whose biome is cached.
    pub carver_entries: usize,
    /// Chunks in the structure start cache, and how many of them hold starts.
    pub start_chunks: usize,
    pub start_lists: usize,
}
/// One shard on a cache line of its own so adjacent shards do not false-share
/// a 64-byte line when workers lock distinct neighbourhoods concurrently.
#[repr(align(64))]
pub(super) struct CachePadded<T>(pub(super) T);

impl<T: Default> Default for CachePadded<T> {
    fn default() -> Self {
        Self(T::default())
    }
}

impl<T> std::ops::Deref for CachePadded<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

/// Coordinates only equal missing neighbour keys. Weak entries retain no
/// computed values across eviction or explicit invalidation. Only one work
/// lock may be held at a time; finish shared prerequisites before acquiring it.
/// Sharded by key: every worker asks for the locks of the same neighbourhoods.
pub(super) struct ChunkWork(
    Box<[CachePadded<Mutex<FxHashMap<(i32, i32), std::sync::Weak<Mutex<()>>>>>]>,
);
const WORK_SHARDS: usize = 64;
/// The shard of `key` among `shards` (a power of two).
pub(super) fn shard_of(key: (i32, i32), shards: usize) -> usize {
    let hash = (key.0 as u32).wrapping_mul(0x9E37_79B9) ^ (key.1 as u32).wrapping_mul(0x85EB_CA6B);
    (hash >> (32 - shards.trailing_zeros())) as usize
}
impl ChunkWork {
    pub(super) fn new() -> Self {
        Self((0..WORK_SHARDS).map(|_| CachePadded::default()).collect())
    }
    pub(super) fn at(&self, key: (i32, i32)) -> Arc<Mutex<()>> {
        let mut work = self.0[shard_of(key, WORK_SHARDS)].lock().unwrap();
        if let Some(lock) = work.get(&key).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        if work.len() >= 4096 / WORK_SHARDS {
            // Keep every active builder/waiter on its original lock, including
            // when the result cache was cleared while it was in flight.
            work.retain(|_, lock| lock.strong_count() > 0);
        }
        let lock = Arc::new(Mutex::new(()));
        work.insert(key, Arc::downgrade(&lock));
        lock
    }
}

const CACHE_SHARDS: usize = 64;
/// ~33 KB a chunk in To The Max; misses only resample.
const LATTICE_CACHE_LIMIT: usize = 1024;

struct BiomeCache(Box<[CachePadded<RwLock<BiomeChunks>>]>);
impl BiomeCache {
    fn new() -> Self {
        let per = (super::biome_chunks::CACHE_LIMIT / CACHE_SHARDS).max(2);
        Self(
            (0..CACHE_SHARDS)
                .map(|_| CachePadded(RwLock::new(BiomeChunks::with_limit(per))))
                .collect(),
        )
    }
    fn get(&self, key: &(i32, i32)) -> Option<Arc<BiomeChunk<BiomeId>>> {
        let shard = &self.0[shard_of(*key, CACHE_SHARDS)];
        {
            let read = shard.read().unwrap();
            if let Some(chunk) = read.get_now(key) {
                return Some(chunk.clone());
            }
            if !read.has_old(key) {
                return None;
            }
        }
        shard.write().unwrap().get(key).cloned()
    }
    fn insert(&self, key: (i32, i32), chunk: Arc<BiomeChunk<BiomeId>>) {
        self.0[shard_of(key, CACHE_SHARDS)]
            .write()
            .unwrap()
            .insert(key, chunk);
    }
    fn clear(&self) {
        let mut dropped = Vec::with_capacity(CACHE_SHARDS);
        for shard in &self.0 {
            let mut guard = shard.write().unwrap();
            let old = std::mem::replace(
                &mut *guard,
                BiomeChunks::with_limit((super::biome_chunks::CACHE_LIMIT / CACHE_SHARDS).max(2)),
            );
            dropped.push(old);
        }
        drop(dropped);
    }
    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.iter().map(|shard| shard.read().unwrap().len()).sum()
    }
    fn census(&self) -> (usize, usize) {
        let mut chunks = 0;
        let mut bytes = 0;
        for shard in &self.0 {
            let guard = shard.read().unwrap();
            chunks += guard.len();
            bytes += guard
                .values()
                .map(|b| std::mem::size_of::<BiomeChunk<BiomeId>>() + b.heap_bytes())
                .sum::<usize>()
                + guard.capacity() * std::mem::size_of::<((i32, i32), usize)>();
        }
        (chunks, bytes)
    }
}

type LatticeCache = PositionCache<Arc<Vec<LatticeSamples>>, LATTICE_CACHE_LIMIT>;
type CarverCache = PositionCache<BiomeId, CARVER_CACHE_LIMIT>;

struct PositionCache<V, const LIMIT: usize>(Box<[CachePadded<RwLock<FxHashMap<(i32, i32), V>>>]>);
impl<V: Clone, const LIMIT: usize> PositionCache<V, LIMIT> {
    fn new() -> Self {
        Self((0..CACHE_SHARDS).map(|_| CachePadded::default()).collect())
    }
    fn get(&self, key: &(i32, i32)) -> Option<V> {
        self.0[shard_of(*key, CACHE_SHARDS)]
            .read()
            .unwrap()
            .get(key)
            .cloned()
    }
    fn insert(&self, key: (i32, i32), value: V) {
        let mut shard = self.0[shard_of(key, CACHE_SHARDS)].write().unwrap();
        let evicted =
            (shard.len() >= (LIMIT / CACHE_SHARDS).max(1)).then(|| std::mem::take(&mut *shard));
        let replaced = shard.insert(key, value);
        drop(shard);
        drop((evicted, replaced));
    }
    fn clear(&self) {
        let mut dropped = Vec::with_capacity(CACHE_SHARDS);
        for shard in &self.0 {
            let old = std::mem::take(&mut *shard.write().unwrap());
            dropped.push(old);
        }
        drop(dropped);
    }
    fn len(&self) -> usize {
        self.0.iter().map(|shard| shard.read().unwrap().len()).sum()
    }
}

/// Zero-copy 3x3 chunk biome neighborhood backed directly by shared `Arc<BiomeChunk>`.
pub(super) struct SurfaceBiomeRegion {
    center: ChunkPos,
    chunks: [Arc<BiomeChunk<BiomeId>>; 9],
    zoom: BiomeZoom,
}
impl SurfaceBiomeRegion {
    pub(super) fn new(
        center: ChunkPos,
        chunks: [Arc<BiomeChunk<BiomeId>>; 9],
        zoom: BiomeZoom,
    ) -> Result<Self, BiomeRegionError> {
        let min_y = chunks[4].min_y();
        let height = chunks[4].height();
        for (i, chunk) in chunks.iter().enumerate() {
            let expected = ChunkPos::new(
                center.x.wrapping_add((i % 3) as i32 - 1),
                center.z.wrapping_add((i / 3) as i32 - 1),
            );
            if chunk.position() != expected || chunk.min_y() != min_y || chunk.height() != height {
                return Err(BiomeRegionError::InvalidChunks);
            }
        }
        Ok(Self {
            center,
            chunks,
            zoom,
        })
    }
    #[inline]
    pub(super) fn chunk(&self, pos: ChunkPos) -> Option<&BiomeChunk<BiomeId>> {
        let dx = pos.x.wrapping_sub(self.center.x).wrapping_add(1) as u32;
        let dz = pos.z.wrapping_sub(self.center.z).wrapping_add(1) as u32;
        if dx >= 3 || dz >= 3 {
            return None;
        }
        let chunk = &self.chunks[(dz * 3 + dx) as usize];
        (chunk.position() == pos).then_some(chunk.as_ref())
    }
    #[inline]
    pub(super) fn noise_biome(&self, quart: [i32; 3]) -> Option<BiomeId> {
        let chunk = self.chunk(ChunkPos::new(quart[0] >> 2, quart[2] >> 2))?;
        Some(*chunk.noise_biome(quart))
    }
    #[inline]
    pub(super) fn biome(&self, pos: BlockPos) -> Option<BiomeId> {
        self.noise_biome(self.zoom.quart_at_block(pos))
    }
    #[inline]
    pub(super) fn zoom(&self) -> BiomeZoom {
        self.zoom
    }
}

/// `NoiseGeneratorSettings`' `default_block` and `default_fluid`: a block state
/// in 26.3's form, the id alone or `{"id", "properties"}`.
fn state(
    codec: &crate::registry::BlockStateJsonCodec<'_>,
    raw: &Value,
) -> Result<BlockStateId, GeneratorError> {
    codec
        .decode(&raw.to_string(), false)
        .map_err(|e| resource(format!("block state {raw}: {e}")))
}

impl<R: RandomSource + 'static> Pipeline<R>
where
    R::Positional: Clone + Send + Sync,
{
    fn new(
        data: Arc<GeneratorData>,
        seed: i64,
        random: R,
        generator: &Value,
        settings_json: &Value,
        with_structures: bool,
        level: Option<(i32, i32)>,
        regions: Option<&RegionLayout>,
    ) -> Result<Self, GeneratorError> {
        Self::new_mapped(
            data,
            seed,
            random,
            generator,
            settings_json,
            with_structures,
            level,
            regions,
            None,
        )
    }
    /// [`Self::new`] for a level whose noises read at `coordinate_map`'s columns.
    fn new_mapped(
        data: Arc<GeneratorData>,
        seed: i64,
        mut random: R,
        generator: &Value,
        settings_json: &Value,
        with_structures: bool,
        level: Option<(i32, i32)>,
        regions: Option<&RegionLayout>,
        coordinate_map: Option<std::sync::Arc<dyn horizon_core::density::CoordinateMap>>,
    ) -> Result<Self, GeneratorError> {
        let registry = data.registry;
        let root = random.fork_positional();
        let DecodedNoiseSettings {
            settings,
            router,
            debug_density,
            aquifer,
            rule,
            spawn_target,
        } =
            data.decode_noise_settings_mapped(settings_json, seed, level, coordinate_map.clone())?;
        let preliminary = router.get(RouterField::ChunkSurfaceLevel).clone();
        let mut source_json = generator["biome_source"].to_string();
        let definition = data.source_catalog.decode(&source_json)?;
        let source = definition
            .resolve(&data.presets, seed)
            .map_err(|e| resource(format!("biome source: {e}")))?;
        // Only the multi-noise presets (Overworld, Nether) take regions, not inline point lists.
        let source = if definition.uses_regions() {
            source
                .with_regions(regions, &root)
                .map_err(|e| resource(format!("biome regions: {e}")))?
        } else {
            source
        };
        // Regions add biomes, so their decoration is cached apart from the bare preset's.
        if let ResolvedBiomeSource::Regions(layered) = &source {
            for biome in layered.biomes() {
                source_json.push(' ');
                source_json.push_str(biome);
            }
        }
        let climate = router.climate_sampler();
        let mut noises = BTreeMap::new();
        for (name, json) in &data.noises {
            let noise: Arc<dyn Noise> = Arc::new(
                decode_noise(json)?
                    .create(&mut root.from_hash_of(name))
                    .map_err(DecodeError::from)?,
            );
            noises.insert(name.clone(), noise);
        }
        let noise = |name: &str| -> Result<Arc<dyn Noise>, GeneratorError> {
            noises
                .get(name)
                .cloned()
                .ok_or_else(|| resource(format!("missing noise {name}")))
        };
        // The surface's noises read block columns as they are, so a coordinate map wraps them
        // whole; the extensions scale theirs first and map the column themselves.
        let mapped = |noise: Arc<dyn Noise>| -> Arc<dyn Noise> {
            match &coordinate_map {
                Some(map) => Arc::new(super::mapped_noise::MappedNoise::new(noise, map.clone())),
                None => noise,
            }
        };
        let surface = MaterialSurface::new(
            root.clone(),
            ClayBandBlocks::from_registry(registry).ok_or_else(|| resource("clay bands"))?,
            mapped(noise("minecraft:clay_bands_offset")?),
            mapped(noise("minecraft:surface")?),
            mapped(noise("minecraft:surface_secondary")?),
        );
        let default = |name: &str| {
            registry
                .default_state(name)
                .ok_or_else(|| resource(format!("missing block {name}")))
        };
        let extensions = MaterialExtensions::new(
            root.clone(),
            ExtensionBlocks {
                default: settings.default_block,
                water: default("minecraft:water")?,
                packed_ice: default("minecraft:packed_ice")?,
                snow: default("minecraft:snow_block")?,
            },
            ExtensionNoises {
                badlands_surface: noise("minecraft:badlands_surface")?,
                badlands_pillar: noise("minecraft:badlands_pillar")?,
                badlands_roof: noise("minecraft:badlands_pillar_roof")?,
                iceberg_surface: noise("minecraft:iceberg_surface")?,
                iceberg_pillar: noise("minecraft:iceberg_pillar")?,
                iceberg_roof: noise("minecraft:iceberg_pillar_roof")?,
            },
            settings.sea_level,
        )
        .with_coordinate_map(coordinate_map.clone());
        // Surface rules' `noise_threshold` conditions read these at block columns too.
        let noises: BTreeMap<String, Arc<dyn Noise>> = noises
            .into_iter()
            .map(|(name, noise)| (name, mapped(noise)))
            .collect();
        let picker = GlobalFluidPicker::new(
            settings.sea_level,
            settings.default_fluid,
            default("minecraft:lava")?,
            default("minecraft:air")?,
        );
        let core = PipelineCore {
            coordinate_map,
            zoom: BiomeZoom::new(obfuscate_seed(seed)),
            data,
            seed,
            settings,
            root,
            router,
            climate,
            aquifer,
            rule,
            preliminary,
            source,
            surface,
            noises,
            extensions,
            picker,
            biome_cache: BiomeCache::new(),
            lattice_cache: LatticeCache::new(),
            surface_levels: Default::default(),
            biome_work: ChunkWork::new(),
            carver_cache: CarverCache::new(),
            decoration: None,
            decoration_pieces: None,
            spawn_target,
            feature_seed_salt: std::sync::atomic::AtomicI64::new(0),
            debug_density,
            spawn_position: std::sync::OnceLock::new(),
            flat: None,
            mod_terrain: None,
            recipe: std::sync::OnceLock::new(),
            dimension: None,
        };
        let mut pipeline = Self {
            core: Arc::new(core),
            structures: None,
            manual_structures: std::sync::OnceLock::new(),
            old_world: std::sync::OnceLock::new(),
        };
        pipeline.decoration = pipeline
            .data
            .decoration_for(&source_json, &pipeline.source)?;
        if with_structures {
            let possible = pipeline
                .source
                .possible_biomes()
                .into_iter()
                .filter_map(|name| pipeline.data.biome_id(name))
                .collect();
            // The ring searches read the level's biomes, which a coordinate map moves: a mapped
            // level keeps its own rings, not the ones shared by seed and generator.
            let rings = if pipeline.coordinate_map.is_some() {
                Arc::new(std::sync::OnceLock::new())
            } else {
                pipeline.data.rings_for(seed, generator)
            };
            pipeline.structures =
                super::generator_structures::StructureState::new(&pipeline.data, &possible, rings)?;
            if let Some(state) = pipeline.structures.as_mut() {
                state.fixed_biome = generator["biome_source"]["type"] == "minecraft:fixed";
            }
            // ChunkGenerator.createState reads getOrigin: a noise generator
            // answers the chunk of its NoiseSpawnFinder position, others
            // chunk 0 0. Only a dimension-origin structure set reads it.
            if pipeline
                .structures
                .as_ref()
                .is_some_and(|state| state.needs_dimension_origin())
                && let Ok([x, z]) = pipeline.spawn_column()
            {
                let origin = ChunkPos::new(x >> 4, z >> 4);
                if let Some(state) = pipeline.structures.as_mut() {
                    state.set_dimension_origin(origin);
                }
            }
        }
        Ok(pipeline)
    }
    fn with_structure_candidates(
        mut self,
        level: Option<&str>,
        generator: &Value,
    ) -> Result<Self, GeneratorError> {
        if let (Some(level), Some(state)) = (level, &mut self.structures) {
            state.registry.bind_candidate_selectors(level, generator)?;
        }
        Ok(self)
    }
    pub(super) fn with_dimension(mut self, dimension: Option<&str>) -> Self {
        self.dimension = dimension.map(str::to_owned);
        self
    }
    /// `NoiseBasedChunkGenerator.getOrigin`'s spawn column: the
    /// NoiseSpawnFinder position, or 0 0 when the noise settings have no
    /// spawn target (`ChunkGenerator.getOrigin`). Cached.
    fn spawn_column(&self) -> Result<[i32; 2], GeneratorError> {
        if let Some(position) = self.spawn_position.get() {
            return Ok(*position);
        }
        // ChunkGenerator.getOrigin is 0 0 without a spawn target.
        let position = if self.spawn_target.is_empty() {
            [0, 0]
        } else {
            find_spawn_position(&self.spawn_target, &mut SamplerContext::cached())
                .map_err(|e| GeneratorError::Stage("spawn search", e.to_string()))?
        };
        Ok(*self.spawn_position.get_or_init(|| position))
    }
    /// Manual placement reads the registry without enabling the automatic
    /// structure state, its placement sets, starts or locate searches.
    fn placement_structures(&self) -> Option<&super::generator_structures::StructureState> {
        self.structures.as_ref().or_else(|| {
            self.manual_structures
                .get_or_init(|| {
                    super::generator_structures::StructureState::new(
                        &self.data,
                        &BTreeSet::new(),
                        Arc::new(std::sync::OnceLock::new()),
                    )
                    .ok()
                    .flatten()
                })
                .as_ref()
        })
    }
    fn generation(&self) -> WorldGenerationContext {
        // `new WorldGenerationContext(generator, level)`: the larger minimum Y and the smaller
        // height of the generator and the level (`FlatLevelSource`: 0 and 384).
        if self.flat.is_some() {
            return WorldGenerationContext::new(
                self.settings.level_min_y.max(0),
                self.settings.level_height.min(384),
                self.settings.sea_level,
            );
        }
        WorldGenerationContext::new(
            self.settings.noise_min_y,
            self.settings.noise_height,
            self.settings.sea_level,
        )
    }
    /// `Blender.of(region)` for the chunk at `pos`.
    fn blender_at(&self, pos: ChunkPos) -> Arc<super::blending::Blender> {
        fn empty_blender() -> Arc<super::blending::Blender> {
            static EMPTY: OnceLock<Arc<super::blending::Blender>> = OnceLock::new();
            EMPTY
                .get_or_init(|| Arc::new(super::blending::Blender::empty()))
                .clone()
        }
        // `SharedConstants.DEBUG_DISABLE_BLENDING`.
        static DISABLED: OnceLock<bool> = OnceLock::new();
        if *DISABLED.get_or_init(|| std::env::var_os("HORIZON_DISABLE_BLENDING").is_some()) {
            return empty_blender();
        }
        let Some(world) = self.old_world.get() else {
            return empty_blender();
        };
        let blender = super::blending::Blender::of(world.as_ref(), pos);
        if blender.is_empty() {
            empty_blender()
        } else {
            Arc::new(blender)
        }
    }
    fn biome_chunk(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Result<Arc<BiomeChunk<BiomeId>>, GeneratorError> {
        self.biome_chunk_or_busy(worker, pos, true)
            .map(|chunk| chunk.expect("waited for the builder"))
    }
    /// The chunk's biomes, built here if no other thread is building them.
    /// With `wait` false, None when another thread is building them now.
    fn biome_chunk_or_busy(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
        wait: bool,
    ) -> Result<Option<Arc<BiomeChunk<BiomeId>>>, GeneratorError> {
        if let Some(chunk) = self.biome_cache.get(&(pos.x, pos.z)) {
            return Ok(Some(chunk));
        }
        // An old chunk keeps the biomes it was saved with.
        if let Some(old) = self
            .old_world
            .get()
            .and_then(|world| world.old_biomes(pos.x, pos.z))
        {
            return Ok(Some(old));
        }
        let work = self.biome_work.at((pos.x, pos.z));
        let _work = if wait {
            work.lock().unwrap()
        } else {
            match work.try_lock() {
                Ok(guard) => guard,
                Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
                Err(std::sync::TryLockError::Poisoned(error)) => panic!("{error}"),
            }
        };
        if let Some(chunk) = self.biome_cache.get(&(pos.x, pos.z)) {
            return Ok(Some(chunk));
        }
        let (min, height) = (self.settings.level_min_y, self.settings.level_height);
        let mut chunk = BiomeChunk::new(pos, min, height, BiomeId(0)).map_err(stage("biomes"))?;
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let context = &mut worker.biome_context;
        let climate_buffers = &mut worker.climate_buffers;
        context.capture_lattice();
        let volume = resolver.prepare_volume_with_buffers(
            context,
            [
                pos.x.wrapping_shl(4) >> 2,
                min >> 2,
                pos.z.wrapping_shl(4) >> 2,
            ],
            [4, height >> 2, 4],
            climate_buffers,
        );
        let lattice = context.take_lattice_capture();
        let volume = volume.map_err(stage("biomes"))?;
        if !lattice.is_empty() {
            self.lattice_cache.insert((pos.x, pos.z), Arc::new(lattice));
        }
        let ids = &self.data.biome_ids;
        let blender = self.blender_at(pos);
        // Names point into the source's parameter list: neighbouring quarts
        // mostly resolve to the same entry, so skip the map lookup for it.
        let mut last: Option<(*const str, BiomeId)> = None;
        let fill_result = chunk.fill(min, min + height - 1, |quart| -> Result<BiomeId, String> {
            // `Blender.getBiomeResolver`: an old chunk's biome near it.
            if !blender.is_empty()
                && let Some(old) = blender.blend_biome(quart[0], quart[1], quart[2])
            {
                return Ok(old);
            }
            let name = resolver
                .sample_prepared(context, volume.as_ref(), quart)
                .map_err(|e| e.to_string())?;
            if let Some((pointer, id)) = last
                && std::ptr::eq(pointer, name)
            {
                return Ok(id);
            }
            let id = ids.get(name).copied().ok_or_else(|| name.to_owned())?;
            last = Some((name as *const str, id));
            Ok(id)
        });
        if let Some(volume) = volume {
            volume.recycle(climate_buffers);
        }
        fill_result.map_err(stage("biomes"))?;
        self.apply_mod_biomes(pos, &mut chunk)
            .map_err(stage("biomes"))?;
        let chunk = Arc::new(chunk);
        self.biome_cache.insert((pos.x, pos.z), chunk.clone());
        Ok(Some(chunk))
    }
    fn carver_biome(&self, worker: &mut WorkerState, origin: ChunkPos) -> Result<BiomeId, String> {
        let key = (origin.x, origin.z);
        if let Some(id) = worker.carver_biomes.get(&key) {
            return Ok(*id);
        }
        if worker.carver_biomes.len() >= 4096 {
            worker.carver_biomes.clear();
        }
        if let Some(id) = self.carver_cache.get(&key) {
            worker.carver_biomes.insert(key, id);
            return Ok(id);
        }
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let quart = [
            origin.x.wrapping_shl(4) >> 2,
            0,
            origin.z.wrapping_shl(4) >> 2,
        ];
        let name = resolver
            .sample(&mut worker.carver_context, quart)
            .map_err(|e| e.to_string())?;
        let id = self.data.biome_id(name).ok_or_else(|| name.to_owned())?;
        self.carver_cache.insert(key, id);
        worker.carver_biomes.insert(key, id);
        Ok(id)
    }
    fn generate(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Result<ProtoChunk, GeneratorError> {
        let mut context = std::mem::take(&mut worker.terrain_context);
        let result = self.generate_with_context(worker, pos, &mut context);
        // Release chunk-specific bindings and caches even after a sampling error.
        context.reset();
        worker.terrain_context = context;
        result
    }
    /// With the native End source there are no badlands/iceberg extensions.
    /// Disabled aquifers with air as their default fluid can only add lava or
    /// air to the default solid, so this constant rule would rewrite each solid
    /// with the state it already has. Check their imported material flags too.
    /// Noise filling already built the WG maps; these writes add no fluid marks.
    fn identity_end_surface(&self, pos: ChunkPos) -> bool {
        // A mod's terrain is not the noise's default block.
        if self.mod_terrain.is_some()
            || !matches!(self.source, ResolvedBiomeSource::End(_))
            // At wrapped block coordinates the ordinary biome-region lookup
            // can fail; retain that lookup and its error outside this range.
            || ![pos.x, pos.z].into_iter().all(|c| {
                c.checked_mul(16).is_some_and(|b| {
                    b.checked_sub(16).is_some() && b.checked_add(31).is_some()
                })
            })
            || self.aquifer.is_some()
            || Some(self.settings.default_block)
                != self.data.registry.default_state("minecraft:end_stone")
            || Some(self.settings.default_fluid)
                != self.data.registry.default_state("minecraft:air")
            || !self.data.states.get(self.settings.default_fluid).air
            || !self
                .data
                .registry
                .default_state("minecraft:lava")
                .is_some_and(|lava| self.data.states.get(lava).fluid)
        {
            return false;
        }
        let mut rule = &self.rule;
        // Restrict the shortcut to shallow block references; other rules still
        // run their normal compilation, queries and error handling.
        for _ in 0..32 {
            match rule {
                MaterialRule::Reference(next) => rule = next,
                MaterialRule::Block(state) => return *state == self.settings.default_block,
                _ => return false,
            }
        }
        false
    }
    fn generate_with_context(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
        context: &mut SamplerContext,
    ) -> Result<ProtoChunk, GeneratorError> {
        // Taken before anything can panic: the worker outlives a failed job.
        let unfilled = std::mem::take(&mut worker.unfilled);
        let data = &self.data;
        let (min, height) = (self.settings.noise_min_y, self.settings.noise_height);
        let mut clock = std::time::Instant::now();
        // The biome ids present, as a bitset: ascending like a sorted set. The
        // registry's ordinary ids fit in the stack array; retain a spill only
        // for unusually large modded registries.
        let mut seen = [0u64; 128];
        let mut seen_spill = Vec::new();
        // Build the neighbours no other thread is building first, then wait
        // for the rest (each is built once, by whichever thread gets it).
        let around =
            |i: i32| ChunkPos::new(pos.x.wrapping_add(i % 3 - 1), pos.z.wrapping_add(i / 3 - 1));
        let mut ready: [Option<Arc<BiomeChunk<BiomeId>>>; 9] = Default::default();
        for (i, slot) in ready.iter_mut().enumerate() {
            *slot = self.biome_chunk_or_busy(worker, around(i as i32), false)?;
        }
        let mut neighbors_opt: [Option<Arc<BiomeChunk<BiomeId>>>; 9] = Default::default();
        for (i, slot) in ready.iter_mut().enumerate() {
            let chunk = match slot.take() {
                Some(chunk) => chunk,
                None => self.biome_chunk(worker, around(i as i32))?,
            };
            let mut section = 0;
            let mut last = None;
            while let Some(biomes) = chunk.section(section) {
                for &id in biomes {
                    if last == Some(id) {
                        continue;
                    }
                    last = Some(id);
                    let word = id.0 as usize / 64;
                    if let Some(bits) = seen.get_mut(word) {
                        *bits |= 1 << (id.0 % 64);
                    } else {
                        let spill_word = word - seen.len();
                        if seen_spill.len() <= spill_word {
                            seen_spill.resize(spill_word + 1, 0);
                        }
                        seen_spill[spill_word] |= 1 << (id.0 % 64);
                    }
                }
                section += 1;
            }
            neighbors_opt[i] = Some(chunk);
        }
        let possible_ids_spill: Vec<u64>;
        let possible_ids: &[u64] = if seen_spill.is_empty() {
            &seen
        } else {
            possible_ids_spill = seen.iter().copied().chain(seen_spill).collect();
            &possible_ids_spill
        };
        let neighbors = neighbors_opt.map(Option::unwrap);
        let center = Arc::clone(&neighbors[4]);
        let biomes = SurfaceBiomeRegion::new(pos, neighbors, self.zoom).map_err(stage("biomes"))?;
        let baked_biomes = bake_block_biomes(
            pos,
            self.settings.level_min_y,
            self.settings.level_height,
            obfuscate_seed(self.seed),
            |quart| biomes.noise_biome(quart).unwrap_or(BiomeId(0)),
        )
        .map_err(stage("biomes"))?;
        let baked_biomes = Arc::new(baked_biomes);
        worker.timings.biomes += lap(&mut clock);
        let mut chunk = TerrainChunk::new(
            pos,
            self.settings.level_min_y,
            self.settings.level_height,
            data.registry,
            data.states.clone(),
        )
        .map_err(stage("noise"))?;
        chunk.update_retro_gen_status(PreLightChunkStage::Biomes.status());
        chunk.set_generation_stage(PreLightChunkStage::Biomes);
        let (references, own_starts, across) = match &self.structures {
            Some(structures)
                if self
                    .mod_terrain
                    .as_ref()
                    .is_none_or(|terrain| terrain.stages_at(pos).structures) =>
            {
                let alias = worker.alias.clone();
                let mut queries = StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                };
                // Across an aliased edge, the starts reaching an alias of this chunk shape its
                // terrain too, moved back by the alias's offset (they are placed there as well).
                let mut across = Vec::new();
                alias.aliases_near(pos.x, pos.z, 8, |(x, z)| {
                    let starts = structures.references(&mut queries, ChunkPos::new(x, z));
                    if !starts.is_empty() {
                        across.push((starts, [(x - pos.x) * 16, (z - pos.z) * 16]));
                    }
                });
                (
                    structures.references(&mut queries, pos),
                    structures.starts_at(&mut queries, pos),
                    across,
                )
            }
            _ => (Vec::new(), Starts::default(), Vec::new()),
        };
        // `FlatLevelSource.buildTerrain`: the layers, and nothing else (no noise, surface or carvers).
        // A saved chunk replaces every block: nothing is filled, carved or surfaced under it.
        // A mod's terrain stages run as they always did.
        let unfilled = unfilled && self.mod_terrain.is_none();
        if self.flat.is_some() || unfilled {
            if let Some(flat) = self.flat.as_ref().filter(|_| !unfilled) {
                for (i, &state) in flat.states.iter().enumerate() {
                    let y = flat.min_y + i as i32;
                    if y >= self.settings.level_min_y + self.settings.level_height {
                        break;
                    }
                    if flat.null[i] || data.states.get(state).is_air() {
                        continue;
                    }
                    for z in 0..16 {
                        for x in 0..16 {
                            chunk
                                .set_block_raw(
                                    pos.x.wrapping_shl(4) + x,
                                    y,
                                    pos.z.wrapping_shl(4) + z,
                                    state,
                                )
                                .map_err(stage("flat"))?;
                        }
                    }
                }
                // As for the noise fill below: vanilla's terrain post-step
                // (ChunkStatusTasks.buildTerrain) primes the final maps and copies
                // WORLD_SURFACE/OCEAN_FLOOR onto the `*_WG` ones, freezing them over the
                // finished layers for decoration.
            }
            chunk
                .prime_heightmaps(&[
                    HeightmapType::MotionBlocking,
                    HeightmapType::MotionBlockingNoLeaves,
                    HeightmapType::OceanFloor,
                    HeightmapType::WorldSurface,
                    HeightmapType::OceanFloorWg,
                    HeightmapType::WorldSurfaceWg,
                ])
                .map_err(stage("heightmaps"))?;
            chunk.update_retro_gen_status(PreLightChunkStage::Terrain.status());
            chunk.set_generation_stage(PreLightChunkStage::Terrain);
            return Ok(ProtoChunk {
                terrain: chunk,
                biomes: center,
                baked_biomes: baked_biomes.clone(),
                data: data.clone(),
                decorated: false,
                block_entities: Vec::new(),
                structure_starts: references,
                own_starts,
                across_references: Vec::new(),
                entities: Vec::new(),
                saved_root: Default::default(),
                full: false,
            });
        }
        let volume = DensityVolume::new(
            [16, height, 16],
            [pos.x.wrapping_shl(4), min, pos.z.wrapping_shl(4)],
            [1; 3],
        )
        .map_err(stage("noise"))?;
        let blender = self.blender_at(pos);
        let beard = self
            .structures
            .as_ref()
            .and_then(|s| s.beardifier(&references, &across, pos));
        // World fields belong to this chunk, and a mod's density function may answer anything.
        let shares_surfaces = beard.is_none()
            && blender.is_empty()
            && super::mod_density_functions::mod_density_function_types().is_empty();
        if beard.is_some() || !blender.is_empty() {
            let mut fields = horizon_core::density::WorldFields::default();
            if let Some(beard) = beard {
                fields = fields.with_field(
                    horizon_core::density::WorldField::Beardifier,
                    Arc::new(beard),
                );
            }
            if !blender.is_empty() {
                let buffer = Arc::new(blender.output_buffer(volume));
                for (field, offset) in [
                    (horizon_core::density::WorldField::BlendAlpha, false),
                    (horizon_core::density::WorldField::BlendOffset, true),
                ] {
                    fields = fields.with_field(
                        field,
                        Arc::new(super::blending::BlendFieldSampler {
                            buffer: buffer.clone(),
                            offset,
                        }),
                    );
                }
                fields = fields.with_blender(blender.clone());
            }
            *context = std::mem::take(context).with_world_fields(fields);
        }
        worker.timings.structures += lap(&mut clock);
        worker.timings.noise += lap(&mut clock);
        let mut aquifer: Box<dyn TerrainAquifer> = match &self.aquifer {
            Some(samplers) => Box::new(
                NoiseBasedAquifer::new(
                    AquiferSamplers::new(samplers.clone()),
                    self.picker,
                    self.root
                        .from_hash_of("minecraft:aquifer")
                        .fork_positional(),
                    RegistryAquiferBlockStates::new(data.registry).map_err(stage("aquifer"))?,
                    volume,
                    context,
                )
                .map_err(stage("aquifer"))?
                .for_terrain()
                .share_surfaces(shares_surfaces.then(|| self.surface_levels.clone())),
            ),
            None => Box::new(DisabledAquifer::new(
                self.picker,
                data.registry.default_state("minecraft:air").unwrap(),
            )),
        };
        worker.timings.noise += lap(&mut clock);
        // The density cells this fill needs are mostly in the climate volumes
        // of this chunk and its +X/+Z neighbours, sampled for their biomes.
        let mut lattice = Vec::new();
        for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            if let Some(samples) = self
                .lattice_cache
                .get(&(pos.x.wrapping_add(dx), pos.z.wrapping_add(dz)))
            {
                lattice.extend(samples.iter().cloned());
            }
        }
        context.set_lattice(lattice);
        let mut block_entities = Vec::new();
        let generation = self.generation();
        // The surface rule, compiled by this worker's first chunk.
        let mut shared = worker
            .surface_rule
            .take()
            .and_then(|cache| cache.downcast::<CompiledSurfaceRule<R>>().ok())
            .map(|cache| *cache);
        let stages = self
            .mod_terrain
            .as_ref()
            .map(|terrain| terrain.stages_at(pos));
        let mod_owned = self
            .mod_terrain
            .as_ref()
            .is_some_and(|terrain| terrain.owns(pos));
        let seed_chunk = |origin: ChunkPos| match &self.coordinate_map {
            Some(map) => {
                let [x, z] = map.seed_chunk(origin.x, origin.z);
                ChunkPos::new(x, z)
            }
            None => origin,
        };
        if !mod_owned && !self.identity_end_surface(pos) {
            // Vanilla 26.4 `buildTerrain`: the carving mask is generated
            // before `ChunkTerrainBuilder.fillChunk`'s fused per-column
            // fill, surface and carving. A mod's own terrain (and the End
            // identity shortcut) keeps the separate stages below.
            worker.timings.noise += lap(&mut clock);
            let carvers = &data.biome_carvers;
            let mask = generate_carving_mask_seeded(
                self.seed,
                pos,
                generation,
                false,
                |origin| {
                    self.carver_biome(worker, origin)
                        .map(|id| carvers[id.0 as usize].as_slice())
                },
                &seed_chunk,
            )
            .map_err(stage("carvers"))?;
            worker.timings.carvers += lap(&mut clock);
            worker
                .uniform_biomes
                .reset(pos, self.settings.level_min_y, self.settings.level_height);
            let water_block = data
                .registry
                .default_state("minecraft:water")
                .ok_or_else(|| stage("surface")("missing minecraft:water"))?;
            build_terrain_fused(
                &mut chunk,
                &self.rule,
                &mut shared,
                FusedTerrainInputs::<R, _> {
                    generation,
                    noise_volume: volume,
                    root: self.root.clone(),
                    surface: SurfaceQueries {
                        pipeline: self,
                        temperatures: &mut worker.temperatures,
                        biome: Biomes::Region(&biomes),
                        uniform_biomes: Some(&mut worker.uniform_biomes),
                        grid: Some(&mut SurfaceGrid::new(&self.surface, pos)),
                        possible_ids: Some(possible_ids),
                    },
                    preliminary_surface: self.preliminary.clone(),
                    density_context: context,
                },
                &self.extensions,
                water_block,
                self.router.get(RouterField::FinalDensity).as_ref(),
                aquifer.as_mut(),
                &mask,
                &data.carving_blocks,
                |[x, y, z]| blender.carving_filter(x, y, z).unwrap_or(true),
            )
            .map_err(stage("noise"))?;
            context.clear_lattice();
            worker.timings.noise += lap(&mut clock);
        } else {
            let filled = self
                .try_fill_mod_terrain(pos, &mut chunk, &mut block_entities, [min, height], &center)
                .unwrap_or_else(|| {
                    fill_noise(
                        &mut chunk,
                        volume,
                        self.router.get(RouterField::FinalDensity).as_ref(),
                        context,
                        aquifer.as_mut(),
                        self.settings.default_block,
                    )
                });
            context.clear_lattice();
            filled.map_err(stage("noise"))?;
            worker.timings.noise += lap(&mut clock);
            if stages.is_none_or(|stages| stages.surface) && !self.identity_end_surface(pos) {
                worker.uniform_biomes.reset(
                    pos,
                    self.settings.level_min_y,
                    self.settings.level_height,
                );
                build_surface_shared(
                    &mut chunk,
                    &self.rule,
                    &mut shared,
                    SurfaceInputs::<R, _> {
                        generation,
                        noise_volume: volume,
                        root: self.root.clone(),
                        surface: SurfaceQueries {
                            pipeline: self,
                            temperatures: &mut worker.temperatures,
                            biome: Biomes::Region(&biomes),
                            uniform_biomes: Some(&mut worker.uniform_biomes),
                            grid: Some(&mut SurfaceGrid::new(&self.surface, pos)),
                            possible_ids: Some(possible_ids),
                        },
                        preliminary_surface: self.preliminary.clone(),
                        density_context: context,
                        write_min_y: min,
                        write_max_y: min + height - 1,
                    },
                    &self.extensions,
                )
                .map_err(stage("surface"))?;
            }
            worker.timings.surface += lap(&mut clock);
            let carvers = &data.biome_carvers;
            let carves = stages.is_none_or(|stages| stages.carvers);
            let mask = generate_carving_mask_seeded(
                self.seed,
                pos,
                generation,
                false,
                |origin| {
                    if !carves {
                        return Ok(&[][..]);
                    }
                    self.carver_biome(worker, origin)
                        .map(|id| carvers[id.0 as usize].as_slice())
                },
                &seed_chunk,
            )
            .map_err(stage("carvers"))?;
            worker.timings.carvers += lap(&mut clock);
            if !mask.is_empty() {
                let mut resolver = self.source.resolver(
                    &self.climate,
                    self.router.get(RouterField::Erosion).as_ref(),
                );
                let mut biome_context = SamplerContext::default();
                apply_carving_mask_shared(
                    &mut chunk,
                    &mask,
                    &self.rule,
                    &mut shared,
                    TopMaterialInputs::<R, _> {
                        generation,
                        root: self.root.clone(),
                        surface: SurfaceQueries {
                            pipeline: self,
                            temperatures: &mut worker.temperatures,
                            biome: Biomes::Resolver(&mut resolver, &mut biome_context),
                            uniform_biomes: None,
                            grid: None,
                            possible_ids: None,
                        },
                        preliminary_surface: self.preliminary.clone(),
                        density_context: context,
                    },
                    aquifer.as_mut(),
                    &data.carving_blocks,
                    |[x, y, z]| blender.carving_filter(x, y, z).unwrap_or(true),
                )
                .map_err(stage("carvers"))?;
            }
        }
        worker.surface_rule = shared.map(|rule| Box::new(rule) as Box<dyn Any + Send>);
        worker.timings.carvers += lap(&mut clock);
        // Vanilla's terrain post-step (ChunkStatusTasks.buildTerrain) primes the
        // final heightmaps and copies WORLD_SURFACE/OCEAN_FLOOR onto their `*_WG`
        // counterparts, freezing the WG maps over the finished terrain for
        // decoration. Priming them here, over the terrain as assembled, is that copy.
        chunk
            .prime_heightmaps(&[
                HeightmapType::MotionBlocking,
                HeightmapType::MotionBlockingNoLeaves,
                HeightmapType::OceanFloor,
                HeightmapType::WorldSurface,
                HeightmapType::OceanFloorWg,
                HeightmapType::WorldSurfaceWg,
            ])
            .map_err(stage("heightmaps"))?;
        chunk.update_retro_gen_status(PreLightChunkStage::Terrain.status());
        chunk.set_generation_stage(PreLightChunkStage::Terrain);
        Ok(ProtoChunk {
            terrain: chunk,
            biomes: center,
            baked_biomes,
            data: data.clone(),
            decorated: false,
            block_entities,
            structure_starts: references,
            own_starts,
            across_references: Vec::new(),
            entities: Vec::new(),
            saved_root: Default::default(),
            full: false,
        })
    }
}

impl<R: RandomSource> Pipeline<R>
where
    R::Positional: Clone + Send + Sync,
{
    /// Whether generation lays snow on top of a far sample, but for what the block there is:
    /// `Biome.shouldSnow`, in a biome that has the feature asking it.
    fn snows_on(&self, worker: &mut WorkerState, sample: &SurfaceSample, x: i32, z: i32) -> bool {
        sample.water.is_none()
            && self.data.freezes_top(sample.biome)
            && worker.temperatures[sample.biome.0 as usize]
                .precipitation_at(BlockPos::new(x, sample.height, z), self.settings.sea_level)
                == Precipitation::Snow
    }
    /// WorldGenRegion's level random, positioned at the center chunk.
    fn region_random_at(&self, center: ChunkPos) -> R {
        self.root
            .from_hash_of("minecraft:worldgen_region_random")
            .fork_positional()
            .at(BlockPos::new(
                center.x.wrapping_shl(4),
                0,
                center.z.wrapping_shl(4),
            ))
    }
    /// The Y range `getBaseColumn` answers for: the noise's, or a superflat world's whole level
    /// (its layers are not bound by any noise settings).
    fn column_range(&self) -> (i32, i32) {
        if self.flat.is_some() {
            (self.settings.level_min_y, self.settings.level_height)
        } else {
            (self.settings.noise_min_y, self.settings.noise_height)
        }
    }
    /// `NoiseBasedChunkGenerator.getBaseHeight`: the first free Y above the noise column
    /// (with aquifers, without terrain adaptation) for a heightmap type. A column with no
    /// block that counts answers the level's minimum Y (`heightAccessor.getMinY()`), not the
    /// noise's: a data pack's noise may start above its dimension's floor.
    ///
    /// `FlatLevelSource.getBaseHeight` starts its scan at layer index
    /// `min(layers.size() - 1, getMaxY())`: the level's top Y read as an index, so in a level
    /// with a negative minimum Y the layers above `min_y + max_y` are never read (Y 256 at
    /// most in the Overworld). `getBaseColumn` reads them all.
    fn base_height(&self, worker: &mut WorkerState, x: i32, z: i32, kind: HeightmapType) -> i32 {
        let (min, height) = self.column_range();
        let top = match &self.flat {
            Some(_) => min.saturating_add(min.saturating_add(height - 1)),
            None => i32::MAX,
        };
        let mut found = self.settings.level_min_y;
        self.noise_column(worker, x, z, &mut |y, state| {
            if y <= top && kind.is_opaque(self.data.states.get(state)) {
                found = y + 1;
                return true;
            }
            false
        });
        found
    }
    /// ChunkGenerator.getBaseColumn: opacity of each noise-column state for
    /// a heightmap type, indexed from the minimum Y.
    fn base_column(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        kind: HeightmapType,
    ) -> Vec<bool> {
        self.base_columns_by(worker, x, z, 1, &|_| kind)
            .pop()
            .unwrap_or_default()
    }
    /// One noise-column pass, as opacities for each heightmap kind.
    fn base_columns_by(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        count: usize,
        kind: &dyn Fn(usize) -> HeightmapType,
    ) -> Vec<Vec<bool>> {
        let (min, height) = self.column_range();
        let mut columns = vec![vec![false; height as usize]; count];
        self.noise_column(worker, x, z, &mut |y, state| {
            let state = self.data.states.get(state);
            for (index, column) in columns.iter_mut().enumerate() {
                column[(y - min) as usize] = kind(index).is_opaque(state);
            }
            false
        });
        columns
    }
    /// ChunkGenerator.getBaseColumn's blocks, by what structures test
    /// (BlockState.isSolid is blocksMotion for the noise's blocks, which
    /// are never cobwebs or bamboo saplings).
    fn noise_blocks_into(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        column: &mut dyn super::structure::start::NoiseColumnTarget,
    ) {
        use super::structure::start::NoiseBlock;
        let (min, height) = self.column_range();
        column.resize(min, height as usize);
        let registry = self.data.registry;
        self.noise_column(worker, x, z, &mut |y, state| {
            let props = self.data.states.get(state);
            let block = if props.is_air() {
                NoiseBlock::Air
            } else {
                match registry.state(state).map(|s| s.name.as_str()) {
                    Some("minecraft:water") => NoiseBlock::Water,
                    Some("minecraft:lava") => NoiseBlock::Lava,
                    _ if props.blocks_motion_in_heightmap() => NoiseBlock::Solid,
                    _ => NoiseBlock::Other,
                }
            };
            column.set((y - min) as usize, block);
            false
        });
    }
    /// iterateNoiseColumn from the top down until `visit` returns true.
    fn noise_column(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        visit: &mut dyn FnMut(i32, BlockStateId) -> bool,
    ) {
        // `FlatLevelSource.getBaseHeight` and `getBaseColumn`: the layers, and air above them.
        if let Some(flat) = &self.flat {
            let air = self.data.registry.default_state("minecraft:air");
            let top = self.settings.level_min_y + self.settings.level_height;
            for y in (self.settings.level_min_y..top).rev() {
                let i = (y - flat.min_y) as usize;
                let state = match flat.states.get(i) {
                    Some(&state) if !flat.null[i] => state,
                    _ => match air {
                        Some(air) => air,
                        None => return,
                    },
                };
                if visit(y, state) {
                    return;
                }
            }
            return;
        }
        let (min, height) = (self.settings.noise_min_y, self.settings.noise_height);
        let Ok(volume) = DensityVolume::new([1, height, 1], [x, min, z], [1; 3]) else {
            return;
        };
        let context = &mut worker.column_context;
        context.reset();
        let mut aquifer: Box<dyn TerrainAquifer> = match &self.aquifer {
            Some(samplers) => match RegistryAquiferBlockStates::new(self.data.registry)
                .ok()
                .and_then(|blocks| {
                    NoiseBasedAquifer::new(
                        AquiferSamplers::new(samplers.clone()),
                        self.picker,
                        self.root
                            .from_hash_of("minecraft:aquifer")
                            .fork_positional(),
                        blocks,
                        volume,
                        context,
                    )
                    .ok()
                }) {
                Some(aquifer) => Box::new(aquifer),
                None => {
                    context.reset();
                    return;
                }
            },
            None => Box::new(DisabledAquifer::new(
                self.picker,
                self.data.registry.default_state("minecraft:air").unwrap(),
            )),
        };
        let density = &mut worker.column_density;
        density.clear();
        density.resize(height as usize, 0.0);
        if self
            .router
            .get(RouterField::FinalDensity)
            .sample_volume(context, density, volume)
            .is_ok()
        {
            for y in (0..height).rev() {
                let state = aquifer
                    .compute_substance(context, [x, min + y, z], f64::from(density[y as usize]))
                    .ok()
                    .flatten()
                    .unwrap_or(self.settings.default_block);
                if visit(min + y, state) {
                    break;
                }
            }
        }
        context.reset();
    }
}
/// Biome and height queries for structure generation on one worker.
pub(super) struct StructureQueries<'a, R: RandomSource> {
    pipeline: &'a Pipeline<R>,
    worker: &'a mut WorkerState,
    valid: BTreeSet<BiomeId>,
}
impl<R: RandomSource> super::structure::jigsaw::JigsawContext for StructureQueries<'_, R>
where
    R::Positional: Clone + Send + Sync,
{
    // Structure.GenerationContext.heightAccessor: the chunk, so the level's range.
    fn min_y(&self) -> i32 {
        self.pipeline.settings.level_min_y
    }
    fn max_y(&self) -> i32 {
        self.pipeline.settings.level_min_y + self.pipeline.settings.level_height - 1
    }
    fn base_height(&mut self, x: i32, z: i32, kind: HeightmapType) -> i32 {
        if let Some(h) = self.worker.heights.get(&(x, z, kind as u8)) {
            return *h;
        }
        let h = self.pipeline.base_height(self.worker, x, z, kind);
        if self.worker.heights.len() > 65536 {
            self.worker.heights.clear();
        }
        self.worker.heights.insert((x, z, kind as u8), h);
        h
    }
    /// JigsawPlacement.couldStructureExistInColumn: one resolver for the
    /// column (createResolverForChunk, a bulk climate volume of 1 x n x 1
    /// quarts, as the biome stage samples a chunk), then each quart from the
    /// bottom. One volume costs about what a few single climate samples do;
    /// a column without a valid biome took one sample per quart (~500 in To
    /// The Max).
    fn column_has_valid_biome(&mut self, x: i32, z: i32, min_y: i32, max_y: i32) -> bool {
        let (qx, qz, qmin, qmax) = (x >> 2, z >> 2, min_y >> 2, max_y >> 2);
        if qmin > qmax {
            return false;
        }
        let pipeline = self.pipeline;
        let mut resolver = pipeline.source.resolver(
            &pipeline.climate,
            pipeline.router.get(RouterField::Erosion).as_ref(),
        );
        let context = &mut self.worker.biome_context;
        let climate_buffers = &mut self.worker.climate_buffers;
        let volume = resolver
            .prepare_volume_with_buffers(
                context,
                [qx, qmin, qz],
                [1, qmax - qmin + 1, 1],
                climate_buffers,
            )
            .ok()
            .flatten();
        let found = (qmin..=qmax).any(|qy| {
            let id = resolver
                .sample_prepared(context, volume.as_ref(), [qx, qy, qz])
                .ok()
                .and_then(|name| pipeline.data.biome_id(name))
                .unwrap_or(BiomeId(0));
            self.valid.contains(&id)
        });
        if let Some(volume) = volume {
            volume.recycle(climate_buffers);
        }
        found
    }
}
impl<R: RandomSource + 'static> super::structure::start::StartContext for StructureQueries<'_, R>
where
    R::Positional: Clone + Send + Sync,
{
    fn alias(&self) -> LevelAlias {
        self.worker.alias.clone()
    }
    fn is_old_chunk(&self, chunk: ChunkPos) -> bool {
        self.pipeline
            .old_world
            .get()
            .is_some_and(|world| world.is_old_chunk(chunk.x, chunk.z))
    }
    fn saved_starts(&self, chunk: ChunkPos) -> Vec<super::blending::SavedStart> {
        self.pipeline
            .old_world
            .get()
            .map(|world| world.saved_starts(chunk.x, chunk.z))
            .unwrap_or_default()
    }
    fn seed(&self) -> i64 {
        self.pipeline.seed
    }
    fn sea_level(&self) -> i32 {
        self.pipeline.settings.sea_level
    }
    fn generator_min_y(&self) -> i32 {
        if self.pipeline.flat.is_some() {
            0
        } else {
            self.pipeline.settings.noise_min_y
        }
    }
    fn base_column(&mut self, x: i32, z: i32, kind: HeightmapType) -> Vec<bool> {
        self.pipeline.base_column(self.worker, x, z, kind)
    }
    fn base_columns_by(
        &mut self,
        x: i32,
        z: i32,
        count: usize,
        kind: &dyn Fn(usize) -> HeightmapType,
    ) -> Vec<Vec<bool>> {
        self.pipeline
            .base_columns_by(self.worker, x, z, count, kind)
    }
    fn noise_column_into(
        &mut self,
        x: i32,
        z: i32,
        column: &mut dyn super::structure::start::NoiseColumnTarget,
    ) {
        self.pipeline.noise_blocks_into(self.worker, x, z, column)
    }
    fn cold_enough_to_snow(&mut self, biome: BiomeId, pos: [i32; 3]) -> bool {
        let sea = self.pipeline.settings.sea_level;
        self.worker.temperatures[biome.0 as usize]
            .cold_enough_to_snow(BlockPos::new(pos[0], pos[1], pos[2]), sea)
    }
    fn generation(&self) -> WorldGenerationContext {
        self.pipeline.generation()
    }
    fn noise_biome(&mut self, quart: [i32; 3]) -> BiomeId {
        if let Some(&id) = self.worker.structure_biomes.get(&quart) {
            return id;
        }
        let id = self.noise_biomes(&[quart])[0];
        if self.worker.structure_biomes.len() >= 1 << 16 {
            self.worker.structure_biomes.clear();
        }
        self.worker.structure_biomes.insert(quart, id);
        id
    }
    fn noise_biomes(&mut self, quarts: &[[i32; 3]]) -> Vec<BiomeId> {
        let mut resolver = self.pipeline.source.resolver(
            &self.pipeline.climate,
            self.pipeline.router.get(RouterField::Erosion).as_ref(),
        );
        quarts
            .iter()
            .map(|&quart| {
                resolver
                    .sample(&mut self.worker.carver_context, quart)
                    .ok()
                    .and_then(|name| self.pipeline.data.biome_id(name))
                    .unwrap_or(BiomeId(0))
            })
            .collect()
    }
    /// `None` is `/place structure`'s `biome -> true`: every biome the bundle
    /// knows counts as valid.
    fn set_valid_biomes(&mut self, biomes: Option<&BTreeSet<BiomeId>>) {
        self.valid = match biomes {
            Some(biomes) => biomes.clone(),
            None => (0..self.pipeline.data.biome_names().len() as u32)
                .map(BiomeId)
                .collect(),
        };
    }
}

enum Biomes<'a, 'b> {
    Region(&'a SurfaceBiomeRegion),
    Resolver(
        &'a mut super::biome_source::BiomeSourceResolver<'b>,
        &'a mut SamplerContext,
    ),
    /// A resolver whose answers are kept per quart: far sampling paints eight
    /// depths of every column, and neighbouring columns share quarts, so most
    /// queries repeat one (each is a full climate sample and parameter search).
    Memo(
        &'a mut super::biome_source::BiomeSourceResolver<'b>,
        &'a mut SamplerContext,
        &'a mut BiomeMemo,
    ),
}
/// Resolved biomes by quart (`Biomes::Memo`).
struct BiomeMemo {
    biomes: FxHashMap<[i32; 3], BiomeId>,
    /// Quarts per side of the columns sharing one biome, the first one asked
    /// (its surface's); 0 for one per quart. Far cells wider than a quart
    /// don't show a biome change a few blocks down, and climate changes over
    /// hundreds of blocks: a far tile shares one per 4x4 of its columns, in
    /// cells up to 64 blocks wide.
    /// (Painting asks through the biome zoom, which strays into neighbouring
    /// quarts: per quart, those strays were most of the climate samples.)
    cell: i32,
}
/// The biome at `quart`, resolved once per quart (`Biomes::Memo`).
fn memo_biome(
    data: &GeneratorData,
    resolver: &mut super::biome_source::BiomeSourceResolver<'_>,
    context: &mut SamplerContext,
    memo: &mut BiomeMemo,
    quart: [i32; 3],
) -> Result<BiomeId, MaterialRuleError> {
    let key = if memo.cell > 0 {
        [
            quart[0].div_euclid(memo.cell),
            0,
            quart[2].div_euclid(memo.cell),
        ]
    } else {
        quart
    };
    if let Some(&id) = memo.biomes.get(&key) {
        return Ok(id);
    }
    let name = resolver
        .sample(context, quart)
        .map_err(|_| MaterialRuleError::BiomeQueryFailed)?;
    let id = data.biome_id(name).ok_or(MaterialRuleError::MissingBiome)?;
    memo.biomes.insert(key, id);
    Ok(id)
}
// Per quart cell of a block-biome lookup: a lazy equality proof for its
// eight corners, or (when they differ) their jitter and biomes, so the blocks
// of the cell only redo the distance comparison.
#[derive(Clone, Copy, PartialEq)]
enum SurfaceCell {
    Unknown,
    /// A corner lookup failed: only the original lookup may report errors.
    Lookup,
    Uniform(BiomeId),
    Mixed(u32),
}
struct MixedCell {
    jitter: [[f64; 3]; 8],
    biomes: [BiomeId; 8],
}
trait BiomeGrid {
    fn noise_biome_opt(&self, quart: [i32; 3]) -> Option<BiomeId>;
    fn zoom(&self) -> BiomeZoom;
}
impl BiomeGrid for SurfaceBiomeRegion {
    #[inline]
    fn noise_biome_opt(&self, quart: [i32; 3]) -> Option<BiomeId> {
        self.noise_biome(quart)
    }
    #[inline]
    fn zoom(&self) -> BiomeZoom {
        SurfaceBiomeRegion::zoom(self)
    }
}
#[cfg(test)]
impl BiomeGrid for super::biome_chunk::BiomeRegion<BiomeId> {
    fn noise_biome_opt(&self, quart: [i32; 3]) -> Option<BiomeId> {
        self.noise_biome(quart).ok().copied()
    }
    fn zoom(&self) -> BiomeZoom {
        super::biome_chunk::BiomeRegion::zoom(self)
    }
}

struct UniformSurfaceBiomes {
    origin: [i32; 3],
    height: i32,
    cells: Vec<SurfaceCell>,
    mixed: Vec<MixedCell>,
    /// The cell of the previous lookup (columns are walked down in y).
    last: ([i32; 3], SurfaceCell),
}
impl UniformSurfaceBiomes {
    fn empty() -> Self {
        Self {
            origin: [0; 3],
            height: 0,
            cells: Vec::new(),
            mixed: Vec::new(),
            last: ([0; 3], SurfaceCell::Unknown),
        }
    }
    #[cfg(test)]
    fn new(pos: ChunkPos, min_y: i32, height: i32) -> Self {
        let mut cache = Self::empty();
        cache.reset(pos, min_y, height);
        cache
    }
    fn reset(&mut self, pos: ChunkPos, min_y: i32, height: i32) {
        let height = (height >> 2) + 1;
        self.origin = [
            pos.x.wrapping_shl(4).wrapping_sub(2) >> 2,
            min_y.wrapping_sub(2) >> 2,
            pos.z.wrapping_shl(4).wrapping_sub(2) >> 2,
        ];
        self.height = height;
        let len = 25 * height as usize;
        self.cells.clear();
        self.cells.resize(len, SurfaceCell::Unknown);
        self.mixed.clear();
        self.last = ([0; 3], SurfaceCell::Unknown);
    }
    #[inline]
    fn get(&mut self, region: &impl BiomeGrid, p: BlockPos) -> Option<BiomeId> {
        let base = [p.x, p.y, p.z].map(|v| v.wrapping_sub(2) >> 2);
        let cell = if self.last.0 == base && self.last.1 != SurfaceCell::Unknown {
            self.last.1
        } else {
            let cell = self.cell(region, base);
            self.last = (base, cell);
            cell
        };
        match cell {
            SurfaceCell::Uniform(id) => Some(id),
            SurfaceCell::Mixed(index) => {
                let mixed = &self.mixed[index as usize];
                Some(mixed.biomes[BiomeZoom::select_corner(p, &mixed.jitter)])
            }
            SurfaceCell::Unknown | SurfaceCell::Lookup => None,
        }
    }
    fn cell(&mut self, region: &impl BiomeGrid, base: [i32; 3]) -> SurfaceCell {
        let d: [i32; 3] = std::array::from_fn(|i| base[i].wrapping_sub(self.origin[i]));
        if !(0..5).contains(&d[0]) || !(0..self.height).contains(&d[1]) || !(0..5).contains(&d[2]) {
            return SurfaceCell::Lookup;
        }
        let slot = &mut self.cells[((d[0] * 5 + d[2]) * self.height + d[1]) as usize];
        if *slot != SurfaceCell::Unknown {
            return *slot;
        }
        // These are immutable stored lookups, in quart_at_block's corner order.
        let mut biomes = [BiomeId(0); 8];
        for (corner, biome) in biomes.iter_mut().enumerate() {
            let offsets = [(corner >> 2) & 1, (corner >> 1) & 1, corner & 1];
            match region.noise_biome_opt(std::array::from_fn(|i| {
                base[i].wrapping_add(offsets[i] as i32)
            })) {
                Some(id) => *biome = id,
                None => {
                    *slot = SurfaceCell::Lookup;
                    return SurfaceCell::Lookup;
                }
            }
        }
        let value = if biomes.iter().all(|id| *id == biomes[0]) {
            SurfaceCell::Uniform(biomes[0])
        } else {
            self.mixed.push(MixedCell {
                jitter: region.zoom().corner_jitter(base),
                biomes,
            });
            SurfaceCell::Mixed(self.mixed.len() as u32 - 1)
        };
        *slot = value;
        value
    }
}
/// Material-rule world queries for one chunk: shared seed-bound noises, the
/// worker's temperature caches and either stored or raw-resolver biomes.
struct SurfaceQueries<'a, 'b, R: RandomSource> {
    pipeline: &'a Pipeline<R>,
    temperatures: &'a mut [BiomeTemperature],
    biome: Biomes<'a, 'b>,
    grid: Option<&'a mut SurfaceGrid>,
    possible_ids: Option<&'a [u64]>,
    uniform_biomes: Option<&'a mut UniformSurfaceBiomes>,
}
impl<R: RandomSource> SurfaceQueries<'_, '_, R> {
    fn temperature(&mut self, name: &str) -> Result<&mut BiomeTemperature, MaterialRuleError> {
        let id = self
            .pipeline
            .data
            .biome_id(name)
            .ok_or(MaterialRuleError::MissingBiome)?;
        Ok(&mut self.temperatures[id.0 as usize])
    }
}
impl<R: RandomSource> MaterialSurfaceQueries for SurfaceQueries<'_, '_, R> {
    fn surface_depth(&mut self, x: i32, z: i32) -> i32 {
        match &self.grid {
            Some(grid) => grid.depth(&self.pipeline.surface, x, z),
            None => self.pipeline.surface.surface_depth(x, z),
        }
    }
    fn surface_secondary(&mut self, x: i32, z: i32) -> f64 {
        match &mut self.grid {
            Some(grid) => grid.secondary(&self.pipeline.surface, x, z),
            None => self.pipeline.surface.surface_secondary(x, z),
        }
    }
    fn band(&mut self, p: BlockPos) -> Result<BlockStateId, MaterialRuleError> {
        self.pipeline
            .surface
            .band([p.x, p.y, p.z])
            .ok_or(MaterialRuleError::InvalidBandIndex)
    }
    fn bind_noise(&mut self, name: &str) -> Result<Arc<dyn Noise>, DecodeError> {
        self.pipeline
            .noises
            .get(&super::tags::identifier(name)?)
            .cloned()
            .ok_or(DecodeError::Field("unknown material noise"))
    }
    fn possible_biomes(&self) -> Option<BTreeSet<String>> {
        self.possible_ids.map(|ids| {
            ids.iter()
                .enumerate()
                .flat_map(|(word, &bits)| {
                    let mut bits = bits;
                    std::iter::from_fn(move || {
                        (bits != 0).then(|| {
                            let bit = bits.trailing_zeros();
                            bits &= bits - 1;
                            self.pipeline
                                .data
                                .biome_name(BiomeId(word as u32 * 64 + bit))
                                .to_owned()
                        })
                    })
                })
                .collect()
        })
    }
    fn possible_biome_ids(&self) -> Option<&[u64]> {
        self.possible_ids
    }
    fn biome(&mut self, p: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
        Ok(self
            .biome_id(p)?
            .map(|id| self.pipeline.data.biome_names[id as usize].clone()))
    }
    fn biome_index(&self, name: &str) -> Option<Option<u32>> {
        Some(self.pipeline.data.biome_id(name).map(|id| id.0))
    }
    fn biome_id(&mut self, p: BlockPos) -> Result<Option<u32>, MaterialRuleError> {
        let data = &self.pipeline.data;
        let id = match &mut self.biome {
            Biomes::Region(region) => match self
                .uniform_biomes
                .as_deref_mut()
                .and_then(|cache| cache.get(*region, p))
            {
                Some(id) => id,
                None => region.biome(p).ok_or(MaterialRuleError::MissingBiome)?,
            },
            Biomes::Resolver(resolver, context) => {
                let name = resolver
                    .sample(context, self.pipeline.zoom.quart_at_block(p))
                    .map_err(|_| MaterialRuleError::BiomeQueryFailed)?;
                data.biome_id(name).ok_or(MaterialRuleError::MissingBiome)?
            }
            Biomes::Memo(resolver, context, memo) => memo_biome(
                data,
                resolver,
                context,
                memo,
                self.pipeline.zoom.quart_at_block(p),
            )?,
        };
        Ok(Some(id.0))
    }
    fn cold_enough_to_snow(
        &mut self,
        name: &str,
        p: BlockPos,
        sea: i32,
    ) -> Result<bool, MaterialRuleError> {
        Ok(self.temperature(name)?.cold_enough_to_snow(p, sea))
    }
    fn melts_frozen_ocean(
        &mut self,
        name: &str,
        p: BlockPos,
        sea: i32,
    ) -> Result<bool, MaterialRuleError> {
        Ok(self
            .temperature(name)?
            .should_melt_frozen_ocean_iceberg_slightly(p, sea))
    }
}

fn lap(clock: &mut std::time::Instant) -> std::time::Duration {
    let now = std::time::Instant::now();
    let elapsed = now - *clock;
    *clock = now;
    elapsed
}
/// Cumulative wall time spent by one worker in each proto-chunk stage.
#[derive(Clone, Copy, Debug, Default)]
pub struct StageTimings {
    pub chunks: u64,
    pub biomes: std::time::Duration,
    /// Noise fill including aquifer setup.
    pub noise: std::time::Duration,
    pub surface: std::time::Duration,
    /// Structure starts/references and terrain adaptation.
    pub structures: std::time::Duration,
    /// Carving mask generation/application and final heightmap priming.
    pub carvers: std::time::Duration,
}
/// Worker-owned mutable caches. Biome temperature caches mirror vanilla's
/// thread-local caches and never change results.
pub(super) struct WorkerState {
    /// Set for [`GeneratorWorker::resume_proto`].
    unfilled: bool,
    pub(super) temperatures: Vec<BiomeTemperature>,
    terrain_context: SamplerContext,
    biome_context: SamplerContext,
    carver_context: SamplerContext,
    column_context: SamplerContext,
    column_density: Vec<f32>,
    /// Reusable 6-field climate volume buffers.
    climate_buffers: [Vec<f32>; 6],
    /// Seed/dimension-bound lookups avoid the shared mutex for overlapping
    /// carver neighborhoods. Bounded independently of the shared cache.
    carver_biomes: FxHashMap<(i32, i32), BiomeId>,
    /// Noise biomes asked one at a time by structure placement checks
    /// (`StartContext::noise_biome`): several structures test the same
    /// quarts, column checks whole columns, and each is a full climate sample.
    structure_biomes: FxHashMap<[i32; 3], BiomeId>,
    timings: StageTimings,
    heights: FxHashMap<(i32, i32, u8), i32>,
    /// Decorate with structure pieces only (for structure parity checks).
    pub(super) structures_only: bool,
    /// The level's chunk alias: only stored chunks own structure starts
    /// (`StartContext::alias`).
    pub(super) alias: LevelAlias,
    pub(super) structure_mobs: Option<Arc<dyn StructureMobs>>,
    /// The world's surface rule compiled once for this worker's chunks: a
    /// `CompiledSurfaceRule` of the pipeline's random.
    surface_rule: Option<Box<dyn Any + Send>>,
    /// Reusable per-chunk uniform biome cell cache for the surface stage.
    uniform_biomes: UniformSurfaceBiomes,
    /// Empty stand-in chunks recycled across decorated chunks so decoration
    /// does not allocate 9 throwaway `TerrainChunk`s per chunk.
    pub(super) decor_standins: Vec<TerrainChunk<'static, GenBlockStates>>,
    /// Uniform-biome section cache recycled across decorated chunks.
    pub(super) decor_uniform_biomes: Vec<u32>,
}
/// `Mob.finalizeSpawn(level, difficulty, STRUCTURE, null)` of the entities a
/// structure places with finalizeEntities, run by the game, which owns mobs.
pub trait StructureMobs: Send + Sync {
    /// Finalizes the entity in `nbt` if it is a mob, drawing from the
    /// region's random. `biome` is the biome at its block, `structures` the
    /// structures with a piece there. False when it could not: the entity
    /// keeps its `horizon:finalize` for the game to finish on load.
    fn finalize(
        &self,
        nbt: &mut horizon_core::nbt::Compound,
        biome: &str,
        structures: &[String],
        random: &mut dyn super::structure::legacy::PieceRandom,
    ) -> bool;
}

/// A start chunk's saved `structures.starts`, including pending writes.
pub type SavedStructureStarts =
    dyn Fn(ChunkPos) -> Option<horizon_core::nbt::Compound> + Send + Sync;

trait SeededPipeline: Send + Sync {
    fn set_saved_starts(&self, source: Arc<SavedStructureStarts>);
    /// Trims the structure starts built from now on to the pieces `shaper` keeps.
    fn set_piece_filter(&self, shaper: Arc<dyn horizon_core::chunk_shape::ChunkShaper>);
    /// Install optional random-spread seed selection before workers run.
    fn set_spread_seed(&self, selector: std::sync::Arc<dyn super::structure::start::SpreadSeed>);
    fn generate(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Result<ProtoChunk, GeneratorError>;
    fn decorate(
        &self,
        worker: &mut WorkerState,
        region: &mut [ProtoChunk; 9],
    ) -> Result<DecorateStats, GeneratorError>;
    fn data(&self) -> &Arc<GeneratorData>;
    /// What the shared caches hold, for `horizon-ctl memory`.
    fn cache_census(&self) -> CacheCensus {
        CacheCensus::default()
    }
    /// Empty the caches that only spare work ([`OverworldGenerator::release_caches`]).
    fn release_caches(&self) {}
    /// The exact `end_island_decorated` origins in a chunk, without terrain.
    fn end_island_origins(&self, chunk: ChunkPos) -> Vec<[i32; 3]>;
    fn sea_level(&self) -> i32;
    /// The level built again under `seed`, when it has a recipe.
    fn reseeded(&self, seed: i64) -> Option<Result<OverworldGenerator, GeneratorError>>;
    /// [`OverworldGenerator::sibling`].
    fn sibling(&self) -> Arc<dyn SeededPipeline>;
    /// A mod's terrain's answer for the chunk at `pos`: whether it gets vanilla's creature packs.
    fn mod_mobs_at(&self, pos: ChunkPos) -> Option<bool>;
    /// `NoiseGeneratorSettings.disableMobGeneration`, which
    /// `NoiseBasedChunkGenerator.spawnOriginalMobs` reads.
    fn disable_mob_generation(&self) -> bool;
    /// Whether the level is superflat (`FlatLevelSource`), whose `spawnOriginalMobs` places
    /// nothing.
    fn flat(&self) -> bool;
    /// Whether the level is superflat with `features` off: its biome's own features, trees
    /// among them, never decorate it.
    fn flat_without_features(&self) -> bool;
    /// The level's build range (minimum Y, height).
    fn level(&self) -> (i32, i32);
    fn surface_sample(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        spans: Option<&mut Vec<(i32, i32, BlockStateId)>>,
    ) -> Option<SurfaceSample>;
    fn lod_grid(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        width: i32,
        side: usize,
        approximate: bool,
    ) -> Result<Vec<LodColumn>, GeneratorError>;
    fn structure_starts(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>>;
    /// The starts whose pieces reach chunk `pos` (STRUCTURE_REFERENCES).
    fn structure_references(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>>;
    /// `structure_starts` from the cache alone: None when they aren't cached.
    fn cached_structure_starts(
        &self,
        pos: ChunkPos,
    ) -> Option<Vec<Arc<super::structure::start::StructureStart>>>;
    /// `Structure.generate` for one structure in one chunk (`/place
    /// structure`), outside any structure set's placement.
    fn structure_start(
        &self,
        worker: &mut WorkerState,
        structure: &str,
        chunk: ChunkPos,
    ) -> Option<Arc<super::structure::start::StructureStart>>;
    fn unsupported_features(&self) -> Vec<(String, String)>;
    fn use_saved_start(
        &self,
        worker: &mut WorkerState,
        chunk: ChunkPos,
        structure: &str,
        pieces: &[serde_json::Value],
    ) -> Result<(), String>;
    fn forget_structure_starts(&self);
    fn ring_positions(
        &self,
        worker: &mut WorkerState,
        set: &str,
        keep_searching: &dyn Fn() -> bool,
    ) -> Option<Vec<ChunkPos>>;
    /// The structures whose random-spread set may start in `chunk`, each with whether a
    /// search's start check lets it start there.
    #[cfg(test)]
    fn may_start_answers(
        &self,
        _worker: &mut WorkerState,
        _chunk: ChunkPos,
    ) -> Vec<(String, bool)> {
        Vec::new()
    }
    fn spawn_position(&self) -> Result<[i32; 2], GeneratorError>;
    fn region_random(&self, center: ChunkPos) -> Box<dyn super::structure::legacy::PieceRandom>;
    fn locate(
        &self,
        worker: &mut WorkerState,
        names: &[String],
        from: [i32; 3],
        radius: i32,
        skip: &dyn Fn(&str, ChunkPos) -> bool,
    ) -> Option<(String, [i32; 3])>;
    /// The chunks an older version generated, for `Blender.of`.
    fn set_old_world(&self, world: Arc<dyn super::blending::OldWorld>);
    /// Optional server salt mixed into placed-feature decoration seeding (`0` = vanilla).
    fn set_feature_seed_salt(&self, salt: i64);
    fn feature_seed_salt(&self) -> i64;
    /// `NoiseBasedChunkGenerator.addDebugScreenInfo`.
    fn debug_density_facts(&self, feet: [i32; 3]) -> Vec<(String, String)>;
    /// `BiomeSource.addDebugInfo`.
    fn debug_climate_facts(&self, feet: [i32; 3]) -> Vec<(String, String)>;
    fn find_closest_biome(
        &self,
        worker: &mut WorkerState,
        search: &BiomeSearch<'_>,
    ) -> Option<(String, [i32; 3])>;
    /// `BiomeSource.getNoiseBiome` at each quart position (unloaded chunks).
    fn noise_biomes(&self, worker: &mut WorkerState, quarts: &[[i32; 3]]) -> Vec<Option<String>>;
    fn jigsaw_pieces(
        &self,
        worker: &mut WorkerState,
        query: &JigsawQuery<'_>,
    ) -> Option<JigsawPieces>;
}
impl<R: RandomSource + 'static> SeededPipeline for Pipeline<R>
where
    R::Positional: Clone + Send + Sync,
{
    fn generate(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Result<ProtoChunk, GeneratorError> {
        Pipeline::generate(self, worker, pos)
    }
    fn decorate(
        &self,
        worker: &mut WorkerState,
        region: &mut [ProtoChunk; 9],
    ) -> Result<DecorateStats, GeneratorError> {
        // A chunk a declining generator owns that asks for no features places no biome features:
        // its structure pieces alone, or nothing.
        let owned_without_features = self.mod_terrain.as_ref().and_then(|terrain| {
            terrain
                .owned_without_features(region[4].position())
                .then_some(terrain.stages_at(region[4].position()).structures)
        });
        let decoration = match owned_without_features {
            Some(true) => &self.decoration_pieces,
            Some(false) => &None,
            None => &self.decoration,
        };
        match decoration {
            Some(decoration) => {
                let mut random = self.region_random_at(region[4].position());
                decoration.decorate(
                    &self.data,
                    self.seed,
                    self.feature_seed_salt
                        .load(std::sync::atomic::Ordering::Relaxed),
                    self.dimension.as_deref(),
                    self.generation(),
                    worker,
                    region,
                    &mut random,
                    self.structures.as_ref(),
                )
            }
            // A mod's level that asks for neither structures nor features has nothing to place.
            None if self.mod_terrain.is_some() => {
                region[4]
                    .terrain
                    .update_retro_gen_status(PreLightChunkStage::Features.status());
                region[4]
                    .terrain
                    .set_generation_stage(PreLightChunkStage::Features);
                region[4].set_decorated();
                Ok(DecorateStats::default())
            }
            None => Err(resource("decoration resources were not loaded")),
        }
    }
    fn data(&self) -> &Arc<GeneratorData> {
        &self.data
    }
    fn release_caches(&self) {
        self.biome_cache.clear();
        self.lattice_cache.clear();
        self.surface_levels.clear();
        self.carver_cache.clear();
    }
    fn cache_census(&self) -> CacheCensus {
        let (biome_chunks, biome_bytes) = self.biome_cache.census();
        let (start_chunks, start_lists) = self
            .structures
            .as_ref()
            .map_or((0, 0), |s| s.start_census());
        CacheCensus {
            biome_chunks,
            biome_bytes,
            carver_entries: self.carver_cache.len(),
            start_chunks,
            start_lists,
        }
    }
    fn end_island_origins(&self, chunk: ChunkPos) -> Vec<[i32; 3]> {
        let Some(decoration) = &self.decoration else {
            return Vec::new();
        };
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let mut context = SamplerContext::cached();
        let feature_seed = self.seed
            ^ self
                .feature_seed_salt
                .load(std::sync::atomic::Ordering::Relaxed);
        decoration.origins(feature_seed, chunk, |position| {
            let quart = [position[0] >> 2, position[1] >> 2, position[2] >> 2];
            resolver.sample(&mut context, quart).ok() == Some("minecraft:small_end_islands")
        })
    }
    fn sea_level(&self) -> i32 {
        self.settings.sea_level
    }
    fn sibling(&self) -> Arc<dyn SeededPipeline> {
        Arc::new(Pipeline {
            core: self.core.clone(),
            structures: self
                .structures
                .as_ref()
                .map(super::generator_structures::StructureState::sibling),
            manual_structures: std::sync::OnceLock::new(),
            // The shared biome cache holds biomes blended with it.
            old_world: self.old_world.clone(),
        })
    }
    fn reseeded(&self, seed: i64) -> Option<Result<OverworldGenerator, GeneratorError>> {
        let recipe = self.recipe.get()?;
        let built = OverworldGenerator::from_stem(
            self.data.clone(),
            seed,
            &recipe.stem,
            recipe.with_structures,
            recipe.regions.clone(),
            None,
            recipe.coordinate_map.clone(),
            recipe.dimension.as_deref(),
        );
        let salt = self
            .feature_seed_salt
            .load(std::sync::atomic::Ordering::Relaxed);
        Some(built.map(|generator| {
            let generator = match &recipe.dimension {
                Some(dimension) => generator.with_chunk_shaper(dimension, seed),
                None => generator,
            };
            if salt != 0 {
                generator.set_feature_seed_salt(salt);
            }
            if let Some(selector) = self
                .structures
                .as_ref()
                .and_then(|s| s.registry.spread_seed.get())
            {
                generator.set_spread_seed(selector.clone());
            }
            generator
        }))
    }
    fn mod_mobs_at(&self, pos: ChunkPos) -> Option<bool> {
        self.mod_terrain
            .as_ref()
            .map(|terrain| terrain.mobs_at(pos))
    }
    fn disable_mob_generation(&self) -> bool {
        self.settings.disable_mob_generation
    }
    fn flat(&self) -> bool {
        self.flat.is_some()
    }
    fn flat_without_features(&self) -> bool {
        self.flat.as_ref().is_some_and(|flat| !flat.features)
    }
    fn level(&self) -> (i32, i32) {
        (self.settings.level_min_y, self.settings.level_height)
    }
    fn structure_references(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>> {
        match &self.structures {
            Some(structures) => structures.references(
                &mut StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                },
                pos,
            ),
            None => Vec::new(),
        }
    }
    fn structure_starts(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>> {
        match &self.structures {
            Some(structures) => structures
                .starts_at(
                    &mut StructureQueries {
                        pipeline: self,
                        worker,
                        valid: BTreeSet::new(),
                    },
                    pos,
                )
                .to_vec(),
            None => Vec::new(),
        }
    }
    fn cached_structure_starts(
        &self,
        pos: ChunkPos,
    ) -> Option<Vec<Arc<super::structure::start::StructureStart>>> {
        match &self.structures {
            Some(structures) => structures
                .cached_starts_at(pos)
                .map(|starts| starts.to_vec()),
            None => Some(Vec::new()),
        }
    }
    fn structure_start(
        &self,
        worker: &mut WorkerState,
        structure: &str,
        chunk: ChunkPos,
    ) -> Option<Arc<super::structure::start::StructureStart>> {
        self.placement_structures()?
            .structure_start(
                &mut StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                },
                structure,
                chunk,
            )
            .map(Arc::new)
    }
    fn unsupported_features(&self) -> Vec<(String, String)> {
        self.decoration
            .as_ref()
            .map(|decoration| decoration.unsupported())
            .unwrap_or_default()
    }
    fn use_saved_start(
        &self,
        worker: &mut WorkerState,
        chunk: ChunkPos,
        structure: &str,
        pieces: &[serde_json::Value],
    ) -> Result<(), String> {
        let structures = (self.structures.as_ref()).ok_or("structures were not loaded")?;
        let mut queries = StructureQueries {
            pipeline: self,
            worker,
            valid: BTreeSet::new(),
        };
        structures.use_saved_start(&mut queries, chunk, structure, pieces)
    }
    fn set_saved_starts(&self, source: Arc<SavedStructureStarts>) {
        if let Some(structures) = &self.structures {
            structures.set_saved_starts(source);
        }
    }
    fn set_piece_filter(&self, shaper: Arc<dyn horizon_core::chunk_shape::ChunkShaper>) {
        if let Some(structures) = &self.structures {
            structures.set_piece_filter(shaper);
        }
    }
    fn set_spread_seed(&self, selector: std::sync::Arc<dyn super::structure::start::SpreadSeed>) {
        if let Some(structures) = &self.structures {
            let _ = structures.registry.spread_seed.set(selector);
        }
    }
    fn forget_structure_starts(&self) {
        if let Some(structures) = &self.structures {
            structures.forget_starts();
        }
    }
    #[cfg(test)]
    fn may_start_answers(&self, worker: &mut WorkerState, chunk: ChunkPos) -> Vec<(String, bool)> {
        match &self.structures {
            Some(structures) => structures.may_start_answers(
                &mut StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                },
                chunk,
            ),
            None => Vec::new(),
        }
    }
    fn ring_positions(
        &self,
        worker: &mut WorkerState,
        set: &str,
        keep_searching: &dyn Fn() -> bool,
    ) -> Option<Vec<ChunkPos>> {
        self.structures.as_ref()?.ring_positions(
            &mut StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            },
            set,
            keep_searching,
        )
    }
    fn region_random(&self, center: ChunkPos) -> Box<dyn super::structure::legacy::PieceRandom> {
        Box::new(self.region_random_at(center))
    }
    fn spawn_position(&self) -> Result<[i32; 2], GeneratorError> {
        self.spawn_column()
    }
    fn locate(
        &self,
        worker: &mut WorkerState,
        names: &[String],
        from: [i32; 3],
        radius: i32,
        skip: &dyn Fn(&str, ChunkPos) -> bool,
    ) -> Option<(String, [i32; 3])> {
        self.structures.as_ref()?.locate(
            &mut StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            },
            names,
            from,
            radius,
            skip,
        )
    }
    fn set_old_world(&self, world: Arc<dyn super::blending::OldWorld>) {
        let _ = self.old_world.set(world);
    }
    fn set_feature_seed_salt(&self, salt: i64) {
        self.feature_seed_salt
            .store(salt, std::sync::atomic::Ordering::Relaxed);
    }
    fn feature_seed_salt(&self) -> i64 {
        self.feature_seed_salt
            .load(std::sync::atomic::Ordering::Relaxed)
    }
    /// `NoiseBasedChunkGenerator.addDebugScreenInfo`: the labelled values of
    /// the settings' `debug_functions` at `feet`, three decimals each.
    fn debug_density_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        let mut context = SamplerContext::cached();
        self.debug_density
            .iter()
            .map(|(label, sampler)| {
                let value = sampler.sample_value(&mut context, feet).ok()?;
                Some((label.to_string(), format!("{:.3}", f64::from(value))))
            })
            .collect::<Option<_>>()
            .unwrap_or_default()
    }
    /// `BiomeSource.addDebugInfo`: a multi-noise source's biome builder bands
    /// (`MultiNoiseBiomeSource.addDebugInfo`), the climate sampled at the
    /// feet's quart with a caching context; the other sources add nothing.
    fn debug_climate_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        if !matches!(
            self.source,
            ResolvedBiomeSource::MultiNoise(_) | ResolvedBiomeSource::Regions(_)
        ) {
            return Vec::new();
        }
        let quart = feet.map(|v| v >> 2);
        self.climate
            .sample(&mut SamplerContext::cached(), quart)
            .map_or_else(
                |_| Vec::new(),
                |target| {
                    super::climate::biome_builder_facts(target)
                        .map(|(name, value)| (name.to_owned(), value))
                        .into()
                },
            )
    }
    fn find_closest_biome(
        &self,
        worker: &mut WorkerState,
        search: &BiomeSearch<'_>,
    ) -> Option<(String, [i32; 3])> {
        // BiomeSource.findClosestBiome3d.
        let candidates: BTreeSet<&str> = self
            .source
            .possible_biomes()
            .into_iter()
            .filter(|name| (search.allowed)(name))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let ys = out_from_origin(
            search.origin[1],
            search.min_y + 1,
            search.max_y + 1,
            search.vertical,
        );
        let radius = search.radius.div_euclid(search.horizontal);
        for [sx, sz] in spiral_around(radius) {
            let x = search.origin[0].wrapping_add(sx.wrapping_mul(search.horizontal));
            let z = search.origin[2].wrapping_add(sz.wrapping_mul(search.horizontal));
            for &y in &ys {
                let quart = [x >> 2, y >> 2, z >> 2];
                let Ok(name) = resolver.sample(&mut worker.carver_context, quart) else {
                    continue;
                };
                if candidates.contains(name) {
                    return Some((name.to_owned(), [x, y, z]));
                }
            }
        }
        None
    }
    fn surface_sample(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        mut spans: Option<&mut Vec<(i32, i32, BlockStateId)>>,
    ) -> Option<SurfaceSample> {
        let mut top = None;
        let mut water = None;
        let mut below = 0;
        let mut surface_complete = false;
        let mut visit = |y, state| {
            let properties = self.data.states.get(state);
            if let Some(spans) = spans.as_mut()
                && !properties.is_air()
            {
                if let Some((min, _, previous)) = spans.last_mut()
                    && *min == y + 1
                    && *previous == state
                {
                    *min = y;
                } else {
                    spans.push((y, y + 1, state));
                }
            }
            if surface_complete {
                return false;
            }
            if properties.is_air() || properties.has_fluid() {
                if top.is_some() {
                    surface_complete = true;
                    return spans.is_none();
                }
                if properties.has_fluid() {
                    water.get_or_insert((y + 1, state));
                } else {
                    // Match the material traversal's water reset across air gaps.
                    water = None;
                }
            } else {
                top.get_or_insert((y + 1, state));
                below += 1;
            }
            false
        };
        self.noise_column(worker, x, z, &mut visit);
        let (height, state) = top?;
        // A superflat surface is its top layer, with its one biome.
        if self.flat.is_some() {
            let biome = self
                .source
                .possible_biomes()
                .into_iter()
                .find_map(|name| self.data.biome_id(name))?;
            return Some(SurfaceSample {
                height,
                state,
                water,
                biome,
                snows: false,
            });
        }
        let y = height - 1;
        let position = BlockPos::new(x, y, z);
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        // Use a fresh bounded context: far samples must not grow the chunk/structure caches.
        let mut biome_context = SamplerContext::default();
        let biome = resolver
            .sample(&mut biome_context, self.zoom.quart_at_block(position))
            .ok()?;
        let biome = self.data.biome_id(biome)?;
        let volume = DensityVolume::new([1; 3], [x, y, z], [1; 3]).ok()?;
        let queries = SurfaceQueries {
            pipeline: self,
            temperatures: &mut worker.temperatures,
            biome: Biomes::Resolver(&mut resolver, &mut biome_context),
            uniform_biomes: None,
            grid: None,
            possible_ids: None,
        };
        let sources = MaterialDensitySources::new(
            queries,
            volume,
            self.preliminary.clone(),
            SamplerContext::default(),
        )
        .ok()?;
        let mut material =
            MaterialConditions::<R, _>::new(self.generation(), self.root.clone(), sources);
        let rule = material.add_rule(self.rule.clone()).ok()?;
        // shortcut: distant surfaces omit slope rules and column extensions; nearby chunks provide full terrain.
        material.update_xz(x, z, 0, 0);
        material.update_y(1, below, water.map_or(i32::MIN, |(height, _)| height), y);
        let state = material.try_apply(rule, position).ok()?.unwrap_or(state);
        if let Some(spans) = spans
            && let Some(index) = spans.iter().position(|&(min, max, _)| min <= y && y < max)
            && spans[index].2 != state
        {
            let (min, max, _) = spans[index];
            if min == y {
                spans[index].2 = state;
            } else {
                spans[index].1 = y;
                spans.insert(index, (y, max, state));
            }
        }
        drop(material);
        let mut sample = SurfaceSample {
            height,
            state,
            water,
            biome,
            snows: false,
        };
        sample.snows = self.snows_on(worker, &sample, x, z);
        Some(sample)
    }
    fn lod_grid(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        width: i32,
        side: usize,
        approximate: bool,
    ) -> Result<Vec<LodColumn>, GeneratorError> {
        if width <= 0 || side == 0 || side > 64 {
            return Err(resource("far sample dimensions"));
        }
        // A superflat world's columns are its layers: the surface sample, and its spans.
        if self.flat.is_some() {
            let mut columns = Vec::with_capacity(side * side);
            for dz in 0..side {
                for dx in 0..side {
                    let (wx, wz) = (x + dx as i32 * width, z + dz as i32 * width);
                    let mut spans = Vec::new();
                    let sample =
                        SeededPipeline::surface_sample(self, worker, wx, wz, Some(&mut spans));
                    columns.push((sample, spans));
                }
            }
            return Ok(columns);
        }
        let mut geometry = Vec::with_capacity(side * side);
        // The coarse and band passes below share the 2D (x/z-only) parts.
        let mut context = if approximate {
            SamplerContext::sparse().with_planes()
        } else {
            SamplerContext::sparse()
        };
        let (min, height) = (self.settings.noise_min_y, self.settings.noise_height);
        let step_xz = width.max(4);
        let ox = x.div_euclid(4) * 4;
        let oz = z.div_euclid(4) * 4;
        let nx = ((x - ox + (side as i32 - 1) * width + step_xz - 1) / step_xz) + 1;
        let nz = ((z - oz + (side as i32 - 1) * width + step_xz - 1) / step_xz) + 1;
        // Reduced far detail: how many blocks down surface rules paint a far
        // column. Vanilla's rules reach eight blocks (dirt under grass, sand
        // under a beach, powder snow over a peak), but a tile this wide draws
        // at most a block or two of each column's vertical face, so painting
        // the six below it is work no view resolves. Depth 1 is always painted,
        // so the surface the tile shows -- its height, its top state, its
        // biome -- is exactly what Full detail gives; only the interior of a
        // span, seen on a cliff, loses its vanilla material. Narrow tiles keep
        // all eight: their faces are tall enough in view to show them.
        let material_depth = if approximate && width >= 16 { 2 } else { 8 };
        // Approximate: cells many blocks wide keep their interpolated shape on
        // a coarser vertical lattice, for a fraction of the density work.
        let step_y = match width {
            _ if !approximate => 8,
            ..32 => 8,
            32..128 => 16,
            _ => 32,
        };
        let final_density = self.router.get(RouterField::FinalDensity);
        // Approximate: far tiles show the surface, so find its band on a
        // coarse lattice (its points are the fine lattice's), then sample the
        // fine lattice only inside it. Most of a tall world's column is sky or
        // deep rock. Parts thinner than the coarse step above an air sample
        // (floating islands, overhang lips) can be missed; below the band, a
        // column is one span of the default block.
        let (band_min, band_max) = if approximate {
            const COARSE: i32 = 64;
            let coarse_layers = (height + COARSE - 1) / COARSE + 1;
            let coarse = DensityVolume::new(
                [nx, coarse_layers, nz],
                [ox, min, oz],
                [step_xz, COARSE, step_xz],
            )
            .map_err(stage("far density"))?;
            let mut coarse_densities = vec![0.; coarse.size()];
            final_density
                .sample_volume(&mut context, &mut coarse_densities, coarse)
                .map_err(stage("far density"))?;
            let (mut lowest, mut highest) = (i32::MAX, i32::MIN);
            for iz in 0..nz as usize {
                for ix in 0..nx as usize {
                    let solid = (0..coarse_layers as usize)
                        .rev()
                        .find(|&iy| coarse_densities[coarse.index([ix, iy, iz]).unwrap()] > 0.);
                    if let Some(iy) = solid {
                        let y = min + iy as i32 * COARSE;
                        lowest = lowest.min(y - COARSE);
                        highest = highest.max(y + 2 * COARSE);
                    }
                }
            }
            if lowest > highest {
                (min, min + height)
            } else {
                let lowest = lowest.max(min);
                (
                    min + (lowest - min) / step_y * step_y,
                    highest
                        .max(self.settings.sea_level + COARSE)
                        .min(min + height),
                )
            }
        } else {
            (min, min + height)
        };
        let ny = (band_max - band_min + step_y - 1) / step_y + 1;
        let volume =
            DensityVolume::new([nx, ny, nz], [ox, band_min, oz], [step_xz, step_y, step_xz])
                .map_err(stage("far density"))?;
        let mut densities = vec![0.; volume.size()];
        final_density
            .sample_volume(&mut context, &mut densities, volume)
            .map_err(stage("far density"))?;
        let aquifer = DisabledAquifer::new(
            self.picker,
            self.data.registry.default_state("minecraft:air").unwrap(),
        );
        // Interpolate the supplied lattice, never the physical bounding volume.
        let value = |wx: i32, iy: usize, wz: i32| {
            let rx = (wx - ox) as f32 / step_xz as f32;
            let rz = (wz - oz) as f32 / step_xz as f32;
            let ix = rx.floor() as usize;
            let iz = rz.floor() as usize;
            let at = |dx: usize, dz: usize| {
                densities[volume
                    .index([
                        (ix + dx).min(nx as usize - 1),
                        iy,
                        (iz + dz).min(nz as usize - 1),
                    ])
                    .unwrap()]
            };
            let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
            mix(
                mix(at(0, 0), at(1, 0), rx - ix as f32),
                mix(at(0, 1), at(1, 1), rx - ix as f32),
                rz - iz as f32,
            )
        };
        // Columns between lattice points whose corners stand far apart in height are sampled on
        // their own: the chunk generator evaluates the parts of the graph outside `interpolated`
        // at each block, so a step there (a cliff, a mod's wall) blended across a lattice 4 blocks
        // wide drew up to 3 columns of terrain that chunks don't have, or left out ones they do.
        // Sampling every column instead cost a hundred times as much (`lod_grid_bench`, level 0:
        // 2.6 ms a tile against 261); this costs only where the corners differ, and only in the
        // layers between the lowest and highest corner's surface, where the step can be.
        let lattice_top = |ix: usize, iz: usize| {
            (0..ny as usize)
                .rev()
                .find(|&iy| densities[volume.index([ix, iy, iz]).unwrap()] > 0.)
                .map_or(i32::MIN, |iy| iy as i32 * step_y)
        };
        let tops: Vec<i32> = (0..nz as usize)
            .flat_map(|iz| (0..nx as usize).map(move |ix| (ix, iz)))
            .map(|(ix, iz)| lattice_top(ix, iz))
            .collect();
        // The lattice layers to sample on their own, if any.
        let steep = |wx: i32, wz: i32| -> Option<(usize, usize)> {
            if (wx - ox) % step_xz == 0 && (wz - oz) % step_xz == 0 {
                return None;
            }
            let ix = ((wx - ox) / step_xz) as usize;
            let iz = ((wz - oz) / step_xz) as usize;
            let corner = |dx: usize, dz: usize| {
                tops[(iz + dz).min(nz as usize - 1) * nx as usize + (ix + dx).min(nx as usize - 1)]
            };
            let corners = [corner(0, 0), corner(1, 0), corner(0, 1), corner(1, 1)];
            let (low, high) = (
                *corners.iter().min().unwrap(),
                *corners.iter().max().unwrap(),
            );
            // Tops sit on the lattice, so a step of two layers (16 blocks) already shows.
            if i64::from(high) - i64::from(low) < i64::from(2 * step_y) {
                return None;
            }
            // The column's surface lies between the lowest corner's top layer and the layer above
            // the highest one's: the layers whose values place it.
            let layer = |top: i32| (top.max(0) / step_y) as usize;
            let last = ny as usize - 1;
            Some((layer(low), (layer(high) + 1).min(last)))
        };
        let mut own = vec![0.; ny as usize];
        let mut profile = vec![0.; ny as usize];
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let mut biome_context = SamplerContext::cached();
        let mut biome_memo = BiomeMemo {
            biomes: FxHashMap::default(),
            // Columns `width` blocks apart are width / 4 quarts apart; cells
            // stop at 64 blocks (wider ones moved a third of level 6's biomes).
            cell: if approximate && width >= 4 {
                width.min(16)
            } else {
                0
            },
        };
        for dz in 0..side {
            for dx in 0..side {
                let (wx, wz) = (x + dx as i32 * width, z + dz as i32 * width);
                let mut top = None;
                let mut water = None;
                let mut below = 0;
                let mut complete = false;
                let mut spans: Vec<(i32, i32, BlockStateId)> = Vec::new();
                for (iy, density) in profile.iter_mut().enumerate() {
                    *density = value(wx, iy, wz);
                }
                if let Some((lo, hi)) = steep(wx, wz) {
                    let layers = hi - lo + 1;
                    let column = DensityVolume::new(
                        [1, layers as i32, 1],
                        [wx, band_min + lo as i32 * step_y, wz],
                        [1, step_y, 1],
                    )
                    .map_err(stage("far density"))?;
                    final_density
                        .sample_volume(&mut context, &mut own[..layers], column)
                        .map_err(stage("far density"))?;
                    profile[lo..=hi].copy_from_slice(&own[..layers]);
                }
                for y in (band_min..band_max).rev() {
                    let iy = ((y - band_min) / step_y) as usize;
                    let alpha = ((y - band_min) % step_y) as f32 / step_y as f32;
                    let density = profile[iy] + (profile[iy + 1] - profile[iy]) * alpha;
                    let state = aquifer
                        .compute_substance([wx, y, wz], f64::from(density))
                        .unwrap_or(self.settings.default_block);
                    let properties = self.data.states.get(state);
                    if !properties.is_air() {
                        if let Some((min, _, old)) = spans.last_mut()
                            && *min == y + 1
                            && *old == state
                        {
                            *min = y;
                        } else {
                            spans.push((y, y + 1, state));
                        }
                    }
                    if !complete {
                        if properties.is_air() || properties.has_fluid() {
                            if top.is_some() {
                                complete = true;
                            } else if properties.has_fluid() {
                                water.get_or_insert((y + 1, state));
                            } else {
                                water = None;
                            }
                        } else {
                            top.get_or_insert((y + 1, state));
                            below += 1;
                        }
                    }
                }
                if band_min > min {
                    let fill = self.settings.default_block;
                    if top.is_some() && !complete {
                        below += band_min - min;
                    }
                    match spans.last_mut() {
                        Some((low, _, state)) if *low == band_min && *state == fill => *low = min,
                        _ => spans.push((min, band_min, fill)),
                    }
                }
                // Void cells still need a biome: the End's small islands are
                // features over the void, and their biome is 2D there.
                let biome = if let Some((height, _)) = top {
                    memo_biome(
                        &self.data,
                        &mut resolver,
                        &mut biome_context,
                        &mut biome_memo,
                        self.zoom.quart_at_block(BlockPos::new(wx, height - 1, wz)),
                    )
                    .map_err(stage("far biome"))?
                } else {
                    BiomeId(0)
                };
                geometry.push((top, water, below, spans, biome));
            }
        }
        if geometry.iter().all(|column| column.0.is_none()) {
            return Ok(geometry
                .into_iter()
                .map(|(_, _, _, spans, _)| (None, spans))
                .collect());
        }
        let volume =
            DensityVolume::new([1; 3], [x, 0, z], [1; 3]).map_err(stage("far material"))?;
        let queries = SurfaceQueries {
            pipeline: self,
            temperatures: &mut worker.temperatures,
            biome: Biomes::Memo(&mut resolver, &mut biome_context, &mut biome_memo),
            uniform_biomes: None,
            grid: None,
            possible_ids: None,
        };
        let sources = MaterialDensitySources::new(
            queries,
            volume,
            self.preliminary.clone(),
            SamplerContext::cached(),
        )
        .map_err(stage("far material"))?;
        let mut material =
            MaterialConditions::<R, _>::new(self.generation(), self.root.clone(), sources);
        let rule = material
            .add_rule(self.rule.clone())
            .map_err(stage("far material"))?;
        let mut result = Vec::with_capacity(side * side);
        for (index, (top, water, below, mut spans, biome)) in geometry.into_iter().enumerate() {
            let (wx, wz) = (
                x + (index % side) as i32 * width,
                z + (index / side) as i32 * width,
            );
            let Some((height, mut state)) = top else {
                result.push((None, spans));
                continue;
            };
            material.update_xz(wx, wz, 0, 0);
            for depth in 1..=below.min(material_depth) {
                let y = height - depth;
                material.update_y(
                    depth,
                    below - depth + 1,
                    water.map_or(i32::MIN, |(height, _)| height),
                    y,
                );
                let Some(index) = spans.iter().position(|&(min, max, _)| min <= y && y < max)
                else {
                    continue;
                };
                let (min, max, old) = spans[index];
                let painted = material
                    .try_apply(rule, BlockPos::new(wx, y, wz))
                    .map_err(stage("far material"))?
                    .unwrap_or(old);
                if depth == 1 {
                    state = painted;
                }
                if old == painted {
                    continue;
                }
                let mut replacement = Vec::with_capacity(3);
                if y + 1 < max {
                    replacement.push((y + 1, max, old));
                }
                replacement.push((y, y + 1, painted));
                if min < y {
                    replacement.push((min, y, old));
                }
                spans.splice(index..=index, replacement);
            }
            result.push((
                Some(SurfaceSample {
                    height,
                    state,
                    water,
                    biome,
                    snows: false,
                }),
                spans,
            ));
        }
        drop(material);
        for (index, (sample, _)) in result.iter_mut().enumerate() {
            if let Some(sample) = sample {
                let wx = x + (index % side) as i32 * width;
                let wz = z + (index / side) as i32 * width;
                sample.snows = self.snows_on(worker, sample, wx, wz);
            }
        }
        Ok(result)
    }
    fn noise_biomes(&self, worker: &mut WorkerState, quarts: &[[i32; 3]]) -> Vec<Option<String>> {
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        quarts
            .iter()
            .map(|&quart| {
                resolver
                    .sample(&mut worker.carver_context, quart)
                    .ok()
                    .map(str::to_owned)
            })
            .collect()
    }
    fn jigsaw_pieces(
        &self,
        worker: &mut WorkerState,
        query: &JigsawQuery<'_>,
    ) -> Option<JigsawPieces> {
        // JigsawPlacement.generateJigsaw: addPieces with no heightmap
        // projection, MaxDistance(128), no aliases, no padding and
        // waterlogging applied. The pieces draw from the GenerationContext's
        // random, seeded from the level seed and the position's chunk, not
        // from the level random.
        let structures = self.placement_structures()?;
        let mut random = horizon_core::random::WorldgenRandom::new(LegacyRandom::new(0));
        random.set_large_feature_seed(self.seed, query.position[0] >> 4, query.position[2] >> 4);
        let aliases = BTreeMap::new();
        let config = super::structure::jigsaw::JigsawConfig {
            start_pool: query.pool,
            start_jigsaw: Some(query.target),
            max_depth: query.max_depth,
            use_expansion_hack: false,
            project_to: None,
            max_distance: [128, 128],
            aliases: &aliases,
            padding: [0, 0],
            waterlogging: true,
        };
        let (_, pieces) = super::structure::jigsaw::assemble(
            &config,
            &mut StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            },
            &structures.registry.pools,
            &structures.resources,
            &structures.bindings,
            &mut random,
            query.position,
        )?;
        Some(JigsawPieces {
            pieces,
            resources: structures.resources.clone(),
        })
    }
}

mod flat;
mod mod_terrain;
mod queries;
use flat::FlatLayers;
pub use flat::FlatSettings;
pub use queries::{
    BiomeSearch, DecorateStats, JigsawPieces, JigsawQuery, out_from_origin, spiral_around,
};

/// A seed-bound generator for one dimension, shareable across worker threads.
#[derive(Clone)]
pub struct OverworldGenerator {
    pipeline: Arc<dyn SeededPipeline>,
    /// The noise range the settings asked for and the build height's part
    /// of it that generates, when they differ.
    noise_clamped: Option<(NoiseSettings, NoiseSettings)>,
    /// What a mod lays over each finished chunk (`chunk_shaper::chunk_shaper_for`).
    chunk_shaper: Option<Arc<dyn horizon_core::chunk_shape::ChunkShaper>>,
}
impl OverworldGenerator {
    /// What a mod lays over each chunk this generator finishes, before it is lit, saved or sent
    /// (`chunk_shaper::chunk_shaper_for`); the caller applies it with [`ProtoChunk::shape`].
    pub fn chunk_shaper(&self) -> Option<&Arc<dyn horizon_core::chunk_shape::ChunkShaper>> {
        self.chunk_shaper.as_ref()
    }
    /// `sample` (column `x`, `z` as [`GeneratorWorker::surface_sample`] read it) with the chunk
    /// shaper's runs laid over it, as the finished chunk has them: the highest solid block is the
    /// surface and fluid over it the water. `None` when the shaped column holds no solid block.
    /// Where a run of air cuts into the ground, the ground it bares below is taken to be of the
    /// generator's surface block: the sample says nothing of the blocks under its surface.
    pub fn shaped_surface(&self, x: i32, z: i32, sample: SurfaceSample) -> Option<SurfaceSample> {
        let Some(shaper) = &self.chunk_shaper else {
            return Some(sample);
        };
        let data = self.data();
        // Runs as `ProtoChunk::shape` lays them: clipped to the level's build range, and none
        // where nothing of a run is inside it.
        let (floor, height) = self.pipeline.level();
        let ceiling = i64::from(floor) + i64::from(height);
        let mut runs = Vec::new();
        shaper.shape(x >> 4, z >> 4, &mut |run| {
            let bottom = i64::from(run.y).max(i64::from(floor));
            let top = (i64::from(run.y) + i64::from(run.height)).min(ceiling);
            if run.x == x
                && run.z == z
                && bottom < top
                && let Some(state) = data.registry.default_state(run.block)
            {
                runs.push((bottom as i32, top as i32, state));
            }
        });
        if runs.is_empty() {
            return Some(sample);
        }
        let air = data
            .registry
            .default_state("minecraft:air")
            .unwrap_or(BlockStateId(0));
        // Later runs go over earlier ones; below them, the generator's column.
        let block = |y: i32| {
            if let Some(&(_, _, state)) = runs.iter().rev().find(|(b, t, _)| (*b..*t).contains(&y))
            {
                return state;
            }
            match sample.water {
                _ if y < sample.height => sample.state,
                Some((top, water)) if y < top => water,
                _ => air,
            }
        };
        // The column is the same block between these heights: runs' ends and the sample's tops.
        let mut tops: Vec<i32> = runs.iter().flat_map(|&(b, t, _)| [t, b]).collect();
        tops.push(sample.height);
        tops.extend(sample.water.map(|(top, _)| top));
        tops.sort_unstable_by(|a, b| b.cmp(a));
        tops.dedup();
        // Nothing stands below the level's floor.
        let mut water = None;
        for top in tops.into_iter().filter(|&top| top > floor) {
            let state = block(top.saturating_sub(1));
            let properties = data.states.get(state);
            if properties.is_air() {
                // Fluid over air holds no surface under it.
                water = None;
            } else if properties.has_fluid() {
                water.get_or_insert((top, state));
            } else {
                return Some(SurfaceSample {
                    height: top,
                    state,
                    water,
                    biome: sample.biome,
                    snows: sample.snows,
                });
            }
        }
        None
    }
    /// The structure starts a chunk owns when they are cached already, else None: no save is
    /// read and nothing is built, for reads that may load no chunk.
    pub fn cached_structure_starts(
        &self,
        pos: ChunkPos,
    ) -> Option<Vec<Arc<super::structure::start::StructureStart>>> {
        self.pipeline.cached_structure_starts(pos)
    }
    /// Install before workers run, so every cache miss can consult the save before generation.
    pub fn set_saved_starts(&self, source: Arc<SavedStructureStarts>) {
        self.pipeline.set_saved_starts(source);
    }
    /// Install optional random-spread seed selection before workers run.
    pub fn set_spread_seed(
        &self,
        selector: std::sync::Arc<dyn super::structure::start::SpreadSeed>,
    ) {
        self.pipeline.set_spread_seed(selector);
    }
    /// What the shared caches hold, for `horizon-ctl memory`.
    pub fn cache_census(&self) -> CacheCensus {
        self.pipeline.cache_census()
    }
    /// Empty the chunk biome and carver biome caches, while nothing generates:
    /// they keep every chunk generated (up to 16384, 6 KB each) and only spare
    /// computing a chunk's biomes again. The biomes come out the same: the
    /// caches are emptied whole at their limit too.
    pub fn release_caches(&self) {
        self.pipeline.release_caches();
    }
    /// Drop the cached structure starts while no chunk near them is loaded (an empty server):
    /// a start is read again from the chunk that saved it, or built again from the seed.
    pub fn forget_structure_starts(&self) {
        self.pipeline.forget_structure_starts();
    }
    /// The chunks an older version generated, which new chunks blend with
    /// (`Blender.of`); set once, before chunks are generated.
    pub fn set_old_world(&self, world: Arc<dyn super::blending::OldWorld>) {
        self.pipeline.set_old_world(world);
    }
    /// Optional server salt mixed into placed-feature decoration seeding (`0` = vanilla).
    /// Set once before chunks are generated so newly generated chunks use salted feature RNG
    /// without altering terrain, biomes, or structures.
    pub fn set_feature_seed_salt(&self, salt: i64) {
        self.pipeline.set_feature_seed_salt(salt);
    }
    /// The active placed-feature decoration seed salt (`0` = vanilla).
    pub fn feature_seed_salt(&self) -> i64 {
        self.pipeline.feature_seed_salt()
    }
    /// The `minecraft:overworld` dimension of the `minecraft:normal` world preset.
    pub fn new(data: Arc<GeneratorData>, seed: i64) -> Result<Self, GeneratorError> {
        Self::for_dimension(data, seed, "minecraft:normal", "minecraft:overworld")
    }
    /// The overworld without structures (no starts, terrain adaptation or
    /// structure pieces), as in a world with structure generation disabled.
    pub fn without_structures(data: Arc<GeneratorData>, seed: i64) -> Result<Self, GeneratorError> {
        Self::build(data, seed, "minecraft:normal", "minecraft:overworld", false)
    }
    /// Any noise-generator dimension of a bundled world preset.
    pub fn for_dimension(
        data: Arc<GeneratorData>,
        seed: i64,
        preset: &str,
        dimension: &str,
    ) -> Result<Self, GeneratorError> {
        Self::build(data, seed, preset, dimension, true)
    }
    /// A dimension of a world preset, with or without structures (the
    /// world's `generate_structures`: without, no starts, terrain adaptation,
    /// structure pieces or structure locating).
    pub fn for_world(
        data: Arc<GeneratorData>,
        seed: i64,
        preset: &str,
        dimension: &str,
        structures: bool,
    ) -> Result<Self, GeneratorError> {
        Self::build(data, seed, preset, dimension, structures)
    }
    fn build(
        data: Arc<GeneratorData>,
        seed: i64,
        preset: &str,
        dimension: &str,
        with_structures: bool,
    ) -> Result<Self, GeneratorError> {
        Self::for_world_with_settings(data, seed, preset, dimension, with_structures, None, None)
    }
    /// A saved level stem supplies the generator and dimension type when no data
    /// pack replaces that dimension. Worlds without one use the preset's stem.
    /// `regions` is the dimension's saved region layout, if it has one.
    pub fn for_world_with_settings(
        data: Arc<GeneratorData>,
        seed: i64,
        preset: &str,
        dimension: &str,
        with_structures: bool,
        saved_stem: Option<&Value>,
        regions: Option<Arc<RegionLayout>>,
    ) -> Result<Self, GeneratorError> {
        let stem = if let Some(json) = data.dimensions.get(dimension) {
            serde_json::from_str(json)?
        } else if let Some(stem) = saved_stem {
            stem.clone()
        } else {
            let preset_json: Value = serde_json::from_str(
                data.world_presets
                    .get(preset)
                    .ok_or_else(|| GeneratorError::Missing("world preset", preset.to_owned()))?,
            )?;
            preset_json["dimensions"][dimension].clone()
        };
        checked_height(&data.dimension_types, &stem["type"])?;
        match stem["generator"]["type"].as_str() {
            Some("minecraft:noise") => {}
            // `FlatLevelSource`: a data pack's or mod's level stem may be superflat too.
            Some("minecraft:flat") => {
                return Self::flat_of_stem(data, seed, dimension, &stem, with_structures);
            }
            other => {
                return Err(resource(format!(
                    "{dimension}'s generator {} is neither minecraft:noise nor minecraft:flat",
                    other.unwrap_or("(none)")
                )));
            }
        }
        let coordinate_map = super::coordinate_map::coordinate_map_for(dimension, seed);
        Ok(Self::from_stem(
            data,
            seed,
            &stem,
            with_structures,
            regions,
            None,
            coordinate_map,
            Some(dimension),
        )?
        .with_chunk_shaper(dimension, seed))
    }
    /// This generator with level `dimension`'s chunk shaper (`chunk_shaper::chunk_shaper_for`),
    /// on the chunks it finishes and on its new structure starts. Every kind of level asks.
    pub(super) fn with_chunk_shaper(mut self, dimension: &str, seed: i64) -> Self {
        self.chunk_shaper = super::chunk_shaper::chunk_shaper_for(dimension, seed);
        if let Some(shaper) = &self.chunk_shaper {
            self.pipeline.set_piece_filter(shaper.clone());
        }
        self
    }
    /// The pipeline of level `stem` over its noise settings, with a mod's `terrain` in place of
    /// the noise when it has one.
    fn from_stem(
        data: Arc<GeneratorData>,
        seed: i64,
        stem: &Value,
        with_structures: bool,
        regions: Option<Arc<RegionLayout>>,
        terrain: Option<mod_terrain::ModTerrain>,
        coordinate_map: Option<Arc<dyn horizon_core::density::CoordinateMap>>,
        dimension: Option<&str>,
    ) -> Result<Self, GeneratorError> {
        let generator = &stem["generator"];
        // The level's build range: its dimension type's, a data pack's
        // over the vanilla one.
        let height = checked_height(&data.dimension_types, &stem["type"])?;
        let level = Some((height.min_y, height.height));
        let mut settings_json: Value = match &generator["settings"] {
            Value::String(name) => serde_json::from_str(
                data.settings
                    .get(name)
                    .ok_or_else(|| GeneratorError::Missing("noise settings", name.clone()))?,
            )?,
            inline => inline.clone(),
        };
        // NoiseSettings.clampToHeightAccessor: noise past the build height
        // (a data pack's taller terrain over a dimension type it left as it
        // was) fills only the part inside it.
        let mut noise_clamped = None;
        if let Some((level_min_y, level_height)) = level
            && let (Some(min_y), Some(height)) = (
                settings_json["noise"]["min_y"].as_i64(),
                settings_json["noise"]["height"].as_i64(),
            )
        {
            let noise = NoiseSettings::new(min_y as i32, height as i32);
            let clamped = noise.clamp_to_height(level_min_y, level_height);
            if clamped != noise {
                settings_json["noise"]["min_y"] = clamped.min_y.into();
                settings_json["noise"]["height"] = clamped.height.into();
                noise_clamped = Some((noise, clamped));
            }
        }
        let recipe = terrain.is_none().then(|| {
            Arc::new(Recipe {
                stem: stem.clone(),
                with_structures,
                regions: regions.clone(),
                coordinate_map: coordinate_map.clone(),
                dimension: dimension.map(str::to_owned),
            })
        });
        let pipeline: Arc<dyn SeededPipeline> = if settings_json["legacy_random_source"]
            .as_bool()
            .unwrap_or(false)
        {
            Arc::new(
                Pipeline::new_mapped(
                    data,
                    seed,
                    LegacyRandom::new(seed),
                    generator,
                    &settings_json,
                    with_structures,
                    level,
                    regions.as_deref(),
                    coordinate_map,
                )?
                .with_structure_candidates(dimension, generator)?
                .with_mod_terrain(terrain)?
                .with_dimension(dimension)
                .with_recipe(recipe),
            )
        } else {
            Arc::new(
                Pipeline::new_mapped(
                    data,
                    seed,
                    XoroshiroRandom::new(seed),
                    generator,
                    &settings_json,
                    with_structures,
                    level,
                    regions.as_deref(),
                    coordinate_map,
                )?
                .with_structure_candidates(dimension, generator)?
                .with_mod_terrain(terrain)?
                .with_dimension(dimension)
                .with_recipe(recipe),
            )
        };
        Ok(Self {
            pipeline,
            noise_clamped,
            chunk_shaper: None,
        })
    }
    pub fn data(&self) -> &Arc<GeneratorData> {
        self.pipeline.data()
    }
    /// A generator over the same level that shares this one's seeded samplers, tables and caches
    /// (a chunk's biomes, the density lattice, the carvers' biomes). Its structure starts are its
    /// own and empty: their pieces carry one-shot placement flags, which a neighbour decorating
    /// another region must not consume. It has no saved starts. The cached biomes are blended
    /// with the old world, so [`Self::set_old_world`] comes before the first sibling.
    pub fn sibling(&self) -> Self {
        Self {
            pipeline: self.pipeline.sibling(),
            noise_clamped: self.noise_clamped,
            chunk_shaper: self.chunk_shaper.clone(),
        }
    }
    /// The same level generated under `seed`, as a world made with that seed would: its own noise
    /// terrain, biomes, structures and features. None for a generator that cannot be built again
    /// from its level (a superflat world, a mod's chunk generator), and for a level whose stem the
    /// new seed fails to build. Builds the whole pipeline: cache the result when asking often.
    pub fn reseeded(&self, seed: i64) -> Option<Result<Self, GeneratorError>> {
        self.pipeline.reseeded(seed)
    }
    /// Whether the chunk at `pos` gets vanilla's creature packs for a new chunk: Some for a
    /// level of a mod's chunk generator (its choice, or always for a chunk it declines), None for
    /// every other level.
    pub fn mod_mobs_at(&self, pos: ChunkPos) -> Option<bool> {
        self.pipeline.mod_mobs_at(pos)
    }
    /// Whether the level is superflat (`FlatLevelSource`): a superflat preset's or a level
    /// stem's `minecraft:flat` generator.
    pub fn is_flat(&self) -> bool {
        self.pipeline.flat()
    }
    /// Whether the level is superflat with `features` off, so no biome feature (trees among
    /// them) decorates it.
    pub fn flat_without_features(&self) -> bool {
        self.pipeline.flat_without_features()
    }
    /// The noise range the noise settings asked for and the part of it
    /// inside the dimension's build height, when the settings reach past it.
    pub fn noise_clamped(&self) -> Option<(NoiseSettings, NoiseSettings)> {
        self.noise_clamped
    }
    /// The exact `end_island_decorated` origins in a chunk, without terrain.
    pub fn end_island_origins(&self, chunk: ChunkPos) -> Vec<[i32; 3]> {
        self.pipeline.end_island_origins(chunk)
    }
    pub fn sea_level(&self) -> i32 {
        self.pipeline.sea_level()
    }
    /// `NoiseGeneratorSettings.disableMobGeneration`: the End's preset asks for
    /// no creature packs at generation, every other shipped one does.
    pub fn disable_mob_generation(&self) -> bool {
        self.pipeline.disable_mob_generation()
    }
    /// The dimension's build range (minimum Y, height): what its chunks span.
    pub fn level(&self) -> (i32, i32) {
        self.pipeline.level()
    }
    /// Placed features of this dimension's biomes that decoration skips because
    /// their algorithm or bindings are not implemented, with the decode error.
    pub fn unsupported_features(&self) -> Vec<(String, String)> {
        self.pipeline.unsupported_features()
    }
    /// NoiseBasedChunkGenerator.getOrigin: the chunk a new world's spawn
    /// search starts from (NoiseSpawnFinder over the `spawn_target` points).
    pub fn origin(&self) -> Result<ChunkPos, GeneratorError> {
        let [x, z] = self.spawn_position()?;
        Ok(ChunkPos::new(x >> 4, z >> 4))
    }
    /// NoiseSpawnFinder.findSpawnPosition: the column `origin` is the chunk of.
    pub fn spawn_position(&self) -> Result<[i32; 2], GeneratorError> {
        self.pipeline.spawn_position()
    }
    /// A new `WorldGenRegion` random centred on the chunk: what its generation
    /// steps draw from (`level.getRandom()`).
    pub fn region_random(
        &self,
        center: ChunkPos,
    ) -> Box<dyn super::structure::legacy::PieceRandom> {
        self.pipeline.region_random(center)
    }
    /// `NoiseBasedChunkGenerator.addDebugScreenInfo`: F3's chunk generation
    /// facts, each of the noise settings' `debug_functions` at the feet (none
    /// without them). It reads the pipeline's samplers only, so it needs no worker.
    pub fn debug_density_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        self.pipeline.debug_density_facts(feet)
    }
    /// `BiomeSource.addDebugInfo`: the biome builder's bands at the feet, for
    /// a multi-noise biome source only. Needs no worker either.
    pub fn debug_climate_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        self.pipeline.debug_climate_facts(feet)
    }
    /// Create per-thread state. Workers are cheap; keep one per thread.
    pub fn worker(&self) -> GeneratorWorker {
        let data = self.pipeline.data();
        GeneratorWorker {
            pipeline: self.pipeline.clone(),
            state: WorkerState {
                unfilled: false,
                temperatures: data
                    .temperatures
                    .iter()
                    .map(|s| BiomeTemperature::for_generation(*s))
                    .collect(),
                terrain_context: SamplerContext::cached(),
                biome_context: SamplerContext::cached(),
                carver_context: SamplerContext::default(),
                column_context: SamplerContext::cached(),
                column_density: Vec::new(),
                climate_buffers: Default::default(),
                carver_biomes: FxHashMap::default(),
                structure_biomes: FxHashMap::default(),
                timings: StageTimings::default(),
                structures_only: false,
                alias: LevelAlias::NONE,
                structure_mobs: None,
                heights: FxHashMap::default(),
                surface_rule: None,
                uniform_biomes: UniformSurfaceBiomes::empty(),
                decor_standins: Vec::new(),
                decor_uniform_biomes: Vec::new(),
            },
        }
    }
}

/// A surface-only noise column for far terrain. Heights are exclusive top faces.
#[derive(Clone, Copy, Debug)]
pub struct SurfaceSample {
    pub height: i32,
    pub state: BlockStateId,
    pub water: Option<(i32, BlockStateId)>,
    pub biome: BiomeId,
    /// Snow falls on it: it stands in the open, where its biome is cold enough.
    pub snows: bool,
}

pub type LodColumn = (Option<SurfaceSample>, Vec<(i32, i32, BlockStateId)>);

/// Per-thread generation state.
pub struct GeneratorWorker {
    pipeline: Arc<dyn SeededPipeline>,
    state: WorkerState,
}
impl GeneratorWorker {
    /// Biomes, noise fill and aquifers, material surface and carvers: the
    /// vanilla statuses up to TERRAIN. Independent of neighbor chunks' state.
    pub fn generate_proto(&mut self, pos: ChunkPos) -> Result<ProtoChunk, GeneratorError> {
        let result = self.pipeline.generate(&mut self.state, pos);
        self.state.timings.chunks += 1;
        result
    }
    /// [`Self::generate_proto`] for a chunk a saved record is about to overwrite: biomes and
    /// structure starts and references, with the terrain left air.
    pub fn resume_proto(&mut self, pos: ChunkPos) -> Result<ProtoChunk, GeneratorError> {
        self.state.unfilled = true;
        self.generate_proto(pos)
    }
    /// Noise/aquifer surface and its material rule, without chunks, structures or features.
    pub fn surface_sample(&mut self, x: i32, z: i32) -> Option<SurfaceSample> {
        self.pipeline.surface_sample(&mut self.state, x, z, None)
    }
    /// Noise/aquifer material runs, excluding air; bounds are half-open.
    /// Features and carvers still require generated chunks.
    pub fn surface_column(
        &mut self,
        x: i32,
        z: i32,
    ) -> (Option<SurfaceSample>, Vec<(i32, i32, BlockStateId)>) {
        let mut spans = Vec::new();
        let surface = self
            .pipeline
            .surface_sample(&mut self.state, x, z, Some(&mut spans));
        (surface, spans)
    }
    /// `/locate structure`: the nearest start of one of `names`.
    pub fn locate(
        &mut self,
        names: &[String],
        from: [i32; 3],
        radius: i32,
    ) -> Option<(String, [i32; 3])> {
        self.locate_skipping(names, from, radius, &|_, _| false)
    }
    /// `ChunkGenerator.findNearestMapStructure`: like `locate`, past the
    /// starts `skip` says can't be referenced again (an explorer map that
    /// skips known structures).
    pub fn locate_skipping(
        &mut self,
        names: &[String],
        from: [i32; 3],
        radius: i32,
        skip: &dyn Fn(&str, ChunkPos) -> bool,
    ) -> Option<(String, [i32; 3])> {
        self.pipeline
            .locate(&mut self.state, names, from, radius, skip)
    }
    /// Direct far sampling: work scales with rendered vertical resolution,
    /// without allocating chunks, carving masks or propagated aquifers.
    /// `approximate` (Reduced far detail) trades the exact tile for speed in
    /// wide cells: one biome per 4x4 columns, a coarser vertical lattice, and
    /// density only around the surface.
    pub fn lod_grid(
        &mut self,
        x: i32,
        z: i32,
        width: i32,
        side: usize,
        approximate: bool,
    ) -> Result<Vec<LodColumn>, GeneratorError> {
        self.pipeline
            .lod_grid(&mut self.state, x, z, width, side, approximate)
    }
    pub fn noise_biomes(&mut self, quarts: &[[i32; 3]]) -> Vec<Option<String>> {
        self.pipeline.noise_biomes(&mut self.state, quarts)
    }
    /// [`Generator::debug_density_facts`] from a worker.
    pub fn debug_density_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        self.pipeline.debug_density_facts(feet)
    }
    /// `BiomeSource.findClosestBiome3d`: the first sampled position whose
    /// noise biome passes `allowed`, spiralling out from the origin.
    pub fn find_closest_biome(&mut self, search: &BiomeSearch<'_>) -> Option<(String, [i32; 3])> {
        self.pipeline.find_closest_biome(&mut self.state, search)
    }
    /// `JigsawPlacement.addPieces` for `/place jigsaw`, drawing from the
    /// generation context's random (level seed and the position's chunk).
    pub fn jigsaw_pieces(&mut self, query: &JigsawQuery<'_>) -> Option<JigsawPieces> {
        self.pipeline.jigsaw_pieces(&mut self.state, query)
    }
    /// ConcentricRingsStructurePlacement chunks of a structure set (such as
    /// `minecraft:strongholds`), searched for now if nothing needed them yet.
    pub fn ring_positions(&mut self, set: &str) -> Option<Vec<ChunkPos>> {
        self.ring_positions_while(set, &|| true)
    }

    /// Like ring_positions, but an idle worker may stop between searches
    /// when the world closes. No partial table is returned.
    pub fn ring_positions_while(
        &mut self,
        set: &str,
        keep_searching: &dyn Fn() -> bool,
    ) -> Option<Vec<ChunkPos>> {
        self.pipeline
            .ring_positions(&mut self.state, set, keep_searching)
    }
    /// STRUCTURE_STARTS: the structure starts owned by a chunk (cached).
    pub fn structure_starts(
        &mut self,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>> {
        self.pipeline.structure_starts(&mut self.state, pos)
    }
    /// `Structure.generate` for `/place structure`: the start `structure`
    /// builds in `chunk`, whatever its placement set says about that chunk.
    pub fn structure_start(
        &mut self,
        structure: &str,
        chunk: ChunkPos,
    ) -> Option<Arc<super::structure::start::StructureStart>> {
        self.pipeline
            .structure_start(&mut self.state, structure, chunk)
    }
    /// Puts a saved start of `structure` (its pieces as a save lists them, in
    /// JSON) in `chunk`, in place of the one generation builds there, until
    /// the starts are forgotten. Harnesses place another game's layout.
    pub fn use_saved_start(
        &mut self,
        chunk: ChunkPos,
        structure: &str,
        pieces: &[serde_json::Value],
    ) -> Result<(), String> {
        (self.pipeline).use_saved_start(&mut self.state, chunk, structure, pieces)
    }
    /// Forget the cached structure starts: chunks generated afterwards get
    /// fresh starts, as in a new level that has not loaded the old chunks.
    pub fn forget_structure_starts(&mut self) {
        self.pipeline.forget_structure_starts();
    }
    #[cfg(test)]
    fn may_start_answers(&mut self, chunk: ChunkPos) -> Vec<(String, bool)> {
        self.pipeline.may_start_answers(&mut self.state, chunk)
    }
    pub fn stage_timings(&self) -> StageTimings {
        self.state.timings
    }
    /// FEATURES status for `region[4]`. The region is a 3×3 neighborhood in
    /// row-major order: index `(dz + 1) * 3 + (dx + 1)` around the center.
    /// Writes may reach the neighbors, as in vanilla. Unsupported features are
    /// skipped and counted. On error, chunks keep partial writes.
    pub fn decorate(
        &mut self,
        region: &mut [ProtoChunk; 9],
    ) -> Result<DecorateStats, GeneratorError> {
        self.pipeline.decorate(&mut self.state, region)
    }
    /// Skip placed features when decorating and keep structure pieces only
    /// (for structure placement parity checks).
    pub fn set_structures_only(&mut self, only: bool) {
        self.state.structures_only = only;
    }
    /// The level's chunk alias: only stored chunks own structure starts, and a chunk beside an
    /// aliased edge takes the starts reaching its aliases into its terrain.
    pub fn set_alias(&mut self, alias: LevelAlias) {
        self.state.alias = alias;
    }
    /// The structure starts whose pieces reach chunk `pos`, as its proto chunk keeps them (of
    /// stored chunks only, with an alias): a chunk beside an aliased edge asks at its aliases for
    /// the starts across it.
    pub fn structure_references(
        &mut self,
        pos: ChunkPos,
    ) -> Vec<Arc<super::structure::start::StructureStart>> {
        self.pipeline.structure_references(&mut self.state, pos)
    }
    pub fn set_structure_mobs(&mut self, mobs: Arc<dyn StructureMobs>) {
        self.state.structure_mobs = Some(mobs);
    }
    /// Give back the density scratch buffers and the lookup caches, which only
    /// speed up the next chunks (a generating worker holds megabytes of them).
    /// Results do not change: they are made again on demand.
    pub fn release(&mut self) {
        let state = &mut self.state;
        for context in [
            &mut state.terrain_context,
            &mut state.biome_context,
            &mut state.carver_context,
            &mut state.column_context,
        ] {
            context.clear_scratch();
        }
        state.column_density = Vec::new();
        state.climate_buffers = Default::default();
        state.carver_biomes = FxHashMap::default();
        state.structure_biomes = FxHashMap::default();
        state.heights = FxHashMap::default();
        state.surface_rule = None;
        state.uniform_biomes = UniformSurfaceBiomes::empty();
        state.decor_standins = Vec::new();
        state.decor_uniform_biomes = Vec::new();
        super::terrain::release_scratch();
        super::material_condition::release_density_scratch();
        super::material_stage::release_scratch();
    }
}

#[cfg(test)]
mod mod_density_tests;
#[cfg(test)]
mod mod_feature_tests;
#[cfg(test)]
mod region_tests;
#[cfg(test)]
mod sibling_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod missing_resource_tests {
    use super::*;

    #[test]
    fn a_level_needs_its_dimension_types_build_range() {
        let types = BTreeMap::from([
            (
                "litho:tall".to_owned(),
                r#"{"min_y":-64,"height":512}"#.to_owned(),
            ),
            ("litho:partial".to_owned(), r#"{"height":128}"#.to_owned()),
            ("litho:bad".to_owned(), r#"{"height":500}"#.to_owned()),
            ("minecraft:overworld".to_owned(), "{}".to_owned()),
        ]);
        let check = |ty: Value| checked_height(&types, &ty);
        for (ty, range) in [
            (Value::from("litho:tall"), (-64, 512)),
            // A pack broke this one.
            ("minecraft:overworld".into(), (-64, 384)),
            ("minecraft:the_end".into(), (0, 256)),
            ("overworld".into(), (-64, 384)),
            (":overworld".into(), (-64, 384)),
            (serde_json::json!({"min_y": 0, "height": 256}), (0, 256)),
        ] {
            let height = check(ty.clone()).unwrap();
            assert_eq!((height.min_y, height.height), range, "{ty}");
        }
        for ty in ["litho:gone", "minecraft:gone"] {
            assert!(matches!(
                check(ty.into()),
                Err(GeneratorError::Missing("dimension type", _))
            ));
        }
        for ty in [
            Value::from("litho:bad"),
            "litho:partial".into(),
            serde_json::json!({"min_y": 0, "height": 250}),
            Value::Null,
            7.into(),
            serde_json::json!([]),
        ] {
            assert!(matches!(check(ty), Err(GeneratorError::BuildRange(_))));
        }
    }

    /// Preparing the game's data again can't bring back a mod's file, so its
    /// absence names the mod, not the bundle.
    #[test]
    fn a_missing_mod_resource_names_its_namespace() {
        let added = GeneratorError::Missing("noise settings", "litho:gameplay".into());
        assert!(added.is_added_resource());
        assert!(GeneratorError::BuildRange("litho:tall".into()).is_added_resource());
        assert_eq!(
            added.to_string(),
            "invalid generator resources: missing noise settings litho:gameplay: the mod or data \
             pack that adds \"litho\" is not installed, or its file was left out (see \
             horizon-mod-content-warnings.txt)"
        );
        let vanilla = GeneratorError::Missing("noise settings", "minecraft:overworld".into());
        assert!(!vanilla.is_added_resource());
        assert_eq!(
            vanilla.to_string(),
            "invalid generator resources: missing noise settings minecraft:overworld"
        );
        // An empty namespace is vanilla's.
        assert!(!GeneratorError::Missing("noise settings", ":gone".into()).is_added_resource());
    }
}
