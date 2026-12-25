//! The post stage of Horizon's own shader packs (docs/shaders.md): each `[[post]]` pass is a
//! full-screen pipeline built from its checked naga module (`horizon_shader_api::check`), with
//! the pack's options as pipeline constants. A pass reads bind group 3: the frame, the world's
//! colour and depth, the previous pass's output and two samplers. The passes read and write
//! linear light in half-float targets, so values over 1 carry to the next; the tonemap stage
//! draws the last one's picture onto the screen. Every stage of a pack reads the same `frame`,
//! written once a frame (`NativeFrame`).

use glam::{Mat4, Vec3};
use horizon_shader_api::{
    Frame as FrameInputs, Primaries, StageKind,
    check::CheckedStage,
    stages::{
        GROUP, MOTION_BINDING, POST_ALBEDO_BINDING, POST_HAND_MASK_BINDING,
        POST_OPAQUE_COLOR_BINDING, POST_OPAQUE_DEPTH_BINDING, POST_TRANSLUCENT_SURFACE_BINDING,
    },
};

use super::{Frame, external::OpaqueCopy};

pub(super) const INTERMEDIATE: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

#[path = "native_kept.rs"]
pub(super) mod kept;
/// The scene the post passes of a pack with `[ray_tracing]` trace.
#[path = "native_trace.rs"]
pub(super) mod trace;

/// What the renderer's own entries call where a stage's colours cross into and out of it:
/// vanilla's 2.2 power in, as the prelude's `horizon_decode`, and out as the frame stores them:
/// encoded, as `horizon_encode`, or where the frame holds linear light (`linear`,
/// `[frame] blend = "linear"`) as they are. The shadow pass has no prelude, so these stand alone.
pub fn line_helpers(linear: bool) -> &'static str {
    if linear {
        "fn horizon_line_in(c: vec3<f32>) -> vec3<f32> {
    return pow(select(vec3<f32>(0.0), c, c > vec3<f32>(0.0)), vec3<f32>(2.2));
}
fn horizon_line_out(c: vec3<f32>) -> vec3<f32> { return c; }
"
    } else {
        "fn horizon_line_in(c: vec3<f32>) -> vec3<f32> {
    return pow(select(vec3<f32>(0.0), c, c > vec3<f32>(0.0)), vec3<f32>(2.2));
}
fn horizon_line_out(c: vec3<f32>) -> vec3<f32> {
    return pow(select(vec3<f32>(0.0), c, c > vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
}
"
    }
}

/// The decoding copy: a picture of the frame into linear light in `INTERMEDIATE`, of the same
/// size, alpha 1 (`scene_color`, `opaque_color`; the water mirror keeps its alpha, `with_alpha`).
/// A frame of vanilla's gamma is decoded; one that holds linear light (`linear`) is copied as it
/// is.
#[derive(Clone)]
pub struct Decoder(wgpu::RenderPipeline);

/// The water mirror's sky: its colour replaces the fog clear's, and the clear's alpha (0) is
/// kept, as `ColorWrites::COLOR` would: `reflection`'s alpha is 0 where only sky shows.
pub(super) const MIRROR_SKY_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent::REPLACE,
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

impl Decoder {
    pub(super) fn new(device: &wgpu::Device, linear: bool) -> Self {
        Self::with_alpha(device, linear, false)
    }

    /// As `new`, keeping the alpha of what it decodes when `keep_alpha` (the water mirror's,
    /// 0 where only sky shows), else writing 1. The colour is decoded the same either way.
    pub(super) fn with_alpha(device: &wgpu::Device, linear: bool, keep_alpha: bool) -> Self {
        let read = if linear {
            "t.rgb"
        } else {
            "horizon_line_in(t.rgb)"
        };
        let alpha = if keep_alpha { "t.a" } else { "1.0" };
        let source = line_helpers(false).to_owned()
            + &format!(
                "@group(0) @binding(0) var horizon_from: texture_2d<f32>;
@vertex fn horizon_vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
    return vec4<f32>(vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0, 0.0, 1.0);
}}
@fragment fn horizon_fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {{
    let t = textureLoad(horizon_from, vec2<i32>(p.xy), 0);
    return vec4<f32>({read}, {alpha});
}}
"
            );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Shader API 0.2 decode"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let entries = (None, "horizon_vs", "horizon_fs");
        Self(fullscreen_pipeline(
            device,
            "Shader API 0.2 decode",
            &module,
            entries,
            INTERMEDIATE,
            &[],
        ))
    }

    /// Draws `from` decoded onto `to`.
    pub fn run(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        from: &wgpu::TextureView,
        to: &wgpu::TextureView,
    ) {
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Shader API 0.2 decode"),
            layout: &self.0.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(from),
            }],
        });
        fullscreen_pass(
            encoder,
            "Shader API 0.2 decode",
            to,
            &self.0,
            (0, &group),
            None,
        );
    }
}

