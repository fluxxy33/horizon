//! Hardware mesh shaders, only on request (#17243): when the player or setting enables
//! `HORIZON_MESH_SHADER=1` and the GPU supports `EXPERIMENTAL_MESH_SHADER`.
//! Uses a direct compute-sliced mesh pipeline (`task: None`), 1-lane-per-quad packed decode,
//! 2D indirect dispatch safety, 4-band front-to-back compaction, and two-phase conservative
//! reversed-Z Hi-Z meshlet occlusion culling.

pub use crate::mesher::meshlet::{GpuMeshlet, MeshletDesc};

/// The mesh shader feature in wgpu.
pub(in crate::gfx) const MESH_SHADER: wgpu::Features = wgpu::Features::EXPERIMENTAL_MESH_SHADER;

/// Default quads emitted per mesh shader workgroup (1 lane per quad, 16 quads = 64 verts, 32 prims,
/// halving LDS usage for ~2x higher RDNA2 CU occupancy).
#[cfg(test)]
pub const MESH_SLICE_QUADS: u32 = 16;

/// Pass filter selecting only opaque, non-fading quads (`fs_opaque` / `ms_vis_opaque`).
pub const PASS_OPAQUE: u32 = 1;

/// Pass filter selecting cutout or fading quads (`fs_solid` / `ms_vis_cutout`).
pub const PASS_CUTOUT: u32 = 2;

/// Number of per-page draw uniform slots (`PASS_OPAQUE`, `PASS_CUTOUT`).
const DRAW_SLOTS: u32 = 2;

/// Number of `u32` words in `PageGpu::indirect` (128 bytes).
const INDIRECT_STATE_WORDS: usize = 32;

/// Byte offsets inside `PageGpu::indirect`.
const OPAQUE_INDIRECT_OFFSET: u64 = 0;
const CUTOUT_INDIRECT_OFFSET: u64 = 16;
const SCATTER_INDIRECT_OFFSET: u64 = 48;
const HIZ_INDIRECT_OFFSET: u64 = 64;
const CUTOUT_SCAN_BLOCKS_INDIRECT_OFFSET: u64 = 80;
const CUTOUT_SCAN_SUMS_INDIRECT_OFFSET: u64 = 96;

/// Minimum storage buffers per compute stage required by `terrain_mesh_cull.wgsl`
/// (8 in `@group(0)` + 2 in `@group(1)`).
const CULL_MIN_STORAGE_BUFFERS: u32 = 10;

/// Margin matching `mesher/sides.rs` when testing eye-to-bucket plane orientation.
#[cfg(test)]
const MESHLET_MARGIN: f32 = 1.0 / 16.0;

/// Distance squared (blocks^2) beyond which a single-frame camera move is treated as a teleport
/// and resets temporal `seen_bits` history to all-visible (64 blocks = 4 chunks/frame).
const TELEPORT_DIST_SQ: f64 = 64.0 * 64.0;

/// Returns `true` when the camera has no previous position or jumped farther than
/// `sqrt(TELEPORT_DIST_SQ)` blocks in a single frame.
fn is_teleport(prev: Option<glam::DVec3>, camera: glam::DVec3) -> bool {
    prev.is_none_or(|p| (camera - p).length_squared() > TELEPORT_DIST_SQ)
}

/// The environment variable name that controls the mesh shader pipeline.
pub const ENV_VAR: &str = "HORIZON_MESH_SHADER";

/// Optional override for `MESH_SLICE_QUADS` (`16` or `32`) for autotuning / A-B testing.
pub const SLICE_QUADS_ENV_VAR: &str = "HORIZON_MESH_SLICE_QUADS";

/// Parameterized direct mesh shader workgroup/slice shape and primitive-culling config.
pub use super::mesh_autotune::MeshTuneConfig;

/// Compatibility alias for [`MeshTuneConfig`].
pub type MeshShaderConfig = MeshTuneConfig;

const TERRAIN_CULL_ASSIGN: &str = "terrain_mesh_out.primitives[p_out].cull = cull_terrain_triangle(clips[0], clips[1], clips[2]);\n\
        terrain_mesh_out.primitives[p_out + 1u].cull = cull_terrain_triangle(clips[0], clips[2], clips[3]);";

const VIS_OPAQUE_CULL_ASSIGN: &str = "vis_opaque_out.primitives[p_out].cull = cull_terrain_triangle(clips[0], clips[1], clips[2]);\n\
        vis_opaque_out.primitives[p_out + 1u].cull = cull_terrain_triangle(clips[0], clips[2], clips[3]);";

const VIS_CUTOUT_CULL_ASSIGN: &str = "vis_cutout_out.primitives[p_out].cull = cull_terrain_triangle(clips[0], clips[1], clips[2]);\n\
        vis_cutout_out.primitives[p_out + 1u].cull = cull_terrain_triangle(clips[0], clips[2], clips[3]);";

/// Expands mesh shader WGSL template tokens for `cfg` with `@group(2)` bindings starting at `0`.
pub(in crate::gfx) fn expand_mesh_wgsl(template: &str, cfg: MeshShaderConfig) -> String {
    expand_mesh_wgsl_with_binding_base(template, cfg, 0)
}

/// Expands mesh shader WGSL template tokens for `cfg`, placing the three `@group(2)` mesh slice
/// bindings at `binding_base`, `binding_base + 1`, and `binding_base + 2`.
pub(in crate::gfx) fn expand_mesh_wgsl_with_binding_base(
    template: &str,
    cfg: MeshShaderConfig,
    binding_base: u32,
) -> String {
    let cull_field = if cfg.primitive_cull {
        "@builtin(cull_primitive) cull: bool,"
    } else {
        ""
    };
    template
        .replace("$MESH_BINDING_BASE+2", &(binding_base + 2).to_string())
        .replace("$MESH_BINDING_BASE+1", &(binding_base + 1).to_string())
        .replace("$MESH_BINDING_BASE", &binding_base.to_string())
        .replace("$SLICE_QUADS", &format!("{}u", cfg.slice_quads))
        .replace("$MESH_WG_SIZE", &cfg.workgroup_size.to_string())
        .replace("$MAX_VERTICES", &cfg.max_vertices().to_string())
        .replace("$MAX_PRIMITIVES", &cfg.max_primitives().to_string())
        .replace("$PRIMITIVE_CULL_FIELD", cull_field)
        .replace(
            "$TERRAIN_PRIMITIVE_CULL_ASSIGN",
            if cfg.primitive_cull {
                TERRAIN_CULL_ASSIGN
            } else {
                ""
            },
        )
        .replace(
            "$VIS_OPAQUE_PRIMITIVE_CULL_ASSIGN",
            if cfg.primitive_cull {
                VIS_OPAQUE_CULL_ASSIGN
            } else {
                ""
            },
        )
        .replace(
            "$VIS_CUTOUT_PRIMITIVE_CULL_ASSIGN",
            if cfg.primitive_cull {
                VIS_CUTOUT_CULL_ASSIGN
            } else {
                ""
            },
        )
}

/// Pure frame-level inputs for [`mesh_frame_allowed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gfx) struct MeshGateInputs {
    pub has_mesh_terrain: bool,
    pub mesh_oom_backing_off: bool,
    pub has_flat: bool,
    pub visbuf_pages_fit: bool,
    pub gpu_frame: bool,
    pub world_warp: bool,
    pub msaa_on: bool,
    pub title: bool,
    pub pack_terrain: bool,
    pub terrain_looks: bool,
    pub has_external: bool,
    pub external_caps: Option<crate::gfx::external::Capabilities>,
    pub has_mirror_plane: bool,
    pub has_shadow_view: bool,
    pub has_lods: bool,
    pub cull_non_hiz_active: bool,
    pub counters_frame: bool,
}

/// Decides whether the current world frame may draw solid terrain through the direct mesh
/// shader pipeline.
pub(in crate::gfx) fn mesh_frame_allowed(inputs: &MeshGateInputs) -> bool {
    let external_ok = !inputs.has_external
        || inputs.external_caps.is_some_and(|caps| {
            (!caps.material || caps.mesh_terrain) && !caps.displacement && !caps.looks
        });
    // A `shaders/` pack's shadow pass draws the flat lists and needs flat-frame programs, but
    // one of Horizon's own packs with `[shadow]` draws the CPU section lists, which mesh frames
    // still build (`NativeShadow::draw_shadow`).
    let shadow_ok = !inputs.has_shadow_view || inputs.external_caps.is_some_and(|caps| caps.shadow);
    inputs.has_mesh_terrain
        && !inputs.mesh_oom_backing_off
        && inputs.has_flat
        && inputs.visbuf_pages_fit
        && !inputs.gpu_frame
        // Meshlet culling tests flat boxes and faces, as GPU culling does.
        && !inputs.world_warp
        && !inputs.msaa_on
        && !inputs.title
        && !inputs.pack_terrain
        && !inputs.terrain_looks
        && external_ok
        // Non-flat water mirror draws `self.draws[..solid_draws]`, which mesh frames leave empty.
        && !inputs.has_mirror_plane
        && shadow_ok
        // Far-terrain LOD draws on mesh frames use vanilla `solid_opaque`/`solid_cutout`
        // (single color target, no pack `surface` MRT), so keep `has_lods` gating off
        // `mesh_frame` when a v0.2 `[material]` pack is active while allowing LODs on
        // vanilla and post/sky/tonemap-only mesh frames (#22229).
        && !(inputs.has_lods
            && inputs.has_external
            && inputs.external_caps.is_some_and(|caps| caps.material))
        // Honor explicit non-Hi-Z occlusion A/B modes (`HORIZON_GPU_CULL=shader|early`)
        // by routing them through the legacy terrain path rather than skipping occlusion,
        // while still allowing single-pass Mesh on automatic raster fallback.
        && !inputs.cull_non_hiz_active
        && !inputs.counters_frame
}

