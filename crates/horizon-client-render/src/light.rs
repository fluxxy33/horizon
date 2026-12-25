//! Sky and block light for one chunk, flood-filled over its 3x3 neighbourhood
//! with vanilla's `LightEngine` rules:
//! - light entering a block loses `max(1, getLightDampening)` (`getOpacity`);
//! - it cannot cross a face where the two blocks' occlusion faces together
//!   cover the whole square (`shapeOccludes`, using `getFaceOcclusionShape`
//!   only for states with `canOcclude && useShapeForLightOcclusion`), which is
//!   what makes slabs, stairs, snow layers etc. block light directionally;
//! - sky sources run down each column to the first occluded edge
//!   (`ChunkSkyLightSources.isEdgeOccluded`: dampening != 0 or the faces
//!   between the two blocks occlude).
//!
//! The final values of vanilla's queue-based engine are the maximum over all
//! paths, so a flood fill to the fixed point reproduces them. Light travels at
//! most 15 blocks, so the 48-wide region determines the centre exactly.
//! `relight_block` applies vanilla's incremental decrease/increase passes
//! directly to resident chunks after a block change.
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::{
    blocks::BlockFacts,
    chunk::{Chunk, ColumnLayout, Light, Section, index},
};
use horizon_core::geometry::{Direction, ShapeOp, VoxelShape};
use horizon_world::registry::{BlockRegistry, BlockStateId};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    path::Path,
    sync::Arc,
};

mod face_cover;

const W: usize = 48;
/// Face ID 0: empty occlusion face; 1: the full square.
const EMPTY: u16 = 0;
const FULL: u16 = 1;
/// `LightTables::info`'s bit for a state whose block declares `dynamic_light`, above the emission
/// so its cells take the emitting path: they emit their chunk's stored answer
/// (`Chunk::dynamic_emission`), or the state's own light without one.
const DYNAMIC: u32 = 1 << 20;

#[derive(Clone, Copy)]
struct Cell {
    dampening: u8,
    emission: u8,
    /// The block declares `dynamic_light` (`hasDynamicLightEmission`).
    dynamic: bool,
    /// Any face is non-empty (`!isEmptyShape`), so edges need the face table.
    shaped: bool,
    faces: [u16; 6],
}
pub struct LightTables {
    cells: Vec<Cell>,
    /// `faceShapeOccludes(a, b)` for every pair of distinct face shapes.
    occludes: Vec<bool>,
    faces: usize,
    /// Number of distinct `(shaped, faces)` configurations.
    types: usize,
    /// Per state: `emission << 16 | type << 4 | dampening`, and [`DYNAMIC`]. The low 16 bits are
    /// what `light_chunk` stores per cell, so a cell costs 2 bytes and the
    /// flood fill never reads the (large) `cells` table.
    info: Vec<u32>,
    /// `blocked(type_a, type_b, direction)` as a bit per direction.
    block_masks: Vec<u8>,
    /// Any state is [`Cell::dynamic`]: without one, no chunk waits to be asked.
    dynamic: bool,
}
impl LightTables {
    /// Dampening and emission only: every occlusion face is empty.
    pub fn new(facts: &BlockFacts) -> Self {
        let mut tables = Self {
            cells: facts
                .states
                .iter()
                .map(|s| Cell {
                    dampening: s.dampening.min(15),
                    emission: s.emission.min(15),
                    dynamic: s.dynamic_light,
                    shaped: false,
                    faces: [EMPTY; 6],
                })
                .collect(),
            occludes: vec![false, true, true, true],
            faces: 2,
            types: 1,
            info: Vec::new(),
            block_masks: Vec::new(),
            dynamic: false,
        };
        tables.rebuild_cache();
        tables
    }
    /// Build the packed per-cell info and the per-configuration blocking masks
    /// used by `light_chunk`'s flood fill.
    fn rebuild_cache(&mut self) {
        let empty: (bool, [u16; 6]) = (false, [EMPTY; 6]);
        let mut by_config: HashMap<(bool, [u16; 6]), u16> = HashMap::new();
        by_config.insert(empty, 0);
        let mut configs: Vec<(bool, [u16; 6])> = vec![empty];
        let mut info = vec![0u32; self.cells.len()];
        for (id, cell) in self.cells.iter().enumerate() {
            let ty = *by_config
                .entry((cell.shaped, cell.faces))
                .or_insert_with(|| {
                    configs.push((cell.shaped, cell.faces));
                    (configs.len() - 1) as u16
                });
            let packed = u32::from(ty) << 4 | u32::from(cell.dampening.min(15));
            let dynamic = if cell.dynamic { DYNAMIC } else { 0 };
            info[id] = dynamic | u32::from(cell.emission.min(15)) << 16 | packed;
        }
        let types = configs.len();
        debug_assert!(
            types <= 4096,
            "light tables: {types} cell configurations exceed the 12-bit type field"
        );
        // The region `light_chunk` floods over is filled with 0, and every air
        // cell of a section writes `info` of state 0 over it (`states_of`).
        debug_assert_eq!(info[0], 0, "state 0 (air) must hold no light info");
        let mut block_masks = vec![0u8; types * types];
        for a in 0..types {
            for b in 0..types {
                let (shaped_a, faces_a) = configs[a];
                let (shaped_b, faces_b) = configs[b];
                // `blocked`: an unshaped pair covers no face; otherwise the two
                // face shapes are compared through the `occludes` table.
                if !shaped_a && !shaped_b {
                    continue;
                }
                let mut mask = 0u8;
                for d in 0..6 {
                    if self.occludes[faces_a[d] as usize * self.faces + faces_b[d ^ 1] as usize] {
                        mask |= 1 << d;
                    }
                }
                block_masks[a * types + b] = mask;
            }
        }
        self.types = types;
        self.dynamic = self.cells.iter().any(|c| c.dynamic);
        self.info = info;
        self.block_masks = block_masks;
    }
    /// Full tables with the vanilla occlusion shapes from `occlusion.nbt`.
    pub fn load(root: &Path, registry: &BlockRegistry, facts: &BlockFacts) -> crate::Result<Self> {
        let occlusion = crate::models::load_occlusion(root, registry)?;
        Self::load_with_occlusion(&occlusion, facts)
    }
    /// [`Self::load`] with `occlusion` already read
    /// ([`crate::models::load_occlusion`]): the face visibility loaded beside
    /// these tables reads the same `occlusion.nbt`.
    pub fn load_with_occlusion(
        occlusion: &horizon_world::collision::CachedCollisionRegistry<'_>,
        facts: &BlockFacts,
    ) -> crate::Result<Self> {
        let mut tables = Self::new(facts);
        let block = VoxelShape::block();
        let mut shapes: Vec<VoxelShape> = vec![VoxelShape::empty(), block.clone()];
        let mut by_geometry: HashMap<Vec<u64>, u16> = HashMap::new();
        let mut by_shape: HashMap<*const VoxelShape, [u16; 6]> = HashMap::new();
        for (id, cell) in tables.cells.iter_mut().enumerate() {
            let state = &facts.states[id];
            // LightEngine.isEmptyShape: !canOcclude || !useShapeForLightOcclusion.
            if !state.can_occlude || !state.shape_occlusion {
                continue;
            }
            let Some(shape) = occlusion.cached_shape(BlockStateId(id as u32))? else {
                continue;
            };
            if shape.is_empty() {
                continue;
            }
            let faces = if let Some(faces) = by_shape.get(&std::ptr::from_ref(shape)) {
                *faces
            } else {
                let mut faces = [FULL; 6];
                // BlockState.initCache: solidRender shapes use the full faces.
                if shape.join_is_not_empty(&block, ShapeOp::XOR)? {
                    for direction in Direction::ALL {
                        let face = shape.face_shape(direction)?;
                        faces[direction as usize] = if face.is_empty() {
                            EMPTY
                        } else if face.same_identity(&block) {
                            FULL
                        } else {
                            let key: Vec<u64> = face
                                .boxes()
                                .iter()
                                .flat_map(|b| {
                                    b.min_position()
                                        .components()
                                        .into_iter()
                                        .chain(b.max_position().components())
                                })
                                .map(f64::to_bits)
                                .collect();
                            *by_geometry.entry(key).or_insert_with(|| {
                                shapes.push(face.clone());
                                (shapes.len() - 1) as u16
                            })
                        };
                    }
                }
                by_shape.insert(std::ptr::from_ref(shape), faces);
                faces
            };
            cell.faces = faces;
            cell.shaped = faces.iter().any(|f| *f != EMPTY);
        }
        let n = shapes.len();
        // Shapes.faceShapeOccludes: the two faces' union covers the whole square.
        tables.occludes = face_cover::table(&shapes, tables.cells.iter().map(|cell| cell.faces))?;
        tables.faces = n;
        tables.rebuild_cache();
        Ok(tables)
    }
    /// Assembled tables (tests and benchmarks).
    #[cfg(test)]
    fn from_parts(cells: Vec<Cell>, occludes: Vec<bool>, faces: usize) -> Self {
        let mut tables = Self {
            cells,
            occludes,
            faces,
            types: 0,
            info: Vec::new(),
            block_masks: Vec::new(),
            dynamic: false,
        };
        tables.rebuild_cache();
        tables
    }
    /// `info`'s low 16 bits for `state`: the packed cell `light_chunk` stores.
    #[inline(always)]
    fn packed_of(&self, state: usize) -> u16 {
        self.info[state] as u16
    }
    /// `LightEngine.shapeOccludes(from, to, direction)`.
    #[cfg(test)]
    #[inline]
    fn blocked(&self, from: usize, to: usize, direction: usize) -> bool {
        let (a, b) = (&self.cells[from], &self.cells[to]);
        if !a.shaped && !b.shaped {
            return false;
        }
        let fa = a.faces[direction] as usize;
        let fb = b.faces[direction ^ 1] as usize;
        self.occludes[fa * self.faces + fb]
    }
    /// `blocked` for two packed cells (`type << 4 | dampening`).
    #[inline]
    fn packed_blocked(&self, a: u16, b: u16, direction: usize) -> bool {
        self.block_masks[(a >> 4) as usize * self.types + (b >> 4) as usize] & (1 << direction) != 0
    }
    /// `ChunkSkyLightSources.isEdgeOccluded(top, bottom)`.
    #[cfg(test)]
    #[inline]
    fn edge_occluded(&self, top: usize, bottom: usize) -> bool {
        self.cells[bottom].dampening != 0 || self.blocked(top, bottom, Direction::Down as usize)
    }
    /// `edge_occluded` for two packed cells.
    #[inline]
    fn packed_edge_occluded(&self, top: u16, bottom: u16) -> bool {
        bottom & 0xF != 0
            || ((top | bottom) >= 16 && self.packed_blocked(top, bottom, Direction::Down as usize))
    }
    pub fn emission(&self, state: u32) -> u8 {
        self.cells[state as usize].emission
    }
    pub fn dampening(&self, state: u32) -> u8 {
        self.cells[state as usize].dampening
    }
    /// Whether a state change can change light (`hasDifferentLightProperties`). A
    /// `dynamic_light` state always can, even set to itself: its cell's answer may have changed.
    pub fn differs(&self, old: u32, new: u32) -> bool {
        let (a, b) = (&self.cells[old as usize], &self.cells[new as usize]);
        a.dynamic
            || b.dynamic
            || (old != new
                && (a.dampening != b.dampening || a.emission != b.emission || a.shaped || b.shaped))
    }
    /// Whether any block declares `dynamic_light`: without one, nothing is ever asked.
    pub fn any_dynamic(&self) -> bool {
        self.dynamic
    }
    /// Whether the block of `state` declares `dynamic_light` (`hasDynamicLightEmission`).
    pub fn is_dynamic(&self, state: u32) -> bool {
        self.cells.get(state as usize).is_some_and(|c| c.dynamic)
    }
    /// Whether the section may hold a `dynamic_light` state: one look at its palette (one of the
    /// global palette may hold any).
    fn section_holds_dynamic(&self, section: &Section) -> bool {
        self.dynamic
            && (section.blocks.is_global() || section.blocks.maybe_has(|v| self.is_dynamic(v)))
    }
    /// Whether the chunk may hold a `dynamic_light` state, whose cells the game asks before the
    /// light engine reads the chunk (`Chunk::dynamic_pending`).
    pub fn holds_dynamic(&self, chunk: &Chunk) -> bool {
        self.dynamic && chunk.sections.iter().any(|s| self.section_holds_dynamic(s))
    }
    /// The cells of `chunk`'s sections that `wanted` takes (by section index) holding a
    /// `dynamic_light` state, with their [`Chunk::dynamic_emission`] key and world position:
    /// those the game asks.
    pub fn dynamic_cells(
        &self,
        chunk: &Chunk,
        wanted: impl Fn(usize) -> bool,
    ) -> Vec<(u32, [i32; 3], u32)> {
        let mut cells = Vec::new();
        for (s, section) in chunk.sections.iter().enumerate() {
            if !wanted(s) || !self.section_holds_dynamic(section) {
                continue;
            }
            for i in 0..4096 {
                let state = section.get(i);
                if self.is_dynamic(state) {
                    let cell = (s as u32) << 12 | i as u32;
                    let pos = [
                        chunk.x * 16 + (i & 15) as i32,
                        chunk.min_y() + (cell >> 8) as i32,
                        chunk.z * 16 + (i >> 4 & 15) as i32,
                    ];
                    cells.push((cell, pos, state));
                }
            }
        }
        cells
    }
}
// Bit-packed BFS coordinates and 6-bit direction mask for `light_chunk`:
// dirs in bits 26..32, y in bits 12..26 (up to 16384), z in bits 6..12, x in bits 0..6.
// Avoids non-power-of-two divisions/modulos (/ 2304, % 2304, / 48, % 48) in `spread`,
// and skips reverse/already-lit directions without extra queue memory.
const Y_SHIFT: u32 = 12;
const Z_SHIFT: u32 = 6;
const DIR_SHIFT: u32 = 26;
const POS_MASK: u32 = (1 << DIR_SHIFT) - 1;
const Y_MASK: u32 = (1 << (DIR_SHIFT - Y_SHIFT)) - 1;
const Y_STEP: u32 = 1 << Y_SHIFT;
const Z_STEP: u32 = 1 << Z_SHIFT;
const X_STEP: u32 = 1;