/// A full-screen pipeline `label` of `module`'s entries `(vertex, fragment)`, unblended.
fn fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    module: &wgpu::ShaderModule,
    (layout, vertex, fragment): (Option<&wgpu::PipelineLayout>, &str, &str),
    format: wgpu::TextureFormat,
    constants: &[(&str, f64)],
) -> wgpu::RenderPipeline {
    let options = wgpu::PipelineCompilationOptions {
        constants,
        ..Default::default()
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout,
        vertex: wgpu::VertexState {
            module,
            entry_point: Some(vertex),
            compilation_options: options.clone(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment),
            compilation_options: options,
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// One full-screen triangle of `pipeline` onto `view`, cleared first.
fn fullscreen_pass(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    pipeline: &wgpu::RenderPipeline,
    (index, group): (u32, &wgpu::BindGroup),
    timing: Option<&mut super::pack_timing::PassTiming>,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        timestamp_writes: timing.and_then(|t| t.writes(label)),
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(index, group, &[]);
    pass.draw(0..3, 0..1);
}

/// The tonemap stage's entries as the renderer draws them: the check's, with the result
/// encoded into the frame's gamma, where the camera overlays and the HUD draw on it. A pack's
/// `[tonemap]` is held to `frame.headroom`. Horizon's own (`default`) is a clip at white in
/// SDR; in HDR it leaves the light as it is for Horizon's tone curve (`Hdr::tonemap`), the
/// one HDR without a pack uses.
fn tonemap_entries(default: bool) -> String {
    let held = if default {
        "select(min(horizon_sanitize(out), vec3<f32>(frame.headroom)), horizon_sanitize(out), frame.hdr == 1u)"
    } else {
        "min(horizon_sanitize(out), vec3<f32>(frame.headroom))"
    };
    StageKind::Tonemap.entries().replace(
        "return vec4<f32>(min(horizon_sanitize(out), vec3<f32>(frame.headroom)), 1.0);",
        &format!("return vec4<f32>(horizon_encode({held}), 1.0);"),
    )
}

/// The tonemap of a pack without `[tonemap]`: the picture as it is, held as
/// `tonemap_entries` holds Horizon's.
const DEFAULT_TONEMAP: &str =
    "fn tonemap(input: TonemapInput) -> vec3<f32> { return input.color; }\n";

/// Whether TAA may upscale the world under a pack without a post chain whose `[tonemap]` is
/// `tonemap` (`None`: Horizon's, which reads only `input.color`). Upscaled, `previous` is
/// larger than the world, the size it promises the tonemap: only a tonemap that never reads
/// it can't tell.
pub(super) fn tonemap_lets_taa_upscale(tonemap: Option<&CheckedStage>) -> bool {
    tonemap.is_none_or(|s| !s.reads("previous"))
}

/// A colour target of `INTERMEDIATE` and `size`, drawn and read.
fn intermediate(device: &wgpu::Device, label: &str, size: [u32; 2]) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size[0].max(1),
                height: size[1].max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: INTERMEDIATE,
            // Under `[frame] antialiasing = "engine"`: COPY_DST for TAA's resolve onto the picture,
            // COPY_SRC as the world's target has, for a hooked upscaler.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
}

/// A pack's display (docs/api/shaders-reference-0.2.md): the world decoded into
/// `scene_color` (the first pass's `previous`), the chain ending in `picture`, and the tonemap
/// stage drawing that onto the screen.
struct Display {
    decoder: Decoder,
    /// The pack's `[tonemap]` label, `None` for Horizon's.
    label: Option<String>,
    tonemap: wgpu::RenderPipeline,
    /// `scene_color` at the world's size, or without a chain at the size of what it decodes
    /// (`WorldPost::display`); `picture` at the window's (none without a chain: the tonemap
    /// reads `scene_color`).
    scene: Option<([u32; 2], wgpu::TextureView)>,
    picture: Option<([u32; 2], wgpu::TextureView)>,
    /// Under `[frame] antialiasing = "engine"`, on a frame TAA resolves: what the last pass draws, at the
    /// world's size, for TAA to read; its resolve becomes `picture`, then of TAA's size.
    pre: Option<([u32; 2], wgpu::TextureView)>,
}

/// The world's colour, depth, surface, albedo and translucent surface views a set of bind groups
/// was made for.
type WorldViews = (
    wgpu::TextureView,
    wgpu::TextureView,
    wgpu::TextureView,
    wgpu::TextureView,
    wgpu::TextureView,
);

/// Where a post pass draws.
#[derive(Clone, Copy, PartialEq)]
enum Writes {
    /// One of the chain's two targets.
    Chain(usize),
    /// A pack target (`[[post]] output`).
    Target(usize),
    /// A kept texture (`[[post]] output` naming one): this frame's version, at its size.
    Kept(usize),
    /// The chain's picture, at the window's size: the last pass.
    Picture,
}

/// A post pass's target, and the chain's picture it reads as `previous` (the world's for
/// none).
#[derive(Clone, Copy)]
struct PassPlan {
    writes: Writes,
    reads: Option<usize>,
}

/// The passes' plan for `outputs` (where each pass's `[[post]] output` draws): the chain's
/// passes write its targets in turn, each reading what the one before wrote; a pass with an
/// output writes that and reads the chain's picture, which goes on past it.
fn plan(outputs: &[Option<Writes>]) -> Vec<PassPlan> {
    let mut current = None;
    outputs
        .iter()
        .enumerate()
        .map(|(i, output)| {
            let reads = current;
            let writes = match output {
                _ if i + 1 == outputs.len() => Writes::Picture,
                Some(w) => *w,
                None => {
                    let slot = usize::from(current == Some(0));
                    current = Some(slot);
                    Writes::Chain(slot)
                }
            };
            PassPlan { writes, reads }
        })
        .collect()
}

/// How many of the chain's two targets `plan`'s passes draw into: none for one pass, one for
/// two, since the last draws the picture.
fn chain_targets(plan: &[PassPlan]) -> usize {
    let slot = |p: &PassPlan| match p.writes {
        Writes::Chain(slot) => Some(slot + 1),
        _ => None,
    };
    plan.iter().filter_map(slot).max().unwrap_or(0)
}

/// A pack target's size: `scale` of the world's `size`, at least a texel.
pub(super) fn scaled(size: [u32; 2], scale: f32) -> [u32; 2] {
    size.map(|s| ((s as f32 * scale).ceil() as u32).max(1))
}

pub struct NativePost {
    passes: Vec<(String, wgpu::RenderPipeline)>,
    /// The blocks around the camera and their corner (bindings 85 and 86,
    /// `block_grid::BlockGrid`), where a pass of the pack reads them.
    blocks: Option<(wgpu::TextureView, wgpu::Buffer)>,
    layout: wgpu::BindGroupLayout,
    /// `layout`'s entries, which the scene's join (`trace`), the passes built against the
    /// scene where the device traces rays, and the scene's generation `groups` hold (none
    /// while they hold no scene).
    entries: Vec<wgpu::BindGroupLayoutEntry>,
    trace: Option<trace::NativeTrace>,
    traced: Option<u64>,
    /// The pack's textures.
    textures: Vec<PackTextureGpu>,
    frame: wgpu::Buffer,
    /// The depth and color before translucent terrain, for a pack with `post_opaque`.
    opaque: Option<(wgpu::TextureView, wgpu::TextureView)>,
    /// `[entity] hand = "scene"`: the mask of pixels the first-person hand drew (`hand_mask`).
    hand_mask: Option<wgpu::TextureView>,
    /// The pack has `[motion]`: its passes bind the motion guide, this frame's in `motion`
    /// (`blank` where the renderer gave none).
    reads_motion: bool,
    motion: Option<wgpu::TextureView>,
    linear: wgpu::Sampler,
    nearest: wgpu::Sampler,
    /// Two targets of the world's size, written in turn (none with a single pass).
    targets: Option<([u32; 2], Vec<wgpu::TextureView>)>,
    /// The frame's shadow map, its comparison sampler (bindings 6 and 7), the translucent map
    /// and its colour (bindings 9 and 10).
    shadow: (
        wgpu::TextureView,
        wgpu::Sampler,
        wgpu::TextureView,
        wgpu::TextureView,
    ),
    /// A black 1×1, in place of the pack's target a pass writes.
    blank: wgpu::Texture,
    /// One bind group per pass, for these world views.
    groups: Option<(WorldViews, Vec<wgpu::BindGroup>)>,
    /// What each pass writes and reads (`[[post]] output`).
    plan: Vec<PassPlan>,
    /// The pack's targets' scales (`Manifest::post_targets`), and their views for the world's
    /// size.
    scales: Vec<f32>,
    named: Option<([u32; 2], Vec<wgpu::TextureView>)>,
    /// The pack's `[[resource]]`s, sized to the world (none without).
    kept: Option<kept::KeptStore>,
    /// The screen's colour format, the world target's too.
    format: wgpu::TextureFormat,
    /// The decode, the picture and the tonemap.
    display: Display,
    /// `tonemap_lets_taa_upscale` of its `[tonemap]`.
    upscalable: bool,
    /// `[frame] antialiasing = "engine"`.
    engine_antialiasing: bool,
    /// This frame's TAA resolve of the picture and its size (`set_taa`), under `antialiasing = "engine"`.
    taa: Option<[u32; 2]>,
}

/// The `frame` every stage of a pack reads (group 3, binding 0), written once a frame, and
/// what the material stage reads besides.
pub struct NativeFrame {
    /// The solid terrain's second target, the post stage's `scene_surface`.
    surface: wgpu::Texture,
    pub surface_view: wgpu::TextureView,
    /// The solid terrain's albedo target, the post stage's `scene_albedo`: `[material]
    /// surface_albedo`'s, else a 1×1 blank the binding reads.
    albedo: wgpu::Texture,
    pub albedo_view: wgpu::TextureView,
    /// The translucent terrain's surface target, the post stage's `scene_translucent_surface`:
    /// `[material] translucent_surface`'s, else a 1×1 blank the binding reads.
    translucent_surface: wgpu::Texture,
    pub translucent_surface_view: wgpu::TextureView,
    /// `[entity] hand = "scene"`: the mask of pixels the hand drew, else a 1×1 blank.
    hand_mask: wgpu::Texture,
    pub hand_mask_view: wgpu::TextureView,
    /// `[entity] hand = "scene"`: dedicated reversed-Z depth buffer so `scene_depth` stays intact.
    hand_depth: wgpu::Texture,
    pub hand_depth_view: wgpu::TextureView,
    pub(super) buffer: wgpu::Buffer,
    /// Group 3 of the sky and material stages, and its entries (a material stage that traces
    /// joins them with the scene's).
    pub layout: wgpu::BindGroupLayout,
    entries: Vec<wgpu::BindGroupLayoutEntry>,
    /// The pack's `[[textures]]` and their samplers, bound for every stage.
    pub textures: Vec<PackTextureGpu>,
    /// The colour of block light around the camera (`[[lights]]`), bindings 9 and 10.
    pub block_light: super::block_light::BlockLight,
    /// The light sources a `[ray_tracing]` pack's rays aim at, where its files name them
    /// (`NativePack::build` adds them).
    pub ray_lights: Option<super::ray_lights::RayLights>,
    /// The blocks around the camera, where a pass's files name them (`blocks = true`;
    /// `NativePack::build` adds them).
    pub block_grid: Option<super::block_grid::BlockGrid>,
    pub group: wgpu::BindGroup,
    /// The world's depth before translucent terrain (the material stage's `opaque_depth`,
    /// binding 6), copied each frame.
    pub opaque_depth: wgpu::Texture,
    /// The world's colour before translucent terrain (`opaque_color`, binding 11), copied
    /// with it; 1×1 while the world draws straight to the window.
    pub opaque_color: wgpu::Texture,
    /// The resource packs' LabPBR maps (bindings 12 and 13: normals, specular), a blank 1x1
    /// without them.
    pub(super) pbr: [wgpu::TextureView; 2],
    /// The shared atlas's LabPBR paged maps (bindings 82 and 83), for an entity stage that reads
    /// them (`set_entity_maps`); none otherwise, and the layout has no such bindings.
    entity_maps: Option<[wgpu::TextureView; 2]>,
    /// The material stage's `reflection` (binding 1): this frame's water mirror, else
    /// `blank`; and its sampler (binding 2).
    reflection: wgpu::TextureView,
    blank: wgpu::TextureView,
    reflection_sampler: wgpu::Sampler,
    /// The shadow map the stages read, and the camera that draws it when the pack asks for one.
    pub shadow_map: super::native_shadow::ShadowMap,
    shadow_camera: Option<horizon_shaders::Shadow>,
    /// `[sky] sun_path_rotation`, degrees: the tilt of the sun's and moon's path.
    sun_path_rotation: f32,
    /// This frame's `shadow_view_proj` (`write`), the Shadow Cache's key.
    pub(super) shadow_view_proj: [[f32; 4]; 4],
    /// The pack's terrain shadow can be kept (no `[vertex]` or `[displacement]`): with the
    /// Shadow Cache on, its light moves in steps (`pack_uniforms::native_light`).
    pub(super) shadow_keepable: bool,
    /// `[sky] moon_period`, days, while its option is on: the pack's moon keeps its own orbit.
    moon_period: Option<f32>,
    /// Whether the pack's material reads `reflection` (`NativePack::new`): else no mirror
    /// is drawn and `has_reflection` stays 0.
    pub reflects: bool,
    /// Whether the water mirror draws at full world resolution (`[reflection] scale = 1`).
    pub reflection_full: bool,
    /// The device's `max_texture_dimension_2d`, for clamping `frame.reflection_resolution`.
    max_texture_dimension_2d: u32,
    /// Whether the device adds to `atomic<f32>` buffers itself: `frame.has_float_atomics`.
    float_atomics: bool,
    /// Whether the pack's material reads `opaque_depth` or `opaque_color`
    /// (`NativePack::new`): else they stay 1×1 and unwritten, and the world pass doesn't break
    /// before translucent terrain to copy them.
    pub reads_opaque: bool,
    /// Last frame's view-projection, camera, time and jitter (`write`).
    last: Option<LastFrame>,
    /// Recent seconds between frames under the wall clock (`eased_frame_gap`), 0 before the
    /// second frame and after a reset.
    frame_gap: f32,
    /// The eased eye light (block, sky) and being in water and lava (`write`); NaN until the
    /// first frame sets them.
    eye: [f32; 4],
    /// `frame.ray_distance` while the pack traces this frame's scene (`NativePack::write`),
    /// set before `write`: `frame.has_ray_tracing` is 1 then.
    pub(super) ray_distance: Option<f32>,
    /// `frame.full_lightmap`, set before `write` from this frame's lightmap (`full_lightmap`).
    pub(super) full_lightmap: [f32; 3],
    pub(super) sprite_materials: std::collections::HashMap<u32, u32>,
    /// `frame.jitter`, set before `write` from the world's jitter this frame.
    pub(super) jitter: [f32; 2],
    /// The lens the world is drawn with this frame (`FrameStart::projection`), set before
    /// `write`: `frame.projection` is it times the pose.
    pub(super) lens: Mat4,
    /// A pack with kept resources: their epochs (`NativePack::carry` moves them on).
    pub(super) epochs: Option<kept::Epochs>,
    start: std::time::Instant,
    frames: u32,
    /// `frame.wetness`, and when it was last written.
    wetness: (f32, Option<std::time::Instant>),
    /// Whether the world's frame holds linear light for the pack (`[frame] blend = "linear"`),
    /// the decoding copy and the mirror it decoded (`linear_mirror`).
    pub linear: bool,
    pub decoder: Decoder,
    /// The mirror's: as `decoder`, keeping its alpha; made on the mirror's first frame, so a pack
    /// without one makes no pipeline for it.
    mirror_decoder: Option<Decoder>,
    mirror: Option<wgpu::TextureView>,
}

/// A depth texture of `size` the world's depth is copied into.
fn depth_copy(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    copy_target(
        device,
        "Native shader pack opaque depth",
        size,
        wgpu::TextureFormat::Depth32Float,
    )
}

/// A colour texture of `size` and `format` the world's colour is copied into.
fn color_copy(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    copy_target(
        device,
        "Native shader pack opaque colour",
        size,
        INTERMEDIATE,
    )
}

fn copy_target(
    device: &wgpu::Device,
    label: &str,
    size: [u32; 2],
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0].max(1),
            height: size[1].max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        // RENDER_ATTACHMENT: `opaque_color` is drawn decoded rather than copied.
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// The uniform `frame` at binding 0, read by `visibility`.
fn frame_entry(visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding: 0,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size_of::<FrameInputs>() as u64),
        },
        count: None,
    }
}

/// The size of the water mirror for a world of `size`: half of it with its longer side at most
/// `MIRROR_MAX` (a supersampled world's mirror would cost as much as the world itself, and the
/// waves blur it anyway), or the world's full size when `full` is true (`[reflection] scale = 1`),
/// in both cases capped at `max_side` (the device's `max_texture_dimension_2d`).
pub fn reflection_size(size: [u32; 2], full: bool, max_side: u32) -> [u32; 2] {
    let target = if full {
        size.map(|s| s.max(1))
    } else {
        size.map(|s| s.div_ceil(2).max(1))
    };
    let cap = if full {
        max_side.max(1)
    } else {
        MIRROR_MAX.min(max_side.max(1))
    };
    let long = target[0].max(target[1]);
    if long <= cap {
        return target;
    }
    target.map(|s| ((u64::from(s) * u64::from(cap)).div_ceil(u64::from(long)) as u32).max(1))
}

/// The longest side of the half-resolution water mirror, in pixels: half of a 4K world at 100%.
const MIRROR_MAX: u32 = 1920;

#[cfg(test)]
mod reflection_size_tests {
    use super::reflection_size;

    #[test]
    fn the_mirror_is_half_the_world_up_to_1920_on_its_long_side() {
        assert_eq!(reflection_size([3840, 2160], false, 8192), [1920, 1080]);
        assert_eq!(reflection_size([1921, 1081], false, 8192), [961, 541]);
        // a world at 200% of a 4K window: the mirror stays at half of 4K
        assert_eq!(reflection_size([7680, 4320], false, 8192), [1920, 1080]);
        // a tall window caps its height
        assert_eq!(reflection_size([2000, 8000], false, 8192), [480, 1920]);
        assert_eq!(reflection_size([0, 0], false, 8192), [1, 1]);
        // a device limit below MIRROR_MAX still clamps safely
        assert_eq!(reflection_size([3840, 2160], false, 1024), [1024, 576]);
    }

    #[test]
    fn full_scale_mirror_keeps_world_size_up_to_device_limit() {
        assert_eq!(reflection_size([1920, 1080], true, 8192), [1920, 1080]);
        assert_eq!(reflection_size([2560, 1440], true, 8192), [2560, 1440]);
        assert_eq!(reflection_size([3840, 2160], true, 8192), [3840, 2160]);
        assert_eq!(reflection_size([10000, 5000], true, 8192), [8192, 4096]);
        assert_eq!(reflection_size([5000, 10000], true, 8192), [4096, 8192]);
        assert_eq!(reflection_size([0, 0], true, 8192), [1, 1]);
        assert_eq!(reflection_size([3840, 2160], true, 0), [1, 1]);
    }
}