/// Whether `device` was opened with mesh shaders.
pub(in crate::gfx) fn on(device: &wgpu::Device) -> bool {
    device.features().contains(MESH_SHADER)
}

/// Uniform parameters for `terrain_mesh_cull.wgsl` (`@group(0) @binding(6)`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshCullParams {
    /// Six frustum planes in camera-relative world space: `xyz` inward normal, `w` offset.
    pub planes: [[f32; 4]; 6],
    /// Jittered `view_proj` matrix for Phase-2 conservative reversed-Z Hi-Z occlusion testing.
    pub view_proj: [[f32; 4]; 4],
    /// `xyz`: camera eye (camera-relative), `w`: low eye y (water mirror).
    pub eye: [f32; 4],
    /// `x`: resident_count, `y`: max_slices_cap, `z`: flags + page_bits + retest_phase,
    /// `w`: max_mesh_wg_dim.
    pub counts: [u32; 4],
    /// `x`: max_mesh_wg_total, `y`: max_compute_wg_dim, `z`/`w`: reserved.
    pub limits: [u32; 4],
}

/// Uniform parameters for direct mesh shaders (`@group(2) @binding(1)`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MeshDrawParams {
    /// `PASS_OPAQUE` (1) or `PASS_CUTOUT` (2).
    pub pass_kind: u32,
    /// `(page & 0x3f) << 8` for visbuffer IDs.
    pub page_bits: u32,
    /// `f32::to_bits(viewport_width)` for conservative sub-pixel primitive culling.
    pub viewport_w_bits: u32,
    /// `f32::to_bits(viewport_height)` for conservative sub-pixel primitive culling.
    pub viewport_h_bits: u32,
}

impl MeshDrawParams {
    pub fn new(pass_kind: u32, page_bits: u32, viewport_w: f32, viewport_h: f32) -> Self {
        Self {
            pass_kind,
            page_bits,
            viewport_w_bits: viewport_w.to_bits(),
            viewport_h_bits: viewport_h.to_bits(),
        }
    }
}

/// Who turns mesh shaders on (`HORIZON_MESH_SHADER` or `Graphics::terrain_pipeline`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gfx) enum Switch {
    /// `1` / `mesh`: force on when offered by the adapter.
    On,
    /// `auto`: benchmark Mesh Shaders vs MDI on the adapter and keep the faster backend.
    Auto,
    /// `0` / `mdi` / unset (with `Mdi` or `Flat` setting): off (MDI/Flat path).
    Off,
}

/// Resolves the switch from an optional `HORIZON_MESH_SHADER` value and player setting.
pub(in crate::gfx) fn resolve_with(
    var: Option<&std::ffi::OsStr>,
    setting: crate::graphics::TerrainPipelineMode,
) -> Switch {
    match var {
        Some(raw) => match raw.to_str().map(str::trim) {
            Some(v) if v == "1" || v.eq_ignore_ascii_case("mesh") => Switch::On,
            Some(v) if v.eq_ignore_ascii_case("auto") => Switch::Auto,
            Some(v) if v == "0" || v.eq_ignore_ascii_case("mdi") => Switch::Off,
            _ => Switch::Off,
        },
        None => match setting {
            crate::graphics::TerrainPipelineMode::Mesh => Switch::On,
            crate::graphics::TerrainPipelineMode::Auto => Switch::Auto,
            crate::graphics::TerrainPipelineMode::Mdi
            | crate::graphics::TerrainPipelineMode::Flat => Switch::Off,
        },
    }
}

/// Resolves the switch from an optional `HORIZON_MESH_SHADER` value alone (setting = `Mdi`).
#[cfg(test)]
pub(in crate::gfx) fn resolve(var: Option<&std::ffi::OsStr>) -> Switch {
    resolve_with(var, crate::graphics::TerrainPipelineMode::Mdi)
}

/// Reads the current process's switch for mesh shaders with the player's `setting`.
pub(in crate::gfx) fn switch_with(setting: crate::graphics::TerrainPipelineMode) -> Switch {
    resolve_with(std::env::var_os(ENV_VAR).as_deref(), setting)
}

/// Minimum useful mesh dispatch capacity for enabling the terrain mesh pipeline.
///
/// The cull pass dispatches slices per arena page and clamps each dispatch to device limits.
/// Apple7/Apple8 report only 1,024 workgroups, which can truncate ordinary scenes (#24141).
/// This threshold avoids selecting mesh on those devices; the per-page frame check also guards
/// against overflow on devices with higher limits.
pub(in crate::gfx) const MIN_MESH_DISPATCH_WORKGROUPS: u32 = 1 << 16;

/// Most workgroups one 2D mesh dispatch can launch under `limits`, as `write_2d_mesh_dispatch`
/// shapes it: `x` capped by the per-dimension and total limits, `y` by what the total leaves.
pub(in crate::gfx) fn mesh_dispatch_capacity(limits: &wgpu::Limits) -> u64 {
    let max_dim = limits.max_mesh_workgroups_per_dimension.clamp(1, 65_535);
    let max_total = limits.max_mesh_workgroup_total_count.max(1);
    dispatch_capacity(max_dim, max_total)
}

fn dispatch_capacity(max_dim: u32, max_total: u32) -> u64 {
    let wg_x = max_dim.min(max_total);
    u64::from(wg_x) * u64::from(max_dim.min(max_total / wg_x))
}

fn pages_fit_dispatch(
    mut counts: impl Iterator<Item = usize>,
    slices_per_meshlet: usize,
    capacity: u64,
) -> bool {
    counts.all(|count| (count as u64).saturating_mul(slices_per_meshlet as u64) <= capacity)
}

/// Whether `limits` offer enough capacity to make the mesh pipeline useful.
pub(in crate::gfx) fn dispatch_fits_frame(limits: &wgpu::Limits) -> bool {
    mesh_dispatch_capacity(limits) >= u64::from(MIN_MESH_DISPATCH_WORKGROUPS)
}

/// Computes the adapter offer status for hardware mesh shaders (`MeshPipelineOffer`).
pub(super) fn adapter_offer(adapter: &wgpu::Adapter) -> crate::graphics::MeshPipelineOffer {
    if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
        crate::graphics::MeshPipelineOffer::Software
    } else if adapter.features().contains(MESH_SHADER) && dispatch_fits_frame(&adapter.limits()) {
        crate::graphics::MeshPipelineOffer::Offered
    } else {
        crate::graphics::MeshPipelineOffer::Unsupported
    }
}

/// Features to request from `adapter` when wanted (`On` or `Auto`) and offered, while updating
/// the Graphics Settings `MeshPipelineOffer` availability state.
pub(super) fn features_for(
    adapter: &wgpu::Adapter,
    setting: crate::graphics::TerrainPipelineMode,
) -> wgpu::Features {
    let offer = adapter_offer(adapter);
    crate::graphics::offer_mesh_pipeline(offer);
    let mode = switch_with(setting);
    let wanted = mode != Switch::Off && offer == crate::graphics::MeshPipelineOffer::Offered;
    let picked = pick(wanted, adapter.features());
    if mode != Switch::Off {
        let info = adapter.get_info();
        if picked.is_empty() {
            log::warn!(
                "Horizon renderer: mesh shaders requested ({mode:?}), but {} on {:?} cannot use \
                 EXPERIMENTAL_MESH_SHADER ({offer:?}); staying on MDI",
                info.name,
                info.backend
            );
        } else {
            log::info!(
                "Horizon renderer: hardware mesh shaders enabled ({mode:?}, {} on {:?})",
                info.name,
                info.backend
            );
        }
    }
    picked
}

/// Returns the mesh shader feature if requested and offered, or empty otherwise.
pub(super) fn pick(requested: bool, offered: wgpu::Features) -> wgpu::Features {
    if requested {
        offered & MESH_SHADER
    } else {
        wgpu::Features::empty()
    }
}

/// The device's opt-in to `features`' experimental ones.
pub(super) fn experimental(features: wgpu::Features) -> wgpu::ExperimentalFeatures {
    if features.contains(MESH_SHADER) || features.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY) {
        horizon_hdr::experimental_features()
    } else {
        wgpu::ExperimentalFeatures::disabled()
    }
}

/// Assembled terrain + direct mesh shader WGSL source for `cfg`.
pub(in crate::gfx) fn shader_with(cfg: MeshShaderConfig) -> String {
    "enable wgpu_mesh_shader;\n".to_owned()
        + &crate::gfx::terrain_shader()
        + &expand_mesh_wgsl(include_str!("../terrain_mesh.wgsl"), cfg)
}

/// Assembled terrain + direct mesh shader WGSL source (`MeshShaderConfig::default()`).
#[cfg(test)]
pub(in crate::gfx) fn shader() -> String {
    shader_with(MeshShaderConfig::default())
}

/// Assembled terrain + Visbuffer direct mesh shader WGSL source for `cfg`.
pub(in crate::gfx) fn vis_shader_with(cfg: MeshShaderConfig) -> String {
    shader_with(cfg) + &expand_mesh_wgsl(include_str!("../terrain_vis_mesh.wgsl"), cfg)
}

/// Assembled terrain + Visbuffer direct mesh shader WGSL source (`MeshShaderConfig::default()`).
#[cfg(test)]
pub(in crate::gfx) fn vis_shader() -> String {
    vis_shader_with(MeshShaderConfig::default())
}

/// GPU-side meshlet culling + compaction + Hi-Z compute shader WGSL source for `cfg`.
pub(in crate::gfx) fn cull_shader_with(cfg: MeshShaderConfig) -> String {
    expand_mesh_wgsl(include_str!("../terrain_mesh_cull.wgsl"), cfg)
}

