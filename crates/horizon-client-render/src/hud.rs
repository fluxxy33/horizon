//! 2D overlay: one atlas holding GUI sprites, the bitmap font, item and block
//! textures, and a batch of textured quads in GUI pixels (vanilla's automatic
//! GUI scale is applied when drawing).
use crate::{Result, resource_source::ResourceSource};
use horizon_assets::animation::AnimationMetadata;
use smallvec::SmallVec;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};
use wgpu::util::DeviceExt;

pub use model_reducing::set_mod_namespaces;
use model_reducing::{
    MAX_ATLAS_TEXELS, decode_sizes, full_size_sprites, halved_times, mod_namespaces,
    reducible_model_sprites, scaled,
};

mod animate;
#[cfg(test)]
mod atlas_32x_tests;
#[cfg(test)]
mod atlas_limit_tests;
pub mod cit_glint;
mod clip_corner;
pub mod decode_cache;
pub mod dynamic_textures;
mod gui_sprite;
pub use gui_sprite::gui_id;
#[cfg(test)]
mod material_name_tests;
mod menu_pictures;
mod model_reducing;
mod pack_text;
pub mod pictures;
pub(crate) mod sprite_modifiers;
mod tint;
pub use tint::{multiply_abgr, rgba};

/// A sprite's atlas region, and its size in GUI pixels: the size of the
/// default resources' texture of that name, whatever the resolution of the
/// pack that replaced it (vanilla's GUI code draws in those units: `blit`
/// divides by the texture size it is given, sprites by their `gui.scaling`
/// size). Textures the default resources lack keep their own size.
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
    pub w: u32,
    pub h: u32,
}
impl Rect {
    /// The region's size in texels of an atlas this large.
    pub fn texels(&self, (width, height): (u32, u32)) -> (u32, u32) {
        (
            ((self.u1 - self.u0) * width as f32).round() as u32,
            ((self.v1 - self.v0) * height as f32).round() as u32,
        )
    }
}
/// `TextureMetadataSection`'s `blur` and `clamp`: how vanilla samples a
/// standalone texture (`ReloadableTexture.setSampler`: linear rather than
/// nearest filtering, clamp-to-edge rather than repeat addressing).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextureFlags {
    pub blur: bool,
    pub clamp: bool,
}
impl TextureFlags {
    /// The `texture` section of a `.png.mcmeta` file, if it sets either flag.
    pub fn from_mcmeta(json: &str) -> Option<Self> {
        let meta: serde_json::Value = crate::packs::first_json(json.as_bytes()).ok()?;
        let section = meta.get("texture")?;
        let flag = |key| section.get(key).and_then(serde_json::Value::as_bool) == Some(true);
        let flags = Self {
            blur: flag("blur"),
            clamp: flag("clamp"),
        };
        (flags != Self::default()).then_some(flags)
    }
    /// Strict `TextureMetadataSection` parse for standalone textures: returns `None` when
    /// the `.mcmeta` is not a JSON object or its `texture` section is malformed.
    pub fn parse_mcmeta(bytes: &[u8]) -> Option<Self> {
        let meta: serde_json::Value = crate::packs::first_json(bytes).ok()?;
        let obj = meta.as_object()?;
        let Some(section) = obj.get("texture") else {
            return Some(Self::default());
        };
        let section = section.as_object()?;
        let blur = match section.get("blur") {
            None => false,
            Some(v) => v.as_bool()?,
        };
        let clamp = match section.get("clamp") {
            None => false,
            Some(v) => v.as_bool()?,
        };
        Some(Self { blur, clamp })
    }
}