/// Seconds between frames past which the last one is forgotten (`NativeFrame::write`), on a
/// renderer drawing at least 8 frames a second.
const MAX_FRAME_GAP: f32 = 0.5;

/// A slower renderer forgets the last frame only after this many of its recent frame times:
/// on a software renderer at 1 fps every frame comes over half a second after the last.
const PAUSE_FRAMES: f32 = 4.0;

/// How far one frame moves the recent frame time toward its own gap.
const FRAME_GAP_EASE: f32 = 0.5;

/// Seconds after which a frame no longer follows the last one, for a recent frame time of
/// `recent` seconds: at least half a second and at least four recent frame times.
fn pause_gap(recent: f32) -> f32 {
    MAX_FRAME_GAP.max(PAUSE_FRAMES * recent)
}

/// The recent frame time `recent` eased toward a frame's `gap`. A gap counts as at most twice
/// the pause gap: a pause hides the next one only for a few frames, and a renderer that turned
/// slow is followed after its first slow frame.
fn eased_frame_gap(recent: f32, gap: f32) -> f32 {
    let sample = gap.min(2.0 * pause_gap(recent));
    recent + (sample - recent) * FRAME_GAP_EASE
}

/// `value` moved toward `target` over `dt` seconds by a half-life in seconds; a NaN `value`
/// (the first frame) starts at `target`.
fn eased(value: f32, target: f32, half_life: f32, dt: f32) -> f32 {
    if value.is_nan() {
        target
    } else {
        target + (value - target) * 0.5f32.powf(dt / half_life)
    }
}