/// Computes safe 2D indirect workgroup dimensions `(wg_x, wg_y, 1)` for `total` workgroups
/// respecting `max_dim` per axis and `max_total` total workgroups.
pub fn dispatch_2d(total: u32, max_dim: u32, max_total: u32) -> (u32, u32, u32) {
    if total == 0 {
        return (0, 1, 1);
    }
    let cap_dim = max_dim.max(1);
    let cap_total = max_total.max(1);
    let wg_x = total.min(cap_dim.min(cap_total));
    let raw_y = total.div_ceil(wg_x);
    let max_y = cap_dim.min(cap_total / wg_x);
    let wg_y = raw_y.min(max_y);
    (wg_x, wg_y, 1)
}

/// Number of `u32` words needed for a 1-bit-per-meshlet `seen_bits` history bitset.
pub fn seen_bitset_words(resident_count: usize) -> usize {
    resident_count.div_ceil(32).max(1)
}

/// Front-to-back distance band (`0..4` opaque, `4` cutout) matching `terrain_mesh_cull.wgsl::band_for`.
#[cfg(test)]
pub fn band_for_distance_sq(is_cutout: bool, dist_sq: f32) -> u32 {
    if is_cutout {
        4
    } else if dist_sq < 64.0 * 64.0 {
        0
    } else if dist_sq < 128.0 * 128.0 {
        1
    } else if dist_sq < 256.0 * 256.0 {
        2
    } else {
        3
    }
}

/// Number of mesh workgroup slices (`<= slice_quads` quads each) needed for `quad_count`.
#[cfg(test)]
pub fn meshlet_slices_for(quad_count: u8, slice_quads: u32) -> u32 {
    if quad_count == 0 {
        0
    } else {
        u32::from(quad_count).div_ceil(slice_quads.max(1))
    }
}

/// CPU reference matching `terrain_mesh_cull.wgsl::meshlet_facing`.
#[cfg(test)]
pub fn meshlet_facing(desc: &MeshletDesc, rel_eye: [f32; 3], rel_low: f32) -> bool {
    if desc.is_unbounded() {
        return true;
    }
    let min = desc.min_corner().map(f32::from);
    let max = desc.max_corner().map(f32::from);
    match desc.bucket {
        0 => rel_eye[0] > min[0] - MESHLET_MARGIN,
        1 => rel_eye[2] > min[2] - MESHLET_MARGIN,
        3 => rel_eye[1] > min[1] - MESHLET_MARGIN,
        4 => rel_eye[2] < max[2] + MESHLET_MARGIN,
        5 => rel_eye[0] < max[0] + MESHLET_MARGIN,
        6 => rel_low < max[1] + MESHLET_MARGIN,
        _ => true,
    }
}

/// CPU reference matching `terrain_mesh_cull.wgsl::meshlet_in_frustum`.
#[cfg(test)]
pub fn meshlet_in_frustum(desc: &MeshletDesc, origin: [f32; 3], planes: &[[f32; 4]; 6]) -> bool {
    if desc.is_unbounded() {
        return true;
    }
    let min = desc.min_corner().map(f32::from);
    let max = desc.max_corner().map(f32::from);
    let bmin = [origin[0] + min[0], origin[1] + min[1], origin[2] + min[2]];
    let bmax = [origin[0] + max[0], origin[1] + max[1], origin[2] + max[2]];
    for &[nx, ny, nz, w] in planes {
        let px = if nx >= 0.0 { bmax[0] } else { bmin[0] };
        let py = if ny >= 0.0 { bmax[1] } else { bmin[1] };
        let pz = if nz >= 0.0 { bmax[2] } else { bmin[2] };
        if nx * px + ny * py + nz * pz + w < 0.0 {
            return false;
        }
    }
    true
}

/// `@group(0)` bind group layout for `terrain_mesh_cull.wgsl`.
fn cull_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let compute = wgpu::ShaderStages::COMPUTE;
    let storage = |binding, read_only| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: compute,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Terrain meshlet GPU cull"),
        entries: &[
            storage(0, true),  // resident_meshlets
            storage(1, false), // active_slices
            storage(2, false), // temp_slices
            storage(3, false), // indirect_state
            storage(4, false), // occl_candidates
            storage(5, false), // seen_bits
            wgpu::BindGroupLayoutEntry {
                binding: 6,
                visibility: compute,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(
                        std::mem::size_of::<MeshCullParams>() as u64,
                    ),
                },
                count: None,
            },
            storage(7, false), // cutout_offsets
            storage(8, false), // cutout_block_sums
        ],
    })
}

fn finalize_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Terrain meshlet finalize indirect args"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    })
}

/// `@group(2)` bind group layout for direct mesh shaders (`active_slices`, `mesh_draw`, `draw_meta`).
pub(in crate::gfx) fn bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let stages = wgpu::ShaderStages::MESH;
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Terrain mesh slices"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: stages,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: stages,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: std::num::NonZeroU64::new(
                        std::mem::size_of::<MeshDrawParams>() as u64,
                    ),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: stages,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    })
}

/// Bind group layout entries for `terrain.wgsl` `@group(0)` extended with `ShaderStages::MESH`.
pub(in crate::gfx) fn terrain_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
    let mut entries = crate::gfx::native_material::terrain_entries();
    for entry in &mut entries {
        entry.visibility |= wgpu::ShaderStages::MESH;
    }
    entries
}

/// Mesh-stage-compatible `@group(0)` layout.
#[cfg(test)]
pub(in crate::gfx) fn group0_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Terrain mesh group 0"),
        entries: &terrain_entries(),
    })
}

/// Mesh-stage-compatible `@group(1)` layout for an arena page.
pub(in crate::gfx) fn group1_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entry = |binding, visibility| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let vtm = wgpu::ShaderStages::VERTEX
        | wgpu::ShaderStages::TASK
        | wgpu::ShaderStages::MESH
        | wgpu::ShaderStages::COMPUTE;
    let vm = wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::MESH;
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Terrain mesh group 1"),
        entries: &[
            entry(0, vtm),
            entry(1, vtm),
            entry(crate::gfx::flat::ARENA_BINDING, vm),
        ],
    })
}

/// Builds the 3-group pipeline layout (`@group(0)` terrain, `@group(1)` arena page, `@group(2)` slices).
pub(in crate::gfx) fn pipeline_layout(
    device: &wgpu::Device,
    group0: &wgpu::BindGroupLayout,
    group1: &wgpu::BindGroupLayout,
    group2: &wgpu::BindGroupLayout,
) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Terrain mesh pipeline layout"),
        bind_group_layouts: &[Some(group0), Some(group1), Some(group2)],
        ..Default::default()
    })
}

/// Spreads the low 21 bits of `v` into every 3rd bit of a 64-bit integer for 3D Morton coding.
const fn split_by_3(v: u32) -> u64 {
    let mut x = (v & 0x1f_ffff) as u64;
    x = (x | (x << 32)) & 0x001f_0000_0000_ffff;
    x = (x | (x << 16)) & 0x001f_0000_ff00_00ff;
    x = (x | (x << 8)) & 0x100f_00f0_0f00_f00f;
    x = (x | (x << 4)) & 0x10c3_0c30_c30c_30c3;
    x = (x | (x << 2)) & 0x1249_2492_4924_9249;
    x
}

/// Biases and saturates a signed section coordinate into the 21-bit Morton range `[-2^20, 2^20 - 1]`.
const fn bias_morton_coord(v: i32) -> u32 {
    const BIAS: i32 = 1 << 20;
    const MAX: i32 = BIAS - 1;
    let clamped = if v < -BIAS {
        -BIAS
    } else if v > MAX {
        MAX
    } else {
        v
    };
    (clamped + BIAS) as u32
}

/// Computes a 63-bit 3D Morton (Z-order) key for signed section coordinates `(x, y, z)`,
/// grouping spatially adjacent sections together for L1/L2 cache and Hi-Z tile locality.
/// Coordinates outside `[-2^20, 2^20 - 1]` sections (±16.77M blocks) saturate rather than wrap.
pub const fn morton3d(pos: [i32; 3]) -> u64 {
    split_by_3(bias_morton_coord(pos[0]))
        | (split_by_3(bias_morton_coord(pos[1])) << 1)
        | (split_by_3(bias_morton_coord(pos[2])) << 2)
}

struct SectionEntry {
    morton: u64,
    meshlets: Vec<GpuMeshlet>,
}

#[derive(Default)]
struct PageTable {
    sections: std::collections::BTreeMap<u32, SectionEntry>,
    resident_count: usize,
    staging: Vec<GpuMeshlet>,
    order_scratch: Vec<(u64, u32)>,
    dirty: bool,
    revision: u64,
}

/// CPU staging table managing rebased [`GpuMeshlet`] descriptors per arena page and section,
/// emitting resident meshlets in 3D Morton spatial order.
#[allow(dead_code)]
#[derive(Default)]
pub(in crate::gfx) struct MeshletTable {
    pages: std::collections::BTreeMap<u32, PageTable>,
    next_revision: u64,
}

#[allow(dead_code)]
impl MeshletTable {
    pub fn new() -> Self {
        Self::default()
    }

    fn alloc_revision(&mut self) -> u64 {
        self.next_revision = self.next_revision.wrapping_add(1).max(1);
        self.next_revision
    }

    pub fn insert_section(&mut self, page: u32, solid_base: u32, meshlets: &[MeshletDesc]) {
        self.insert_section_at(page, solid_base, [0, 0, 0], meshlets);
    }

    pub fn insert_section_at(
        &mut self,
        page: u32,
        solid_base: u32,
        section_pos: [i32; 3],
        meshlets: &[MeshletDesc],
    ) {
        if meshlets.is_empty() {
            self.remove_section(page, solid_base);
            return;
        }
        let rev = self.alloc_revision();
        let relocated: Vec<GpuMeshlet> = meshlets.iter().map(|m| m.to_gpu(solid_base)).collect();
        let new_len = relocated.len();
        let entry = self.pages.entry(page).or_default();
        let old_len = entry
            .sections
            .insert(
                solid_base,
                SectionEntry {
                    morton: morton3d(section_pos),
                    meshlets: relocated,
                },
            )
            .map_or(0, |v| v.meshlets.len());
        entry.resident_count = entry.resident_count - old_len + new_len;
        entry.dirty = true;
        entry.revision = rev;
    }

