//! Horizon's graphics settings screen: every video setting, vanilla's and
//! Horizon's, on one list of pages (General, Quality, Performance, Shaders,
//! Advanced, HDR), on the settings shell (`settings_shell`), which draws it, with
//! a page list, a search field and a description of the hovered setting with its
//! cost. Which settings it shows, in what pages, with what description and cost,
//! and what they do live here.
use crate::{
    gfx::EffectiveOutput,
    graphics::{
        EntityCullingMode, FarDetail, FrameGeneration, GpuCullingMode, GraphicsApi, HdrLook,
        HdrMode, HdrSetup as Setup, LOD_DISK_CACHE_STEPS, LeafCullingMode, Overlay, Pacing,
        ParallelTickMode, ParticleCullingMode, PresentMode, Preset, RayTracingMode,
        SIMPLE_DECORATION_STEPS, SIMPLE_DISTANT_MOBS_STEPS, SIMPLE_DISTANT_STEPS,
        TerrainPipelineMode, Upscaling, lod_disk_cache_label,
    },
    graphics_style::Cost,
    lang,
    options_ui::{Event, Page as OptionsPage},
    settings::{Opt, Settings},
    settings_shell::{self as shell, Group, Output, Row, Screen, Segments, Sheet, Value},
    text::Text,
};

mod benchmark;
pub use benchmark::{
    BenchmarkAction, BenchmarkChange, BenchmarkLimit, BenchmarkOutcome, BenchmarkPreset,
    BenchmarkPresetView, BenchmarkReason, BenchmarkResult, BenchmarkRow, BenchmarkView,
};

/// The language key of the screen's name.
const TITLE: &str = "Graphics";

/// The language key of the Performance page's warning while the OS's energy saver is on: the
/// system's own switch, which these settings don't set. The page says that and nothing more;
/// whether and how much it costs frames is the system's business, not this screen's.
const OS_ENERGY_SAVER: &str = "horizon.graphics.os_energy_saver";

/// The language key of the page's warning while the OS holds the CPU below full speed for heat:
/// that one does slow the game, and the page says so in the warning colour above its description.
const OS_THERMAL_LIMIT: &str = "horizon.graphics.os_thermal_limit";

/// What the OS reports about this machine right now, as the key of the warning the Performance page
/// shows, or `None` while it reports nothing (`horizon_system::power`). The thermal limit wins when
/// both are on: it is the one that costs frames.
fn os_limit() -> Option<&'static str> {
    let sample = horizon_system::power::sample();
    if !sample.limited() {
        return None;
    }
    Some(if sample.thermal.limited() {
        OS_THERMAL_LIMIT
    } else {
        OS_ENERGY_SAVER
    })
}

/// The screen's pages, in its order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Display,
    Quality,
    Performance,
    /// Shader packs, either kind (`shader_pack_list`), and what they cost.
    Shaders,
    Advanced,
    /// HDR output's own settings.
    Hdr,
    Benchmark,
}
impl Page {
    pub const ALL: [Page; 8] = [
        Page::General,
        Page::Display,
        Page::Quality,
        Page::Performance,
        Page::Shaders,
        Page::Advanced,
        Page::Hdr,
        Page::Benchmark,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Page::General => "General",
            Page::Display => "Display",
            Page::Quality => "Quality",
            Page::Performance => "Performance",
            Page::Shaders => "Shaders",
            Page::Advanced => "Advanced",
            Page::Hdr => "HDR",
            Page::Benchmark => benchmark::NAME,
        }
    }
    /// What the page holds, in the strip while no setting is pointed at.
    pub fn about(self) -> &'static str {
        match self {
            Page::General => "The preset, how far you see, the window and the frame rate.",
            Page::Display => "Frame timing, the resolution and the HUD.",
            Page::Quality => "The sky, lighting, plants, water, textures and effects.",
            Page::Performance => "Power use, distant terrain, chunk loading and culling.",
            Page::Shaders => "Shader packs, Horizon's and shaders/ folder ones, and their options.",
            Page::Advanced => "The graphics API, how terrain is drawn and block entity caches.",
            Page::Hdr => "Brighter-than-white output on an HDR display.",
            Page::Benchmark => benchmark::ABOUT,
        }
    }
}

/// Horizon's own settings (`graphics::Graphics`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum H {
    Preset,
    /// Vanilla's Fullscreen and Exclusive Fullscreen as one choice ([`Window`]).
    Window,
    LodDistance,
    FarDetail,
    LodDiskCache,
    CaveCulling,
    GpuCulling,
    EntityCulling,
    EntityCullingPrecheck,
    ParticleCulling,
    LeafCulling,
    OpaqueIce,
    GreedyMeshing,
    CacheShulkerBoxes,
    CacheSigns,
    CacheDecoratedPots,
    CacheBells,
    CacheChests,
    CacheBanners,
    CacheCopperGolemStatues,
    ChunkUpdates,
    UploadBudget,
    Sky,
    Fog,
    Weather,
    AnimatedTextures,
    DitherCutoutMips,
    SimpleDistantChunks,
    SimpleDistantDecorations,
    SimpleDistantMobs,
    PresentMode,
    Pacing,
    Workers,
    ParallelTick,
    Overlay,
    ResolutionScale,
    DynamicResolution,
    TargetFps,
    Antialiasing,
    Upscaling,
    UpscalingSharpness,
    ScreenshotQuality,
    FrameGeneration,
    Hdr,
    HdrBlackLevel,
    /// Starts HDR calibration (`crate::hdr_calibration`).
    HdrCalibrate,
    HdrPeak,
    HdrPaperWhite,
    HdrUiBrightness,
    HdrColorBoost,
    HdrLook,
    BatteryMode,
    ShadowCache,
    /// Hardware ray tracing for packs that declare it (`Graphics::ray_tracing`): Auto, On or Off.
    RayTracing,
    /// Opens the shader pack list (`options_ui::Page::ShaderPacks`).
    ShaderPacks,
    GraphicsApi,
    /// Preferred solid-terrain pipeline (`Graphics::terrain_pipeline`): Auto, MDI or Mesh Shaders.
    TerrainPipeline,
    TranslucentBatching,
}