impl NativeFrame {
    /// The frame of a pack with the `[shadow]` settings `shadow`, if any, and the block light
    /// colours `lights`, onto a world's frame that holds linear light when `linear`.
    pub fn new(
        device: &wgpu::Device,
        shadow: Option<&horizon_shader_api::manifest::Shadow>,
        textures: Vec<PackTextureGpu>,
        lights: super::block_light::LightTable,
        pbr: Option<&[wgpu::Texture; 2]>,
        linear: bool,
    ) -> Result<Self, String> {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Native shader pack frame"),
            size: size_of::<FrameInputs>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut entries = vec![
            frame_entry(wgpu::ShaderStages::VERTEX_FRAGMENT),
            texture_entry(1, wgpu::TextureSampleType::Float { filterable: true }),
            sampler_entry(2),
            texture_entry(3, wgpu::TextureSampleType::Depth),
            comparison_entry(4),
            texture_entry(6, wgpu::TextureSampleType::Depth),
            texture_entry(7, wgpu::TextureSampleType::Depth),
            texture_entry(8, wgpu::TextureSampleType::Float { filterable: true }),
            texture_entry(11, wgpu::TextureSampleType::Float { filterable: false }),
            pbr_entry(12),
            pbr_entry(13),
        ];
        let block_light_entries = [
            wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D3,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 10,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ];
        entries.extend(block_light_entries);
        entries.extend(pack_texture_entries(&textures));
        let layout = super::native_pack::checked(device, || {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Native shader pack frame"),
                entries: &entries,
            })
        })?;
        let surface = surface_target(device, [1, 1]);
        let surface_view = surface.create_view(&Default::default());
        let albedo = albedo_target(device, [1, 1]);
        let albedo_view = albedo.create_view(&Default::default());
        let translucent_surface = surface_target(device, [1, 1]);
        let translucent_surface_view = translucent_surface.create_view(&Default::default());
        let hand_mask = hand_mask_target(device, [1, 1]);
        let hand_mask_view = hand_mask.create_view(&Default::default());
        let hand_depth = hand_depth_target(device, [1, 1]);
        let hand_depth_view = hand_depth.create_view(&Default::default());
        let opaque_depth = depth_copy(device, [1, 1]);
        let opaque_color = color_copy(device, [1, 1]);
        let blank = copy_target(
            device,
            "Native shader pack reflection blank",
            [1, 1],
            wgpu::TextureFormat::Rgba8Unorm,
        )
        .create_view(&Default::default());
        let reflection_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Native shader pack reflection sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shadow_map = super::native_shadow::ShadowMap::new(device, shadow);
        let block_light = super::block_light::BlockLight::new(device, lights);
        let array_view = |texture: &wgpu::Texture| {
            texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            })
        };
        let pbr = match pbr {
            Some(maps) => maps.each_ref().map(array_view),
            None => {
                // Two layers: one would make a 2D texture on the OpenGL backend.
                let blank = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Native shader pack LabPBR (none)"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 2,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                [array_view(&blank), array_view(&blank)]
            }
        };
        let group = Self::group(
            device,
            &layout,
            &buffer,
            (&blank, &reflection_sampler),
            &shadow_map,
            (&opaque_depth, &opaque_color),
            &textures,
            &block_light,
            &pbr,
            None,
            &[],
        );
        Ok(Self {
            textures,
            block_light,
            ray_lights: None,
            block_grid: None,
            pbr,
            entity_maps: None,
            buffer,
            layout,
            entries,
            group,
            surface,
            surface_view,
            albedo,
            albedo_view,
            translucent_surface,
            translucent_surface_view,
            hand_mask,
            hand_mask_view,
            hand_depth,
            hand_depth_view,
            opaque_depth,
            opaque_color,
            reflection: blank.clone(),
            blank,
            reflection_sampler,
            shadow_map,
            shadow_camera: shadow.map(super::native_shadow::camera),
            sun_path_rotation: 0.0,
            shadow_view_proj: [[0.0; 4]; 4],
            shadow_keepable: false,
            moon_period: None,
            reflects: false,
            reflection_full: false,
            max_texture_dimension_2d: device.limits().max_texture_dimension_2d,
            float_atomics: kept::float_atomics(device),
            reads_opaque: false,
            linear,
            decoder: Decoder::new(device, linear),
            mirror_decoder: None,
            mirror: None,
            last: None,
            frame_gap: 0.0,
            eye: [f32::NAN; 4],
            ray_distance: None,
            full_lightmap: [0.0; 3],
            sprite_materials: Default::default(),
            jitter: [0.0; 2],
            lens: Mat4::IDENTITY,
            epochs: None,
            start: std::time::Instant::now(),
            frames: 0,
            wetness: (0.0, None),
        })
    }

    /// Tilts the sun's and moon's path by `degrees` (`[sky] sun_path_rotation`): the shadow
    /// camera and light, and `sun_direction` and `moon_direction`, as `shaders/` packs'
    /// `sunPathRotation` turns them.
    pub fn set_sun_path_rotation(&mut self, degrees: f32) {
        self.sun_path_rotation = degrees;
        if let Some(camera) = &mut self.shadow_camera {
            camera.sun_path_rotation = degrees;
        }
    }

    /// Moves the moon onto its own orbit of `days` (`[sky] moon_period`; none: Minecraft's
    /// moon): `moon_direction`, and the shadow camera and light by night.
    pub fn set_moon_period(&mut self, days: Option<f32>) {
        self.moon_period = days;
    }

    /// The pack's moon's sky angle this frame, on its own orbit while it has one.
    pub fn moon_angle(&self, frame: &Frame) -> f32 {
        moon_angle(frame, self.moon_period)
    }

    /// What the shadow camera sees this frame, for the renderer's shadow lists.
    pub fn shadow_view(&self, frame: &Frame) -> Option<super::external::ShadowView> {
        let camera = self.shadow_camera.as_ref()?;
        let moon = moon_angle(frame, self.moon_period);
        let light = super::pack_uniforms::native_light(frame, camera, moon, self.shadow_keepable);
        Some(super::external::ShadowView {
            cull: super::pack_uniforms::shadow_culling_at(light, frame.camera, camera),
            light,
            // The light's box culls: on the ground it reaches further than `distance` along
            // the sun's azimuth while the sun is low.
            distance: None,
            unculled: None,
            every_face: false,
            view_casters: false,
            depth_planes: true,
        })
    }

    fn group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        buffer: &wgpu::Buffer,
        (reflection, sampler): (&wgpu::TextureView, &wgpu::Sampler),
        shadow: &super::native_shadow::ShadowMap,
        (opaque_depth, opaque_color): (&wgpu::Texture, &wgpu::Texture),
        textures: &[PackTextureGpu],
        block_light: &super::block_light::BlockLight,
        pbr: &[wgpu::TextureView; 2],
        entity_maps: Option<&[wgpu::TextureView; 2]>,
        scene: &[wgpu::BindGroupEntry<'_>],
    ) -> wgpu::BindGroup {
        let opaque_depth = opaque_depth.create_view(&Default::default());
        let opaque_color = opaque_color.create_view(&Default::default());
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(reflection),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&shadow.view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&shadow.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::TextureView(&shadow.translucent_view),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: wgpu::BindingResource::TextureView(&shadow.color_view),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::TextureView(&opaque_depth),
            },
            wgpu::BindGroupEntry {
                binding: 11,
                resource: wgpu::BindingResource::TextureView(&opaque_color),
            },
            wgpu::BindGroupEntry {
                binding: 12,
                resource: wgpu::BindingResource::TextureView(&pbr[0]),
            },
            wgpu::BindGroupEntry {
                binding: 13,
                resource: wgpu::BindingResource::TextureView(&pbr[1]),
            },
        ];
        entries.extend([
            wgpu::BindGroupEntry {
                binding: 9,
                resource: wgpu::BindingResource::TextureView(&block_light.view),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: block_light.grid.as_entire_binding(),
            },
        ]);
        entries.extend(pack_texture_group_entries(textures));
        if let Some(maps) = entity_maps {
            entries.extend(
                ENTITY_MAP_BINDINGS
                    .into_iter()
                    .zip(maps)
                    .map(|(binding, view)| wgpu::BindGroupEntry {
                        binding,
                        resource: wgpu::BindingResource::TextureView(view),
                    }),
            );
        }
        entries.extend_from_slice(scene);
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Native shader pack frame"),
            layout,
            entries: &entries,
        })
    }

    /// Keeps the opaque copies the size of the world's depth `depth` and, where the world's
    /// colour `color` can be copied (the scaled target, not the window's own), its size and
    /// format; returns whether the textures and their bindings changed. Nothing for a pack
    /// that doesn't read them.
    pub fn fit_opaque(
        &mut self,
        device: &wgpu::Device,
        depth: &wgpu::Texture,
        color: Option<&wgpu::Texture>,
    ) -> bool {
        if !self.reads_opaque {
            return false;
        }
        let size = [depth.width(), depth.height()];
        let color_size = color.map_or([1, 1], |c| [c.width(), c.height()]);
        let color_fits = [self.opaque_color.width(), self.opaque_color.height()] == color_size;
        let depth_fits = [self.opaque_depth.width(), self.opaque_depth.height()] == size;
        if depth_fits && color_fits {
            return false;
        }
        // Each under `made`: without room the old copy stays, the frame that can't copy into it
        // is given up, and the next tries again. A texture that failed, kept at the right
        // size, would never be made again and would fail every bind group after.
        use super::frame_targets::{Kind, made};
        let mut changed = false;
        if !color_fits
            && let Some(copy) = made(device, Kind::Pack, || color_copy(device, color_size))
        {
            self.opaque_color = copy;
            changed = true;
        }
        if !depth_fits && let Some(copy) = made(device, Kind::Pack, || depth_copy(device, size)) {
            self.opaque_depth = copy;
            changed = true;
        }
        if changed {
            self.regroup(device);
        }
        changed
    }

    fn opaque_views(&self) -> (wgpu::TextureView, wgpu::TextureView) {
        (
            self.opaque_depth.create_view(&Default::default()),
            self.opaque_color.create_view(&Default::default()),
        )
    }

    /// Capture the world's reversed depth and decode its color to linear light.
    pub(super) fn copy_world_opaque(&self, copy: OpaqueCopy<'_>) {
        let OpaqueCopy {
            device,
            encoder,
            depth,
            color,
        } = copy;
        encoder.copy_texture_to_texture(
            depth.as_image_copy(),
            self.opaque_depth.as_image_copy(),
            depth.size(),
        );
        if let Some(color) = color {
            let to = self.opaque_color.create_view(&Default::default());
            self.decoder.run(device, encoder, color, &to);
        }
    }

    /// The water mirror `view` as the material reads it: decoded into a copy.
    pub fn linear_mirror(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        view: wgpu::TextureView,
    ) -> wgpu::TextureView {
        let size = [view.texture().width(), view.texture().height()];
        let fits = |m: &wgpu::TextureView| [m.texture().width(), m.texture().height()] == size;
        if !self.mirror.as_ref().is_some_and(fits) {
            // Under `made`, as `fit_opaque`'s: without room the water has no reflection this frame.
            let made =
                super::frame_targets::made(device, super::frame_targets::Kind::Mirror, || {
                    intermediate(device, "Water mirror, linear", size)
                });
            let Some(mirror) = made else {
                self.mirror = None;
                // `write` already gave this frame `has_reflection` 1: zeroed after it, so the
                // material takes its path without a mirror rather than reading the blank.
                let at = std::mem::offset_of!(FrameInputs, has_reflection) as u64;
                encoder.clear_buffer(&self.buffer, at, Some(4));
                return self.blank.clone();
            };
            self.mirror = Some(mirror);
        }
        let mirror = self.mirror.clone().unwrap();
        let linear = self.linear;
        let decoder =
            (self.mirror_decoder).get_or_insert_with(|| Decoder::with_alpha(device, linear, true));
        decoder.run(device, encoder, &view, &mirror);
        mirror
    }

    /// Sizes the surface target: the world's while a material stage writes it, else a blank.
    pub fn fit_surface(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        // Under `made`, as `fit_opaque`'s: without room the old target stays and the frame that
        // can't draw into it is given up.
        if [self.surface.width(), self.surface.height()] != size
            && let Some(surface) =
                super::frame_targets::made(device, super::frame_targets::Kind::Pack, || {
                    surface_target(device, size)
                })
        {
            self.surface_view = surface.create_view(&Default::default());
            self.surface = surface;
        }
    }

    /// Sizes the translucent surface target: the world's while the material stage writes it, else
    /// a blank.
    pub fn fit_translucent_surface(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        if [
            self.translucent_surface.width(),
            self.translucent_surface.height(),
        ] != size
            && let Some(surface) =
                super::frame_targets::made(device, super::frame_targets::Kind::Pack, || {
                    surface_target(device, size)
                })
        {
            self.translucent_surface_view = surface.create_view(&Default::default());
            self.translucent_surface = surface;
        }
    }

    /// Sizes the albedo target to the world's size.
    pub fn fit_albedo(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        if [self.albedo.width(), self.albedo.height()] != size
            && let Some(albedo) =
                super::frame_targets::made(device, super::frame_targets::Kind::Pack, || {
                    albedo_target(device, size)
                })
        {
            self.albedo_view = albedo.create_view(&Default::default());
            self.albedo = albedo;
        }
    }

    /// Sizes the scene hand's mask and dedicated depth buffer; returns whether `hand_mask_view` changed.
    pub fn fit_hand_targets(&mut self, device: &wgpu::Device, size: [u32; 2]) -> bool {
        let mut changed = false;
        if [self.hand_mask.width(), self.hand_mask.height()] != size
            && let Some(mask) =
                super::frame_targets::made(device, super::frame_targets::Kind::Pack, || {
                    hand_mask_target(device, size)
                })
        {
            self.hand_mask_view = mask.create_view(&Default::default());
            self.hand_mask = mask;
            changed = true;
        }
        if [self.hand_depth.width(), self.hand_depth.height()] != size
            && let Some(depth) =
                super::frame_targets::made(device, super::frame_targets::Kind::Pack, || {
                    hand_depth_target(device, size)
                })
        {
            self.hand_depth_view = depth.create_view(&Default::default());
            self.hand_depth = depth;
        }
        changed
    }

    /// Binds `view` as this frame's `reflection` (`None`: the blank). The mirror is drawn
    /// before the stages read it.
    pub fn set_reflection(&mut self, device: &wgpu::Device, view: Option<&wgpu::TextureView>) {
        let view = view.unwrap_or(&self.blank);
        if *view != self.reflection {
            self.reflection = view.clone();
            self.regroup(device);
        }
    }

    /// The entity LabPBR maps the frame's group binds (`set_entity_maps`), if any.
    pub(in crate::gfx) fn entity_maps(&self) -> Option<&[wgpu::TextureView; 2]> {
        self.entity_maps.as_ref()
    }

    /// Group 3's layout entries (`layout`), which a material stage's own layouts start with.
    pub(in crate::gfx) fn entries(&self) -> &[wgpu::BindGroupLayoutEntry] {
        &self.entries
    }

    /// Binds the shared atlas's LabPBR paged maps `maps` (normals, specular) at bindings 82 and
    /// 83, for a pack that sets `[entity] entity_maps`, before any stage is built against the
    /// frame's layout. A missing map reads as a 1x1 texture of
    /// its default (`paged_maps.rs`: a map narrower than a page is its default).
    pub fn set_entity_maps(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        maps: [Option<&wgpu::Texture>; 2],
    ) {
        use wgpu::util::DeviceExt;
        let defaults = [crate::sprites::FLAT_NORMAL, crate::sprites::NO_SPECULAR];
        let views = [0, 1].map(|kind| match maps[kind] {
            Some(map) => map.create_view(&Default::default()),
            None => device
                .create_texture_with_data(
                    queue,
                    &wgpu::TextureDescriptor {
                        label: Some("Native shader pack entity LabPBR (none)"),
                        size: wgpu::Extent3d {
                            width: 1,
                            height: 1,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                        texture_binding_view_dimension: None,
                    },
                    wgpu::util::TextureDataOrder::LayerMajor,
                    &defaults[kind],
                )
                .create_view(&Default::default()),
        });
        let unfiltered = wgpu::TextureSampleType::Float { filterable: false };
        self.entries
            .extend(ENTITY_MAP_BINDINGS.map(|b| texture_entry(b, unfiltered)));
        self.layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Native shader pack frame"),
            entries: &self.entries,
        });
        self.entity_maps = Some(views);
        self.regroup(device);
    }

    fn regroup(&mut self, device: &wgpu::Device) {
        self.group = Self::group(
            device,
            &self.layout,
            &self.buffer,
            (&self.reflection, &self.reflection_sampler),
            &self.shadow_map,
            (&self.opaque_depth, &self.opaque_color),
            &self.textures,
            &self.block_light,
            &self.pbr,
            self.entity_maps.as_ref(),
            &[],
        );
    }

    /// Writes this frame's inputs, for a world of `size` drawn for `display`
    /// (`EffectiveOutput::display`).
    pub(crate) fn write(
        &mut self,
        queue: &wgpu::Queue,
        frame: &Frame,
        size: [u32; 2],
        display: super::output::DisplayValues,
    ) {
        let inputs = self.next_inputs(frame, size, display);
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&inputs));
    }

    /// This frame's inputs, moving the eased values and the frame count on.
    fn next_inputs(
        &mut self,
        frame: &Frame,
        size: [u32; 2],
        display: super::output::DisplayValues,
    ) -> FrameInputs {
        // Under `HORIZON_STILL` the world's ticks are the clock (`PackInputs::still_ticks`), and
        // eased values sit at their targets.
        // A scripted clock (`PackInputs::frame_timing`) comes first, and eased values
        // move by its delta.
        let now = std::time::Instant::now();
        let timing = frame.pack.frame_timing;
        // Seconds, frame index, and the seconds eased values move by when not the
        // measured ones.
        let (seconds, index, step) = match (timing, frame.pack.still_ticks) {
            (Some(t), _) => (t.elapsed, t.counter, Some(t.delta)),
            (None, Some(ticks)) => (
                (ticks as f32 / 20.0) % 3600.0,
                ticks as u32,
                Some(f32::INFINITY),
            ),
            (None, None) => (
                self.start.elapsed().as_secs_f32() % 3600.0,
                self.frames,
                None,
            ),
        };
        let since = step.unwrap_or_else(|| self.wetness.1.map_or(0.0, |t| (now - t).as_secs_f32()));
        self.wetness = (wetness(self.wetness.0, frame.pack.rain, since), Some(now));
        let shadow = self.shadow_camera.as_ref();
        let sky = (self.sun_path_rotation, self.moon_period);
        let mut inputs = frame_inputs(frame, size, self.lens, seconds, index, shadow, sky);
        if let Some(s) = shadow.filter(|_| self.shadow_keepable && frame.shadow_cache) {
            let moon = moon_angle(frame, self.moon_period);
            let light = super::pack_uniforms::native_light(frame, s, moon, true);
            inputs.light_direction = light.to_array();
            inputs.shadow_view_proj =
                super::pack_uniforms::shadow_culling_at(light, frame.camera, s).to_cols_array_2d();
        }
        inputs.wetness = self.wetness.0;
        self.shadow_view_proj = inputs.shadow_view_proj;
        inputs.full_lightmap = self.full_lightmap;
        inputs.selected_block_material = frame
            .pack
            .selected_block
            .and_then(|(_, layer)| layer)
            .and_then(|layer| self.sprite_materials.get(&layer).copied())
            .unwrap_or(0);
        inputs.jitter = self.jitter;
        inputs.has_float_atomics = u32::from(self.float_atomics);
        if let Some(distance) = self.ray_distance {
            (inputs.has_ray_tracing, inputs.ray_distance) = (1, distance);
        }
        inputs.sky_color = decoded(inputs.sky_color);
        inputs.fog_color = decoded(inputs.fog_color);
        if display.hdr {
            inputs.hdr = 1;
            inputs.headroom = display.headroom;
            inputs.paper_white = display.paper_white;
            inputs.peak = display.peak;
            inputs.black_level = display.black_level;
        }
        if !self.reflects {
            inputs.has_reflection = 0;
        }
        inputs.reflection_resolution =
            reflection_size(size, self.reflection_full, self.max_texture_dimension_2d)
                .map(|s| s as f32);
        let view_proj = (Mat4::from_cols_array_2d(&inputs.projection)
            * Mat4::from_cols_array_2d(&inputs.view))
        .to_cols_array_2d();
        inputs.previous_view_projection = view_proj;
        let (last, mut paused) = (self.last, false);
        // `write` skips title frames, so a gap means a pause or another world: the frame
        // before says nothing about this one, and the eased values start over. A gap is
        // measured against the recent frame time, so a slow renderer's frames still follow
        // each other. A scripted clock's frames follow each other however long one takes to
        // draw.
        let gap_limit = pause_gap(self.frame_gap);
        if let (Some((_, _, time, _)), None) = (last, timing) {
            self.frame_gap = eased_frame_gap(self.frame_gap, (now - time).as_secs_f32());
        }
        match carried(self.last, now, timing.is_some(), gap_limit) {
            Some((previous, camera, time, jitter)) => {
                inputs.previous_view_projection = previous;
                inputs.previous_jitter = jitter;
                inputs.camera_motion = (frame.camera - camera).as_vec3().to_array();
                inputs.delta_time = (now - time).as_secs_f32();
            }
            _ => {
                paused = last.is_some();
                self.eye = [f32::NAN; 4];
            }
        }
        self.last = Some((view_proj, frame.camera, now, inputs.jitter));
        if let Some(epochs) = &mut self.epochs {
            let moved = last.map_or(0.0, |l| frame.camera.distance(l.1));
            [inputs.view_epoch, inputs.world_epoch, inputs.reset_reasons] =
                epochs.advance(size, inputs.hdr == 1, paused, moved);
        }
        // The eye's light and medium eased by half-lives in seconds, from where they are at
        // first.
        let targets = [
            (inputs.eye_light[0], 2.0),
            (inputs.eye_light[1], 2.0),
            (f32::from(u8::from(inputs.eye_in == 1)), 0.25),
            (f32::from(u8::from(inputs.eye_in == 2)), 0.25),
        ];
        let dt = step.unwrap_or(inputs.delta_time);
        inputs.delta_time = match (timing, step) {
            (Some(t), _) => t.delta,
            (None, Some(_)) => 0.05,
            (None, None) => inputs.delta_time,
        };
        for (value, (target, half_life)) in self.eye.iter_mut().zip(targets) {
            *value = eased(*value, target, half_life, dt);
        }
        let [block, sky, water, lava] = self.eye;
        inputs.eye_light_smooth = [block, sky];
        inputs.in_water = water;
        inputs.in_lava = lava;
        self.frames = self.frames.wrapping_add(1);
        inputs
    }

    /// Forgets the frames before, as a freshly loaded pack: eased values start at their
    /// targets, wetness dry, the frame count at 0.
    pub(super) fn reset_history(&mut self) {
        if let Some(epochs) = &mut self.epochs {
            epochs.note(horizon_shader_api::kept::REASON_RESET);
        }
        self.last = None;
        self.frame_gap = 0.0;
        self.frames = 0;
        self.wetness = (0.0, None);
        self.start = std::time::Instant::now();
    }
}