const DIR_DOWN: u32 = 1 << 0;
const DIR_UP: u32 = 1 << 1;
const DIR_NORTH: u32 = 1 << 2;
const DIR_SOUTH: u32 = 1 << 3;
const DIR_WEST: u32 = 1 << 4;
const DIR_EAST: u32 = 1 << 5;
const ALL_DIRS: u32 = 0x3F;

const DIR_DOWN_BIT: u32 = DIR_DOWN << DIR_SHIFT;
const DIR_UP_BIT: u32 = DIR_UP << DIR_SHIFT;
const DIR_NORTH_BIT: u32 = DIR_NORTH << DIR_SHIFT;
const DIR_SOUTH_BIT: u32 = DIR_SOUTH << DIR_SHIFT;
const DIR_WEST_BIT: u32 = DIR_WEST << DIR_SHIFT;
const DIR_EAST_BIT: u32 = DIR_EAST << DIR_SHIFT;

/// Packed `relight_layer` increase-queue flags: bits 0..6 are propagation
/// directions (`1 << d`), and bit 6 (`FROM_SHAPED`) marks cells that may have
/// a non-empty occlusion shape (`packed >= 16`) so `from_p` is lazily decoded
/// only when needed.
const ALL_DIRS_U8: u8 = 0x3F;
const DIR_DOWN_U8: u8 = 1 << 0;
const DIR_UP_U8: u8 = 1 << 1;
const FROM_SHAPED: u8 = 1 << 6;

#[inline(always)]
const fn pack_pos(x: usize, y: usize, z: usize) -> u32 {
    pack_pos_dir(x, y, z, ALL_DIRS)
}

#[inline(always)]
const fn pack_pos_dir(x: usize, y: usize, z: usize, dirs: u32) -> u32 {
    (dirs << DIR_SHIFT) | ((y as u32) << Y_SHIFT) | ((z as u32) << Z_SHIFT) | (x as u32)
}

/// [`steps_to_centre`] of a column whose chunk is missing: more than any light level.
const NO_COLUMN: u8 = u8::MAX;

/// Horizontal steps from a column of the region to the nearest column of the centre chunk, 0 inside
/// it. Every step costs light at least one level, so light of `level` in this column can show in the
/// centre chunk, the only one `light_chunk` returns, only while `level` is more than this.
const fn steps_to_centre(x: usize, z: usize) -> u8 {
    const fn along(v: usize) -> usize {
        16usize.saturating_sub(v) + v.saturating_sub(31)
    }
    (along(x) + along(z)) as u8
}

pub(crate) struct LightScratch {
    states: Vec<u16>,
    // Same nibbles as the finished column: sky above block.
    light: Vec<u8>,
    /// 14 descending level buckets (index `level - 2` for `level` in `2..=15`), reused across
    /// the independent block-light and sky-light passes.
    buckets: [Vec<u32>; 14],
    /// Per column of the region, its [`steps_to_centre`].
    away: Vec<u8>,
    lowest: Vec<i32>,
    /// Per-chunk, per-section sky-scan metadata (`SECTION_ALL_SKY_TRANSPARENT` /
    /// `SECTION_ANY_SHAPED`), indexed as `chunk_idx * top_section + si`.
    section_flags: Vec<u8>,
    /// What `states_of` keeps between sections.
    section: SectionScratch,
}

impl LightScratch {
    pub(crate) fn new() -> Self {
        Self {
            states: Vec::new(),
            light: Vec::new(),
            buckets: std::array::from_fn(|_| Vec::new()),
            away: vec![NO_COLUMN; W * W],
            lowest: vec![0; W * W],
            section_flags: Vec::new(),
            section: SectionScratch::new(),
        }
    }

    /// Clear buckets and shrink any bucket whose capacity exceeds the retention cap.
    fn clear_queues(&mut self) {
        const MAX_BUCKET_CAPACITY: usize = 8_192;
        for bucket in &mut self.buckets {
            bucket.clear();
            if bucket.capacity() > MAX_BUCKET_CAPACITY {
                bucket.shrink_to(MAX_BUCKET_CAPACITY);
            }
        }
    }
}

/// One section's values mapped to the packed light info, and the palette's
/// info (`states_of`, kept between sections).
struct SectionScratch {
    /// Unpacked `u32` light info for emitting sections; non-emitting sections alias the first
    /// 4,096 `u16` elements via `bytemuck::cast_slice_mut` with zero extra heap allocation.
    stage32: Box<[u32; 4096]>,
    info: Vec<u32>,
    info16: Vec<u16>,
    emit_masks: [u16; 256],
}
impl SectionScratch {
    fn new() -> Self {
        Self {
            stage32: Box::new([0u32; 4096]),
            info: Vec::new(),
            info16: Vec::new(),
            emit_masks: [0u16; 256],
        }
    }
}

/// Lighting scratch (about 3 MiB at 384 blocks) shared by every thread that lights: a job takes one
/// (or makes one) and gives it back, and at most [`kept_scratch`] stay allocated between jobs. One per
/// thread kept that much on every generation worker for good.
static SCRATCH_POOL: std::sync::Mutex<Vec<LightScratch>> = std::sync::Mutex::new(Vec::new());

/// How many scratches the pool keeps: one per worker thread (at least 4), so a chunk-load burst
/// that lights on every streaming worker at once reuses them instead of building and freeing a
/// scratch per job. `worker_count` is read once and cached.
fn kept_scratch() -> usize {
    horizon_threads::worker_count().max(4)
}

/// A scratch from the pool, or a new one.
fn take_scratch() -> LightScratch {
    let taken = SCRATCH_POOL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pop();
    taken.unwrap_or_else(LightScratch::new)
}

/// Gives a scratch back to the pool, unless it already keeps [`kept_scratch`].
fn give_scratch(scratch: LightScratch) {
    let mut pool = SCRATCH_POOL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if pool.len() < kept_scratch() {
        pool.push(scratch);
    }
}

/// Frees the pooled scratch, once the streaming workers have had nothing to
/// do for a while (`jobs::Source::all_idle`): a full pool is about 36 MiB on
/// twelve threads, and a loaded view lights nothing new until the player
/// moves on. The next job builds one again.
pub fn release_scratch() {
    let pool = std::mem::take(
        &mut *SCRATCH_POOL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    drop(pool);
    let _ = RELIGHT_SCRATCH.try_with(|cell| {
        if let Ok(mut scratch) = cell.try_borrow_mut() {
            *scratch = RelightScratch::new();
        }
    });
}

thread_local! {
    static RELIGHT_SCRATCH: RefCell<RelightScratch> = RefCell::new(RelightScratch::new());
}

struct RegionScratch {
    slots: Vec<Slot>,
    index: FxHashMap<Pos, u32>,
}

impl RegionScratch {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            index: FxHashMap::default(),
        }
    }

    fn clear(&mut self) {
        const MAX_SLOTS_CAPACITY: usize = 256;
        const MAX_INDEX_CAPACITY: usize = 512;
        self.slots.clear();
        if self.slots.capacity() > MAX_SLOTS_CAPACITY {
            self.slots.shrink_to(MAX_SLOTS_CAPACITY);
        }
        self.index.clear();
        if self.index.capacity() > MAX_INDEX_CAPACITY {
            self.index.shrink_to(MAX_INDEX_CAPACITY);
        }
    }
}

#[derive(Clone, Copy)]
struct IncreaseEntry {
    pos: Pos,
    flags: u8,
}

impl IncreaseEntry {
    #[inline(always)]
    const fn new(pos: Pos, flags: u8) -> Self {
        Self { pos, flags }
    }
}

struct RelightQueues {
    decrease: VecDeque<(Pos, u8)>,
    cleared: Vec<Pos>,
    /// 14 descending level buckets (index `level - 2` for `level` in `2..=15`).
    increase: [Vec<IncreaseEntry>; 14],
    sources: FxHashMap<(i32, i32), i32>,
}

impl RelightQueues {
    fn new() -> Self {
        Self {
            decrease: VecDeque::new(),
            cleared: Vec::new(),
            increase: std::array::from_fn(|_| Vec::new()),
            sources: FxHashMap::default(),
        }
    }

    fn clear(&mut self) {
        const MAX_CAPACITY: usize = 16_384;
        const MAX_BUCKET_CAPACITY: usize = 4_096;
        self.decrease.clear();
        if self.decrease.capacity() > MAX_CAPACITY {
            self.decrease.shrink_to(MAX_CAPACITY);
        }
        self.cleared.clear();
        if self.cleared.capacity() > MAX_CAPACITY {
            self.cleared.shrink_to(MAX_CAPACITY);
        }
        for bucket in &mut self.increase {
            bucket.clear();
            if bucket.capacity() > MAX_BUCKET_CAPACITY {
                bucket.shrink_to(MAX_BUCKET_CAPACITY);
            }
        }
        self.sources.clear();
        if self.sources.capacity() > MAX_CAPACITY {
            self.sources.shrink_to(MAX_CAPACITY);
        }
    }
}