/// How the game's window fills the screen: vanilla's Fullscreen and Exclusive Fullscreen, whose
/// four combinations are three windows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Window {
    Windowed,
    Borderless,
    Exclusive,
}
impl Window {
    const ALL: [Self; 3] = [Self::Windowed, Self::Borderless, Self::Exclusive];
    fn of(s: &Settings) -> Self {
        match (s.fullscreen, s.file.bool("exclusiveFullscreen")) {
            (false, _) => Self::Windowed,
            (true, false) => Self::Borderless,
            (true, true) => Self::Exclusive,
        }
    }
    /// Windowed leaves which fullscreen F11 goes to as it was.
    fn set(self, s: &mut Settings) {
        s.fullscreen = self != Self::Windowed;
        if s.fullscreen {
            let exclusive = crate::options_file::V::Bool(self == Self::Exclusive);
            s.file.set("exclusiveFullscreen", exclusive);
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Windowed => "Windowed",
            Self::Borderless => "Borderless",
            Self::Exclusive => "Exclusive",
        }
    }
    fn about(self) -> &'static str {
        match self {
            Self::Windowed => "The game runs in a window.",
            Self::Borderless => "Fills the screen, and switching to another app is instant.",
            Self::Exclusive => "Fullscreen takes the display over, at the mode below.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Vanilla(Opt),
    Horizon(H),
    /// A Horizon extra that changes the picture (`extras::Item`, kept in `horizon-extras.txt`).
    Extra(crate::extras::Item),
    Benchmark(BenchmarkRow),
}

#[derive(Clone, Copy)]
pub struct Setting {
    pub item: Item,
    pub cost: Cost,
    pub text: &'static str,
}
fn v(opt: Opt, cost: Cost, text: &'static str) -> Setting {
    Setting {
        item: Item::Vanilla(opt),
        cost,
        text,
    }
}
fn h(opt: H, cost: Cost, text: &'static str) -> Setting {
    Setting {
        item: Item::Horizon(opt),
        cost,
        text,
    }
}
/// An extra's row: its description is its own language key.
fn e(item: crate::extras::Item, cost: Cost) -> Setting {
    Setting {
        item: Item::Extra(item),
        cost,
        text: item.description_key(),
    }
}

/// Every page's settings, in named groups of related rows.
pub fn rows() -> Vec<(Page, Vec<(&'static str, Vec<Setting>)>)> {
    use Cost::*;
    let mut pages = vec![
        (
            Page::General,
            vec![
                (
                    "Preset",
                    vec![h(
                        H::Preset,
                        None,
                        "Sets options on every page together. Changing one makes it Custom.",
                    )],
                ),
                (
                    "Distance",
                    vec![
                        v(
                            Opt::RenderDistance,
                            High,
                            "Full-detail terrain range. LOD Distance can extend local worlds farther.",
                        ),
                        h(
                            H::LodDistance,
                            Medium,
                            "Coarse distant terrain in local worlds.",
                        ),
                        v(
                            Opt::SimulationDistance,
                            Medium,
                            "How far mobs, crops and machines keep working. CPU time.",
                        ),
                        v(
                            Opt::EntityDistance,
                            Medium,
                            "How far away mobs and items are drawn, as a share of normal.",
                        ),
                    ],
                ),
                (
                    "Screen",
                    vec![
                        h(
                            H::Window,
                            None,
                            "A window, or fullscreen: borderless, or taking the display over.",
                        ),
                        v(
                            Opt::ExclusiveMode,
                            None,
                            "The display mode exclusive fullscreen uses. Applies when you leave.",
                        ),
                        v(Opt::GuiScale, None, "Size of menus and the HUD."),
                        v(Opt::Gamma, None, "Brightens dark places."),
                        v(
                            Opt::MaxFps,
                            None,
                            "Caps frames per second; a cap saves power and heat.",
                        ),
                        v(
                            Opt::Vsync,
                            None,
                            "Waits for the display's refresh: no tearing, a little latency.",
                        ),
                    ],
                ),
            ],
        ),
        (
            Page::Display,
            vec![
                (
                    "Frame rate",
                    vec![
                        h(
                            H::PresentMode,
                            None,
                            "How frames reach the screen while VSync is off.",
                        ),
                        h(
                            H::Pacing,
                            None,
                            "Efficient sleeps until the next frame; Precise spins, like vanilla.",
                        ),
                        v(
                            Opt::InactivityFps,
                            None,
                            "Lowers the frame rate when minimised, or idle too.",
                        ),
                        h(
                            H::FrameGeneration,
                            Medium,
                            "Shows a made-up frame between each two real ones: smoother, a little more lag.",
                        ),
                    ],
                ),
                (
                    "Resolution",
                    vec![
                        h(
                            H::ResolutionScale,
                            High,
                            "World pixels per screen pixel. Below 100% is faster on the GPU.",
                        ),
                        h(
                            H::DynamicResolution,
                            Medium,
                            "Raises Resolution Scale toward 100% while the frame rate allows it.",
                        ),
                        h(
                            H::TargetFps,
                            Low,
                            "The frame rate Dynamic Resolution keeps.",
                        ),
                        h(
                            H::Antialiasing,
                            Medium,
                            "FXAA: softer. TAA: may trail. 4x MSAA: terrain and foliage, more GPU memory.",
                        ),
                        h(
                            H::Upscaling,
                            High,
                            "Renders the world smaller and rebuilds it with TAA. Faster, softer.",
                        ),
                        h(
                            H::UpscalingSharpness,
                            Low,
                            "Sharpens the upscaled picture. Higher: crisper edges, more shimmer.",
                        ),
                        h(
                            H::ScreenshotQuality,
                            None,
                            "F2 screenshots at this many times the game's resolution. Higher takes longer.",
                        ),
                    ],
                ),
                (
                    "Interface",
                    vec![
                        v(Opt::MenuBlur, Low, "Blurs the world behind menus."),
                        v(Opt::AttackIndicator, None, "Shows attack cooldown."),
                        v(Opt::Autosave, None, "Shows when the world saves."),
                        h(
                            H::Overlay,
                            None,
                            "Frame rate and frame times over the game, with a graph.",
                        ),
                    ],
                ),
            ],
        ),
        (
            Page::Quality,
            vec![
                (
                    "Sky and weather",
                    vec![
                        h(H::Sky, Low, "Draws the sky, sun, moon and stars."),
                        v(
                            Opt::Clouds,
                            Low,
                            "Cloud layer: off, flat (fast) or 3D (fancy).",
                        ),
                        v(Opt::CloudRange, Low, "How far clouds reach, in chunks."),
                        h(
                            H::Fog,
                            None,
                            "Distance fog. Off shows the edge of the loaded world.",
                        ),
                        h(H::Weather, High, "Draws rain and snow."),
                        v(
                            Opt::WeatherRadius,
                            Medium,
                            "How far rain and snow fall around you.",
                        ),
                    ],
                ),
                (
                    "Lighting",
                    vec![
                        v(
                            Opt::SmoothLighting,
                            Low,
                            "Soft shadows in corners. Costs chunk building time only.",
                        ),
                        e(crate::extras::Item::DynamicLights, Low),
                        e(crate::extras::Item::Fullbright, None),
                        v(
                            Opt::EntityShadows,
                            Low,
                            "Round shadows under mobs and items.",
                        ),
                    ],
                ),
                (
                    "Plants and water",
                    vec![
                        v(
                            Opt::CutoutLeaves,
                            Medium,
                            "Leaves with see-through gaps. Off draws them solid.",
                        ),
                        v(
                            Opt::BetterGrass,
                            Low,
                            "horizon.options.better_grass.tooltip",
                        ),
                        v(
                            Opt::BiomeBlend,
                            Low,
                            "Blends grass and water colours across biomes when building chunks.",
                        ),
                        v(
                            Opt::ImprovedTransparency,
                            Medium,
                            "Sorts water and glass more exactly behind each other.",
                        ),
                    ],
                ),
                (
                    "Textures",
                    vec![
                        h(
                            H::AnimatedTextures,
                            Low,
                            "Animates water, lava, fire and other moving textures.",
                        ),
                        v(
                            Opt::Mipmaps,
                            None,
                            "Smaller copies of block textures for distant terrain: less shimmer.",
                        ),
                        v(
                            Opt::TextureFiltering,
                            Low,
                            "How textures are sampled: sharper at a slant with Anisotropic.",
                        ),
                        v(
                            Opt::MaxAnisotropy,
                            Low,
                            "How far Anisotropic filtering goes. Higher is sharper at a slant.",
                        ),
                        h(
                            H::DitherCutoutMips,
                            Low,
                            "Keeps fine plants in high-res packs from fading far away.",
                        ),
                    ],
                ),
                (
                    "Effects",
                    vec![
                        v(Opt::Particles, Medium, "How many particles effects spawn."),
                        e(crate::extras::Item::HideBlockParticles, None),
                        v(Opt::ChunkFade, None, "Fades newly loaded chunks in."),
                        v(Opt::Vignette, None, "Darkens the screen's edges."),
                    ],
                ),
            ],
        ),
        (
            Page::Performance,
            vec![
                (
                    "Power",
                    vec![h(
                        H::BatteryMode,
                        None,
                        "60 FPS cap (30 in menus or unfocused), half the workers: less power.",
                    )],
                ),
                (
                    "Distant terrain",
                    vec![
                        h(
                            H::FarDetail,
                            Medium,
                            "Reduced draws far terrain coarser, for GPUs it slows down.",
                        ),
                        h(
                            H::SimpleDistantChunks,
                            Medium,
                            "Farther chunks lose small plants, see-through leaves and soft lighting.",
                        ),
                        h(
                            H::SimpleDistantDecorations,
                            Medium,
                            "Far signs lose text, frames and armor stands items (not maps), banners freeze.",
                        ),
                        h(
                            H::SimpleDistantMobs,
                            Medium,
                            "Far mobs animate less. Far mobs and players show no armor or held items.",
                        ),
                        e(crate::extras::Item::LodZoomDetail, Low),
                        h(
                            H::LodDiskCache,
                            None,
                            "Disk space per dimension for distant terrain, from the next world load.",
                        ),
                    ],
                ),
                (
                    "Chunk loading",
                    vec![
                        v(
                            Opt::ChunkBuilder,
                            Low,
                            "Which chunk rebuilds wait for the frame: none, nearby or yours.",
                        ),
                        h(
                            H::ChunkUpdates,
                            Low,
                            "Meshed sections uploaded per frame. Lower is smoother while loading.",
                        ),
                        h(
                            H::UploadBudget,
                            Low,
                            "Mesh data sent to the GPU per frame. Lower is smoother while loading.",
                        ),
                        h(
                            H::Workers,
                            None,
                            "Threads that generate, light and mesh chunks. Next start.",
                        ),
                        h(
                            H::ParallelTick,
                            Saves,
                            "Shares your world's tick among threads. Auto: only while that is faster.",
                        ),
                    ],
                ),
                (
                    "Culling",
                    vec![
                        h(
                            H::CaveCulling,
                            Saves,
                            "Skips terrain hidden behind closed sections. Off costs a lot.",
                        ),
                        h(
                            H::GpuCulling,
                            Saves,
                            "Culls nearby terrain on the GPU: less CPU at high render distance, more GPU.",
                        ),
                        h(
                            H::EntityCulling,
                            None,
                            "Hides entities behind opaque blocks.",
                        ),
                        h(
                            H::EntityCullingPrecheck,
                            Saves,
                            "Runs the mob AABB precheck after this many loaded mobs. Zero disables it.",
                        ),
                        h(
                            H::ParticleCulling,
                            Saves,
                            "Skips particles outside the view, below one pixel or behind terrain.",
                        ),
                        h(
                            H::LeafCulling,
                            Saves,
                            "Draws or drops leaf faces inside canopies. Off keeps vanilla's fancy leaves.",
                        ),
                    ],
                ),
                (
                    "Simpler blocks",
                    vec![
                        h(
                            H::OpaqueIce,
                            Saves,
                            "Draws ice in the solid pass, without its see-through texture.",
                        ),
                        h(
                            H::GreedyMeshing,
                            Saves,
                            "Merges matching opaque cube faces when Smooth Lighting is Off and Blend is 0.",
                        ),
                    ],
                ),
            ],
        ),
        (
            Page::Shaders,
            vec![(
                "Shader packs",
                vec![
                    h(
                        H::ShaderPacks,
                        High,
                        "Picks a shader pack, Horizon's or a shaders/ folder one, and sets its options.",
                    ),
                    h(
                        H::ShadowCache,
                        Saves,
                        "Reuses the pack shadow map when sun, view and world match. Off by default.",
                    ),
                    h(
                        H::RayTracing,
                        High,
                        "Ray tracing for packs that use it: Auto as the pack asks, On always, Off never.",
                    ),
                ],
            )],
        ),
        (
            Page::Advanced,
            vec![
                (
                    "Renderer",
                    vec![
                        h(
                            H::GraphicsApi,
                            None,
                            "Vulkan, then DirectX 12 (Windows) or OpenGL (Linux) where it fails. Next start.",
                        ),
                        h(
                            H::TerrainPipeline,
                            Saves,
                            "Solid terrain draw path: Auto picks the fastest on your GPU. Next start.",
                        ),
                        h(
                            H::TranslucentBatching,
                            Saves,
                            "Water and glass in one buffer: fewer draw calls, a bit more VRAM. Next start.",
                        ),
                    ],
                ),
                (
                    "Block Entities",
                    vec![
                        h(
                            H::CacheShulkerBoxes,
                            Saves,
                            "Reuses settled boxes; lid movement stays animated.",
                        ),
                        h(
                            H::CacheSigns,
                            Saves,
                            "Reuses sign text until text, light, or font changes.",
                        ),
                        h(
                            H::CacheDecoratedPots,
                            Saves,
                            "Reuses still pots; break wobble and sherd changes redraw.",
                        ),
                        h(
                            H::CacheBells,
                            Saves,
                            "Reuses still bells; ringing stays animated.",
                        ),
                        h(
                            H::CacheChests,
                            Saves,
                            "Reuses closed chests; moving lids stay animated.",
                        ),
                        h(
                            H::CacheBanners,
                            Saves,
                            "Reuses poles; flags and pattern layers still update.",
                        ),
                        h(
                            H::CacheCopperGolemStatues,
                            Saves,
                            "Reuses statue geometry until its block state changes.",
                        ),
                    ],
                ),
            ],
        ),
        (
            Page::Hdr,
            vec![
                (
                    "Output",
                    vec![
                        h(
                            H::Hdr,
                            None,
                            "Lava, fire and the sun shine brighter than white. Needs an HDR display.",
                        ),
                        h(
                            H::HdrCalibrate,
                            None,
                            "Sets the three below full screen, one test picture at a time.",
                        ),
                    ],
                ),
                (
                    "Brightness",
                    vec![
                        h(
                            H::HdrBlackLevel,
                            None,
                            "Lifts shadows onto your display's darkest black. 0: true black, no lift.",
                        ),
                        h(
                            H::HdrPeak,
                            None,
                            "How bright highlights get. Auto: the peak your system reports.",
                        ),
                        h(
                            H::HdrPaperWhite,
                            None,
                            "How bright white looks in the world. Auto: your desktop's white.",
                        ),
                        h(
                            H::HdrUiBrightness,
                            None,
                            "How bright the HUD and menus are. Auto: at paper white.",
                        ),
                        h(
                            H::HdrColorBoost,
                            None,
                            "0%: exact colours. More: stretched to your display's range, as SDR often is.",
                        ),
                        h(
                            H::HdrLook,
                            None,
                            "Horizon: light sources and the sun shine past white. Vanilla: just as SDR.",
                        ),
                    ],
                ),
            ],
        ),
    ];
    // The fork forces ticking serial, so Parallel Tick would be a no-op setting.
    for (_, groups) in &mut pages {
        for (_, rows) in groups {
            rows.retain(|r| !matches!(r.item, Item::Horizon(H::ParallelTick)));
        }
    }
    // Only Windows and Linux have more than one graphics API, translucent batching (Metal
    // draws flat) and GPU culling (Metal draws no count the GPU wrote).
    if cfg!(target_os = "macos") {
        for (_, groups) in &mut pages {
            for (_, rows) in groups {
                rows.retain(|r| {
                    !matches!(
                        r.item,
                        Item::Horizon(H::GraphicsApi | H::TranslucentBatching | H::GpuCulling,)
                    )
                });
            }
        }
    }
    pages
}

const UPLOAD_STEPS: [u32; 8] = [0, 256, 512, 1024, 2048, 4096, 8192, 16384];
/// What the LOD Distance slider stops at, in chunks: off, fine steps up to 256
/// for a short ring of far terrain past a small render distance (a phone or an
/// integrated GPU at 8 chunks wants LOD to 12 or 16, not 64), then each doubling
/// up to the whole world.
const LOD_STEPS: [u32; 24] = [
    0,
    16,
    24,
    32,
    48,
    64,
    96,
    128,
    192,
    256,
    512,
    1024,
    2048,
    4096,
    8192,
    16384,
    32768,
    65536,
    131072,
    262144,
    524288,
    1048576,
    2097152,
    crate::lod::MAX_CHUNKS,
];

/// `out`: the output of the renderer the settings are shown for, with what its display reports.
fn setup(s: &Settings, out: &EffectiveOutput) -> Setup {
    s.horizon.hdr_setup(out.reported)
}
/// What the HDR page says while HDR output is held back on this window's graphics driver
/// (`EffectiveOutput::held`): picking a mode tries again (`H::cycle`).
const HDR_HELD: &str = "HDR output stopped the game the last time it started with this graphics driver. Choose a mode to try again.";
/// The same, held by a graphics device loss (`gfx::safe_start`).
fn hdr_held(s: &Settings) -> &'static str {
    match s.horizon.safe_start {
        Some(_) => {
            "An earlier start lost the graphics device, so HDR stays off. Choose a mode to try again."
        }
        None => HDR_HELD,
    }
}

const MESH_MEMORY: &str = "horizon.graphics.mesh_memory";

/// A full view is roughly a disc with one chunk of slack (`streaming::in_view_distance`).
/// Budget about 300 KiB per column (3,200 quads at four 24-byte vertices each). Terrain,
/// packs, packed meshes and server view limits all affect the actual cost.
fn estimated_mesh_memory_gb(distance: i32) -> u32 {
    let columns = std::f64::consts::PI * (f64::from(distance) + 1.0).powi(2);
    (columns * 300.0 * 1024.0 / 1e9).round() as u32
}

fn displayed_pipeline(mode: TerrainPipelineMode) -> TerrainPipelineMode {
    match mode {
        TerrainPipelineMode::Flat if !crate::graphics::flat_pipeline_offered() => {
            TerrainPipelineMode::Mdi
        }
        TerrainPipelineMode::Mesh if crate::graphics::mesh_pipeline_offer().reason().is_some() => {
            TerrainPipelineMode::Mdi
        }
        other => other,
    }
}

/// The description beside `item` where it depends on [`setup`]; `text` otherwise.
fn description(
    item: Item,
    s: &Settings,
    out: &EffectiveOutput,
    text: &'static str,
) -> &'static str {
    match (item, setup(s, out)) {
        (Item::Horizon(H::Hdr), _) if out.held => hdr_held(s),
        (Item::Horizon(H::HdrCalibrate), Setup::Unknown) => {
            "Your display didn't say how bright it gets: calibrate to set it up."
        }
        (Item::Horizon(H::HdrCalibrate), Setup::Guessed) => {
            "Auto uses the peak Windows reports. Calibrate if highlights look clipped."
        }
        (Item::Horizon(H::HdrCalibrate), Setup::Automatic) => {
            "Already set up for your display. Only calibrate if HDR looks wrong."
        }
        (Item::Horizon(H::HdrCalibrate), Setup::Changed) => {
            "Puts Peak Brightness and Paper White back to your display's setup."
        }
        // A peak of unknown source isn't said to be set up; paper white is the player's own.
        (Item::Horizon(h @ (H::HdrPeak | H::HdrPaperWhite)), Setup::Automatic | Setup::Changed)
            if h == H::HdrPaperWhite || out.reported.is_some_and(|r| !r.peak_guessed) =>
        {
            "Set up for your display. Leave on Auto unless it looks wrong."
        }
        (Item::Horizon(H::GpuCulling), _) if s.horizon.gpu_culling == GpuCullingMode::Auto => {
            "Auto: tries it where your CPU limits the frame, keeps it if frames get faster."
        }
        (Item::Horizon(H::TerrainPipeline), _) => {
            match displayed_pipeline(s.horizon.terrain_pipeline) {
                TerrainPipelineMode::Auto => {
                    "Auto: MDI, or Mesh Shaders where they are faster on your GPU. Next start."
                }
                TerrainPipelineMode::Mdi => {
                    "Standard per-section multi-draw indirect terrain pipeline. Next start."
                }
                TerrainPipelineMode::Flat => {
                    "Single-list flat pulled terrain pipeline for tiled GPUs. Next start."
                }
                TerrainPipelineMode::Mesh => {
                    "Hardware mesh-shader terrain pipeline with per-GPU autotuning. Next start."
                }
            }
        }
        (Item::Horizon(H::Window), _) => Window::of(s).about(),
        (Item::Horizon(H::EntityCulling), _) => match s.horizon.entity_culling {
            EntityCullingMode::Off => "No entity occlusion culling.",
            EntityCullingMode::Synchronous => "CPU occlusion test runs this frame.",
            EntityCullingMode::Asynchronous => "Occlusion checks run on a worker thread.",
        },
        (Item::Horizon(H::LeafCulling), _) => match s.horizon.leaf_culling {
            LeafCullingMode::Off => "Every leaf face. Vanilla's fancy leaves.",
            LeafCullingMode::Hidden => {
                "Drops leaf faces behind two leaf layers: faster, same crowns."
            }
            LeafCullingMode::Solid => {
                "Leaves fully inside a canopy draw solid: fewer see-through layers."
            }
            LeafCullingMode::SolidAggressive => {
                "Leaves with one open side draw solid too: faster, chunkier edges."
            }
            LeafCullingMode::Hollow => "Drops faces between leaves: faster, but gaps look through.",
        },
        (Item::Horizon(H::ParticleCulling), _) => match s.horizon.particle_culling {
            ParticleCullingMode::Off => "Draws every particle.",
            ParticleCullingMode::Synchronous => {
                "Skips offscreen, subpixel and terrain-hidden particles."
            }
            ParticleCullingMode::Asynchronous => {
                "Skips offscreen, subpixel and terrain-hidden particles with less render-thread work."
            }
        },
        _ => text,
    }
}
fn on_off(on: bool) -> String {
    lang::get(if on { "On" } else { "Off" })
}
/// A control's caption and its value, both through the language table: Horizon's captions are
/// English sentences, and some of the values ("Off", "12 chunks") are words too.
/// "Caption: value" (`options.generic_value`), both looked up in the language table.
fn labelled(caption: &str, value: impl std::fmt::Display) -> Text {
    let value = value.to_string();
    Text::option_name_value(
        Text::literal(lang::get(caption)),
        Text::literal(lang::get(&value)),
    )
}
/// "Caption: 50%" (`options.percent_value`, Options.percentValueLabel): French and German put a
/// space before the `%`.
fn labelled_percent(caption: &str, percent: u32) -> Text {
    Text::translate_with_fallback(
        "options.percent_value",
        "%s: %s%%",
        &[
            Text::literal(lang::get(caption)),
            Text::literal(percent.to_string()),
        ],
    )
}