/// A frame's view-projection, camera, time and `frame.jitter`, kept for the next one.
type LastFrame = ([[f32; 4]; 4], glam::DVec3, std::time::Instant, [f32; 2]);

/// `last` where it carries over into a frame drawn at `now`: always under a scripted clock,
/// else when it was drawn less than `gap_limit` seconds before (`pause_gap`). Without it the
/// frame's `previous_view_projection` is its own and `previous_jitter` zero, as after a reset.
fn carried(
    last: Option<LastFrame>,
    now: std::time::Instant,
    scripted: bool,
    gap_limit: f32,
) -> Option<LastFrame> {
    last.filter(|&(_, _, time, _)| scripted || (now - time).as_secs_f32() < gap_limit)
}

/// The option values of `constants` that `module` declares as overrides (wgpu refuses others).
pub fn present_constants<'a>(
    module: &naga::Module,
    constants: &'a [(String, f64)],
) -> Vec<(&'a str, f64)> {
    constants
        .iter()
        .filter(|(id, _)| {
            module
                .overrides
                .iter()
                .any(|(_, o)| o.name.as_ref() == Some(id))
        })
        .map(|(id, v)| (id.as_str(), *v))
        .collect()
}

/// A surface target of `size`, drawn and read: the solid terrain's, and the translucent's.
fn surface_target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Native shader pack surface"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: super::native_material::SURFACE_FORMAT,
        // Tests read the target back.
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | if cfg!(test) {
                wgpu::TextureUsages::COPY_SRC
            } else {
                wgpu::TextureUsages::empty()
            },
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// Format of `[entity] hand = "scene"`'s `hand_mask` texture (`1.0` on hand pixels, `0.0` elsewhere).
pub const HAND_MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// The scene hand's pixel mask (`[entity] hand = "scene"`).
fn hand_mask_target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Native shader pack hand mask"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HAND_MASK_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
    })
}

/// The scene hand's dedicated reversed-Z depth buffer (`[entity] hand = "scene"`).
fn hand_depth_target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Native shader pack hand depth"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        texture_binding_view_dimension: None,
        view_formats: &[],
    })
}

/// The solid terrain's albedo target of `size`, drawn and read (`[material] surface_albedo`).
fn albedo_target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Native shader pack albedo"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: super::native_material::ALBEDO_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
    })
}

/// Where the entity stage reads the shared atlas's LabPBR paged maps (`set_entity_maps`).
const ENTITY_MAP_BINDINGS: [u32; 2] = [
    horizon_shader_api::stages::ENTITY_NORMALS_BINDING,
    horizon_shader_api::stages::ENTITY_SPECULAR_BINDING,
];

fn texture_entry(binding: u32, sample_type: wgpu::TextureSampleType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// The blocks around the camera (`BLOCK_IDS_BINDING`, an `r32uint` 3D texture) and their corner
/// (`BLOCK_GRID_BINDING`), for every post, compute and `[[before_world]]` pass of a pack where one
/// reads them.
fn block_grid_entries() -> [wgpu::BindGroupLayoutEntry; 2] {
    use horizon_shader_api::stages::{BLOCK_GRID_BINDING, BLOCK_IDS_BINDING};
    [
        wgpu::BindGroupLayoutEntry {
            binding: BLOCK_IDS_BINDING,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Uint,
                view_dimension: wgpu::TextureViewDimension::D3,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: BLOCK_GRID_BINDING,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
    ]
}

/// Whether `binding` is one of `block_grid_entries`'.
pub(super) fn is_block_binding(binding: u32) -> bool {
    use horizon_shader_api::stages::{BLOCK_GRID_BINDING, BLOCK_IDS_BINDING};
    [BLOCK_IDS_BINDING, BLOCK_GRID_BINDING].contains(&binding)
}

/// Whether a pass of the post chain itself (a `[[post]]` entry, raster or compute) reads the
/// blocks: its layouts hold `block_grid_entries` only then, so a pack whose `[[before_world]]`
/// passes alone read them doesn't spend a texture slot of every post pass on the grid.
pub(super) fn post_reads_blocks(stages: &[CheckedStage]) -> bool {
    (stages.iter()).any(|s| s.kind != StageKind::BeforeWorld && s.reads_blocks())
}

impl NativePost {
    /// The group entries of `block_grid_entries`, where the pack reads the blocks.
    pub(super) fn block_group_entries(&self) -> Vec<wgpu::BindGroupEntry<'_>> {
        use horizon_shader_api::stages::{BLOCK_GRID_BINDING, BLOCK_IDS_BINDING};
        (self.blocks.iter())
            .flat_map(|(view, corner)| {
                [
                    wgpu::BindGroupEntry {
                        binding: BLOCK_IDS_BINDING,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: BLOCK_GRID_BINDING,
                        resource: corner.as_entire_binding(),
                    },
                ]
            })
            .collect()
    }
}

/// A LabPBR map's array, read by the material entries (`native_material.rs`).
fn pbr_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        // `[displacement]`'s grid moves its corners by the heights (gfx/displace.rs).
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    }
}

fn comparison_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