struct RelightScratch {
    region: RegionScratch,
    queues: RelightQueues,
    sky_seeds: Vec<Pos>,
}

impl RelightScratch {
    fn new() -> Self {
        Self {
            region: RegionScratch::new(),
            queues: RelightQueues::new(),
            sky_seeds: Vec::new(),
        }
    }

    fn clear(&mut self) {
        const MAX_CAPACITY: usize = 16_384;
        self.region.clear();
        self.queues.clear();
        self.sky_seeds.clear();
        if self.sky_seeds.capacity() > MAX_CAPACITY {
            self.sky_seeds.shrink_to(MAX_CAPACITY);
        }
    }
}

/// Where a section sits in the 48-wide region, and its chunk's `dynamic_light` answers.
#[derive(Clone, Copy)]
struct At<'a> {
    x: usize,
    y: usize,
    z: usize,
    dynamic: &'a FxHashMap<u32, u8>,
}
impl At<'_> {
    /// The region index of the section's row `row` (`ly << 4 | lz`), the
    /// start of a run of 16 cells along x.
    #[inline]
    fn row(self, row: usize) -> usize {
        (self.y + (row >> 4)) * (W * W) + (self.z + (row & 15)) * W + self.x
    }
    /// What the section's cell `i` (`y << 8 | z << 4 | x`) of packed `info` emits: its state's
    /// light, or a `dynamic_light` state's stored answer (`Chunk::dynamic_emission`).
    #[inline]
    fn emission(self, info: u32, i: usize) -> u8 {
        let own = ((info >> 16) & 15) as u8;
        if info & DYNAMIC == 0 {
            return own;
        }
        let cell = ((self.y >> 4) as u32) << 12 | i as u32;
        self.dynamic.get(&cell).copied().unwrap_or(own)
    }
}

/// Whether the light source at cell `i` of a section (unpacked `info` of all its cells) cannot raise
/// any of its six neighbours, so the flood need not visit it: each one, by its own light alone,
/// already fails the flood's `level > cur + damp`, and the flood only ever raises `cur`. Face shapes
/// can only block more. Brighter light that reaches the source later queues it again at that level.
/// False on the section's faces, where a neighbour is outside `info`.
#[inline]
fn is_buried_source(info: &[u32; 4096], i: usize, level: u8) -> bool {
    let inside = |v: usize| (1..15).contains(&v);
    if !(inside(i & 15) && inside((i >> 4) & 15) && inside(i >> 8)) {
        return false;
    }
    let holds = |q: usize| {
        let info = info[q];
        // What a `dynamic_light` neighbour emits is its chunk's to say: count on none.
        let own = if info & DYNAMIC == 0 {
            (info >> 16) & 15
        } else {
            0
        };
        own + (info & 15).max(1) >= u32::from(level)
    };
    // Up first: a lava pool's surface is open there.
    holds(i + 256)
        && holds(i - 256)
        && holds(i - 16)
        && holds(i + 16)
        && holds(i - 1)
        && holds(i + 1)
}

/// Copy one section's block states into the region's `states` as the packed
/// light info `light_chunk` floods over, write the light its cells emit to the
/// block nibble of `light`, seed `buckets` with those that can raise a
/// neighbour ([`is_buried_source`]), and return the section's
/// sky-scan flags (`SECTION_ALL_SKY_TRANSPARENT` / `SECTION_ANY_SHAPED`).
/// The values are mapped to that info in one pass over the section's packed
/// storage into `stage` (index order), then copied a row of 16 along x at a
/// time: the region's rows are 48 apart, so the two cannot be one.
fn states_of(
    section: &Section,
    tables: &LightTables,
    at: At,
    states: &mut [u16],
    light: &mut [u8],
    buckets: &mut [Vec<u32>; 14],
    scratch: &mut SectionScratch,
    isa: horizon_simd::Isa,
) -> u8 {
    if section.blocks.bits() == 0 {
        // A section of one state (the caller has skipped the air ones): a row
        // of the region is that state's info.
        let info = tables.info[section.blocks.get(0) as usize];
        let low16 = info as u16;
        let flags = if low16 == 0 {
            horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT
        } else if (low16 & 0xFFF0) != 0 {
            horizon_simd::light::SECTION_ANY_SHAPED
        } else {
            0
        };
        // Without `dynamic_light` every cell emits the state's own light, so
        // a row fills at once instead of asking per cell; a dynamic state's
        // cells can differ, so those still go through `at.emission`.
        let uniform_emission =
            (info > 0xFFFF && info & DYNAMIC == 0).then_some(((info >> 16) & 15) as u8);
        for ly in 0..16 {
            let mut p = at.row(ly << 4);
            let y = at.y + ly;
            for lz in 0..16 {
                let z = at.z + lz;
                states[p..p + 16].fill(low16);
                if let Some(em) = uniform_emission {
                    light[p..p + 16].fill(em);
                    if em > 1 {
                        // Cells inside the section have only equal sources around them, and
                        // raise none: a row away from its faces seeds just its two ends.
                        let inner = (1..15).contains(&ly) && (1..15).contains(&lz);
                        for x in (0..16).step_by(if inner { 15 } else { 1 }) {
                            buckets[(em - 2) as usize].push(pack_pos(at.x + x, y, z));
                        }
                    }
                } else if info > 0xFFFF {
                    for x in 0..16 {
                        let em = at.emission(info, ly << 8 | lz << 4 | x).min(15);
                        light[p + x] = em;
                        if em > 1 {
                            buckets[(em - 2) as usize].push(pack_pos(at.x + x, y, z));
                        }
                    }
                }
                p += W;
            }
        }
        return flags;
    }
    // The info of the ids the section stores: a list palette's ids are mapped
    // once, a global palette's are state ids, which `tables.info` holds. Only
    // a section whose palette emits light (an info's high bits, `dynamic_light`
    // states included) needs the emission of each cell; non-emitting list-palette
    // sections unpack directly into `u16` via `unpack_ids_mapped_u16`.
    let (emits, flags, list_palette) = match section.blocks.palette() {
        Some(list) => {
            // One pass over the palette fills the `u16` map (used by the common
            // non-emitting path), the emits flag, and the per-section sky-scan
            // flags (`all_sky_transparent` and `any_shaped`).
            scratch.info16.clear();
            scratch.info16.resize(list.len(), 0);
            let mut emits = false;
            let mut low16_or = 0u16;
            for (info16, &id) in scratch.info16.iter_mut().zip(list.iter()) {
                let cell_info = tables.info[id as usize];
                let low16 = cell_info as u16;
                *info16 = low16;
                emits |= cell_info > 0xFFFF;
                low16_or |= low16;
            }
            let flags = if low16_or == 0 {
                horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT
            } else if (low16_or & 0xFFF0) != 0 {
                horizon_simd::light::SECTION_ANY_SHAPED
            } else {
                0
            };
            (emits, flags, Some(list))
        }
        None => (true, horizon_simd::light::SECTION_ANY_SHAPED, None),
    };
    if emits {
        let info = match list_palette {
            Some(list) => {
                scratch.info.clear();
                scratch.info.resize(list.len(), 0);
                for (info32, &id) in scratch.info.iter_mut().zip(list.iter()) {
                    *info32 = tables.info[id as usize];
                }
                &scratch.info[..]
            }
            None => &tables.info[..],
        };
        section
            .blocks
            .unpack_ids_mapped_u32(&mut scratch.stage32[..], info);
        let any_emit = horizon_simd::light::scatter_narrow_section_u32_to_u16_with_isa(
            &scratch.stage32,
            states,
            horizon_simd::light::SectionOrigin {
                region_w: W,
                x_base: at.x,
                y_base: at.y,
                z_base: at.z,
            },
            &mut scratch.emit_masks,
            isa,
        );
        if any_emit {
            for (row_idx, &mask) in scratch.emit_masks.iter().enumerate() {
                let mut m = mask;
                if m == 0 {
                    continue;
                }
                let ly = row_idx >> 4;
                let lz = row_idx & 15;
                let p = at.row(row_idx);
                let y = at.y + ly;
                let z = at.z + lz;
                let base_i = row_idx << 4;
                while m != 0 {
                    let x = m.trailing_zeros() as usize;
                    let cell_info = scratch.stage32[base_i + x];
                    let em = at.emission(cell_info, base_i + x).min(15);
                    light[p + x] = em;
                    if em > 1 && !is_buried_source(&scratch.stage32, base_i + x, em) {
                        buckets[(em - 2) as usize].push(pack_pos(at.x + x, y, z));
                    }
                    m &= m - 1;
                }
            }
        }
        return flags;
    }
    if flags == horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT {
        // Every entry in this non-emitting palette has zero dampening and empty
        // occlusion faces (e.g. air + grass/flowers): skip unpacking completely.
        for ly in 0..16 {
            let mut p = at.row(ly << 4);
            for _ in 0..16 {
                states[p..p + 16].fill(0);
                p += W;
            }
        }
        return flags;
    }
    let stage16 = &mut bytemuck::cast_slice_mut::<u32, u16>(&mut scratch.stage32[..])[..4096];
    section
        .blocks
        .unpack_ids_mapped_u16(stage16, &scratch.info16);
    for ly in 0..16 {
        let mut p = at.row(ly << 4);
        let (rows, _) = stage16[(ly << 8)..(ly << 8) + 256].as_chunks::<16>();
        for row in rows {
            states[p..p + 16].copy_from_slice(row);
            p += W;
        }
    }
    flags
}

/// `region[dz][dx]` holds the chunks around the centre (index 1,1).
/// `sky` is false in dimensions without skylight (the Nether).
pub fn light_chunk(
    region: &[[Option<&Chunk>; 3]; 3],
    tables: &LightTables,
    sky_light: bool,
) -> Vec<Light> {
    let mut scratch = take_scratch();
    let lit = light_chunk_with_scratch(
        region,
        tables,
        sky_light,
        &mut scratch,
        horizon_simd::Isa::detect(),
    );
    give_scratch(scratch);
    lit
}