/// Peak Brightness's slider: Auto, then each step of the peak's scale.
const PEAK_POSITIONS: u32 = crate::graphics::PEAK_STEPS + 1;

impl H {
    fn slider(self, s: &Settings) -> Option<f32> {
        let g = &s.horizon;
        match self {
            H::ChunkUpdates => Some(g.chunk_updates as f32 / 64.0),
            H::EntityCullingPrecheck => Some(g.entity_culling_precheck as f32 / 512.0),
            H::UploadBudget => {
                let i = UPLOAD_STEPS
                    .iter()
                    .position(|&b| b >= g.upload_budget_kib)
                    .unwrap_or(UPLOAD_STEPS.len() - 1);
                Some(i as f32 / (UPLOAD_STEPS.len() - 1) as f32)
            }
            H::SimpleDistantChunks => {
                let steps = SIMPLE_DISTANT_STEPS.iter();
                let i = steps.take_while(|&&d| d < g.simple_distant_chunks).count();
                Some(i as f32 / (SIMPLE_DISTANT_STEPS.len() - 1) as f32)
            }
            H::SimpleDistantDecorations => {
                let steps = SIMPLE_DECORATION_STEPS.iter();
                let i = steps
                    .take_while(|&&d| d < g.simple_distant_decorations)
                    .count();
                Some(i as f32 / (SIMPLE_DECORATION_STEPS.len() - 1) as f32)
            }
            H::SimpleDistantMobs => {
                let steps = SIMPLE_DISTANT_MOBS_STEPS.iter();
                let i = steps.take_while(|&&d| d < g.simple_distant_mobs).count();
                Some(i as f32 / (SIMPLE_DISTANT_MOBS_STEPS.len() - 1) as f32)
            }
            H::LodDistance => {
                let i = LOD_STEPS
                    .iter()
                    .position(|&d| d >= g.lod_distance)
                    .unwrap_or(LOD_STEPS.len() - 1);
                Some(i as f32 / (LOD_STEPS.len() - 1) as f32)
            }
            H::Workers => Some(g.workers as f32 / max_workers() as f32),
            H::ResolutionScale => Some((g.resolution_scale as f32 - 50.0) / 150.0),
            H::TargetFps => Some((g.target_fps as f32 - 30.0) / 210.0),
            H::UpscalingSharpness => Some(g.upscaling_sharpness as f32 / 100.0),
            // Auto, then 10..480 by 10.
            H::HdrPaperWhite => Some(crate::graphics::nits_position(g.hdr_paper_white)),
            H::HdrUiBrightness => Some(crate::graphics::nits_position(g.hdr_ui_nits)),
            // Auto, then the peak's scale.
            H::HdrPeak => Some(match g.hdr_peak {
                0 => 0.0,
                n => (1.0 + crate::graphics::peak_step_of(n as f32)) / PEAK_POSITIONS as f32,
            }),
            H::HdrBlackLevel => Some(g.hdr_black_level as f32 / 100.0),
            H::HdrColorBoost => Some(g.hdr_color_boost as f32 / 100.0),
            _ => None,
        }
    }
    pub fn slider_steps(self) -> Option<u32> {
        match self {
            H::ChunkUpdates => Some(64),
            H::EntityCullingPrecheck => Some(32),
            H::UploadBudget => Some((UPLOAD_STEPS.len() - 1) as u32),
            H::SimpleDistantChunks => Some((SIMPLE_DISTANT_STEPS.len() - 1) as u32),
            H::SimpleDistantDecorations => Some((SIMPLE_DECORATION_STEPS.len() - 1) as u32),
            H::SimpleDistantMobs => Some((SIMPLE_DISTANT_MOBS_STEPS.len() - 1) as u32),
            H::Workers => Some(max_workers()),
            H::ResolutionScale => Some(30),
            H::TargetFps => Some(42),
            H::UpscalingSharpness => Some(20),
            H::HdrPaperWhite | H::HdrUiBrightness => Some(crate::graphics::NITS_STEPS),
            H::HdrPeak => Some(PEAK_POSITIONS),
            H::HdrBlackLevel => Some(100),
            // 0..100% by 5.
            H::HdrColorBoost => Some(20),
            _ => None,
        }
    }
    /// "Paper White: Auto (203 nits)" or "Paper White: 160 nits": a setting in nits, 0 for Auto,
    /// which shows the nits Auto gives.
    fn nits_label(self, s: &Settings, out: &EffectiveOutput) -> Text {
        let (g, r) = (&s.horizon, out.reported);
        let (caption, set, auto) = match self {
            H::HdrPaperWhite => ("Paper White", g.hdr_paper_white, g.paper_white_nits(r)),
            H::HdrPeak => ("Peak Brightness", g.hdr_peak, g.peak_nits(r)),
            _ => ("UI Brightness", g.hdr_ui_nits, g.ui_nits(r)),
        };
        match set {
            0 => labelled(caption, lang::tr("Auto (%s nits)", &[&auto])),
            n => labelled(caption, lang::tr("%s nits", &[&n])),
        }
    }
    fn label(self, s: &Settings, out: &EffectiveOutput) -> Text {
        let g = &s.horizon;
        match self {
            H::Preset => labelled("Preset", g.preset.label()),
            H::Window => labelled("Window", Window::of(s).label()),
            H::LodDistance => match g.lod_distance {
                0 => labelled("LOD Distance", "Off"),
                n => labelled("LOD Distance", lang::tr("%s chunks", &[&n])),
            },
            H::FarDetail => labelled("Far Detail", g.far_detail.label()),
            H::LodDiskCache => {
                labelled("LOD Disk Cache", lod_disk_cache_label(g.lod_disk_cache_mib))
            }
            H::CaveCulling => labelled("Cave Culling", on_off(g.cave_culling)),
            // Greyed out where it isn't offered (`Item::blocked`): Off, as it is there, while
            // the saved value waits.
            H::GpuCulling => labelled(
                "GPU Culling",
                if crate::graphics::gpu_culling_offer().reason().is_none() {
                    g.gpu_culling.label()
                } else {
                    GpuCullingMode::Off.label()
                },
            ),
            H::EntityCulling => labelled("Entity Culling", g.entity_culling.label()),
            H::EntityCullingPrecheck => labelled(
                "Entity Culling Precheck",
                if g.entity_culling_precheck == 0 {
                    "Off".to_string()
                } else {
                    lang::tr("%s mobs", &[&g.entity_culling_precheck])
                },
            ),
            H::ParticleCulling => labelled("Particle Culling", g.particle_culling.label()),
            H::LeafCulling => labelled("Leaf Culling", g.leaf_culling.label()),
            H::OpaqueIce => labelled("Opaque Ice", on_off(g.opaque_ice)),
            H::GreedyMeshing => labelled("Greedy Meshing", on_off(g.greedy_meshing)),
            H::ParallelTick => labelled("Parallel Tick", g.parallel_tick.label()),
            H::CacheShulkerBoxes => labelled("Shulker Boxes", on_off(g.cache_shulker_boxes)),
            H::CacheSigns => labelled("Signs", on_off(g.cache_signs)),
            H::CacheDecoratedPots => labelled("Decorated Pots", on_off(g.cache_decorated_pots)),
            H::CacheBells => labelled("Bells", on_off(g.cache_bells)),
            H::CacheChests => labelled("Chests", on_off(g.cache_chests)),
            H::CacheBanners => labelled("Banners", on_off(g.cache_banners)),
            H::CacheCopperGolemStatues => {
                labelled("Copper Golem Statues", on_off(g.cache_copper_golem_statues))
            }
            H::ChunkUpdates => match g.chunk_updates {
                0 => labelled("Chunk Updates", "Unlimited"),
                n => labelled("Chunk Updates", lang::tr("%s per frame", &[&n])),
            },
            H::UploadBudget => match g.upload_budget_kib {
                0 => labelled("Upload Budget", "Unlimited"),
                k if k >= 1024 => {
                    labelled("Upload Budget", lang::tr("%s MiB/frame", &[&(k / 1024)]))
                }
                k => labelled("Upload Budget", lang::tr("%s KiB/frame", &[&k])),
            },
            H::Sky => labelled("Sky", on_off(g.sky)),
            H::Fog => labelled("Fog", on_off(g.fog)),
            H::Weather => labelled("Weather", on_off(g.weather)),
            H::AnimatedTextures => labelled("Animated Textures", on_off(g.animated_textures)),
            H::DitherCutoutMips => labelled("Distant Plant Dither", on_off(g.dither_cutout_mips)),
            H::SimpleDistantChunks => match g.simple_distant_chunks {
                0 => labelled("Simple Distant Chunks", "Off"),
                n => labelled("Simple Distant Chunks", lang::tr("%s chunks", &[&n])),
            },
            H::SimpleDistantDecorations => match g.simple_distant_decorations {
                0 => labelled("Simple Distant Decorations", "Off"),
                n => labelled("Simple Distant Decorations", lang::tr("%s blocks", &[&n])),
            },
            H::SimpleDistantMobs => match g.simple_distant_mobs {
                0 => labelled("Simple Distant Mobs", "Off"),
                n => labelled("Simple Distant Mobs", lang::tr("%s blocks", &[&n])),
            },
            H::PresentMode => labelled("Present Mode", g.present_mode.label()),
            H::Pacing => labelled(
                "Frame Pacing",
                match g.pacing {
                    Pacing::Efficient => "Efficient",
                    Pacing::Precise => "Precise",
                },
            ),
            H::Workers => match g.workers {
                0 => labelled(
                    "Worker Threads",
                    lang::tr("Auto (%s)", &[&g.worker_threads()]),
                ),
                n => labelled("Worker Threads", n),
            },
            H::ResolutionScale => labelled_percent("Resolution Scale", g.resolution_scale),
            H::DynamicResolution => labelled("Dynamic Resolution", on_off(g.dynamic_resolution)),
            H::TargetFps => labelled("Target FPS", g.target_fps),
            H::Antialiasing => labelled(
                "Anti-aliasing",
                match (g.msaa4x && out.msaa, g.fxaa, g.taa) {
                    (true, _, _) => "4x MSAA",
                    (_, _, true) => "TAA",
                    (_, true, false) => "FXAA",
                    (_, false, false) => "Off",
                },
            ),
            H::Upscaling => labelled("Upscaling", g.upscaling.label()),
            H::UpscalingSharpness => {
                labelled("Upscaling Sharpness", format!("{}%", g.upscaling_sharpness))
            }
            H::ScreenshotQuality => {
                labelled("Screenshot Quality", format!("{}x", g.screenshot_quality))
            }
            H::FrameGeneration => labelled("Frame Generation", g.frame_generation.label()),
            // Off where the device can't draw HDR's frame (`Item::blocked`), as HDR is there,
            // while the saved mode waits for a device that can.
            H::Hdr if !out.hdr_frame_supported => labelled("HDR", HdrMode::Off.label()),
            H::Hdr => labelled("HDR", g.hdr.label()),
            H::HdrCalibrate => Text::literal(lang::get(match setup(s, out) {
                Setup::Unknown | Setup::Guessed => "Calibrate...",
                Setup::Automatic => "Calibrate Anyway...",
                Setup::Changed => "Use Automatic Setup",
            })),
            H::HdrPaperWhite | H::HdrPeak | H::HdrUiBrightness => self.nits_label(s, out),
            H::HdrBlackLevel => labelled(
                "Black Level",
                lang::tr("%s nits", &[&format!("{:.2}", g.black_level_nits())]),
            ),
            H::HdrColorBoost => labelled_percent("Color Boost", g.hdr_color_boost),
            // Under a shader pack the look is the pack's: its name, greyed (`Item::blocked`).
            H::HdrLook => Text::option_name_value(
                Text::literal(lang::get_or("horizon.hdr.look", "Look")),
                Text::literal(match g.hdr_look {
                    _ if out.pack_lights => (s.running_pack.as_deref())
                        .unwrap_or_else(|| crate::shader_ui::pack_name(s))
                        .to_owned(),
                    HdrLook::Horizon => lang::get_or("horizon.hdr.look.horizon", "Horizon"),
                    HdrLook::Vanilla => lang::get_or("horizon.hdr.look.vanilla", "Vanilla"),
                }),
            ),
            H::BatteryMode => labelled("Battery Mode", on_off(g.battery)),
            H::ShadowCache => labelled("Shadow Cache", on_off(g.shadow_cache)),
            H::RayTracing => labelled("Ray Tracing", g.ray_tracing.label()),
            // A press across the row, as Calibrate...: the list it opens shows the pick.
            H::ShaderPacks => Text::literal(lang::get("Shader Packs...")),
            H::GraphicsApi => labelled("Graphics API", g.api.label()),
            H::TerrainPipeline => labelled(
                "Terrain Pipeline",
                match displayed_pipeline(g.terrain_pipeline) {
                    TerrainPipelineMode::Auto => {
                        crate::graphics::mesh_pipeline_auto_pick().auto_label()
                    }
                    other => other.label(),
                },
            ),
            // Greyed out where the device can't (`Item::blocked`): Off, as it is there, while
            // the saved value waits for a device that can.
            H::TranslucentBatching => labelled(
                "Translucent Batching",
                on_off(g.translucent_batching && crate::graphics::translucent_batching_offered()),
            ),
            H::Overlay => labelled(
                "Performance Overlay",
                match g.overlay {
                    Overlay::Off => "Off",
                    Overlay::Fps => "FPS",
                    Overlay::Graph => "FPS and Graph",
                },
            ),
        }
    }
    fn set_slider(self, s: &mut Settings, v: f32) {
        let g = &mut s.horizon;
        match self {
            H::ChunkUpdates => g.chunk_updates = (v * 64.0).round() as u32,
            H::EntityCullingPrecheck => g.entity_culling_precheck = (v * 512.0).round() as u32,
            H::UploadBudget => {
                g.upload_budget_kib =
                    UPLOAD_STEPS[(v * (UPLOAD_STEPS.len() - 1) as f32).round() as usize]
            }
            H::SimpleDistantChunks => {
                let i = (v * (SIMPLE_DISTANT_STEPS.len() - 1) as f32).round() as usize;
                g.simple_distant_chunks = SIMPLE_DISTANT_STEPS[i]
            }
            H::SimpleDistantDecorations => {
                let i = (v * (SIMPLE_DECORATION_STEPS.len() - 1) as f32).round() as usize;
                g.simple_distant_decorations = SIMPLE_DECORATION_STEPS[i]
            }
            H::SimpleDistantMobs => {
                let i = (v * (SIMPLE_DISTANT_MOBS_STEPS.len() - 1) as f32).round() as usize;
                g.simple_distant_mobs = SIMPLE_DISTANT_MOBS_STEPS[i]
            }
            H::LodDistance => {
                g.lod_distance = LOD_STEPS[(v * (LOD_STEPS.len() - 1) as f32).round() as usize]
            }
            H::Workers => g.workers = (v * max_workers() as f32).round() as u32,
            H::ResolutionScale => g.resolution_scale = (50.0 + (v * 30.0).round() * 5.0) as u32,
            H::TargetFps => g.target_fps = (30.0 + (v * 42.0).round() * 5.0) as u32,
            H::UpscalingSharpness => g.upscaling_sharpness = (v * 20.0).round() as u32 * 5,
            H::HdrPaperWhite => g.hdr_paper_white = crate::graphics::nits_at(v),
            H::HdrUiBrightness => g.hdr_ui_nits = crate::graphics::nits_at(v),
            H::HdrPeak => {
                g.hdr_peak = match (v * PEAK_POSITIONS as f32).round() as u32 {
                    0 => 0,
                    step => crate::graphics::peak_nits_at(step - 1),
                }
            }
            H::HdrBlackLevel => g.hdr_black_level = (v * 100.0).round() as u32,
            H::HdrColorBoost => g.hdr_color_boost = (v * 20.0).round() as u32 * 5,
            _ => {}
        }
    }
    fn cycle(self, s: &mut Settings, back: bool, out: &EffectiveOutput) {
        fn step<T: Copy + PartialEq>(all: &[T], now: T, back: bool) -> T {
            let i = all.iter().position(|x| *x == now).unwrap_or(0);
            let n = all.len();
            all[if back { (i + n - 1) % n } else { (i + 1) % n }]
        }
        if self == H::Preset {
            let preset = step(&Preset::ALL, s.horizon.preset, back);
            select_preset(s, preset);
            return;
        }
        if self == H::Window {
            step(&Window::ALL, Window::of(s), back).set(s);
            return;
        }
        let g = &mut s.horizon;
        match self {
            H::FarDetail => {
                g.far_detail = step(&[FarDetail::Full, FarDetail::Reduced], g.far_detail, back)
            }
            H::LodDiskCache => {
                g.lod_disk_cache_mib = step(&LOD_DISK_CACHE_STEPS, g.lod_disk_cache_mib, back)
            }
            H::CaveCulling => g.cave_culling = !g.cave_culling,
            H::GpuCulling => g.gpu_culling = step(&GpuCullingMode::ALL, g.gpu_culling, back),
            H::EntityCulling => {
                g.entity_culling = step(&EntityCullingMode::ALL, g.entity_culling, back)
            }
            H::ParticleCulling => {
                g.particle_culling = step(&ParticleCullingMode::ALL, g.particle_culling, back)
            }
            H::LeafCulling => {
                g.leaf_culling = step(&LeafCullingMode::ALL, g.leaf_culling, back);
            }
            H::OpaqueIce => g.opaque_ice = !g.opaque_ice,
            H::GreedyMeshing => g.greedy_meshing = !g.greedy_meshing,
            H::ParallelTick => {
                g.parallel_tick = step(&ParallelTickMode::ALL, g.parallel_tick, back)
            }
            H::CacheShulkerBoxes => g.cache_shulker_boxes = !g.cache_shulker_boxes,
            H::CacheSigns => g.cache_signs = !g.cache_signs,
            H::CacheDecoratedPots => g.cache_decorated_pots = !g.cache_decorated_pots,
            H::CacheBells => g.cache_bells = !g.cache_bells,
            H::CacheChests => g.cache_chests = !g.cache_chests,
            H::CacheBanners => g.cache_banners = !g.cache_banners,
            H::CacheCopperGolemStatues => {
                g.cache_copper_golem_statues = !g.cache_copper_golem_statues
            }
            H::Sky => g.sky = !g.sky,
            H::Fog => g.fog = !g.fog,
            H::Weather => g.weather = !g.weather,
            H::AnimatedTextures => g.animated_textures = !g.animated_textures,
            H::DynamicResolution => g.dynamic_resolution = !g.dynamic_resolution,
            H::DitherCutoutMips => g.dither_cutout_mips = !g.dither_cutout_mips,
            H::PresentMode => g.present_mode = step(&PresentMode::ALL, g.present_mode, back),
            // Off, FXAA, TAA, and 4x MSAA where the renderer can draw it.
            H::Antialiasing => {
                let modes = if out.msaa { 4 } else { 3 };
                let i = if g.msaa4x {
                    3
                } else if g.taa {
                    2
                } else {
                    usize::from(g.fxaa)
                };
                let i = (i + if back { modes - 1 } else { 1 }) % modes;
                set_antialiasing(g, i == 1, i == 2, i == 3);
            }
            // Upscaling is TAA's: picking a ratio turns it on.
            H::Upscaling => {
                let next = step(&Upscaling::ALL, g.upscaling, back);
                set_upscaling(g, next);
            }
            H::ScreenshotQuality => {
                g.screenshot_quality = step(
                    &crate::graphics::SCREENSHOT_QUALITIES,
                    g.screenshot_quality,
                    back,
                )
            }
            H::FrameGeneration => {
                g.frame_generation = step(&FrameGeneration::ALL, g.frame_generation, back)
            }
            // Any choice tries HDR output again on a driver a start failed on.
            H::Hdr => {
                let mut next = step(&HdrMode::ALL, g.hdr, back);
                if next == HdrMode::On && !out.hdr_offered() {
                    next = step(&HdrMode::ALL, next, back);
                }
                set_hdr(g, next);
            }
            H::HdrLook => g.hdr_look = step(&HdrLook::ALL, g.hdr_look, back),
            H::BatteryMode => g.battery = !g.battery,
            H::ShadowCache => g.shadow_cache = !g.shadow_cache,
            H::RayTracing => g.ray_tracing = step(&RayTracingMode::ALL, g.ray_tracing, back),
            H::GraphicsApi => {
                let next = step(GraphicsApi::choices(), g.api, back);
                set_graphics_api(s, next);
            }
            H::TerrainPipeline => {
                let mesh_offered = crate::graphics::mesh_pipeline_offer().reason().is_none();
                let flat_offered = crate::graphics::flat_pipeline_offered();
                let displayed = match g.terrain_pipeline {
                    TerrainPipelineMode::Mesh if !mesh_offered => TerrainPipelineMode::Mdi,
                    TerrainPipelineMode::Flat if !flat_offered => TerrainPipelineMode::Mdi,
                    other => other,
                };
                g.terrain_pipeline = step(
                    TerrainPipelineMode::choices(mesh_offered, flat_offered),
                    displayed,
                    back,
                );
            }
            H::TranslucentBatching => g.translucent_batching = !g.translucent_batching,
            H::Pacing => {
                g.pacing = match g.pacing {
                    Pacing::Efficient => Pacing::Precise,
                    Pacing::Precise => Pacing::Efficient,
                }
            }
            H::Overlay => {
                g.overlay = step(
                    &[Overlay::Off, Overlay::Fps, Overlay::Graph],
                    g.overlay,
                    back,
                )
            }
            _ => {}
        }
    }
}
fn select_preset(s: &mut Settings, preset: Preset) {
    crate::graphics::apply_preset(preset, s);
    s.horizon.preset = preset;
}