/// A post pass's pipeline from its checked `module`, with the option values `constants`, drawing
/// a target of `format`.
fn post_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    module: naga::Module,
    constants: &[(String, f64)],
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let present = present_constants(&module, constants);
    let present: Vec<(&str, f64)> = present.iter().map(|(id, v)| (*id, *v)).collect();
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(&super::dx12_compiler::module_label(label)),
        source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
    });
    let options = wgpu::PipelineCompilationOptions {
        constants: &present,
        ..Default::default()
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("horizon_vs_post"),
            compilation_options: options.clone(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("horizon_fs_post"),
            compilation_options: options,
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl NativePost {
    /// Pipelines for `stages` (`[[post]]`'s entries in order, then `[[before_world]]`'s; the kept
    /// store runs the compute ones) with the option values `constants`, the last onto `picture`,
    /// and `tonemap` (else Horizon's) onto a screen of `format`. Errors name the pass wgpu
    /// refused.
    #[cfg(test)]
    pub fn new(
        device: &wgpu::Device,
        stages: Vec<CheckedStage>,
        manifest: &horizon_shader_api::Manifest,
        constants: &[(String, f64)],
        format: wgpu::TextureFormat,
        frame: &NativeFrame,
        tonemap: Option<&CheckedStage>,
    ) -> Result<Self, String> {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        Self::new_cancellable(
            device, stages, manifest, constants, format, frame, tonemap, &cancel,
        )
        .map_err(|e| match e {
            super::native_pack::BuildError::Refused(reason) => reason,
            super::native_pack::BuildError::Cancelled => "cancelled".into(),
        })
    }

    pub(super) fn new_cancellable(
        device: &wgpu::Device,
        stages: Vec<CheckedStage>,
        manifest: &horizon_shader_api::Manifest,
        constants: &[(String, f64)],
        format: wgpu::TextureFormat,
        frame: &NativeFrame,
        tonemap: Option<&CheckedStage>,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Self, super::native_pack::BuildError> {
        use super::native_pack::BuildError;
        use std::sync::atomic::Ordering;
        let targets = manifest.post_targets();
        let plan = plan(&kept::outputs(manifest, &targets, constants));
        let float = wgpu::TextureSampleType::Float { filterable: true };
        let post_blocks = post_reads_blocks(&stages);
        let mut entries = vec![
            frame_entry(wgpu::ShaderStages::FRAGMENT),
            texture_entry(1, float),
            texture_entry(2, wgpu::TextureSampleType::Depth),
            texture_entry(3, float),
            sampler_entry(4),
            sampler_entry(5),
            texture_entry(6, wgpu::TextureSampleType::Depth),
            comparison_entry(7),
            texture_entry(9, wgpu::TextureSampleType::Depth),
            texture_entry(10, float),
            texture_entry(11, wgpu::TextureSampleType::Uint),
        ];
        if manifest.surface_albedo {
            entries.push(texture_entry(
                POST_ALBEDO_BINDING,
                wgpu::TextureSampleType::Uint,
            ));
        }
        if manifest.translucent_surface {
            entries.push(texture_entry(
                POST_TRANSLUCENT_SURFACE_BINDING,
                wgpu::TextureSampleType::Uint,
            ));
        }
        if manifest.post_opaque {
            entries.extend([
                texture_entry(POST_OPAQUE_DEPTH_BINDING, wgpu::TextureSampleType::Depth),
                texture_entry(POST_OPAQUE_COLOR_BINDING, float),
            ]);
        }
        if frame.block_grid.is_some() {
            entries.extend(block_grid_entries());
        }
        if manifest.entity_hand == horizon_shader_api::Hand::Scene {
            entries.push(texture_entry(POST_HAND_MASK_BINDING, float));
        }
        if manifest.motion.is_some() {
            entries.push(texture_entry(MOTION_BINDING, float));
        }
        entries.extend(pack_texture_entries(&frame.textures));
        entries
            .extend((0..targets.len() as u32).map(|j| {
                texture_entry(horizon_shader_api::stages::POST_TARGET_BINDING + j, float)
            }));
        let (stages, kept) =
            kept::chain_cancellable(device, manifest, stages, &entries, constants, cancel)?;
        // The `[[before_world]]` passes' layouts (in `kept`) take the grid from `entries`; the
        // post chain's only where one of its passes reads it.
        entries.retain(|e| post_blocks || !is_block_binding(e.binding));
        let layout = super::native_pack::checked(device, || {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Native shader pack post"),
                entries: &entries,
            })
        })?;
        let mut groups: [Option<&wgpu::BindGroupLayout>; GROUP as usize + 1] = Default::default();
        groups[GROUP as usize] = Some(&layout);
        let pipeline_layout = super::native_pack::checked(device, || {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Native shader pack post"),
                bind_group_layouts: &groups,
                ..Default::default()
            })
        })?;
        let mut passes = Vec::with_capacity(stages.len());
        for (i, stage) in stages.into_iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(BuildError::Cancelled);
            }
            let target = kept::target(&kept, plan[i].writes);
            let layout = kept::pass(&kept, Some(i)).map_or(&pipeline_layout, |p| &p.pipeline);
            let label = &stage.label;
            let pipeline = super::native_pack::checked(device, || {
                post_pipeline(device, label, layout, stage.module, constants, target)
            })
            .map_err(|e| BuildError::Refused(format!("{}: {e}", stage.file)))?;
            passes.push((stage.label, pipeline));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(BuildError::Cancelled);
        }
        let source = tonemap.map_or_else(
            || StageKind::Tonemap.prelude() + DEFAULT_TONEMAP,
            |s| s.source.clone(),
        ) + &tonemap_entries(tonemap.is_none());
        let file = tonemap.map_or("<tonemap>", |s| s.file.as_str());
        let module = naga::front::wgsl::parse_str(&source)
            .map_err(|e| BuildError::Refused(format!("{file}: {}", e.emit_to_string(&source))))?;
        let present = present_constants(&module, constants);
        let pipeline = super::native_pack::checked(device, || {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Tonemap"),
                source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module)),
            });
            let stages = (
                Some(&pipeline_layout),
                "horizon_vs_tonemap",
                "horizon_fs_tonemap",
            );
            fullscreen_pipeline(device, "Tonemap", &module, stages, format, &present)
        })
        .map_err(|e| BuildError::Refused(format!("{file}: {e}")))?;
        let display = Display {
            decoder: frame.decoder.clone(),
            label: tonemap.map(|s| s.label.clone()),
            tonemap: pipeline,
            scene: None,
            picture: None,
            pre: None,
        };
        let sampler = |label, filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            })
        };
        Ok(Self {
            passes,
            blocks: (frame.block_grid.as_ref()).map(|g| (g.view.clone(), g.corner.clone())),
            layout,
            entries,
            trace: None,
            traced: None,
            textures: frame.textures.clone(),
            frame: frame.buffer.clone(),
            opaque: manifest.post_opaque.then(|| frame.opaque_views()),
            hand_mask: (manifest.entity_hand == horizon_shader_api::Hand::Scene)
                .then(|| frame.hand_mask_view.clone()),
            reads_motion: manifest.motion.is_some(),
            motion: None,
            shadow: (
                frame.shadow_map.view.clone(),
                frame.shadow_map.sampler.clone(),
                frame.shadow_map.translucent_view.clone(),
                frame.shadow_map.color_view.clone(),
            ),
            linear: sampler("Native shader pack linear", wgpu::FilterMode::Linear),
            nearest: sampler("Native shader pack nearest", wgpu::FilterMode::Nearest),
            targets: None,
            blank: blank_target(device),
            groups: None,
            scales: targets.iter().map(|t| t.1).collect(),
            named: None,
            plan,
            kept,
            format,
            display,
            upscalable: tonemap_lets_taa_upscale(tonemap),
            engine_antialiasing: manifest.engine_antialiasing,
            taa: None,
        })
    }

    /// Whether the pack has `[motion]`, whose guide `set_motion` gives its passes.
    pub fn reads_motion(&self) -> bool {
        self.reads_motion
    }

    /// This frame's motion guide (`WorldPost::motion`); a new one remakes the bind groups.
    pub fn set_motion(&mut self, motion: Option<&wgpu::TextureView>) {
        if self.reads_motion && self.motion.as_ref() != motion {
            self.motion = motion.cloned();
            self.groups = None;
        }
    }

    /// Whether TAA resolves its chain's picture (`Capabilities::chain_resolve`).
    pub fn resolves_chain(&self) -> bool {
        self.engine_antialiasing && self.chain()
    }

    /// Whether TAA resolves this frame's picture, at `size`; before `run_chain`.
    pub(super) fn set_taa(&mut self, taa: Option<[u32; 2]>) {
        self.taa = taa.filter(|_| self.resolves_chain());
    }

    /// After a `run_chain` that TAA resolves (`set_taa`): what its last pass drew, and the
    /// picture TAA's resolve goes onto.
    pub(super) fn taa_source(&self) -> Option<(wgpu::TextureView, wgpu::TextureView)> {
        self.taa?;
        let (pre, picture) = (self.display.pre.as_ref()?, self.display.picture.as_ref()?);
        Some((pre.1.clone(), picture.1.clone()))
    }

    /// Whether the pack has a `[tonemap]` of its own, which replaces Horizon's tone curve.
    pub fn tonemaps(&self) -> bool {
        self.display.label.is_some()
    }

    /// Whether the pack has post passes, the last of which draws the picture; without them
    /// the tonemap reads the decoded world.
    pub fn chain(&self) -> bool {
        !self.passes.is_empty()
    }

    /// Whether its tonemap lets TAA upscale the world (`tonemap_lets_taa_upscale`).
    pub fn upscalable(&self) -> bool {
        self.upscalable
    }

    /// The passes' labels, in order, then the pack's tonemap's.
    pub fn labels(&self) -> Vec<&str> {
        let tonemap = self.display.label.as_deref();
        self.passes
            .iter()
            .map(|(l, _)| l.as_str())
            .chain(tonemap)
            .collect()
    }

    /// Forgets the pack's own targets (`[[post]] output`): made again, blank, on the next frame,
    /// as for a pack just made. Its pipelines stay.
    pub(super) fn reset_history(&mut self) {
        self.named = None;
        self.groups = None;
    }

    /// The world targets were resized. Drop post groups which still bind the old copies.
    pub(super) fn refresh_opaque(&mut self, frame: &NativeFrame) {
        if self.opaque.is_some() {
            self.opaque = Some(frame.opaque_views());
            self.groups = None;
        }
    }

    /// The scene hand's mask was resized. Drop post groups which still bind the old view.
    pub(super) fn refresh_hand_mask(&mut self, frame: &NativeFrame) {
        if self.hand_mask.is_some() {
            self.hand_mask = Some(frame.hand_mask_view.clone());
            self.groups = None;
        }
    }

    /// Makes what the chain draws into and its groups (`make`), where they are missing or of
    /// another size. Without the video memory for them, all of it is dropped and the chain draws
    /// nothing this frame: kept, a texture that found no room would leave its groups invalid, and
    /// a later frame binding them would panic. A later frame makes them again.
    fn prepare(
        &mut self,
        device: &wgpu::Device,
        world: (
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
        ),
        size: [u32; 2],
        display: [u32; 2],
        window: [u32; 2],
        scene: Option<&trace::Traced<'_>>,
    ) {
        let made = super::frame_targets::made(device, super::frame_targets::Kind::Pack, || {
            self.make(device, world, size, display, window, scene)
        });
        if made.is_none() {
            let d = &mut self.display;
            (d.scene, d.picture, d.pre) = (None, None, None);
            (self.named, self.targets, self.groups) = (None, None, None);
        }
    }

    fn make(
        &mut self,
        device: &wgpu::Device,
        world: (
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
        ),
        size: [u32; 2],
        display: [u32; 2],
        window: [u32; 2],
        scene: Option<&trace::Traced<'_>>,
    ) {
        let chain = !self.passes.is_empty();
        // Without a chain `scene_color` is what the output decodes: the world resolved.
        let scene_size = if chain { size } else { display };
        let d = &mut self.display;
        if d.scene.as_ref().is_none_or(|s| s.0 != scene_size) {
            d.scene = Some((
                scene_size,
                intermediate(device, "Shader API 0.2 scene_color", scene_size),
            ));
            self.groups = None;
        }
        // Where TAA resolves the picture, it is of TAA's size and the last pass draws `pre`.
        let picture_size = self.taa.unwrap_or(window);
        if chain && d.picture.as_ref().is_none_or(|p| p.0 != picture_size) {
            d.picture = Some((
                picture_size,
                intermediate(device, "Shader API 0.2 picture", picture_size),
            ));
            self.groups = None;
        }
        if self.taa.is_none() {
            d.pre = None;
        } else if d.pre.as_ref().is_none_or(|p| p.0 != size) {
            d.pre = Some((
                size,
                intermediate(device, "Shader API 0.2 picture to resolve", size),
            ));
        }
        if !self.scales.is_empty() && self.named.as_ref().is_none_or(|n| n.0 != size) {
            let views = self
                .scales
                .iter()
                .map(|&scale| {
                    let size = scaled(size, scale);
                    device
                        .create_texture(&wgpu::TextureDescriptor {
                            label: Some("Native shader pack target"),
                            size: wgpu::Extent3d {
                                width: size[0],
                                height: size[1],
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: INTERMEDIATE,
                            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                                | wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                            texture_binding_view_dimension: None,
                        })
                        .create_view(&Default::default())
                })
                .collect();
            self.named = Some((size, views));
            self.groups = None;
        }
        let slots = chain_targets(&self.plan);
        if slots > 0 && self.targets.as_ref().is_none_or(|t| t.0 != size) {
            let target = |label| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: size[0],
                            height: size[1],
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: INTERMEDIATE,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                        texture_binding_view_dimension: None,
                    })
                    .create_view(&Default::default())
            };
            let labels = ["Native shader pack A", "Native shader pack B"];
            let views = labels[..slots].iter().map(|&label| target(label)).collect();
            self.targets = Some((size, views));
            self.groups = None;
        }
        // The scene's TLAS and store are replaced as they grow: groups holding old ones go.
        let traced = self.trace.as_ref().zip(scene);
        let generation = traced.map(|(_, scene)| scene.generation);
        if self
            .groups
            .as_ref()
            .is_some_and(|((color, depth, surface, albedo, translucent), _)| {
                color == world.0
                    && depth == world.1
                    && surface == world.2
                    && albedo == world.3
                    && translucent == world.4
                    && self.traced == generation
            })
        {
            return;
        }
        let blank = self.blank.create_view(&Default::default());
        // The passes read the world decoded.
        let scene = &self.display.scene.as_ref().expect("made above").1;
        let group = |previous: &wgpu::TextureView, pass: Option<usize>, parity| {
            let writes = pass.and_then(|i| self.plan.get(i)).map(|p| p.writes);
            let mut entries = vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.frame.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(scene),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(world.1),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(previous),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.linear),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&self.nearest),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(&self.shadow.0),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::Sampler(&self.shadow.1),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: wgpu::BindingResource::TextureView(&self.shadow.2),
                },
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: wgpu::BindingResource::TextureView(world.2),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: wgpu::BindingResource::TextureView(&self.shadow.3),
                },
            ];
            if self
                .entries
                .iter()
                .any(|e| e.binding == POST_ALBEDO_BINDING)
            {
                entries.push(wgpu::BindGroupEntry {
                    binding: POST_ALBEDO_BINDING,
                    resource: wgpu::BindingResource::TextureView(world.3),
                });
            }
            if self
                .entries
                .iter()
                .any(|e| e.binding == POST_TRANSLUCENT_SURFACE_BINDING)
            {
                entries.push(wgpu::BindGroupEntry {
                    binding: POST_TRANSLUCENT_SURFACE_BINDING,
                    resource: wgpu::BindingResource::TextureView(world.4),
                });
            }
            if let Some((depth, color)) = &self.opaque {
                entries.extend([
                    wgpu::BindGroupEntry {
                        binding: POST_OPAQUE_DEPTH_BINDING,
                        resource: wgpu::BindingResource::TextureView(depth),
                    },
                    wgpu::BindGroupEntry {
                        binding: POST_OPAQUE_COLOR_BINDING,
                        resource: wgpu::BindingResource::TextureView(color),
                    },
                ]);
            }
            // The grid where this pass's layout holds it (`post_reads_blocks`).
            let base = kept::pass(&self.kept, pass).map_or(&self.entries, |p| &p.entries);
            if base.iter().any(|e| is_block_binding(e.binding)) {
                entries.extend(self.block_group_entries());
            }
            if let Some(hand_mask) = &self.hand_mask {
                entries.push(wgpu::BindGroupEntry {
                    binding: POST_HAND_MASK_BINDING,
                    resource: wgpu::BindingResource::TextureView(hand_mask),
                });
            }
            if self.reads_motion {
                entries.push(wgpu::BindGroupEntry {
                    binding: MOTION_BINDING,
                    resource: wgpu::BindingResource::TextureView(
                        self.motion.as_ref().unwrap_or(&blank),
                    ),
                });
            }
            entries.extend(pack_texture_group_entries(&self.textures));
            // The pack's targets, a blank one in place of the one this pass writes.
            if let Some((_, views)) = &self.named {
                entries.extend(views.iter().enumerate().map(|(j, view)| {
                    let view = if writes == Some(Writes::Target(j)) {
                        &blank
                    } else {
                        view
                    };
                    wgpu::BindGroupEntry {
                        binding: horizon_shader_api::stages::POST_TARGET_BINDING + j as u32,
                        resource: wgpu::BindingResource::TextureView(view),
                    }
                }));
            }
            // The passes built against the scene read it too; the tonemap has no `trace`.
            entries.extend(kept::entries(&self.kept, pass, parity));
            let with_scene = traced.and_then(|(t, scene)| {
                let pass = pass?;
                Some((t.layout(pass)?, t, scene, pass))
            });
            let layout = match with_scene {
                Some((layout, trace, scene, pass)) => {
                    entries.extend(trace.entries(pass, scene));
                    layout
                }
                None => kept::pass(&self.kept, pass).map_or(&self.layout, |p| &p.layout),
            };
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Native shader pack post"),
                layout,
                entries: &entries,
            })
        };
        // One set a parity of the kept textures' versions.
        let mut groups = Vec::new();
        for parity in 0..1 + usize::from(self.kept.is_some()) {
            groups.extend(kept::order(&self.kept, self.passes.len()).map(|(i, at)| {
                // The chain's picture so far: the world's before its first pass.
                let previous = match (&self.targets, self.plan[at].reads) {
                    (Some((_, t)), Some(slot)) => &t[slot],
                    _ => scene,
                };
                group(previous, Some(i), parity)
            }));
            // The tonemap's, last: the chain's picture, else the decoded world.
            let picture = self.display.picture.as_ref().map_or(scene, |p| &p.1);
            groups.push(group(picture, None, parity));
        }
        self.groups = Some((
            (
                world.0.clone(),
                world.1.clone(),
                world.2.clone(),
                world.3.clone(),
                world.4.clone(),
            ),
            groups,
        ));
        self.traced = generation;
    }

    /// The whole post stage in one call: `run_chain`, then `run_display` onto `screen`, of the
    /// window's size.
    #[cfg(test)]
    pub(super) fn run(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        world: (
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
        ),
        screen: &wgpu::TextureView,
        size: [u32; 2],
        mut timing: Option<&mut super::pack_timing::PassTiming>,
        scene: Option<&trace::Traced<'_>>,
    ) {
        let window = [screen.texture().width(), screen.texture().height()];
        let timed = timing.as_deref_mut();
        self.run_chain(device, encoder, world, size, size, window, timed, scene);
        self.run_display(device, encoder, screen, None, timing);
    }

    /// Runs the passes over the world target `world` (colour, depth) of `size`, the last onto
    /// the picture of the `window`'s size, timed by `timing` when it times this frame. With
    /// `scene`, the terrain's scene and the camera (`trace` said this frame's `frame` has it),
    /// the passes built against it draw. Without passes the world, or the world resolved at
    /// `display` (`WorldPost::display`), is decoded in `run_display`.
    pub(super) fn run_chain(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        world: (
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
            &wgpu::TextureView,
        ),
        size: [u32; 2],
        display: [u32; 2],
        window: [u32; 2],
        mut timing: Option<&mut super::pack_timing::PassTiming>,
        scene: Option<&trace::Traced<'_>>,
    ) {
        self.begin_kept(device, encoder, size);
        self.prepare(device, world, size, display, window, scene);
        if let Some(t) = timing.as_deref_mut() {
            t.mark(device, encoder, (world.0, self.format));
        }
        if self.passes.is_empty() {
            return;
        }
        let Some((_, groups)) = &self.groups else {
            return;
        };
        let groups = kept::current(&self.kept, groups);
        let d = &self.display;
        let (Some((_, scene)), Some((_, passes))) = (&d.scene, groups.split_last()) else {
            return;
        };
        d.decoder.run(device, encoder, world.0, scene);
        for (i, ((label, pipeline), group)) in self.passes.iter().zip(passes).enumerate() {
            let computes = self.trace.as_ref().filter(|_| self.traced.is_some());
            let traced = computes.map(|t| t.computes.as_slice());
            let timed = timing.as_deref_mut();
            kept::dispatch(&self.kept, encoder, (passes, traced), i, size, timed);
            let pre = d.pre.as_ref().filter(|_| self.taa.is_some());
            let view = match (self.plan[i].writes, &self.targets, &self.named, &d.picture) {
                (Writes::Chain(slot), Some((_, t)), _, _) => &t[slot],
                (Writes::Target(j), _, Some((_, n)), _) => &n[j],
                (Writes::Kept(r), ..) => kept::output(&self.kept, r),
                (Writes::Picture, _, _, Some((_, picture))) => pre.map_or(picture, |p| &p.1),
                _ => unreachable!("`prepare` makes each pass's target"),
            };
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &attachments,
                timestamp_writes: timing.as_deref_mut().and_then(|t| t.writes(label)),
                ..Default::default()
            });
            pass.set_pipeline(match (&self.trace, self.traced) {
                (Some(trace), Some(_)) => &trace.pipelines[i],
                _ => pipeline,
            });
            pass.set_bind_group(GROUP, group, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    /// The tonemap onto `screen`, after `run_chain` in the same frame, which set this frame's
    /// version of the kept resources. Without passes it decodes the world first, or
    /// `resolved`, the world anti-aliased at `run_chain`'s `display`, in its place.
    pub(super) fn run_display(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        screen: &wgpu::TextureView,
        resolved: Option<&wgpu::TextureView>,
        timing: Option<&mut super::pack_timing::PassTiming>,
    ) {
        let Some(((world, _, _, _, _), groups)) = &self.groups else {
            return;
        };
        let groups = kept::current(&self.kept, groups);
        let d = &self.display;
        let (Some((_, scene)), Some((group, _))) = (&d.scene, groups.split_last()) else {
            return;
        };
        if self.passes.is_empty() {
            d.decoder
                .run(device, encoder, resolved.unwrap_or(world), scene);
        }
        let label = d.label.as_deref().unwrap_or("Tonemap");
        fullscreen_pass(encoder, label, screen, &d.tonemap, (GROUP, group), timing);
    }
}