    pub fn remove_section(&mut self, page: u32, solid_base: u32) {
        let removed = if let Some(entry) = self.pages.get_mut(&page)
            && let Some(old) = entry.sections.remove(&solid_base)
        {
            entry.resident_count -= old.meshlets.len();
            Some(entry.sections.is_empty())
        } else {
            None
        };
        match removed {
            Some(true) => {
                self.pages.remove(&page);
            }
            Some(false) => {
                let rev = self.alloc_revision();
                if let Some(entry) = self.pages.get_mut(&page) {
                    entry.dirty = true;
                    entry.revision = rev;
                }
            }
            None => {}
        }
    }

    pub fn relocate_section(
        &mut self,
        from_page: u32,
        from_solid_base: u32,
        to_page: u32,
        to_solid_base: u32,
    ) {
        if (from_page, from_solid_base) == (to_page, to_solid_base) {
            return;
        }
        let Some(from_entry) = self.pages.get_mut(&from_page) else {
            return;
        };
        let Some(mut section) = from_entry.sections.remove(&from_solid_base) else {
            return;
        };
        let moved_len = section.meshlets.len();
        from_entry.resident_count -= moved_len;
        let from_empty = from_entry.sections.is_empty();
        if from_empty {
            self.pages.remove(&from_page);
        } else {
            let from_rev = self.alloc_revision();
            if let Some(entry) = self.pages.get_mut(&from_page) {
                entry.dirty = true;
                entry.revision = from_rev;
            }
        }
        for m in &mut section.meshlets {
            m.vertex_base = m
                .vertex_base
                .wrapping_sub(from_solid_base)
                .wrapping_add(to_solid_base);
        }
        let to_rev = self.alloc_revision();
        let to_entry = self.pages.entry(to_page).or_default();
        let replaced_len = to_entry
            .sections
            .insert(to_solid_base, section)
            .map_or(0, |v| v.meshlets.len());
        to_entry.resident_count = to_entry.resident_count - replaced_len + moved_len;
        to_entry.dirty = true;
        to_entry.revision = to_rev;
    }

    pub fn retire_page(&mut self, page: u32) {
        self.pages.remove(&page);
    }

    pub fn page_revision(&self, page: u32) -> Option<u64> {
        self.pages
            .get(&page)
            .filter(|entry| !entry.sections.is_empty())
            .map(|entry| entry.revision)
    }

    pub fn clear(&mut self) {
        self.pages.clear();
    }

    pub fn stage_page(&mut self, page: u32) -> (bool, &[GpuMeshlet]) {
        let Some(entry) = self.pages.get_mut(&page) else {
            return (false, &[]);
        };
        let rebuilt = entry.dirty;
        if rebuilt {
            entry.staging.clear();
            entry.order_scratch.clear();
            entry
                .order_scratch
                .extend(entry.sections.iter().map(|(&base, sec)| (sec.morton, base)));
            entry.order_scratch.sort_unstable();
            for &(_, base) in &entry.order_scratch {
                if let Some(sec) = entry.sections.get(&base) {
                    entry.staging.extend_from_slice(&sec.meshlets);
                }
            }
            entry.dirty = false;
        }
        (rebuilt, &entry.staging)
    }

    pub fn staged_page(&self, page: u32) -> &[GpuMeshlet] {
        self.pages
            .get(&page)
            .map_or(&[], |entry| entry.staging.as_slice())
    }

    pub fn page_count(&self, page: u32) -> u32 {
        self.pages
            .get(&page)
            .map_or(0, |entry| entry.resident_count as u32)
    }
}

struct PageGpu {
    resident_storage: wgpu::Buffer,
    resident_capacity: usize,
    resident_uploaded_revision: u64,
    resident_count: u32,
    active_slices: wgpu::Buffer,
    temp_slices: wgpu::Buffer,
    slice_capacity: usize,
    occl_candidates: wgpu::Buffer,
    seen_bits: wgpu::Buffer,
    seen_words: usize,
    seen_needs_reset: bool,
    cutout_offsets: wgpu::Buffer,
    cutout_block_sums: wgpu::Buffer,
    cull_uniform: wgpu::Buffer,
    draw_uniform: wgpu::Buffer,
    state: wgpu::Buffer,
    indirect: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    cull_bind_group: wgpu::BindGroup,
    finalize_bind_group: wgpu::BindGroup,
    prepared_revision: u64,
}

/// Prepared immutable GPU draw handle for a `(page, pass_kind)` direct mesh dispatch.
#[derive(Clone, Copy)]
pub(in crate::gfx) struct MeshPageDraw<'a> {
    pub bind_group: &'a wgpu::BindGroup,
    pub uniform_offset: u32,
    pub indirect_buffer: &'a wgpu::Buffer,
    pub indirect_offset: u64,
}

/// GPU store managing per-page resident meshlets, direct slice compaction, and two-phase Hi-Z.
#[allow(dead_code)]
pub(in crate::gfx) struct MeshSectionStore {
    config: MeshShaderConfig,
    table: MeshletTable,
    gpu_pages: std::collections::BTreeMap<u32, PageGpu>,
    draw_uniform_stride: u32,
    max_mesh_wg_dim: u32,
    max_mesh_wg_total: u32,
    max_compute_wg_dim: u32,
    bind_group_layout: wgpu::BindGroupLayout,
    cull_bind_group_layout: wgpu::BindGroupLayout,
    finalize_bind_group_layout: wgpu::BindGroupLayout,
    cull_phase1_pipeline: wgpu::ComputePipeline,
    finalize_pipeline: wgpu::ComputePipeline,
    scan_cutout_blocks_pipeline: wgpu::ComputePipeline,
    scan_cutout_block_sums_pipeline: wgpu::ComputePipeline,
    scatter_pipeline: wgpu::ComputePipeline,
    reset_phase2_pipeline: wgpu::ComputePipeline,
    hiz_test_pipeline: Option<wgpu::ComputePipeline>,
    frame_counter: u32,
    last_camera: Option<glam::DVec3>,
    scratch_pages: Vec<u32>,
    active_pages: Vec<u32>,
    scratch_dispatches: Vec<(u32, u32)>,
    scratch_seen_ones: Vec<u32>,
}

#[allow(dead_code)]
impl MeshSectionStore {
    /// Each page uses separate opaque and cutout dispatches; conservatively bound either one.
    pub fn pages_fit_dispatch(&self) -> bool {
        pages_fit_dispatch(
            self.table.pages.values().map(|page| page.resident_count),
            self.config.max_slices_per_meshlet() as usize,
            dispatch_capacity(self.max_mesh_wg_dim, self.max_mesh_wg_total),
        )
    }

    fn invalidate_page(&mut self, page: u32) {
        if let Some(pg) = self.gpu_pages.get_mut(&page) {
            pg.prepared_revision = 0;
        }
    }

    pub fn insert_section(&mut self, page: u32, solid_base: u32, meshlets: &[MeshletDesc]) {
        self.table.insert_section(page, solid_base, meshlets);
        self.invalidate_page(page);
    }

    pub fn insert_section_at(
        &mut self,
        page: u32,
        solid_base: u32,
        section_pos: [i32; 3],
        meshlets: &[MeshletDesc],
    ) {
        self.table
            .insert_section_at(page, solid_base, section_pos, meshlets);
        self.invalidate_page(page);
    }

    pub fn remove_section(&mut self, page: u32, solid_base: u32) {
        self.table.remove_section(page, solid_base);
        self.invalidate_page(page);
    }

    pub fn relocate_section(
        &mut self,
        from_page: u32,
        from_solid_base: u32,
        to_page: u32,
        to_solid_base: u32,
    ) {
        self.table
            .relocate_section(from_page, from_solid_base, to_page, to_solid_base);
        self.invalidate_page(from_page);
        self.invalidate_page(to_page);
    }

    pub fn retire_page(&mut self, page: u32) {
        self.table.retire_page(page);
        self.gpu_pages.remove(&page);
    }

    pub fn trim(&mut self, live: impl Fn(u32) -> bool) {
        let dead: Vec<u32> = self
            .gpu_pages
            .keys()
            .chain(self.table.pages.keys())
            .copied()
            .filter(|&page| !live(page))
            .collect();
        for page in dead {
            self.retire_page(page);
        }
    }

    pub fn clear(&mut self) {
        self.table.clear();
        self.gpu_pages.clear();
        self.active_pages.clear();
        self.last_camera = None;
    }

    pub fn forget_uploads(&mut self) {
        for pg in self.gpu_pages.values_mut() {
            pg.resident_uploaded_revision = 0;
            pg.prepared_revision = 0;
            pg.seen_needs_reset = true;
        }
        self.active_pages.clear();
        self.last_camera = None;
    }

    pub fn uses_hiz(&self) -> bool {
        self.hiz_test_pipeline.is_some()
    }