fn set_antialiasing(g: &mut crate::graphics::Graphics, fxaa: bool, taa: bool, msaa4x: bool) {
    (g.fxaa, g.taa, g.msaa4x) = (fxaa, taa, msaa4x);
    if !g.taa {
        g.upscaling = Upscaling::Native;
    }
}

fn set_upscaling(g: &mut crate::graphics::Graphics, upscaling: Upscaling) {
    g.upscaling = upscaling;
    if g.upscaling != Upscaling::Native {
        (g.fxaa, g.taa, g.msaa4x) = (false, true, false);
    }
}

fn set_hdr(g: &mut crate::graphics::Graphics, hdr: HdrMode) {
    g.hdr_failed_start = None;
    g.safe_start = None;
    g.hdr = hdr;
}

fn set_graphics_api(s: &mut Settings, api: GraphicsApi) {
    s.horizon.api = api;
    s.horizon.watchdog_api = None;
    s.horizon.watchdog_driver = None;
    s.file.set_name(
        "preferredGraphicsBackend",
        match api {
            GraphicsApi::OpenGl => "opengl",
            GraphicsApi::Vulkan => "vulkan",
            _ => "default",
        },
    );
}

fn graphics_key_item(key: &str) -> Option<H> {
    Some(match key {
        "preset" => H::Preset,
        "lodDistance" => H::LodDistance,
        "farDetail" => H::FarDetail,
        "lodDiskCacheMiB" => H::LodDiskCache,
        "caveCulling" => H::CaveCulling,
        "gpuCulling" => H::GpuCulling,
        "entityCulling" => H::EntityCulling,
        "entityCullingPrecheck" => H::EntityCullingPrecheck,
        "particleCulling" => H::ParticleCulling,
        "leafCulling" => H::LeafCulling,
        "opaqueIce" => H::OpaqueIce,
        "greedyMeshing" => H::GreedyMeshing,
        "blockEntityCacheShulkerBoxes" => H::CacheShulkerBoxes,
        "blockEntityCacheSigns" => H::CacheSigns,
        "blockEntityCacheDecoratedPots" => H::CacheDecoratedPots,
        "blockEntityCacheBells" => H::CacheBells,
        "blockEntityCacheChests" => H::CacheChests,
        "blockEntityCacheBanners" => H::CacheBanners,
        "blockEntityCacheCopperGolemStatues" => H::CacheCopperGolemStatues,
        "chunkUpdates" => H::ChunkUpdates,
        "uploadBudgetKiB" => H::UploadBudget,
        "sky" => H::Sky,
        "fog" => H::Fog,
        "weather" => H::Weather,
        "animatedTextures" => H::AnimatedTextures,
        "ditherCutoutMips" => H::DitherCutoutMips,
        "simpleDistantChunks" => H::SimpleDistantChunks,
        "simpleDistantDecorations" => H::SimpleDistantDecorations,
        "simpleDistantMobs" => H::SimpleDistantMobs,
        "presentMode" => H::PresentMode,
        "framePacing" => H::Pacing,
        "workers" => H::Workers,
        "parallelTick" => H::ParallelTick,
        "overlay" => H::Overlay,
        "resolutionScale" => H::ResolutionScale,
        "dynamicResolution" => H::DynamicResolution,
        "targetFps" => H::TargetFps,
        "fxaa" | "taa" | "msaa4x" => H::Antialiasing,
        "upscaling" => H::Upscaling,
        "upscalingSharpness" => H::UpscalingSharpness,
        "screenshotQuality" => H::ScreenshotQuality,
        "frameGeneration" => H::FrameGeneration,
        "hdr" => H::Hdr,
        "hdrPaperWhite" => H::HdrPaperWhite,
        "hdrPeak" => H::HdrPeak,
        "hdrBlackLevel" => H::HdrBlackLevel,
        "hdrUiNits" => H::HdrUiBrightness,
        "hdrColorBoost" => H::HdrColorBoost,
        "hdrLook" => H::HdrLook,
        "batteryMode" => H::BatteryMode,
        "shadowCache" => H::ShadowCache,
        "rayTracing" => H::RayTracing,
        "graphicsApi" => H::GraphicsApi,
        "batchTranslucent" => H::TranslucentBatching,
        _ => return None,
    })
}