pub(crate) fn light_chunk_with_scratch(
    region: &[[Option<&Chunk>; 3]; 3],
    tables: &LightTables,
    sky_light: bool,
    scratch: &mut LightScratch,
    isa: horizon_simd::Isa,
) -> Vec<Light> {
    let sections = region[1][1].expect("centre chunk").sections.len();
    // Highest occupied section per chunk bounds both block unpack and sky raycast.
    let mut chunk_top = [0usize; 9];
    let mut top_section = 0;
    let mut all_present = true;
    for (dz, row) in region.iter().enumerate() {
        for (dx, chunk) in row.iter().enumerate() {
            let Some(chunk) = chunk else {
                all_present = false;
                continue;
            };
            let mut ct = 0;
            for (i, s) in chunk.sections.iter().enumerate().rev() {
                if !s.is_uniform(0) {
                    ct = i + 1;
                    break;
                }
            }
            chunk_top[dz * 3 + dx] = ct;
            top_section = top_section.max(ct);
        }
    }
    // One extra section above the highest occupied one: block light rises
    // up to 14 blocks into it (sky light there is always 15).
    let h = ((top_section + 1) * 16).min(sections * 16);
    let total = W * W * h;
    debug_assert!(h <= (1 << (DIR_SHIFT - Y_SHIFT)));

    // Heights vary by whole sections. Growing geometrically for one taller
    // neighbour can leave nearly twice the region in every pooled scratch.
    // `states_of` below writes every cell of the sections it visits, and the
    // ranges it skips (above a chunk's top section, a missing chunk's
    // columns, uniform-air sections) are cleared explicitly there, so the
    // pooled states are not cleared whole: growing only zeroes the new tail.
    if scratch.states.capacity() < total {
        scratch.states.reserve_exact(total - scratch.states.len());
    }
    scratch.states.resize(total, 0);
    scratch.light.clear();
    scratch.light.reserve_exact(total);
    scratch.light.resize(total, 0);
    scratch.section_flags.clear();
    scratch.section_flags.resize(
        9 * top_section,
        horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT,
    );
    scratch.clear_queues();

    {
        let states = &mut scratch.states[..total];
        let light = &mut scratch.light[..total];
        let buckets = &mut scratch.buckets;
        let section_flags = &mut scratch.section_flags[..9 * top_section];
        let section_scratch = &mut scratch.section;

        for (dz, row) in region.iter().enumerate() {
            let z_base = dz * 16;
            for (dx, chunk) in row.iter().enumerate() {
                let x_base = dx * 16;
                let chunk_idx = dz * 3 + dx;
                let ct = chunk_top[chunk_idx];
                // Above this chunk's top section (every column of a missing
                // chunk, whose top is 0) nothing visits the cells, so they
                // are cleared here instead of in the pooled states above.
                for y in ct * 16..h {
                    let y_off = y * (W * W);
                    for lz in 0..16 {
                        let row_start = y_off + (z_base + lz) * W + x_base;
                        states[row_start..row_start + 16].fill(0);
                    }
                }
                let Some(chunk) = chunk else { continue };
                let chunk_flags =
                    &mut section_flags[chunk_idx * top_section..(chunk_idx + 1) * top_section];
                for (si, section) in chunk.sections.iter().enumerate().take(ct) {
                    let at = At {
                        x: x_base,
                        y: si * 16,
                        z: z_base,
                        dynamic: &chunk.dynamic_emission,
                    };
                    if section.is_uniform(0) {
                        for ly in 0..16 {
                            let mut p = at.row(ly << 4);
                            for _ in 0..16 {
                                states[p..p + 16].fill(0);
                                p += W;
                            }
                        }
                        chunk_flags[si] = horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT;
                        continue;
                    }
                    let flags = states_of(
                        section,
                        tables,
                        at,
                        states,
                        light,
                        buckets,
                        section_scratch,
                        isa,
                    );
                    #[cfg(debug_assertions)]
                    {
                        let mut actual_or = 0u16;
                        for ly in 0..16 {
                            let mut p = at.row(ly << 4);
                            for _ in 0..16 {
                                for &s in &states[p..p + 16] {
                                    actual_or |= s;
                                }
                                p += W;
                            }
                        }
                        if (flags & horizon_simd::light::SECTION_ALL_SKY_TRANSPARENT) != 0 {
                            debug_assert_eq!(actual_or, 0);
                        }
                        if (flags & horizon_simd::light::SECTION_ANY_SHAPED) == 0 {
                            debug_assert_eq!(actual_or & 0xFFF0, 0);
                        }
                    }
                    chunk_flags[si] = flags;
                }
            }
        }
    }

    // Columns of missing neighbour chunks neither hold nor pass light.
    scratch.away.resize(W * W, NO_COLUMN);
    for z in 0..W {
        for x in 0..W {
            scratch.away[z * W + x] = if region[z / 16][x / 16].is_some() {
                steps_to_centre(x, z)
            } else {
                NO_COLUMN
            };
        }
    }

    let states = &scratch.states[..total];
    let light = &mut scratch.light[..total];
    let buckets = &mut scratch.buckets;
    let away = &scratch.away[..W * W];
    let block_masks = &tables.block_masks;
    let types = tables.types;

    // 14-bucket descending BFS (levels 15 down to 2): every cell is expanded
    // at most once at its final light level, eliminating FIFO re-visits.
    // Specialized on `SHIFT` (`0` for block light while high nibble is zero,
    // `4` for sky light) so nibble shifts and masks are compile-time constants.
    // Light too weak to still reach the centre chunk (`steps_to_centre`) is not
    // followed, so cells of the other chunks can end darker than they really are.
    #[inline]
    fn spread_pass<const SHIFT: u32>(
        light: &mut [u8],
        buckets: &mut [Vec<u32>; 14],
        states: &[u16],
        away: &[u8],
        block_masks: &[u8],
        types: usize,
        h: usize,
    ) {
        for b in (0..14).rev() {
            let level = (b + 2) as u8;
            let min_threshold = level - 1;
            let (lower, rest) = buckets.split_at_mut(b);
            for &entry in &rest[0] {
                let x = (entry & 63) as usize;
                let z = ((entry >> Z_SHIFT) & 63) as usize;
                let y = ((entry >> Y_SHIFT) & Y_MASK) as usize;
                let col = z * W + x;
                let own_away = away[col];
                if level <= own_away {
                    continue;
                }
                let p = y * (W * W) + col;
                if light[p] >> SHIFT != level {
                    continue;
                }
                let from = states[p];
                let from_row = (from >> 4) as usize * types;

                // Neighbours by linear offset; `away` only depends on the
                // column, and the axis bounds rule out wrapping. A neighbour
                // gets `min_threshold` at most, and a missing chunk's columns
                // are further away than any level. Each pushed
                // neighbour clears the reverse direction `d ^ 1` since `p`
                // already holds `level > new_level` and can never be raised.
                macro_rules! step_neighbour {
                    ($d:expr, $q:expr, $away:expr, $next_pos:expr) => {{
                        let next_away = $away;
                        let q = $q;
                        if min_threshold > next_away && light[q] >> SHIFT < min_threshold {
                            let cur = light[q] >> SHIFT;
                            let to = states[q];
                            let damp = (to & 0xF).max(1) as u8;
                            if level > cur + damp {
                                let new_level = level - damp;
                                if (from | to) < 16
                                    || block_masks[from_row + (to >> 4) as usize] & (1 << $d) == 0
                                {
                                    light[q] = if SHIFT == 0 {
                                        new_level
                                    } else {
                                        (light[q] & 0x0F) | (new_level << 4)
                                    };
                                    if new_level > next_away.max(1) {
                                        const NEXT_DIRS: u32 =
                                            (ALL_DIRS & !(1u32 << ($d ^ 1))) << DIR_SHIFT;
                                        lower[(new_level - 2) as usize].push(NEXT_DIRS | $next_pos);
                                    }
                                }
                            }
                        }
                    }};
                }
                if entry & DIR_DOWN_BIT != 0 && y > 0 {
                    step_neighbour!(0, p - W * W, own_away, (entry & POS_MASK) - Y_STEP);
                }
                if entry & DIR_UP_BIT != 0 && y + 1 < h {
                    step_neighbour!(1, p + W * W, own_away, (entry & POS_MASK) + Y_STEP);
                }
                if entry & DIR_NORTH_BIT != 0 && z > 0 {
                    step_neighbour!(2, p - W, away[col - W], (entry & POS_MASK) - Z_STEP);
                }
                if entry & DIR_SOUTH_BIT != 0 && z + 1 < W {
                    step_neighbour!(3, p + W, away[col + W], (entry & POS_MASK) + Z_STEP);
                }
                if entry & DIR_WEST_BIT != 0 && x > 0 {
                    step_neighbour!(4, p - 1, away[col - 1], (entry & POS_MASK) - X_STEP);
                }
                if entry & DIR_EAST_BIT != 0 && x + 1 < W {
                    step_neighbour!(5, p + 1, away[col + 1], (entry & POS_MASK) + X_STEP);
                }
            }
            rest[0].clear();
        }
    }

    // Flood block light while the high nibble is zero. Sky light then
    // reuses the same buckets and preserves the completed low nibble.
    if buckets.iter().any(|b| !b.is_empty()) {
        spread_pass::<0>(light, buckets, states, away, block_masks, types, h);
    }

    if sky_light && h > 0 {
        scratch.lowest.resize(W * W, 0);
        let lowest = &mut scratch.lowest[..W * W];
        let section_flags = &scratch.section_flags[..9 * top_section];
        let down_bit = 1u8 << (Direction::Down as usize);
        let mut max_lowest = 0usize;
        let top_y = (top_section * 16).min(h - 1);
        if all_present {
            horizon_simd::light::or_byte_slice_with_isa(
                &mut light[top_y * (W * W)..h * (W * W)],
                0xF0,
                isa,
            );
        }
        for (dz, row) in region.iter().enumerate() {
            let z_base = dz * 16;
            for (dx, chunk) in row.iter().enumerate() {
                let x_base = dx * 16;
                if chunk.is_none() {
                    for lz in 0..16 {
                        let start = (z_base + lz) * W + x_base;
                        lowest[start..start + 16].fill(0);
                    }
                    continue;
                }
                let chunk_idx = dz * 3 + dx;
                // Above `chunk_top[c] * 16` every block in this chunk is uniform air
                // (`states == 0`), so sky passes unoccluded down to `start_y` (keeping the
                // boundary check against `start_y - 1` for upward-occluding top-of-section blocks).
                let start_y = (chunk_top[chunk_idx] * 16).min(h - 1);
                let fill_end = if all_present { top_y } else { h };
                let origin = horizon_simd::light::ChunkOrigin {
                    region_w: W,
                    x_base,
                    z_base,
                };
                if start_y < fill_end {
                    horizon_simd::light::or_chunk_layers_16x16_with_isa(
                        light,
                        origin,
                        start_y..fill_end,
                        0xF0,
                        isa,
                    );
                }
                let chunk_flags =
                    &section_flags[chunk_idx * top_section..(chunk_idx + 1) * top_section];
                max_lowest = max_lowest.max(horizon_simd::light::scan_sky_chunk_16x16_with_isa(
                    states,
                    light,
                    lowest,
                    horizon_simd::light::SkyScanRegion {
                        origin,
                        start_y,
                        section_flags: chunk_flags,
                    },
                    horizon_simd::light::SkyTables {
                        block_masks,
                        types,
                        down_bit,
                    },
                    isa,
                ));
            }
        }

        if max_lowest > 0 {
            {
                let sky_top = &mut buckets[13];
                for z in 0..W {
                    for x in 0..W {
                        let col = z * W + x;
                        // Missing, or too far for full sky light to reach the centre.
                        if away[col] >= 15 {
                            continue;
                        }
                        let own = lowest[col] as usize;
                        // Missing chunks have `lowest == 0`, so absent neighbours never
                        // exceed `own` and need no `away` check here.
                        let low_w = if x > 0 { lowest[col - 1] as usize } else { 0 };
                        let low_e = if x + 1 < W {
                            lowest[col + 1] as usize
                        } else {
                            0
                        };
                        let low_n = if z > 0 { lowest[col - W] as usize } else { 0 };
                        let low_s = if z + 1 < W {
                            lowest[col + W] as usize
                        } else {
                            0
                        };
                        let deepest = own.max(low_w).max(low_e).max(low_n).max(low_s);
                        // Seed propagation from source cells that border darker cells,
                        // encoding only directions that can actually raise a neighbour:
                        // `Up` is already 15, `Down` only applies at `y == own > 0`
                        // when the block below accepts light, and horizontal directions
                        // only apply where `y < lowest[neigh]`.
                        if deepest > own {
                            let end = deepest.min(h);
                            let mut down_bit =
                                if own > 0 && (states[own * (W * W) + col - (W * W)] & 0xF) < 15 {
                                    DIR_DOWN_BIT
                                } else {
                                    0
                                };
                            let mut pos =
                                ((own as u32) << Y_SHIFT) | ((z as u32) << Z_SHIFT) | (x as u32);
                            for y in own..end {
                                let mut entry = pos | down_bit;
                                down_bit = 0;
                                if y < low_n {
                                    entry |= DIR_NORTH_BIT;
                                }
                                if y < low_s {
                                    entry |= DIR_SOUTH_BIT;
                                }
                                if y < low_w {
                                    entry |= DIR_WEST_BIT;
                                }
                                if y < low_e {
                                    entry |= DIR_EAST_BIT;
                                }
                                sky_top.push(entry);
                                pos += Y_STEP;
                            }
                        } else if own > 0 {
                            // Flat column: can only propagate straight down if the block below
                            // accepts light (dampening < 15 and unblocked downward face).
                            let p = own * (W * W) + col;
                            let below = states[p - (W * W)];
                            if (below & 0xF) < 15 {
                                let from = states[p];
                                if (from | below) < 16
                                    || !tables.packed_blocked(from, below, Direction::Down as usize)
                                {
                                    sky_top.push(pack_pos_dir(x, own, z, DIR_DOWN));
                                }
                            }
                        }
                    }
                }
            }
            if !buckets[13].is_empty() {
                spread_pass::<4>(light, buckets, states, away, block_masks, types, h);
            }
        }
    }

    let result = pack_lighting(sections, h, light, sky_light);
    scratch.clear_queues();
    result
}