/// A black 1×1 of the pack's targets' format (`NativePost::blank`).
fn blank_target(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Native shader pack blank"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: INTERMEDIATE,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// Vanilla's gamma colour `c` in linear light (the API's decode; negatives and NaN made 0).
fn decoded(c: [f32; 3]) -> [f32; 3] {
    c.map(|v| if v > 0.0 { v.powf(2.2) } else { 0.0 })
}

/// `wetness` after `dt` seconds of `rain`: halfway there in 30 seconds while it rains
/// harder, in 10 while it dries (the half-lives of the `shaders/` format's `wetness`).
fn wetness(wetness: f32, rain: f32, dt: f32) -> f32 {
    let half_life = if rain > wetness { 30.0 } else { 10.0 };
    rain + (wetness - rain) * 0.5f32.powf(dt / half_life)
}

/// The frame as packs read it (docs/api/shaders-reference-0.2.md), from the renderer's `Frame`,
/// for a world of `size` drawn through `lens` (`FrameStart::projection`). The lens is the
/// renderer's own, not one made again from `size`: the world's size is the window's scaled
/// and rounded, so its aspect can differ from the window's, which the world is drawn with.
/// `tilt` is the pack's `[sky] sun_path_rotation` in degrees, `moon_period` its `[sky]
/// moon_period` in days.
pub fn frame_inputs(
    frame: &Frame,
    size: [u32; 2],
    lens: Mat4,
    seconds: f32,
    index: u32,
    shadow: Option<&horizon_shaders::Shadow>,
    (tilt, moon_period): (f32, Option<f32>),
) -> FrameInputs {
    let moon = moon_angle(frame, moon_period);
    let block = frame.camera.floor();
    let view = crate::camera::view_matrix(frame.yaw, frame.pitch);
    let projection = lens * frame.bob * frame.spin;
    // A celestial body's direction at `angle` degrees (SkyRenderer: Y -90°, then X by the
    // angle, of straight up): overhead at 0, rising in the east (+x); then the path's tilt.
    let turn = super::pack_uniforms::tilt_matrix(tilt);
    let body = |angle: f32| {
        let a = angle.to_radians();
        turn.transform_vector3(Vec3::new(-a.sin(), a.cos(), 0.0))
    };
    let fog_color = match &frame.fog {
        Some(f) => [f.color[0], f.color[1], f.color[2]],
        None => frame.sky.fog_color,
    };
    // The two terms terrain.wgsl's `apply_fog` takes the larger of, as the renderer has them.
    let (_, fog) = super::fog_uniform(frame);
    let pack = &frame.pack;
    let level = |l: i32| l as f32 / 15.0;
    let m = |m: Mat4| m.to_cols_array_2d();
    FrameInputs {
        view: m(view),
        projection: m(projection),
        view_inverse: m(view.inverse()),
        projection_inverse: m(projection.inverse()),
        camera_position: frame.camera.as_vec3().to_array(),
        time: seconds,
        sun_direction: body(frame.sky.sun_angle).to_array(),
        day_time: pack.day_time.rem_euclid(24000) as f32 / 24000.0,
        moon_direction: body(moon).to_array(),
        game_time: frame.shader_game_time,
        sky_color: frame.sky.sky_color,
        rain: pack.rain,
        fog_color,
        thunder: pack.thunder,
        resolution: [size[0] as f32, size[1] as f32],
        eye_light: [level(pack.eye_light[0]), level(pack.eye_light[1])],
        fog_gap: [0.0; 2],
        render_distance: frame.distance,
        far: frame.depth_far,
        night_vision: frame.night_vision,
        blindness: pack.blindness,
        darkness: frame.darkness.1.clamp(0.0, 1.0),
        brightness: pack.brightness,
        eye_in: pack.eye_in as u32,
        // Where the camera is, not which sky or lighting draws: a mod's dimension is 2, and the
        // End is 1 with Horizon's sky off.
        dimension: pack.dimension,
        frame_index: index,
        hide_gui: u32::from(pack.hide_gui),
        precipitation: pack.biome_precipitation.clamp(0, 2) as u32,
        temperature: pack.temperature,
        downfall: pack.rainfall,
        wetness: pack.rain,
        // Filled by `NativeFrame::write`, which remembers the frames before.
        previous_view_projection: m(Mat4::IDENTITY),
        camera_motion: [0.0; 3],
        delta_time: 0.0,
        eye_light_smooth: [level(pack.eye_light[0]), level(pack.eye_light[1])],
        in_water: f32::from(u8::from(pack.eye_in as u32 == 1)),
        in_lava: f32::from(u8::from(pack.eye_in as u32 == 2)),
        water_plane: frame.water_plane.unwrap_or(0.0),
        has_reflection: u32::from(frame.water_plane.is_some()),
        reflection_resolution: reflection_size(size, false, MIRROR_MAX).map(|s| s as f32),
        mods: pack.mod_params,
        light_direction: match shadow {
            Some(s) => super::pack_uniforms::moon_light(frame, s, moon),
            None => body(super::pack_uniforms::light_angle(frame, moon)),
        }
        .to_array(),
        has_shadow: u32::from(shadow.is_some()),
        shadow_view_proj: m(shadow.map_or(Mat4::IDENTITY, |s| {
            let light = super::pack_uniforms::moon_light(frame, s, moon);
            super::pack_uniforms::shadow_culling_at(light, frame.camera, s)
        })),
        shadow_distance: shadow.map_or(0.0, |s| s.distance),
        shadow_distortion: shadow.map_or(0.0, |s| {
            super::native_shadow::distortion(s.distance, s.resolution)
        }),
        shadow_resolution: shadow.map_or(0.0, |s| s.resolution as f32),
        shadow_center_texel: shadow.map_or(0.0, |s| {
            let k = super::native_shadow::distortion(s.distance, s.resolution);
            2.0 * s.distance / s.resolution.max(1) as f32 * (1.0 - k)
        }),
        // The display: SDR's values, which `NativeFrame::write` replaces on an HDR display.
        hdr: 0,
        headroom: 1.0,
        paper_white: 80.0,
        peak: 80.0,
        black_level: 0.0,
        // No pack is served another space yet (`[frame] primaries`).
        primaries: Primaries::Bt709 as u32,
        // `NativeFrame::write` sets them while the pack traces the scene.
        has_ray_tracing: 0,
        ray_distance: 0.0,
        luminance: Primaries::Bt709.luminance(),
        // Kept resources' epochs: no pack with `[[resource]]` runs yet.
        view_epoch: 0,
        world_epoch: 0,
        reset_reasons: 0,
        fog_environment: [fog[0], fog[1]],
        fog_render: [fog[2], fog[3]],
        moon_phase: frame.sky.moon_phase,
        day_count: day_count(pack.day_time),
        // `NativeFrame::write` sets it from the renderer's lightmap.
        full_lightmap: [0.0; 3],
        darkness_factor: frame.darkness.0.clamp(0.0, 1.0),
        // `NativeFrame::next_inputs` sets them from the world's jitter.
        jitter: [0.0; 2],
        previous_jitter: [0.0; 2],
        camera_block: block.as_ivec3().to_array(),
        has_skylight: u32::from(pack.has_skylight),
        camera_fraction: (frame.camera - block).as_vec3().to_array(),
        has_ceiling: u32::from(pack.has_ceiling),
        min_y: pack.min_y,
        world_height: pack.height,
        logical_height: pack.logical_height,
        world_padding: [0; 1],
        end_flash_direction: if pack.end_flash > 0.0 {
            pack.end_flash_direction.normalize_or_zero().to_array()
        } else {
            [0.0; 3]
        },
        end_flash: pack.end_flash,
        lightning: frame
            .lightning
            .bolts
            .iter()
            .map(|bolt| glam::DVec3::from_array(bolt.at) - frame.camera)
            .map(|offset| (offset.length_squared(), offset))
            .min_by(|(a, _), (b, _)| a.total_cmp(b))
            .map_or([0.0; 4], |(_, offset)| {
                offset.as_vec3().extend(1.0).to_array()
            }),
        dynamic_lights: {
            let mut lights = [[0.0; 4]; crate::dynamic_light::MAX];
            for (to, from) in lights.iter_mut().zip(frame.dynamic_lights) {
                *to = *from;
            }
            lights
        },
        dynamic_light_count: frame.dynamic_lights.len().min(crate::dynamic_light::MAX) as u32,
        dynamic_lights_padding: [0; 3],
        boss_battle: boss_battle(pack.boss_battle),
        boss_battle_padding: [0; 3],
        health: if pack.status.survival {
            if pack.status.max_health > 0.0 {
                (pack.status.health / pack.status.max_health).clamp(0.0, 1.0)
            } else {
                0.0
            }
        } else {
            -1.0
        },
        max_health: if pack.status.survival {
            pack.status.max_health
        } else {
            -1.0
        },
        food: if pack.status.survival {
            (pack.status.food / super::pack_uniforms::MAX_HUNGER).clamp(0.0, 1.0)
        } else {
            -1.0
        },
        air: if pack.status.survival {
            (pack.status.air / super::pack_uniforms::MAX_AIR).clamp(0.0, 1.0)
        } else {
            -1.0
        },
        armor: if pack.status.survival {
            (pack.status.armor / super::pack_uniforms::MAX_ARMOR).clamp(0.0, 1.0)
        } else {
            -1.0
        },
        mood: pack.mood,
        is_hurt: u32::from(pack.status.hurt),
        is_burning: u32::from(pack.status.burning),
        is_sneaking: u32::from(pack.status.sneaking),
        is_sprinting: u32::from(pack.status.sprinting),
        is_swimming: u32::from(pack.status.swimming),
        is_gliding: u32::from(pack.elytra_flying),
        is_spectator: u32::from(pack.status.spectator),
        // Spectators count as invisible.
        is_invisible: u32::from(pack.status.invisible || pack.status.spectator),
        is_riding: u32::from(pack.status.riding),
        is_on_ground: u32::from(pack.on_ground),
        right_handed: u32::from(pack.right_handed),
        first_person: u32::from(frame.first_person),
        player_padding: [0; 2],
        held_item: pack.held_item,
        held_item_padding: [0; 2],
        selected_block: pack.selected_block.map_or([0.0; 4], |(position, _)| {
            (glam::IVec3::from_array(position).as_dvec3() - frame.camera)
                .as_vec3()
                .extend(1.0)
                .to_array()
        }),
        selected_block_material: 0,
        selected_block_padding: [0; 3],
        biome_key: pack.biome_key,
        has_float_atomics: 0,
        float_atomics_padding: [0; 2],
    }
}

/// Maps Iris's `bossBattle` code (`0` none, `1` custom, `2` dragon, `3` wither, `4` raid)
/// to Shader API 0.2's `frame.boss_battle` (`0` none, `1` dragon, `2` wither, `3` raid, `4` other).
fn boss_battle(iris_kind: i32) -> u32 {
    match iris_kind {
        0 => 0,
        2 => 1,
        3 => 2,
        4 => 3,
        _ => 4,
    }
}

/// Whole days since the world began, for `frame.day_count`: 0 before day time 0, and held at
/// `u32::MAX` past it, since the uniform is a `u32` and a world's day time is an `i64`.
fn day_count(day_time: i64) -> u32 {
    day_time.div_euclid(24000).clamp(0, i64::from(u32::MAX)) as u32
}

/// The moon's sky angle in degrees: Minecraft's, opposite the sun, or with a `[sky]
/// moon_period` of `days` one that falls a whole turn behind the sun every `days` days, full at
/// noon of day 0 and new (on the sun) at noon of day `days / 2`.
fn moon_angle(frame: &Frame, moon_period: Option<f32>) -> f32 {
    moon_period.map_or(frame.sky.moon_angle, |days| {
        let turns = (frame.pack.day_time - 6000) as f64 / 24000.0 / f64::from(days);
        frame.sky.sun_angle + 180.0 - 360.0 * turns.rem_euclid(1.0) as f32
    })
}

/// `frame.full_lightmap` from `lightmap`, the renderer's lightmap as it uploads it
/// (`Renderer::lightmap_pixels`: RGBA rows of sky level by block level, in vanilla's gamma):
/// its texel at block and sky light 15, which terrain.wgsl's `sample_lightmap(15.0, 15.0)` reads,
/// decoded as the stages' `lightmap` is.
pub(super) fn full_lightmap(lightmap: &[u8; 16 * 16 * 4]) -> [f32; 3] {
    let at = (15 * 16 + 15) * 4;
    decoded([0, 1, 2].map(|i| f32::from(lightmap[at + i]) / 255.0))
}

/// A pack texture's view and sampler, and whether the view is 2D or 3D (`[[textures]] depth`).
pub type PackTextureGpu = (wgpu::TextureView, wgpu::Sampler, wgpu::TextureViewDimension);

/// The pack's `[[textures]]`, with samplers as the manifest says: a PNG (`check::Image`)
/// uploaded, one with `depth` slices as a 3D texture, its PNG's rows being slice after slice, as
/// a 3D texture's data runs; an entry with `sprites` copied from the block sprite arrays
/// (`sprite_texture`).
pub fn pack_textures(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    report: &horizon_shader_api::Report,
    terrain: &super::native_material::TerrainShape<'_>,
) -> Vec<PackTextureGpu> {
    use horizon_shader_api::TextureSource;
    let mut sprites = terrain.sprite_textures.iter();
    report
        .textures
        .iter()
        .map(|(t, image)| {
            let (texture, view) = match (&t.source, image) {
                (TextureSource::File { depth, .. }, Some(image)) => {
                    let (dimension, view) = if *depth > 1 {
                        (wgpu::TextureDimension::D3, wgpu::TextureViewDimension::D3)
                    } else {
                        (wgpu::TextureDimension::D2, wgpu::TextureViewDimension::D2)
                    };
                    let texture = wgpu::util::DeviceExt::create_texture_with_data(
                        device,
                        queue,
                        &wgpu::TextureDescriptor {
                            label: Some(&t.id),
                            size: wgpu::Extent3d {
                                width: image.width,
                                height: image.height / depth,
                                depth_or_array_layers: *depth,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                            texture_binding_view_dimension: None,
                        },
                        wgpu::util::TextureDataOrder::LayerMajor,
                        &image.rgba,
                    );
                    (texture, view)
                }
                (TextureSource::Sprites(names), None) => {
                    let layers = sprites.next().map_or(&[][..], Vec::as_slice);
                    let texture = sprite_texture(
                        device,
                        queue,
                        terrain,
                        (&report.manifest.id, t),
                        (names, layers),
                    );
                    (texture, wgpu::TextureViewDimension::D2Array)
                }
                _ => unreachable!("`check` decodes the PNG of a `file` entry and of it alone"),
            };
            let (filter, mipmap_filter) = if t.linear {
                (wgpu::FilterMode::Linear, wgpu::MipmapFilterMode::Linear)
            } else {
                (wgpu::FilterMode::Nearest, wgpu::MipmapFilterMode::Nearest)
            };
            let address = if t.repeat {
                wgpu::AddressMode::Repeat
            } else {
                wgpu::AddressMode::ClampToEdge
            };
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(&t.id),
                address_mode_u: address,
                address_mode_v: address,
                address_mode_w: address,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter,
                ..Default::default()
            });
            let view_descriptor = wgpu::TextureViewDescriptor {
                dimension: Some(view),
                ..Default::default()
            };
            (texture.create_view(&view_descriptor), sampler, view)
        })
        .collect()
}