/// Applies one `horizon-graphics.txt` key (`horizon-ctl options-set`) through the same side-effect
/// paths as the Graphics settings screen (`preset`, anti-aliasing/upscaling invariants, HDR and
/// graphics API hold clears, and marking `preset` custom when a preset-controlled setting changes).
pub fn set_key(s: &mut Settings, key: &str, value: &str) -> Result<(), String> {
    let invalid = || {
        format!(
            "unknown option {key}, or a value horizon-graphics.txt doesn't take; options-get lists options.txt's"
        )
    };
    // A `:` or a line break would make the line below another key's (`safeStart:x y` sets
    // `safeStart`), past these names.
    if key.contains([':', '\n', '\r'])
        || matches!(
            key,
            "hdrFailedStart" | "safeStart" | "watchdogApi" | "watchdogDriver" | "pickedShaderPack"
        )
    {
        return Err(invalid());
    }
    let line = format!("{key}:{value}");
    let text = s.horizon.serialize();
    // `Graphics::parse` clears `(fxaa, taa, upscaling)` when `msaa4x:true` is present; omit a
    // stale `msaa4x` when explicitly turning another AA or upscaling mode on.
    let drop_msaa = matches!((key, value), ("fxaa" | "taa", "true"))
        || (key == "upscaling" && value != "native");
    let others = text.lines().filter(|l| {
        l.split_once(':').is_none_or(|(k, _)| {
            let k = k.trim();
            k != key && !(drop_msaa && k == "msaa4x")
        })
    });
    let parsed = crate::graphics::Graphics::parse(
        &others.chain([line.as_str()]).collect::<Vec<_>>().join("\n"),
    );
    if !parsed.serialize().lines().any(|l| l == line) {
        return Err(invalid());
    }
    match key {
        "preset" => select_preset(s, parsed.preset),
        "fxaa" => {
            if parsed.fxaa {
                set_antialiasing(&mut s.horizon, true, false, false);
            } else {
                set_antialiasing(&mut s.horizon, false, parsed.taa, parsed.msaa4x);
            }
        }
        "taa" => {
            if parsed.taa {
                set_antialiasing(&mut s.horizon, false, true, false);
            } else {
                set_antialiasing(&mut s.horizon, parsed.fxaa, false, parsed.msaa4x);
            }
        }
        "msaa4x" => {
            if parsed.msaa4x {
                set_antialiasing(&mut s.horizon, false, false, true);
            } else {
                set_antialiasing(&mut s.horizon, parsed.fxaa, parsed.taa, false);
            }
        }
        "upscaling" => set_upscaling(&mut s.horizon, parsed.upscaling),
        "hdr" => set_hdr(&mut s.horizon, parsed.hdr),
        "graphicsApi" => set_graphics_api(s, parsed.api),
        _ => {
            // The screen's Workers slider goes past what the file takes (`max_workers` over
            // `Graphics::parse`'s 64): one option set leaves it as it is.
            // shortcut: workers is the one field the screen sets past parse's range; another
            // such field needs the same.
            let workers = s.horizon.workers;
            s.horizon = parsed;
            if key != "workers" {
                s.horizon.workers = workers;
            }
        }
    }
    if let Some(h) = graphics_key_item(key) {
        Item::Horizon(h).touched(s);
    }
    Ok(())
}