    pub fn bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.bind_group_layout
    }

    pub fn config(&self) -> MeshShaderConfig {
        self.config
    }

    fn ensure_page_buffers(
        &mut self,
        device: &wgpu::Device,
        page: u32,
        needed_resident: usize,
        needed_slices: usize,
    ) -> bool {
        let needed_seen = seen_bitset_words(needed_resident);
        let needs_resident = self
            .gpu_pages
            .get(&page)
            .is_none_or(|pg| needed_resident > pg.resident_capacity);
        let needs_slices = self
            .gpu_pages
            .get(&page)
            .is_none_or(|pg| needed_slices > pg.slice_capacity);
        let needs_seen = self
            .gpu_pages
            .get(&page)
            .is_none_or(|pg| needed_seen > pg.seen_words);

        if !(needs_resident || needs_slices || needs_seen) {
            return true;
        }

        let res_cap = self
            .gpu_pages
            .get(&page)
            .map_or(0, |pg| pg.resident_capacity)
            .max(needed_resident.next_power_of_two().max(64));
        let slice_cap = self
            .gpu_pages
            .get(&page)
            .map_or(0, |pg| pg.slice_capacity)
            .max(needed_slices.next_power_of_two().max(128));
        let seen_words = seen_bitset_words(res_cap);

        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let resident_storage = needs_resident.then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Terrain resident meshlet storage"),
                size: (res_cap * std::mem::size_of::<GpuMeshlet>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let occl_candidates = needs_resident.then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Terrain meshlet occlusion candidates"),
                size: (res_cap * std::mem::size_of::<u32>()) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let seen_bits = (needs_resident || needs_seen).then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Terrain meshlet seen history"),
                size: (seen_words * std::mem::size_of::<u32>()) as u64,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        });
        let (cutout_offsets, cutout_block_sums) = if needs_resident {
            let block_words = res_cap.div_ceil(256).max(1);
            (
                Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain meshlet cutout offsets"),
                    size: (res_cap * std::mem::size_of::<u32>()) as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })),
                Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain meshlet cutout block sums"),
                    size: (block_words * std::mem::size_of::<u32>()) as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })),
            )
        } else {
            (None, None)
        };
        let (active_slices, temp_slices) = if needs_slices {
            let bytes = (slice_cap * 16) as u64;
            (
                Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain mesh active slices"),
                    size: bytes,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                })),
                Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain mesh temp slices"),
                    size: bytes,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })),
            )
        } else {
            (None, None)
        };

        match self.gpu_pages.entry(page) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                let resident_storage = resident_storage.expect("new page resident storage");
                let occl_candidates = occl_candidates.expect("new page occl candidates");
                let seen_bits = seen_bits.expect("new page seen bits");
                let cutout_offsets = cutout_offsets.expect("new page cutout offsets");
                let cutout_block_sums = cutout_block_sums.expect("new page cutout block sums");
                let active_slices = active_slices.expect("new page active slices");
                let temp_slices = temp_slices.expect("new page temp slices");
                let cull_uniform = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain meshlet cull uniform"),
                    size: std::mem::size_of::<MeshCullParams>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let draw_uniform = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain mesh draw uniform"),
                    size: u64::from(DRAW_SLOTS) * u64::from(self.draw_uniform_stride),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let state = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain meshlet cull state"),
                    size: (INDIRECT_STATE_WORDS * std::mem::size_of::<u32>()) as u64,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                let indirect = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Terrain meshlet indirect args"),
                    size: (INDIRECT_STATE_WORDS * std::mem::size_of::<u32>()) as u64,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::INDIRECT
                        | wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                if pollster::block_on(oom.pop()).is_some() {
                    log::warn!(
                        "Horizon renderer: out of GPU memory allocating mesh buffers for page \
                         {page} ({res_cap} meshlets, {slice_cap} slices); retrying next frame"
                    );
                    return false;
                }
                let bind_group = create_page_bind_group(
                    device,
                    &self.bind_group_layout,
                    &active_slices,
                    &draw_uniform,
                    &state,
                );
                let cull_bind_group = create_cull_bind_group(
                    device,
                    &self.cull_bind_group_layout,
                    &resident_storage,
                    &active_slices,
                    &temp_slices,
                    &state,
                    &occl_candidates,
                    &seen_bits,
                    &cull_uniform,
                    &cutout_offsets,
                    &cutout_block_sums,
                );
                let finalize_bind_group =
                    create_finalize_bind_group(device, &self.finalize_bind_group_layout, &indirect);
                slot.insert(PageGpu {
                    resident_storage,
                    resident_capacity: res_cap,
                    resident_uploaded_revision: 0,
                    resident_count: 0,
                    active_slices,
                    temp_slices,
                    slice_capacity: slice_cap,
                    occl_candidates,
                    seen_bits,
                    seen_words,
                    seen_needs_reset: true,
                    cutout_offsets,
                    cutout_block_sums,
                    cull_uniform,
                    draw_uniform,
                    state,
                    indirect,
                    bind_group,
                    cull_bind_group,
                    finalize_bind_group,
                    prepared_revision: 0,
                });
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                if pollster::block_on(oom.pop()).is_some() {
                    log::warn!(
                        "Horizon renderer: out of GPU memory growing mesh buffers for page \
                         {page} ({res_cap} meshlets, {slice_cap} slices); keeping previous \
                         capacity and retrying next frame"
                    );
                    return false;
                }
                let pg = slot.get_mut();
                if let Some(buf) = resident_storage {
                    pg.resident_storage = buf;
                    pg.resident_capacity = res_cap;
                    pg.resident_uploaded_revision = 0;
                    pg.seen_needs_reset = true;
                }
                if let Some(buf) = occl_candidates {
                    pg.occl_candidates = buf;
                }
                if let Some(buf) = seen_bits {
                    pg.seen_bits = buf;
                    pg.seen_words = seen_words;
                    pg.seen_needs_reset = true;
                }
                if let Some(buf) = cutout_offsets {
                    pg.cutout_offsets = buf;
                    pg.cutout_block_sums =
                        cutout_block_sums.expect("cutout block sums allocated with offsets");
                }
                if let Some(buf) = active_slices {
                    pg.active_slices = buf;
                    pg.temp_slices = temp_slices.expect("temp slices allocated with active");
                    pg.slice_capacity = slice_cap;
                }
                pg.bind_group = create_page_bind_group(
                    device,
                    &self.bind_group_layout,
                    &pg.active_slices,
                    &pg.draw_uniform,
                    &pg.state,
                );
                pg.cull_bind_group = create_cull_bind_group(
                    device,
                    &self.cull_bind_group_layout,
                    &pg.resident_storage,
                    &pg.active_slices,
                    &pg.temp_slices,
                    &pg.state,
                    &pg.occl_candidates,
                    &pg.seen_bits,
                    &pg.cull_uniform,
                    &pg.cutout_offsets,
                    &pg.cutout_block_sums,
                );
                pg.finalize_bind_group = create_finalize_bind_group(
                    device,
                    &self.finalize_bind_group_layout,
                    &pg.indirect,
                );
                pg.prepared_revision = 0;
            }
        }
        true
    }

    /// Uploads dirty resident meshlets once per page revision, resets `seen_bits` on page revision
    /// changes or camera teleports, and executes Phase 1 compute culling + 4-band compaction.
    pub fn prepare_gpu_cull_pages<'a>(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        page_group: impl Fn(u32) -> Option<&'a wgpu::BindGroup>,
        camera: glam::DVec3,
        planes: [[f32; 4]; 6],
        view_proj: [[f32; 4]; 4],
        eye: [f32; 4],
        viewport: [f32; 2],
        no_eye: bool,
        occlude: bool,
        timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) -> Option<usize> {
        let teleported = is_teleport(self.last_camera, camera);
        self.last_camera = Some(camera);
        if teleported {
            for pg in self.gpu_pages.values_mut() {
                pg.seen_needs_reset = true;
            }
        }
        let retest_phase = self.frame_counter & 3;
        self.frame_counter = self.frame_counter.wrapping_add(1);

        let occl_enabled = occlude && self.hiz_test_pipeline.is_some();
        let skip_facing = u32::from(no_eye);
        let occl_flag = if occl_enabled { 2u32 } else { 0u32 };
        let max_slices_per = self.config.max_slices_per_meshlet() as usize;

        let mut pages = std::mem::take(&mut self.scratch_pages);
        pages.clear();
        pages.extend(self.table.pages.keys().copied());
        self.scratch_dispatches.clear();
        self.active_pages.clear();

        for &page in &pages {
            if page_group(page).is_none() {
                self.invalidate_page(page);
                continue;
            }
            let (revision, resident_count) = {
                let entry = self.table.pages.get(&page).expect("page exists in table");
                (entry.revision, entry.resident_count)
            };
            if resident_count == 0 {
                self.invalidate_page(page);
                continue;
            }

            let needed_slices = (resident_count * max_slices_per).max(128);
            if !self.ensure_page_buffers(device, page, resident_count.max(64), needed_slices) {
                self.scratch_dispatches.clear();
                self.active_pages.clear();
                self.scratch_pages = pages;
                return None;
            }

            let needs_resident_upload = self
                .gpu_pages
                .get(&page)
                .is_some_and(|pg| pg.resident_uploaded_revision != revision);
            if needs_resident_upload {
                let (_, staged) = self.table.stage_page(page);
                let pg = self
                    .gpu_pages
                    .get_mut(&page)
                    .expect("page GPU storage must exist");
                uploads.buffer(
                    encoder,
                    &pg.resident_storage,
                    0,
                    bytemuck::cast_slice(staged),
                );
                pg.resident_uploaded_revision = revision;
                pg.resident_count = staged.len() as u32;
                pg.seen_needs_reset = true;
            }

            let pg = self
                .gpu_pages
                .get_mut(&page)
                .expect("page GPU storage must exist");
            let res_count = pg.resident_count;
            let slice_cap = pg.slice_capacity as u32;

            if pg.seen_needs_reset {
                let words = seen_bitset_words(res_count as usize);
                if self.scratch_seen_ones.len() < words {
                    self.scratch_seen_ones.resize(words, u32::MAX);
                }
                uploads.buffer(
                    encoder,
                    &pg.seen_bits,
                    0,
                    bytemuck::cast_slice(&self.scratch_seen_ones[..words]),
                );
                pg.seen_needs_reset = false;
            }

            let zero_state = [0u32; INDIRECT_STATE_WORDS];
            uploads.buffer(encoder, &pg.state, 0, bytemuck::cast_slice(&zero_state));
            let cutout_bytes = u64::from(res_count) * std::mem::size_of::<u32>() as u64;
            if cutout_bytes > 0 {
                encoder.clear_buffer(&pg.cutout_offsets, 0, Some(cutout_bytes));
            }

            let page_bits = (page & 0x3f) << 8;
            let cull_params = MeshCullParams {
                planes,
                view_proj,
                eye,
                counts: [
                    res_count,
                    slice_cap,
                    skip_facing | occl_flag | page_bits | (retest_phase << 16),
                    self.max_mesh_wg_dim,
                ],
                limits: [self.max_mesh_wg_total, self.max_compute_wg_dim, 0, 0],
            };
            uploads.buffer(
                encoder,
                &pg.cull_uniform,
                0,
                bytemuck::bytes_of(&cull_params),
            );

            for (slot_idx, pass_kind) in [PASS_OPAQUE, PASS_CUTOUT].into_iter().enumerate() {
                let draw_params =
                    MeshDrawParams::new(pass_kind, page_bits, viewport[0], viewport[1]);
                uploads.buffer(
                    encoder,
                    &pg.draw_uniform,
                    u64::from(slot_idx as u32 * self.draw_uniform_stride),
                    bytemuck::bytes_of(&draw_params),
                );
            }

            pg.prepared_revision = revision;
            self.scratch_dispatches.push((page, res_count));
            self.active_pages.push(page);
        }
        self.scratch_pages = pages;

        if !self.scratch_dispatches.is_empty() {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("Mesh cull phase 1"),
                timestamp_writes: timing.and_then(|t| t.compute_writes("Mesh cull phase 1")),
            });
            cpass.set_pipeline(&self.cull_phase1_pipeline);
            for &(page, res_count) in &self.scratch_dispatches {
                let pg = &self.gpu_pages[&page];
                let group1 = page_group(page).expect("checked page_group above");
                cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
                cpass.set_bind_group(1, group1, &[]);
                let (wg_x, wg_y, wg_z) =
                    dispatch_2d(res_count.div_ceil(64), self.max_compute_wg_dim, u32::MAX);
                cpass.dispatch_workgroups(wg_x, wg_y, wg_z);
            }
            cpass.set_pipeline(&self.finalize_pipeline);
            for &(page, _) in &self.scratch_dispatches {
                let pg = &self.gpu_pages[&page];
                cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
                cpass.set_bind_group(1, &pg.finalize_bind_group, &[]);
                cpass.dispatch_workgroups(1, 1, 1);
            }
            cpass.set_pipeline(&self.scan_cutout_blocks_pipeline);
            for &(page, _) in &self.scratch_dispatches {
                let pg = &self.gpu_pages[&page];
                cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
                cpass
                    .dispatch_workgroups_indirect(&pg.indirect, CUTOUT_SCAN_BLOCKS_INDIRECT_OFFSET);
            }
            cpass.set_pipeline(&self.scan_cutout_block_sums_pipeline);
            for &(page, _) in &self.scratch_dispatches {
                let pg = &self.gpu_pages[&page];
                cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
                cpass.dispatch_workgroups_indirect(&pg.indirect, CUTOUT_SCAN_SUMS_INDIRECT_OFFSET);
            }
            cpass.set_pipeline(&self.scatter_pipeline);
            for &(page, _) in &self.scratch_dispatches {
                let pg = &self.gpu_pages[&page];
                cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
                cpass.dispatch_workgroups_indirect(&pg.indirect, SCATTER_INDIRECT_OFFSET);
            }
        }

        Some(self.active_pages.len() * 2)
    }

    /// Runs Phase 2 conservative reversed-Z Hi-Z occlusion testing on queued candidates,
    /// updates `seen_bits`, and compacts newly visible slices into `active_slices`.
    pub fn run_phase2_hiz<'a>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        page_group: impl Fn(u32) -> Option<&'a wgpu::BindGroup>,
        hiz_read_group: &wgpu::BindGroup,
        timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) {
        let Some(hiz_pipeline) = &self.hiz_test_pipeline else {
            return;
        };
        if self.active_pages.is_empty() {
            return;
        }
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            let cutout_bytes = u64::from(pg.resident_count) * std::mem::size_of::<u32>() as u64;
            if cutout_bytes > 0 {
                encoder.clear_buffer(&pg.cutout_offsets, 0, Some(cutout_bytes));
            }
        }
        let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Mesh Hi-Z phase 2"),
            timestamp_writes: timing.and_then(|t| t.compute_writes("Mesh Hi-Z phase 2")),
        });
        cpass.set_pipeline(&self.reset_phase2_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.dispatch_workgroups(1, 1, 1);
        }
        cpass.set_pipeline(hiz_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            let Some(group1) = page_group(page) else {
                continue;
            };
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.set_bind_group(1, group1, &[]);
            cpass.set_bind_group(2, hiz_read_group, &[]);
            cpass.dispatch_workgroups_indirect(&pg.indirect, HIZ_INDIRECT_OFFSET);
        }
        cpass.set_pipeline(&self.finalize_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.set_bind_group(1, &pg.finalize_bind_group, &[]);
            cpass.dispatch_workgroups(1, 1, 1);
        }
        cpass.set_pipeline(&self.scan_cutout_blocks_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.dispatch_workgroups_indirect(&pg.indirect, CUTOUT_SCAN_BLOCKS_INDIRECT_OFFSET);
        }
        cpass.set_pipeline(&self.scan_cutout_block_sums_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.dispatch_workgroups_indirect(&pg.indirect, CUTOUT_SCAN_SUMS_INDIRECT_OFFSET);
        }
        cpass.set_pipeline(&self.scatter_pipeline);
        for &page in &self.active_pages {
            let pg = &self.gpu_pages[&page];
            cpass.set_bind_group(0, &pg.cull_bind_group, &[]);
            cpass.dispatch_workgroups_indirect(&pg.indirect, SCATTER_INDIRECT_OFFSET);
        }
    }

    pub fn active_pages(&self) -> &[u32] {
        &self.active_pages
    }

    pub fn page_draw(&self, page: u32, pass_kind: u32) -> Option<MeshPageDraw<'_>> {
        let current_rev = self.table.page_revision(page)?;
        let pg = self.gpu_pages.get(&page)?;
        if pg.prepared_revision != current_rev || pg.resident_uploaded_revision != current_rev {
            return None;
        }
        let (slot_idx, indirect_offset) = match pass_kind {
            PASS_OPAQUE => (0u32, OPAQUE_INDIRECT_OFFSET),
            PASS_CUTOUT => (1u32, CUTOUT_INDIRECT_OFFSET),
            _ => return None,
        };
        Some(MeshPageDraw {
            bind_group: &pg.bind_group,
            uniform_offset: slot_idx * self.draw_uniform_stride,
            indirect_buffer: &pg.indirect,
            indirect_offset,
        })
    }

    pub fn page_count(&self, page: u32) -> u32 {
        self.table.page_count(page)
    }

    pub fn staged_page(&self, page: u32) -> &[GpuMeshlet] {
        self.table.staged_page(page)
    }
}