/// Extract just the centre column's light (`sections` of it); never copy
/// worker snapshot sections.
fn pack_lighting(sections: usize, h: usize, light: &[u8], sky_light: bool) -> Vec<Light> {
    let open = if sky_light { 0xF0 } else { 0x00 };
    let mut sky_rows = [0u64; 256];
    let mut block_rows = [0u64; 256];
    (0..sections)
        .map(|si| {
            let y0 = si * 16;
            if y0 >= h {
                return Light::Uniform(open);
            }
            let valid_y = (h - y0).min(16);
            let base = y0 * (W * W) + 16 * W + 16;
            let kind = horizon_simd::nibble::classify_and_pack_strided_section(
                light,
                base,
                W * W,
                W,
                valid_y,
                open,
                &mut sky_rows,
                &mut block_rows,
            );
            match (kind.sky_varies, kind.block_varies) {
                (false, false) => Light::Uniform(kind.first),
                (true, false) => Light::Sky(
                    crate::chunk::NibbleRows::from_rows(&sky_rows),
                    kind.first & 15,
                ),
                (false, true) => Light::Block(
                    crate::chunk::NibbleRows::from_rows(&block_rows),
                    kind.first >> 4,
                ),
                (true, true) => Light::Full(Box::new(crate::chunk::FullLight {
                    sky: crate::chunk::NibbleRows::from_rows(&sky_rows),
                    block: crate::chunk::NibbleRows::from_rows(&block_rows),
                })),
            }
        })
        .collect()
}

/// Move a worker's light into current sections, preserving later block/biome
/// edits and immutable snapshots retained by other workers.
pub fn apply_lighting(chunk: &mut Chunk, lights: Vec<Light>) {
    for (section, light) in chunk.sections.iter_mut().zip(lights) {
        // A shared section already lit so stays as it is.
        if let (Light::Uniform(a), Light::Uniform(b)) = (&section.light, &light)
            && a == b
        {
            continue;
        }
        Arc::make_mut(section).light = light;
    }
    crate::chunk::share_uniform(&mut chunk.sections);
}

/// `apply_lighting` for a chunk lit before: writes only the sections whose
/// light changed and adds the cells that changed to `changed`.
pub fn apply_relighting(chunk: &mut Chunk, lights: Vec<Light>, changed: &mut LightChanges) {
    changed.keyed(chunk.layout());
    for (sy, (section, light)) in chunk.sections.iter_mut().zip(lights).enumerate() {
        let old = &section.light;
        let classes = match (old, &light) {
            (Light::Uniform(a), Light::Uniform(b)) if a == b => continue,
            // (most sections of a chunk relit for a neighbour's edit keep their light: the forms are
            // canonical, so one comparison of the storage)
            _ if old.same_as(&light) => continue,
            _ => LightChanges::classes_differing(&old.to_array(), &light.to_array()),
        };
        if classes != 0 {
            changed.add((chunk.x, sy as i32, chunk.z), classes);
            Arc::make_mut(section).light = light;
        }
    }
}

/// `DataLayer.get`: the nibble at index `i` (`y << 8 | z << 4 | x`), low first.
#[inline]
fn nibble(layer: &[u8], i: usize) -> u8 {
    (layer[i >> 1] >> ((i & 1) * 4)) & 15
}

/// Whether `Section::compact` would collapse non-minimal block or biome storage.
#[inline]
fn section_needs_compact(section: &Section) -> bool {
    (section.blocks.bits() != 0 && section.blocks.uniform().is_some())
        || (section.biomes.bits() != 0 && section.biomes.uniform().is_some())
}

/// Exact variant-and-payload equality between two already-compact `Light` values.
#[inline]
fn light_exact_eq(a: &Light, b: &Light) -> bool {
    match (a, b) {
        (Light::Uniform(x), Light::Uniform(y)) => x == y,
        (Light::Sky(a, x), Light::Sky(b, y)) | (Light::Block(a, x), Light::Block(b, y)) => {
            x == y && a == b
        }
        (Light::Full(a), Light::Full(b)) => a == b,
        _ => false,
    }
}

/// A column's light as vanilla stores it, two DataLayers per section (sky,
/// block; `layers[i]` for section `i`, `None` where no layer is stored), into
/// the sections' packed light, which then needs no light job. A missing sky
/// layer repeats the bottom layer of the nearest stored one above it, and
/// `above` (per `z << 4 | x`) above the highest
/// (`SkyLightSectionStorage.getLightValue`); a missing block layer is dark.
pub fn light_from_layers<L: AsRef<[u8]>>(
    chunk: &mut Chunk,
    layers: &[(Option<L>, Option<L>)],
    mut above: [u8; 256],
    sky_light: bool,
) {
    let sections = chunk.sections.len();
    for (si, (sky, block)) in layers.iter().enumerate().take(sections).rev() {
        let sky = sky.as_ref().filter(|_| sky_light);
        if sky.is_none() && block.is_none() && above.iter().all(|&v| v == above[0]) {
            let target = above[0] << 4;
            let current = &chunk.sections[si];
            if matches!(current.light, Light::Uniform(v) if v == target)
                && !section_needs_compact(current)
            {
                continue;
            }
            let section = Arc::make_mut(&mut chunk.sections[si]);
            section.light = Light::Uniform(target);
            section.compact();
            continue;
        }
        if let Some(sky) = sky
            && block.is_none()
            && sky.as_ref().len() == 2048
        {
            let slice = sky.as_ref();
            for (i, a) in above.iter_mut().enumerate() {
                *a = nibble(slice, i);
            }
            let first = slice[0];
            if first & 15 == first >> 4 && slice.iter().all(|&b| b == first) {
                let target = (first & 15) << 4;
                let current = &chunk.sections[si];
                if matches!(current.light, Light::Uniform(v) if v == target)
                    && !section_needs_compact(current)
                {
                    continue;
                }
                let section = Arc::make_mut(&mut chunk.sections[si]);
                section.light = Light::Uniform(target);
                section.compact();
            } else {
                let layer: &[u8; 2048] = slice.try_into().expect("checked 2048 bytes");
                let current = &chunk.sections[si];
                if matches!(&current.light, Light::Sky(rows, 0) if {
                    let mut buf = [0u8; 2048];
                    rows.write_layer(&mut buf);
                    &buf[..] == slice
                }) && !section_needs_compact(current)
                {
                    continue;
                }
                let section = Arc::make_mut(&mut chunk.sections[si]);
                section.light = Light::Sky(crate::chunk::NibbleRows::from_layer(layer), 0);
                section.compact();
            }
            continue;
        }
        let mut data = [0u8; 4096];
        let sky_arr: Option<&[u8; 2048]> = sky.and_then(|s| s.as_ref().try_into().ok());
        let blk_arr: Option<&[u8; 2048]> = block.as_ref().and_then(|b| b.as_ref().try_into().ok());
        match (sky_arr, blk_arr) {
            (Some(s), Some(b)) => {
                horizon_simd::nibble::merge_nibble_layers(s, b, &mut data);
            }
            (None, Some(b)) if sky.is_none() => {
                let mut sky_layer = [0u8; 2048];
                let mut plane = [0u8; 128];
                for (dst, pair) in plane.iter_mut().zip(above.as_chunks::<2>().0) {
                    *dst = (pair[0] & 15) | ((pair[1] & 15) << 4);
                }
                for chunk in sky_layer.as_chunks_mut::<128>().0 {
                    *chunk = plane;
                }
                horizon_simd::nibble::merge_nibble_layers(&sky_layer, b, &mut data);
            }
            (None, None) if sky.is_none() && block.is_none() => {
                let mut plane = [0u8; 256];
                for (dst, &a) in plane.iter_mut().zip(&above) {
                    *dst = a << 4;
                }
                for chunk in data.as_chunks_mut::<256>().0 {
                    *chunk = plane;
                }
            }
            _ => {
                for (i, packed) in data.iter_mut().enumerate() {
                    let s = sky.map_or(above[i & 255], |a| nibble(a.as_ref(), i));
                    let b = block.as_ref().map_or(0, |a| nibble(a.as_ref(), i));
                    *packed = s << 4 | b;
                }
            }
        }
        for (a, &d) in above.iter_mut().zip(&data[..256]) {
            *a = d >> 4;
        }
        let new_light = Light::from_slice(&data);
        let current = &chunk.sections[si];
        if light_exact_eq(&current.light, &new_light) && !section_needs_compact(current) {
            continue;
        }
        let section = Arc::make_mut(&mut chunk.sections[si]);
        section.light = new_light;
        section.compact();
    }
    crate::chunk::share_uniform(&mut chunk.sections);
    chunk.lit = true;
    chunk.light_loaded = true;
}

/// A light update's layers (`LevelLightEngine.queueSectionData`): each one
/// given replaces that kind of light in its section, the other kind stays.
/// Returns the sections whose light changed.
pub fn update_light_layers<L: AsRef<[u8]>>(
    chunk: &mut Chunk,
    layers: &[(Option<L>, Option<L>)],
    sky_light: bool,
) -> Vec<usize> {
    let mut changed = Vec::new();
    let sections = chunk.sections.len();
    for (si, (sky, block)) in layers.iter().enumerate().take(sections) {
        let sky = sky.as_ref().filter(|_| sky_light);
        if sky.is_none() && block.is_none() {
            continue;
        }
        let old = &chunk.sections[si].light;
        let mut data = [0u8; 4096];
        let sky_arr: Option<&[u8; 2048]> = sky.and_then(|s| s.as_ref().try_into().ok());
        let blk_arr: Option<&[u8; 2048]> = block.as_ref().and_then(|b| b.as_ref().try_into().ok());
        match (sky_arr, blk_arr) {
            (Some(s), Some(b)) => {
                horizon_simd::nibble::merge_nibble_layers(s, b, &mut data);
            }
            (Some(s), None) if block.is_none() => {
                let mut old_block = [0u8; 2048];
                old.write_layer(false, &mut old_block);
                horizon_simd::nibble::merge_nibble_layers(s, &old_block, &mut data);
            }
            (None, Some(b)) if sky.is_none() => {
                let mut old_sky = [0u8; 2048];
                old.write_layer(true, &mut old_sky);
                horizon_simd::nibble::merge_nibble_layers(&old_sky, b, &mut data);
            }
            _ => {
                for (i, packed) in data.iter_mut().enumerate() {
                    let was = old.get(i);
                    let s = sky.map_or(was >> 4, |a| nibble(a.as_ref(), i));
                    let b = block.as_ref().map_or(was & 15, |a| nibble(a.as_ref(), i));
                    *packed = s << 4 | b;
                }
            }
        }
        let unchanged = match old {
            Light::Uniform(v) => data.iter().all(|&b| b == *v),
            _ => {
                let mut prev = [0u8; 4096];
                old.copy_run(0, &mut prev);
                prev == data
            }
        };
        if unchanged {
            continue;
        }
        let section = Arc::make_mut(&mut chunk.sections[si]);
        section.light = Light::from_slice(&data);
        section.compact();
        changed.push(si);
    }
    changed
}