/// The texture of a `[[textures]] sprites` entry `(pack, entry)`: layer i is a copy of the block
/// sprite at layer `layers[i]` of the game's sprite arrays (`TerrainShape::sprite_views`: array
/// `layer / split`, layer `layer % split` in it), every mip level the sprite texture holds
/// whatever the Mipmap Levels option samples, at the size it stores them. A name with no layer
/// (`None`, one `names` has more of than `layers`, or one in an array the renderer doesn't hold)
/// stays transparent black, as a new texture is, with a warning. An animated sprite is the frame
/// its layer shows when the copy runs.
fn sprite_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    terrain: &super::native_material::TerrainShape<'_>,
    (pack, entry): (&str, &horizon_shader_api::PackTexture),
    (names, layers): (&[String], &[Option<u32>]),
) -> wgpu::Texture {
    let views = terrain.sprite_views;
    // Every array has one edge and one number of levels; the unused ones are a 1x1 stand-in.
    let (edge, levels) = views.first().map_or((1, 1), |v| {
        (v.texture().width(), v.texture().mip_level_count())
    });
    let split = terrain.sprites[1] as u32;
    let gl = device.adapter_info().backend == wgpu::Backend::Gl;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(&entry.id),
        size: wgpu::Extent3d {
            width: edge,
            height: edge,
            depth_or_array_layers: super::array_layers(names.len() as u32, gl),
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("Native shader pack sprite texture"),
    });
    for (i, name) in names.iter().enumerate() {
        let source = layers
            .get(i)
            .copied()
            .flatten()
            .and_then(|layer| {
                Some((
                    views.get((layer / split.max(1)) as usize)?,
                    layer % split.max(1),
                ))
            })
            .map(|(view, z)| (view.texture(), z))
            .filter(|(array, z)| {
                array.width() == edge
                    && array.mip_level_count() == levels
                    && *z < array.depth_or_array_layers()
            });
        let Some((array, z)) = source else {
            log::warn!(
                "shader pack {pack}: [[textures]] {:?}: no block sprite {name:?}; its layer {i} \
                 is transparent black",
                entry.id
            );
            continue;
        };
        for level in 0..levels {
            let side = (edge >> level).max(1);
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: array,
                    mip_level: level,
                    origin: wgpu::Origin3d { x: 0, y: 0, z },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: level,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: i as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
            );
        }
    }
    queue.submit([encoder.finish()]);
    texture
}

/// Layout entries of the pack's textures and their samplers.
pub(super) fn pack_texture_entries(textures: &[PackTextureGpu]) -> Vec<wgpu::BindGroupLayoutEntry> {
    use horizon_shader_api::stages::{TEXTURE_BINDING, TEXTURE_SAMPLER_BINDING};
    (textures.iter().zip(0u32..))
        .flat_map(|(&(_, _, view_dimension), i)| {
            [
                wgpu::BindGroupLayoutEntry {
                    binding: TEXTURE_BINDING + i,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: TEXTURE_SAMPLER_BINDING + i,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ]
        })
        .collect()
}

/// Group entries of the pack's textures, as `pack_texture_entries` lays them out.
pub(super) fn pack_texture_group_entries(
    textures: &[PackTextureGpu],
) -> Vec<wgpu::BindGroupEntry<'_>> {
    use horizon_shader_api::stages::{TEXTURE_BINDING, TEXTURE_SAMPLER_BINDING};
    textures
        .iter()
        .enumerate()
        .flat_map(|(i, (view, sampler, _))| {
            [
                wgpu::BindGroupEntry {
                    binding: TEXTURE_BINDING + i as u32,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: TEXTURE_SAMPLER_BINDING + i as u32,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ]
        })
        .collect()
}

#[cfg(test)]
mod tests;