fn max_workers() -> u32 {
    horizon_threads::available_parallelism().map_or(8, |n| n.get() as u32)
}

impl Item {
    /// False for a setting whose system is not in Horizon yet (`Opt::available`).
    fn available(self) -> bool {
        !matches!(self, Item::Vanilla(o) if !o.available())
    }
    /// Why a control can't be used now: HDR needs a device that draws its frame
    /// (`EffectiveOutput::hdr_frame_supported`), its saved mode waiting for one that can; its
    /// On requires an offered output, while Auto can also be chosen on a reporting SDR
    /// display. Brightness controls need HDR output active; saved values wait for it. Translucent Batching switches where the device can batch
    /// (`graphics::translucent_batching_offered`), its saved value waiting for one that can,
    /// and GPU Culling only where it is offered (`graphics::gpu_culling_offer`), with the
    /// reason it isn't. Look has nothing to pick where the running shader pack lights the
    /// world, and UI Brightness nothing to change where HDR output shows a `shaders/` pack's
    /// picture, the HUD in it, at paper white.
    pub(crate) fn blocked(self, s: &Settings, out: &EffectiveOutput) -> Option<&'static str> {
        if !self.available() {
            return Some("This feature is not yet available in Horizon.");
        }
        match self {
            Item::Horizon(H::GreedyMeshing) if s.smooth_lighting || s.biome_blend != 0 => {
                Some("Requires Smooth Lighting: Off and Biome Blend: 0.")
            }
            Item::Horizon(
                H::Hdr
                | H::HdrCalibrate
                | H::HdrBlackLevel
                | H::HdrPeak
                | H::HdrPaperWhite
                | H::HdrUiBrightness
                | H::HdrColorBoost
                | H::HdrLook,
            ) if !out.hdr_frame_supported => Some("Your GPU or graphics API doesn't support it."),
            Item::Horizon(
                H::HdrCalibrate
                | H::HdrBlackLevel
                | H::HdrPeak
                | H::HdrPaperWhite
                | H::HdrUiBrightness
                | H::HdrColorBoost
                | H::HdrLook,
            ) if !out.hdr_offered() => Some("Your display or system doesn't offer HDR output."),
            Item::Horizon(
                H::HdrCalibrate
                | H::HdrBlackLevel
                | H::HdrPeak
                | H::HdrPaperWhite
                | H::HdrUiBrightness
                | H::HdrColorBoost
                | H::HdrLook,
            ) if !out.requests_hdr(s.horizon.hdr) => Some(if out.held {
                hdr_held(s)
            } else {
                "Turn HDR on to use it."
            }),
            // HDR output without the HUD's layer: a `shaders/` pack's frame (`FrameRequest`).
            Item::Horizon(H::HdrUiBrightness) if out.hdr_on() && !out.frame.hud_layer => {
                Some("The shader pack's picture is shown at Paper White.")
            }
            Item::Horizon(H::HdrColorBoost) if out.compositor_stretches() => {
                Some("In scRGB, your desktop's own color setting applies.")
            }
            Item::Horizon(H::HdrLook) if out.pack_lights => {
                Some(if out.hdr_on() && !out.frame.hud_layer {
                    "The shader pack's picture is shown at Paper White."
                } else {
                    "The shader pack lights the world. Pick it under Shaders."
                })
            }
            Item::Horizon(H::TranslucentBatching)
                if !crate::graphics::translucent_batching_offered() =>
            {
                Some("Your GPU or graphics API doesn't support it.")
            }
            Item::Horizon(H::EntityCullingPrecheck)
                if s.horizon.entity_culling != EntityCullingMode::Asynchronous =>
            {
                Some("Only applies to asynchronous entity culling.")
            }
            Item::Horizon(H::GpuCulling) => crate::graphics::gpu_culling_offer().reason(),
            // VideoSettingsScreen.tick: Max Anisotropy only works with Anisotropic filtering.
            Item::Vanilla(Opt::MaxAnisotropy) if s.file.int("textureFiltering") != 2 => {
                Some("Only with Anisotropic texture filtering.")
            }
            Item::Horizon(H::LeafCulling)
                if s.packs_override_leaves
                    .unwrap_or_else(|| !s.horizon.vanilla_models(&s.resource_packs)) =>
            {
                Some("Only with the default resource pack.")
            }
            _ => None,
        }
    }
    /// Whether it has a default to say: a value of its own that doesn't name the others
    /// (the preset), nor what this display offers (the exclusive mode).
    fn has_default(self) -> bool {
        !matches!(
            self,
            Item::Horizon(H::Preset | H::HdrCalibrate | H::ShaderPacks)
                | Item::Vanilla(Opt::ExclusiveMode)
                | Item::Benchmark(_)
        )
    }
    /// A value stepped between `<` `>`: not a tick box, a slider or a press.
    fn steps(self, s: &Settings) -> bool {
        self.switch(s).is_none()
            && self.slider(s).is_none()
            && !matches!(
                self,
                Item::Horizon(H::HdrCalibrate | H::ShaderPacks) | Item::Benchmark(_)
            )
    }
    /// On/off settings and their value.
    pub fn switch(self, s: &Settings) -> Option<bool> {
        let g = &s.horizon;
        Some(match self {
            Item::Horizon(H::CaveCulling) => g.cave_culling,
            Item::Horizon(H::OpaqueIce) => g.opaque_ice,
            Item::Horizon(H::GreedyMeshing) => g.greedy_meshing,
            Item::Horizon(H::CacheShulkerBoxes) => g.cache_shulker_boxes,
            Item::Horizon(H::CacheSigns) => g.cache_signs,
            Item::Horizon(H::CacheDecoratedPots) => g.cache_decorated_pots,
            Item::Horizon(H::CacheBells) => g.cache_bells,
            Item::Horizon(H::CacheChests) => g.cache_chests,
            Item::Horizon(H::CacheBanners) => g.cache_banners,
            Item::Horizon(H::CacheCopperGolemStatues) => g.cache_copper_golem_statues,
            Item::Horizon(H::Sky) => g.sky,
            Item::Horizon(H::Fog) => g.fog,
            Item::Horizon(H::Weather) => g.weather,
            Item::Horizon(H::AnimatedTextures) => g.animated_textures,
            Item::Horizon(H::DynamicResolution) => g.dynamic_resolution,
            Item::Horizon(H::DitherCutoutMips) => g.dither_cutout_mips,
            Item::Horizon(H::BatteryMode) => g.battery,
            Item::Horizon(H::ShadowCache) => g.shadow_cache,
            Item::Horizon(H::TranslucentBatching) => {
                g.translucent_batching && crate::graphics::translucent_batching_offered()
            }
            Item::Vanilla(Opt::Vsync) => s.vsync,
            Item::Extra(e) => return e.switch(&s.extras),
            Item::Vanilla(Opt::SmoothLighting) => s.smooth_lighting,
            Item::Vanilla(Opt::EntityShadows) => s.entity_shadows,
            Item::Vanilla(Opt::Vignette) => s.vignette,
            Item::Vanilla(Opt::Autosave) => s.autosave_indicator,
            Item::Vanilla(Opt::CutoutLeaves) => s.cutout_leaves,
            Item::Vanilla(Opt::ImprovedTransparency) => s.improved_transparency,
            _ => return None,
        })
    }
    pub fn slider(self, s: &Settings) -> Option<f32> {
        match self {
            Item::Vanilla(o) => o.slider_position(s),
            Item::Horizon(h) => h.slider(s),
            Item::Extra(_) | Item::Benchmark(_) => None,
        }
    }
    pub fn label(self, s: &Settings, out: &EffectiveOutput) -> Text {
        match self {
            // Far terrain renames the row; its value stays vanilla's `options.chunks`.
            Item::Vanilla(Opt::RenderDistance) if s.horizon.lod_distance > 0 => {
                Text::option_name_value(
                    Text::literal(lang::get("Full Detail Distance")),
                    Text::tr("options.chunks", &[&s.render_distance]),
                )
            }
            Item::Vanilla(o) => o.label(s),
            Item::Horizon(h) => h.label(s, out),
            Item::Extra(e) => Text::option_name_value(
                Text::literal(e.caption_text()),
                Text::literal(e.value(&s.extras)),
            ),
            Item::Benchmark(_) => Text::literal(lang::get(benchmark::NAME)),
        }
    }
    pub fn set_slider(self, s: &mut Settings, v: f32, out: &EffectiveOutput) {
        if !self.available() || self.blocked(s, out).is_some() {
            return;
        }
        match self {
            // Options.applyGraphicsPreset, as Video Settings' slider does it.
            Item::Vanilla(o) => crate::options_ui::set_slider(o, s, v),
            Item::Horizon(h) => h.set_slider(s, v),
            Item::Extra(_) | Item::Benchmark(_) => return,
        }
        self.touched(s);
    }
    pub fn cycle(self, s: &mut Settings, back: bool, framebuffer: [i32; 2], out: &EffectiveOutput) {
        if !self.available() || self.blocked(s, out).is_some() {
            return;
        }
        match self {
            Item::Vanilla(o) => o.cycle(s, back, framebuffer),
            Item::Horizon(h) => h.cycle(s, back, out),
            Item::Extra(e) => e.cycle(&mut s.extras, back),
            Item::Benchmark(_) => return,
        }
        self.touched(s);
    }
    /// A preset no longer describes the settings once one of them changes.
    fn touched(self, s: &mut Settings) {
        let presetless = matches!(
            self,
            Item::Extra(_)
                | Item::Horizon(
                    H::Preset
                        | H::Window
                        | H::ResolutionScale
                        | H::DynamicResolution
                        | H::TargetFps
                        | H::Antialiasing
                        | H::Upscaling
                        | H::UpscalingSharpness
                        | H::Overlay
                        | H::ScreenshotQuality
                        | H::Pacing
                        | H::PresentMode
                        | H::SimpleDistantChunks
                        | H::Workers
                        | H::ParallelTick
                        | H::FrameGeneration
                        | H::BatteryMode
                        | H::ShadowCache
                        | H::RayTracing
                        | H::GraphicsApi
                        | H::TerrainPipeline
                        | H::TranslucentBatching
                        | H::SimpleDistantDecorations
                        | H::SimpleDistantMobs
                )
                | Item::Vanilla(
                    Opt::GuiScale
                        | Opt::ExclusiveMode
                        | Opt::Vsync
                        | Opt::MaxFps
                        | Opt::Gamma
                        | Opt::InactivityFps
                        | Opt::MenuBlur
                        | Opt::ChunkFade
                        | Opt::Vignette
                        | Opt::Autosave
                        | Opt::AttackIndicator
                        | Opt::BetterGrass
                )
        );
        if !presetless {
            s.horizon.preset = Preset::Custom;
        }
    }
    pub fn slider_steps(self) -> Option<u32> {
        match self {
            Item::Vanilla(o) => o.slider_steps(),
            Item::Horizon(h) => h.slider_steps(),
            Item::Extra(_) | Item::Benchmark(_) => None,
        }
    }
    pub fn step_slider(self, s: &mut Settings, forward: bool, width: f32, out: &EffectiveOutput) {
        if !self.available() || self.blocked(s, out).is_some() {
            return;
        }
        let Some(pos) = self.slider(s) else {
            return;
        };
        let next_pos = shell::slider_step(pos, self.slider_steps(), width, forward);
        self.set_slider(s, next_pos, out);
        self.touched(s);
    }
}