fn create_page_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    active_slices: &wgpu::Buffer,
    draw_uniform: &wgpu::Buffer,
    indirect: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Terrain mesh slices"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: active_slices.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: draw_uniform,
                    offset: 0,
                    size: std::num::NonZeroU64::new(std::mem::size_of::<MeshDrawParams>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: indirect.as_entire_binding(),
            },
        ],
    })
}

fn create_cull_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    resident_storage: &wgpu::Buffer,
    active_slices: &wgpu::Buffer,
    temp_slices: &wgpu::Buffer,
    indirect: &wgpu::Buffer,
    occl_candidates: &wgpu::Buffer,
    seen_bits: &wgpu::Buffer,
    cull_uniform: &wgpu::Buffer,
    cutout_offsets: &wgpu::Buffer,
    cutout_block_sums: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Terrain meshlet GPU cull"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: resident_storage.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: active_slices.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: temp_slices.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: indirect.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: occl_candidates.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: seen_bits.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: cull_uniform,
                    offset: 0,
                    size: std::num::NonZeroU64::new(std::mem::size_of::<MeshCullParams>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: cutout_offsets.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: cutout_block_sums.as_entire_binding(),
            },
        ],
    })
}

fn create_finalize_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    indirect: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Terrain meshlet finalize indirect args"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 2,
            resource: indirect.as_entire_binding(),
        }],
    })
}