/// Resident chunks the incremental relighter reads and writes.
pub trait LightWorld {
    /// Section `s` of chunk (cx, cz), None unless the chunk is loaded and lit.
    fn section(&self, cx: i32, s: usize, cz: i32) -> Option<&Arc<Section>>;
    /// Replace the light of a section `section` returned.
    fn set_section_light(&mut self, cx: i32, s: usize, cz: i32, light: Light);
    /// The column the world's chunks hold (its level's).
    fn layout(&self) -> ColumnLayout;
    /// What a part answered for the `dynamic_light` cell at (x, y, z), if its chunk holds an
    /// answer (`Chunk::dynamic_emission`).
    fn dynamic_emission(&self, x: i32, y: i32, z: i32) -> Option<u8>;
}
impl<S: std::hash::BuildHasher> LightWorld for HashMap<(i32, i32), Arc<Chunk>, S> {
    fn layout(&self) -> ColumnLayout {
        self.values()
            .next()
            .map_or(ColumnLayout::VANILLA, |c| c.layout())
    }
    fn dynamic_emission(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        let chunk = self.get(&(x >> 4, z >> 4))?;
        chunk
            .dynamic_emission
            .get(&chunk.dynamic_cell(x, y, z)?)
            .copied()
    }
    fn section(&self, cx: i32, s: usize, cz: i32) -> Option<&Arc<Section>> {
        self.get(&(cx, cz))
            .filter(|c| c.lit)
            .map(|c| &c.sections[s])
    }
    fn set_section_light(&mut self, cx: i32, s: usize, cz: i32, light: Light) {
        if let Some(chunk) = self.get_mut(&(cx, cz)) {
            Arc::make_mut(&mut Arc::make_mut(chunk).sections[s]).light = light;
        }
    }
}
/// The sections one relight touches, held for the whole flood fill so each
/// cell access is an array index instead of a chunk lookup. Light a section
/// gets written is copied out on the first write and stored back by `finish`.
struct Region<'w, 's> {
    world: &'w mut dyn LightWorld,
    layout: ColumnLayout,
    slots: &'s mut Vec<Slot>,
    /// Section key (cx, s, cz) to slot, `NONE` where the chunk isn't lit.
    index: &'s mut FxHashMap<Pos, u32>,
    last: (Pos, u32),
}
struct Slot {
    key: Pos,
    /// The world's section; its light is the value before this relight.
    section: Arc<Section>,
    light: Option<Box<[u8; 4096]>>,
    /// Lazy palette emission cache for `lt_sources`: 0 = unknown, 1 = none, 2 = may emit.
    has_emitters: u8,
    /// Lazy palette shape cache for `relight_layer`: 0 = unknown, 1 = none, 2 = may have shaped.
    has_shaped: u8,
}
impl Slot {
    #[inline(always)]
    fn level_at(&self, sky: bool, i: usize) -> u8 {
        let packed = match &self.light {
            Some(light) => light[i],
            None => self.section.light(i),
        };
        if sky { packed >> 4 } else { packed & 15 }
    }
    #[inline(always)]
    fn set_level_at(&mut self, sky: bool, i: usize, value: u8) {
        let light = self
            .light
            .get_or_insert_with(|| self.section.light.to_array());
        let old = light[i];
        light[i] = if sky {
            (old & 0x0F) | (value << 4)
        } else {
            (old & 0xF0) | value
        };
    }
    #[inline]
    fn may_emit(&mut self, tables: &LightTables) -> bool {
        if self.has_emitters == 0 {
            let emits = if self.section.blocks.bits() == 0 {
                tables.info[self.section.get(0) as usize] > 0xFFFF
            } else if let Some(list) = self.section.blocks.palette() {
                list.iter().any(|&id| tables.info[id as usize] > 0xFFFF)
            } else {
                true
            };
            self.has_emitters = if emits { 2 } else { 1 };
        }
        self.has_emitters == 2
    }
    #[inline]
    fn may_be_shaped(&mut self, tables: &LightTables) -> bool {
        if self.has_shaped == 0 {
            let shaped = if self.section.blocks.bits() == 0 {
                tables.packed_of(self.section.get(0) as usize) >= 16
            } else if let Some(list) = self.section.blocks.palette() {
                list.iter().any(|&id| tables.packed_of(id as usize) >= 16)
            } else {
                true
            };
            self.has_shaped = if shaped { 2 } else { 1 };
        }
        self.has_shaped == 2
    }
}
const NONE: u32 = u32::MAX;
impl Drop for Region<'_, '_> {
    fn drop(&mut self) {
        // Never retain `Arc<Section>` references in thread-local scratch across calls
        // or unwinds, so world sections stay uniquely owned for in-place `Arc::make_mut`.
        self.slots.clear();
        self.index.clear();
    }
}
impl<'w, 's> Region<'w, 's> {
    fn new(world: &'w mut dyn LightWorld, scratch: &'s mut RegionScratch) -> Self {
        scratch.slots.clear();
        scratch.index.clear();
        Self {
            layout: world.layout(),
            world,
            slots: &mut scratch.slots,
            index: &mut scratch.index,
            last: ((i32::MIN, 0, 0), NONE),
        }
    }
    #[inline(always)]
    fn slot(&mut self, x: i32, y: i32, z: i32) -> Option<usize> {
        let s = self.layout.section_index(y)?;
        let key = (x >> 4, s as i32, z >> 4);
        if self.last.0 != key {
            self.last = (key, self.load(key));
        }
        (self.last.1 != NONE).then_some(self.last.1 as usize)
    }
    fn load(&mut self, key: Pos) -> u32 {
        if let Some(&slot) = self.index.get(&key) {
            return slot;
        }
        let slot = match self.world.section(key.0, key.1 as usize, key.2) {
            Some(section) => {
                self.slots.push(Slot {
                    key,
                    section: section.clone(),
                    light: None,
                    has_emitters: 0,
                    has_shaped: 0,
                });
                (self.slots.len() - 1) as u32
            }
            None => NONE,
        };
        self.index.insert(key, slot);
        slot
    }
    /// What a cell of known `state` emits: its state's light, or a `dynamic_light` state's
    /// stored answer.
    #[inline]
    fn emission_of(&self, tables: &LightTables, state: u32, x: i32, y: i32, z: i32) -> u8 {
        let info = tables.info[state as usize];
        if info <= 0xFFFF {
            return 0;
        }
        let own = ((info >> 16) & 15) as u8;
        if info & DYNAMIC == 0 {
            own
        } else {
            self.world.dynamic_emission(x, y, z).unwrap_or(own).min(15)
        }
    }
    /// Store back the light of every section whose values changed and record
    /// the exact changed cell classes in `changed`, and every column the flood
    /// fill wrote, net change or not (`LightChanges::touched`).
    fn finish(self, changed: &mut LightChanges) {
        for slot in self.slots.drain(..) {
            let Some(light) = slot.light else {
                continue;
            };
            changed.touched.insert((slot.key.0, slot.key.2));
            let classes = classes_differing_light(&slot.section.light, &light);
            if classes == 0 {
                continue;
            }
            changed.add(slot.key, classes);
            // Drop the clone first so the world's section isn't copied.
            drop(slot.section);
            let (cx, s, cz) = slot.key;
            self.world
                .set_section_light(cx, s as usize, cz, Light::packed(light));
        }
    }
}
type Pos = (i32, i32, i32);
/// Changed light by section, as vanilla's light engine reports it to
/// `LevelRenderer` (`setSectionDirty`) instead of cell by cell: for each
/// section (x, section index, z), a bit per class of position the changed
/// cells take in it, `3 * 3 * 3` classes for the low face, the inside and the
/// high face of each axis. Meshes sample light one block across a face, so the
/// class says which neighbouring sections a change dirties too.
#[derive(Clone, Debug, Default)]
pub struct LightChanges {
    sections: FxHashMap<Pos, u32>,
    /// The column the section indexes count in.
    layout: ColumnLayout,
    /// Columns (x, z) a relight wrote light in, also where a cell went dark and came back to
    /// the same level: `beside_unlit` needs them, as the light an unlit neighbour sends in can
    /// differ from what the edit restored.
    touched: FxHashSet<(i32, i32)>,
    /// Cells a relight was asked for on a column's side face, also where no light changed:
    /// the edit may have opened the face to light from the column beyond (`beside_unlit`).
    edges: Vec<Pos>,
}
/// The changed cells only: `touched` is a relight's working set, not a change.
impl PartialEq for LightChanges {
    fn eq(&self, other: &Self) -> bool {
        self.sections == other.sections && self.layout == other.layout
    }
}
impl LightChanges {
    /// Changes in chunks of `layout`: what the relighter or a light job adds
    /// after this (they all come from one level).
    pub fn keyed(&mut self, layout: ColumnLayout) {
        debug_assert!(self.sections.is_empty() || self.layout == layout);
        self.layout = layout;
    }
    /// A cell whose stored light changed.
    #[inline]
    pub fn push(&mut self, (x, y, z): Pos) {
        let key = (x >> 4, (y - self.layout.min_y()) >> 4, z >> 4);
        *self.sections.entry(key).or_default() |= 1 << Self::class(x, y, z);
    }
    /// Cells of section `key` (x, section index, z) in the given classes.
    pub fn add(&mut self, key: Pos, classes: u32) {
        *self.sections.entry(key).or_default() |= classes;
    }
    /// The class of a cell in its section: per axis 0 on the low face, 1
    /// inside, 2 on the high face.
    fn class(x: i32, y: i32, z: i32) -> u32 {
        let axis = |v: i32| match v & 15 {
            0 => 0,
            15 => 2,
            _ => 1,
        };
        axis(x) + 3 * axis(y) + 9 * axis(z)
    }
    /// The classes (bit `class`) of the cells, in a section's index order (`y << 8 | z << 4 | x`), where `a` and
    /// `b` differ.
    pub fn classes_differing<T: PartialEq>(a: &[T; 4096], b: &[T; 4096]) -> u32 {
        let mut classes = 0;
        // (a row of 16 along x at a time: the rows alike, most of them, cost one comparison)
        let (rows_a, rows_b) = (a.as_chunks::<16>().0, b.as_chunks::<16>().0);
        for (row, (ra, rb)) in rows_a.iter().zip(rows_b).enumerate() {
            if ra == rb {
                continue;
            }
            let (y, z) = ((row >> 4) as i32, (row & 15) as i32);
            for x in 0..16 {
                if ra[x] != rb[x] {
                    classes |= 1 << Self::class(x as i32, y, z);
                }
            }
        }
        classes
    }
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }
    /// The sections (x, section index, z) holding changed cells.
    pub fn sections(&self) -> impl Iterator<Item = Pos> + '_ {
        self.sections.keys().copied()
    }
    /// Every section (x, section index, z) whose cells lie within one block
    /// of a changed cell, section indexes outside the column left out (a
    /// section next to several changed ones comes once for each).
    pub fn dirty_sections(&self, mut out: impl FnMut(Pos)) {
        // Per class, the bit set of neighbour offsets (dx, dy, dz in -1..=1,
        // bit (dx + 1) + 3 (dy + 1) + 9 (dz + 1)) its cells reach.
        const REACH: [u32; 27] = {
            let mut reach = [0; 27];
            let mut class = 0;
            while class < 27 {
                let axis = [class % 3, class / 3 % 3, class / 9];
                let mut offset = 0;
                while offset < 27 {
                    let d = [offset % 3, offset / 3 % 3, offset / 9];
                    // Every class reaches its own section (d = 1, offset 0);
                    // the low face also -1 (d = 0), the high face +1 (d = 2).
                    if (d[0] == 1 || d[0] == axis[0])
                        && (d[1] == 1 || d[1] == axis[1])
                        && (d[2] == 1 || d[2] == axis[2])
                    {
                        reach[class] |= 1 << offset;
                    }
                    offset += 1;
                }
                class += 1;
            }
            reach
        };
        let sections = self.layout.sections() as i32;
        for (&(x, sy, z), &classes) in &self.sections {
            let mut offsets = 0;
            let mut rest = classes;
            while rest != 0 {
                offsets |= REACH[rest.trailing_zeros() as usize];
                rest &= rest - 1;
            }
            while offsets != 0 {
                let o = offsets.trailing_zeros() as i32;
                offsets &= offsets - 1;
                let s = sy + o / 3 % 3 - 1;
                if (0..sections).contains(&s) {
                    out((x + o % 3 - 1, s, z + o / 9 - 1));
                }
            }
        }
    }
}
#[inline(always)]
fn axis_class(v: usize) -> u32 {
    match v & 15 {
        0 => 0,
        15 => 2,
        _ => 1,
    }
}