/// Whether a setting is on the screen now: Upscaling only while TAA is, which does it, and the
/// exclusive mode only where it applies.
fn shown(item: Item, s: &Settings) -> bool {
    match item {
        Item::Horizon(H::Upscaling) => s.horizon.taa,
        Item::Vanilla(Opt::ExclusiveMode) => Window::of(s) == Window::Exclusive,
        Item::Extra(crate::extras::Item::Fullbright) => !s.fullbright_held,
        _ => true,
    }
}
/// A control's label as its name and its value ("Render Distance" and "12 chunks").
fn parts(item: Item, s: &Settings, out: &EffectiveOutput) -> (String, Option<String>) {
    shell::name_and_value(&item.label(s, out).plain())
}

/// A setting's row: its control, what it does (and what its chosen value does), what it costs,
/// and why it can't be used now.
fn row(setting: Setting, s: &Settings, out: &EffectiveOutput) -> Row<Item> {
    let item = setting.item;
    let (name, value) = value(item, s, out);
    let blocked = item.blocked(s, out);
    let default = (blocked.is_none() && item.has_default())
        .then(|| DEFAULTS.with(|d| self::value(item, d, out).1));
    let about = lang::get(setting.text);
    let chosen = if item == Item::Vanilla(Opt::RenderDistance) && s.render_distance > 48 {
        lang::tr(MESH_MEMORY, &[&estimated_mesh_memory_gb(s.render_distance)])
    } else {
        lang::get(description(item, s, out, setting.text))
    };
    let mut row = Row {
        agent_id: match item {
            Item::Vanilla(opt) => opt.agent_id(),
            _ => None,
        },
        chosen: (chosen != about).then_some(chosen),
        ..Row::new(item, name, value)
            .about(about)
            .cost(setting.cost)
            .blocked(blocked.map(lang::get))
    };
    if let Some(value) = default {
        row.default = Row {
            value,
            ..Row::new(item, String::new(), Value::Note)
        }
        .value_text();
    }
    row
}
/// `item`'s name and its value, as its control shows it.
fn value(item: Item, s: &Settings, out: &EffectiveOutput) -> (String, Value) {
    let (name, value) = parts(item, s, out);
    let value = match (item.switch(s), item.slider(s)) {
        (Some(on), _) => Value::Switch(on),
        (None, Some(position)) => Value::Slider {
            position,
            steps: item.slider_steps(),
            text: value.unwrap_or_default(),
        },
        _ => value.map_or(Value::Press, Value::Choice),
    };
    (name, value)
}
thread_local! {
    /// What a fresh `options.txt` and `horizon-graphics.txt` have, for the strip to say.
    static DEFAULTS: Settings = Settings::default();
}
/// The presets side by side, each saying what it sets the costliest options to.
fn preset_segments(s: &Settings, out: &EffectiveOutput) -> Segments {
    const SHOWN: [Item; 5] = [
        Item::Vanilla(Opt::RenderDistance),
        Item::Horizon(H::LodDistance),
        Item::Vanilla(Opt::Clouds),
        Item::Vanilla(Opt::Particles),
        Item::Vanilla(Opt::EntityDistance),
    ];
    let choices = PRESETS.map(|preset| {
        let mut set = s.clone();
        select_preset(&mut set, preset);
        let about = SHOWN.map(|item| item.label(&set, out).plain()).join(", ");
        (lang::get(preset.label()), about)
    });
    Segments {
        choices: choices.into(),
        picked: PRESETS.iter().position(|&p| p == s.horizon.preset),
    }
}
/// The rows that show every choice side by side, and those choices: the preset, the GUI scales this
/// window has room for (Auto first) and the window.
fn segments(
    item: Item,
    s: &Settings,
    framebuffer: [i32; 2],
    out: &EffectiveOutput,
) -> Option<Segments> {
    match item {
        Item::Horizon(H::Preset) => Some(preset_segments(s, out)),
        Item::Horizon(H::Window) => Some(Segments {
            choices: Window::ALL
                .map(|w| (lang::get(w.label()), lang::get(w.about())))
                .into(),
            picked: Window::ALL.iter().position(|&w| w == Window::of(s)),
        }),
        Item::Vanilla(Opt::GuiScale) => {
            let max = crate::window::calculate_scale(framebuffer, 0, s.force_unicode) as u32;
            let choices = (0..=max).map(|scale| match scale {
                0 => Text::tr("options.guiScale.auto", &[]).plain(),
                n => n.to_string(),
            });
            let about = lang::get("Size of menus and the HUD.");
            Some(Segments {
                choices: choices.map(|c| (c, about.clone())).collect(),
                picked: (s.gui_scale <= max).then_some(s.gui_scale as usize),
            })
        }
        _ => None,
    }
}
/// The presets to pick; Custom is what any other mix is.
const PRESETS: [Preset; 5] = [
    Preset::FullPerformance,
    Preset::Performance,
    Preset::Balanced,
    Preset::Quality,
    Preset::Ultra,
];