/// `MissingTextureAtlasSprite.generateMissingImage` / `TextureContents.createMissing`:
/// 16x16 RGBA8, magenta and black quarters.
pub(crate) fn missing_image() -> Vec<u8> {
    (0..256)
        .flat_map(|i| match (i / 16 < 8) ^ (i % 16 < 8) {
            true => [248, 0, 248, 255],
            false => [0, 0, 0, 255],
        })
        .collect()
}
pub struct HudAtlas {
    pictures: std::sync::Mutex<pictures::Cache>,
    /// Identity of this packed atlas, used to invalidate cached model UV data
    /// even when a resource reload places sprites at the same coordinates.
    /// Client mods' dynamic textures (`dynamic_textures`) add and remove
    /// sprites without changing it.
    pub revision: u64,
    /// RGBA8, `width` by `height`, as built: empty once `pack_pixels` has
    /// compressed them (read them through `pixels()`).
    pub pixels: Vec<u8>,
    /// `pixels` compressed (lz4) on a thread of its own once the renderer
    /// has uploaded them: only rebuilding a renderer reads them again.
    packed: Option<Arc<OnceLock<Vec<u8>>>>,
    /// The width each Standard Galactic letter uses in `font/ascii_sga`'s
    /// cell, by ASCII code (the enchanting table's text), read when built.
    pub galactic_widths: [u16; 128],
    pub width: u32,
    pub height: u32,
    pub sprites: HashMap<String, Rect>,
    /// GUI sprites published by `minecraft:gui` (`assets/minecraft/atlases/gui.json`, including
    /// mod sprite sources), keyed by canonical GUI id (`container/slot`, `mymod:panel`): `Some`
    /// for a live sprite, `None` for one removed by a filter/`Remove` or whose origin failed.
    pub gui_sprites: HashMap<String, Option<Rect>>,
    /// The controller art filtered to the size a view at GUI scale 1 shows it, by the
    /// sprite it belongs to: the packed art is twice the
    /// drawn size, so scale 2 samples it whole while scale 1 would halve it again and
    /// nearest sampling would drop a pack art's thin strokes.
    pub at_scale_one: HashMap<String, Rect>,
    /// Resolved player-profile names and UUIDs for inline head components.
    pub object_skins: HashMap<String, String>,
    pub object_skins_revision: u64,
    /// Sprites with a 0 < alpha < 255 texel (`SpriteContents.transparency().hasTranslucent`),
    /// which puts their particles on vanilla's translucent layer.
    pub translucent: HashSet<String>,
    /// Sprites whose `.png.mcmeta` sets `blur` or `clamp`; the others
    /// sample as vanilla's defaults (nearest, repeat).
    pub flags: HashMap<String, TextureFlags>,
    /// Every animated block or item sprite the atlas packs: its atlas rect
    /// and the mcmeta-driven frame list, re-uploaded into the rect as the
    /// frames turn (vanilla's stitched atlas animates all of these).
    pub sprite_animations: Vec<(Rect, crate::sprites::SpriteAnimation)>,
    /// The default font (bitmap sheets in this atlas, unifont rasterized on demand).
    pub font: crate::font::Font,
    /// `misc/enchanted_glint_item` as its own image: vanilla's `GlintSampler`
    /// repeats it per pixel, which one sprite inside this atlas cannot.
    pub glint: (Vec<u8>, u32, u32),
    /// `misc/enchanted_glint_armor`, the armour layers' `GlintSampler`.
    pub glint_armor: (Vec<u8>, u32, u32),
    pub text_shaders: crate::gfx::core_text::TextShaders,
    pub(crate) model_shaders: crate::gfx::core_models::ModelShaders,
    /// A resource pack's own `core/rendertype_lines` shader for the block outline, translated;
    /// none draws the outline natively.
    pub lines_shader: Option<std::sync::Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/sky` and `core/stars`, when a pack replaces them.
    pub sky_shader: Option<std::sync::Arc<crate::core_shader::CoreProgram>>,
    pub stars_shader: Option<std::sync::Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/position_color` (`RenderPipelines.SUNRISE_SUNSET`).
    pub sunrise_shader: Option<Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/position_tex_color` on the underwater overlay
    /// (`RenderPipelines.BLOCK_SCREEN_EFFECT`, `gfx::core_water`).
    pub water_shader: Option<Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/gui` (`RenderPipelines.GUI` and its blend variants).
    pub gui_shader: Option<Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/lightmap`, which draws the lightmap texture in place of the CPU
    /// formula (`RenderPipelines.LIGHTMAP`).
    pub lightmap_shader: Option<std::sync::Arc<crate::core_shader::CoreProgram>>,
    /// The packs' `core/position_tex_color` (`RenderPipelines.GUI_TEXTURED`).
    pub blit_shader: Option<std::sync::Arc<crate::core_shader::CoreProgram>>,
    /// The packs' Polytone screen sprite modifiers.
    pub sprite_modifiers: std::sync::Arc<sprite_modifiers::SpriteModifiers>,
    /// The packs' OptiFine random entity textures, whose variants this atlas packs.
    pub random_textures: horizon_optifine::random_textures::RandomTextures,
    /// Their emissive overlays (`_e`), packed here too.
    pub emissive: std::sync::Arc<horizon_optifine::emissive::Emissive>,
    /// ETF's blinking frames (`_blink`), packed here too.
    pub blinks: horizon_optifine::blink::Blinks,
    /// Of the shared atlas's textures, their LabPBR normal and specular maps as paged maps
    /// (`paged_maps.rs`), read while loading for shader packs (`sprites::labpbr_maps`).
    pub material_maps: std::sync::Arc<[Option<crate::paged_maps::PagedMap>; 2]>,
    /// The rain's and the snow's visible streaks (`weather::atlas_streaks`), read when built.
    pub(crate) weather_streaks: [Option<Vec<[u32; 4]>>; 2],
    /// The white texel flat fills sample (also `hud_kit::shapes`).
    pub(crate) white: Rect,
    /// Standalone sprite handles for inline text objects, separate from atlas UVs.
    pub dynamic_sprites: HashMap<String, u32>,
    /// Sampled palette of vanilla 26.3's `gui/title/edition` when Horizon
    /// rebuilt it as "RUST EDITION"; `None` when a resource pack supplied its own.
    pub edition_palette: Option<crate::title_edition::Palette>,
}
/// Atlas rows reserved for glyphs rasterized at run time.
pub const GLYPH_ROWS: u32 = 512;
/// The largest atlas side of the GPUs Horizon runs on: Apple silicon, RADV and
/// Intel allow 16384; NVIDIA 32768. Also the side the atlas falls back to until
/// a renderer has opened (a headless test), before the device's own limit is
/// noted.
pub const MAX_ATLAS_SIZE: u32 = 16384;
/// The largest atlas side Horizon ever lays out, whatever a device reports:
/// NVIDIA's 32768 `max_texture_dimension_2d` (a 32768² RGBA atlas is 4 GiB).
/// A device reporting more than that is absurd, and is capped here.
pub const MAX_ATLAS_SIDE: u32 = 32768;
/// The most RGBA bytes the atlas may take, whatever side the device allows: it is built in
/// memory and then held again by the GPU, and a 32768² one would be 4 GiB. 1 GiB is a full
/// [`MAX_ATLAS_SIZE`] atlas, what was already uploaded before: no out-of-memory error scope
/// surrounds the texture's creation, so a larger one would end the game on a small GPU.
const MAX_ATLAS_BYTES: usize = 1 << 30;
/// The RGBA bytes of a `width` x `height` atlas. None past [`MAX_ATLAS_BYTES`].
fn atlas_bytes(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
        .filter(|&bytes| bytes <= MAX_ATLAS_BYTES)
}
/// The opened device's `max_texture_dimension_2d`, noted by `Renderer::new`
/// (`gfx.rs`): a resource load runs on its own threads and reads it here, as it
/// reads the adapter's sprite arrays there. Until a renderer has opened (a
/// headless test), [`MAX_ATLAS_SIZE`].
static ATLAS_TEXTURE_LIMIT: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(MAX_ATLAS_SIZE);
/// `gpu_limit` as an atlas side: at least a texel, at most [`MAX_ATLAS_SIDE`].
fn clamp_atlas_limit(gpu_limit: u32) -> u32 {
    gpu_limit.clamp(1, MAX_ATLAS_SIDE)
}
/// Note the device's texture limit for the atlases built from now on
/// (`Renderer::new`, before it wakes the loads waiting for its adapter).
pub(crate) fn note_atlas_limit(gpu_limit: u32) {
    ATLAS_TEXTURE_LIMIT.store(
        clamp_atlas_limit(gpu_limit),
        std::sync::atomic::Ordering::Relaxed,
    );
}
/// The largest atlas side a pack may lay out: the GPU's limit, at most
/// [`MAX_ATLAS_SIDE`].
pub fn atlas_limit() -> u32 {
    clamp_atlas_limit(ATLAS_TEXTURE_LIMIT.load(std::sync::atomic::Ordering::Relaxed))
}
/// 128x128 atlas slots for map textures. A lobby paints its signs as walls of
/// framed maps, so the pool holds a wall; too few slots re-upload every map
/// every frame. 26.3's `MapTextureManager` keeps a texture per map instead.
pub const MAP_SLOTS: usize = 256;
/// The atlas sprite of map slot `slot` (`horizon/map{slot}`), named once:
/// every map shown asks for its slot's each frame.
pub fn map_slot_sprite(slot: usize) -> Option<&'static str> {
    static NAMES: std::sync::LazyLock<Vec<String>> =
        std::sync::LazyLock::new(|| (0..MAP_SLOTS).map(|i| format!("horizon/map{i}")).collect());
    NAMES.get(slot).map(String::as_str)
}
/// The atlas slot the minimap extra draws into.
pub const MINIMAP_SPRITE: &str = "horizon/minimap";
/// A mod's own image (`mod_image`), drawn with `native_sprite`; big
/// enough for a world map's 1024 blocks at a block a pixel.
pub const MOD_IMAGE_SPRITE: &str = "horizon/modimage";
pub const MOD_IMAGE_SIZE: u32 = 1024;
/// Atlas slots for downloaded player skins (`skins/<sha1>`), 64x64 each.
/// Vanilla registers a texture per skin. Here the slots are shared
/// (`skins::SkinSlots`): skins drawn in the last frame keep theirs, and a
/// skin past them shows the default skin until a slot frees up.
pub const SKIN_SLOTS: usize = 128;
/// Reused by the visible rows of the classic world selector.
pub const WORLD_ICON_SLOTS: usize = 32;
/// Atlas slots for the pack icons on the pack screen, one per icon drawn
/// (`PackSelectionScreen.loadPackIcon` registers a texture per pack): two lists
/// of 36-pixel rows at GUI scale 2 on a 4K screen still fit.
pub const PACK_ICON_SLOTS: usize = 64;
/// A pack icon slot's side: vanilla's own icons are 128x128.
pub const PACK_ICON_SIZE: u32 = 128;
/// Atlas slots for armour trim textures made at run time (`trims`), each the
/// size of the largest trim texture.
pub const TRIM_SLOTS: usize = 32;
pub fn decode(path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    decode_bytes(&horizon_core::prepared_files::read(path)?)
}
/// The image formats [`decode_image_bytes`] reads, told apart by their own
/// leading bytes rather than by a file name: what a server sends has no name,
/// and a name would not be trustworthy anyway.
///
/// The game's own resources are PNG throughout, and so are a resource pack's
/// (vanilla's `NativeImage.read` takes PNG only), so [`decode_bytes`] stays
/// PNG-only. WebP and JPEG are for images fetched from the network (Modrinth
/// project icons in the resource pack browser), which are commonly either.
enum ImageFormat {
    Png,
    /// `RIFF....WEBP`.
    WebP,
    /// Starts with the SOI marker `FF D8`.
    Jpeg,
}

impl ImageFormat {
    /// The format `data` begins with, or `None` for anything else.
    fn sniff(data: &[u8]) -> Option<Self> {
        const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        if data.starts_with(&PNG_MAGIC) {
            return Some(Self::Png);
        }
        if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
            return Some(Self::WebP);
        }
        if data.starts_with(&[0xFF, 0xD8]) {
            return Some(Self::Jpeg);
        }
        None
    }
}

/// The most pixels a fetched image may claim: its header alone sizes the
/// buffer, and a hostile one could ask for gigabytes. 4096 x 4096 RGBA is 64 MiB.
const MAX_FETCHED_PIXELS: u64 = 4096 * 4096;

fn check_fetched_size(width: u64, height: u64) -> Result<()> {
    if width * height > MAX_FETCHED_PIXELS {
        return Err(format!("a {width}x{height} image is too large to decode").into());
    }
    Ok(())
}

/// A WebP image as RGBA8. Still frames and animations both decode; an
/// animation gives its first frame, as an animated PNG would.
fn decode_webp(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder =
        image_webp::WebPDecoder::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
    let (width, height) = decoder.dimensions();
    check_fetched_size(u64::from(width), u64::from(height))?;
    // Four bytes a pixel whether or not the image carries alpha: the caller
    // always wants RGBA.
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    if decoder.has_alpha() {
        decoder.read_image(&mut rgba).map_err(|e| e.to_string())?;
    } else {
        let mut rgb = vec![0u8; (width as usize) * (height as usize) * 3];
        decoder.read_image(&mut rgb).map_err(|e| e.to_string())?;
        for (out, pixel) in rgba
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(rgb.as_chunks::<3>().0)
        {
            out.copy_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
        }
    }
    Ok((width, height, rgba))
}

/// A JPEG image as RGBA8. JPEG has no alpha, so every pixel is opaque.
fn decode_jpeg(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let mut decoder = zune_jpeg::JpegDecoder::new(data);
    // The size comes from the headers, before any pixel buffer is made.
    decoder.decode_headers().map_err(|e| e.to_string())?;
    let info = decoder.info().ok_or("the JPEG states no size")?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    check_fetched_size(u64::from(width), u64::from(height))?;
    let pixels = decoder.decode().map_err(|e| e.to_string())?;
    let count = (width as usize) * (height as usize);
    // The decoder gives RGB for a colour image and one byte a pixel for a
    // greyscale one; both become RGBA here.
    let channels = pixels.len().checked_div(count).unwrap_or(0);
    let mut rgba = Vec::with_capacity(count * 4);
    match channels {
        3 => {
            for p in pixels.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
        1 => {
            for p in &pixels {
                rgba.extend_from_slice(&[*p, *p, *p, 255]);
            }
        }
        _ => return Err("the JPEG decoded to an unexpected channel count".into()),
    }
    Ok((width, height, rgba))
}

/// An image fetched from the network (PNG, WebP or JPEG) as RGBA pixels. WebP
/// and JPEG go to their own decoders; anything else goes to the PNG reader, so
/// its error is the one reported.
pub fn decode_image_bytes(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    match ImageFormat::sniff(data) {
        Some(ImageFormat::WebP) => decode_webp(data),
        Some(ImageFormat::Jpeg) => decode_jpeg(data),
        // A PNG's IHDR states the size before the decoder sizes its pixel
        // buffer, so it is checked there like the WebP and JPEG headers: the
        // PNG reader alone would trust the header and allocate it.
        Some(ImageFormat::Png) | None => {
            if let Some((width, height)) = png_bytes_size(data) {
                check_fetched_size(u64::from(width), u64::from(height))?;
            }
            decode_bytes(data)
        }
    }
}

/// A PNG in memory as RGBA pixels.
pub fn decode_bytes(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let (mut reader, mut bytes) = read_png(data)?;
    let info = reader.next_frame(&mut bytes)?;
    let channels = info.color_type.samples();
    let mut rgba = Vec::with_capacity(info.width as usize * info.height as usize * 4);
    for p in bytes[..info.buffer_size()].chunks_exact(channels) {
        rgba.extend(match channels {
            4 => [p[0], p[1], p[2], p[3]],
            3 => [p[0], p[1], p[2], 255],
            2 => [p[0], p[0], p[0], p[1]],
            _ => [p[0], p[0], p[0], 255],
        });
    }
    Ok((info.width, info.height, rgba))
}
/// The most texels of OptiFine random entity variants and custom entity models' textures the
/// entity atlas packs: 2048 rows of its 4096, which keeps the default atlas (4096x5120) under
/// the 8192 rows many GPUs take.
const RANDOM_TEXELS: u64 = 4096 * 2048;
/// The images beside the textures the atlas walks (random variants, custom entity models'
/// textures) and their `overlays` the atlas packs: random variants first, then the custom
/// entity models' textures (`cem`), then every overlay, by name within each, while their sizes
/// add up to at most `budget` texels. A full budget drops glows before looks, and a model's
/// texture before a variant that already drew.
fn budgeted<'a>(
    source: &ResourceSource,
    shadow: Option<&ResourceSource>,
    named: &HashMap<String, String>,
    files: impl Iterator<Item = &'a String>,
    overlays: &HashSet<String>,
    cem: &HashSet<String>,
    budget: u64,
) -> HashSet<String> {
    let mut files: Vec<&String> = files.collect();
    files.sort_by_key(|p| (overlays.contains(*p), cem.contains(*p), *p));
    within_budget(source, shadow, named, &files, budget)
}
/// The CEM folder textures that budget as model textures: every one of `cem` except the
/// companions paired beside them (`companions`, the blink frames and emissive overlays the
/// scans found), which budget with the overlays instead and so never push a model's own
/// texture out. A texture whose name ends in the emissive suffix with no base beside it is
/// no companion anyone paired, so it stays a model texture.
fn cem_base_textures(cem: &[(String, String)], companions: &HashSet<String>) -> HashSet<String> {
    cem.iter()
        .map(|(path, _)| path.clone())
        .filter(|path| !companions.contains(path))
        .collect()
}
/// The companion files of the `named` textures `kept` dropped, walked and named alike: each
/// dropped texture's own file, its blink frames and the emissive overlay of each. A companion
/// in `kept` leaves with its base, and its own companions leave with it. A named file is an
/// orphan only when the scans paired it (`companions`): a model texture or variant whose name
/// merely looks like a companion's stays with the budget's verdict.
fn orphaned_companions(
    named: &HashMap<String, String>,
    companions: &HashSet<String>,
    kept: &HashSet<String>,
    suffix: &str,
) -> HashSet<String> {
    let png = format!("{suffix}.png");
    let mut dropped: Vec<_> = named.keys().filter(|p| !kept.contains(*p)).collect();
    let mut orphans = HashSet::new();
    while let Some(path) = dropped.pop() {
        let Some(stem) = path.strip_suffix(".png") else {
            continue;
        };
        for frame in ["", "_blink", "_blink2"] {
            for child in [format!("{stem}{frame}.png"), format!("{stem}{frame}{png}")] {
                if named.contains_key(&child) && !companions.contains(&child) {
                    continue;
                }
                // Visit each kept companion once to find its own companions.
                let next = kept.get(&child);
                if orphans.insert(child)
                    && let Some(next) = next
                {
                    dropped.push(next);
                }
            }
        }
    }
    orphans
}
/// The widest image `pack` puts in the atlas, but GUI sprites (and fonts, which may be taller).
const MAX_PACKED_WIDTH: u32 = 1024;
/// The tallest image `pack` puts in the atlas, but GUI sprites and fonts.
const MAX_PACKED_HEIGHT: u32 = 512;
/// Whether `pack` takes an image of this size (but GUI sprites and fonts).
fn fits_packed(w: u32, h: u32) -> bool {
    w <= MAX_PACKED_WIDTH && h <= MAX_PACKED_HEIGHT
}
/// Whether a block or item model can draw the sprite `name`: vanilla's blocks and items atlases
/// stitch such a texture at any size, and world item models draw from this atlas.
fn model_texture(name: &str) -> bool {
    let path = name.split_once(':').map_or(name, |(_, path)| path);
    path.starts_with("item/") || path.starts_with("block/")
}
/// The size `pack` gives a texture, from its header and `.mcmeta` alone: an animated strip's
/// first frame (as `first_frame` cuts it), a still image whole; and whether it is animated.
/// `None` when it can't be read.
fn packed_size(source: &ResourceSource, path: &str) -> Option<((u32, u32), bool)> {
    let (w, h) = png_size(source, path)?;
    let mcmeta = source.read_to_string(&format!("{path}.mcmeta")).ok();
    let Some(animation) = animation_of(mcmeta.as_deref()) else {
        return Some(((w, h), false));
    };
    Some((
        strip_frame_size(w, h, Some(&animation)).map_or((w, h), |(fw, fh)| {
            let side = fw.max(fh);
            (side, side)
        }),
        true,
    ))
}
/// The `files` (in order) whose packed sizes add up to at most `budget` texels. One `pack`
/// refuses for its size costs nothing, and one that would pass the budget is left out
/// without charging it, so smaller ones after it still fit. The size gate is `decode_one`'s:
/// a shadowed default's size (`gui_size`, read from `shadow`, as `decode_one` reads it) when
/// the file at `named[file]` has one, the packed size otherwise; the charge is the packed size.
fn within_budget(
    source: &ResourceSource,
    shadow: Option<&ResourceSource>,
    named: &HashMap<String, String>,
    files: &[&String],
    budget: u64,
) -> HashSet<String> {
    let mut texels = 0u64;
    files
        .iter()
        .filter(|p| {
            let ((w, h), animated) = packed_size(source, p).unwrap_or(((0, 0), false));
            let name = named.get(p.as_str());
            let particle =
                name.is_some_and(|n| n.starts_with("particle/") || n.contains(":particle/"));
            let (gw, gh) = if particle {
                (0, 0)
            } else {
                shadow
                    .and_then(|s| {
                        png_size(
                            s,
                            &crate::atlas_sources::texture_resource(name?, "textures"),
                        )
                    })
                    .map(|(dw, dh)| {
                        if animated {
                            let side = dw.min(dh);
                            (side, side)
                        } else {
                            (dw, dh)
                        }
                    })
                    .filter(|&size| size != (w, h))
                    .unwrap_or((w, h))
            };
            let gui = name.is_some_and(|n| is_gui_sprite(n));
            let font = name.is_some_and(|n| n.starts_with("font/")) && gw <= MAX_PACKED_WIDTH;
            if !(gui || font || fits_packed(gw, gh)) {
                return false;
            }
            match texels
                .checked_add(u64::from(w) * u64::from(h))
                .filter(|&total| total <= budget)
            {
                Some(total) => {
                    texels = total;
                    true
                }
                None => false,
            }
        })
        .map(|p| (*p).clone())
        .collect()
}
/// A PNG's width and height from its first 24 bytes (`IHDR`), before any
/// pixel buffer is made.
pub fn png_bytes_size(data: &[u8]) -> Option<(u32, u32)> {
    let header = data.get(..24)?;
    if header[..8] != *b"\x89PNG\r\n\x1a\n" || header[12..16] != *b"IHDR" {
        return None;
    }
    let field = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap_or_default());
    Some((field(16), field(20)))
}
/// A pack PNG's reader, set to give 8-bit samples, and the zeroed buffer its `next_frame` fills;
/// an error when the header claims more pixels than any texture it could fill. The PNG reader
/// trusts the header and leaves this buffer to its caller, so a pack file of a few dozen bytes
/// could otherwise ask for gigabytes and end the game. The header is checked before `read_info`,
/// whose own row-size arithmetic trusts it too. Only the pixel count is bounded, by a full
/// [`MAX_ATLAS_SIZE`] atlas (1 GiB of RGBA): a sheet may be far longer than any texture side
/// (an animation strip of small frames), so sides are checked on what is cut from it.
pub(crate) fn read_png<B: AsRef<[u8]>>(
    bytes: B,
) -> std::result::Result<(png::Reader<std::io::Cursor<B>>, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // As stb_image, which never checks chunk CRCs: packs ship PNGs with wrong ones.
    decoder.ignore_checksums(true);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let (width, height) = decoder
        .read_header_info()
        .map_err(|e| e.to_string())?
        .size();
    check_png_size(width, height)?;
    let reader = decoder.read_info().map_err(|e| e.to_string())?;
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| format!("a {width}x{height} PNG exceeds the decoder's limits"))?;
    Ok((reader, vec![0; size]))
}
fn check_png_size(width: u32, height: u32) -> std::result::Result<(), String> {
    let atlas = u64::from(MAX_ATLAS_SIZE);
    if u64::from(width) * u64::from(height) > atlas * atlas {
        return Err(format!(
            "a {width}x{height} PNG is larger than any texture it could fill"
        ));
    }
    Ok(())
}
/// A PNG whose header claims `width` x `height` RGBA pixels and whose image data is empty: a
/// few dozen bytes that ask a decoder to reserve memory for every claimed pixel.
#[cfg(test)]
pub(crate) fn claimed_size_png(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let start = png.len();
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let crc = crc32(&png[start..]);
        png.extend_from_slice(&crc.to_be_bytes());
    };
    let mut ihdr = [0; 13];
    ihdr[..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    // 8 bits a channel, RGBA, no interlace.
    ihdr[8] = 8;
    ihdr[9] = 6;
    chunk(b"IHDR", &ihdr);
    // An empty zlib stream.
    chunk(b"IDAT", &[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
    chunk(b"IEND", &[]);
    png
}
/// A real `width` x `height` RGBA PNG, every pixel opaque grey.
#[cfg(test)]
pub(crate) fn grey_png(width: u32, height: u32) -> Vec<u8> {
    let mut encoded = Vec::new();
    let mut encoder = png::Encoder::new(&mut encoded, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let pixels = [128, 128, 128, 255].repeat(width as usize * height as usize);
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    encoded
}
/// A PNG's width and height, from its header alone.
fn png_size(source: &ResourceSource, path: &str) -> Option<(u32, u32)> {
    png_bytes_size(&source.read_head(path, 24).ok()?)
}
fn walk(source: &ResourceSource, directory: &str, out: &mut Vec<String>) {
    out.extend(
        source
            .list(&format!("{directory}/"))
            .into_iter()
            .filter(|name| name.ends_with(".png")),
    );
}
fn decode_resource(source: &ResourceSource, name: &str) -> Result<(u32, u32, Vec<u8>)> {
    decode_cache::decode_cached(&source.read(name)?)
}
fn is_gui_sprite(name: &str) -> bool {
    name.split_once(':')
        .map_or(name, |(_, path)| path)
        .starts_with("gui/")
}

/// A shelf needs a trailing column and row. Blurred sprites also have a
/// wrapped texel on each edge, and glyphs occupy the rows after the shelves.
fn gui_sprite_fits_atlas(w: u32, h: u32, blur: bool) -> bool {
    let border = if blur { 2 } else { 0 };
    u64::from(w) + border < u64::from(MAX_ATLAS_SIZE)
        && u64::from(h) + border + u64::from(GLYPH_ROWS) < u64::from(MAX_ATLAS_SIZE)
}

/// A packed atlas image: sprite name, size and RGBA pixels.
type PackedImage = (String, u32, u32, Vec<u8>);

/// `w`x`h` RGBA texels filtered down to `tw`x`th`, each target texel the average of the
/// source texels whose centres it covers (a 32 texel texture halved averages 2x2 blocks).
/// Alpha is averaged premultiplied, so a transparent texel does not darken the art's edge.
pub(crate) fn resample_rgba(pixels: &[u8], w: u32, h: u32, tw: u32, th: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((tw * th * 4) as usize);
    let at = |x: u32, y: u32| {
        let i = ((y.min(h - 1) * w + x.min(w - 1)) * 4) as usize;
        [
            f32::from(pixels[i]),
            f32::from(pixels[i + 1]),
            f32::from(pixels[i + 2]),
            f32::from(pixels[i + 3]),
        ]
    };
    for ty in 0..th {
        let y0 = ty as f32 * h as f32 / th as f32;
        let y1 = (ty + 1) as f32 * h as f32 / th as f32;
        let rows = ((y0.floor() as u32)..(y1.ceil() as u32)).filter(|&y| {
            let centre = y as f32 + 0.5;
            centre >= y0 && centre < y1
        });
        let rows: Vec<u32> = rows.collect();
        for tx in 0..tw {
            let x0 = tx as f32 * w as f32 / tw as f32;
            let x1 = (tx + 1) as f32 * w as f32 / tw as f32;
            let (mut sum, mut alpha, mut count) = ([0.0f32; 3], 0.0f32, 0.0f32);
            for &y in &rows {
                for x in (x0.floor() as u32)..(x1.ceil() as u32) {
                    let centre = x as f32 + 0.5;
                    if centre < x0 || centre >= x1 {
                        continue;
                    }
                    let [r, g, b, a] = at(x, y);
                    let a = a / 255.0;
                    sum[0] += r * a;
                    sum[1] += g * a;
                    sum[2] += b * a;
                    alpha += a;
                    count += 1.0;
                }
            }
            let texel = if alpha > 0.0 {
                [
                    (sum[0] / alpha).round() as u8,
                    (sum[1] / alpha).round() as u8,
                    (sum[2] / alpha).round() as u8,
                    (alpha / count.max(1.0) * 255.0).round() as u8,
                ]
            } else {
                [0, 0, 0, 0]
            };
            out.extend_from_slice(&texel);
        }
    }
    out
}
/// A frame of an animated strip at `x, y`, nearest-resampled to the longer
/// side of the frame: array layers are square, as `Sprites::load` keeps them
/// for the world's sprite arrays.
fn strip_frame(pixels: &[u8], stride: u32, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let side = w.max(h);
    let mut out = Vec::with_capacity(side as usize * side as usize * 4);
    for row in 0..side {
        let source_row = y + row * h / side;
        for column in 0..side {
            let at = ((source_row * stride + x + column * w / side) * 4) as usize;
            out.extend_from_slice(&pixels[at..at + 4]);
        }
    }
    out
}
/// The `animation` section of a texture's `.mcmeta`.
fn animation_of(mcmeta: Option<&str>) -> Option<AnimationMetadata> {
    let meta: serde_json::Value = crate::packs::first_json(mcmeta?.as_bytes()).ok()?;
    AnimationMetadata::from_json(&meta.get("animation")?.to_string()).ok()
}
/// An animated strip's first frame: the region the mcmeta's frame size picks
/// (`AnimationMetadataSection.frameSize`), which is the top-left square unless
/// it names other dimensions or the frames run along a row.
fn first_frame(
    (w, h, pixels): (u32, u32, Vec<u8>),
    animation: Option<&AnimationMetadata>,
) -> (u32, u32, Vec<u8>) {
    match strip_frame_size(w, h, animation) {
        Some((fw, fh)) => {
            let side = fw.max(fh);
            (side, side, strip_frame(&pixels, w, 0, 0, fw, fh))
        }
        None => (w, h, pixels),
    }
}
/// The frame `first_frame` cuts from a `w`x`h` strip, or `None` when it keeps the whole image.
fn strip_frame_size(w: u32, h: u32, animation: Option<&AnimationMetadata>) -> Option<(u32, u32)> {
    let [fw, fh] = animation.map_or([w.min(h) as i32; 2], |meta| {
        meta.frame_size(w as i32, h as i32)
    });
    match (u32::try_from(fw), u32::try_from(fh)) {
        // A frame whose square no atlas holds keeps the whole image, as frame metadata that
        // doesn't fit does, rather than ask for gigabytes.
        (Ok(fw), Ok(fh))
            if fw > 0
                && fh > 0
                && w.is_multiple_of(fw)
                && h.is_multiple_of(fh)
                && (fw, fh) != (w, h)
                && crate::sprites::check_frames(fw.max(fh), 1).is_ok() =>
        {
            Some((fw, fh))
        }
        _ => None,
    }
}
/// `image` inside a one-texel border copied from its opposite edges, the
/// texels repeat addressing reads past each edge.
fn wrap_border((name, w, h, data): &PackedImage) -> PackedImage {
    let (bw, bh) = (w + 2, h + 2);
    let mut out = Vec::with_capacity((bw * bh * 4) as usize);
    for y in 0..bh {
        let row = (y + h - 1) % h;
        for x in 0..bw {
            let at = ((row * w + (x + w - 1) % w) * 4) as usize;
            out.extend_from_slice(&data[at..at + 4]);
        }
    }
    (name.clone(), bw, bh, out)
}
/// The textures the enabled packs' Custom Item Textures rules draw, beyond those already packed:
/// item rules' textures and their JSON models', armour and elytra rules' textures, under their
/// `cit_assets` ids, with their flags and whether they animate. An animated strip keeps its
/// first frame; a still texture is packed whole. None without `optifine/cit` rules.
fn cit_sprites(
    root: &ResourceSource,
    packed: &[PackedImage],
) -> Vec<(PackedImage, Option<TextureFlags>, bool)> {
    let have: HashSet<&str> = packed.iter().map(|i| i.0.as_str()).collect();
    let rules = crate::cit::load_rules(root);
    let mut ids = crate::cit_assets::item_sprites(&rules);
    if !rules.is_empty() {
        let models = crate::cit_assets::load_models(root, &rules);
        ids.extend(crate::cit_assets::model_sprites(&models));
        ids.extend(crate::cit_armor::armor_sprites(&rules));
    }
    let ids: Vec<String> = ids
        .into_iter()
        // Vanilla's sprites are packed without their namespace, as `sprite_name` looks them up;
        // Horizon's own (`horizon/white`, the run-time slots) are added after, and stay its own.
        .filter(|id| {
            let name = id.strip_prefix("minecraft:").unwrap_or(id);
            !have.contains(name) && !name.starts_with("horizon/")
        })
        .collect();
    // No more than the atlas could ever hold, by their headers, so a pack naming thousands of
    // big textures is cut short before they are decoded, not after. Each is charged what it
    // can be packed as (a strip's frame, or a still image whole), 1024x512 at most since
    // `cit_sprite` refuses more, with a gutter;
    // the glyph rows and the shelves' waste (a tenth) are kept aside.
    let side = u64::from(MAX_ATLAS_SIZE);
    let used: u64 = packed
        .iter()
        .map(|i| u64::from(i.1 + 1) * u64::from(i.2 + 1))
        .sum();
    let mut left = (side * side * 9 / 10).saturating_sub(side * u64::from(GLYPH_ROWS) + used);
    let before = ids.len();
    let ids: Vec<String> = ids
        .into_iter()
        .filter(|id| {
            let path = crate::atlas_sources::texture_resource(id, "textures");
            let Some((w, h)) = png_size(root, &path) else {
                return true;
            };
            let (w, h) = (u64::from(w), u64::from(h));
            if w * h > 1024 * 512 * 64 {
                // Refused by `cit_sprite` without decoding: costs nothing.
                return true;
            }
            // A strip's frame is at most its width squared; a still image is all of it.
            let frame = (w * h).min(w * w).min(1024 * 512) + w + h + 1;
            match left.checked_sub(frame) {
                Some(rest) => {
                    left = rest;
                    true
                }
                None => false,
            }
        })
        .collect();
    if ids.len() < before {
        log::warn!(
            "left out {} custom item textures: more than the atlas holds",
            before - ids.len()
        );
    }
    // Decoded on the threads `pack` decodes the rest on: a big pack names thousands.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = ids.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let workers: Vec<_> = ids
            .chunks(chunk)
            .map(|ids| scope.spawn(|| ids.iter().filter_map(|id| cit_sprite(root, id)).collect()))
            .collect();
        workers
            .into_iter()
            .flat_map(|w| {
                w.join().unwrap_or_else(|_| {
                    log::warn!("a custom item texture decoder panicked; its textures are left out");
                    Vec::new()
                })
            })
            .collect()
    })
}
/// One of `cit_sprites`, or `None` (with a warning) when it does not load or is too big.
fn cit_sprite(
    root: &ResourceSource,
    id: &str,
) -> Option<(PackedImage, Option<TextureFlags>, bool)> {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    let path = crate::atlas_sources::texture_resource(id, "textures");
    // The limit `pack` keeps every other texture to, for a frame; and from the header first,
    // so an image bigger than 64 such frames is never decoded.
    let fits = |w: u32, h: u32| w <= 1024 && h <= 512;
    if let Some((w, h)) = png_size(root, &path)
        && u64::from(w) * u64::from(h) > 1024 * 512 * 64
    {
        log::warn!("skipped custom item texture {}: {w}x{h}", path);
        return None;
    }
    let image = match decode_resource(root, &path) {
        Ok(image) => image,
        Err(e) => {
            log::warn!("skipped custom item texture {}: {e}", path);
            return None;
        }
    };
    let mcmeta = root.read_to_string(&format!("{path}.mcmeta")).ok();
    let animation = animation_of(mcmeta.as_deref());
    // Only an animation is cut to its first frame: a still CIT texture is drawn whole, and
    // armour layers are twice as wide as they are tall.
    let (w, h, pixels) = match &animation {
        Some(animation) => first_frame(image, Some(animation)),
        None => image,
    };
    if !fits(w, h) {
        log::warn!("skipped custom item texture {}: {w}x{h}", path);
        return None;
    }
    let flags = mcmeta.as_deref().and_then(TextureFlags::from_mcmeta);
    Some(((name.to_owned(), w, h, pixels), flags, animation.is_some()))
}
/// The texture of every `bitmap` font provider. A provider's `file` may name
/// any texture, so a pack's glyph sheet need not live under `textures/font`.
fn bitmap_font_textures(root: &ResourceSource) -> Vec<String> {
    let defs = root
        .namespaces("assets")
        .into_iter()
        .flat_map(|ns| root.list(&format!("assets/{ns}/font/")))
        .filter(|path| path.ends_with(".json"));
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for def in defs {
        let Ok(bytes) = root.read(&def) else { continue };
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(bytes) else {
            continue;
        };
        for p in json["providers"].as_array().into_iter().flatten() {
            if p["type"] != "bitmap" {
                continue;
            }
            let Some(file) = p["file"].as_str() else {
                continue;
            };
            let (ns, path) = file.split_once(':').unwrap_or(("minecraft", file));
            let path = format!("assets/{ns}/textures/{path}");
            if root.contains(&path) && seen.insert(path.clone()) {
                out.push(path);
            }
        }
    }
    out
}

/// Folders of `assets/minecraft/textures/` that [`HudAtlas::pack`] walks for
/// the full atlas. A pack may add others through `atlases/blocks.json`.
const WALKED_TEXTURE_FOLDERS: &[&str] = &[
    "gui",
    "item",
    "block",
    "font",
    "environment",
    "misc",
    "painting",
    "entity",
    "particle",
    "mob_effect",
    "map",
];

fn walked_minecraft_texture(name: &str) -> bool {
    WALKED_TEXTURE_FOLDERS
        .iter()
        .any(|folder| name.starts_with(folder) && name.as_bytes().get(folder.len()) == Some(&b'/'))
}

/// `MissingTextureAtlasSprite`: what a sprite the atlas lacks draws as.
pub const MISSING_SPRITE: &str = "horizon/missing";

/// The used width of each Standard Galactic letter (A-Z, a-z) in the
/// `font/ascii_sga` sheet: one past its last column with a texel that isn't
/// transparent.
fn galactic_widths(
    sprites: &HashMap<String, Rect>,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> [u16; 128] {
    let mut widths = [0u16; 128];
    let Some(sheet) = sprites.get("font/ascii_sga") else {
        return widths;
    };
    let cell = sheet.texels((width, height)).0 / 16;
    let (px, py) = (
        (sheet.u0 * width as f32) as u32,
        (sheet.v0 * height as f32) as u32,
    );
    for code in (0x41..=0x5Au32).chain(0x61..=0x7A) {
        let (cx, cy) = (px + code % 16 * cell, py + code / 16 * cell);
        let alpha = |x: u32, y: u32| {
            pixels
                .get(((y * width + x) * 4 + 3) as usize)
                .copied()
                .unwrap_or(0)
        };
        widths[code as usize] = (0..cell)
            .rev()
            .find(|&dx| (0..cell).any(|dy| alpha(cx + dx, cy + dy) != 0))
            .map_or(0, |dx| (dx + 1).min(u32::from(u16::MAX)) as u16);
    }
    widths
}
/// `TextureAtlas.dumpContents` (`F3 + S`, vanilla's "dynamic textures"): the atlas
/// written as `name.png` beside `name.txt`, every sprite in name order with its
/// rect in texels (`dumpSpriteNames`). Vanilla names each file after its atlas
/// with `/` and `:` as `_` (`Identifier.toDebugFileName`); Horizon packs the GUI,
/// font, particle, map and skin sprites into one atlas, so one file stands in for
/// the atlases vanilla dumps apart.
pub fn dump_atlas(
    dir: &Path,
    name: &str,
    width: u32,
    height: u32,
    pixels: &[u8],
    sprites: &HashMap<String, Rect>,
) -> std::io::Result<PathBuf> {
    // A build whose pixels were freed (`fonts`) has the size and no texels:
    // write nothing rather than a file every reader would reject.
    if pixels.len() != (width as usize) * (height as usize) * 4 {
        return Err(std::io::Error::other(format!(
            "wrong data size, expected {} got {}",
            (width as usize) * (height as usize) * 4,
            pixels.len()
        )));
    }
    fs::create_dir_all(dir)?;
    let png_path = dir.join(format!("{name}.png"));
    let mut encoder = png::Encoder::new(fs::File::create(&png_path)?, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
    writer
        .write_image_data(pixels)
        .map_err(std::io::Error::other)?;
    drop(writer);
    let mut names = sprites.iter().collect::<Vec<_>>();
    names.sort_by(|a, b| a.0.cmp(b.0));
    let mut list = String::new();
    for (sprite, rect) in names {
        let (w, h) = rect.texels((width, height));
        let x = (rect.u0 * width as f32).round() as u32;
        let y = (rect.v0 * height as f32).round() as u32;
        list.push_str(&format!("{sprite}\tx={x}\ty={y}\tw={w}\th={h}\n"));
    }
    fs::write(dir.join(format!("{name}.txt")), list)?;
    Ok(png_path)
}

/// Whether `name` (`gui/icon_n`) is a LabPBR map of a texture beside it (`gui/icon`) that is
/// read as one (`read_maps`): the world's sprites own it, so the atlas does not draw it again.
/// With the maps not read it is an ordinary image like any other.
fn is_companion_map(root: &ResourceSource, name: &str, read_maps: bool) -> bool {
    read_maps
        && name
            .strip_suffix("_n")
            .or_else(|| name.strip_suffix("_s"))
            .is_some_and(|base| {
                root.contains(&crate::atlas_sources::texture_resource(base, "textures"))
            })
}

/// Which of a pack's model shaders draw in the level (`HudAtlas::core_models`): `WorldSink`
/// then tags the quads it can hand over to them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoreModels {
    /// `core/item`, for plain item quads.
    pub item: bool,
    /// `core/entity`, for the quads of special models (`ItemQuad::entity_sprite`).
    pub entity: bool,
}

impl HudAtlas {
    /// The pack's model shaders that draw in the level.
    pub fn core_models(&self) -> CoreModels {
        CoreModels {
            item: self.model_shaders.has_world_item(),
            entity: self.model_shaders.has_entity(),
        }
    }
    /// `TextureAtlas.dumpContents` for this atlas: `dir` is `screenshots/debug`,
    /// the folder `TextureUtil.getDebugTexturePath` names.
    pub fn dump_contents(&self, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
        // `pixels()`: the copy `pack_pixels` compressed once the GPU had the
        // atlas, decompressed; vanilla reads the texture back from the GPU.
        let pixels = self.pixels();
        dump_atlas(dir, name, self.width, self.height, &pixels, &self.sprites)
    }

    fn next_revision() -> u64 {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
    /// The atlas's pixels: as built, or uncompressed again after
    /// `pack_pixels` (a renderer being rebuilt).
    pub fn pixels(&self) -> std::borrow::Cow<'_, [u8]> {
        let Some(packed) = self.packed.as_ref().filter(|_| self.pixels.is_empty()) else {
            return std::borrow::Cow::Borrowed(&self.pixels);
        };
        let size = (self.width * self.height * 4) as usize;
        std::borrow::Cow::Owned(
            lz4_flex::decompress_size_prepended(packed.wait())
                .ok()
                .filter(|p| p.len() == size)
                .unwrap_or_else(|| vec![0; size]),
        )
    }
    /// Keep the pixels compressed from now on, once a renderer has them: the
    /// window's GPU holds the atlas, and a copy as built only serves a
    /// renderer made again (another window, a lost device, another graphics
    /// API). They are compressed on a thread of their own; `pixels()` waits
    /// for it.
    pub fn pack_pixels(&mut self) {
        if self.pixels.is_empty() || self.packed.is_some() {
            return;
        }
        let raw = Arc::new(std::mem::take(&mut self.pixels));
        let slot = Arc::new(OnceLock::new());
        let (job_raw, job_slot) = (raw.clone(), slot.clone());
        let spawned = std::thread::Builder::new()
            .name("Atlas packing".into())
            .spawn(move || {
                let _ = job_slot.set(lz4_flex::compress_prepend_size(&job_raw));
            });
        if spawned.is_err() {
            let _ = slot.set(lz4_flex::compress_prepend_size(&raw));
        }
        self.packed = Some(slot);
    }
    /// A sprite, or the missing one when the atlas has no such sprite (an
    /// effect without its icon), as a stitched atlas answers.
    pub fn sprite_or_missing(&self, name: &str) -> Option<Rect> {
        self.sprites
            .get(name)
            .or_else(|| self.sprites.get(MISSING_SPRITE))
            .copied()
    }
    pub fn clear_object_skins(&mut self) {
        self.object_skins.clear();
        self.object_skins_revision = Self::next_revision();
    }
    /// Keep a ready profile skin when another source only has its default.
    pub fn set_object_skin(&mut self, key: String, skin: String) {
        use std::collections::hash_map::Entry;
        if self.object_skins.len() >= 1024 && !self.object_skins.contains_key(&key) {
            self.clear_object_skins();
        }
        match self.object_skins.entry(key) {
            Entry::Occupied(entry)
                if skin.starts_with("entity/player/") && self.sprites.contains_key(entry.get()) => {
            }
            Entry::Occupied(mut entry) => {
                if entry.get() != &skin {
                    entry.insert(skin);
                    self.object_skins_revision = Self::next_revision();
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(skin);
                self.object_skins_revision = Self::next_revision();
            }
        }
    }
    /// A font glyph's atlas cell (8x8 GUI pixels) and advance.
    pub fn glyph(&self, ch: char) -> Option<(Rect, f32)> {
        let g = self.font.glyph(ch);
        g.rect.map(|rect| (rect, g.advance))
    }
    /// A font glyph in the default font: its atlas cell (none for blank
    /// glyphs such as the space), its box and advance.
    pub fn glyph_cell(&self, ch: char) -> crate::font::Glyph {
        self.font.glyph(ch)
    }
    pub fn build(root: &ResourceSource) -> Result<Self> {
        Self::build_over(root, root)
    }
    /// The atlas of a resource root that layers packs over `defaults` (the
    /// game's own resources), whose textures give the sprites' GUI sizes.
    pub fn build_over(root: &ResourceSource, defaults: &ResourceSource) -> Result<Self> {
        Self::build_over_with_image(root, defaults, false)
    }
    /// The atlas above, with a slot for a client mod's own image
    /// Packs the shared HUD atlas, reserving the single-slot `MOD_IMAGE_SPRITE` (`horizon/modimage`)
    /// only when `mod_image` says a client mod is loaded, native or wasm.
    pub fn build_over_with_image(
        root: &ResourceSource,
        defaults: &ResourceSource,
        mod_image: bool,
    ) -> Result<Self> {
        let mut atlas = Self::pack(
            root,
            defaults,
            WALKED_TEXTURE_FOLDERS,
            true,
            mod_image,
            None,
        )?;
        pack_text::load_shaders(&mut atlas, root, defaults);
        atlas.model_shaders = crate::gfx::core_models::ModelShaders::load(root, defaults);
        atlas.sprite_modifiers = std::sync::Arc::new(sprite_modifiers::SpriteModifiers::read(
            root,
            atlas.sprites.keys(),
        ));
        Ok(atlas)
    }
    /// Empty slots written at run time: map textures (game/blocks/maps/mod.rs), the
    /// minimap, a native mod's own image, downloaded skins, world and pack
    /// icons and the on-screen keyboard's text. Their pixels are already zero
    /// in the destination atlas, so keep the source buffers empty and avoid
    /// duplicating the atlas-sized allocation during packing.
    fn slots(images: &mut Vec<PackedImage>, trim: (u32, u32), mod_image: bool) {
        for i in 0..MAP_SLOTS {
            let name = map_slot_sprite(i).unwrap_or_default();
            images.push((name.into(), 128, 128, Vec::new()));
        }
        // The minimap extra's image (game/interface/extras.rs).
        images.push((
            MINIMAP_SPRITE.into(),
            crate::minimap::SIZE as u32,
            crate::minimap::SIZE as u32,
            Vec::new(),
        ));
        // A mod's own image (`mod_image`), only when a client mod is loaded.
        if mod_image {
            images.push((
                MOD_IMAGE_SPRITE.into(),
                MOD_IMAGE_SIZE,
                MOD_IMAGE_SIZE,
                Vec::new(),
            ));
        }
        // Downloaded skins (game/interface/scoreboard/mod.rs).
        for i in 0..SKIN_SLOTS {
            images.push((format!("horizon/skin{i}"), 64, 64, Vec::new()));
        }
        for i in 0..TRIM_SLOTS {
            images.push((format!("horizon/trim{i}"), trim.0, trim.1, Vec::new()));
        }
        for i in 0..WORLD_ICON_SLOTS {
            images.push((format!("horizon/world-icon{i}"), 64, 64, Vec::new()));
        }
        for i in 0..PACK_ICON_SLOTS {
            images.push((
                format!("horizon/pack-icon{i}"),
                PACK_ICON_SIZE,
                PACK_ICON_SIZE,
                Vec::new(),
            ));
        }
        // The on-screen keyboard's text and corner masks (ui_theme), rasterized at run time.
        images.push(("horizon/ui-text".into(), 2048, 1024, Vec::new()));
    }
    /// Only the font's metrics, for a game that draws nothing (the
    /// integrated or dedicated server): text measures as with the full atlas,
    /// without packing textures or rasterizing glyphs.
    pub fn fonts(root: &ResourceSource) -> Result<Self> {
        let white = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 1,
            h: 1,
        };
        Ok(Self {
            pictures: Default::default(),
            revision: Self::next_revision(),
            pixels: Vec::new(),
            packed: None,
            material_maps: Default::default(),
            weather_streaks: Default::default(),
            galactic_widths: [0; 128],
            width: 1,
            height: 1,
            sprites: HashMap::new(),
            gui_sprites: HashMap::new(),
            at_scale_one: HashMap::new(),
            object_skins: HashMap::new(),
            object_skins_revision: Self::next_revision(),
            translucent: HashSet::new(),
            flags: HashMap::new(),
            sprite_animations: Vec::new(),
            font: crate::font::Font::metrics(root),
            glint: (Vec::new(), 1, 1),
            glint_armor: (Vec::new(), 1, 1),
            text_shaders: Default::default(),
            model_shaders: Default::default(),
            lines_shader: None,
            sky_shader: None,
            stars_shader: None,
            sunrise_shader: None,
            water_shader: None,
            lightmap_shader: None,
            blit_shader: None,
            gui_shader: None,
            sprite_modifiers: Default::default(),
            random_textures: Default::default(),
            emissive: Arc::default(),
            blinks: Default::default(),
            white,
            dynamic_sprites: HashMap::new(),
            edition_palette: None,
        })
    }
    /// The boot screen's atlas, before any pack loads: the theme's run-time
    /// glyphs (`horizon/ui-text`), a white sprite and the glyph rows over
    /// transparent black. Nothing from a pack: the boot screen draws with
    /// the theme's bundled faces, so the font here has no sheets to read.
    pub fn boot() -> Self {
        let (width, height) = (1024, 1024);
        let text_rows = 512;
        let glyph_top = text_rows + 4;
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        // The white sprite the fills and the font's underline pass sample.
        for row in 0..4 {
            let at = ((text_rows + row) * width * 4) as usize;
            pixels[at..at + 16].fill(255);
        }
        let rect = |u0: u32, v0: u32, u1: u32, v1: u32, w: u32, h: u32| Rect {
            u0: u0 as f32 / width as f32,
            v0: v0 as f32 / height as f32,
            u1: u1 as f32 / width as f32,
            v1: v1 as f32 / height as f32,
            w,
            h,
        };
        let mut sprites = HashMap::new();
        sprites.insert(
            "horizon/white".into(),
            rect(0, text_rows, 4, glyph_top, 4, 4),
        );
        sprites.insert(
            "horizon/ui-text".into(),
            rect(0, 0, width, text_rows, width, text_rows),
        );
        let white = sprites["horizon/white"];
        Self {
            pictures: Default::default(),
            revision: Self::next_revision(),
            font: crate::font::Font::load(
                &crate::resource_source::ResourceSource::default(),
                &sprites,
                &pixels,
                (width, height),
                (glyph_top, height - glyph_top),
                white,
            ),
            material_maps: Default::default(),
            weather_streaks: Default::default(),
            galactic_widths: galactic_widths(&sprites, &pixels, width, height),
            pixels,
            packed: None,
            width,
            height,
            sprites,
            gui_sprites: HashMap::new(),
            at_scale_one: HashMap::new(),
            translucent: HashSet::new(),
            flags: HashMap::new(),
            object_skins: HashMap::new(),
            object_skins_revision: Self::next_revision(),
            sprite_animations: Vec::new(),
            glint: (vec![0; 4], 1, 1),
            glint_armor: (vec![0; 4], 1, 1),
            white,
            text_shaders: Default::default(),
            model_shaders: Default::default(),
            lines_shader: None,
            sky_shader: None,
            stars_shader: None,
            sunrise_shader: None,
            water_shader: None,
            lightmap_shader: None,
            blit_shader: None,
            gui_shader: None,
            sprite_modifiers: Default::default(),
            random_textures: Default::default(),
            emissive: Default::default(),
            blinks: Default::default(),
            dynamic_sprites: HashMap::new(),
            edition_palette: None,
        }
    }
    /// Shelf placements of `images` (tallest first) in the narrowest atlas
    /// width from 4096 up that keeps the atlas, glyph rows included, within
    /// `max` texels a side; and the first row free for glyphs. High-resolution
    /// packs fill a 4096-wide atlas past what GPUs allow (Faithful 64x needs
    /// 32768 rows); vanilla's stitcher fails the reload when its atlases don't
    /// fit, and the packs are then turned off (`Minecraft.clearResourcePacksOnError`).
    /// A width where the plain shelves (each image after the last) leave too
    /// much unused is tried again with each image in the first shelf with
    /// room: a pack of thousands of mixed sizes (server packs with custom
    /// items) fits where the shelves' ragged ends would not.
    fn layout(
        images: &[PackedImage],
        pinned: &HashSet<String>,
        max: u32,
    ) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        // Identical images share one place: a modpack's thousands of textures repeat (a mod
        // copies vanilla's, recolours share a template, variants of a block differ in no
        // pixel). Only the sizes are laid out; each repeat gets its first copy's place, so
        // the repeats' sprites draw the same texels from the same rect.
        let (shells, first) = Self::deduplicated(images, pinned);
        let (width, placements, glyph_region) = Self::layout_unique(&shells, max)?;
        let placements = first.iter().map(|&i| placements[i]).collect();
        Ok((width, placements, glyph_region))
    }
    /// The images that are not repeats of an earlier one, as empty-pixel shells of their
    /// sizes (all a layout reads), and for each image the shell holding its place. Run-time
    /// slots (no pixels yet) and `pinned` sprites are never shared.
    fn deduplicated(
        images: &[PackedImage],
        pinned: &HashSet<String>,
    ) -> (Vec<PackedImage>, Vec<usize>) {
        use std::hash::Hasher;
        let mut shells: Vec<PackedImage> = Vec::new();
        let mut first = Vec::with_capacity(images.len());
        // (width, height, hash of the pixels) -> (shell, the image it stands for)
        let mut seen: HashMap<(u32, u32, u64), Vec<(usize, usize)>> = HashMap::new();
        for (at, (name, w, h, data)) in images.iter().enumerate() {
            let mut place = None;
            if !data.is_empty() && !pinned.contains(name) {
                let mut hasher = crate::fast_hash::FxHasher::default();
                hasher.write(data);
                let same = seen.entry((*w, *h, hasher.finish())).or_default();
                place = same
                    .iter()
                    .find(|(_, image)| images[*image].3 == *data)
                    .map(|(shell, _)| *shell);
                if place.is_none() {
                    same.push((shells.len(), at));
                }
            }
            first.push(place.unwrap_or_else(|| {
                shells.push((String::new(), *w, *h, Vec::new()));
                shells.len() - 1
            }));
        }
        (shells, first)
    }
    fn layout_unique(images: &[PackedImage], max: u32) -> Result<(u32, Vec<(u32, u32)>, u32)> {
        let mut width = 4096.min(max);
        loop {
            let wide_enough = images.iter().all(|i| i.1 < width);
            if wide_enough {
                // The skyline fills the room beside a tall image that a shelf leaves
                // empty (one 64x6400 animation strip made the tallest shelf 6400 rows
                // high for a single row of sprites, and a full pack's atlas 8192x15360
                // where 8192x9216 holds it), but some sets of sizes stack lower on
                // shelves: the shortest layout that fits, the skyline on a tie.
                let best = [
                    Self::skyline(images, width),
                    Self::shelves(images, width, false),
                    Self::shelves(images, width, true),
                ]
                .into_iter()
                .filter(|(_, glyph_region)| {
                    let rows = glyph_region + GLYPH_ROWS;
                    // `pack` rounds the height up to a multiple of 1024.
                    rows <= max && atlas_bytes(width, rows.next_multiple_of(1024)).is_some()
                })
                .min_by_key(|&(_, glyph_region)| glyph_region);
                if let Some((placements, glyph_region)) = best {
                    return Ok((width, placements, glyph_region));
                }
            }
            if width >= max {
                let texels: u64 = images.iter().map(|i| u64::from(i.1) * u64::from(i.2)).sum();
                return Err(format!(
                    "the textures ({} images, {texels} texels) do not fit a {max}x{max} atlas of at most 1 GiB",
                    images.len()
                )
                .into());
            }
            width = (width * 2).min(max);
        }
    }
    /// Bottom-left skyline placement of `images` (in the order given, tallest first) at one
    /// width: each image goes where its top ends lowest (then leftmost) over the skyline of
    /// what is placed, with the same one texel of room right of and below it as a shelf
    /// leaves. The placements and the first row below everything, as [`Self::shelves`].
    fn skyline(images: &[PackedImage], width: u32) -> (Vec<(u32, u32)>, u32) {
        // Each segment of the skyline: its first column, the row below which it is filled, its width.
        struct Level {
            x: u32,
            y: u32,
            w: u32,
        }
        let mut sky = vec![Level {
            x: 0,
            y: 0,
            w: width,
        }];
        let mut placements = Vec::with_capacity(images.len());
        let mut bottom = 1;
        for (_, w, h, _) in images {
            let (rw, rh) = (w + 1, h + 1);
            // (the row the image would end at, its column, the segment it starts at)
            let mut best: Option<(u32, u32, usize)> = None;
            for i in 0..sky.len() {
                let x = sky[i].x;
                if x + rw > width {
                    break;
                }
                let (mut y, mut covered, mut j) = (0, 0, i);
                while covered < rw {
                    y = y.max(sky[j].y);
                    covered += sky[j].w;
                    j += 1;
                }
                if best.is_none_or(|(top, bx, _)| (y + rh, x) < (top, bx)) {
                    best = Some((y + rh, x, i));
                }
            }
            // The width was checked by the caller: some segment always takes the image.
            let (top, x, i) = best.unwrap_or((0, 0, 0));
            placements.push((x, top - rh));
            bottom = bottom.max(top);
            let end = x + rw;
            let mut j = i;
            while j < sky.len() && sky[j].x + sky[j].w <= end {
                j += 1;
            }
            if j < sky.len() && sky[j].x < end {
                let cut = end - sky[j].x;
                sky[j].x += cut;
                sky[j].w -= cut;
            }
            sky.splice(i..j, [Level { x, y: top, w: rw }]);
            if i + 1 < sky.len() && sky[i + 1].y == sky[i].y {
                sky[i].w += sky[i + 1].w;
                sky.remove(i + 1);
            }
            if i > 0 && sky[i - 1].y == sky[i].y {
                sky[i - 1].w += sky[i].w;
                sky.remove(i);
            }
        }
        (placements, bottom)
    }
    /// `layout`'s shelves at one width: the placements and the first row below
    /// them. `first_fit` puts an image in the first shelf that is tall enough
    /// and has room, instead of only the last one.
    fn shelves(images: &[PackedImage], width: u32, first_fit: bool) -> (Vec<(u32, u32)>, u32) {
        // Each shelf: its top row, its height (its first image's) and the next free column.
        let mut shelves: Vec<(u32, u32, u32)> = Vec::new();
        let mut placements = Vec::with_capacity(images.len());
        for (_, w, h, _) in images {
            let open = if first_fit {
                shelves.iter().position(|s| s.1 >= *h && s.2 + w < width)
            } else {
                shelves
                    .len()
                    .checked_sub(1)
                    .filter(|&i| shelves[i].1 >= *h && shelves[i].2 + w < width)
            };
            let i = open.unwrap_or_else(|| {
                let top = shelves.last().map_or(0, |s| s.0 + s.1 + 1);
                shelves.push((top, *h, 0));
                shelves.len() - 1
            });
            placements.push((shelves[i].2, shelves[i].0));
            shelves[i].2 += w + 1;
        }
        let glyph_region = shelves.last().map_or(1, |s| s.0 + s.1 + 1);
        (placements, glyph_region)
    }
    /// Pack the textures under these folders of `textures/`, and for the
    /// `full` atlas the generated sprites and the run-time slots too, within
    /// `atlas_limit_override` texels a side when one is given (a test's
    /// explicit limit), otherwise the GPU's texture limit, at most
    /// [`MAX_ATLAS_SIZE`]: the device is awaited only once the threaded
    /// decoding below is done, so decoding runs beside the GPU opening.
    fn pack(
        root: &ResourceSource,
        defaults: &ResourceSource,
        folders: &[&str],
        full: bool,
        mod_image: bool,
        atlas_limit_override: Option<u32>,
    ) -> Result<Self> {
        let textures = "assets/minecraft/textures";
        let mut files = Vec::new();
        for folder in folders {
            walk(root, &format!("{textures}/{folder}"), &mut files);
        }
        if folders.contains(&"font") {
            let mut seen: HashSet<String> = files.iter().cloned().collect();
            files.extend(
                bitmap_font_textures(root)
                    .into_iter()
                    .filter(|p| seen.insert(p.clone())),
            );
        }
        // Native and content resources may use any namespace in the resolved pack.
        for namespace in root
            .namespaces("assets")
            .into_iter()
            .filter(|namespace| namespace != "minecraft")
        {
            for folder in ["entity", "mob_effect", "particle", "gui", "painting"] {
                if ((folder == "entity" || folder == "mob_effect") && folders.contains(&folder))
                    || (folder == "particle" && folders.contains(&"particle"))
                    || (folder == "painting" && folders.contains(&"painting"))
                    || (folder == "gui" && full)
                {
                    walk(
                        root,
                        &format!("assets/{namespace}/textures/{folder}"),
                        &mut files,
                    );
                }
            }
        }
        files.retain(|p| !menu_pictures::menu_picture_only(p));
        // OptiFine random entity variants and custom entity models' textures, under the names
        // their scans give them (those outside `textures/` are `<ns>:optifine/...`). Every
        // extra base texture comes first, so a companion beside any of them pairs the same
        // way: a CEM texture's `_e` and `_blink` beside it, and its blink frames' own `_e`.
        let random_textures = if folders.contains(&"entity") {
            horizon_optifine::random_textures::RandomTextures::scan(root)
        } else {
            Default::default()
        };
        // The PNGs beside a `.jem` under `optifine/cem/` or `emf/cem/`: no `textures/` walk
        // reaches them, and a model's own texture is one the atlas has to pack.
        let cem_files: Vec<(String, String)> = if folders.contains(&"entity") {
            horizon_optifine::cem::files::texture_files(root)
        } else {
            Vec::new()
        };
        let extra_bases = || {
            random_textures.files().chain(
                cem_files
                    .iter()
                    .map(|(file, name)| (file.as_str(), name.as_str())),
            )
        };
        let mut blinks = if folders.contains(&"entity") {
            horizon_optifine::blink::Blinks::scan(root, &random_textures)
        } else {
            Default::default()
        };
        if folders.contains(&"entity") {
            blinks.pair_beside(root, extra_bases());
        }
        let emissive = std::sync::Arc::new(if folders.contains(&"entity") {
            let mut e = horizon_optifine::emissive::Emissive::scan(root, &random_textures);
            e.pair_beside(root, extra_bases().chain(blinks.files()));
            e
        } else {
            Default::default()
        });
        let mut named: HashMap<String, String> = HashMap::new();
        let extra = extra_bases().chain(emissive.files()).chain(blinks.files());
        for (file, name) in extra {
            named.insert(file.to_owned(), name.to_owned());
        }
        // A companion the scans paired budgets with the overlays, never as a model texture.
        let companions: HashSet<String> = emissive
            .files()
            .chain(blinks.files())
            .map(|(file, _)| file.to_owned())
            .collect();
        let cem_textures = cem_base_textures(&cem_files, &companions);
        // The layer `root` resolves over: `decode_one` reads a shadowed texture's
        // default size there, and the budget gate reads the same one.
        let shadow = if defaults.same_generation(root) {
            root.underlay()
        } else {
            Some(defaults)
        };
        if !named.is_empty() {
            // A pack's variants and model textures can't grow the shared atlas past what a GPU
            // takes: every one (those beside their texture too) counts, the random variants
            // before the model textures and both before overlays and blink frames, by name
            // within each; those past the budget stay out (their mobs wear the texture itself),
            // not the whole pack.
            let mut kept = budgeted(
                root,
                shadow,
                &named,
                named.keys(),
                &companions,
                &cem_textures,
                RANDOM_TEXELS,
            );
            // A dropped texture takes its companions with it, walked and named alike: nothing
            // would draw an overlay or a blink frame of a texture the atlas left out.
            let orphans = orphaned_companions(&named, &companions, &kept, &emissive.suffix);
            kept.retain(|p| !orphans.contains(p));
            if kept.len() < named.len() {
                log::warn!(
                    "{} entity textures left out of the atlas: too big, or past its budget",
                    named.len() - kept.len()
                );
            }
            files.retain(|p| (!named.contains_key(p) || kept.contains(p)) && !orphans.contains(p));
            // Those beside their texture are walked already.
            let walked: HashSet<&String> = files.iter().collect();
            let mut extra: Vec<String> = kept
                .iter()
                .filter(|p| !walked.contains(p))
                .cloned()
                .collect();
            extra.sort();
            files.extend(extra);
        }
        // A texture's LabPBR maps, as decoded (width, height, RGBA8), for shader packs.
        type Maps = [Option<(u32, u32, Vec<u8>)>; 2];
        let read_maps = full && crate::sprites::labpbr_maps();
        type Decoded = (
            PackedImage,
            Option<TextureFlags>,
            Option<(u32, u32)>,
            bool,
            Option<Box<Maps>>,
            bool,
        );
        let sprite_name = |path: &String| -> Option<String> {
            if let Some(name) = named.get(path) {
                return Some(name.clone());
            }
            let name = path.strip_suffix(".png")?;
            if let Some(relative) = name.strip_prefix("assets/minecraft/textures/") {
                Some(relative.to_owned())
            } else {
                let (namespace, relative) =
                    name.strip_prefix("assets/")?.split_once("/textures/")?;
                Some(format!("{namespace}:{relative}"))
            }
        };
        // Model textures are packed at any size, so size them all from their headers before
        // decoding: a pack with more than any atlas holds decodes its largest ones smaller.
        let model_sizes: Vec<_> = files
            .iter()
            .filter_map(|path| {
                let name = sprite_name(path).filter(|name| model_texture(name))?;
                // A map is held with its texture, so the two are sized as one.
                if is_companion_map(root, &name, read_maps) {
                    return None;
                }
                let mut sizes = vec![packed_size(root, path)?.0];
                if read_maps && let Some(stem) = path.strip_suffix(".png") {
                    let maps = ["_n", "_s"].map(|s| png_size(root, &format!("{stem}{s}.png")));
                    sizes.extend(maps.into_iter().flatten());
                }
                Some((path.clone(), name, sizes))
            })
            .collect();
        let smaller = decode_sizes(&model_sizes, MAX_ATLAS_TEXELS);
        let decode_one = |path: &String| -> Option<Decoded> {
            let name = sprite_name(path)?;
            // How often this file's image and its maps are halved.
            let planned = smaller.get(path).copied();
            // LabPBR's maps beside a texture are the world's (sprites.rs), not images to draw.
            // Only while they are read: otherwise the names are ordinary images.
            if is_companion_map(root, &name, read_maps) {
                return None;
            }
            // A texture the pack cannot decode keeps the default it shadows: the
            // player skin whose file fails keeps the first-person arm drawable
            // (#15523), as vanilla draws the default skin there. The default is the
            // same resource read from `defaults`, and an mcmeta comes with whichever
            // source the image came from. A caller that layers packs over the game's
            // own resources passes the resolved overlay as its own `defaults`, as both
            // production call sites do: the default is then the layer that overlay was
            // resolved over (`ResourceSource::underlay`), not the broken file again.
            let gui = is_gui_sprite(&name);
            let decode = |source: &ResourceSource, path: &str| -> Result<_> {
                let image = decode_resource(source, path)?;
                let mcmeta = source.read_to_string(&format!("{path}.mcmeta")).ok();
                let animation = animation_of(mcmeta.as_deref());
                // A still sprite keeps its whole image, whatever its folder or shape.
                let frames = animation.is_some();
                let (w, h, pixels) = if frames {
                    first_frame(image, animation.as_ref())
                } else {
                    image
                };
                let flags = mcmeta.as_deref().and_then(TextureFlags::from_mcmeta);
                if gui && !gui_sprite_fits_atlas(w, h, flags.as_ref().is_some_and(|f| f.blur)) {
                    return Err(format!("{w}x{h} cannot fit the shared atlas").into());
                }
                Ok(((w, h, pixels), flags, frames, animation.is_some()))
            };
            let (source, path, decoded, defaulted) = match decode(root, path) {
                Ok(decoded) => (root, path.clone(), decoded, false),
                Err(e) => {
                    let shadowed = crate::atlas_sources::texture_resource(&name, "textures");
                    match shadow
                        .and_then(|source| decode(source, &shadowed).ok().map(|d| (source, d)))
                    {
                        Some((source, decoded)) => {
                            log::warn!("GUI texture {path}: {e}; used the default's {name}");
                            (source, shadowed, decoded, true)
                        }
                        None => {
                            log::warn!("skipped GUI texture {path}: {e}");
                            return None;
                        }
                    }
                }
            };
            let ((w, h, pixels), flags, frames, animated) = decoded;
            // The default texture's size, when a pack's differs from it. A sprite
            // that fell back to the default is at that size already: the broken
            // file's header must not give it another one. Read the layer the
            // pack resolved over (`shadow`, as the decode fallback does): the
            // callers pass the resolved overlay itself as `defaults`, so
            // `defaults` would answer a replaced texture with the pack's own
            // file and a hi-res pack would draw its pixel size everywhere.
            let gui_size = png_size(
                if defaulted {
                    source
                } else {
                    shadow.unwrap_or(defaults)
                },
                &crate::atlas_sources::texture_resource(&name, "textures"),
            )
            .map(|(dw, dh)| {
                let side = dw.min(dh);
                if frames { (side, side) } else { (dw, dh) }
            })
            .filter(|&size| size != (w, h));
            // Vanilla particle atlases accept sprites of any size.
            let particle = name.starts_with("particle/") || name.contains(":particle/");
            let (gw, gh) = if particle {
                (0, 0)
            } else {
                gui_size.unwrap_or((w, h))
            };
            let maps = read_maps
                .then(|| {
                    let stem = path.strip_suffix(".png")?;
                    let maps: Maps = ["_n", "_s"]
                        .map(|suffix| decode_resource(root, &format!("{stem}{suffix}.png")).ok());
                    maps.iter().any(Option::is_some).then(|| Box::new(maps))
                })
                .flatten();
            let font = name.starts_with("font/") && gw <= MAX_PACKED_WIDTH;
            let admitted = gui || font || model_texture(&name) || fits_packed(gw, gh);
            // Shrink to the planned size, keeping the logical one and the maps in step.
            let (mut w, mut h, mut pixels, mut gui_size, mut maps) = (w, h, pixels, gui_size, maps);
            if let Some(times) = planned {
                for map in maps.iter_mut().flat_map(|m| m.iter_mut()).flatten() {
                    let (mw, mh) = halved_times((map.0, map.1), times);
                    *map = (mw, mh, scaled(&map.2, (map.0, map.1), (mw, mh)));
                }
            }
            if let Some(times) = planned.filter(|_| !defaulted) {
                let (nw, nh) = halved_times((w, h), times);
                gui_size = gui_size.or(Some((w, h)));
                pixels = scaled(&pixels, (w, h), (nw, nh));
                (w, h) = (nw, nh);
            }
            admitted.then_some((
                (name, w, h, pixels),
                flags,
                gui_size,
                animated,
                maps,
                gui && defaulted,
            ))
        };
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get());
        // The ones to shrink are decoded one at a time, so their full sizes are never all held.
        let (large, others): (Vec<_>, Vec<_>) = files
            .into_iter()
            .partition(|path| smaller.contains_key(path));
        let chunk = others.len().div_ceil(threads).max(1);
        let mut decoded: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = others
                .chunks(chunk)
                .map(|part| {
                    scope.spawn(move || part.iter().filter_map(decode_one).collect::<Vec<_>>())
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        });
        decoded.extend(large.iter().filter_map(decode_one));
        let mut flags = HashMap::new();
        let mut gui_sizes = HashMap::new();
        let mut animated: Vec<String> = Vec::new();
        let mut animated_sources: HashMap<String, String> = HashMap::new();
        let mut images: Vec<PackedImage> = Vec::with_capacity(decoded.len());
        let mut maps: HashMap<String, Box<Maps>> = HashMap::new();
        let mut default_gui_animations = HashSet::new();
        for (image, image_flags, gui_size, is_animated, image_maps, default_gui) in decoded {
            if let Some(m) = image_maps {
                maps.insert(image.0.clone(), m);
            }
            if let Some(f) = image_flags {
                flags.insert(image.0.clone(), f);
            }
            if let Some(size) = gui_size {
                gui_sizes.insert(image.0.clone(), size);
            }
            if is_animated {
                if default_gui {
                    default_gui_animations.insert(image.0.clone());
                }
                animated.push(image.0.clone());
            }
            images.push(image);
        }
        let mut cit_names = HashSet::new();
        let mut gui_sprite_keys = HashMap::new();
        if full {
            let more = gui_sprite::atlas_sprites(root, &images, true);
            images.extend(more.images);
            animated.extend(more.animated);
            animated_sources = more.animated_sources;
            gui_sprite_keys = more.gui_sprites;
            // A generated sprite keeps the generation the pack resolved over as
            // its logical size, as a walked file's gui_size does: the pack's
            // own hi-res source (a paletted permutation's palette, a renamed
            // texture) is no logical size. The defaults' own generation names
            // every sprite they generate; a sprite only the pack generates
            // keeps its own size.
            let generation = if defaults.same_generation(root) {
                root.underlay()
            } else {
                Some(defaults)
            };
            if let Some(generation) = generation {
                let default_generated = gui_sprite::atlas_sprites(generation, &[], false);
                for (name, w, h, _) in default_generated.images {
                    gui_sizes.entry(name).or_insert((w, h));
                }
            }
            for (image, image_flags, is_animated) in cit_sprites(root, &images) {
                cit_names.insert(image.0.clone());
                if let Some(f) = image_flags {
                    flags.insert(image.0.clone(), f);
                }
                if is_animated {
                    animated.push(image.0.clone());
                }
                images.push(image);
            }
        }
        // The title screen's "JAVA EDITION" banner reads "RUST EDITION".
        // Without horizon-extras the original static banner is retained; with it, the
        // live overlay is also disabled when a pack claims LIVE_SPRITE.
        let extras_enabled =
            crate::options_ui::HORIZON_EXTRAS.load(std::sync::atomic::Ordering::Relaxed);
        let live_edition = extras_enabled
            && !images
                .iter()
                .any(|i| i.0 == crate::title_edition::LIVE_SPRITE);
        let edition_palette = if extras_enabled
            && let Some(edition) = images
                .iter_mut()
                .find(|i| i.0 == crate::title_edition::SPRITE)
            && let Some((pixels, palette)) =
                crate::title_edition::rust_edition_with_palette(edition.1, edition.2, &edition.3)
        {
            edition.3 = pixels;
            live_edition.then_some(palette)
        } else {
            None
        };
        if edition_palette.is_some() {
            images.push((
                crate::title_edition::LIVE_SPRITE.into(),
                crate::title_edition::LIVE_WIDTH as u32,
                crate::title_edition::LIVE_HEIGHT as u32,
                Vec::new(),
            ));
        }
        images.push(("horizon/white".into(), 4, 4, vec![255; 64]));
        // The controller's art, unless a pack brought its own (walked above, as a mod's GUI
        // textures are).
        for image in crate::pad_glyph::images().chain(crate::mark_sprite::image()) {
            if !images.iter().any(|i| i.0 == image.0) {
                images.push(image);
            }
        }
        // The controller art filtered to the size a view at GUI scale 1 draws it (the
        // sprite a pack replaces included): the packed art is twice that, and nearest
        // sampling halves it at scale 1, dropping the thin strokes of a pack's art.
        let (scale_one, scale_one_names) = crate::pad_glyph::scale_one_images(&images, &animated);
        images.extend(scale_one);
        if full {
            // Official Recipes artwork from Just Enough Items, under MIT.
            for (name, png) in crate::jei_sprites::SPRITES {
                let (width, height, rgba) = decode_bytes(png)?;
                images.push((format!("horizon/jei/{name}"), width, height, rgba));
            }
            Self::slots(&mut images, crate::trims::slot_size(root), mod_image);
            images.push((MISSING_SPRITE.into(), 16, 16, missing_image()));
        }
        // Blurred sprites are sampled linearly in the atlas (screen.wgsl): a
        // border wrapped from their own edges keeps the filter off their
        // neighbours, as repeat addressing of their own texture would.
        let mut bordered = std::collections::HashSet::new();
        for image in &mut images {
            if flags.get(&image.0).is_some_and(|f: &TextureFlags| f.blur) {
                *image = wrap_border(image);
                bordered.insert(image.0.clone());
            }
        }
        if full {
            let (width, height, rgba) =
                decode_bytes(include_bytes!("jei_recipes/config_button.png"))?;
            images.push(("horizon/recipes/settings".to_owned(), width, height, rgba));
        }
        images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
        // Only now, once the threaded decoding above is done, wait for the
        // device (as block-texture planning does), so the atlas is laid out
        // for the GPU it will be uploaded to without serializing decoding
        // behind the GPU opening. An explicit limit (a test's) needs no wait.
        let atlas_limit = atlas_limit_override.unwrap_or_else(|| {
            crate::gfx::await_adapter();
            atlas_limit()
        });
        // Sprites written after packing (animations) or read by place with something of their
        // own (material maps, a sampler from `blur` or `clamp`) never share one.
        let sampled = flags.iter().filter(|(_, f)| **f != TextureFlags::default());
        let pinned: HashSet<String> = (animated.iter().chain(maps.keys()))
            .chain(sampled.map(|(name, _)| name))
            .cloned()
            .collect();
        let (width, placements, glyph_region) = Self::layout_shrinking_largest(
            &mut images,
            &mut animated,
            &mut gui_sizes,
            &cit_names,
            |images| reducible_model_sprites(root, images, &bordered),
            &pinned,
            atlas_limit,
        )
        .or_else(|error| -> Result<_> {
            let (keep, bitmap_fonts) = full_size_sprites(root, &images, &bordered);
            let capped = Self::layout_capping_mod_textures(
                &mut images,
                &mut gui_sizes,
                &keep,
                &mod_namespaces(),
                &pinned,
                atlas_limit,
            );
            if let Ok(layout) = capped {
                log::warn!(
                    "reduced the resolution of mods' HUD textures to keep the resource packs: {error}"
                );
                return Ok(layout);
            }
            if let Ok(layout) =
                Self::layout_reducing_hires(&mut images, &gui_sizes, &pinned, atlas_limit)
            {
                log::warn!(
                    "reduced the pack's high-resolution sprites toward their logical sizes to keep the resource pack: {error}"
                );
                return Ok(layout);
            }
            let layout = Self::layout_halving(
                &mut images,
                &mut gui_sizes,
                &bordered,
                &keep,
                &bitmap_fonts,
                &pinned,
                atlas_limit,
            )?;
            log::warn!(
                "halved the larger HUD sprites to fit a {atlas_limit}x{atlas_limit} atlas and keep the resource pack: {error}"
            );
            Ok(layout)
        })?;
        let places: HashSet<&(u32, u32)> = placements.iter().collect();
        log::info!(
            "Horizon: HUD atlas packing: {} images in {} places ({} repeats share one)",
            images.len(),
            places.len(),
            images.len() - places.len()
        );
        // A multiple of 1024 rather than a power of two: the default resources
        // need 4096x5120 (8192 rows before), Faithful 32x 4096x12288 (16384).
        let height = (glyph_region + GLYPH_ROWS).next_multiple_of(1024);
        let bytes = atlas_bytes(width, height)
            .ok_or_else(|| format!("a {width}x{height} atlas is past the 1 GiB limit"))?;
        let mut pixels = vec![0u8; bytes];
        let mut sprites = HashMap::new();
        let mut at_scale_one = HashMap::new();
        let mut translucent = HashSet::new();
        for ((name, w, h, data), (px, py)) in images.iter().zip(placements) {
            if data
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] != 0 && p[3] != 255)
            {
                translucent.insert(name.clone());
            }
            if !data.is_empty() {
                for row in 0..*h {
                    let src = &data[(row * w * 4) as usize..((row + 1) * w * 4) as usize];
                    let dst = (((py + row) * width + px) * 4) as usize;
                    pixels[dst..dst + (w * 4) as usize].copy_from_slice(src);
                }
            }
            let b = u32::from(bordered.contains(name));
            let (px, py, w, h) = (px + b, py + b, w - 2 * b, h - 2 * b);
            // A sprite's logical size is its rect's: the region the UVs cover,
            // past the wrapped border, whatever the default named.
            let (gw, gh) = gui_sizes.get(name).copied().unwrap_or((w, h));
            let rect = Rect {
                u0: px as f32 / width as f32,
                v0: py as f32 / height as f32,
                u1: (px + w) as f32 / width as f32,
                v1: (py + h) as f32 / height as f32,
                w: gw,
                h: gh,
            };
            // The scale-1 copy is kept apart from `sprites`: only the glyph that draws
            // it looks it up, and nothing else may take it for a texture of its own.
            match scale_one_names.get(name) {
                Some(base) => at_scale_one.insert(base.clone(), rect),
                None => sprites.insert(name.clone(), rect),
            };
        }
        // Every animated sprite animates: the packed strip is the raw first
        // frame, while the mcmeta's frame list may start anywhere, so each
        // animation's frame(0) overwrites its atlas rect before drawing.
        let mut loaded = crate::sprites::Sprites::new(root.clone());
        let mut default_sprites = None;
        let mut sprite_animations = Vec::new();
        animated.sort();
        for name in animated {
            let Some(rect) = sprites.get(&name).copied() else {
                continue;
            };
            // Another namespace's sprite is named with it (`lobby:item/...`).
            let source_name = animated_sources
                .get(&name)
                .map_or(name.as_str(), String::as_str);
            let id = if source_name.contains(':') {
                source_name.to_owned()
            } else {
                format!("minecraft:{source_name}")
            };
            let loader = if default_gui_animations.contains(&name) {
                let Some(shadow) = shadow else { continue };
                default_sprites.get_or_insert_with(|| crate::sprites::Sprites::new(shadow.clone()))
            } else {
                &mut loaded
            };
            let Ok(layer) = loader.insert(&id) else {
                continue;
            };
            let Some(animation) = loader.animations.iter().find(|a| a.layer == layer).cloned()
            else {
                continue;
            };
            let (tw, th) = rect.texels((width, height));
            let image = animation.resized_pixels(animation.frame(0), tw, th);
            let x = (rect.u0 * width as f32).round() as usize;
            let y = (rect.v0 * height as f32).round() as usize;
            let row_bytes = tw as usize * 4;
            for row in 0..th as usize {
                let dst = ((y + row) * width as usize + x) * 4;
                let src = row * row_bytes;
                pixels[dst..dst + row_bytes].copy_from_slice(&image[src..src + row_bytes]);
            }
            sprite_animations.push((rect, animation));
        }
        // Each mapped texture's maps at its size in the atlas, paged.
        let material_maps = if maps.is_empty() {
            Default::default()
        } else {
            let mapped: Vec<crate::paged_maps::SpriteMaps> = maps
                .iter()
                .filter_map(|(name, m)| {
                    let rect = sprites.get(name)?;
                    let (tw, th) = rect.texels((width, height));
                    let x = (rect.u0 * width as f32).round() as u32;
                    let y = (rect.v0 * height as f32).round() as u32;
                    Some(crate::paged_maps::SpriteMaps {
                        rect: [x, y, tw, th],
                        maps: m.each_ref().map(|map| {
                            let (mw, mh, pixels) = map.as_ref()?;
                            crate::paged_maps::fit(pixels, (*mw, *mh), (tw, th))
                        }),
                    })
                })
                .collect();
            crate::paged_maps::build((width, height), &mapped, atlas_limit)
        };
        let white = sprites["horizon/white"];
        let glint = Self::glint_texture(root, defaults, "enchanted_glint_item");
        let glint_armor = Self::glint_texture(root, defaults, "enchanted_glint_armor");
        let font = crate::font::Font::load_over(
            root,
            defaults,
            &sprites,
            &pixels,
            (width, height),
            (glyph_region, height - glyph_region),
            white,
        );
        let gui_sprites: HashMap<String, Option<Rect>> = gui_sprite_keys
            .into_iter()
            .map(|(gui_id, packed_key)| {
                (
                    gui_id,
                    packed_key.and_then(|key| sprites.get(&key).copied()),
                )
            })
            .collect();
        Ok(Self {
            pictures: std::sync::Mutex::new(pictures::Cache::new(root, defaults)),
            revision: Self::next_revision(),
            material_maps: std::sync::Arc::new(material_maps),
            weather_streaks: crate::weather::atlas_streaks(
                &pixels,
                (width, height),
                |name| sprites.get(name).copied(),
                |r| (sprite_animations.iter()).any(|(a, _)| [a.u0, a.v0] == [r.u0, r.v0]),
            ),
            galactic_widths: galactic_widths(&sprites, &pixels, width, height),
            pixels,
            packed: None,
            width,
            height,
            sprites,
            gui_sprites,
            at_scale_one,
            object_skins: HashMap::new(),
            object_skins_revision: Self::next_revision(),
            translucent,
            flags,
            sprite_animations,
            glint,
            glint_armor,
            text_shaders: Default::default(),
            model_shaders: Default::default(),
            lines_shader: None,
            sky_shader: None,
            stars_shader: None,
            sunrise_shader: None,
            water_shader: None,
            lightmap_shader: None,
            blit_shader: None,
            gui_shader: None,
            sprite_modifiers: Default::default(),
            random_textures,
            emissive,
            blinks,
            font,
            white,
            dynamic_sprites: HashMap::new(),
            edition_palette,
        })
    }
    /// `misc/<name>.png` on its own, or a transparent texel if the resource
    /// pack lacks it.
    fn glint_texture(
        root: &ResourceSource,
        defaults: &ResourceSource,
        name: &str,
    ) -> (Vec<u8>, u32, u32) {
        let relative = format!("assets/minecraft/textures/misc/{name}.png");
        let source = if root.contains(&relative) {
            root
        } else {
            defaults
        };
        decode_resource(source, &relative)
            .map_or((vec![0; 4], 1, 1), |(w, h, pixels)| (pixels, w, h))
    }
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct HudVertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: u32,
    pub depth: f32,
    /// The `GLINT_TEXTURING` UV into the repeating glint texture, unused
    /// unless `uv.x >= 2`.
    pub glint_uv: [f32; 2],
    /// Packed ABGR tint for CIT glint vertices (`hud/tint.rs`): the layer's
    /// texture slot stays in `color`'s red channel and its intensity in alpha,
    /// so the RGB tint `fs_cit_glint` multiplies by rides here instead.
    /// `u32::MAX` (opaque white) leaves the layer's colour unchanged.
    pub cit_tint: u32,
    /// Zero for ordinary vertices, one for native HUD text, two and up for pack font pages.
    /// Pack pages use `glint_uv` for their UV and keep `uv` for native drawing.
    pub text: u32,
}

const NATIVE_HUD_TEXT: u32 = 1;
/// The font page of a GUI-atlas sprite glyph in world text (an atlas `ObjectInfo`): a pack's
/// `core/text` draws it over the atlas (`gfx::core_text`), as vanilla's
/// `RenderTypes.text(atlas)` does. No font page reaches this number.
pub(crate) const ATLAS_PAGE: u32 = u32::MAX - NATIVE_HUD_TEXT;

impl HudVertex {
    pub(crate) fn set_font_page(&mut self, page: u32) {
        self.text = page + NATIVE_HUD_TEXT;
    }

    /// Carry a baked font page through the GUI-to-world quad conversion.
    /// The entity shaders use only the first two light bytes for text.
    pub fn world_text_vertex(self, pos: [f32; 3], layer: u32, light: u32) -> crate::mesher::Vertex {
        let [lo, hi, page_a, page_b] = self.text.saturating_sub(NATIVE_HUD_TEXT).to_le_bytes();
        crate::mesher::Vertex {
            pos,
            uv: self.uv,
            layer,
            color: self.color,
            light: (light & 0xffff) | (u32::from(u16::from_le_bytes([lo, hi])) << 16),
            normal: [page_a as i8, page_b as i8, 0, 0],
            glint_uv: self.glint_uv,
        }
    }
}

/// `BakedSheetGlyph.buildEffect`: a decoration uses a different UV corner order than a character.
fn stamp_text_effect(vertices: &mut [HudVertex], effect: crate::font::PageGlyph) {
    let r = effect.glyph.rect.unwrap();
    let uv = [[r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1], [r.u0, r.v0]];
    for (i, v) in vertices.iter_mut().enumerate() {
        v.glint_uv = uv[[0, 1, 2, 0, 2, 3][i % 6]];
        v.set_font_page(effect.page);
    }
}
/// Sutherland-Hodgman against one half plane, interpolating every attribute.
fn clip_polygon(poly: &[HudVertex], axis: usize, limit: f32, keep_below: bool) -> Vec<HudVertex> {
    let inside = |v: &HudVertex| {
        if keep_below {
            v.pos[axis] < limit
        } else {
            v.pos[axis] >= limit
        }
    };
    let lerp = |a: &HudVertex, b: &HudVertex, t: f32| {
        let mix = |p: f32, q: f32| p + (q - p) * t;
        let mut v = *a;
        v.pos = [mix(a.pos[0], b.pos[0]), mix(a.pos[1], b.pos[1])];
        v.uv = [mix(a.uv[0], b.uv[0]), mix(a.uv[1], b.uv[1])];
        v.depth = mix(a.depth, b.depth);
        // A shaded shape (a gradient, `hud_kit::shapes`) keeps its colours across the cut.
        v.color = crate::hud_kit::shapes::mix_colour(a.color, b.color, t);
        v.glint_uv = [
            mix(a.glint_uv[0], b.glint_uv[0]),
            mix(a.glint_uv[1], b.glint_uv[1]),
        ];
        v.pos[axis] = limit;
        v
    };
    let mut out = Vec::with_capacity(poly.len() + 2);
    for i in 0..poly.len() {
        let (a, b) = (&poly[i], &poly[(i + 1) % poly.len()]);
        let (ia, ib) = (inside(a), inside(b));
        if ia {
            out.push(*a);
        }
        if ia != ib {
            let t = (limit - a.pos[axis]) / (b.pos[axis] - a.pos[axis]);
            out.push(lerp(a, b, t));
        }
    }
    out
}
/// Scale inputs for one view, copied from its owner's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuiScale {
    pub requested: u32,
    pub unicode: bool,
}

/// One positioned glyph prepared while drawing HUD text, held in [`HudGlyphScratch`]
/// so text draws reuse one backing buffer across calls.
struct PreparedGlyph {
    x: f32,
    glyph: crate::font::Glyph,
    page: Option<crate::font::PageGlyph>,
    effect: Option<crate::font::PageGlyph>,
    color: u32,
    custom_shadow: Option<u32>,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    first: bool,
    advance: f32,
    object: Option<crate::text::InlineObject>,
}

/// Reusable scratch buffer for prepared glyphs across [`HudBatch`] text draws.
///
/// Store one in the HUD owner and pass it to [`HudBatch::text_with_scratch`],
/// [`HudBatch::text_styled_with_scratch`], or [`crate::hud_layout::paint_with_scratch`]
/// so text draws reuse one backing allocation while [`HudBatch`] keeps its public fields.
#[derive(Default)]
pub struct HudGlyphScratch(Vec<PreparedGlyph>);

impl HudGlyphScratch {
    /// Create an empty glyph scratch buffer.
    pub fn new() -> Self {
        Self(Vec::new())
    }

    /// Clear any staged glyphs while retaining the backing allocation.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Returns `true` when no prepared glyphs are currently staged.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Current backing capacity of the reusable glyph buffer.
    pub fn capacity(&self) -> usize {
        self.0.capacity()
    }
}

/// One frame of overlay geometry in GUI pixels.
pub struct HudBatch {
    pub pictures: Vec<Arc<pictures::Picture>>,
    pub vertices: Vec<HudVertex>,
    pub scale: f32,
    pub width: f32,
    pub height: f32,
    /// Glyph pixels to upload into the atlas before drawing.
    pub patches: Vec<crate::font::Patch>,
    /// Vertex ranges with another blend or depth/scissor state, in order.
    pub blends: Vec<(std::ops::Range<u32>, Blend)>,
    next_scene_pass: u32,
    /// The textures and time of the `Blend::EndPortal` runs.
    pub end_portal: EndPortalFill,
    /// `options.glintStrength` for the glint pass (`GlintAlpha`).
    pub glint_alpha: f32,
    /// PvP & HUD's glint colour (`pvp::Tweaks::glint_texel`), 0 for vanilla's.
    pub glint_colour: u32,
    /// A resource pack text shader's `GameTime`: the day's fraction
    /// (`gameTime % 24000` and the partial tick, over 24000).
    pub game_time: f32,
    pub(crate) text_blocks: Vec<[u8; 256]>,
    /// Screen's first vertex: the preceding HUD is part of its blurred background.
    pub blur_at: u32,
    /// Player object profiles encountered while painting text this frame.
    pub inline_profiles: Vec<std::sync::Arc<serde_json::Value>>,
    /// The stock HUD's hotbar origin while that layer is drawing and in its post hooks.
    pub stock_hotbar_origin: Option<[f32; 2]>,
    /// Queued dynamic-texture mutations to apply into `dynamic_store` before drawing.
    pub dynamic_commands: Vec<dynamic_textures::DynamicTextureCommand>,
    /// Shared GPU dynamic-texture store for `Blend::DynamicTexture` and `Blend::DepthDynamicTexture`.
    pub dynamic_store:
        Option<std::sync::Arc<std::sync::Mutex<dynamic_textures::DynamicTextureGpuStore>>>,
}

/// How a GUI scene overlay compares against the scene's opaque depth.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OverlayDepth {
    /// Hide pixels behind scene geometry.
    Tested,
    /// Draw regardless of scene geometry.
    ThroughWalls,
}

/// How a run of HUD vertices blends and tests depth.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Blend {
    Picture(u64),
    /// A client mod's standalone dynamic GPU texture, keyed by handle.
    DynamicTexture(u32),
    /// Alpha blending with an isolated depth buffer, pixel scissor, and a standalone dynamic GPU texture.
    DepthDynamicTexture([u32; 4], u32, Option<u32>),
    /// `BlendFunction.TRANSLUCENT`.
    Alpha,
    /// `BlendFunction.INVERT` (`RenderPipelines.CROSSHAIR`, `GUI_INVERT`).
    Invert,
    /// `BlendFunction.ADDITIVE` (`RenderPipelines.GUI_TEXT_HIGHLIGHT`).
    Additive,
    /// `SRC_ALPHA, ONE` for color; leave destination alpha unchanged.
    AlphaAdd,
    /// `dst - src * src_alpha` for color; leave destination alpha unchanged.
    AlphaSubtract,
    /// Alpha blending with an isolated depth buffer and a pixel scissor.
    Depth([u32; 4]),
    /// The glint over the `Depth` run before it with the same scissor, in its
    /// pass: `RenderPipelines.GLINT`'s additive blend, depth tested against the
    /// model and never written.
    DepthGlint([u32; 4]),
    /// One run in a scene's isolated depth pass. `overlay` is `None` for its
    /// depth-writing base geometry, or the depth test for a read-only overlay.
    DepthScene {
        clip: [u32; 4],
        pass: u32,
        overlay: Option<OverlayDepth>,
    },
    /// `RenderPipelines.VIGNETTE`: the destination darkened by the texture
    /// (`ZERO, ONE_MINUS_SRC_COLOR`).
    Vignette,
    /// `RenderPipelines.END_PORTAL` as a GUI fill: the End portal's layers
    /// projected from the screen (`HudBatch::end_portal` sets the textures).
    EndPortal,
    /// An OptiFine CIT glint layer (`cit_glint`), blended as entry `n` of
    /// `GlintTextures::blends` says.
    CitGlint(u8),
    /// `RenderPipelines.GUI` (or its blend variants), with an optional GUI-space scissor.
    GuiFill(GuiFill, Option<[u32; 4]>),
    /// `GuiGraphicsExtractor.blit(GUI_TEXTURED, texture, ...)` as vanilla draws it: one quad
    /// with the blit's own UVs, which the pack's `position_tex_color` draws with picture `id`
    /// as `Sampler0` ([`HudBatch::pack_blit`]).
    PackBlit(u64),
    PackBlitClipped(u64, [u32; 4]),
    /// The same blit as the atlas tiles it draws natively, translucent: drawn unless the pack's
    /// shader draws the `PackBlit` of picture `id` after it.
    PackBlitNative(u64),
    /// A baked GUI item material, with `Lighting.Entry.ITEMS_3D` when true
    /// and `ITEMS_FLAT` when false.
    ItemModel(bool),
    /// [`HudBatch::blur_region`]: not drawn with the batch. The renderer blurs what was drawn
    /// before it under these quads, by the strength whose bits this holds.
    Region(u32),
}

/// The blend selected by `GuiGraphicsExtractor.fill` and `textHighlight`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GuiFill {
    Alpha,
    Invert,
    Additive,
}

impl Blend {
    fn core_scissor(self) -> Option<[u32; 4]> {
        match self {
            Self::GuiFill(_, clip) => clip,
            Self::PackBlitClipped(_, clip) => Some(clip),
            _ => None,
        }
    }

    fn depth_clip(self) -> Option<[u32; 4]> {
        match self {
            Self::Depth(clip)
            | Self::DepthGlint(clip)
            | Self::DepthDynamicTexture(clip, _, _)
            | Self::DepthScene { clip, .. } => Some(clip),
            _ => None,
        }
    }

    fn shares_depth_pass(self, next: Self) -> bool {
        match (self, next) {
            (
                Self::Depth(a)
                | Self::DepthGlint(a)
                | Self::DepthScene { clip: a, .. }
                | Self::DepthDynamicTexture(a, _, Some(_)),
                Self::DepthGlint(b),
            ) => a == b,
            (
                Self::DepthScene {
                    clip: a, pass: p, ..
                }
                | Self::DepthDynamicTexture(a, _, Some(p)),
                Self::DepthScene {
                    clip: b, pass: q, ..
                }
                | Self::DepthDynamicTexture(b, _, Some(q)),
            ) => p == q && a == b,
            _ => false,
        }
    }

    /// Keep vanilla's input vertices intact; its scissor runs after the pack's vertex shader.
    fn scissor_core(&mut self, mut clip: [f32; 4]) {
        if let Some(old) = self.core_scissor() {
            let [x0, y0, x1, y1] = old.map(f32::from_bits);
            clip = [
                x0.max(clip[0]),
                y0.max(clip[1]),
                x1.min(clip[2]),
                y1.min(clip[3]),
            ];
        }
        let clip = clip.map(f32::to_bits);
        *self = match *self {
            Self::GuiFill(mode, _) => Self::GuiFill(mode, Some(clip)),
            Self::PackBlit(id) | Self::PackBlitClipped(id, _) => Self::PackBlitClipped(id, clip),
            _ => return,
        };
    }
}
/// What a `Blend::EndPortal` fill samples: the atlas rects (u0, v0, width,
/// height) of `end_sky.png` and `end_portal.png`, and the `GameTime` uniform.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EndPortalFill {
    pub sprites: [[f32; 4]; 2],
    pub game_time: f32,
}

/// `GuiRenderState.findAppropriateNode`: a wholly scissored rectangle is not extracted.
fn intersects_scissor(q: &[HudVertex; 6], [x0, y0, x1, y1]: [f32; 4]) -> bool {
    let mut lo = q[0].pos;
    let mut hi = lo;
    for v in [&q[1], &q[2], &q[5]] {
        for axis in 0..2 {
            lo[axis] = lo[axis].min(v.pos[axis]);
            hi[axis] = hi[axis].max(v.pos[axis]);
        }
    }
    lo[0].max(x0) < hi[0].min(x1) && lo[1].max(y0) < hi[1].min(y1)
}
/// What [`HudBatch::clip_since`] keeps of quad `q` inside `x0, y0, x1, y1`, appended to `out`.
fn clip_quad(q: [HudVertex; 6], [x0, y0, x1, y1]: [f32; 4], out: &mut Vec<HudVertex>) {
    // A quad wholly inside keeps all of itself. One wholly outside keeps nothing. Only a quad
    // across an edge is cut below.
    let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for v in &q {
        for axis in 0..2 {
            lo[axis] = lo[axis].min(v.pos[axis]);
            hi[axis] = hi[axis].max(v.pos[axis]);
        }
    }
    if lo[0] >= x0 && hi[0] <= x1 && lo[1] >= y0 && hi[1] <= y1 {
        out.extend_from_slice(&q);
        return;
    }
    if hi[0] <= x0 || lo[0] >= x1 || hi[1] <= y0 || lo[1] >= y1 {
        return;
    }
    let corners = [q[0], q[1], q[2], q[5]];
    let (mut x_lo, mut x_hi) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut y_lo, mut y_hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for v in &corners {
        x_lo = x_lo.min(v.pos[0]);
        x_hi = x_hi.max(v.pos[0]);
        y_lo = y_lo.min(v.pos[1]);
        y_hi = y_hi.max(v.pos[1]);
    }
    let find = |x: f32, y: f32| corners.iter().find(|v| v.pos == [x, y]).copied();
    let rect = (
        find(x_lo, y_lo),
        find(x_hi, y_lo),
        find(x_hi, y_hi),
        find(x_lo, y_hi),
    );
    let rect = match rect {
        (Some(tl), Some(tr), Some(br), Some(bl))
            if (0..2).all(|i| ((tl.uv[i] + br.uv[i]) - (tr.uv[i] + bl.uv[i])).abs() <= 1e-5) =>
        {
            Some((tl, tr, br, bl))
        }
        _ => None,
    };
    let Some((tl, tr, br, bl)) = rect else {
        for tri in [[q[0], q[1], q[2]], [q[3], q[4], q[5]]] {
            let area = (tri[1].pos[0] - tri[0].pos[0]) * (tri[2].pos[1] - tri[0].pos[1])
                - (tri[2].pos[0] - tri[0].pos[0]) * (tri[1].pos[1] - tri[0].pos[1]);
            if area == 0.0 {
                continue;
            }
            let mut poly = tri.to_vec();
            for (axis, limit, keep_below) in
                [(0, x0, false), (0, x1, true), (1, y0, false), (1, y1, true)]
            {
                poly = clip_polygon(&poly, axis, limit, keep_below);
            }
            for i in 1..poly.len().saturating_sub(1) {
                let (a, b, c) = (poly[0], poly[i], poly[i + 1]);
                out.extend_from_slice(&[a, b, c, a, c, c]);
            }
        }
        return;
    };
    let (cx0, cy0) = (x_lo.max(x0), y_lo.max(y0));
    let (cx1, cy1) = (x_hi.min(x1), y_hi.min(y1));
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }
    let t = |p: f32, lo: f32, hi: f32| if hi == lo { 0.0 } else { (p - lo) / (hi - lo) };
    let corner = |x, y| {
        clip_corner::clip_corner(
            [tl, tr, br, bl],
            [x, y],
            [t(x, x_lo, x_hi), t(y, y_lo, y_hi)],
        )
    };
    let c = [
        corner(cx0, cy0),
        corner(cx1, cy0),
        corner(cx1, cy1),
        corner(cx0, cy1),
    ];
    out.extend([0, 1, 2, 0, 2, 3].map(|i| c[i]));
}

impl HudBatch {
    /// Window.calculateScale: the largest scale keeping >= 320x240 GUI pixels,
    /// capped by the GUI Scale option (0 = auto).
    pub fn new(window: [u32; 2], inputs: GuiScale) -> Self {
        let gui =
            horizon_client_input::window::GuiSize::new(window, inputs.requested, inputs.unicode);
        Self::with_gui_size(gui)
    }
    /// An offscreen or test batch, independent of the active view's settings.
    pub fn scratch(window: [u32; 2]) -> Self {
        Self::with_gui_size(horizon_client_input::window::GuiSize::new(window, 0, false))
    }
    fn with_gui_size(gui: horizon_client_input::window::GuiSize) -> Self {
        Self {
            pictures: Vec::new(),
            vertices: Vec::new(),
            scale: gui.scale as f32,
            width: gui.size[0] as f32,
            height: gui.size[1] as f32,
            patches: Vec::new(),
            blends: Vec::new(),
            next_scene_pass: 0,
            end_portal: EndPortalFill::default(),
            glint_alpha: 0.75,
            glint_colour: 0,
            game_time: 0.0,
            text_blocks: Vec::new(),
            blur_at: 0,
            inline_profiles: Vec::new(),
            stock_hotbar_origin: None,
            dynamic_commands: Vec::new(),
            dynamic_store: None,
        }
    }
    /// Clear all geometry and per-frame state for reuse with `window` and `inputs`,
    /// retaining the backing allocations of its buffers.
    pub fn reset(&mut self, window: [u32; 2], inputs: GuiScale) {
        let gui =
            horizon_client_input::window::GuiSize::new(window, inputs.requested, inputs.unicode);
        self.reset_with_gui_size(gui);
    }
    /// Clear all geometry and per-frame state for reuse with `gui`, retaining buffer capacity.
    pub fn reset_with_gui_size(&mut self, gui: horizon_client_input::window::GuiSize) {
        self.pictures.clear();
        self.vertices.clear();
        self.scale = gui.scale as f32;
        self.width = gui.size[0] as f32;
        self.height = gui.size[1] as f32;
        self.patches.clear();
        self.blends.clear();
        self.next_scene_pass = 0;
        self.end_portal = EndPortalFill::default();
        self.glint_alpha = 0.75;
        self.glint_colour = 0;
        self.game_time = 0.0;
        self.text_blocks.clear();
        self.blur_at = 0;
        self.inline_profiles.clear();
        self.stock_hotbar_origin = None;
        self.dynamic_commands.clear();
        self.dynamic_store = None;
    }
    /// Appends `other`'s geometry after this batch's: its vertex ranges are rebased, and its
    /// scene passes take identities after this batch's own, so two scenes that happen to be
    /// pass 0 in both batches stay apart.
    pub fn append(&mut self, other: &mut HudBatch) {
        let base = self.vertices.len() as u32;
        let pass = self.next_scene_pass;
        let mut passes = other.next_scene_pass;
        for (range, blend) in &mut other.blends {
            range.start += base;
            range.end += base;
            if let Blend::DepthScene { pass: at, .. } = blend {
                passes = passes.max(*at + 1);
                *at += pass;
            }
        }
        self.next_scene_pass = pass + passes;
        self.blends.append(&mut other.blends);
        self.vertices.append(&mut other.vertices);
        self.patches.append(&mut other.patches);
        self.pictures.append(&mut other.pictures);
        self.inline_profiles.append(&mut other.inline_profiles);
    }
    /// Takes back the geometry in `vertices`: what follows moves down, with its blends.
    pub fn remove(&mut self, vertices: std::ops::Range<usize>) {
        let (start, end) = (vertices.start as u32, vertices.end as u32);
        let moved = |at: u32| at.min(start) + at.saturating_sub(end);
        self.blends.retain_mut(|(range, _)| {
            *range = moved(range.start)..moved(range.end);
            range.start < range.end
        });
        self.blur_at = moved(self.blur_at);
        self.vertices.drain(vertices);
    }
    /// Draw the vertices added since `start` with the inverting blend.
    pub fn invert_since(&mut self, start: usize) {
        self.blend_since(start, Blend::Invert);
    }
    /// Draw the vertices added since `start` with `blend`.
    pub fn blend_since(&mut self, start: usize, blend: Blend) {
        let range = start as u32..self.vertices.len() as u32;
        if range.is_empty() || blend == Blend::Alpha {
            return;
        }
        match self.blends.last_mut() {
            Some((last, b))
                if last.end == range.start && *b == blend && !matches!(blend, Blend::Region(_)) =>
            {
                last.end = range.end
            }
            _ => self.blends.push((range, blend)),
        }
    }
    /// `GuiGraphicsExtractor.textHighlight`: with `invert_text` the area's
    /// colours are inverted first (white text on a dark field turns blue on
    /// white), then blue is added.
    pub fn text_highlight(
        &mut self,
        atlas: &HudAtlas,
        (x, y, w, h): (f32, f32, f32, f32),
        invert_text: bool,
    ) {
        if invert_text {
            self.fill_with(
                atlas,
                [x, y, w, h],
                rgba(255, 255, 255, 255),
                GuiFill::Invert,
            );
        }
        self.fill_with(atlas, [x, y, w, h], rgba(0, 0, 255, 255), GuiFill::Additive);
    }
    /// Blurs what is drawn so far under `rect` (`[x, y, w, h]`), its corners rounded by
    /// `corner_radius`, by `strength` framebuffer pixels (`menuBackgroundBlurriness`'s unit).
    /// Draws nothing for a rectangle without area.
    pub fn blur_region(&mut self, rect: [f32; 4], corner_radius: f32, strength: f32) {
        let [x, y, w, h] = rect;
        if !(w > 0.0 && h > 0.0) {
            return;
        }
        let half = [w / 2.0, h / 2.0];
        let radius = corner_radius.clamp(0.0, half[0].min(half[1]));
        let start = self.vertices.len();
        // `uv` is the offset from the centre and `glint_uv` the half size, so a pose that
        // moves or scales the quad, or a clip that cuts it, keeps its corners.
        for [sx, sy] in [
            [-1.0, -1.0],
            [1.0, -1.0],
            [1.0, 1.0],
            [-1.0, -1.0],
            [1.0, 1.0],
            [-1.0, 1.0],
        ] {
            let offset = [sx * half[0], sy * half[1]];
            self.vertices.push(HudVertex {
                pos: [x + half[0] + offset[0], y + half[1] + offset[1]],
                uv: offset,
                color: u32::MAX,
                depth: radius,
                glint_uv: half,
                cit_tint: u32::MAX,
                text: 0,
            });
        }
        self.blend_since(start, Blend::Region(strength.to_bits()));
    }
    /// The [`Self::blur_region`] runs of `vertices`, in order, each with its strength.
    pub(crate) fn blur_regions(
        &self,
        vertices: std::ops::Range<u32>,
    ) -> impl Iterator<Item = (std::ops::Range<u32>, f32)> + '_ {
        self.blends.iter().filter_map(move |(run, blend)| {
            let Blend::Region(strength) = *blend else {
                return None;
            };
            let run = run.start.max(vertices.start)..run.end.min(vertices.end);
            (!run.is_empty()).then(|| (run, f32::from_bits(strength)))
        })
    }
    /// The vertex ranges in order, each with its blend.
    pub fn runs(&self) -> Vec<(std::ops::Range<u32>, Blend)> {
        let mut out = Vec::new();
        let mut at = 0;
        for (r, blend) in &self.blends {
            if r.start > at {
                out.push((at..r.start, Blend::Alpha));
            }
            out.push((r.clone(), *blend));
            at = r.end;
        }
        let end = self.vertices.len() as u32;
        if end > at {
            out.push((at..end, Blend::Alpha));
        }
        out
    }
    fn runs_in(
        &self,
        vertices: std::ops::Range<u32>,
    ) -> SmallVec<[(std::ops::Range<u32>, Blend); 16]> {
        let mut runs = SmallVec::new();
        let mut at = vertices.start;
        for (range, blend) in &self.blends {
            if range.start > at {
                let start = at.max(vertices.start);
                let end = range.start.min(vertices.end);
                if start < end {
                    runs.push((start..end, Blend::Alpha));
                }
            }
            let start = range.start.max(vertices.start);
            let end = range.end.min(vertices.end);
            if start < end {
                runs.push((start..end, *blend));
            }
            at = at.max(range.end);
        }
        let end = (self.vertices.len() as u32).min(vertices.end);
        if at < end {
            runs.push((at.max(vertices.start)..end, Blend::Alpha));
        }
        runs
    }

    /// Emit an expanded Java quad in its original corner order.
    fn core_quad(&mut self, p: [[f32; 2]; 4], uv: [[f32; 2]; 4], color: [u32; 4]) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: p[i],
                uv: uv[i],
                color: color[i],
                depth: 0.0,
                glint_uv: [0.0, 0.0],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// `AbstractContainerScreen.init`: center in integer GUI coordinates.
    pub fn centered_origin(&self, width: f32, height: f32) -> (f32, f32) {
        (
            ((self.width - width) / 2.0).trunc(),
            ((self.height - height) / 2.0).trunc(),
        )
    }
    pub fn quad(&mut self, p: [[f32; 2]; 4], uv: [[f32; 2]; 4], color: u32) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: p[i],
                uv: uv[i],
                color,
                depth: 0.0,
                glint_uv: [0.0, 0.0],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// A quad whose texture is the `GLINT_TEXTURING` sample at `glint_uv`;
    /// `uv` is the item's atlas UV, which the shader masks by.
    pub fn quad_glint(
        &mut self,
        p: [[f32; 2]; 4],
        uv: [[f32; 2]; 4],
        glint_uv: [[f32; 2]; 4],
        color: u32,
    ) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: p[i],
                uv: uv[i],
                color,
                depth: 0.0,
                glint_uv: glint_uv[i],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    pub fn quad_3d(&mut self, p: [[f32; 3]; 4], uv: [[f32; 2]; 4], color: u32) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: [p[i][0], p[i][1]],
                uv: uv[i],
                color,
                depth: p[i][2],
                glint_uv: [0.0, 0.0],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// A face of `GuiItemAtlas.drawToSlot`. A non-glint model uses the spare
    /// glint attribute for its three signed, quantized normal components.
    pub fn item_model_quad(
        &mut self,
        p: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        normal: [f32; 3],
        color: u32,
        block_light: bool,
    ) {
        let start = self.vertices.len();
        self.quad_3d(p, uv, color);
        let normal = normal.into_iter().enumerate().fold(0u32, |bits, (i, n)| {
            bits | (((n.clamp(-1.0, 1.0) * 127.0).round() as i32 + 127) as u32) << (i * 8)
        });
        for v in &mut self.vertices[start..] {
            v.glint_uv[0] = normal as f32;
        }
        self.blend_since(start, Blend::ItemModel(block_light));
    }
    /// `RenderTypes.armorCutoutNoCullGlint` (and the items' glint types) over a
    /// [`Self::quad_3d`] face: `uv` is the face's atlas UV,
    /// which the shader masks by, and `glint_uv` the transformed glint UV.
    /// `armor` samples `enchanted_glint_armor` (`ARMOR_ENTITY_GLINT`), otherwise
    /// `enchanted_glint_item`. Drawn by [`Self::depth_glint_since`].
    pub fn quad_3d_glint(
        &mut self,
        p: [[f32; 3]; 4],
        uv: [[f32; 2]; 4],
        glint_uv: [[f32; 2]; 4],
        armor: bool,
    ) {
        let marker = if armor { 4.0 } else { 2.0 };
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: [p[i][0], p[i][1]],
                uv: [uv[i][0] + marker, uv[i][1]],
                color: u32::MAX,
                depth: p[i][2],
                glint_uv: glint_uv[i],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    /// Draw a sorted model with atlas and standalone faces sharing one depth range and pass.
    pub fn depth_materials_since(
        &mut self,
        start: usize,
        rect: [f32; 4],
        handles: impl Iterator<Item = Option<u32>>,
    ) {
        self.depth_materials_glint_since(start, self.vertices.len(), rect, handles);
    }

    /// Draw a sorted model with atlas and standalone faces, followed by glint faces from `glint`
    /// onward, all sharing one depth range and pass.
    pub fn depth_materials_glint_since(
        &mut self,
        start: usize,
        glint: usize,
        rect: [f32; 4],
        handles: impl Iterator<Item = Option<u32>>,
    ) {
        let glint = glint.clamp(start, self.vertices.len());
        let Some(clip) = self.normalize_depth_since(start, self.vertices.len(), 1.0, rect) else {
            return;
        };
        let pass = self.next_scene_pass;
        self.next_scene_pass += 1;
        for (i, handle) in handles.enumerate() {
            let blend = match handle {
                Some(handle) => Blend::DepthDynamicTexture(clip, handle, Some(pass)),
                None => Blend::DepthScene {
                    clip,
                    pass,
                    overlay: None,
                },
            };
            let at = (start + i * 6) as u32;
            match self.blends.last_mut() {
                Some((range, previous)) if *previous == blend && range.end == at => range.end += 6,
                _ => self.blends.push((at..at + 6, blend)),
            }
        }
        let end = self.vertices.len();
        if end > glint {
            self.blends
                .push((glint as u32..end as u32, Blend::DepthGlint(clip)));
        }
    }

    /// Keep per-vertex depth for an orthographic GUI model, with +z toward the viewer.
    pub fn depth_since(&mut self, start: usize, clip: [f32; 4]) {
        self.depth_glint_since(start, self.vertices.len(), clip);
    }
    /// `RenderPipelines.GLINT` after a GUI model: [`Self::depth_since`] for a model whose glint faces
    /// ([`Self::quad_3d_glint`]) follow its own from `glint`: both share the
    /// depth buffer, and the glint is drawn over the model in the same pass.
    pub fn depth_glint_since(&mut self, start: usize, glint: usize, clip: [f32; 4]) {
        let glint = glint.clamp(start, self.vertices.len());
        let Some(clip) = self.normalize_depth_since(start, self.vertices.len(), 1.0, clip) else {
            return;
        };
        // Separate previews clear depth independently, even if their scissors match.
        if glint > start {
            self.blends
                .push((start as u32..glint as u32, Blend::Depth(clip)));
        }
        let end = self.vertices.len();
        if end > glint {
            self.blends
                .push((glint as u32..end as u32, Blend::DepthGlint(clip)));
        }
    }

    /// Draw a GUI scene and the overlays after it in one isolated depth pass.
    /// `overlay_start` is the first overlay vertex; each run gives an exclusive
    /// end vertex and a depth mode. The contiguous runs cover all vertices
    /// from `overlay_start` onward. Overlays never write depth.
    pub fn depth_overlays_since(
        &mut self,
        start: usize,
        overlay_start: usize,
        clip: [f32; 4],
        runs: impl IntoIterator<Item = (usize, OverlayDepth)>,
    ) {
        let end = self.vertices.len();
        debug_assert!((start..=end).contains(&overlay_start));
        if overlay_start == end {
            self.depth_since(start, clip);
            return;
        }
        // The base scene keeps its own depth precision: overlays far from it are clamped
        // instead of widening the range. Its farthest face sits at half depth, so an
        // overlay clamped behind it still fails the test there.
        let base_end = if start < overlay_start {
            overlay_start
        } else {
            end
        };
        let Some(clip) = self.normalize_depth_since(start, base_end, 0.5, clip) else {
            return;
        };
        // The pass identity stays the same even if CPU clipping removes its
        // first run. Adjacent scenes may have identical scissors and modes.
        let pass = self.next_scene_pass;
        self.next_scene_pass += 1;
        let first_run = self.blends.len();
        if start < overlay_start {
            self.blends.push((
                start as u32..overlay_start as u32,
                Blend::DepthScene {
                    clip,
                    pass,
                    overlay: None,
                },
            ));
        }
        let mut at = overlay_start;
        for (run_end, mode) in runs {
            debug_assert!((at..=end).contains(&run_end));
            if at == run_end {
                continue;
            }
            let blend = Blend::DepthScene {
                clip,
                pass,
                overlay: Some(mode),
            };
            match self.blends[first_run..].last_mut() {
                Some((last, prev)) if *prev == blend => last.end = run_end as u32,
                _ => self.blends.push((at as u32..run_end as u32, blend)),
            }
            at = run_end;
        }
        debug_assert_eq!(at, end);
    }

    /// Maps the depth range of `start..base_end` onto `0..=far` (nearest first) for every
    /// vertex from `start`, clamping those outside it to `0..=1`.
    fn normalize_depth_since(
        &mut self,
        start: usize,
        base_end: usize,
        far: f32,
        clip: [f32; 4],
    ) -> Option<[u32; 4]> {
        if start >= self.vertices.len() {
            return None;
        }
        let (min, max) = self.vertices[start..base_end]
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), v| {
                (min.min(v.depth), max.max(v.depth))
            });
        let vertices = &mut self.vertices[start..];
        let span = max - min;
        if span.is_infinite() {
            // Opposite finite depths can overflow the span before division.
            let max = max * 0.5;
            let span = max - min * 0.5;
            for v in vertices {
                v.depth = ((max - v.depth * 0.5) / span * far).clamp(0.0, 1.0);
            }
        } else {
            let span = span.max(f32::EPSILON);
            for v in vertices {
                v.depth = ((max - v.depth) / span * far).clamp(0.0, 1.0);
            }
        }
        let [x0, y0, x1, y1] = clip.map(|v| (v * self.scale).max(0.0) as u32);
        Some([x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)])
    }
    pub fn rect_uv(&mut self, x: f32, y: f32, w: f32, h: f32, r: Rect, color: u32) {
        self.quad(
            [[x, y], [x + w, y], [x + w, y + h], [x, y + h]],
            [[r.u0, r.v0], [r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1]],
            color,
        );
    }
    pub fn sprite(&mut self, atlas: &HudAtlas, name: &str, x: f32, y: f32) {
        if let Some(r) = atlas.sprites.get(name).copied() {
            self.rect_uv(x, y, r.w as f32, r.h as f32, r, u32::MAX);
        }
    }
    pub fn sprite_scaled(
        &mut self,
        atlas: &HudAtlas,
        name: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: u32,
    ) {
        if let Some(r) = atlas.sprites.get(name).copied() {
            self.rect_uv(x, y, w, h, r, color);
        }
    }
    /// Draw part of a sprite, `fraction` of its width from the left.
    pub fn sprite_part(&mut self, atlas: &HudAtlas, name: &str, x: f32, y: f32, fraction: f32) {
        if let Some(mut r) = atlas.sprites.get(name).copied() {
            let w = r.w as f32 * fraction;
            r.u1 = r.u0 + (r.u1 - r.u0) * fraction;
            self.rect_uv(x, y, w, r.h as f32, r, u32::MAX);
        }
    }
    /// Clip the quads drawn since `start` to `[x0, x1) x [y0, y1)` (the
    /// GUI scissor): axis-aligned quads are cut with their UVs, others (item
    /// triangles) are clipped as polygons.
    /// Scale the vertices pushed since `start` about `(cx, cy)` (a GUI pose
    /// matrix of translate, scale, translate back).
    pub fn scale_since(&mut self, start: usize, cx: f32, cy: f32, sx: f32, sy: f32) {
        for v in &mut self.vertices[start..] {
            v.pos[0] = cx + (v.pos[0] - cx) * sx;
            v.pos[1] = cy + (v.pos[1] - cy) * sy;
        }
    }
    pub fn clip_since(&mut self, start: usize, x0: f32, y0: f32, x1: f32, y1: f32) {
        let start_vertex = start as u32;
        let first = self
            .blends
            .partition_point(|(range, _)| range.end <= start_vertex);
        // A scissor can start in a run coalesced with the fill immediately before it.
        if let Some((range, blend)) = self.blends.get_mut(first)
            && range.start < start_vertex
        {
            let tail = (start_vertex..range.end, *blend);
            range.end = start_vertex;
            self.blends.insert(first + 1, tail);
        }
        let bounds = [x0, y0, x1, y1];
        for (range, blend) in &mut self.blends[first..] {
            if range.start >= start_vertex {
                blend.scissor_core(bounds);
            }
        }
        let mut blends = self.blends[first..].iter().peekable();
        let mut scissored = |read: usize| {
            let read = read as u32;
            while blends.peek().is_some_and(|(range, _)| range.end <= read) {
                blends.next();
            }
            blends.peek().is_some_and(|(range, blend)| {
                range.contains(&read) && blend.core_scissor().is_some()
            })
        };
        // Cut where the quads are. The kept ones move down over what is gone, rather than taking
        // all of them out and putting them back. Only when a cut quad grows past what is still
        // to be read is the rest taken out and put back after it.
        let count = (self.vertices.len() - start) / 6;
        let mut moved = Vec::with_capacity(count + 1);
        let mut cut = Vec::new();
        let mut write = start;
        let mut index = 0;
        let mut appending = false;
        while index < count {
            let read = start + index * 6;
            let q: [HudVertex; 6] = self.vertices[read..read + 6].try_into().expect("six");
            moved.push(write as u32);
            index += 1;
            let inside = if scissored(read) {
                if !intersects_scissor(&q, bounds) {
                    continue;
                }
                true
            } else {
                q.iter()
                    .all(|v| v.pos[0] >= x0 && v.pos[0] <= x1 && v.pos[1] >= y0 && v.pos[1] <= y1)
            };
            if inside {
                if write != read {
                    self.vertices.copy_within(read..read + 6, write);
                }
                write += 6;
                continue;
            }
            cut.clear();
            clip_quad(q, bounds, &mut cut);
            if write + cut.len() <= read + 6 {
                self.vertices[write..write + cut.len()].copy_from_slice(&cut);
                write += cut.len();
                continue;
            }
            let rest: Vec<[HudVertex; 6]> = self.vertices[read + 6..start + count * 6]
                .as_chunks::<6>()
                .0
                .to_vec();
            self.vertices.truncate(write);
            self.vertices.extend_from_slice(&cut);
            for (offset, q) in rest.into_iter().enumerate() {
                moved.push(self.vertices.len() as u32);
                if scissored(read + (offset + 1) * 6) {
                    if intersects_scissor(&q, bounds) {
                        self.vertices.extend_from_slice(&q);
                    }
                } else {
                    clip_quad(q, bounds, &mut self.vertices);
                }
            }
            appending = true;
            break;
        }
        if !appending {
            self.vertices.truncate(write);
        }
        moved.push(self.vertices.len() as u32);
        let at = |v: u32| moved[((v as usize).saturating_sub(start) / 6).min(moved.len() - 1)];
        for (range, _) in &mut self.blends[first..] {
            if range.start as usize >= start {
                *range = at(range.start)..at(range.end);
            }
        }
        self.blends.retain(|(range, _)| !range.is_empty());
    }
    /// `blit` of the top-left `w x h` texels of a `tw x th` texture.
    pub fn sprite_region(
        &mut self,
        atlas: &HudAtlas,
        name: &str,
        [x, y, w, h]: [f32; 4],
        tw: f32,
        th: f32,
    ) {
        if let Some(mut r) = atlas.sprites.get(name).copied() {
            r.u1 = r.u0 + (r.u1 - r.u0) * w / tw;
            r.v1 = r.v0 + (r.v1 - r.v0) * h / th;
            self.rect_uv(x, y, w, h, r, u32::MAX);
        }
    }
    /// `GuiGraphicsExtractor.fill`: a solid rectangle on `RenderPipelines.GUI`.
    pub fn fill(&mut self, atlas: &HudAtlas, x: f32, y: f32, w: f32, h: f32, color: u32) {
        self.fill_with(atlas, [x, y, w, h], color, GuiFill::Alpha);
    }

    fn fill_with(&mut self, atlas: &HudAtlas, [x, y, w, h]: [f32; 4], color: u32, mode: GuiFill) {
        let start = self.vertices.len();
        let r = atlas.white;
        if atlas.gui_shader.is_some() {
            // Java's solid fills put the larger coordinate first on both axes.
            let x1 = x.min(x + w);
            let y1 = y.min(y + h);
            let x0 = x.max(x + w);
            let y0 = y.max(y + h);
            let uv = [(r.u0 + r.u1) / 2.0, (r.v0 + r.v1) / 2.0];
            self.core_quad(
                [[x0, y0], [x0, y1], [x1, y1], [x1, y0]],
                [uv; 4],
                [color; 4],
            );
            self.blend_since(start, Blend::GuiFill(mode, None));
        } else {
            let blend = match mode {
                GuiFill::Alpha => Blend::Alpha,
                GuiFill::Invert => Blend::Invert,
                GuiFill::Additive => Blend::Additive,
            };
            self.fill_native(atlas, [x, y, w, h], color, blend);
        }
    }
    /// A solid rectangle drawn natively with `blend`, never with the pack's `core/gui`: for
    /// fills whose own pipeline replaces `RenderPipelines.GUI` (the End portal, an inverting
    /// crosshair), so their vertices are recorded under that one blend only.
    pub fn fill_native(
        &mut self,
        atlas: &HudAtlas,
        [x, y, w, h]: [f32; 4],
        color: u32,
        blend: Blend,
    ) {
        let start = self.vertices.len();
        let r = atlas.white;
        let u = (r.u0 + r.u1) / 2.0;
        let v = (r.v0 + r.v1) / 2.0;
        self.rect_uv(
            x,
            y,
            w,
            h,
            Rect {
                u0: u,
                v0: v,
                u1: u,
                v1: v,
                ..r
            },
            color,
        );
        self.blend_since(start, blend);
    }
    /// Any four-cornered shape in one colour, corners in order round it.
    pub fn fill_quad(&mut self, atlas: &HudAtlas, corners: [[f32; 2]; 4], color: u32) {
        let w = atlas.white;
        let uv = [(w.u0 + w.u1) / 2.0, (w.v0 + w.v1) / 2.0];
        self.quad(corners, [uv; 4], color);
    }
    /// `GuiGraphicsExtractor.fillGradient`: `top` to `bottom`, down the rectangle.
    pub fn fill_gradient(
        &mut self,
        atlas: &HudAtlas,
        (x, y, w, h): (f32, f32, f32, f32),
        top: u32,
        bottom: u32,
    ) {
        let r = atlas.white;
        let uv = [(r.u0 + r.u1) / 2.0, (r.v0 + r.v1) / 2.0];
        if atlas.gui_shader.is_some() {
            let start = self.vertices.len();
            self.core_quad(
                [[x, y], [x, y + h], [x + w, y + h], [x + w, y]],
                [uv; 4],
                [top, bottom, bottom, top],
            );
            self.blend_since(start, Blend::GuiFill(GuiFill::Alpha, None));
            return;
        }
        let p = [[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
        let c = [top, top, bottom, bottom];
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertices.push(HudVertex {
                pos: p[i],
                uv,
                color: c[i],
                depth: 0.0,
                glint_uv: [0.0, 0.0],
                cit_tint: u32::MAX,
                text: 0,
            });
        }
    }
    pub fn text_width(atlas: &HudAtlas, text: &str) -> f32 {
        atlas.font.width(text)
    }
    /// Draw plain text (legacy `§` codes are honoured); returns the advance.
    pub fn text(
        &mut self,
        atlas: &HudAtlas,
        text: &str,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
    ) -> f32 {
        let mut scratch = HudGlyphScratch::new();
        self.text_with_scratch(atlas, text, x, y, color, shadow, &mut scratch)
    }
    /// [`Self::text`], reusing `scratch` for staged glyphs across draws.
    pub fn text_with_scratch(
        &mut self,
        atlas: &HudAtlas,
        text: &str,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        scratch: &mut HudGlyphScratch,
    ) -> f32 {
        if !crate::lang::bidirectional() && text.is_ascii() {
            scratch.0.clear();
            let cursor = prepare_glyphs_plain_ascii(
                &atlas.font,
                text,
                x,
                color,
                atlas.text_shaders.has_gui(),
                &mut scratch.0,
            );
            self.emit_prepared_glyphs(atlas, &scratch.0, y, shadow, false, None);
            scratch.0.clear();
            return cursor - x;
        }
        let t = if text.contains('§') {
            crate::text::Text::legacy(text)
        } else {
            crate::text::Text::literal(text)
        };
        self.text_styled_with_scratch(atlas, &t, x, y, color, shadow, scratch)
    }
    /// Font.drawInternal: styled glyphs, shadows first, with bold, italic,
    /// underline and strikethrough. `color` is the default colour and alpha.
    pub fn text_styled(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
    ) -> f32 {
        self.styled_text(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            false,
            None,
            atlas.text_shaders.has_gui(),
        )
    }
    /// [`Self::text_styled`] scaled by `scale` about `(x, y)`, as a pose scale
    /// about that point draws it: the glyphs and their shadow grow from the
    /// line's top left. Returns the drawn width, the unscaled advance times
    /// `scale`. A scale of 1.0 draws exactly as `text_styled` does; a scale
    /// that is not finite, zero or negative draws nothing and returns 0.
    pub fn text_styled_scaled(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        scale: f32,
    ) -> f32 {
        if !scale.is_finite() || scale <= 0.0 {
            return 0.0;
        }
        let start = self.vertices.len();
        let width = self.text_styled(atlas, text, x, y, color, shadow);
        if scale != 1.0 {
            self.scale_since(start, x, y, scale, scale);
        }
        width * scale
    }
    /// [`Self::text_styled`], reusing `scratch` for staged glyphs across draws.
    pub fn text_styled_with_scratch(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        scratch: &mut HudGlyphScratch,
    ) -> f32 {
        self.styled_text_into(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            false,
            None,
            atlas.text_shaders.has_gui(),
            scratch,
        )
    }
    /// `text_styled` for text drawn in the world (`TextRenderable.render`
    /// with `flat` false): each quad's `depth` is its z in text units, the
    /// glyphs `Font.SHADOW_DEPTH` in front of their shadow, a bold copy 0.001
    /// in front of its glyph and the lines 0.01 (`BakedSheetGlyph`), so they
    /// do not fight over the same pixels.
    pub fn text_styled_world(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
    ) -> f32 {
        self.styled_text(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            true,
            None,
            atlas.text_shaders.has_world(),
        )
    }
    /// `Font.prepare8xTextOutline`: eight glyph offsets in the outline color,
    /// then the original text. Returns (advance, first front-text vertex), so
    /// world rendering can use POLYGON_OFFSET for the front and NORMAL for
    /// its outline. Offsets use each glyph's own shadow offset (unihex: 0.5).
    pub fn text_styled_outline_world(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        outline: u32,
    ) -> (f32, usize) {
        let mut scratch = HudGlyphScratch::new();
        for dx in -1..=1 {
            for dy in -1..=1 {
                if dx != 0 || dy != 0 {
                    self.styled_text_into(
                        atlas,
                        text,
                        x,
                        y,
                        color,
                        false,
                        true,
                        Some((outline, [dx as f32, dy as f32])),
                        atlas.text_shaders.has_world(),
                        &mut scratch,
                    );
                }
            }
        }
        let front = self.vertices.len();
        (
            self.styled_text_into(
                atlas,
                text,
                x,
                y,
                color,
                false,
                true,
                None,
                atlas.text_shaders.has_world(),
                &mut scratch,
            ),
            front,
        )
    }
    fn styled_text(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        world: bool,
        outline: Option<(u32, [f32; 2])>,
        use_pages: bool,
    ) -> f32 {
        let mut scratch = HudGlyphScratch::new();
        self.styled_text_into(
            atlas,
            text,
            x,
            y,
            color,
            shadow,
            world,
            outline,
            use_pages,
            &mut scratch,
        )
    }
    fn styled_text_into(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        x: f32,
        y: f32,
        color: u32,
        shadow: bool,
        world: bool,
        outline: Option<(u32, [f32; 2])>,
        use_pages: bool,
        scratch: &mut HudGlyphScratch,
    ) -> f32 {
        scratch.0.clear();
        let cursor = if is_plain_ltr_ascii(text) {
            prepare_glyphs_ascii(
                &atlas.font,
                text,
                x,
                color,
                world,
                use_pages,
                &mut scratch.0,
            )
        } else {
            prepare_glyphs_general(
                &atlas.font,
                text,
                x,
                color,
                world,
                use_pages,
                &mut scratch.0,
                &mut self.inline_profiles,
            )
        };
        self.emit_prepared_glyphs(atlas, &scratch.0, y, shadow, world, outline);
        scratch.0.clear();
        cursor - x
    }

    fn emit_prepared_glyphs(
        &mut self,
        atlas: &HudAtlas,
        glyphs: &[PreparedGlyph],
        y: f32,
        shadow: bool,
        world: bool,
        outline: Option<(u32, [f32; 2])>,
    ) {
        let font = &atlas.font;
        self.patches.extend(font.take_patches());
        let white = font.white();
        let has_shadow = outline.is_none()
            && (shadow
                || glyphs
                    .iter()
                    .any(|glyph| glyph.custom_shadow.is_some_and(|color| color != 0)));
        let passes: &[bool] = if has_shadow { &[true, false] } else { &[false] };
        // ARGB.scaleRGB(color, 0.25): the default shadow colour.
        let shade = |c: u32| {
            let b = c.to_le_bytes();
            rgba(
                (f32::from(b[0]) * 0.25) as u8,
                (f32::from(b[1]) * 0.25) as u8,
                (f32::from(b[2]) * 0.25) as u8,
                b[3],
            )
        };
        for &is_shadow in passes {
            for prepared in glyphs {
                let gx = prepared.x;
                let native_rect = prepared.glyph.rect;
                let page = prepared.page;
                let effect = prepared.effect;
                let g = page.map_or(prepared.glyph, |p| p.glyph);
                let c = prepared.color;
                let custom_shadow = prepared.custom_shadow;
                let shadow_color = if let Some(argb) = custom_shadow {
                    let text_alpha = (c >> 24) as u8 as u16;
                    let shadow_alpha = (argb >> 24) as u8 as u16;
                    let alpha = (shadow_alpha * text_alpha / 255) as u8;
                    rgba((argb >> 16) as u8, (argb >> 8) as u8, argb as u8, alpha)
                } else {
                    shade(c)
                };
                let has_shadow = outline.is_none()
                    && (custom_shadow.is_some_and(|argb| argb != 0)
                        || custom_shadow.is_none() && shadow)
                    && !(world && shadow_color == 0);
                if is_shadow && !has_shadow {
                    continue;
                }
                let (dx, col) = if is_shadow {
                    (g.offset, shadow_color)
                } else {
                    (0.0, c)
                };
                let (px, py, col) = if let Some((color, [dx, dy])) = outline {
                    (gx + dx * g.offset, y + dy * g.offset, color)
                } else {
                    (gx + dx, y + dx, col)
                };
                if let Some(object) = &prepared.object {
                    // `PlainTextRenderable.render`: sprite glyphs use the same
                    // shadow colour and offset as text, with the front at SHADOW_DEPTH.
                    let start = self.vertices.len();
                    self.draw_inline_object(atlas, object, px, py - 1.0, col);
                    if world && matches!(object, crate::text::InlineObject::Atlas { .. }) {
                        for v in &mut self.vertices[start..] {
                            // A page's UV rides in `glint_uv`; `uv` stays for native drawing.
                            v.glint_uv = v.uv;
                            v.set_font_page(ATLAS_PAGE);
                        }
                    }
                    if world && has_shadow && !is_shadow {
                        for v in &mut self.vertices[start..] {
                            v.depth = 0.03;
                        }
                    }
                    continue;
                }
                let shear = |v: f32| if prepared.italic { 1.0 - 0.25 * v } else { 0.0 };
                let thick = if prepared.bold { 0.1 } else { 0.0 };
                let draw = |batch: &mut Self, ox: f32| match g.rect {
                    Some(r) => {
                        let (x0, x1, y0, y1) = (
                            px + ox + g.left,
                            px + ox + g.right,
                            py + g.top,
                            py + g.bottom,
                        );
                        batch.quad(
                            [
                                [x0 + shear(g.top) - thick, y0 - thick],
                                [x1 + shear(g.top) + thick, y0 - thick],
                                [x1 + shear(g.bottom) + thick, y1 + thick],
                                [x0 + shear(g.bottom) - thick, y1 + thick],
                            ],
                            [[r.u0, r.v0], [r.u1, r.v0], [r.u1, r.v1], [r.u0, r.v1]],
                            col,
                        );
                        if let Some(page) = page.filter(|p| p.page != 0) {
                            let vertices = &mut batch.vertices;
                            let start = vertices.len() - 6;
                            let stock = native_rect.unwrap_or(white);
                            for (v, (u, y)) in vertices[start..].iter_mut().zip([
                                (stock.u0, stock.v0),
                                (stock.u1, stock.v0),
                                (stock.u1, stock.v1),
                                (stock.u0, stock.v0),
                                (stock.u1, stock.v1),
                                (stock.u0, stock.v1),
                            ]) {
                                v.glint_uv = v.uv;
                                v.uv = [u, y];
                                v.set_font_page(page.page);
                            }
                        }
                    }
                    None if g.right > 0.0 => {
                        // SpecialGlyphs.MISSING: a 5x8 outline.
                        let (bx, by) = (px + ox, py);
                        for (fx, fy, fw, fh) in [
                            (0.0, 0.0, 5.0, 1.0),
                            (0.0, 7.0, 5.0, 1.0),
                            (0.0, 1.0, 1.0, 6.0),
                            (4.0, 1.0, 1.0, 6.0),
                        ] {
                            batch.rect_uv(bx + fx, by + fy, fw, fh, white, col);
                        }
                    }
                    None => {}
                };
                let base = if has_shadow && !is_shadow { 0.03 } else { 0.0 };
                let lift = |batch: &mut Self, start: usize, z: f32| {
                    if world {
                        for v in &mut batch.vertices[start..] {
                            v.depth = z;
                        }
                    }
                };
                let glyph_start = self.vertices.len();
                draw(self, 0.0);
                lift(self, glyph_start, base);
                if prepared.bold {
                    let start = self.vertices.len();
                    draw(self, g.offset);
                    lift(self, start, base + 0.001);
                }
                let x0 = if prepared.first { px - 1.0 } else { px };
                let start = self.vertices.len();
                if prepared.strike {
                    self.rect_uv(x0, py + 3.5, px + prepared.advance - x0, 1.0, white, col);
                }
                if prepared.underline {
                    self.rect_uv(x0, py + 8.0, px + prepared.advance - x0, 1.0, white, col);
                }
                lift(self, start, base + 0.01);
                if let Some(effect) = effect {
                    stamp_text_effect(&mut self.vertices[start..], effect);
                }
                if !world {
                    for v in &mut self.vertices[glyph_start..] {
                        if v.text == 0 {
                            v.text = NATIVE_HUD_TEXT;
                        }
                    }
                }
            }
        }
    }

    fn draw_inline_object(
        &mut self,
        atlas: &HudAtlas,
        object: &crate::text::InlineObject,
        x: f32,
        y: f32,
        tint: u32,
    ) {
        use crate::text::InlineObject;
        match object {
            InlineObject::Player { profile, hat, .. } => {
                let id = crate::skins::parse_profile(profile).id;
                let name = inline_profile_name(profile);
                let by_id = atlas.object_skins.get(&format!("id:{id:032x}"));
                let by_name = name.and_then(|name| {
                    atlas
                        .object_skins
                        .get(&format!("name:{}", name.to_ascii_lowercase()))
                });
                let resolved = if profile.get("id").is_some() {
                    by_id.or(by_name)
                } else {
                    by_name.or(by_id)
                };
                let default = crate::tab_list::default_skin(id);
                let skin = resolved
                    .filter(|path| atlas.sprites.contains_key(*path))
                    .map_or(default, String::as_str);
                let Some(rect) = atlas.sprites.get(skin).copied() else {
                    return;
                };
                for u in [8.0, 40.0].into_iter().take(if *hat { 2 } else { 1 }) {
                    let du = (rect.u1 - rect.u0) / 64.0;
                    let dv = (rect.v1 - rect.v0) / 64.0;
                    self.rect_uv(
                        x,
                        y,
                        8.0,
                        8.0,
                        Rect {
                            u0: rect.u0 + du * u,
                            v0: rect.v0 + dv * 8.0,
                            u1: rect.u0 + du * (u + 8.0),
                            v1: rect.v0 + dv * 16.0,
                            w: 8,
                            h: 8,
                        },
                        tint,
                    );
                }
            }
            InlineObject::Atlas {
                atlas: atlas_name,
                sprite,
                ..
            } => {
                let dynamic = &atlas.dynamic_sprites;
                if !dynamic.is_empty()
                    && atlas_name.strip_prefix("minecraft:").unwrap_or(atlas_name) == "gui"
                    && let Some(&handle) = dynamic
                        .get(sprite.as_str())
                        .or_else(|| dynamic.get(&gui_sprite::atlas_key_of_gui_sprite(sprite)))
                {
                    let start = self.vertices.len();
                    self.rect_uv(
                        x,
                        y,
                        8.0,
                        8.0,
                        Rect {
                            u0: 0.0,
                            v0: 0.0,
                            u1: 1.0,
                            v1: 1.0,
                            w: 8,
                            h: 8,
                        },
                        tint,
                    );
                    self.blend_since(start, Blend::DynamicTexture(handle));
                } else if let Some(rect) = atlas.inline_object_sprite(object) {
                    self.rect_uv(x, y, 8.0, 8.0, rect, tint);
                }
            }
        }
    }

    /// SubmitNodeCollection.submitNameTag's text in its own space (x right,
    /// y down, in GUI pixels): centred at `-Font.width / 2`, drawn as
    /// Font.prepareText draws any text (styles, fonts and glyph boxes; no
    /// shadow), over `background` (RGBA) unless its alpha is 0. Returns how
    /// many vertices at the start of the batch are the background.
    pub fn name_tag(
        &mut self,
        atlas: &HudAtlas,
        text: &crate::text::Text,
        y: f32,
        color: u32,
        background: u32,
    ) -> usize {
        let x = -atlas.font.width_text(text) / 2.0;
        let start = self.vertices.len();
        let advance = self.styled_text(
            atlas,
            text,
            x,
            y,
            color,
            false,
            false,
            None,
            atlas.text_shaders.has_world(),
        );
        if background >> 24 == 0 {
            return 0;
        }
        // PreparedTextBuilder.markBackground: one pixel round the advances,
        // from a pixel above the line to 9 below its top.
        let glyphs = self.vertices.split_off(start);
        self.fill(atlas, x - 1.0, y - 1.0, advance + 1.0, 10.0, background);
        if atlas.text_shaders.has_world()
            && let Some(effect) = atlas.font.page_white()
        {
            stamp_text_effect(&mut self.vertices[start..], effect);
        }
        let behind = self.vertices.len() - start;
        self.vertices.extend(glyphs);
        behind
    }
}

/// True when `text` is pure ASCII in a left-to-right language: no legacy `§` codes
/// (U+00A7), no U+FFFC inline objects, and no directional/RTL characters (>= U+0590),
/// so `Text::resolved()` and `bidi::visual()` are exact no-ops.
fn is_plain_ltr_ascii(text: &crate::text::Text) -> bool {
    !crate::lang::bidirectional() && text.spans.iter().all(|span| span.text.is_ascii())
}

fn prepare_glyphs_plain_ascii(
    font: &crate::font::Font,
    text: &str,
    x: f32,
    color: u32,
    use_pages: bool,
    glyphs: &mut Vec<PreparedGlyph>,
) -> f32 {
    let default_style = crate::text::Style::default();
    let mut cursor = x;
    for byte in text.bytes() {
        let ch = char::from(byte);
        let mut g = font.glyph(ch);
        let page = if use_pages {
            font.page_glyph(ch, &default_style)
        } else {
            None
        };
        if g.rect.is_none() && page.is_some_and(|p| p.glyph.rect.is_some()) {
            g.rect = font.native_missing_rect();
        }
        let advance = page.map_or(g.advance, |p| p.glyph.advance);
        glyphs.push(PreparedGlyph {
            x: cursor,
            glyph: g,
            page,
            effect: None,
            color,
            custom_shadow: None,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            first: glyphs.is_empty(),
            advance,
            object: None,
        });
        cursor += advance;
    }
    cursor
}

fn prepare_glyphs_ascii(
    font: &crate::font::Font,
    text: &crate::text::Text,
    x: f32,
    color: u32,
    world: bool,
    use_pages: bool,
    glyphs: &mut Vec<PreparedGlyph>,
) -> f32 {
    let alpha = (color >> 24) as u8;
    let mut cursor = x;
    let mut previous = None;
    for span in &text.spans {
        if span.text.is_empty() {
            continue;
        }
        let style = &span.style;
        let style_changed = world && previous != Some(style);
        previous = Some(style);
        let c = style.color.map_or(color, |rgb| {
            rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, alpha)
        });
        let bold = style.is_bold();
        let italic = style.is_italic();
        let underline = style.underlined == Some(true);
        let strike = style.strikethrough == Some(true);
        let obfuscated = style.obfuscated == Some(true);
        let effect = if use_pages && (underline || strike) {
            font.page_white()
        } else {
            None
        };
        for (j, byte) in span.text.bytes().enumerate() {
            let ch = char::from(byte);
            let first = glyphs.is_empty() || (j == 0 && style_changed);
            let mut g = font.glyph_styled(ch, style);
            let page;
            if obfuscated && ch != ' ' {
                let source_advance = if use_pages {
                    font.page_metric(ch, style).map_or(g.advance, |m| m.advance)
                } else {
                    g.advance
                };
                (g, page) = font.obfuscated_glyphs(style, source_advance, use_pages);
            } else {
                page = if use_pages {
                    font.page_glyph(ch, style)
                } else {
                    None
                };
            }
            if g.rect.is_none() && page.is_some_and(|p| p.glyph.rect.is_some()) {
                g.rect = font.native_missing_rect();
            }
            let drawn_glyph = page.map_or(g, |p| p.glyph);
            let advance = drawn_glyph.advance + if bold { drawn_glyph.offset } else { 0.0 };
            glyphs.push(PreparedGlyph {
                x: cursor,
                glyph: g,
                page,
                effect,
                color: c,
                custom_shadow: style.shadow_color,
                bold,
                italic,
                underline,
                strike,
                first,
                advance,
                object: None,
            });
            cursor += advance;
        }
    }
    cursor
}

fn prepare_glyphs_general(
    font: &crate::font::Font,
    text: &crate::text::Text,
    x: f32,
    color: u32,
    world: bool,
    use_pages: bool,
    glyphs: &mut Vec<PreparedGlyph>,
    inline_profiles: &mut Vec<std::sync::Arc<serde_json::Value>>,
) -> f32 {
    // StringDecomposer.iterateFormatted inside Font.drawInternal:
    // `§` codes inside a span restyle what follows and are not drawn.
    let text = text.resolved();
    // Language.getVisualOrder: shaped and reordered for right-to-left text.
    let text = crate::bidi::visual(&text);
    let alpha = (color >> 24) as u8;
    let mut cursor = x;
    let mut previous = None;
    for (i, (ch, style)) in text.chars().enumerate() {
        let object = (ch == '\u{fffc}')
            .then_some(style.inline_object.as_ref())
            .flatten();
        if let Some(crate::text::InlineObject::Player { profile, .. }) = object
            && inline_profiles.len() < 256
            && !inline_profiles.contains(profile)
        {
            inline_profiles.push(profile.clone());
        }
        // Font.PreparedTextBuilder.accept: lines start 1 left of a
        // sequence's first character. Language.getVisualOrder makes a
        // sequence of each run of one style, which world text has.
        let first = i == 0 || world && previous != Some(style);
        previous = Some(style);
        // The style's font (`Style.getFont`), the default one unless set.
        let mut g = if object.is_some() {
            crate::font::Glyph {
                rect: None,
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 8.0,
                advance: 8.0,
                offset: 1.0,
            }
        } else {
            font.glyph_styled(ch, style)
        };
        // Font.StringRenderOutput.accept: obfuscated characters draw a
        // random glyph of the same width each frame.
        let page;
        if object.is_none() && style.obfuscated == Some(true) && ch != ' ' {
            let source_advance = if use_pages {
                font.page_metric(ch, style).map_or(g.advance, |m| m.advance)
            } else {
                g.advance
            };
            (g, page) = font.obfuscated_glyphs(style, source_advance, use_pages);
        } else {
            page = if use_pages && object.is_none() {
                font.page_glyph(ch, style)
            } else {
                None
            };
        }
        if g.rect.is_none() && page.is_some_and(|p| p.glyph.rect.is_some()) {
            g.rect = font.native_missing_rect();
        }
        let effect =
            if use_pages && (style.underlined == Some(true) || style.strikethrough == Some(true)) {
                font.page_white()
            } else {
                None
            };
        let c = style.color.map_or(color, |rgb| {
            rgba((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, alpha)
        });
        let bold = object.is_none() && style.is_bold();
        let drawn_glyph = page.map_or(g, |p| p.glyph);
        let advance = drawn_glyph.advance + if bold { drawn_glyph.offset } else { 0.0 };
        glyphs.push(PreparedGlyph {
            x: cursor,
            glyph: g,
            page,
            effect,
            color: c,
            custom_shadow: style.shadow_color,
            bold,
            italic: style.is_italic(),
            underline: style.underlined == Some(true),
            strike: style.strikethrough == Some(true),
            first,
            advance,
            object: object.cloned(),
        });
        cursor += advance;
    }
    cursor
}

fn inline_profile_name(profile: &serde_json::Value) -> Option<&str> {
    profile
        .as_str()
        .or_else(|| profile.get("name").and_then(serde_json::Value::as_str))
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct HudUniform {
    size: [f32; 4],
    /// `EndPortalFill`: the two sprites, then the game time in x.
    end_portal: [[f32; 4]; 3],
}
impl HudUniform {
    fn new(size: [f32; 4], fill: EndPortalFill, glint_colour: u32) -> Self {
        let [r, g, b, _] = glint_colour.to_le_bytes().map(|c| f32::from(c) / 255.0);
        let tint = if glint_colour == 0 {
            [-1.0, 0.0, 0.0]
        } else {
            [r, g, b]
        };
        Self {
            size,
            end_portal: [
                fill.sprites[0],
                fill.sprites[1],
                [fill.game_time, tint[0], tint[1], tint[2]],
            ],
        }
    }
}
use crate::gfx::hud_coverage::{self, Pipeline};
use crate::gfx::reuse::{side_by_side, together};

/// `BlendFunction.INVERT`: ONE_MINUS_DST_COLOR, ONE_MINUS_SRC_COLOR, ONE, ZERO.
const GUI_INVERT: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::OneMinusDst,
        dst_factor: wgpu::BlendFactor::OneMinusSrc,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent::REPLACE,
};
const GUI_ADD: wgpu::BlendComponent = wgpu::BlendComponent {
    src_factor: wgpu::BlendFactor::One,
    dst_factor: wgpu::BlendFactor::One,
    operation: wgpu::BlendOperation::Add,
};
/// `BlendFunction.ADDITIVE`: ONE, ONE.
const GUI_ADDITIVE: wgpu::BlendState = wgpu::BlendState {
    color: GUI_ADD,
    alpha: GUI_ADD,
};

pub struct HudRenderer {
    pictures: HashMap<u64, (Arc<pictures::Picture>, wgpu::BindGroup)>,
    dynamic_groups: HashMap<u32, (u64, wgpu::BindGroup)>,
    dynamic_missing_group: Option<wgpu::BindGroup>,
    pub sprite_animations: Vec<(Rect, crate::sprites::SpriteAnimation, (usize, usize, u32))>,
    gpu_animator: Option<animate::HudGpuAnimator>,
    animate_scratch: animate::AnimateScratch,
    /// The shared atlas texture, for run-time glyph uploads.
    pub atlas_texture: Option<wgpu::Texture>,
    pipeline: Pipeline,
    picture_pipeline: Pipeline,
    /// `RenderPipelines.CROSSHAIR`.
    invert_pipeline: Pipeline,
    additive_pipeline: Pipeline,
    alpha_add_pipeline: Pipeline,
    alpha_subtract_pipeline: Pipeline,
    depth_pipeline: Pipeline,
    depth_picture_pipeline: Pipeline,
    depth_overlay_pipeline: Pipeline,
    through_walls_overlay_pipeline: Pipeline,
    /// `RenderPipelines.GLINT` over a GUI model (`Blend::DepthGlint`).
    depth_glint_pipeline: Pipeline,
    vignette_pipeline: Pipeline,
    end_portal_pipeline: Pipeline,
    /// The layout of `group`, which the CIT glint pipelines share.
    layout: wgpu::BindGroupLayout,
    group: wgpu::BindGroup,
    /// The pack's CIT enchantment glints, when it has any.
    cit_glint: Option<cit_glint::CitGlintPass>,
    uniform: wgpu::Buffer,
    buffer: wgpu::Buffer,
    capacity: u64,
    format: wgpu::TextureFormat,
    coverage: bool,
    atlas_view: wgpu::TextureView,
    /// The resource pack's text shader, when it has one that works.
    pack_text: Option<pack_text::PackText>,
    pack_text_grayscale: Option<pack_text::PackText>,
    font_pages: Option<crate::font::FontPages>,
    font_page_sampler: Option<wgpu::Sampler>,
    font_page_generation: u64,
    font_page_groups: Vec<(crate::font::PageKind, Option<wgpu::BindGroup>)>,
    pack_gui: Option<pack_text::PackText>,
    /// The resource pack's `position_tex_color`, when it has one that works, and its bind
    /// group for each picture a `Blend::PackBlit` reads.
    pack_blit: Option<pack_text::PackText>,
    pack_blit_groups: HashMap<u64, wgpu::BindGroup>,
    pub(crate) pack_item: Option<crate::gfx::core_models::Gui>,
    /// Target pixels per window pixel: above 1 for a screenshot drawn larger than the
    /// window (`Renderer::screenshot_quality`).
    pub zoom: f32,
}
impl HudRenderer {
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        view: &wgpu::TextureView,
        glint_view: &wgpu::TextureView,
        glint_armor_view: &wgpu::TextureView,
        glint_sampler: &wgpu::Sampler,
        coverage: bool,
    ) -> Result<Self> {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Horizon HUD"),
            source: wgpu::ShaderSource::Wgsl(include_str!("hud.wgsl").into()),
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("HUD"),
            ..Default::default()
        });
        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("HUD linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("HUD size"),
            contents: bytemuck::bytes_of(&HudUniform::new([1.0; 4], EndPortalFill::default(), 0)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("HUD bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("HUD resources"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(glint_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(glint_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&linear_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(glint_armor_view),
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("HUD layout"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let attributes = wgpu::vertex_attr_array![0=>Float32x2,1=>Float32x2,2=>Unorm8x4,3=>Float32,4=>Float32x2,5=>Uint32];
        // `depth`: which comparison to use, and whether the run writes depth.
        let create = |label, blend, fragment_entry, depth: Option<_>| {
            let desc = wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<HudVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                },
                primitive: Default::default(),
                depth_stencil: depth.map(|(compare, write)| wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(write),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment_entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            };
            let source = wgpu::ShaderSource::Wgsl(include_str!("hud.wgsl").into());
            Pipeline::new(device, &desc, source, coverage).expect("the HUD's coverage")
        };
        let add = GUI_ADD;
        let channel_delta = |label, operation| {
            create(
                label,
                wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::SrcAlpha,
                        dst_factor: wgpu::BlendFactor::One,
                        operation,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Zero,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                },
                "fs_channel_delta",
                None,
            )
        };
        together! { side_by_side(device);
        let pipeline = create("HUD", wgpu::BlendState::ALPHA_BLENDING, "fs_main", None);
        let picture_pipeline = create(
            "HUD picture",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_picture",
            None,
        );
        let depth_pipeline = create(
            "HUD model",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_main",
            Some((wgpu::CompareFunction::LessEqual, true)),
        );
        let depth_picture_pipeline = create(
            "HUD standalone model",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_picture",
            Some((wgpu::CompareFunction::LessEqual, true)),
        );
        let depth_overlay_pipeline = create(
            "HUD scene overlay",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_main",
            Some((wgpu::CompareFunction::LessEqual, false)),
        );
        let through_walls_overlay_pipeline = create(
            "HUD scene through-walls overlay",
            wgpu::BlendState::ALPHA_BLENDING,
            "fs_main",
            Some((wgpu::CompareFunction::Always, false)),
        );
        let invert_pipeline = create("HUD crosshair", GUI_INVERT, "fs_crosshair", None);
        let additive_pipeline = create("HUD text highlight", GUI_ADDITIVE, "fs_main", None);
        let alpha_add_pipeline = channel_delta("HUD add channels", wgpu::BlendOperation::Add);
        let alpha_subtract_pipeline = channel_delta(
            "HUD subtract channels",
            wgpu::BlendOperation::ReverseSubtract,
        );
        // RenderPipelines.GLINT tests depth EQUAL and writes none; the faces are
        // the model's own, so LEQUAL passes the same pixels.
        let depth_glint_pipeline = create(
            "HUD model glint",
            wgpu::BlendState {
                color: add,
                alpha: add,
            },
            "fs_main",
            Some((wgpu::CompareFunction::LessEqual, false)),
        );
        // RenderPipelines.VIGNETTE: ZERO, ONE_MINUS_SRC_COLOR, ZERO, ONE.
        let vignette_pipeline = create(
            "HUD vignette",
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::OneMinusSrc,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            },
            "fs_vignette",
            None,
        );
        // RenderPipelines.END_PORTAL: opaque.
        let end_portal_pipeline = create(
            "HUD end portal",
            wgpu::BlendState::REPLACE,
            "fs_end_portal",
            None,
        );
        }
        let capacity = 1 << 16;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("HUD vertices"),
            size: capacity * std::mem::size_of::<HudVertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            pictures: HashMap::new(),
            dynamic_groups: HashMap::new(),
            dynamic_missing_group: None,
            atlas_texture: None,
            sprite_animations: Vec::new(),
            gpu_animator: None,
            animate_scratch: animate::AnimateScratch::default(),
            pipeline,
            picture_pipeline,
            invert_pipeline,
            additive_pipeline,
            alpha_add_pipeline,
            alpha_subtract_pipeline,
            depth_pipeline,
            depth_picture_pipeline,
            depth_overlay_pipeline,
            through_walls_overlay_pipeline,
            depth_glint_pipeline,
            vignette_pipeline,
            end_portal_pipeline,
            layout,
            group,
            cit_glint: None,
            uniform,
            buffer,
            capacity,
            format,
            coverage,
            atlas_view: view.clone(),
            pack_text: None,
            pack_text_grayscale: None,
            font_pages: None,
            font_page_sampler: None,
            font_page_generation: 0,
            font_page_groups: Vec::new(),
            pack_gui: None,
            pack_blit: None,
            pack_blit_groups: HashMap::new(),
            pack_item: None,
            zoom: 1.0,
        })
    }

    pub(crate) fn pack_model_coverage(&self) -> bool {
        self.coverage
    }
    /// Draw the CIT glint layers of `textures` (the pack's enchantment rules); `None` or no
    /// textures draws none.
    pub fn set_cit_glints(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        textures: Option<&cit_glint::GlintTextures>,
    ) {
        self.cit_glint = textures.and_then(|t| {
            cit_glint::CitGlintPass::new(device, queue, self.format, &self.layout, t, self.coverage)
        });
    }
    /// Install a generation's GUI text programs and its shared font textures.
    pub fn set_text_shaders(
        &mut self,
        device: &wgpu::Device,
        shaders: &crate::gfx::core_text::TextShaders,
    ) {
        let build = |shader: Option<&crate::core_shader::CoreProgram>| {
            pack_text::PackText::new(
                device,
                self.format,
                &self.atlas_view,
                shader?,
                self.coverage,
                pack_text::Kind::Text,
                Some(&shaders.modifiers),
            )
        };
        self.pack_text = build(shaders.gui.as_deref());
        self.pack_text_grayscale = build(shaders.gui_grayscale.as_deref());
        self.font_pages.clone_from(&shaders.pages);
        self.font_page_sampler = self
            .font_pages
            .as_ref()
            .map(|_| crate::font::nearest_repeat(device));
        self.font_page_groups.clear();
    }

    pub(crate) fn font_pages(&self) -> Option<&crate::font::FontPages> {
        self.font_pages.as_ref()
    }

    fn prepare_font_groups(&mut self, device: &wgpu::Device) {
        if let (Some(pages), Some(sampler)) = (&self.font_pages, &self.font_page_sampler) {
            let generation = pages.generation();
            if self.font_page_generation != generation {
                self.font_page_groups.clear();
                self.font_page_generation = generation;
            }
            let groups = &mut self.font_page_groups;
            let (color, grayscale) = (&self.pack_text, &self.pack_text_grayscale);
            pages.for_each_view(groups.len(), |kind, view| {
                let pack = match kind {
                    crate::font::PageKind::Color => color,
                    crate::font::PageKind::Grayscale => grayscale,
                };
                groups.push((
                    kind,
                    pack.as_ref()
                        .map(|p| p.texture_group(device, view, sampler)),
                ));
            });
        }
    }
    /// Draw `GuiGraphicsExtractor.fill` and its blend variants with the pack's `core/gui`.
    pub fn set_gui_shader(
        &mut self,
        device: &wgpu::Device,
        shader: Option<&crate::core_shader::CoreProgram>,
    ) {
        self.pack_gui = shader.and_then(|shader| {
            pack_text::PackText::new(
                device,
                self.format,
                &self.atlas_view,
                shader,
                self.coverage,
                pack_text::Kind::Fill,
                None,
            )
        });
    }

    /// Draw original GUI textures `HudBatch::pack_blit` records with `shader`, or natively.
    pub fn set_blit_shader(
        &mut self,
        device: &wgpu::Device,
        shader: Option<&crate::core_shader::CoreProgram>,
    ) {
        // The pictures are made again with the new shader's bind groups.
        self.pictures.clear();
        self.pack_blit_groups.clear();
        self.pack_blit = shader.and_then(|shader| {
            pack_text::PackText::new(
                device,
                self.format,
                &self.atlas_view,
                shader,
                self.coverage,
                pack_text::Kind::Blit,
                None,
            )
        });
    }
    /// The pictures are made and uploaded again on the next `prepare`: a frame given up
    /// (#13624) dropped their uploads.
    pub fn forget_pictures(&mut self) {
        self.pictures.clear();
    }
    /// Stage `patches` into the shared atlas texture.
    pub fn upload_patches(
        &self,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        patches: &[crate::font::Patch],
    ) {
        if let Some(texture) = &self.atlas_texture {
            for p in patches {
                if p.x.saturating_add(p.width) <= texture.width()
                    && p.y.saturating_add(p.height) <= texture.height()
                {
                    uploads.texture(
                        encoder,
                        wgpu::TexelCopyTextureInfo {
                            texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: p.x,
                                y: p.y,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        p.width,
                        p.height,
                        &p.rgba,
                    );
                }
            }
        }
    }
    /// Stage the batch's atlas patches, vertices and uniform: before the
    /// frame's first pass, so the copies share one command buffer.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        uploads: &mut crate::gfx::upload::Uploads,
        encoder: &mut wgpu::CommandEncoder,
        batch: &HudBatch,
        size: [u32; 2],
    ) {
        self.prepare_pictures(device, uploads, encoder, batch);
        self.prepare_dynamic_textures(device, uploads, encoder, batch);
        self.upload_patches(uploads, encoder, &batch.patches);
        if batch.vertices.is_empty() || size.contains(&0) {
            return;
        }
        self.prepare_font_groups(device);
        let count = batch.vertices.len() as u64;
        if count > self.capacity {
            self.capacity = count.next_power_of_two();
            self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("HUD vertices"),
                size: self.capacity * std::mem::size_of::<HudVertex>() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        uploads.buffer(
            encoder,
            &self.buffer,
            0,
            bytemuck::cast_slice(&batch.vertices),
        );
        uploads.buffer(
            encoder,
            &self.uniform,
            0,
            bytemuck::bytes_of(&HudUniform::new(
                [
                    size[0] as f32,
                    size[1] as f32,
                    batch.scale * self.zoom,
                    batch.glint_alpha,
                ],
                batch.end_portal,
                batch.glint_colour,
            )),
        );
        for pack in [
            &self.pack_text,
            &self.pack_text_grayscale,
            &self.pack_gui,
            &self.pack_blit,
        ]
        .into_iter()
        .flatten()
        {
            pack.prepare(uploads, encoder, batch, size, batch.scale * self.zoom);
        }
        if let Some(item) = &self.pack_item {
            item.prepare(uploads, encoder, batch, size, batch.scale * self.zoom);
        }
    }
    /// Draw the batch `prepare` staged.
    pub fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        batch: &HudBatch,
        size: [u32; 2],
    ) {
        self.draw_range(
            encoder,
            target,
            None,
            depth,
            batch,
            size,
            0..batch.vertices.len() as u32,
            None,
        );
    }
    /// The prepared vertices and the zoom they are drawn at, for the renderer's region blur.
    pub(crate) fn prepared_vertices(&self) -> (&wgpu::Buffer, f32) {
        (&self.buffer, self.zoom)
    }
    /// Draw part of the prepared batch, preserving its blend/depth runs.
    pub fn draw_range(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        coverage: Option<&wgpu::TextureView>,
        depth: &wgpu::TextureView,
        batch: &HudBatch,
        size: [u32; 2],
        vertices: std::ops::Range<u32>,
        mut timing: Option<&mut crate::gfx::pack_timing::PassTiming>,
    ) {
        if vertices.is_empty() || size.contains(&0) {
            return;
        }
        let mut attachments = [None, None];
        attachments[0] = Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        });
        let attachment_count;
        if let Some(view) = coverage {
            attachments[1] = Some(hud_coverage::attachment(view));
            attachment_count = 2;
        } else {
            attachment_count = 1;
        }
        let runs = batch.runs_in(vertices);
        let mut at = 0;
        while at < runs.len() {
            let (clip, pass_runs) = hud_pass_runs(&runs[at..]);
            let end = at + pass_runs;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("HUD"),
                timestamp_writes: timing.as_deref_mut().and_then(|t| t.writes("HUD")),
                color_attachments: &attachments[..attachment_count],
                depth_stencil_attachment: clip.map(|_| wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.group, &[]);
            pass.set_vertex_buffer(0, self.buffer.slice(..));
            let mut scissor = None;
            if let Some(clip) = clip {
                let [x, y, w, h] = clip.map(|v| (v as f32 * self.zoom) as u32);
                let (x, y) = (x.min(size[0]), y.min(size[1]));
                let (w, h) = (w.min(size[0] - x), h.min(size[1] - y));
                if w == 0 || h == 0 {
                    at = end;
                    continue;
                }
                pass.set_scissor_rect(x, y, w, h);
            }
            for (range, blend) in &runs[at..end] {
                if let Some(bounds) = blend.core_scissor() {
                    let scale = batch.scale * self.zoom;
                    let [x0, y0, x1, y1] = bounds.map(|b| (f32::from_bits(b) * scale) as u32);
                    let (x, y) = (x0.min(size[0]), y0.min(size[1]));
                    let w = x1.min(size[0]).saturating_sub(x);
                    let h = y1.min(size[1]).saturating_sub(y);
                    if w == 0 || h == 0 {
                        continue;
                    }
                    if scissor != Some([x, y, w, h]) {
                        pass.set_scissor_rect(x, y, w, h);
                        scissor = Some([x, y, w, h]);
                    }
                } else if scissor.take().is_some() {
                    pass.set_scissor_rect(0, 0, size[0], size[1]);
                }
                let pipeline = match blend {
                    Blend::Region(_) => continue,
                    Blend::Picture(id) => {
                        self.draw_picture(&mut pass, *id, range.clone(), coverage.is_some());
                        continue;
                    }
                    Blend::DynamicTexture(handle) => {
                        self.draw_dynamic_texture(
                            &mut pass,
                            *handle,
                            range.clone(),
                            self.picture_pipeline.get(coverage.is_some()),
                        );
                        continue;
                    }
                    Blend::DepthDynamicTexture(_, handle, _) => {
                        self.draw_dynamic_texture(
                            &mut pass,
                            *handle,
                            range.clone(),
                            self.depth_picture_pipeline.get(coverage.is_some()),
                        );
                        continue;
                    }
                    Blend::Alpha => &self.pipeline,
                    Blend::Invert => &self.invert_pipeline,
                    Blend::Additive => &self.additive_pipeline,
                    Blend::AlphaAdd => &self.alpha_add_pipeline,
                    Blend::AlphaSubtract => &self.alpha_subtract_pipeline,
                    Blend::Depth(_) | Blend::DepthScene { overlay: None, .. } => {
                        &self.depth_pipeline
                    }
                    Blend::DepthGlint(_) => &self.depth_glint_pipeline,
                    Blend::DepthScene {
                        overlay: Some(OverlayDepth::Tested),
                        ..
                    } => &self.depth_overlay_pipeline,
                    Blend::DepthScene {
                        overlay: Some(OverlayDepth::ThroughWalls),
                        ..
                    } => &self.through_walls_overlay_pipeline,
                    Blend::Vignette => &self.vignette_pipeline,
                    Blend::EndPortal => &self.end_portal_pipeline,
                    Blend::ItemModel(block_light) => {
                        if let Some(item) = &self.pack_item {
                            item.draw(&mut pass, range.clone(), *block_light, coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                            continue;
                        }
                        &self.pipeline
                    }
                    Blend::CitGlint(blend) => {
                        if let Some(cit) = &self.cit_glint {
                            cit.draw(&mut pass, *blend, range.clone(), coverage.is_some());
                        }
                        continue;
                    }
                    Blend::GuiFill(mode, _) => {
                        if let Some(pack) = &self.pack_gui {
                            pack.draw_fill(&mut pass, *mode, range.clone(), coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                            continue;
                        }
                        match mode {
                            GuiFill::Alpha => &self.pipeline,
                            GuiFill::Invert => &self.invert_pipeline,
                            GuiFill::Additive => &self.additive_pipeline,
                        }
                    }
                    Blend::PackBlit(id) | Blend::PackBlitClipped(id, _) => {
                        if let (Some(pack), Some(group)) =
                            (&self.pack_blit, self.pack_blit_groups.get(id))
                        {
                            pack.draw_with(&mut pass, group, range.clone(), coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                        }
                        continue;
                    }
                    Blend::PackBlitNative(id)
                        if self.pack_blit.is_some() && self.pack_blit_groups.contains_key(id) =>
                    {
                        continue;
                    }
                    Blend::PackBlitNative(_) => &self.pipeline,
                };
                let pipeline = pipeline.get(coverage.is_some());
                if *blend == Blend::Alpha
                    && (self.pack_text.is_some() || self.pack_text_grayscale.is_some())
                {
                    for (part, page) in pack_text::text_runs(&batch.vertices, range.clone()) {
                        let group = page
                            .checked_sub(NATIVE_HUD_TEXT + 1)
                            .and_then(|id| self.font_page_groups.get(id as usize));
                        let text = group.and_then(|(kind, group)| {
                            let pack = match kind {
                                crate::font::PageKind::Color => &self.pack_text,
                                crate::font::PageKind::Grayscale => &self.pack_text_grayscale,
                            };
                            Some((pack.as_ref()?, group.as_ref()?))
                        });
                        if let Some((pack, group)) = text {
                            pack.draw_with(&mut pass, group, part, coverage.is_some());
                            pass.set_bind_group(0, &self.group, &[]);
                        } else {
                            pass.set_pipeline(pipeline);
                            pass.draw(part, 0..1);
                        }
                    }
                } else {
                    pass.set_pipeline(pipeline);
                    pass.draw(range.clone(), 0..1);
                }
            }
            at = end;
        }
    }
}

/// The scissor and length of the next pass in an ordered, non-empty run list.
fn hud_pass_runs(runs: &[(std::ops::Range<u32>, Blend)]) -> (Option<[u32; 4]>, usize) {
    let first = runs[0].1;
    let clip = first.depth_clip();
    let count = if clip.is_some() {
        1 + runs[1..]
            .iter()
            .take_while(|(_, next)| first.shares_depth_pass(*next))
            .count()
    } else {
        runs.iter()
            .position(|(_, blend)| blend.depth_clip().is_some())
            .unwrap_or(runs.len())
    };
    (clip, count)
}

#[cfg(test)]
#[path = "hud/coverage_tests.rs"]
mod coverage_tests;

#[cfg(test)]
mod tests;