#[inline]
fn row_diff_classes(row: usize, ra: &[u8; 16], rb: &[u8; 16]) -> u32 {
    if ra == rb {
        return 0;
    }
    let base = 3 * axis_class(row >> 4) + 9 * axis_class(row & 15);
    let mut classes = 0u32;
    if ra[0] != rb[0] {
        classes |= 1 << base;
    }
    if ra[15] != rb[15] {
        classes |= 1 << (base + 2);
    }
    if ra[1..15] != rb[1..15] {
        classes |= 1 << (base + 1);
    }
    classes
}

/// The classes (bit `LightChanges::class`) of the cells, in section index order
/// (`y << 8 | z << 4 | x`), where `old` and `new` differ.
fn classes_differing_light(old: &Light, new: &[u8; 4096]) -> u32 {
    let mut classes = 0u32;
    let rows_new = new.as_chunks::<16>().0;
    match old {
        Light::Uniform(v) => {
            let uniform = [*v; 16];
            for (row, rb) in rows_new.iter().enumerate() {
                classes |= row_diff_classes(row, &uniform, rb);
            }
        }
        Light::Sky(..) | Light::Block(..) | Light::Full(..) => {
            let mut old_row = [0u8; 16];
            for (row, rb) in rows_new.iter().enumerate() {
                old.copy_run(row << 4, &mut old_row);
                classes |= row_diff_classes(row, &old_row, rb);
            }
        }
    }
    classes
}