/// The vanilla rows `options.txt` keeps as it read them, not in `Settings`' own fields.
const FILE_KEYS: [&str; 3] = [
    "exclusiveFullscreen",
    "textureFiltering",
    "maxAnisotropyBit",
];

/// What the screen's rows read from the settings: what its rows change,
/// and what changes beside the screen (fullscreen, the language, the display's modes). A test
/// changes every row and checks this reads the change.
fn read(s: &Settings) -> impl std::fmt::Debug + '_ {
    let distances = (
        s.render_distance,
        s.simulation_distance,
        s.cloud_range,
        s.weather_radius,
        s.entity_distance,
        s.biome_blend,
    );
    let frames = (
        s.gamma,
        s.gui_scale,
        s.vsync,
        s.max_fps,
        &s.inactivity_fps_limit,
        s.menu_blur,
        s.chunk_fade,
        s.prioritize_chunk_updates,
    );
    let picture = (
        s.attack_indicator,
        s.autosave_indicator,
        &s.clouds,
        s.particles,
        s.smooth_lighting,
        s.entity_shadows,
        s.vignette,
        s.mipmap_levels,
        s.cutout_leaves,
        s.improved_transparency,
        &s.graphics_preset,
        s.better_grass_mode(),
    );
    let window = (
        s.fullscreen,
        &s.video_modes,
        &s.file.fullscreen_resolution,
        FILE_KEYS.map(|key| s.file.get(key)),
        &s.language,
        s.force_unicode,
    );
    (&s.horizon, &s.extras, distances, frames, picture, window)
}

/// Horizon's graphics screen on the settings shell (`settings_shell`): its pages and rows from
/// [`rows`], and what pressing them does.
#[derive(Default)]
pub struct GraphicsScreen {
    /// The window's size in pixels, which a vanilla row's step can need (the fullscreen
    /// resolution) and the GUI scales to pick from do: the options screen sets it before each
    /// input and draw.
    pub(crate) framebuffer: [i32; 2],
    /// The output of the renderer the settings are drawn for (`OptionsUi::draw_background`), handed in
    /// each time the screen is reached.
    pub(crate) output: EffectiveOutput,
    pub(crate) benchmark: Option<std::sync::Arc<BenchmarkView>>,
}

impl Screen for GraphicsScreen {
    type Page = Page;
    type Row = Item;
    fn title(&self) -> &'static str {
        TITLE
    }
    /// The rows read the settings, and what the device and display offer.
    fn stamp(&self, s: &Settings) -> u64 {
        use crate::graphics as g;
        let offers = (
            self.output,
            g::translucent_batching_offered(),
            g::gpu_culling_offer(),
            g::mesh_pipeline_offer(),
            g::mesh_pipeline_auto_pick(),
            // What the OS reports, not whether it reports something: a reason that changes without a
            // moment of nothing (the saver, then the CPU's heat) has to rebuild the sheets too.
            os_limit(),
        );
        shell::stamp_of(&(
            read(s),
            s.fullbright_held,
            &s.running_pack,
            s.packs_override_leaves,
            offers,
            self.framebuffer,
            self.benchmark.as_ref().map(std::sync::Arc::as_ptr),
        ))
    }
    fn sheets(&self, s: &Settings) -> Vec<Sheet<Page, Item>> {
        let sheet = |(page, groups): (Page, Vec<(&'static str, Vec<Setting>)>)| Sheet {
            id: page,
            name: lang::get(page.name()),
            about: lang::get(page.about()),
            // What the machine is doing is no setting of this screen: when the OS itself limits
            // the machine, the page that sells power use says what, before the player blames a
            // switch for it.
            warning: (page == Page::Performance)
                .then(os_limit)
                .flatten()
                .map(lang::get),
            groups: groups
                .into_iter()
                .map(|(name, settings)| Group {
                    name,
                    rows: settings
                        .into_iter()
                        .filter(|r| shown(r.item, s))
                        .map(|r| Row {
                            segments: segments(r.item, s, self.framebuffer, &self.output),
                            ..row(r, s, &self.output)
                        })
                        .collect(),
                })
                .collect(),
            listed: true,
            heading: None,
        };
        rows()
            .into_iter()
            .map(sheet)
            .chain(self.benchmark.iter().map(benchmark::sheet))
            .collect()
    }
    fn press(&mut self, s: &mut Settings, item: Item, back: bool) -> Vec<Output> {
        match item {
            Item::Benchmark(BenchmarkRow::Action(action)) => {
                vec![Output::Event(Event::GraphicsBenchmark(action))]
            }
            Item::Benchmark(_) => Vec::new(),
            Item::Horizon(H::HdrCalibrate) if setup(s, &self.output) == Setup::Changed => {
                s.horizon.hdr_peak = 0;
                s.horizon.hdr_paper_white = 0;
                vec![Output::Event(Event::Changed)]
            }
            Item::Horizon(H::HdrCalibrate) => vec![Output::Push(OptionsPage::HdrCalibration)],
            // The list of either kind, as the Shaders page opens it from anywhere.
            Item::Horizon(H::ShaderPacks) => {
                s.shader_options = None;
                vec![
                    Output::Event(Event::ListShaderPacks),
                    Output::Event(Event::OpenShaderOptions),
                    Output::Push(OptionsPage::ShaderPacks),
                ]
            }
            _ => {
                item.cycle(s, back, self.framebuffer, &self.output);
                vec![Output::Event(Event::Changed)]
            }
        }
    }
    fn pick(&mut self, s: &mut Settings, item: Item, index: usize) -> Vec<Output> {
        match item {
            Item::Horizon(H::Preset) => select_preset(s, PRESETS[index]),
            Item::Horizon(H::Window) => Window::ALL[index].set(s),
            Item::Vanilla(Opt::GuiScale) => s.gui_scale = index as u32,
            _ => {}
        }
        vec![Output::Event(Event::Changed)]
    }
    fn slide(&mut self, s: &mut Settings, item: Item, position: f32) {
        item.set_slider(s, position, &self.output);
    }
    /// With the "Scroll wheel changes settings" extra, the wheel steps a value between `<` `>`
    /// (up goes back); a slider and a tick box leave it to scroll the list.
    fn wheel_step(&mut self, s: &mut Settings, item: Item, back: bool) -> Option<Vec<Output>> {
        item.steps(s).then(|| {
            item.cycle(s, back, self.framebuffer, &self.output);
            vec![
                Output::Event(Event::ButtonClick),
                Output::Event(Event::Changed),
            ]
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "graphics_ui_hdr_tests.rs"]
mod hdr_tests;