/// Allocates a [`MeshSectionStore`] only when `device` was opened with mesh shaders enabled.
pub(in crate::gfx) fn new_store(
    device: &wgpu::Device,
    hiz_read_layout: Option<&wgpu::BindGroupLayout>,
    config: MeshShaderConfig,
) -> Option<MeshSectionStore> {
    let limits = device.limits();
    if !on(device)
        || !super::mesh_autotune::config_fits_limits(config, &limits)
        || limits.max_storage_buffers_per_shader_stage < CULL_MIN_STORAGE_BUFFERS
        || limits.max_compute_workgroup_size_x < 256
        || limits.max_compute_invocations_per_workgroup < 256
    {
        return None;
    }
    let align = limits.min_uniform_buffer_offset_alignment.max(1);
    let draw_uniform_stride =
        (std::mem::size_of::<MeshDrawParams>() as u32).next_multiple_of(align);
    let max_mesh_wg_dim = limits.max_mesh_workgroups_per_dimension.clamp(1, 65_535);
    let max_mesh_wg_total = limits.max_mesh_workgroup_total_count.max(1);
    let max_compute_wg_dim = limits.max_compute_workgroups_per_dimension.clamp(1, 65_535);

    let cull_layout = cull_bind_group_layout(device);
    let finalize_layout = finalize_bind_group_layout(device);
    let g1_layout = group1_layout(device);
    let cull_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Terrain meshlet GPU cull layout"),
        bind_group_layouts: &[Some(&cull_layout), Some(&g1_layout)],
        ..Default::default()
    });
    let finalize_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Terrain meshlet finalize layout"),
        bind_group_layouts: &[Some(&cull_layout), Some(&finalize_layout)],
        ..Default::default()
    });
    let state_only_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Terrain meshlet state-only layout"),
        bind_group_layouts: &[Some(&cull_layout)],
        ..Default::default()
    });
    let cull_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Terrain meshlet GPU cull shader"),
        source: wgpu::ShaderSource::Wgsl(cull_shader_with(config).into()),
    });
    let make_compute = |label, layout: &wgpu::PipelineLayout, entry| {
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            module: &cull_module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        })
    };
    let cull_phase1_pipeline = make_compute(
        "Terrain meshlet GPU cull phase 1",
        &cull_pipe_layout,
        "cs_cull_meshlets_phase1",
    );
    let finalize_pipeline = make_compute(
        "Terrain meshlet finalize",
        &finalize_pipe_layout,
        "cs_finalize_meshlets",
    );
    let scan_cutout_blocks_pipeline = make_compute(
        "Terrain meshlet cutout scan blocks",
        &state_only_pipe_layout,
        "cs_scan_cutout_blocks",
    );
    let scan_cutout_block_sums_pipeline = make_compute(
        "Terrain meshlet cutout scan block sums",
        &state_only_pipe_layout,
        "cs_scan_cutout_block_sums",
    );
    let scatter_pipeline = make_compute(
        "Terrain meshlet scatter",
        &state_only_pipe_layout,
        "cs_scatter_slices",
    );
    let reset_phase2_pipeline = make_compute(
        "Terrain meshlet reset phase 2",
        &state_only_pipe_layout,
        "cs_reset_phase2",
    );
    let hiz_test_pipeline = hiz_read_layout
        .filter(|_| config.use_hiz)
        .map(|hiz_layout| {
            let hiz_pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Terrain meshlet Hi-Z test layout"),
                bind_group_layouts: &[Some(&cull_layout), Some(&g1_layout), Some(hiz_layout)],
                ..Default::default()
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Terrain meshlet Hi-Z test"),
                layout: Some(&hiz_pipe_layout),
                module: &cull_module,
                entry_point: Some("cs_hiz_test_meshlets"),
                compilation_options: Default::default(),
                cache: None,
            })
        });

    Some(MeshSectionStore {
        config,
        table: MeshletTable::new(),
        gpu_pages: std::collections::BTreeMap::new(),
        draw_uniform_stride,
        max_mesh_wg_dim,
        max_mesh_wg_total,
        max_compute_wg_dim,
        bind_group_layout: bind_group_layout(device),
        cull_bind_group_layout: cull_layout,
        finalize_bind_group_layout: finalize_layout,
        cull_phase1_pipeline,
        finalize_pipeline,
        scan_cutout_blocks_pipeline,
        scan_cutout_block_sums_pipeline,
        scatter_pipeline,
        reset_phase2_pipeline,
        hiz_test_pipeline,
        frame_counter: 0,
        last_camera: None,
        scratch_pages: Vec::new(),
        active_pages: Vec::new(),
        scratch_dispatches: Vec::new(),
        scratch_seen_ones: Vec::new(),
    })
}

/// Builds a direct mesh-only (`task: None`) terrain pipeline pairing `ms_terrain`
/// with the requested fragment entry point (`fs_opaque` or `fs_solid`).
pub(in crate::gfx) fn create_mesh_terrain_pipeline(
    device: &wgpu::Device,
    layout: Option<&wgpu::PipelineLayout>,
    module: &wgpu::ShaderModule,
    fragment_entry: &str,
    color_format: wgpu::TextureFormat,
    depth_format: Option<wgpu::TextureFormat>,
    constants: &[(&str, f64)],
) -> wgpu::RenderPipeline {
    create_mesh_terrain_pipeline_cached(
        device,
        layout,
        module,
        fragment_entry,
        color_format,
        depth_format,
        constants,
        None,
    )
}

pub(in crate::gfx) fn create_mesh_terrain_pipeline_cached(
    device: &wgpu::Device,
    layout: Option<&wgpu::PipelineLayout>,
    module: &wgpu::ShaderModule,
    fragment_entry: &str,
    color_format: wgpu::TextureFormat,
    depth_format: Option<wgpu::TextureFormat>,
    constants: &[(&str, f64)],
    cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    create_mesh_terrain_pipeline_with(
        device,
        Some("Terrain direct mesh pipeline"),
        layout,
        module,
        "ms_terrain",
        fragment_entry,
        &[Some(wgpu::ColorTargetState {
            format: color_format,
            blend: None,
            write_mask: wgpu::ColorWrites::ALL,
        })],
        depth_format,
        wgpu::CompareFunction::GreaterEqual,
        true,
        Default::default(),
        constants,
        cache,
    )
}

/// Builds a direct mesh-only (`task: None`) pipeline with caller-specified color targets,
/// depth compare/write state, and multisample state (shared by vanilla terrain, visbuffer,
/// and future MRT / MSAA / v0.2 material pipelines).
pub(in crate::gfx) fn create_mesh_terrain_pipeline_with(
    device: &wgpu::Device,
    label: Option<&str>,
    layout: Option<&wgpu::PipelineLayout>,
    module: &wgpu::ShaderModule,
    mesh_entry: &str,
    fragment_entry: &str,
    targets: &[Option<wgpu::ColorTargetState>],
    depth_format: Option<wgpu::TextureFormat>,
    depth_compare: wgpu::CompareFunction,
    depth_write_enabled: bool,
    multisample: wgpu::MultisampleState,
    constants: &[(&str, f64)],
    cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    device.create_mesh_pipeline(&wgpu::MeshPipelineDescriptor {
        label,
        layout,
        task: None,
        mesh: wgpu::MeshState {
            module,
            entry_point: Some(mesh_entry),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants,
                ..Default::default()
            },
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: Some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: depth_format.map(|format| wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(depth_write_enabled),
            depth_compare: Some(depth_compare),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample,
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment_entry),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants,
                ..Default::default()
            },
            targets,
        }),
        multiview: None,
        cache,
    })
}

fn create_vis_mesh_pipeline(
    device: &wgpu::Device,
    layout: Option<&wgpu::PipelineLayout>,
    module: &wgpu::ShaderModule,
    mesh_entry: &str,
    fragment_entry: &str,
    constants: &[(&str, f64)],
) -> wgpu::RenderPipeline {
    create_mesh_terrain_pipeline_with(
        device,
        Some("Terrain visbuffer direct mesh pipeline"),
        layout,
        module,
        mesh_entry,
        fragment_entry,
        &[Some(wgpu::ColorTargetState {
            format: crate::gfx::visbuffer::IDS,
            blend: None,
            write_mask: wgpu::ColorWrites::RED,
        })],
        Some(wgpu::TextureFormat::Depth32Float),
        wgpu::CompareFunction::GreaterEqual,
        true,
        Default::default(),
        constants,
        None,
    )
}

/// Renderer-owned hardware direct mesh-shader terrain store and pipelines.
pub(in crate::gfx) struct MeshTerrain {
    pub(in crate::gfx) store: MeshSectionStore,
    opaque_plain: wgpu::RenderPipeline,
    opaque_hdr: Option<wgpu::RenderPipeline>,
    cutout_plain: wgpu::RenderPipeline,
    cutout_hdr: Option<wgpu::RenderPipeline>,
    vis_opaque: wgpu::RenderPipeline,
    vis_cutout: wgpu::RenderPipeline,
}

impl MeshTerrain {
    /// Initializes the mesh section store using the Triton-style device/cache-aware autotuner
    /// (loading from `<game_home>/cache/mesh-shader-tune.json` or calibrating on cache miss).
    /// Also returns the measured [`TerrainBackend`] recommendation so `Renderer::new` can apply
    /// `Auto (Flat)` / `Auto (MDI)` on the default path even when mesh shaders are not chosen
    /// or not offered by the adapter.
    pub fn new_autotuned(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        info: &wgpu::AdapterInfo,
        group0: &wgpu::BindGroupLayout,
        group1: &wgpu::BindGroupLayout,
        mdi_pipeline: Option<&wgpu::RenderPipeline>,
        multi_draw: bool,
        mut cull: Option<&mut crate::gfx::cull::Cull>,
        color_cfg: (wgpu::TextureFormat, bool),
        sprite_constants: &[(&str, f64)],
        has_hdr: bool,
        mode: Switch,
    ) -> (Option<Self>, Option<super::mesh_autotune::TerrainBackend>) {
        if mode == Switch::Off {
            return (None, None);
        }
        let cache_path = super::mesh_autotune::default_cache_path();
        let Some(outcome) = super::mesh_autotune::resolve_mesh_tune(
            device,
            queue,
            info,
            group0,
            group1,
            mdi_pipeline,
            multi_draw,
            cull.as_deref_mut(),
            color_cfg,
            sprite_constants,
            &cache_path,
            super::mesh_autotune::TuneDirective::from_env(),
        ) else {
            return (None, None);
        };
        if mode == Switch::Auto
            && outcome.recommended_backend != super::mesh_autotune::TerrainBackend::Mesh
        {
            log::info!(
                "Horizon terrain autotune: Auto selected {} for {} ({:?}; mdi={:?}ns); \
                 keeping non-mesh terrain pipeline",
                outcome.recommended_backend.as_str(),
                info.name,
                info.backend,
                outcome.mdi_baseline_ns,
            );
            return (None, Some(outcome.recommended_backend));
        }
        let hiz_read_layout = cull.as_deref().and_then(|c| c.hiz_read_layout());
        let terrain = Self::new_with_config(
            device,
            group0,
            group1,
            hiz_read_layout,
            color_cfg,
            sprite_constants,
            has_hdr,
            outcome.config,
        );
        (terrain, Some(outcome.recommended_backend))
    }