/// `ChunkSkyLightSources`: the Y of the upper block of the highest occluded
/// edge in the column (every block at or above it is a sky source).
/// Reads sections directly from `world` without cloning `Arc<Section>` into
/// `Region::slots`.
fn lowest_sky_source(world: &Region<'_, '_>, tables: &LightTables, x: i32, z: i32) -> i32 {
    let layout = world.layout;
    let (min_y, max_y) = (layout.min_y(), layout.max_y());
    let sections = layout.sections();
    if sections == 0 {
        return min_y;
    }
    let (cx, cz) = (x >> 4, z >> 4);
    let col_i = (((z & 15) << 4) | (x & 15)) as usize;
    let mut s = sections - 1;
    let Some(mut section) = world.world.section(cx, s, cz) else {
        return min_y;
    };
    let mut y = max_y - 1;
    let mut top = tables.packed_of(section.get((15 << 8) | col_i) as usize);
    while y > min_y {
        let next_y = y - 1;
        let next_s = ((next_y - min_y) >> 4) as usize;
        if next_s != s {
            let Some(sec) = world.world.section(cx, next_s, cz) else {
                break;
            };
            s = next_s;
            section = sec;
        }
        // A section of one state that lets light through itself (the air of
        // a tall column) holds no source edge: go to its bottom block.
        if section.blocks.bits() == 0 {
            let state = tables.packed_of(section.get(0) as usize);
            if state == top && !tables.packed_edge_occluded(top, top) {
                y = layout.section_y(s);
                continue;
            }
        }
        let bottom =
            tables.packed_of(section.get((((next_y & 15) as usize) << 8) | col_i) as usize);
        if tables.packed_edge_occluded(top, bottom) {
            return y;
        }
        top = bottom;
        y = next_y;
    }
    min_y
}
/// Vanilla's `checkBlock` + `runLightUpdates` for changed positions on
/// resident, lit chunks: clear the light that may have come through or from
/// the old states (decrease pass), then re-seed sources and propagate back in
/// from the brighter boundary (increase pass). Adds every position whose
/// stored light changed to `changed`, for remeshing. `force` clears around each position
/// as if it had been fully lit, for light computed from outdated blocks.
pub fn relight(
    world: &mut impl LightWorld,
    tables: &LightTables,
    sky_light: bool,
    positions: &[Pos],
    force: bool,
    changed: &mut LightChanges,
) {
    changed.keyed(world.layout());
    if positions.is_empty() {
        return;
    }
    changed.edges.extend(
        positions
            .iter()
            .filter(|&&(x, _, z)| matches!(x & 15, 0 | 15) || matches!(z & 15, 0 | 15)),
    );
    let mut run = |scratch: &mut RelightScratch| {
        scratch.clear();
        {
            let mut region = Region::new(world, &mut scratch.region);
            relight_region(
                &mut region,
                tables,
                sky_light,
                positions,
                force,
                &mut scratch.queues,
                &mut scratch.sky_seeds,
            );
            region.finish(changed);
        }
        scratch.clear();
    };
    let reused = RELIGHT_SCRATCH
        .try_with(|cell| {
            if let Ok(mut scratch) = cell.try_borrow_mut() {
                run(&mut scratch);
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if !reused {
        let mut local = RelightScratch::new();
        run(&mut local);
    }
}
/// The columns `changed` touched that border a loaded column not lit yet
/// (`unlit`). `relight` reads and writes only lit columns, so an edit's
/// darkening can take away light such a neighbour sends in and never put it
/// back, and nothing relights the column when that neighbour's own light
/// lands: an air block at 0 beside one at 6 (#2786). Vanilla's light engine
/// keeps one light storage for every chunk, so its edits and its chunk
/// lighting see each other. These columns need a full light job, which
/// lights them from the blocks of their whole 3x3, that neighbour's included.
/// Only an edit that reaches such a neighbour asks for them.
pub fn beside_unlit(changed: &LightChanges, unlit: impl Fn(i32, i32) -> bool) -> Vec<(i32, i32)> {
    if !reaches_unlit(changed, &unlit) {
        return Vec::new();
    }
    let mut columns: Vec<(i32, i32)> = changed
        .sections()
        .map(|(x, _, z)| (x, z))
        .chain(changed.touched.iter().copied())
        .collect();
    columns.sort_unstable();
    columns.dedup();
    columns.retain(|&(x, z)| {
        (-1..=1).any(|dz| (-1..=1).any(|dx| (dx, dz) != (0, 0) && unlit(x + dx, z + dz)))
    });
    columns
}
/// Whether the edited cells, or the light they changed, reach a face shared with an
/// `unlit` column. Light passes between two columns only through that face, so a relight that
/// left every cell on it as it was, away from the edits, already holds what a full job would.
fn reaches_unlit(changed: &LightChanges, unlit: impl Fn(i32, i32) -> bool) -> bool {
    changed.edges.iter().any(|&(x, _, z)| {
        let (cx, cz) = (x >> 4, z >> 4);
        (x & 15 == 0 && unlit(cx - 1, cz))
            || (x & 15 == 15 && unlit(cx + 1, cz))
            || (z & 15 == 0 && unlit(cx, cz - 1))
            || (z & 15 == 15 && unlit(cx, cz + 1))
    }) || changed.sections.iter().any(|(&(x, _, z), &classes)| {
        // Classes (`LightChanges::class`) on the low and high face of x, and of z.
        const X_LOW: u32 = {
            let (mut mask, mut class) = (0, 0);
            while class < 27 {
                mask |= 1 << class;
                class += 3;
            }
            mask
        };
        const FACES: [(u32, i32, i32); 4] = [
            (X_LOW, -1, 0),
            (X_LOW << 2, 1, 0),
            (0x1FF, 0, -1),
            (0x1FF << 18, 0, 1),
        ];
        FACES
            .iter()
            .any(|&(mask, dx, dz)| classes & mask != 0 && unlit(x + dx, z + dz))
    })
}
fn relight_region(
    world: &mut Region<'_, '_>,
    tables: &LightTables,
    sky_light: bool,
    positions: &[Pos],
    force: bool,
    queues: &mut RelightQueues,
    sky_seeds: &mut Vec<Pos>,
) {
    crate::spans::time("lt_block", || {
        relight_layer(world, tables, false, positions, force, queues)
    });
    if sky_light {
        let layout = world.layout;
        let (min_y, max_y, sections) = (layout.min_y(), layout.max_y(), layout.sections());
        sky_seeds.clear();
        sky_seeds.extend_from_slice(positions);
        queues.sources.clear();
        crate::spans::time("lt_columns", || {
            for &(x, _, z) in positions {
                if queues.sources.contains_key(&(x, z)) {
                    continue;
                }
                let source = lowest_sky_source(world, tables, x, z);
                queues.sources.insert((x, z), source);
                let (cx, cz) = (x >> 4, z >> 4);
                let col_i = (((z & 15) << 4) | (x & 15)) as usize;
                // Cells whose source status changed: non-15 at or above the new
                // lowest source, and old 15s (sources) below it. `lt_block` never
                // mutates sky nibbles, so we inspect `world.world.section` directly
                // and skip uniform `sky == 15` sections in O(1).
                if source < max_y {
                    let start_s = ((source - min_y) >> 4) as usize;
                    for s in start_s..sections {
                        let Some(section) = world.world.section(cx, s, cz) else {
                            continue;
                        };
                        let sec_y = layout.section_y(s);
                        let y_lo = source.max(sec_y);
                        let y_hi = sec_y + 15;
                        match &section.light {
                            Light::Uniform(v) if (v >> 4) == 15 => continue,
                            Light::Block(_, sky_val) if *sky_val == 15 => continue,
                            Light::Uniform(_) | Light::Block(..) => {
                                for y in y_lo..=y_hi {
                                    sky_seeds.push((x, y, z));
                                }
                            }
                            Light::Sky(rows, _) => {
                                for y in y_lo..=y_hi {
                                    let i = (((y & 15) as usize) << 8) | col_i;
                                    if rows.get(i) != 15 {
                                        sky_seeds.push((x, y, z));
                                    }
                                }
                            }
                            Light::Full(a) => {
                                for y in y_lo..=y_hi {
                                    let i = (((y & 15) as usize) << 8) | col_i;
                                    if a.sky.get(i) != 15 {
                                        sky_seeds.push((x, y, z));
                                    }
                                }
                            }
                        }
                    }
                }
                if source > min_y {
                    let mut y = source - 1;
                    let mut s = ((y - min_y) >> 4) as usize;
                    while let Some(section) = world.world.section(cx, s, cz) {
                        let sec_y = layout.section_y(s);
                        match &section.light {
                            Light::Uniform(v) if (v >> 4) != 15 => break,
                            Light::Block(_, sky_val) if *sky_val != 15 => break,
                            Light::Uniform(_) | Light::Block(..) => {
                                while y >= sec_y {
                                    sky_seeds.push((x, y, z));
                                    y -= 1;
                                }
                            }
                            Light::Sky(rows, _) => {
                                let mut stopped = false;
                                while y >= sec_y {
                                    let i = (((y & 15) as usize) << 8) | col_i;
                                    if rows.get(i) == 15 {
                                        sky_seeds.push((x, y, z));
                                        y -= 1;
                                    } else {
                                        stopped = true;
                                        break;
                                    }
                                }
                                if stopped {
                                    break;
                                }
                            }
                            Light::Full(a) => {
                                let mut stopped = false;
                                while y >= sec_y {
                                    let i = (((y & 15) as usize) << 8) | col_i;
                                    if a.sky.get(i) == 15 {
                                        sky_seeds.push((x, y, z));
                                        y -= 1;
                                    } else {
                                        stopped = true;
                                        break;
                                    }
                                }
                                if stopped {
                                    break;
                                }
                            }
                        }
                        if s == 0 {
                            break;
                        }
                        s -= 1;
                    }
                }
            }
        });
        crate::spans::time("lt_sky", || {
            relight_layer(world, tables, true, sky_seeds, force, queues)
        });
    }
}
fn relight_layer(
    world: &mut Region<'_, '_>,
    tables: &LightTables,
    sky: bool,
    seeds: &[Pos],
    force: bool,
    queues: &mut RelightQueues,
) {
    queues.decrease.clear();
    queues.cleared.clear();
    for bucket in &mut queues.increase {
        bucket.clear();
    }

    if seeds.len() > queues.decrease.capacity() {
        queues.decrease.reserve(seeds.len());
    }
    if seeds.len() > queues.cleared.capacity() {
        queues.cleared.reserve(seeds.len());
    }

    let decrease = &mut queues.decrease;
    let cleared = &mut queues.cleared;
    let increase = &mut queues.increase;
    for &p in seeds {
        let Some(slot_idx) = world.slot(p.0, p.1, p.2) else {
            continue;
        };
        let i = index(p.0, p.1, p.2);
        let old = world.slots[slot_idx].level_at(sky, i);
        // `BlockLightEngine.checkNode`: a block emitting at least the light
        // already there keeps it and pulls its neighbours' light in. Clearing
        // it would darken and relight everything it lit (flowing lava next to
        // lava: thousands of cells per block).
        if !sky && !force && old > 0 {
            let state = world.slots[slot_idx].section.get(i);
            let emission = world.emission_of(tables, state, p.0, p.1, p.2);
            if emission >= old {
                if emission > old {
                    world.slots[slot_idx].set_level_at(false, i, emission);
                }
                decrease.push_back((p, 0));
                if emission > 1 {
                    let shaped = if tables.packed_of(state as usize) >= 16 {
                        FROM_SHAPED
                    } else {
                        0
                    };
                    increase[(emission - 2) as usize]
                        .push(IncreaseEntry::new(p, ALL_DIRS_U8 | shaped));
                }
                continue;
            }
        }
        if old > 0 {
            world.slots[slot_idx].set_level_at(sky, i, 0);
        }
        cleared.push(p);
        decrease.push_back((p, if force { 15 } else { old }));
    }
    while let Some((p, from)) = decrease.pop_front() {
        let Some(from_slot) = world.slot(p.0, p.1, p.2) else {
            continue;
        };
        let from_i = index(p.0, p.1, p.2);
        let (lx, ly, lz) = (from_i & 15, from_i >> 8, (from_i >> 4) & 15);
        let clear_sky_down = sky && from == 15;
        macro_rules! step_decrease {
            ($d:expr, $q:expr, $same_section:expr, $same_i:expr, $dir:tt) => {{
                let q = $q;
                let resolved = if $same_section {
                    Some((from_slot, $same_i))
                } else {
                    world.slot(q.0, q.1, q.2).map(|s| (s, index(q.0, q.1, q.2)))
                };
                if let Some((to_slot, to_i)) = resolved {
                    let l = world.slots[to_slot].level_at(sky, to_i);
                    if l != 0 {
                        if step_decrease!(@cond $dir, l) {
                            world.slots[to_slot].set_level_at(sky, to_i, 0);
                            cleared.push(q);
                            decrease.push_back((q, l));
                        } else if l > 1 {
                            let dirs = if force { ALL_DIRS_U8 } else { 1u8 << ($d ^ 1) };
                            let shaped = if world.slots[to_slot].may_be_shaped(tables) {
                                FROM_SHAPED
                            } else {
                                0
                            };
                            increase[(l - 2) as usize].push(IncreaseEntry::new(q, dirs | shaped));
                        }
                    }
                }
            }};
            (@cond down, $l:expr) => {
                $l < from || (clear_sky_down && $l == 15)
            };
            (@cond other, $l:expr) => {
                $l < from
            };
        }
        // Sky light runs straight down without loss, so a 15 below a cleared 15
        // may have come from it too.
        step_decrease!(0, (p.0, p.1 - 1, p.2), ly > 0, from_i - 256, down);
        step_decrease!(1, (p.0, p.1 + 1, p.2), ly < 15, from_i + 256, other);
        step_decrease!(2, (p.0, p.1, p.2 - 1), lz > 0, from_i - 16, other);
        step_decrease!(3, (p.0, p.1, p.2 + 1), lz < 15, from_i + 16, other);
        step_decrease!(4, (p.0 - 1, p.1, p.2), lx > 0, from_i - 1, other);
        step_decrease!(5, (p.0 + 1, p.1, p.2), lx < 15, from_i + 1, other);
    }
    // Sources inside the cleared area light up again.
    let sources = &mut queues.sources;
    let mut last_xz = (i32::MIN, i32::MIN);
    let mut last_lowest = 0;
    crate::spans::time("lt_sources", || {
        if sky {
            for &p in &*cleared {
                let lowest = if (p.0, p.2) == last_xz {
                    last_lowest
                } else {
                    let lowest = *sources
                        .entry((p.0, p.2))
                        .or_insert_with(|| lowest_sky_source(world, tables, p.0, p.2));
                    last_xz = (p.0, p.2);
                    last_lowest = lowest;
                    lowest
                };
                if p.1 >= lowest
                    && let Some(slot_idx) = world.slot(p.0, p.1, p.2)
                {
                    let i = index(p.0, p.1, p.2);
                    if world.slots[slot_idx].level_at(true, i) < 15 {
                        world.slots[slot_idx].set_level_at(true, i, 15);
                        let dirs = if force {
                            ALL_DIRS_U8
                        } else if p.1 > lowest {
                            ALL_DIRS_U8 & !(DIR_UP_U8 | DIR_DOWN_U8)
                        } else {
                            ALL_DIRS_U8 & !DIR_UP_U8
                        };
                        let shaped = if world.slots[slot_idx].may_be_shaped(tables) {
                            FROM_SHAPED
                        } else {
                            0
                        };
                        increase[13].push(IncreaseEntry::new(p, dirs | shaped));
                    }
                }
            }
        } else {
            for &p in &*cleared {
                let Some(slot_idx) = world.slot(p.0, p.1, p.2) else {
                    continue;
                };
                if !world.slots[slot_idx].may_emit(tables) {
                    continue;
                }
                let i = index(p.0, p.1, p.2);
                let state = world.slots[slot_idx].section.get(i);
                let seed = world.emission_of(tables, state, p.0, p.1, p.2);
                if seed > world.slots[slot_idx].level_at(false, i) {
                    world.slots[slot_idx].set_level_at(false, i, seed);
                    if seed > 1 {
                        let shaped = if tables.packed_of(state as usize) >= 16 {
                            FROM_SHAPED
                        } else {
                            0
                        };
                        increase[(seed - 2) as usize]
                            .push(IncreaseEntry::new(p, ALL_DIRS_U8 | shaped));
                    }
                }
            }
        }
    });
    // 14-bucket descending BFS (levels 15 down to 2) with light-first pruning,
    // 6-bit direction masks, `from_shaped` skip, and single-slot same-section
    // neighbour expansion.
    for b in (0..14).rev() {
        let l = (b + 2) as u8;
        let min_threshold = l - 1;
        let (lower, rest) = increase.split_at_mut(b);
        for &entry in &rest[0] {
            let p = entry.pos;
            let Some(from_slot) = world.slot(p.0, p.1, p.2) else {
                continue;
            };
            let from_i = index(p.0, p.1, p.2);
            if world.slots[from_slot].level_at(sky, from_i) != l {
                continue;
            }
            let dirs = entry.flags;
            let from_shaped = dirs & FROM_SHAPED != 0;
            let mut from_p: Option<u16> = None;
            let (lx, ly, lz) = (from_i & 15, from_i >> 8, (from_i >> 4) & 15);
            macro_rules! step_increase {
                ($d:expr, $q:expr, $same_section:expr, $same_i:expr) => {{
                    if dirs & (1u8 << $d) != 0 {
                        let q = $q;
                        let resolved = if $same_section {
                            Some((from_slot, $same_i))
                        } else {
                            world.slot(q.0, q.1, q.2).map(|s| (s, index(q.0, q.1, q.2)))
                        };
                        if let Some((to_slot, to_i)) = resolved {
                            let ql = world.slots[to_slot].level_at(sky, to_i);
                            if ql < min_threshold {
                                let to_p = tables
                                    .packed_of(world.slots[to_slot].section.get(to_i) as usize);
                                let next = l.saturating_sub(((to_p & 0xF) as u8).max(1));
                                if next > ql {
                                    let unblocked = if !from_shaped {
                                        to_p < 16 || !tables.packed_blocked(0, to_p, $d)
                                    } else {
                                        let fp = *from_p.get_or_insert_with(|| {
                                            tables.packed_of(
                                                world.slots[from_slot].section.get(from_i) as usize,
                                            )
                                        });
                                        (fp | to_p) < 16 || !tables.packed_blocked(fp, to_p, $d)
                                    };
                                    if unblocked {
                                        world.slots[to_slot].set_level_at(sky, to_i, next);
                                        if next > 1 {
                                            let next_flags = (ALL_DIRS_U8 & !(1u8 << ($d ^ 1)))
                                                | if to_p >= 16 { FROM_SHAPED } else { 0 };
                                            lower[(next - 2) as usize]
                                                .push(IncreaseEntry::new(q, next_flags));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }};
            }
            step_increase!(0, (p.0, p.1 - 1, p.2), ly > 0, from_i - 256);
            step_increase!(1, (p.0, p.1 + 1, p.2), ly < 15, from_i + 256);
            step_increase!(2, (p.0, p.1, p.2 - 1), lz > 0, from_i - 16);
            step_increase!(3, (p.0, p.1, p.2 + 1), lz < 15, from_i + 16);
            step_increase!(4, (p.0 - 1, p.1, p.2), lx > 0, from_i - 1);
            step_increase!(5, (p.0 + 1, p.1, p.2), lx < 15, from_i + 1);
        }
        rest[0].clear();
    }
}

#[cfg(test)]
pub(crate) mod tests;