    /// Initializes the mesh section store and builds direct mesh-only pipelines (`task: None`)
    /// when `device` was opened with `EXPERIMENTAL_MESH_SHADER`.
    #[allow(dead_code)]
    pub fn new(
        device: &wgpu::Device,
        group0: &wgpu::BindGroupLayout,
        group1: &wgpu::BindGroupLayout,
        hiz_read_layout: Option<&wgpu::BindGroupLayout>,
        color_cfg: (wgpu::TextureFormat, bool),
        sprite_constants: &[(&str, f64)],
        has_hdr: bool,
    ) -> Option<Self> {
        Self::new_with_config(
            device,
            group0,
            group1,
            hiz_read_layout,
            color_cfg,
            sprite_constants,
            has_hdr,
            MeshShaderConfig::from_env(),
        )
    }

    pub(in crate::gfx) fn new_with_config(
        device: &wgpu::Device,
        group0: &wgpu::BindGroupLayout,
        group1: &wgpu::BindGroupLayout,
        hiz_read_layout: Option<&wgpu::BindGroupLayout>,
        (color_format, linear_light): (wgpu::TextureFormat, bool),
        sprite_constants: &[(&str, f64)],
        has_hdr: bool,
        config: MeshShaderConfig,
    ) -> Option<Self> {
        let store = new_store(device, hiz_read_layout, config)?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon terrain direct mesh shader"),
            source: wgpu::ShaderSource::Wgsl(shader_with(config).into()),
        });
        let layout = pipeline_layout(device, group0, group1, store.bind_group_layout());
        let frame_consts = crate::gfx::linear_blend::frame_constants(color_format, linear_light);
        let mut hdr_constants = Vec::with_capacity(sprite_constants.len() + frame_consts.len());
        hdr_constants.extend_from_slice(sprite_constants);
        hdr_constants.extend_from_slice(&frame_consts);

        let mut plain_constants = Vec::with_capacity(hdr_constants.len() + 1);
        plain_constants.extend_from_slice(sprite_constants);
        plain_constants.push(("HDR_LIGHTING", 0.0));
        plain_constants.extend_from_slice(&frame_consts);

        let depth = Some(wgpu::TextureFormat::Depth32Float);
        let opaque_plain = create_mesh_terrain_pipeline(
            device,
            Some(&layout),
            &module,
            "fs_opaque",
            color_format,
            depth,
            &plain_constants,
        );
        let cutout_plain = create_mesh_terrain_pipeline(
            device,
            Some(&layout),
            &module,
            "fs_solid",
            color_format,
            depth,
            &plain_constants,
        );
        let (opaque_hdr, cutout_hdr) = if has_hdr {
            (
                Some(create_mesh_terrain_pipeline(
                    device,
                    Some(&layout),
                    &module,
                    "fs_opaque",
                    color_format,
                    depth,
                    &hdr_constants,
                )),
                Some(create_mesh_terrain_pipeline(
                    device,
                    Some(&layout),
                    &module,
                    "fs_solid",
                    color_format,
                    depth,
                    &hdr_constants,
                )),
            )
        } else {
            (None, None)
        };
        let vis_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon terrain visbuffer direct mesh shader"),
            source: wgpu::ShaderSource::Wgsl(vis_shader_with(config).into()),
        });
        let vis_opaque = create_vis_mesh_pipeline(
            device,
            Some(&layout),
            &vis_module,
            "ms_vis_opaque",
            "fs_vis_mesh_id",
            &plain_constants,
        );
        let vis_cutout = create_vis_mesh_pipeline(
            device,
            Some(&layout),
            &vis_module,
            "ms_vis_cutout",
            "fs_vis_mesh_cutout",
            &plain_constants,
        );
        Some(Self {
            store,
            opaque_plain,
            opaque_hdr,
            cutout_plain,
            cutout_hdr,
            vis_opaque,
            vis_cutout,
        })
    }

    pub fn uses_hiz(&self) -> bool {
        self.store.uses_hiz()
    }

    /// Swaps the retained mesh section store during renderer replacement on the same device.
    pub fn take_store(&mut self, device: &wgpu::Device, from: &mut Self) {
        std::mem::swap(&mut self.store.table, &mut from.store.table);
        std::mem::swap(&mut self.store.gpu_pages, &mut from.store.gpu_pages);
        for store in [&mut self.store, &mut from.store] {
            for pg in store.gpu_pages.values_mut() {
                pg.bind_group = create_page_bind_group(
                    device,
                    &store.bind_group_layout,
                    &pg.active_slices,
                    &pg.draw_uniform,
                    &pg.state,
                );
                pg.cull_bind_group = create_cull_bind_group(
                    device,
                    &store.cull_bind_group_layout,
                    &pg.resident_storage,
                    &pg.active_slices,
                    &pg.temp_slices,
                    &pg.state,
                    &pg.occl_candidates,
                    &pg.seen_bits,
                    &pg.cull_uniform,
                    &pg.cutout_offsets,
                    &pg.cutout_block_sums,
                );
                pg.finalize_bind_group = create_finalize_bind_group(
                    device,
                    &store.finalize_bind_group_layout,
                    &pg.indirect,
                );
                pg.prepared_revision = 0;
                pg.seen_needs_reset = true;
            }
            store.active_pages.clear();
            store.last_camera = None;
        }
    }

    pub fn insert_section_mesh(
        &mut self,
        page: u32,
        solid_base: u32,
        section_pos: [i32; 3],
        packed: bool,
        sides: &crate::mesher::Sides,
        mesh: &crate::mesher::SectionMesh,
    ) {
        if !mesh.meshlets.is_empty() && (packed == !mesh.packed.is_empty()) {
            self.store
                .insert_section_at(page, solid_base, section_pos, &mesh.meshlets);
        } else {
            let meshlets = crate::mesher::meshlet::build_section_meshlets(
                sides,
                &mesh.solid,
                if packed { &mesh.packed } else { &[] },
            );
            self.store
                .insert_section_at(page, solid_base, section_pos, &meshlets);
        }
    }

    pub fn prepare_gpu_cull_frame(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        flat: &crate::gfx::flat::Flat,
        camera: glam::DVec3,
        planes: [[f32; 4]; 6],
        view_proj: [[f32; 4]; 4],
        eye: [f32; 4],
        viewport: [f32; 2],
        no_eye: bool,
        occlude: bool,
        timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) -> Option<usize> {
        self.store.prepare_gpu_cull_pages(
            device,
            uploads,
            encoder,
            |p| flat.page_group(p),
            camera,
            planes,
            view_proj,
            eye,
            viewport,
            no_eye,
            occlude,
            timing,
        )
    }

    pub fn run_phase2_hiz(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        flat: &crate::gfx::flat::Flat,
        hiz_read_group: &wgpu::BindGroup,
        timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) {
        self.store
            .run_phase2_hiz(encoder, |p| flat.page_group(p), hiz_read_group, timing);
    }

    pub fn forget_uploads(&mut self) {
        self.store.forget_uploads();
    }

    pub fn active_pages(&self) -> &[u32] {
        self.store.active_pages()
    }

    pub fn mesh_shape(&self, device: &wgpu::Device) -> crate::gfx::native_material::MeshShape {
        // Conservative cap at the EXT_mesh_shader guaranteed minimum (32 KiB) so 32-quad slices
        // don't exceed hardware maxMeshOutputMemorySize on devices whose compute shared memory is
        // larger than their mesh output memory.
        const MIN_EXT_MESH_OUTPUT_MEMORY_BYTES: u32 = 32 * 1024;
        crate::gfx::native_material::MeshShape {
            config: self.store.config(),
            max_mesh_output_memory_size: device
                .limits()
                .max_compute_workgroup_storage_size
                .min(MIN_EXT_MESH_OUTPUT_MEMORY_BYTES),
            page_bind_group_layout: self.store.bind_group_layout().clone(),
        }
    }

    pub fn draw_pack_solid<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        flat: &'a crate::gfx::flat::Flat,
        layers: crate::gfx::external::MeshLayers<'a>,
    ) {
        if layers.uses_prepass
            && let Some(depth) = layers.depth
        {
            self.draw_passes(pass, |p| flat.page_group(p), depth, depth);
        }
        self.draw_passes(pass, |p| flat.page_group(p), layers.solid, layers.solid);
    }

    pub fn draw_solid<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        flat: &'a crate::gfx::flat::Flat,
        hdr: bool,
    ) {
        let opaque_pipe = if hdr {
            self.opaque_hdr.as_ref().unwrap_or(&self.opaque_plain)
        } else {
            &self.opaque_plain
        };
        let cutout_pipe = if hdr {
            self.cutout_hdr.as_ref().unwrap_or(&self.cutout_plain)
        } else {
            &self.cutout_plain
        };
        self.draw_passes(pass, |p| flat.page_group(p), opaque_pipe, cutout_pipe);
    }

    pub fn draw_vis_ids<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        flat: &'a crate::gfx::flat::Flat,
    ) {
        self.draw_passes(
            pass,
            |p| flat.page_group(p),
            &self.vis_opaque,
            &self.vis_cutout,
        );
    }

    fn draw_passes<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        page_group: impl Fn(u32) -> Option<&'a wgpu::BindGroup>,
        opaque_pipe: &'a wgpu::RenderPipeline,
        cutout_pipe: &'a wgpu::RenderPipeline,
    ) {
        for (pass_kind, pipeline) in [(PASS_OPAQUE, opaque_pipe), (PASS_CUTOUT, cutout_pipe)] {
            pass.set_pipeline(pipeline);
            for &page in self.store.active_pages() {
                let Some(group1) = page_group(page) else {
                    continue;
                };
                let Some(draw) = self.store.page_draw(page, pass_kind) else {
                    continue;
                };
                pass.set_bind_group(1, group1, &[]);
                pass.set_bind_group(2, draw.bind_group, &[draw.uniform_offset]);
                pass.draw_mesh_tasks_indirect(draw.indirect_buffer, draw.indirect_offset);
            }
        }
    }
}

#[cfg(test)]
#[path = "mesh_shader/tests.rs"]
mod tests;
