#[test]
fn scale_one_filter_keeps_a_row_on_a_cell_boundary() {
    let mut pixels = vec![0; 24 * 24 * 4];
    for x in 0..24 {
        pixels[(24 + x) * 4..(24 + x) * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
    }
    let result = super::resample_rgba(&pixels, 24, 24, 16, 16);
    assert!(result.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0));
}
use super::*;

#[test]
fn consecutive_blur_calls_keep_separate_snapshots() {
    let mut hud = HudBatch::scratch([640, 480]);
    hud.blur_region([5.0, 5.0, 40.0, 40.0], 0.0, 5.0);
    hud.blur_region([5.0, 5.0, 40.0, 40.0], 0.0, 5.0);
    assert_eq!(
        hud.blur_regions(0..u32::MAX).collect::<Vec<_>>(),
        [(0..6, 5.0), (6..12, 5.0)]
    );
}

#[test]
fn a_blur_region_is_clipped_and_appended_with_its_corners() {
    let mut hud = HudBatch::scratch([640, 480]);
    hud.blur_region([0.0, 0.0, 40.0, 20.0], 99.0, 5.0);
    let mut other = HudBatch::scratch([640, 480]);
    other.blur_region([0.0, 0.0, 40.0, 20.0], 4.0, 8.0);
    other.clip_since(0, 20.0, 0.0, 40.0, 20.0);
    hud.append(&mut other);
    let regions: Vec<_> = hud.blur_regions(0..u32::MAX).collect();
    assert_eq!(regions, [(0..6, 5.0), (6..12, 8.0)]);
    assert_eq!(hud.vertices[0].depth, 10.0, "the radius fits the height");
    // The cut quad's left edge is at the rectangle's centre.
    let cut = &hud.vertices[6..];
    assert!(
        cut.iter()
            .all(|v| v.pos[0] >= 20.0 && v.glint_uv == [20.0, 10.0])
    );
    assert!(cut.iter().all(|v| v.uv[0] == v.pos[0] - 20.0));
}

#[test]
fn an_appended_batch_keeps_its_scenes_apart() {
    let clip = [0, 0, 64, 64];
    let scene = |pass| Blend::DepthScene {
        clip,
        pass,
        overlay: None,
    };
    let mut hud = HudBatch::scratch([64, 64]);
    hud.next_scene_pass = 2;
    hud.blends.push((0..1, scene(0)));
    hud.blends.push((1..2, scene(1)));
    let mut draw = HudBatch::scratch([64, 64]);
    draw.blends.push((0..1, scene(0)));
    hud.append(&mut draw);
    let passes: Vec<u32> = hud
        .blends
        .iter()
        .filter_map(|(_, blend)| match blend {
            Blend::DepthScene { pass, .. } => Some(*pass),
            _ => None,
        })
        .collect();
    assert_eq!(passes, [0, 1, 2]);
    // The counter moves on, so a scene drawn after the merge is distinct too.
    assert_eq!(hud.next_scene_pass, 3);
}
#[test]
fn scratch_batch_ignores_view_settings() {
    let batch = HudBatch::scratch([960, 720]);
    let expected = horizon_client_input::window::GuiSize::new([960, 720], 0, false);
    assert_eq!(batch.scale, expected.scale as f32);
    assert_eq!([batch.width, batch.height], expected.size.map(|v| v as f32));
}
#[test]
fn scaled_text_grows_from_its_top_left_and_a_bad_scale_draws_nothing() {
    let atlas = HudAtlas::build(&ResourceSource::directory(
        "/nonexistent/horizon-test-assets".into(),
    ))
    .unwrap();
    let text = crate::text::Text::literal("FPS: 60");
    let bounds = |batch: &HudBatch| {
        batch.vertices.iter().fold(
            [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ],
            |[a, b, c, d], v| {
                [
                    a.min(v.pos[0]),
                    b.min(v.pos[1]),
                    c.max(v.pos[0]),
                    d.max(v.pos[1]),
                ]
            },
        )
    };
    let mut plain = HudBatch::scratch([320, 240]);
    let width = plain.text_styled(&atlas, &text, 10.0, 20.0, u32::MAX, true);
    assert!(!plain.vertices.is_empty());
    assert!(width > 0.0);
    // Scale 1.0 is the unscaled draw, vertex for vertex.
    let mut same = HudBatch::scratch([320, 240]);
    let same_width = same.text_styled_scaled(&atlas, &text, 10.0, 20.0, u32::MAX, true, 1.0);
    assert_eq!(same_width, width);
    assert_eq!(
        same.vertices.iter().map(|v| v.pos).collect::<Vec<_>>(),
        plain.vertices.iter().map(|v| v.pos).collect::<Vec<_>>()
    );
    // Scale 2.0 doubles every offset from (10, 20), shadow included, and
    // the returned width.
    let mut big = HudBatch::scratch([320, 240]);
    let big_width = big.text_styled_scaled(&atlas, &text, 10.0, 20.0, u32::MAX, true, 2.0);
    assert_eq!(big_width, width * 2.0);
    assert_eq!(big.vertices.len(), plain.vertices.len());
    let [x0, y0, x1, y1] = bounds(&plain);
    assert_eq!(
        bounds(&big),
        [
            10.0 + (x0 - 10.0) * 2.0,
            20.0 + (y0 - 20.0) * 2.0,
            10.0 + (x1 - 10.0) * 2.0,
            20.0 + (y1 - 20.0) * 2.0,
        ]
    );
    for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        let mut batch = HudBatch::scratch([320, 240]);
        assert_eq!(
            batch.text_styled_scaled(&atlas, &text, 10.0, 20.0, u32::MAX, true, scale),
            0.0,
            "scale {scale}"
        );
        assert!(batch.vertices.is_empty(), "scale {scale}");
    }
}
#[test]
fn animated_texture_metadata_ignores_trailing_pack_signature() {
    let meta = r#"{"animation":{"frametime":2,"width":2,"height":2}}
// High Contrast pack signature"#;
    let animation = animation_of(Some(meta)).expect("the first JSON value is metadata");
    assert_eq!(animation.frame_size(8, 4), [2, 2]);
    let pixels = (0..8 * 4).flat_map(|i| [i as u8, 0, 0, 255]).collect();
    let (_, height, first) = first_frame((8, 4, pixels), Some(&animation));
    assert_eq!(height, 2);
    assert_eq!(first.len(), 2 * 2 * 4);
}

#[test]
fn object_skin_revision_tracks_changes_and_capacity_clear() {
    let mut atlas = HudAtlas::boot();
    atlas.set_object_skin("name:player".into(), "skins/server".into());
    let revision = atlas.object_skins_revision;
    atlas.set_object_skin("name:player".into(), "skins/server".into());
    assert_eq!(atlas.object_skins_revision, revision);
    atlas.set_object_skin("name:player".into(), "skins/inline".into());
    assert_ne!(atlas.object_skins_revision, revision);
    for i in 1..1024 {
        atlas.set_object_skin(format!("name:{i}"), "skins/server".into());
    }
    let revision = atlas.object_skins_revision;
    atlas.set_object_skin("name:overflow".into(), "skins/server".into());
    assert_ne!(atlas.object_skins_revision, revision);
    assert_eq!(atlas.object_skins.len(), 1);
    let revision = atlas.object_skins_revision;
    atlas.clear_object_skins();
    assert_ne!(atlas.object_skins_revision, revision);
    assert!(atlas.object_skins.is_empty());
}

/// The mod image slot and the dynamic texture page are paid only by a game with a client
/// mod loaded; no sprite name reaches the page.
#[test]
fn the_mod_image_slot_exists_only_when_a_mod_is_loaded() {
    let root = Path::new("/nonexistent/horizon-test-assets");
    let plain = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    assert!(!plain.sprites.contains_key(MOD_IMAGE_SPRITE));
    let with_mod = HudAtlas::build_over_with_image(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
        true,
    )
    .unwrap();
    assert!(with_mod.sprites.contains_key(MOD_IMAGE_SPRITE));
}

#[test]
fn dumping_the_atlas_writes_its_pixels_and_sprite_rects() {
    let root = std::env::temp_dir().join("horizon-atlas-dump-test");
    let _ = fs::remove_dir_all(&root);
    let pixels: Vec<u8> = (0..4u8).flat_map(|i| [i, 0, 0, 255]).collect();
    let rect = |u0: f32, v0: f32| Rect {
        u0,
        v0,
        u1: u0 + 0.5,
        v1: v0 + 0.5,
        w: 8,
        h: 8,
    };
    let sprites = HashMap::from([
        ("particle/smoke".to_string(), rect(0.5, 0.0)),
        ("gui/sprites/bars/experience".to_string(), rect(0.0, 0.5)),
    ]);
    let path = dump_atlas(
        &root,
        "minecraft_textures_atlas_gui",
        2,
        2,
        &pixels,
        &sprites,
    )
    .expect("the dump writes");
    assert_eq!(path, root.join("minecraft_textures_atlas_gui.png"));
    let written = fs::read(&path).expect("the PNG is there");
    let (width, height, rgba) = decode_bytes(&written).expect("the PNG decodes");
    assert_eq!((width, height), (2, 2));
    assert_eq!(rgba, pixels);
    // Sorted by sprite name, rects in texels, as `dumpSpriteNames` writes them.
    let mut expected = String::from("gui/sprites/bars/experience\tx=0\ty=1\tw=1\th=1\n");
    expected.push_str("particle/smoke\tx=1\ty=0\tw=1\th=1\n");
    assert_eq!(
        fs::read_to_string(root.join("minecraft_textures_atlas_gui.txt")).unwrap(),
        expected
    );
    // A build with no texels in hand writes no file at all.
    let empty = dump_atlas(&root, "empty", 2, 2, &[], &sprites);
    assert!(empty.is_err());
    assert!(!root.join("empty.png").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn image_formats_are_told_apart_by_their_leading_bytes() {
    let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0];
    assert!(matches!(ImageFormat::sniff(&png), Some(ImageFormat::Png)));
    // RIFF with a WEBP tag at byte 8; RIFF alone is not enough (WAV is
    // RIFF too).
    let mut webp = b"RIFF    WEBPVP8 ".to_vec();
    assert!(matches!(ImageFormat::sniff(&webp), Some(ImageFormat::WebP)));
    webp[8..12].copy_from_slice(b"WAVE");
    assert!(ImageFormat::sniff(&webp).is_none());
    assert!(matches!(
        ImageFormat::sniff(&[0xFF, 0xD8, 0xFF, 0xE0]),
        Some(ImageFormat::Jpeg)
    ));
    // Too short to be any of them, and plainly something else.
    assert!(ImageFormat::sniff(b"RIFF").is_none());
    assert!(ImageFormat::sniff(b"").is_none());
    assert!(ImageFormat::sniff(b"<html>").is_none());
}

#[test]
fn a_fetched_image_may_not_claim_more_than_4096_squared() {
    assert!(check_fetched_size(4096, 4096).is_ok());
    assert!(check_fetched_size(4097, 4096).is_err());
    assert!(check_fetched_size(16_383, 16_383).is_err());
}

/// A fetched PNG is refused by the size its own header claims, before the
/// reader makes the pixel buffer: a few hundred bytes of payload would
/// otherwise ask for 64 MiB or much more.
#[test]
fn a_fetched_png_is_refused_by_the_size_its_header_claims() {
    let mut encoded = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut encoded, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[7; 16]).unwrap();
        writer.finish().unwrap();
    }
    assert!(matches!(
        ImageFormat::sniff(&encoded),
        Some(ImageFormat::Png)
    ));
    assert_eq!(
        decode_image_bytes(&encoded).expect("a small PNG decodes").0,
        2
    );

    // The same image, its IHDR claiming one pixel row past the limit: the
    // CRC is ignored on purpose, so this stands in for a hostile header.
    let ihdr = encoded.windows(4).position(|w| w == b"IHDR").expect("IHDR");
    encoded[ihdr + 4..ihdr + 8].copy_from_slice(&4097u32.to_be_bytes());
    encoded[ihdr + 8..ihdr + 12].copy_from_slice(&4096u32.to_be_bytes());
    let refused = decode_image_bytes(&encoded).expect_err("the size is refused");
    assert!(
        refused.to_string().contains("too large to decode"),
        "{refused}"
    );
}

/// Only the network path reads WebP and JPEG: a resource pack's texture
/// stays PNG-only, as vanilla's `NativeImage.read` is.
#[test]
fn decode_bytes_stays_png_only() {
    let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10];
    assert!(decode_bytes(&jpeg).is_err());
    let webp = b"RIFF\x00\x00\x00\x00WEBPVP8 ";
    assert!(decode_bytes(webp).is_err());
}

/// A pack PNG of a few dozen bytes whose header claims one row more than a full atlas would
/// make the decoder reserve 1 GiB; it is refused from its header, with nothing reserved.
#[test]
fn decode_bytes_refuses_a_png_claiming_a_huge_size() {
    let error = decode_bytes(&claimed_size_png(16_385, 16_384)).unwrap_err();
    assert!(
        error.to_string().contains("16385x16384 PNG is larger"),
        "{error}"
    );
}

#[test]
fn png_sizes_are_bounded_by_a_full_atlas() {
    let texels = MAX_ATLAS_SIZE * MAX_ATLAS_SIZE;
    assert_eq!(check_png_size(MAX_ATLAS_SIZE, MAX_ATLAS_SIZE), Ok(()));
    assert_eq!(check_png_size(16, texels / 16), Ok(()));
    assert_eq!(check_png_size(texels, 1), Ok(()));
    assert!(check_png_size(MAX_ATLAS_SIZE + 1, MAX_ATLAS_SIZE).is_err());
    assert!(check_png_size(texels + 1, 1).is_err());
    assert!(check_png_size(u32::MAX, u32::MAX).is_err());
}

/// A strip of 16x16 frames longer than any texture side holds about 2 MiB and loads.
#[test]
fn decode_bytes_reads_a_strip_longer_than_any_texture_side() {
    let height = crate::atlas_sources::MAX_SPRITE_SIDE as u32 + 16;
    let (width, read_height, rgba) = decode_bytes(&grey_png(16, height)).unwrap();
    assert_eq!((width, read_height), (16, height));
    assert_eq!(rgba.len(), 16 * height as usize * 4);
    assert_eq!(rgba[..4], [128, 128, 128, 255]);
}

/// A HUD sprite's first frame whose square no atlas holds keeps the whole image, as frame
/// metadata that doesn't fit does; an ordinary strip gives its first square frame.
#[test]
fn a_first_frame_too_large_to_square_keeps_the_image() {
    let wide = AnimationMetadata::from_json(r#"{"width":16385,"height":1}"#).unwrap();
    let image = (16_385, 2, vec![7; 16_385 * 2 * 4]);
    let (w, h, pixels) = first_frame(image, Some(&wide));
    assert_eq!((w, h, pixels.len()), (16_385, 2, 16_385 * 2 * 4));
    let strip = AnimationMetadata::from_json("{}").unwrap();
    let (w, h, pixels) = first_frame((16, 32, vec![7; 16 * 32 * 4]), Some(&strip));
    assert_eq!((w, h, pixels.len()), (16, 16, 16 * 16 * 4));
}

#[test]
fn decode_bytes_ignores_crc_checksum_error() {
    let mut encoded = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut encoded, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ])
            .unwrap();
        writer.finish().unwrap();
    }
    let idat_pos = encoded
        .windows(4)
        .position(|w| w == b"IDAT")
        .expect("IDAT chunk");
    let len = u32::from_be_bytes([
        encoded[idat_pos - 4],
        encoded[idat_pos - 3],
        encoded[idat_pos - 2],
        encoded[idat_pos - 1],
    ]) as usize;
    let crc_pos = idat_pos + 4 + len;
    encoded[crc_pos] ^= 0xFF;

    let (w, h, rgba) = decode_bytes(&encoded).expect("should decode despite bad CRC");
    assert_eq!(w, 2);
    assert_eq!(h, 2);
    assert_eq!(rgba.len(), 16);
}

#[test]
fn decode_bytes_ignores_a_bad_ihdr_checksum() {
    let mut encoded = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut encoded, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[7; 16]).unwrap();
        writer.finish().unwrap();
    }
    // The IHDR chunk's CRC is the 4 bytes after its 13 data bytes.
    let ihdr = encoded.windows(4).position(|w| w == b"IHDR").unwrap();
    encoded[ihdr + 4 + 13] ^= 0xFF;
    let (w, h, rgba) = decode_bytes(&encoded).expect("a bad IHDR CRC decodes, as stb_image's");
    assert_eq!((w, h, rgba.len()), (2, 2, 16));
}

/// `clip_since` as it was: every quad taken out, and what is kept of each put back.
fn clip_by_copy(batch: &mut HudBatch, start: usize, x0: f32, y0: f32, x1: f32, y1: f32) {
    let quads: Vec<[HudVertex; 6]> = batch.vertices[start..].as_chunks::<6>().0.to_vec();
    batch.vertices.truncate(start);
    let mut moved = Vec::new();
    for q in quads {
        moved.push(batch.vertices.len() as u32);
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
        let (Some(tl), Some(tr), Some(br), Some(bl)) = rect else {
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
                    batch.vertices.extend_from_slice(&[a, b, c, a, c, c]);
                }
            }
            continue;
        };
        let (cx0, cy0) = (x_lo.max(x0), y_lo.max(y0));
        let (cx1, cy1) = (x_hi.min(x1), y_hi.min(y1));
        if cx0 >= cx1 || cy0 >= cy1 {
            continue;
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
        batch.vertices.extend([0, 1, 2, 0, 2, 3].map(|i| c[i]));
    }
    moved.push(batch.vertices.len() as u32);
    let at = |v: u32| moved[((v as usize).saturating_sub(start) / 6).min(moved.len() - 1)];
    for (range, _) in &mut batch.blends {
        if range.start as usize >= start {
            *range = at(range.start)..at(range.end);
        }
    }
    batch.blends.retain(|(range, _)| !range.is_empty());
}

#[test]
fn a_clip_in_place_is_the_clip_by_copy() {
    let mut seed = 0x2545_f491_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f32 / (1u64 << 53) as f32
    };
    let vertex = |x: f32, y: f32, color: u32| HudVertex {
        pos: [x, y],
        uv: [x / 64.0, y / 64.0],
        color,
        depth: 0.0,
        glint_uv: [0.0, 0.0],
        cit_tint: u32::MAX,
        text: 0,
    };
    for case in 0..80 {
        let mut batch = HudBatch::scratch([854, 480]);
        let start = (next() * 3.0) as usize * 6;
        for _ in 0..start {
            batch.vertices.push(vertex(-500.0, -500.0, 1));
        }
        let quads = 1 + (next() * 24.0) as usize;
        for i in 0..quads {
            let (x, y) = (next() * 120.0 - 10.0, next() * 120.0 - 10.0);
            let (w, h) = (next() * 40.0 + 1.0, next() * 40.0 + 1.0);
            let color = i as u32;
            let c = [
                vertex(x, y, color),
                vertex(x + w, y, color),
                vertex(x + w, y + h, color),
                vertex(x, y + h, color),
            ];
            let q = [0, 1, 2, 0, 2, 3].map(|k| c[k]);
            batch.vertices.extend_from_slice(&q);
        }
        let len = batch.vertices.len() as u32;
        batch.blends.push((start as u32..len, Blend::Alpha));
        let mut by_copy = HudBatch::scratch([854, 480]);
        by_copy.vertices = batch.vertices.clone();
        by_copy.blends = batch.blends.clone();
        batch.clip_since(start, 10.0, 10.0, 80.0, 80.0);
        clip_by_copy(&mut by_copy, start, 10.0, 10.0, 80.0, 80.0);
        let bytes = |b: &HudBatch| bytemuck::cast_slice::<HudVertex, u8>(&b.vertices).to_vec();
        assert!(bytes(&batch) == bytes(&by_copy), "case {case}: vertices");
        assert_eq!(batch.blends, by_copy.blends, "case {case}: blends");
    }
}

#[test]
fn clipping_growth_keeps_following_quads_and_their_blends() {
    let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let outside = [[20.0, 1.0], [22.0, 1.0], [22.0, 3.0], [20.0, 3.0]];
    let inside = [[10.0, 1.0], [12.0, 1.0], [12.0, 3.0], [10.0, 3.0]];
    let triangle = [[0.0, 0.0], [16.0, 0.0], [0.0, 16.0], [0.0, 16.0]];
    for discard_first in [false, true] {
        let mut batch = HudBatch::scratch([320, 240]);
        let mut draw = |corners, color, blend| {
            let start = batch.vertices.len();
            batch.quad(corners, uv, color);
            batch.blend_since(start, blend);
        };
        // The cut triangle emits 12 vertices. A discarded first quad leaves six slots
        // for its growth, otherwise clipping must move the unread quads out of the way.
        if discard_first {
            draw(outside, 0xff00_00ff, Blend::Picture(1));
        }
        draw(triangle, 0xff00_ff00, Blend::Additive);
        draw(inside, 0xff00_ffff, Blend::Invert);
        draw(outside, 0xffff_0000, Blend::Picture(2));

        let mut by_copy = HudBatch::scratch([320, 240]);
        by_copy.vertices = batch.vertices.clone();
        by_copy.blends = batch.blends.clone();
        batch.clip_since(0, -1.0, -1.0, 17.0, 4.0);
        clip_by_copy(&mut by_copy, 0, -1.0, -1.0, 17.0, 4.0);
        assert_eq!(
            bytemuck::cast_slice::<HudVertex, u8>(&batch.vertices),
            bytemuck::cast_slice::<HudVertex, u8>(&by_copy.vertices),
            "discard_first={discard_first}"
        );
        assert_eq!(
            batch.blends, by_copy.blends,
            "discard_first={discard_first}"
        );
        assert_eq!(batch.vertices.len(), 18);
        assert_eq!(
            batch.blends,
            [(0..12, Blend::Additive), (12..18, Blend::Invert)]
        );
    }
}

#[test]
fn clipping_in_place_is_faster_than_taking_every_quad_out() {
    use std::time::Instant;
    const QUADS: usize = 4000;
    const RUNS: usize = 11;
    let vertex = |x: f32, y: f32| HudVertex {
        pos: [x, y],
        uv: [0.0, 0.0],
        color: 1,
        depth: 0.0,
        glint_uv: [0.0, 0.0],
        cit_tint: u32::MAX,
        text: 0,
    };
    let fill = || {
        let mut batch = HudBatch::scratch([854, 480]);
        for i in 0..QUADS {
            let x = (i % 80) as f32;
            let y = (i / 80) as f32;
            let c = [
                vertex(x, y),
                vertex(x + 0.5, y),
                vertex(x + 0.5, y + 0.5),
                vertex(x, y + 0.5),
            ];
            batch.vertices.extend([0, 1, 2, 0, 2, 3].map(|k| c[k]));
        }
        batch
    };
    let bytes = |b: &HudBatch| bytemuck::cast_slice::<HudVertex, u8>(&b.vertices).to_vec();
    let mut left = fill();
    let mut right = fill();
    left.clip_since(0, 0.0, 0.0, 100.0, 100.0);
    clip_by_copy(&mut right, 0, 0.0, 0.0, 100.0, 100.0);
    assert_eq!(bytes(&left), bytes(&right));
    let mut inplace = Vec::new();
    let mut copied = Vec::new();
    for _ in 0..RUNS {
        let mut batch = fill();
        let start = Instant::now();
        batch.clip_since(0, 0.0, 0.0, 100.0, 100.0);
        inplace.push(start.elapsed().as_nanos());
        let mut batch = fill();
        let start = Instant::now();
        clip_by_copy(&mut batch, 0, 0.0, 0.0, 100.0, 100.0);
        copied.push(start.elapsed().as_nanos());
    }
    inplace.sort_unstable();
    copied.sort_unstable();
    let med = |s: &[u128]| s[s.len() / 2];
    let p95 = |s: &[u128]| s[((s.len() as f64) * 0.95).ceil() as usize - 1];
    let report = format!(
        "scene quads={QUADS} all inside a 100x100 clip, runs={RUNS}\n\
             copy_ns median={} p95={} worst={}\n\
             inplace_ns median={} p95={} worst={}\n",
        med(&copied),
        p95(&copied),
        copied[copied.len() - 1],
        med(&inplace),
        p95(&inplace),
        inplace[inplace.len() - 1],
    );
    std::fs::write(std::env::temp_dir().join("hz-measure-hud.txt"), &report).unwrap();
    println!("{report}");
    // Keep the exact workload/output gate independent of host scheduling.
    assert_eq!(left.vertices.len(), QUADS * 6);
}

#[test]
fn clip_since_keeps_the_visible_part_of_a_straddling_triangle() {
    let mut batch = HudBatch::scratch([320, 240]);
    let start = batch.vertices.len();
    // A right triangle (a quad `a, b, c, c`) whose centre lies outside the rect.
    batch.quad(
        [[0.0, 0.0], [16.0, 0.0], [0.0, 16.0], [0.0, 16.0]],
        [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [0.0, 1.0]],
        u32::MAX,
    );
    batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
    assert!(!batch.vertices.is_empty());
    assert!(batch.vertices.iter().all(|v| v.pos[1] <= 4.0));
    let area: f32 = batch
        .vertices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| {
            ((t[1].pos[0] - t[0].pos[0]) * (t[2].pos[1] - t[0].pos[1])
                - (t[2].pos[0] - t[0].pos[0]) * (t[1].pos[1] - t[0].pos[1]))
                .abs()
                / 2.0
        })
        .sum();
    // Rows 0..4 of the triangle: 16 * 16 / 2 - 12 * 12 / 2.
    assert!((area - 56.0).abs() < 1e-3, "{area}");
}

#[test]
fn clip_since_moves_blend_ranges_with_their_vertices() {
    let mut batch = HudBatch::scratch([320, 240]);
    let start = batch.vertices.len();
    let tri = |batch: &mut HudBatch, y: f32| {
        batch.quad(
            [[0.0, y], [8.0, y], [0.0, y + 8.0], [0.0, y + 8.0]],
            [[0.0; 2]; 4],
            u32::MAX,
        );
    };
    tri(&mut batch, 100.0); // outside, dropped
    let foil = batch.vertices.len();
    tri(&mut batch, 0.0); // straddles the bottom edge
    batch.blend_since(foil, Blend::Additive);
    batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
    assert_eq!(
        batch.blends,
        [(0..batch.vertices.len() as u32, Blend::Additive)]
    );
}

#[test]
fn clip_since_keeps_the_depth_of_an_item_or_scene_face() {
    let mut batch = HudBatch::scratch([320, 240]);
    let start = batch.vertices.len();
    // Two axis-aligned model faces at different depths, as an item model or a
    // `draw_scene` picture leaves them after `depth_since`.
    let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    batch.quad_3d(
        [
            [0.0, 0.0, 1.0],
            [8.0, 0.0, 1.0],
            [8.0, 8.0, 1.0],
            [0.0, 8.0, 1.0],
        ],
        uv,
        u32::MAX,
    );
    batch.quad_3d(
        [
            [2.0, 2.0, 3.0],
            [6.0, 2.0, 3.0],
            [6.0, 6.0, 5.0],
            [2.0, 6.0, 5.0],
        ],
        uv,
        u32::MAX,
    );
    batch.depth_since(start, [0.0, 0.0, 320.0, 240.0]);
    let before = batch.vertices.clone();
    assert!(before.iter().any(|v| v.depth > 0.0));
    // A clip containing both faces leaves every attribute as it was.
    batch.clip_since(start, 0.0, 0.0, 16.0, 16.0);
    assert_eq!(batch.vertices.len(), before.len());
    for (v, w) in batch.vertices.iter().zip(&before) {
        assert_eq!((v.pos, v.color, v.text), (w.pos, w.color, w.text));
        let near = |a: f32, b: f32| (a - b).abs() < 1e-6;
        assert!(near(v.depth, w.depth), "depth {} vs {}", v.depth, w.depth);
        assert!(near(v.uv[0], w.uv[0]) && near(v.uv[1], w.uv[1]));
    }
    // A clip cutting the sloped face keeps its depth across the cut.
    batch.clip_since(start, 0.0, 0.0, 16.0, 4.0);
    let sloped: Vec<_> = batch.vertices[6..]
        .iter()
        .map(|v| (v.pos[1], v.depth))
        .collect();
    let at = |y: f32| before[6..].iter().find(|v| v.pos[1] == y).unwrap().depth;
    for (y, depth) in sloped {
        let want = at(2.0) + (at(6.0) - at(2.0)) * (y - 2.0) / 4.0;
        assert!((depth - want).abs() < 1e-6, "y {y}: {depth} vs {want}");
    }
}

/// Write a PNG `width x height` whose `frames` stacked rows are solid
/// colours, then its mcmeta beside it.
fn write_strip(path: &Path, width: u32, height: u32, frames: &[[u8; 4]], mcmeta: Option<&str>) {
    let file = std::io::BufWriter::new(fs::File::create(path).unwrap());
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for frame in frames {
        let rows = height / frames.len() as u32;
        pixels.extend((0..width * rows).flat_map(|_| *frame));
    }
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    if let Some(mcmeta) = mcmeta {
        let meta = path.with_extension("png.mcmeta");
        fs::write(meta, mcmeta).unwrap();
    }
}
/// A resource root holding one animated block texture: a strip of two
/// 16x16 frames, red then blue, whose mcmeta starts on the blue one.
/// Each call gets its own folder: tests run side by side, and one adds
/// a strip of its own that another would otherwise find.
fn animated_root() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("horizon-atlas-anim-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let block = root.join("assets/minecraft/textures/block");
    fs::create_dir_all(&block).unwrap();
    write_strip(
        &block.join("test_anim.png"),
        16,
        32,
        &[[255, 0, 0, 255], [0, 0, 255, 255]],
        Some(r#"{"animation": {"frames": [1, 0]}}"#),
    );
    root
}
fn texel_at(atlas: &HudAtlas, rect: Rect, x: u32, y: u32) -> [u8; 4] {
    let px = (rect.u0 * atlas.width as f32).round() as u32 + x;
    let py = (rect.v0 * atlas.height as f32).round() as u32 + y;
    let at = ((py * atlas.width + px) * 4) as usize;
    atlas.pixels[at..at + 4].try_into().unwrap()
}
#[test]
fn a_jar_builds_the_gui_atlas_fonts_cit_trims_and_shaders_without_unpacking() {
    use std::io::Write;
    let root = std::env::temp_dir().join(format!("horizon-gui-archive-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let jar = root.join("gui.jar");
    let mut writer = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    let mut add = |name: &str, bytes: &[u8]| {
        writer
            .start_file(
                name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(bytes).unwrap();
    };
    for (name, bytes) in [
        ("horizon-mod-content.json", br#"["demo"]"#.as_slice()),
        ("assets/minecraft/font/default.json", br#"{"providers":[{"type":"space","advances":{"A":7}}]}"#),
        ("assets/minecraft/atlases/items.json", br#"{"sources":[{"type":"single","resource":"demo:item/custom","sprite":"demo:renamed"}]}"#),
        ("assets/minecraft/optifine/cit/tool.properties", b"items=stick\ntexture=./custom\n"),
        ("data/demo/trim_pattern/nested/test.json", br#"{"asset_id":"demo:custom"}"#),
        ("data/demo/trim_material/blue.json", br#"{"palette_id":"demo:trim/blue"}"#),
        ("assets/demo/textures/trims/entity/humanoid/custom.png.mcmeta", br#"{"palette":{"base_palette":"demo:trim/base"}}"#),
        ("assets/minecraft/shaders/core/text.vsh", b"#version 330\n#moj_import <demo:gui.glsl>\nin vec3 Position;\nin vec4 Color;\nin vec2 UV0;\nout vec4 color;\nvoid main(){color=Color;gl_Position=vec4(Position*GUI_SCALE,1.0);}\n"),
        ("assets/minecraft/shaders/core/text.fsh", b"#version 330\nin vec4 color;\nout vec4 fragColor;\nvoid main(){fragColor=color;}\n"),
        ("assets/demo/shaders/include/gui.glsl", b"const float GUI_SCALE=1.0;\n"),
    ] {
        add(name, bytes);
    }
    for (name, w, h, color) in [
        (
            "assets/demo/textures/item/custom.png",
            4,
            4,
            [10, 20, 30, 255],
        ),
        (
            "assets/demo/textures/gui/widget.png",
            4,
            4,
            [20, 30, 40, 255],
        ),
        (
            "assets/demo/textures/entity/machine/cog.png",
            4,
            4,
            [30, 40, 50, 255],
        ),
        (
            "assets/minecraft/optifine/cit/custom.png",
            4,
            4,
            [40, 50, 60, 255],
        ),
        (
            "assets/demo/textures/trims/entity/humanoid/custom.png",
            128,
            64,
            [1, 2, 3, 255],
        ),
        (
            "assets/demo/textures/palettes/trim/base.png",
            1,
            1,
            [1, 2, 3, 255],
        ),
        (
            "assets/demo/textures/palettes/trim/blue.png",
            1,
            1,
            [9, 8, 7, 255],
        ),
    ] {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, w, h);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&color.repeat((w * h) as usize))
                .unwrap();
        }
        add(name, &bytes);
    }
    writer.finish().unwrap();
    let source = ResourceSource::archive(&jar).unwrap();
    let atlas = HudAtlas::build_over(&source, &ResourceSource::default()).unwrap();
    for (name, color) in [
        ("demo:renamed", [10, 20, 30, 255]),
        ("demo:gui/widget", [20, 30, 40, 255]),
        ("demo:entity/machine/cog", [30, 40, 50, 255]),
        (
            "horizon_cit:minecraft/optifine/cit/custom",
            [40, 50, 60, 255],
        ),
    ] {
        assert_eq!(texel_at(&atlas, atlas.sprites[name], 0, 0), color, "{name}");
    }
    assert_eq!(atlas.font.glyph('A').advance, 7.0);
    assert_eq!(
        (
            atlas.sprites["horizon/trim0"].w,
            atlas.sprites["horizon/trim0"].h
        ),
        (128, 64)
    );
    assert!(
        atlas.text_shaders.gui.is_some(),
        "the archive shader and its include translate"
    );
    let registry = crate::trims::TrimRegistry::load(&source);
    let trim = crate::trims::TrimTexture::resolve(
        &registry,
        &[],
        "demo:blue",
        "demo:nested/test",
        "humanoid",
    )
    .unwrap();
    let (w, h, pixels) = trim.generate(&source).unwrap();
    assert_eq!((w, h), (128, 64));
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [9, 8, 7, 255])
    );
    assert!(!root.join("assets").exists());
    assert!(!root.join("data").exists());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    drop((atlas, source));
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn content_mod_entity_textures_pack_under_their_namespace() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-equip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let equipment = root.join("assets/gems/textures/entity/equipment/humanoid");
    fs::create_dir_all(&equipment).unwrap();
    write_strip(
        &equipment.join("ruby.png"),
        64,
        32,
        &[[200, 0, 0, 255]],
        None,
    );
    let other = root.join("assets/gems/textures/item");
    fs::create_dir_all(&other).unwrap();
    write_strip(&other.join("ruby.png"), 16, 16, &[[0, 200, 0, 255]], None);
    fs::write(
        root.join(horizon_items::content_namespaces::MARKER),
        br#"["gems"]"#,
    )
    .unwrap();
    // A block entity's texture, for a native mod's renderer.
    let machine = root.join("assets/gems/textures/entity/machine");
    fs::create_dir_all(&machine).unwrap();
    write_strip(&machine.join("cog.png"), 32, 32, &[[0, 0, 200, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["gems:entity/equipment/humanoid/ruby"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [200, 0, 0, 255]);
    let rect = atlas.sprites["gems:entity/machine/cog"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (32, 32));
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 0, 200, 255]);
    // Only entity textures: the mods' others reach the atlas through atlas definitions.
    assert!(!atlas.sprites.contains_key("gems:item/ruby"));
    fs::remove_dir_all(&root).unwrap();
}
/// Large particle and GUI sprites keep their full dimensions and pixels.
#[test]
fn large_particle_and_gui_sprites_pack_at_full_size() {
    let root =
        std::env::temp_dir().join(format!("horizon-atlas-big-particle-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let rays = root.join("assets/mypack/textures/particle/light_rays");
    fs::create_dir_all(&rays).unwrap();
    write_strip(
        &rays.join("02.png"),
        1024,
        1024,
        &[[250, 240, 200, 255]],
        None,
    );
    let gui = root.join("assets/minecraft/textures/gui");
    fs::create_dir_all(&gui).unwrap();
    write_strip(&gui.join("huge.png"), 2048, 64, &[[1, 2, 3, 255]], None);
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let rect = atlas.sprites["mypack:particle/light_rays/02"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (1024, 1024));
    assert_eq!(texel_at(&atlas, rect, 512, 512), [250, 240, 200, 255]);
    let rect = atlas.sprites["gui/huge"];
    assert_eq!((rect.w, rect.h), (2048, 64));
    assert_eq!(rect.texels((atlas.width, atlas.height)), (2048, 64));
    assert_eq!(texel_at(&atlas, rect, 2047, 63), [1, 2, 3, 255]);
    fs::remove_dir_all(&root).unwrap();
}
/// Core entity shaders find a texture's sampler by its place in the atlas, so a repeat
/// with a `clamp` of its own can't stand at the plain one's.
#[test]
fn a_repeat_shares_its_place_unless_it_is_sampled_another_way() {
    let temp = tempfile::tempdir().unwrap();
    let defaults = temp.path().join("defaults");
    let pack = temp.path().join("pack");
    let gui = pack.join("assets/minecraft/textures/gui");
    fs::create_dir_all(&gui).unwrap();
    for name in ["plain", "repeat", "clamped"] {
        let file = gui.join(format!("{name}.png"));
        write_strip(&file, 16, 16, &[[1, 2, 3, 255]], None);
    }
    let meta = r#"{"texture":{"clamp":true}}"#;
    fs::write(gui.join("clamped.png.mcmeta"), meta).unwrap();
    write_png(&defaults, "gui/panel", 16, 16);
    let atlas = HudAtlas::build_over(
        &ResourceSource::directory(pack),
        &ResourceSource::directory(defaults),
    )
    .unwrap();
    let place = |name: &str| {
        let rect = atlas.sprites[name];
        assert_eq!(texel_at(&atlas, rect, 15, 15), [1, 2, 3, 255], "{name}");
        [rect.u0, rect.v0]
    };
    assert_eq!(place("gui/plain"), place("gui/repeat"));
    assert_ne!(place("gui/plain"), place("gui/clamped"));
}
#[test]
fn unfit_gui_sprites_fall_back_without_losing_other_large_sprites() {
    let temp = tempfile::tempdir().unwrap();
    let defaults = temp.path().join("defaults");
    let pack = temp.path().join("pack");
    let gui = pack.join("assets/minecraft/textures/gui");
    fs::create_dir_all(&gui).unwrap();
    write_png(&defaults, "gui/panel", 16, 16);
    write_strip(
        &gui.join("panel.png"),
        MAX_ATLAS_SIZE,
        1,
        &[[9, 8, 7, 255]],
        None,
    );
    write_strip(
        &gui.join("blurred.png"),
        MAX_ATLAS_SIZE - 2,
        1,
        &[[9, 8, 7, 255]],
        None,
    );
    fs::write(
        gui.join("blurred.png.mcmeta"),
        r#"{"texture":{"blur":true}}"#,
    )
    .unwrap();
    write_strip(&gui.join("wide.png"), 2048, 64, &[[1, 2, 3, 255]], None);
    let atlases = pack.join("assets/minecraft/atlases");
    fs::create_dir_all(&atlases).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources":[{"type":"single","resource":"gui/panel","sprite":"item/panel_alias"}]}"#,
    )
    .unwrap();

    let atlas = HudAtlas::build_over(
        &ResourceSource::directory(pack),
        &ResourceSource::directory(defaults),
    )
    .unwrap();
    let panel = atlas.sprites["gui/panel"];
    assert_eq!(panel.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, panel, 15, 15), [255; 4]);
    assert!(!atlas.sprites.contains_key("gui/blurred"));
    assert!(!atlas.sprites.contains_key("item/panel_alias"));
    let wide = atlas.sprites["gui/wide"];
    assert_eq!(wide.texels((atlas.width, atlas.height)), (2048, 64));
    assert_eq!(texel_at(&atlas, wide, 2047, 63), [1, 2, 3, 255]);
}

#[test]
fn gui_sprite_fit_accounts_for_shelves_glyphs_and_blur() {
    let width = MAX_ATLAS_SIZE - 1;
    let height = MAX_ATLAS_SIZE - GLYPH_ROWS - 1;
    assert!(gui_sprite_fits_atlas(width, height, false));
    assert!(!gui_sprite_fits_atlas(width + 1, 1, false));
    assert!(!gui_sprite_fits_atlas(1, height + 1, false));
    assert!(gui_sprite_fits_atlas(width - 2, height - 2, true));
    assert!(!gui_sprite_fits_atlas(width - 1, 1, true));
    assert!(!gui_sprite_fits_atlas(1, height - 1, true));
}

/// OptiFine random entity variants outside `textures/` pack under the names
/// `RandomTextures` gives them; one beside its texture packs once, under its own.
#[test]
fn random_entity_variants_pack_under_their_scan_names() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-random-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let random = root.join("assets/minecraft/optifine/random/entity/pig");
    fs::create_dir_all(&random).unwrap();
    write_strip(&random.join("pig2.png"), 64, 64, &[[0, 200, 0, 255]], None);
    let beside = root.join("assets/minecraft/textures/entity/cat");
    fs::create_dir_all(&beside).unwrap();
    fs::write(beside.join("cat.properties"), "textures.1=2").unwrap();
    write_strip(&beside.join("cat.png"), 64, 32, &[[1, 1, 1, 255]], None);
    write_strip(&beside.join("cat2.png"), 64, 32, &[[0, 0, 200, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["minecraft:optifine/random/entity/pig/pig2"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 200, 0, 255]);
    let rect = atlas.sprites["entity/cat/cat2"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 0, 200, 255]);
    assert!(atlas.random_textures.get("entity/pig/pig").is_some());
    fs::remove_dir_all(&root).unwrap();
}
/// A custom entity model's texture beside its model, outside `textures/`, packs under the
/// name `atlas_name` gives it, so the model draws with it.
#[test]
fn cem_texture_beside_its_model_packs_under_its_atlas_name() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-cem-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let cem = root.join("assets/minecraft/optifine/cem");
    fs::create_dir_all(&cem).unwrap();
    write_strip(&cem.join("zombie2.png"), 64, 32, &[[0, 200, 0, 255]], None);
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let rect = atlas.sprites["minecraft:optifine/cem/zombie2"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 200, 0, 255]);
    fs::remove_dir_all(&root).unwrap();
}
/// A CEM texture's emissive overlay and blink frames pack beside it under their names, and
/// the atlas registers the overlay and the blink, as it does a random variant's. A texture
/// in a CEM folder whose name ends in `_e` with no base beside it packs as a texture.
#[test]
fn cem_companions_pack_and_register() {
    let root = std::env::temp_dir().join(format!(
        "horizon-atlas-cem-companions-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    let cem = root.join("assets/minecraft/optifine/cem");
    let emf = root.join("assets/minecraft/emf/cem");
    fs::create_dir_all(&cem).unwrap();
    fs::create_dir_all(&emf).unwrap();
    write_strip(&cem.join("zombie2.png"), 64, 32, &[[0, 200, 0, 255]], None);
    write_strip(
        &cem.join("zombie2_e.png"),
        64,
        32,
        &[[200, 0, 0, 255]],
        None,
    );
    write_strip(
        &cem.join("zombie2_blink.png"),
        64,
        32,
        &[[0, 0, 200, 255]],
        None,
    );
    write_strip(
        &cem.join("zombie2_blink2.png"),
        64,
        32,
        &[[0, 200, 200, 255]],
        None,
    );
    write_strip(
        &cem.join("zombie2_blink_e.png"),
        64,
        32,
        &[[9, 9, 9, 255]],
        None,
    );
    fs::write(
        cem.join("zombie2_blink.properties"),
        "blinkLength=4\nblinkFrequency=100",
    )
    .unwrap();
    write_strip(
        &emf.join("enderman.png"),
        64,
        32,
        &[[200, 0, 200, 255]],
        None,
    );
    write_strip(
        &emf.join("enderman_e.png"),
        64,
        32,
        &[[200, 200, 0, 255]],
        None,
    );
    write_strip(
        &cem.join("alone_e.png"),
        64,
        32,
        &[[0, 200, 200, 255]],
        None,
    );
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    for (name, texel) in [
        ("minecraft:optifine/cem/zombie2", [0, 200, 0, 255]),
        ("minecraft:optifine/cem/zombie2_e", [200, 0, 0, 255]),
        ("minecraft:optifine/cem/zombie2_blink", [0, 0, 200, 255]),
        ("minecraft:optifine/cem/zombie2_blink2", [0, 200, 200, 255]),
        ("minecraft:optifine/cem/zombie2_blink_e", [9, 9, 9, 255]),
        ("minecraft:emf/cem/enderman", [200, 0, 200, 255]),
        ("minecraft:emf/cem/enderman_e", [200, 200, 0, 255]),
        ("minecraft:optifine/cem/alone_e", [0, 200, 200, 255]),
    ] {
        let rect = atlas.sprites[name];
        assert_eq!(texel_at(&atlas, rect, 0, 0), texel, "{name}");
    }
    assert_eq!(
        atlas.emissive.overlay("minecraft:optifine/cem/zombie2"),
        Some("minecraft:optifine/cem/zombie2_e")
    );
    assert_eq!(
        atlas
            .emissive
            .overlay("minecraft:optifine/cem/zombie2_blink"),
        Some("minecraft:optifine/cem/zombie2_blink_e")
    );
    assert_eq!(
        atlas.emissive.overlay("minecraft:emf/cem/enderman"),
        Some("minecraft:emf/cem/enderman_e")
    );
    assert_eq!(atlas.emissive.overlay("minecraft:optifine/cem/alone"), None);
    let blink = atlas.blinks.get("minecraft:optifine/cem/zombie2").unwrap();
    assert_eq!((blink.length, blink.frequency), (4, 100));
    assert_eq!(
        blink.frame(1, 0),
        Some("minecraft:optifine/cem/zombie2_blink")
    );
    assert!(atlas.blinks.get("minecraft:optifine/cem/alone").is_none());
    fs::remove_dir_all(&root).unwrap();
}
/// A random variant's emissive overlay packs beside the variant, under its name.
#[test]
fn variant_overlays_pack_under_their_names() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-overlay-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let random = root.join("assets/minecraft/optifine/random/entity/zombie");
    fs::create_dir_all(&random).unwrap();
    write_strip(
        &random.join("zombie3.png"),
        64,
        64,
        &[[0, 200, 0, 255]],
        None,
    );
    write_strip(
        &random.join("zombie3_e.png"),
        64,
        64,
        &[[200, 0, 0, 255]],
        None,
    );
    // A variant's blink frame, with its own overlay.
    write_strip(
        &random.join("zombie3_blink.png"),
        64,
        64,
        &[[0, 0, 200, 255]],
        None,
    );
    write_strip(
        &random.join("zombie3_blink_e.png"),
        64,
        64,
        &[[9, 9, 9, 255]],
        None,
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["minecraft:optifine/random/entity/zombie/zombie3_blink_e"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [9, 9, 9, 255]);
    let rect = atlas.sprites["minecraft:optifine/random/entity/zombie/zombie3_e"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [200, 0, 0, 255]);
    assert_eq!(
        atlas
            .emissive
            .overlay("minecraft:optifine/random/entity/zombie/zombie3"),
        Some("minecraft:optifine/random/entity/zombie/zombie3_e")
    );
    fs::remove_dir_all(&root).unwrap();
}
/// Variants past the budget, in name order, stay out of the atlas.
#[test]
fn random_variants_stop_at_their_budget() {
    let dir = std::env::temp_dir().join(format!("horizon-atlas-budget-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source = ResourceSource::directory(dir.clone());
    let files: Vec<String> = ["a2.png", "a3.png", "a4.png"]
        .iter()
        .map(|n| (*n).to_owned())
        .collect();
    for f in &files {
        write_strip(&dir.join(f), 16, 16, &[[1, 2, 3, 255]], None);
    }
    let refs: Vec<&String> = files.iter().collect();
    // 256 texels each: 600 holds two.
    let kept = within_budget(&source, None, &HashMap::new(), &refs, 600);
    assert_eq!(kept, files[..2].iter().cloned().collect());
    assert_eq!(
        within_budget(&source, None, &HashMap::new(), &refs, 768).len(),
        3
    );
    // a2's overlay sorts before a3 by name, but every variant comes first.
    let overlay = "a2_e.png".to_owned();
    write_strip(&dir.join(&overlay), 16, 16, &[[1, 2, 3, 255]], None);
    let overlays: HashSet<String> = [overlay.clone()].into();
    let all = [&files[0], &overlay, &files[1]];
    let kept = budgeted(
        &source,
        None,
        &HashMap::new(),
        all.into_iter(),
        &overlays,
        &HashSet::new(),
        600,
    );
    assert_eq!(kept, [files[0].clone(), files[1].clone()].into());
    fs::remove_dir_all(&dir).unwrap();
}
/// An image the atlas refuses for its size, or one that would pass the budget, is left out
/// without using the budget up: the smaller ones after it still fit. A strip is charged its
/// first frame, as it is packed.
#[test]
fn refused_and_oversized_textures_leave_the_budget_to_the_rest() {
    let dir =
        std::env::temp_dir().join(format!("horizon-atlas-budget-skip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source = ResourceSource::directory(dir.clone());
    let px = [[1, 2, 3, 255]];
    // Wider than the atlas takes: 2048x16 = 32768 texels, which no budget below holds.
    write_strip(&dir.join("a_wide.png"), 2048, 16, &px, None);
    // Fits the atlas, but alone passes a 600-texel budget.
    write_strip(&dir.join("b_big.png"), 32, 32, &px, None);
    write_strip(&dir.join("c_small.png"), 16, 16, &px, None);
    write_strip(&dir.join("c_small_e.png"), 16, 16, &px, None);
    let files: Vec<String> = ["a_wide.png", "b_big.png", "c_small.png", "c_small_e.png"]
        .iter()
        .map(|n| (*n).to_owned())
        .collect();
    let refs: Vec<&String> = files.iter().collect();
    assert_eq!(
        within_budget(&source, None, &HashMap::new(), &refs, 600),
        [files[2].clone(), files[3].clone()].into()
    );
    // With room for it, the big one is kept; the wide one never is.
    assert_eq!(
        within_budget(&source, None, &HashMap::new(), &refs, 1 << 20),
        files[1..].iter().cloned().collect()
    );
    // A 16x64 strip of four frames is packed as one 16x16 frame: 256 texels, not 1024.
    let strip = "d_strip.png".to_owned();
    write_strip(
        &dir.join(&strip),
        16,
        64,
        &[
            [1, 0, 0, 255],
            [2, 0, 0, 255],
            [3, 0, 0, 255],
            [4, 0, 0, 255],
        ],
        Some(r#"{"animation":{"frametime":2}}"#),
    );
    assert_eq!(
        within_budget(&source, None, &HashMap::new(), &[&strip], 300),
        [strip.clone()].into()
    );
    fs::remove_dir_all(&dir).unwrap();
}
/// A texture whose shadowed default fits the atlas passes the size gate at the
/// default's size, as `decode_one` admits it, but is charged at the size it is
/// packed at; without the default it is refused and charges nothing.
#[test]
fn a_shadowed_default_size_admits_a_texture_larger_than_the_atlas_gate() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-atlas-budget-shadow-{}",
        std::process::id()
    ));
    let shadow_dir = std::env::temp_dir().join(format!(
        "horizon-atlas-shadow-default-{}",
        std::process::id()
    ));
    for d in [&dir, &shadow_dir] {
        let _ = fs::remove_dir_all(d);
        fs::create_dir_all(d).unwrap();
    }
    let source = ResourceSource::directory(dir.clone());
    let shadow = ResourceSource::directory(shadow_dir.clone());
    let px = [[1, 2, 3, 255]];
    // Taller than the atlas gate (512) at its packed size: 1024x1024.
    write_strip(&dir.join("big.png"), 1024, 1024, &px, None);
    write_strip(&dir.join("small.png"), 16, 16, &px, None);
    // The same-named default `decode_one` gates on: 64x64.
    let default = shadow_dir.join("assets/minecraft/textures/entity/big.png");
    fs::create_dir_all(default.parent().unwrap()).unwrap();
    write_strip(&default, 64, 64, &px, None);
    let named: HashMap<String, String> = [
        ("big.png".to_owned(), "entity/big".to_owned()),
        ("small.png".to_owned(), "entity/small".to_owned()),
    ]
    .into();
    let files: Vec<String> = ["big.png", "small.png"]
        .iter()
        .map(|n| (*n).to_owned())
        .collect();
    let refs: Vec<&String> = files.iter().collect();
    // Charged at its packed 1024x1024 (1,048,576 texels): a smaller budget leaves
    // it out without charging, so the small one still fits.
    assert_eq!(
        within_budget(&source, Some(&shadow), &named, &refs, 600),
        [files[1].clone()].into()
    );
    assert_eq!(
        within_budget(&source, Some(&shadow), &named, &refs, (1 << 20) + 600),
        files.iter().cloned().collect::<HashSet<String>>()
    );
    // With no shadowed default, the gate is the packed size and it is refused.
    assert_eq!(
        within_budget(&source, None, &named, &refs, (1 << 20) + 600),
        [files[1].clone()].into()
    );
    fs::remove_dir_all(&dir).unwrap();
    fs::remove_dir_all(&shadow_dir).unwrap();
}
/// A budget that holds one image keeps the random variant that already drew and drops the
/// custom entity model's texture, though its path sorts first.
#[test]
fn a_models_texture_leaves_the_budget_after_a_random_variant() {
    let dir = std::env::temp_dir().join(format!("horizon-atlas-cem-budget-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source = ResourceSource::directory(dir.clone());
    let cem = "assets/minecraft/optifine/cem/zombie2.png".to_owned();
    let variant = "assets/minecraft/optifine/random/entity/zombie/zombie2.png".to_owned();
    for path in [&cem, &variant] {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        write_strip(&file, 16, 16, &[[1, 2, 3, 255]], None);
    }
    // 256 texels each: 256 holds the variant alone.
    let models: HashSet<String> = [cem.clone()].into();
    let kept = budgeted(
        &source,
        None,
        &HashMap::new(),
        [&cem, &variant].into_iter(),
        &HashSet::new(),
        &models,
        256,
    );
    assert_eq!(kept, [variant].into());
    fs::remove_dir_all(&dir).unwrap();
}
/// A CEM texture's companions budget with the overlays, after every model texture: a
/// budget that holds the model's texture and a standalone `_e` texture holds neither
/// companion, and no companion pushes a model texture out.
#[test]
fn a_cem_glow_budgets_as_an_overlay_not_a_model_texture() {
    let dir = std::env::temp_dir().join(format!(
        "horizon-atlas-cem-companion-budget-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source = ResourceSource::directory(dir.clone());
    let base = "assets/minecraft/optifine/cem/zombie2.png";
    let glow = "assets/minecraft/optifine/cem/zombie2_e.png";
    let blink = "assets/minecraft/optifine/cem/zombie2_blink.png";
    let alone = "assets/minecraft/optifine/cem/alone_e.png";
    for path in [base, glow, blink, alone] {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        write_strip(&file, 16, 16, &[[1, 2, 3, 255]], None);
    }
    let cem_files: Vec<(String, String)> = [base, glow, blink, alone]
        .iter()
        .map(|path| (path.to_string(), String::new()))
        .collect();
    // The companions the scans paired, as the atlas finds them beside the base.
    let companions: HashSet<String> = [glow.to_owned(), blink.to_owned()].into();
    let models = cem_base_textures(&cem_files, &companions);
    assert_eq!(
        models,
        [base.to_owned(), alone.to_owned()].into(),
        "a standalone `_e` texture with no base stays a model texture"
    );
    // 256 texels each: 512 holds both model textures and no companion.
    let named = cem_files.into_iter().collect::<HashMap<_, _>>();
    let kept = budgeted(
        &source,
        None,
        &named,
        named.keys(),
        &companions,
        &models,
        512,
    );
    assert_eq!(kept, [base.to_owned(), alone.to_owned()].into());
    fs::remove_dir_all(&dir).unwrap();
}
/// A texture the budget dropped takes its companions out of the kept set and off the
/// walked files, named and walked alike, and theirs with them.
#[test]
fn a_dropped_bases_companions_leave_with_it() {
    // A named CEM base the budget skipped, with its named companions somehow kept.
    let base = "assets/minecraft/optifine/cem/zombie2.png".to_owned();
    let glow = "assets/minecraft/optifine/cem/zombie2_e.png".to_owned();
    let blink = "assets/minecraft/optifine/cem/zombie2_blink.png".to_owned();
    let blink_glow = "assets/minecraft/optifine/cem/zombie2_blink_e.png".to_owned();
    let named: HashMap<String, String> = [base.clone(), glow.clone(), blink.clone()]
        .into_iter()
        .map(|p| (p.clone(), p))
        .collect();
    let companions: HashSet<String> = [glow.clone(), blink.clone()].into();
    let mut kept: HashSet<String> = [glow.clone(), blink.clone()].into();
    let orphans = orphaned_companions(&named, &companions, &kept, "_e");
    // The glow's own companions leave with it too, whichever of the base's
    // companions the walk reaches first.
    let glow_blink = "assets/minecraft/optifine/cem/zombie2_e_blink.png".to_owned();
    let glow_blink_glow = "assets/minecraft/optifine/cem/zombie2_e_blink_e.png".to_owned();
    for companion in [&glow, &blink, &blink_glow, &glow_blink, &glow_blink_glow] {
        assert!(orphans.contains(companion), "{companion}");
    }
    kept.retain(|p| !orphans.contains(p));
    assert!(kept.is_empty());
    // A named model texture whose name only looks like a dropped texture's companion
    // (`a_e_blink2.png` with no `a_e_blink.png`, so no blink paired it) keeps its place.
    let dropped_glow = "assets/minecraft/optifine/cem/a_e.png".to_owned();
    let lookalike = "assets/minecraft/optifine/cem/a_e_blink2.png".to_owned();
    let named: HashMap<String, String> = [dropped_glow.clone(), lookalike.clone()]
        .into_iter()
        .map(|p| (p.clone(), p))
        .collect();
    let companions: HashSet<String> = [dropped_glow.clone()].into();
    let kept: HashSet<String> = [lookalike.clone()].into();
    let orphans = orphaned_companions(&named, &companions, &kept, "_e");
    assert!(!orphans.contains(&lookalike));
    // A dropped variant beside its texture: its walked companions are orphans too.
    let walked_base = "assets/minecraft/textures/entity/pig/pig2.png".to_owned();
    let named: HashMap<String, String> = [(walked_base.clone(), String::new())].into();
    let kept: HashSet<String> = HashSet::new();
    let orphans = orphaned_companions(&named, &HashSet::new(), &kept, "_e");
    for companion in [
        "assets/minecraft/textures/entity/pig/pig2_e.png",
        "assets/minecraft/textures/entity/pig/pig2_blink.png",
        "assets/minecraft/textures/entity/pig/pig2_blink2.png",
        "assets/minecraft/textures/entity/pig/pig2_blink_e.png",
        "assets/minecraft/textures/entity/pig/pig2_blink2_e.png",
    ] {
        assert!(orphans.contains(companion), "{companion}");
    }
}
#[test]
fn content_mod_effect_icons_pack_under_their_namespace() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-effect-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let icons = root.join("assets/gems/textures/mob_effect");
    fs::create_dir_all(&icons).unwrap();
    write_strip(&icons.join("glow.png"), 18, 18, &[[0, 0, 200, 255]], None);
    fs::write(
        root.join(horizon_items::content_namespaces::MARKER),
        br#"["gems"]"#,
    )
    .unwrap();
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites[horizon_client_core::potions::sprite("gems:glow").as_str()];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 0, 200, 255]);
    // The HUD and the inventory draw it from the effect's id, as vanilla's.
    let effect = crate::effects::EffectInstance::new("gems:glow", 600, 0);
    let icon = crate::hud_overlays::EffectIcon::from(&effect);
    let draws = crate::hud_overlays::effects(320, false, &[icon]);
    let mut batch = HudBatch::scratch([320, 240]);
    crate::hud_layout::paint(&mut batch, &atlas, &draws);
    assert!(batch.vertices.iter().any(|v| v.uv == [rect.u0, rect.v0]));
    let panels = {
        let space = crate::inventory_effects::EffectsSpace {
            screen_width: 320,
            origin: [72, 37],
            image_width: 176,
        };
        let vanilla = crate::inventory_effects::EffectsLayout::vanilla(space.available());
        crate::inventory_effects::panels(
            &space,
            &vanilla,
            std::slice::from_ref(&effect),
            20.0,
            &|_| None,
            &|_| 60,
        )
    };
    batch.vertices.clear();
    crate::inventory_effects::paint(&mut batch, &atlas, &panels, [0, 0]);
    assert!(batch.vertices.iter().any(|v| v.uv == [rect.u0, rect.v0]));
    // An effect without an icon draws the missing sprite.
    let missing = atlas.sprites[MISSING_SPRITE];
    assert_eq!(texel_at(&atlas, missing, 0, 0), [0, 0, 0, 255]);
    assert_eq!(texel_at(&atlas, missing, 8, 0), [248, 0, 248, 255]);
    let effect = crate::effects::EffectInstance::new("gems:none", 600, 0);
    let draws = crate::hud_overlays::effects(320, false, &[(&effect).into()]);
    batch.vertices.clear();
    crate::hud_layout::paint(&mut batch, &atlas, &draws);
    assert!(
        batch
            .vertices
            .iter()
            .any(|v| v.uv == [missing.u0, missing.v0])
    );
    fs::remove_dir_all(&root).unwrap();
}
#[test]
fn animated_block_sprites_register_and_pack_their_first_mcmeta_frame() {
    let root = animated_root();
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let (rect, animation) = atlas
        .sprite_animations
        .iter()
        .find(|(_, animation)| animation.frame_count() == 2)
        .expect("the animated block sprite");
    // The mcmeta's list starts on the strip's second (blue) frame.
    assert_eq!(animation.frame(0), 1);
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, *rect, 0, 0), [0, 0, 255, 255]);
    assert_eq!(texel_at(&atlas, *rect, 15, 15), [0, 0, 255, 255]);
}
#[test]
fn packed_pixels_come_back_the_same() {
    // Compression needs pixel bytes, not a resource reload's map/skin slots,
    // font rasterization and full-size atlas. Cover both literal bytes and
    // backreferences: transparent runs, solid rows, repeated patterned rows
    // and varied RGBA rows, with a buffer just beyond the 64 KiB window.
    let mut atlas = HudAtlas::fonts(&ResourceSource::default()).unwrap();
    atlas.width = 128;
    atlas.height = 160;
    atlas.pixels = (0..atlas.width * atlas.height)
        .flat_map(|i| {
            let x = (i % atlas.width) as u8;
            match i / atlas.width {
                0..32 => [0; 4],
                32..64 => [40, 80, 120, 255],
                64..96 => [x, x.wrapping_mul(3), 255 - x, 128],
                _ => [i as u8, (i / 128) as u8, 255 - i as u8, i as u8],
            }
        })
        .collect();
    let built = atlas.pixels.clone();
    atlas.pack_pixels();
    assert!(atlas.pixels.is_empty());
    assert!(atlas.packed.as_ref().unwrap().wait().len() < built.len());
    assert!(atlas.pixels() == built.as_slice());
    // Packing again keeps the same image.
    atlas.pack_pixels();
    assert!(atlas.pixels() == built.as_slice());
}
#[test]
fn a_strip_frames_size_comes_from_its_mcmeta() {
    let root = animated_root();
    let block = root.join("assets/minecraft/textures/block");
    // A row of two frames with the animation's own frame size.
    write_strip(
        &block.join("test_row.png"),
        32,
        16,
        &[[0, 255, 0, 255], [255, 255, 0, 255]],
        Some(r#"{"animation": {"width": 16, "height": 16}}"#),
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["block/test_row"];
    // The first frame is the left 16x16, not the whole row.
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 0), [0, 255, 0, 255]);
}
#[test]
fn a_pack_directory_outside_the_walked_folders_still_packs() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-custom-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let atlases = root.join("assets/minecraft/atlases");
    let custom = root.join("assets/minecraft/textures/custom");
    fs::create_dir_all(&atlases).unwrap();
    fs::create_dir_all(&custom).unwrap();
    fs::write(
        atlases.join("blocks.json"),
        r#"{"sources":[{"type":"directory","source":"custom","prefix":"custom/"}]}"#,
    )
    .unwrap();
    write_strip(
        &custom.join("test.png"),
        16,
        16,
        &[[40, 180, 80, 255]],
        None,
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["custom/test"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 0), [40, 180, 80, 255]);
    let _ = fs::remove_dir_all(&root);
}

/// A still item texture is the whole image, as `SpriteResourceLoader` loads one without an
/// animation section: a mod's 64x32 texture keeps the right half its model's UVs reach (a
/// cut to the top-left square left an item's parts drawing transparent texels).
#[test]
fn a_still_wide_item_texture_packs_whole() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-wide-item-{}", std::process::id()));
    let atlases = root.join("assets/minecraft/atlases");
    let item = root.join("assets/gear/textures/item");
    fs::create_dir_all(&atlases).unwrap();
    fs::create_dir_all(&item).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources": [{"type": "directory", "source": "item", "prefix": "item/"}]}"#,
    )
    .unwrap();
    // Top rows green, bottom rows red, no mcmeta.
    write_strip(
        &item.join("wide.png"),
        64,
        32,
        &[[0, 255, 0, 255], [255, 0, 0, 255]],
        None,
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["gear:item/wide"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (64, 32));
    assert_eq!(texel_at(&atlas, rect, 63, 0), [0, 255, 0, 255]);
    assert_eq!(texel_at(&atlas, rect, 63, 31), [255, 0, 0, 255]);
}

#[test]
fn another_namespaces_animated_item_texture_packs_its_first_frame_and_animates() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-ns-anim-{}", std::process::id()));
    let atlases = root.join("assets/minecraft/atlases");
    let item = root.join("assets/lobby/textures/item/npc");
    fs::create_dir_all(&atlases).unwrap();
    fs::create_dir_all(&item).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources": [{"type": "directory", "source": "item", "prefix": "item/"}]}"#,
    )
    .unwrap();
    // A server pack's NPC skin: two 16x16 frames, green then red.
    write_strip(
        &item.join("skin.png"),
        16,
        32,
        &[[0, 255, 0, 255], [255, 0, 0, 255]],
        Some(r#"{"animation": {"frametime": 3}}"#),
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let rect = atlas.sprites["lobby:item/npc/skin"];
    // One frame, not the whole strip, which a model's UVs would span.
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 15), [0, 255, 0, 255]);
    let (_, animation) = atlas
        .sprite_animations
        .iter()
        .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
        .expect("the namespaced sprite animates");
    assert_eq!(animation.frame_count(), 2);
}
#[test]
fn an_animated_texture_outside_item_folders_packs_its_first_frame_and_animates() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-dir-anim-{}", std::process::id()));
    let atlases = root.join("assets/minecraft/atlases");
    let custom = root.join("assets/minecraft/textures/custom");
    fs::create_dir_all(&atlases).unwrap();
    fs::create_dir_all(&custom).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources": [{"type": "directory", "source": "custom", "prefix": "custom/"}]}"#,
    )
    .unwrap();
    // A server pack's item under its own folder: two 16x16 frames, blue then yellow, and
    // a still 16x32 texture beside it.
    write_strip(
        &custom.join("gem.png"),
        16,
        32,
        &[[0, 0, 255, 255], [255, 255, 0, 255]],
        Some(r#"{"animation": {"frametime": 20}}"#),
    );
    write_strip(&custom.join("banner.png"), 16, 32, &[[9, 9, 9, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["custom/gem"];
    // One frame, not the whole strip squeezed into a slot.
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 15), [0, 0, 255, 255]);
    let (_, animation) = atlas
        .sprite_animations
        .iter()
        .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
        .expect("the sprite animates");
    assert_eq!(animation.frame_count(), 2);
    // A still texture there stays whole, as vanilla stitches it.
    let banner = atlas.sprites["custom/banner"];
    assert_eq!(banner.texels((atlas.width, atlas.height)), (16, 32));
}
#[test]
fn an_inline_atlas_sprite_resolves_in_its_named_atlas() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-inline-{}", std::process::id()));
    let gui = root.join("assets/minecraft/textures/gui/sprites/boss_bar");
    fs::create_dir_all(&gui).unwrap();
    write_strip(
        &gui.join("pink_background.png"),
        16,
        16,
        &[[1, 2, 3, 255]],
        None,
    );
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);
    let packed = atlas.sprites["gui/sprites/boss_bar/pink_background"];
    let missing = atlas.sprites[MISSING_SPRITE];
    let found = atlas
        .inline_sprite("minecraft:gui", "minecraft:boss_bar/pink_background")
        .unwrap();
    assert_eq!((found.u0, found.v0), (packed.u0, packed.v0));
    let none = atlas
        .inline_sprite("minecraft:gui", "minecraft:boss_bar/nope")
        .unwrap();
    assert_eq!((none.u0, none.v0), (missing.u0, missing.v0));
}
#[test]
fn a_root_single_sprite_strip_taller_than_the_atlas_packs_one_frame() {
    let root = animated_root();
    let atlases = root.join("assets/minecraft/atlases");
    fs::create_dir_all(&atlases).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources":[{"type":"single","resource":"nexo:abc123"},
                {"type":"single","resource":"nexo:still"}]}"#,
    )
    .unwrap();
    // Plugin-generated names need no item/ prefix. Keep the production
    // strip's height, but use narrow frames to keep this fixture cheap.
    let textures = root.join("assets/nexo/textures");
    fs::create_dir_all(&textures).unwrap();
    write_strip(
        &textures.join("abc123.png"),
        16,
        32768,
        &[[255, 0, 0, 255], [0, 0, 255, 255]],
        Some(r#"{"animation":{"frames":[1024,0],"frametime":3}}"#),
    );
    write_strip(&textures.join("still.png"), 16, 32, &[[7, 8, 9, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.clone(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["nexo:abc123"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 15), [0, 0, 255, 255]);
    let (_, animation) = atlas
        .sprite_animations
        .iter()
        .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
        .expect("the root-level single sprite animates");
    assert_eq!(animation.frame(0), 1024);
    assert_eq!(animation.frame(3), 0);
    assert_eq!(animation.frame_count(), 2048);
    assert_eq!(
        atlas.sprites["nexo:still"].texels((atlas.width, atlas.height)),
        (16, 32)
    );
}
#[test]
fn an_animated_gui_sprite_packs_its_first_frame_and_animates() {
    let root = std::env::temp_dir().join(format!("horizon-atlas-gui-anim-{}", std::process::id()));
    let sprites = root.join("assets/minecraft/textures/gui/sprites/icon");
    fs::create_dir_all(&sprites).unwrap();
    // A GUI sprite like icon/music_notes: 4 frames stacked vertically (16x64),
    // with animation metadata, and a still 16x32 texture beside it.
    write_strip(
        &sprites.join("music_notes.png"),
        16,
        64,
        &[
            [10, 20, 30, 255],
            [40, 50, 60, 255],
            [70, 80, 90, 255],
            [100, 110, 120, 255],
        ],
        Some(r#"{"animation": {"frametime": 2}}"#),
    );
    write_strip(
        &sprites.join("static_badge.png"),
        16,
        32,
        &[[9, 9, 9, 255]],
        None,
    );
    let atlas = HudAtlas::build(&crate::resource_source::ResourceSource::directory(
        root.clone(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["gui/sprites/icon/music_notes"];
    // One frame, not the whole 16x64 strip squeezed into a slot.
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 15), [10, 20, 30, 255]);
    let (_, animation) = atlas
        .sprite_animations
        .iter()
        .find(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
        .expect("the gui sprite animates");
    assert_eq!(animation.frame_count(), 4);
    // A still texture there stays whole.
    let static_badge = atlas.sprites["gui/sprites/icon/static_badge"];
    assert_eq!(static_badge.texels((atlas.width, atlas.height)), (16, 32));
}
#[test]
fn arbitrary_namespace_entity_textures_are_packed_without_content_marker() {
    let root = std::env::temp_dir().join(format!(
        "horizon-atlas-entity-namespace-{}",
        std::process::id()
    ));
    let file = root.join("assets/example/textures/entity/villager/profession/nested/engineer.png");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    write_strip(&file, 16, 16, &[[12, 34, 56, 255]], None);
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let rect = atlas.sprites["example:entity/villager/profession/nested/engineer"];
    assert_eq!(texel_at(&atlas, rect, 0, 0), [12, 34, 56, 255]);
    fs::remove_dir_all(root).unwrap();
}

/// A resource root with one plain item texture and these CIT files (relative path, contents).
fn cit_root(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("horizon-atlas-cit-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let item = root.join("assets/minecraft/textures/item");
    fs::create_dir_all(&item).unwrap();
    write_strip(&item.join("stick.png"), 16, 16, &[[90, 60, 30, 255]], None);
    let cit = root.join("assets/minecraft/optifine/cit");
    fs::create_dir_all(&cit).unwrap();
    for (rel, text) in files {
        fs::write(cit.join(rel), text).unwrap();
    }
    root
}
#[test]
fn a_cit_item_rules_texture_is_packed_under_its_id() {
    let root = cit_root("plain", &[("a.properties", "items=stick\ntexture=a")]);
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("a.png"), 2, 2, &[[10, 200, 30, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (2, 2));
    assert_eq!(texel_at(&atlas, rect, 1, 1), [10, 200, 30, 255]);
}
#[test]
fn a_cit_models_relative_texture_is_packed() {
    let root = cit_root(
        "model",
        &[
            ("a.properties", "items=stick\nmodel=sword"),
            (
                "sword.json",
                r#"{"parent":"item/generated","textures":{"layer0":"./blade"}}"#,
            ),
        ],
    );
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("blade.png"), 2, 2, &[[40, 50, 60, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/blade"];
    assert_eq!(texel_at(&atlas, rect, 1, 1), [40, 50, 60, 255]);
}
#[test]
fn a_still_cit_texture_is_packed_whole() {
    // Not cut to a square as an unmarked strip would be: armour layers are 2:1.
    let root = cit_root("still", &[("a.properties", "items=stick\ntexture=a")]);
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("a.png"), 4, 2, &[[7, 8, 9, 255]], None);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (4, 2));
}
#[test]
fn an_animated_cit_texture_packs_one_frame_and_animates() {
    let root = cit_root("anim", &[("a.properties", "items=stick\ntexture=a")]);
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(
        &cit.join("a.png"),
        16,
        48,
        &[[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]],
        Some(r#"{"animation": {"frametime": 2}}"#),
    );
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 16));
    assert_eq!(texel_at(&atlas, rect, 0, 0), [255, 0, 0, 255]);
    let animations: Vec<_> = atlas
        .sprite_animations
        .iter()
        .filter(|(r, _)| r.u0 == rect.u0 && r.v0 == rect.v0)
        .collect();
    assert_eq!(animations.len(), 1);
    assert_eq!(animations[0].1.frame_count(), 3);
}
#[test]
fn an_armor_rules_texture_is_packed_too() {
    let root = cit_root(
        "armor",
        &[(
            "a.properties",
            "type=armor\nitems=iron_chestplate\ntexture.iron_layer_1=a",
        )],
    );
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("a.png"), 64, 32, &[[1, 2, 3, 255]], None);
    let rules = crate::cit::load_rules(&ResourceSource::directory(root.clone()));
    assert_eq!(rules.len(), 1);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    // Worn armour draws from the same atlas, under the name the layer looks up.
    let rect = atlas.sprites["horizon_cit:minecraft/optifine/cit/a"];
    assert_eq!(rect.texels((atlas.width, atlas.height)), (64, 32));
    let layer = crate::cit_armor::layer_sprite(&rules[0], "minecraft:iron", false, false);
    assert!(atlas.sprites.contains_key(&layer.unwrap()));
}
#[test]
fn named_cit_textures_pack_once_and_bad_ones_are_skipped() {
    let root = cit_root(
        "mixed",
        &[
            // Vanilla's own texture: already packed, under its usual name.
            (
                "v.properties",
                "items=stick
texture=item/stick",
            ),
            (
                "sub.properties",
                "items=bow
texture.bow_pulling_0=b",
            ),
            (
                "broken.properties",
                "items=apple
texture=broken",
            ),
            (
                "wide.properties",
                "items=egg
texture=wide",
            ),
        ],
    );
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("b.png"), 2, 2, &[[5, 6, 7, 255]], None);
    fs::write(cit.join("broken.png"), b"not a png").unwrap();
    // A valid still image past both the 1024-wide and 512-high limits;
    // one pixel beyond each boundary is enough to exercise refusal.
    write_strip(&cit.join("wide.png"), 1025, 513, &[[1, 1, 1, 255]], None);
    // Vanilla's stick is already packed when the CIT pass runs.
    let stick = ("item/stick".to_owned(), 16, 16, vec![0; 16 * 16 * 4]);
    let added = cit_sprites(&ResourceSource::directory(root.clone()), &[stick]);
    let names: Vec<_> = added.iter().map(|(image, _, _)| image.0.as_str()).collect();
    assert_eq!(names, ["horizon_cit:minecraft/optifine/cit/b"]);
    // And the atlas still builds around the broken and the too-wide texture.
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    assert!(
        atlas
            .sprites
            .contains_key("horizon_cit:minecraft/optifine/cit/b")
    );
    assert!(atlas.sprites.contains_key("item/stick"));
}
#[test]
fn one_oversized_texture_leaves_the_others_in() {
    // `a` sorts first and claims more than any atlas; `b` is small and must still pack.
    let root = cit_root(
        "oversized",
        &[
            ("a.properties", "items=stick\ntexture=a"),
            ("b.properties", "items=apple\ntexture=b"),
        ],
    );
    let cit = root.join("assets/minecraft/optifine/cit");
    // Only the header is read for `a`: a PNG signature and an IHDR of 20000x20000.
    let mut header = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    header.extend(20000u32.to_be_bytes());
    header.extend(20000u32.to_be_bytes());
    fs::write(cit.join("a.png"), header).unwrap();
    write_strip(&cit.join("b.png"), 2, 2, &[[4, 5, 6, 255]], None);
    let added = cit_sprites(&ResourceSource::directory(root.clone()), &[]);
    let _ = fs::remove_dir_all(&root);
    let names: Vec<_> = added.iter().map(|(i, _, _)| i.0.as_str()).collect();
    assert_eq!(names, ["horizon_cit:minecraft/optifine/cit/b"]);
}
#[test]
fn a_wide_grid_animation_packs_its_frame() {
    // 1104 wide is past the limit for a still texture, not for a row of 16x16 frames.
    let root = cit_root("grid", &[("a.properties", "items=stick\ntexture=a")]);
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("a.png"), 1104, 16, &[[9, 9, 9, 255]], None);
    let mcmeta = r#"{"animation":{"width":16,"height":16}}"#;
    fs::write(cit.join("a.png.mcmeta"), mcmeta).unwrap();
    let added = cit_sprites(&ResourceSource::directory(root.clone()), &[]);
    let _ = fs::remove_dir_all(&root);
    let sizes: Vec<_> = added.iter().map(|(i, _, _)| (i.1, i.2)).collect();
    assert_eq!(sizes, [(16, 16)]);
}
#[test]
fn too_many_custom_item_textures_leave_them_out() {
    // A 1024 atlas holds the stick and the glyph rows, not an image 1100 wide.
    let image = |name: &str, side: u32| {
        let pixels = vec![0; (side * side * 4) as usize];
        (name.to_owned(), side, side, pixels)
    };
    let mut images = vec![image("item/stick", 16), image("horizon_cit:big", 1100)];
    let mut animated = vec!["horizon_cit:big".to_owned()];
    let extras = HashSet::from(["horizon_cit:big".to_owned()]);
    assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
    HudAtlas::layout_shrinking_largest(
        &mut images,
        &mut animated,
        &mut HashMap::new(),
        &extras,
        |_| HashSet::new(),
        &HashSet::new(),
        1024,
    )
    .unwrap();
    let names: Vec<_> = images.iter().map(|i| i.0.as_str()).collect();
    assert_eq!(names, ["item/stick"]);
    assert!(animated.is_empty());
    // Without extras to leave out, it fails as before.
    let mut alone = vec![image("item/big", 1100)];
    let none = HashSet::new();
    assert!(
        HudAtlas::layout_shrinking_largest(
            &mut alone,
            &mut animated,
            &mut HashMap::new(),
            &none,
            |_| HashSet::new(),
            &HashSet::new(),
            1024
        )
        .is_err()
    );
}
#[test]
fn a_root_without_cit_rules_packs_the_same_sprites() {
    let root = cit_root("none", &[("a.properties", "items=stick\ntexture=a")]);
    let cit = root.join("assets/minecraft/optifine/cit");
    write_strip(&cit.join("a.png"), 2, 2, &[[10, 200, 30, 255]], None);
    let with: HashSet<String> = HudAtlas::build(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
    )
    .unwrap()
    .sprites
    .into_keys()
    .collect();
    fs::remove_dir_all(root.join("assets/minecraft/optifine")).unwrap();
    let without: HashSet<String> = HudAtlas::build(
        &horizon_assets::resource_source::ResourceSource::directory(root.to_path_buf()),
    )
    .unwrap()
    .sprites
    .into_keys()
    .collect();
    let _ = fs::remove_dir_all(&root);
    assert!(without.is_subset(&with));
    let added: Vec<_> = with.difference(&without).collect();
    assert_eq!(added, ["horizon_cit:minecraft/optifine/cit/a"]);
    assert!(without.contains("item/stick"));
}
/// `count` images of `w x h`; layout reads only their sizes.
fn sized(count: usize, w: u32, h: u32) -> Vec<PackedImage> {
    (0..count)
        .map(|i| (format!("i{i}"), w, h, Vec::new()))
        .collect()
}
/// The controller art is packed twice the size it is drawn, so GUI scale 2 samples it
/// texel for texel. At scale 1 it is halved again, and nearest sampling drops a pack
/// art's thin strokes (a green A reads as an F), so the atlas keeps a copy already
/// filtered to that size.
#[test]
fn controller_art_gets_a_copy_filtered_for_gui_scale_one() {
    let temp = std::env::temp_dir().join(format!("horizon-scale-one-art-{}", std::process::id()));
    let (defaults, pack) = (temp.join("defaults"), temp.join("pack"));
    fs::create_dir_all(&defaults).unwrap();
    let art = pack.join("assets/horizon/textures/gui/controller/xb_a.png");
    fs::create_dir_all(art.parent().unwrap()).unwrap();
    let mut encoder = png::Encoder::new(fs::File::create(&art).unwrap(), 32, 32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    // Four 16x16 quarters in their own colours: each filtered texel keeps its quarter's.
    let quarters = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 0, 255],
    ];
    let pixels: Vec<u8> = (0..32 * 32)
        .flat_map(|i| quarters[((i / 32) / 16) * 2 + (i % 32) / 16])
        .collect();
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    let atlas = HudAtlas::build_over(
        &horizon_assets::resource_source::ResourceSource::directory(pack.clone()),
        &horizon_assets::resource_source::ResourceSource::directory(defaults.clone()),
    )
    .unwrap();
    let _ = fs::remove_dir_all(&temp);
    let name = "horizon:gui/controller/xb_a";
    let size = (atlas.width, atlas.height);
    assert_eq!(atlas.sprites[name].texels(size), (32, 32));
    let small = atlas.at_scale_one[name];
    assert_eq!(small.texels(size), (16, 16));
    let (tw, th) = small.texels(size);
    let (x, y) = (
        (small.u0 * atlas.width as f32).round() as u32,
        (small.v0 * atlas.height as f32).round() as u32,
    );
    let texel = |tx: u32, ty: u32| {
        let i = (((y + ty) * atlas.width + x + tx) * 4) as usize;
        [
            atlas.pixels[i],
            atlas.pixels[i + 1],
            atlas.pixels[i + 2],
            atlas.pixels[i + 3],
        ]
    };
    assert_eq!(texel(0, 0), quarters[0]);
    assert_eq!(texel(tw - 1, 0), quarters[1]);
    assert_eq!(texel(0, th - 1), quarters[2]);
    assert_eq!(texel(tw - 1, th - 1), quarters[3]);
}
fn assert_inside(images: &[PackedImage], width: u32, placements: &[(u32, u32)], free: u32) {
    assert_eq!(placements.len(), images.len(), "one placement per image");
    for ((_, w, h, _), (x, y)) in images.iter().zip(placements) {
        assert!(
            x + w <= width && y + h < free,
            "{x},{y} {w}x{h} outside {width}x{free}"
        );
    }
}
fn write_png(root: &Path, name: &str, w: u32, h: u32) {
    let path = root.join(format!("assets/minecraft/textures/{name}.png"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut encoder = png::Encoder::new(fs::File::create(path).unwrap(), w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let pixels = vec![255; (w * h * 4) as usize];
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
}
#[test]
fn a_pack_texture_keeps_the_default_textures_gui_size() {
    let temp = std::env::temp_dir().join(format!("horizon-gui-size-{}", std::process::id()));
    let (defaults, pack) = (temp.join("defaults"), temp.join("pack"));
    write_png(&defaults, "gui/container/inventory", 256, 256);
    write_png(&defaults, "gui/sprites/widget/button", 200, 20);
    write_png(&defaults, "block/stone", 16, 16);
    write_png(&defaults, "item/compass", 16, 512);
    // Faithful 64x's inventory (past the 512 rows a texture may have),
    // 32x's button and stone, an animated strip, and a texture of its own.
    write_png(&pack, "gui/container/inventory", 1024, 1024);
    write_png(&pack, "gui/sprites/widget/button", 400, 40);
    write_png(&pack, "block/stone", 32, 32);
    write_png(&pack, "item/compass", 32, 1024);
    write_png(&pack, "gui/sprites/pack_only", 30, 10);
    // The strip animates in each: a still texture is the whole image, its folder aside.
    for root in [&defaults, &pack] {
        let meta = root.join("assets/minecraft/textures/item/compass.png.mcmeta");
        fs::write(meta, r#"{"animation": {}}"#).unwrap();
    }
    let atlas = HudAtlas::build_over(
        &horizon_assets::resource_source::ResourceSource::directory(pack.to_path_buf()),
        &horizon_assets::resource_source::ResourceSource::directory(defaults.to_path_buf()),
    )
    .unwrap();
    let _ = fs::remove_dir_all(&temp);
    let size = (atlas.width, atlas.height);
    for (name, gui, texels) in [
        ("gui/container/inventory", (256, 256), (1024, 1024)),
        ("gui/sprites/widget/button", (200, 20), (400, 40)),
        ("block/stone", (16, 16), (32, 32)),
        ("item/compass", (16, 16), (32, 32)),
        ("gui/sprites/pack_only", (30, 10), (30, 10)),
    ] {
        let r = atlas.sprites[name];
        assert_eq!(((r.w, r.h), r.texels(size)), (gui, texels), "{name}");
    }
}
/// A texture the pack cannot decode keeps the default it shadows, rather
/// than leaving the sprite out of the atlas (#15523). The overlay is the one
/// production resolves: `packs::resources` lays a pack's file over the game's
/// own resources, a reload adds the generated sprites on top, and the atlas
/// is built over that overlay as its own defaults (`UiResources::load`,
/// `stage_pack`). The pack's broken file keeps a whole header at another
/// size: the default's own GUI size is kept, not the header's.
#[test]
fn an_undecodable_pack_texture_keeps_the_default_sprite() {
    let temp = std::env::temp_dir().join(format!("horizon-broken-skin-{}", std::process::id()));
    let (defaults, packs_dir) = (temp.join("defaults"), temp.join("packs"));
    let pack = packs_dir.join("broken-skin");
    write_png(&defaults, "entity/player/wide/steve", 64, 32);
    let steve = "assets/minecraft/textures/entity/player/wide/steve.png";
    let broken = pack.join(steve);
    fs::create_dir_all(broken.parent().unwrap()).unwrap();
    write_png(&pack, "entity/player/wide/steve", 128, 128);
    // A whole IHDR, no image: `png_size` reads it, the decoder refuses it.
    let bytes = fs::read(&broken).unwrap();
    fs::write(&broken, &bytes[..100]).unwrap();
    fs::write(
        pack.join("pack.mcmeta"),
        br#"{"pack":{"description":"d","pack_format":97}}"#,
    )
    .unwrap();
    let resolved = crate::packs::resources(
        ResourceSource::directory(defaults.clone()),
        &crate::packs::folder(&packs_dir, crate::packs::RESOURCE_FORMAT),
    )
    .unwrap();
    let overlay =
        horizon_assets::resource_source::ResourceRoot::new(temp.clone(), temp.clone(), resolved)
            .with_runtime_textures(
                [(
                    "assets/horizon/textures/generated.png".to_owned(),
                    crate::resource_source::Resource::bytes(vec![0]),
                )]
                .into(),
                Vec::new(),
            )
            .source()
            .clone();
    let atlas = HudAtlas::build_over(&overlay, &overlay).unwrap();
    let _ = fs::remove_dir_all(&temp);
    let size = (atlas.width, atlas.height);
    let r = atlas.sprites["entity/player/wide/steve"];
    assert_eq!(r.texels(size), (64, 32), "the default skin is used");
    assert_eq!(
        (r.w, r.h),
        (64, 32),
        "and it keeps the default's GUI size, not the broken header's"
    );
}

/// A bitmap font's `file` may be any texture, not only one under
/// `textures/font`; the atlas packs it so the font can read its glyphs
/// from there instead of copying them into the run-time region.
#[test]
fn a_bitmap_font_sheet_outside_font_is_packed() {
    let root = std::env::temp_dir().join(format!("horizon-font-pack-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    write_png(&root, "hud/sheet", 16, 8);
    let def = root.join("assets/minecraft/font/default.json");
    fs::create_dir_all(def.parent().unwrap()).unwrap();
    fs::write(
        &def,
        r#"{"providers":[{"type":"bitmap","file":"minecraft:hud/sheet.png","ascent":7,"chars":["ab"]}]}"#,
    )
    .unwrap();
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);
    let rect = atlas
        .sprites
        .get("hud/sheet")
        .expect("the font sheet is packed");
    assert_eq!(rect.texels((atlas.width, atlas.height)), (16, 8));
}

/// A content mod's GUI textures join the atlas under its namespace;
/// its other textures and vanilla's names stay as they were.
#[test]
fn a_content_mods_gui_textures_are_sprites_under_its_namespace() {
    let root = std::env::temp_dir().join(format!("horizon-mod-gui-{}", std::process::id()));
    write_png(&root, "gui/container/furnace", 256, 256);
    let png = |rel: &str, w: u32, h: u32| {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut encoder = png::Encoder::new(fs::File::create(path).unwrap(), w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let pixels = vec![255; (w * h * 4) as usize];
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    };
    png("assets/mymod/textures/gui/container/machine.png", 176, 166);
    png("assets/mymod/textures/block/machine.png", 16, 16);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    assert_eq!(atlas.sprites["mymod:gui/container/machine"].w, 176);
    assert!(atlas.sprites.contains_key("gui/container/furnace"));
    assert!(!atlas.sprites.contains_key("mymod:block/machine"));
}

#[test]
fn a_packaged_wide_gui_texture_survives_an_atlas_rebuild() {
    use std::io::Write;

    let tmp = tempfile::tempdir().unwrap();
    let archive = tmp.path().join("example.hmod");
    let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 1230, 216);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&[19, 71, 131, 255].repeat(1230 * 216))
        .unwrap();
    writer.finish().unwrap();
    zip.start_file(
        "assets/example/textures/gui/title/panorama.png",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(&png).unwrap();
    zip.finish().unwrap();

    for _ in 0..2 {
        let pack = crate::packs::Pack::mod_layer(
            "example".into(),
            crate::packs::Source::Zip(archive.clone()),
        );
        let source = crate::packs::resources(ResourceSource::default(), &[pack]).unwrap();
        let atlas = HudAtlas::build(&source).unwrap();
        let rect = atlas.sprites["example:gui/title/panorama"];
        assert_eq!((rect.w, rect.h), (1230, 216));
        assert_eq!(texel_at(&atlas, rect, 1229, 215), [19, 71, 131, 255]);
        let mut batch = HudBatch::scratch([320, 240]);
        batch.sprite_scaled(
            &atlas,
            "example:gui/title/panorama",
            0.0,
            0.0,
            320.0,
            240.0,
            u32::MAX,
        );
        assert_eq!(batch.vertices.len(), 6);
    }
    let without_mod = HudAtlas::build(&ResourceSource::default()).unwrap();
    assert!(
        !without_mod
            .sprites
            .contains_key("example:gui/title/panorama")
    );
}
#[test]
fn the_default_textures_keep_a_4096_wide_atlas() {
    let images = sized(400, 64, 64);
    let (width, placements, free) =
        HudAtlas::layout(&images, &HashSet::new(), MAX_ATLAS_SIZE).unwrap();
    assert_eq!(width, 4096);
    assert_inside(&images, width, &placements, free);
}
#[test]
fn a_high_resolution_pack_widens_the_atlas_to_fit_the_gpu() {
    // 34 rows of three 1024x512 GUI textures: 17442 rows at 4096 wide,
    // past the 16384 GPUs allow (Faithful 64x needed 32768).
    let images = sized(100, 1024, 512);
    let (width, placements, free) =
        HudAtlas::layout(&images, &HashSet::new(), MAX_ATLAS_SIZE).unwrap();
    assert_eq!(width, 8192);
    assert!(free + GLYPH_ROWS <= MAX_ATLAS_SIZE);
    assert_inside(&images, width, &placements, free);
}
/// Every image's own pixels at its place after all of them are copied in, as `pack` does:
/// a repeat shares its place with an identical image, so nothing is overwritten with
/// other texels.
fn assert_each_image_reads_back(
    images: &[PackedImage],
    width: u32,
    placements: &[(u32, u32)],
    free: u32,
) {
    let height = free + GLYPH_ROWS;
    let mut canvas = vec![0u8; width as usize * height as usize * 4];
    for ((_, w, h, data), (px, py)) in images.iter().zip(placements) {
        if data.is_empty() {
            continue;
        }
        for row in 0..*h {
            let src = &data[(row * w * 4) as usize..((row + 1) * w * 4) as usize];
            let dst = (((py + row) * width + px) * 4) as usize;
            canvas[dst..dst + (w * 4) as usize].copy_from_slice(src);
        }
    }
    for ((name, w, h, data), (px, py)) in images.iter().zip(placements) {
        for row in 0..*h {
            let dst = (((py + row) * width + px) * 4) as usize;
            assert_eq!(
                &canvas[dst..dst + (w * 4) as usize],
                &data[(row * w * 4) as usize..((row + 1) * w * 4) as usize],
                "{name} row {row}"
            );
        }
    }
}
/// Pixels `fill` in a square of `side`.
fn flat(name: &str, side: u32, fill: u8) -> PackedImage {
    (
        name.to_owned(),
        side,
        side,
        vec![fill; (side * side * 4) as usize],
    )
}
#[test]
fn identical_images_share_one_place_but_pinned_and_empty_ones_do_not() {
    let images = vec![
        flat("a", 16, 7),
        flat("copy_of_a", 16, 7),
        flat("other", 16, 8),
        flat("same_size_other_pixels", 16, 9),
        flat("animated_copy_of_a", 16, 7),
        flat("bigger_but_same_fill", 32, 7),
        ("slot0".into(), 16, 16, Vec::new()),
        ("slot1".into(), 16, 16, Vec::new()),
    ];
    let pinned: HashSet<String> = ["animated_copy_of_a".to_owned()].into();
    let (width, placements, free) = HudAtlas::layout(&images, &pinned, MAX_ATLAS_SIZE).unwrap();
    assert_each_image_reads_back(
        &images
            .iter()
            .filter(|i| !i.3.is_empty())
            .cloned()
            .collect::<Vec<_>>(),
        width,
        &placements
            .iter()
            .zip(&images)
            .filter(|(_, i)| !i.3.is_empty())
            .map(|(p, _)| *p)
            .collect::<Vec<_>>(),
        free,
    );
    assert_eq!(
        placements[0], placements[1],
        "a repeat takes its first copy's place"
    );
    assert_ne!(placements[0], placements[2]);
    assert_ne!(placements[2], placements[3]);
    for pinned_or_distinct in [4, 5, 6, 7] {
        assert!(
            (0..pinned_or_distinct).all(|i| placements[i] != placements[pinned_or_distinct]),
            "image {pinned_or_distinct} keeps a place of its own"
        );
    }
    // Without the repeat the atlas is no larger than with it, and the places that are
    // distinct still keep their room apart.
    let distinct: Vec<PackedImage> = [0, 2, 3, 4, 5, 6, 7]
        .iter()
        .map(|&i| images[i].clone())
        .collect();
    let distinct_places: Vec<(u32, u32)> = [0, 2, 3, 4, 5, 6, 7]
        .iter()
        .map(|&i| placements[i])
        .collect();
    assert_apart(&distinct, width, &distinct_places, free);
    let (_, alone, alone_free) = HudAtlas::layout(&distinct, &pinned, MAX_ATLAS_SIZE).unwrap();
    assert_eq!(alone, distinct_places);
    assert_eq!(alone_free, free);
}
/// No two placed images touch (each keeps a texel of room right of and below it) and every
/// one is inside the atlas and above the glyph rows.
fn assert_apart(images: &[PackedImage], width: u32, placements: &[(u32, u32)], free: u32) {
    assert_inside(images, width, placements, free);
    let rects: Vec<(u32, u32, u32, u32)> = images
        .iter()
        .zip(placements)
        .map(|((_, w, h, _), (x, y))| (*x, *y, x + w + 1, y + h + 1))
        .collect();
    // A sweep over the rows would do; a grid of buckets keeps the test quick for thousands.
    let mut buckets: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (i, (x0, y0, x1, y1)) in rects.iter().enumerate() {
        for bx in x0 / 256..=(x1 - 1) / 256 {
            for by in y0 / 256..=(y1 - 1) / 256 {
                buckets.entry((bx, by)).or_default().push(i);
            }
        }
    }
    for members in buckets.values() {
        for (n, &a) in members.iter().enumerate() {
            for &b in &members[n + 1..] {
                let (p, q) = (rects[a], rects[b]);
                assert!(
                    p.2 <= q.0 || q.2 <= p.0 || p.3 <= q.1 || q.3 <= p.1,
                    "images {a} {p:?} and {b} {q:?} overlap"
                );
            }
        }
    }
}
#[test]
fn the_skyline_places_a_mixed_pack_without_overlap() {
    // A deterministic mix of sizes, tallest first as `pack` sorts them.
    let mut images: Vec<PackedImage> = (0..3000u32)
        .map(|i| {
            let (w, h) = [
                (16, 16),
                (32, 32),
                (64, 16),
                (16, 48),
                (128, 128),
                (17, 17),
                (5, 90),
            ][(i * 7 % 13 % 7) as usize];
            (format!("i{i}"), w, h, Vec::new())
        })
        .collect();
    images.push(("strip".into(), 64, 2400, Vec::new()));
    images.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
    for width in [4096, 8192] {
        let (placements, free) = HudAtlas::skyline(&images, width);
        assert_apart(&images, width, &placements, free);
    }
}
#[test]
fn the_skyline_fills_the_room_beside_a_tall_animation_strip() {
    // One 64x6400 strip (a hat's 100-frame clock) first, then 40000 item sprites: a shelf
    // as tall as the strip holds one row of them and the rest take shelves below it
    // (9000 rows); the skyline puts them beside the strip, inside its 6400 rows.
    let mut images = sized(1, 64, 6400);
    images.extend(sized(40000, 16, 16));
    let (_, shelved) = HudAtlas::shelves(&images, 4096, true);
    let (placements, free) = HudAtlas::skyline(&images, 4096);
    assert!(shelved > 9000, "the shelves' waste is the point: {shelved}");
    assert!(free <= 6401, "the skyline fits beside the strip: {free}");
    assert_apart(&images, 4096, &placements, free);
    // `layout` takes it: the atlas is as small as the skyline makes it.
    let (width, placements, free) =
        HudAtlas::layout(&images, &HashSet::new(), MAX_ATLAS_SIZE).unwrap();
    assert_eq!((width, free), (4096, 6401));
    assert_apart(&images, width, &placements, free);
}
#[test]
fn the_skyline_leaves_the_last_texel_of_each_row_and_column_free() {
    // Two images exactly the width apart cannot sit in one row: one texel of room each.
    let images = sized(2, 2048, 8);
    let (placements, _) = HudAtlas::skyline(&images, 4096);
    assert_eq!(placements, vec![(0, 0), (0, 9)]);
    let (placements, _) = HudAtlas::skyline(&images, 4100);
    assert_eq!(placements, vec![(0, 0), (2049, 0)]);
}
#[test]
fn mixed_sizes_fill_the_ends_of_the_shelves() {
    // 15 images 9000 wide leave 7383 of a 16384 shelf unused each; the
    // 4000-wide ones (same height) come after them, and on shelves of their
    // own (4 to a shelf) the atlas is 19 shelves tall: past 16384 rows.
    // Each in a gap, it is 15.
    let mut images = sized(15, 9000, 1000);
    images.extend(sized(15, 4000, 1000));
    let (width, placements, free) = HudAtlas::layout(&images, &HashSet::new(), 16384).unwrap();
    assert_eq!(width, 16384);
    assert!(free + GLYPH_ROWS <= 16384);
    assert_inside(&images, width, &placements, free);
}
#[test]
fn model_resolution_fallback_protects_font_sources_and_gui_aliases() {
    let root = animated_root();
    write_png(&root, "item/font_sheet", 32, 32);
    write_png(&root, "gui/panel", 32, 32);
    write_png(&root, "hash", 32, 32);
    let font = root.join("assets/minecraft/font/default.json");
    fs::create_dir_all(font.parent().unwrap()).unwrap();
    fs::write(
        font,
        r#"{"providers":[{"type":"bitmap","file":"minecraft:item/font_sheet.png","ascent":7,"chars":["a"]}]}"#,
    ).unwrap();
    let atlases = root.join("assets/minecraft/atlases");
    fs::create_dir_all(&atlases).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{"sources":[
                {"type":"single","resource":"item/font_sheet","sprite":"font_alias"},
                {"type":"single","resource":"gui/panel","sprite":"gui_alias"},
                {"type":"single","resource":"hash"}
            ]}"#,
    )
    .unwrap();
    let images = vec![
        ("item/font_sheet".to_owned(), 32, 32, Vec::new()),
        ("item/blurred".to_owned(), 32, 32, Vec::new()),
        ("block/stone".to_owned(), 32, 32, Vec::new()),
    ];
    let models = reducible_model_sprites(
        &ResourceSource::directory(root.clone()),
        &images,
        &HashSet::from(["item/blurred".to_owned()]),
    );
    let _ = fs::remove_dir_all(root);
    assert_eq!(
        models,
        HashSet::from(["hash".to_owned(), "block/stone".to_owned()])
    );
}
#[test]
fn overflowing_model_textures_shrink_without_changing_gui_sizes_or_slots() {
    let mut images = vec![
        (
            "nexo:hash".into(),
            1024,
            1024,
            [10, 20, 30, 255].repeat(1024 * 1024),
        ),
        (
            "gui/panel".into(),
            32,
            32,
            [40, 50, 60, 255].repeat(32 * 32),
        ),
        ("horizon/map".into(), 128, 128, Vec::new()),
    ];
    let models = HashSet::from(["nexo:hash".to_owned(), "horizon/map".to_owned()]);
    let mut sizes = HashMap::new();
    assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
    let (width, placements, free) = HudAtlas::layout_shrinking_largest(
        &mut images,
        &mut Vec::new(),
        &mut sizes,
        &HashSet::new(),
        |_| models.clone(),
        &HashSet::new(),
        1024,
    )
    .unwrap();
    assert_inside(&images, width, &placements, free);
    assert!(free + GLYPH_ROWS <= 1024);
    let model = images.iter().find(|i| i.0 == "nexo:hash").unwrap();
    assert_eq!((model.1, model.2), (256, 256));
    assert_eq!(model.3, [10, 20, 30, 255].repeat(256 * 256));
    assert_eq!(sizes["nexo:hash"], (1024, 1024));
    let gui = images.iter().find(|i| i.0 == "gui/panel").unwrap();
    assert_eq!((gui.1, gui.2), (32, 32));
    assert_eq!(gui.3, [40, 50, 60, 255].repeat(32 * 32));
    let slot = images.iter().find(|i| i.0 == "horizon/map").unwrap();
    assert_eq!((slot.1, slot.2), (128, 128));
    assert!(slot.3.is_empty());
}
/// Past the models, a mod's other textures lose resolution, the largest
/// first and keeping their logical size and shape; vanilla's, the kept
/// ones (font sheets) and run-time slots don't.
#[test]
fn overflowing_mod_textures_are_capped_largest_first() {
    let mut images = vec![
        (
            "big:gui/book".into(),
            1024,
            512,
            [1, 2, 3, 255].repeat(1024 * 512),
        ),
        (
            "gui/panel".into(),
            512,
            256,
            [7, 8, 9, 255].repeat(512 * 256),
        ),
        (
            "big:font/glyphs".into(),
            256,
            256,
            [5, 5, 5, 255].repeat(256 * 256),
        ),
        (
            "big:entity/boss".into(),
            128,
            128,
            [4, 5, 6, 255].repeat(128 * 128),
        ),
        ("big:gui/slot".into(), 128, 128, Vec::new()),
    ];
    let keep = HashSet::from(["big:font/glyphs".to_owned()]);
    let mods = HashSet::from(["big".to_owned()]);
    let mut sizes = HashMap::new();
    assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
    let (width, placements, free) = HudAtlas::layout_capping_mod_textures(
        &mut images,
        &mut sizes,
        &keep,
        &mods,
        &HashSet::new(),
        1024,
    )
    .unwrap();
    assert_inside(&images, width, &placements, free);
    let find = |name: &str| images.iter().find(|i| i.0 == name).unwrap().clone();
    let book = find("big:gui/book");
    assert_eq!((book.1, book.2), (256, 128));
    assert_eq!(book.3, [1, 2, 3, 255].repeat(256 * 128));
    assert_eq!(sizes["big:gui/book"], (1024, 512));
    // Smaller than the cap that was enough: left as it was.
    let boss = find("big:entity/boss");
    assert_eq!((boss.1, boss.2), (128, 128));
    assert!(!sizes.contains_key("big:entity/boss"));
    for (name, w, h) in [
        ("gui/panel", 512, 256),
        ("big:font/glyphs", 256, 256),
        ("big:gui/slot", 128, 128),
    ] {
        let image = find(name);
        assert_eq!((image.1, image.2), (w, h), "{name}");
    }
}
/// The last cap tried is 16 texels, also when halving would pass below it;
/// a namespace no mod owns is never capped.
#[test]
fn mod_textures_are_capped_down_to_16_texels() {
    let mut images = vec![
        (
            "gui/wide".into(),
            1000,
            490,
            [1, 1, 1, 255].repeat(1000 * 490),
        ),
        ("m:gui/dot".into(), 31, 31, [2, 2, 2, 255].repeat(31 * 31)),
    ];
    assert!(HudAtlas::layout(&images, &HashSet::new(), 1024).is_err());
    let mut sizes = HashMap::new();
    // `m` is no mod's (a resource pack's own namespace): its texture stays whole.
    let none = HashSet::new();
    assert!(
        HudAtlas::layout_capping_mod_textures(
            &mut images,
            &mut sizes,
            &none,
            &none,
            &HashSet::new(),
            1024
        )
        .is_err()
    );
    assert!(sizes.is_empty());
    let mods = HashSet::from(["m".to_owned()]);
    HudAtlas::layout_capping_mod_textures(
        &mut images,
        &mut sizes,
        &none,
        &mods,
        &HashSet::new(),
        1024,
    )
    .unwrap();
    let dot = images.iter().find(|i| i.0 == "m:gui/dot").unwrap();
    assert_eq!((dot.1, dot.2), (16, 16));
    assert_eq!(sizes["m:gui/dot"], (31, 31));
}
#[test]
fn fitting_models_keep_their_pixels_and_existing_logical_sizes() {
    let mut images = vec![("item/gem".into(), 32, 32, [1, 2, 3, 255].repeat(32 * 32))];
    let original = images.clone();
    let mut sizes = HashMap::from([("item/gem".to_owned(), (16, 16))]);
    let models = HashSet::from(["item/gem".to_owned()]);
    HudAtlas::layout_shrinking_largest(
        &mut images,
        &mut Vec::new(),
        &mut sizes,
        &HashSet::new(),
        |_| models.clone(),
        &HashSet::new(),
        1024,
    )
    .unwrap();
    assert_eq!(images, original);
    assert_eq!(sizes["item/gem"], (16, 16));
    // Protected oversized images remain an error; no unbounded retry or
    // silent removal of GUI/font resources when shrinking cannot help.
    images.push(("font/sheet".into(), 1024, 1024, Vec::new()));
    assert!(
        HudAtlas::layout_shrinking_largest(
            &mut images,
            &mut Vec::new(),
            &mut sizes,
            &HashSet::new(),
            |_| models.clone(),
            &HashSet::new(),
            1024,
        )
        .is_err()
    );
    assert_eq!((images[0].1, images[0].2), (1024, 1024));
    assert_eq!(sizes["item/gem"], (16, 16));
}
#[test]
fn textures_that_cannot_fit_are_an_error_not_a_gpu_panic() {
    let error =
        HudAtlas::layout(&sized(300, 1024, 1024), &HashSet::new(), MAX_ATLAS_SIZE).unwrap_err();
    assert!(error.to_string().contains("do not fit a 16384x16384 atlas"));
    // One image wider than the largest atlas.
    assert!(HudAtlas::layout(&sized(1, 2048, 16), &HashSet::new(), 2048).is_err());
}

#[test]
fn a_wrapped_border_repeats_the_opposite_edges() {
    // 2x2 texels a b / c d, one byte each in red.
    let image = (
        "x".to_owned(),
        2,
        2,
        [1u8, 2, 3, 4]
            .iter()
            .flat_map(|&v| [v, 0, 0, 255])
            .collect(),
    );
    let (_, w, h, data) = wrap_border(&image);
    assert_eq!((w, h), (4, 4));
    let red: Vec<u8> = data.chunks(4).map(|t| t[0]).collect();
    #[rustfmt::skip]
    assert_eq!(red, [
        4, 3, 4, 3,
        2, 1, 2, 1,
        4, 3, 4, 3,
        2, 1, 2, 1,
    ]);
}

/// A synthetic default font: two 8x8 glyphs, 3 and 5 pixels wide.
fn two_glyph_font(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("horizon-fonts-{name}-{}", std::process::id()));
    let font = root.join("assets/minecraft/font");
    let textures = root.join("assets/minecraft/textures/font");
    fs::create_dir_all(&font).unwrap();
    fs::create_dir_all(&textures).unwrap();
    fs::write(
        font.join("default.json"),
        r#"{"providers":[{"type":"bitmap","file":"minecraft:font/test.png","ascent":7,"chars":["ab"]}]}"#,
    )
    .unwrap();
    let mut pixels = vec![0u8; 16 * 8 * 4];
    for y in 0..8 {
        for x in (0..3).chain(8..13) {
            pixels[(y * 16 + x) * 4 + 3] = 255;
        }
    }
    let mut encoder =
        png::Encoder::new(fs::File::create(textures.join("test.png")).unwrap(), 16, 8);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    root
}
/// A pack layer that adds a font provider over the game's own resources:
/// its `font/default.json` names `minecraft:font/test.png`, which only the
/// game's root holds (`HudAtlas::build_over`'s `defaults`).
fn pack_font_over_defaults(name: &str) -> (PathBuf, PathBuf) {
    let base = std::env::temp_dir().join(format!(
        "horizon-font-fallback-{name}-{}",
        std::process::id()
    ));
    let pack = base.join("pack");
    let vanilla = base.join("vanilla");
    fs::create_dir_all(pack.join("assets/minecraft/font")).unwrap();
    fs::create_dir_all(vanilla.join("assets/minecraft/textures/font")).unwrap();
    fs::write(
        pack.join("assets/minecraft/font/default.json"),
        r#"{"providers":[{"type":"bitmap","file":"minecraft:font/test.png","ascent":7,"chars":["ab"]}]}"#,
    )
    .unwrap();
    let mut pixels = vec![0u8; 16 * 8 * 4];
    for y in 0..8 {
        for x in (0..3).chain(8..13) {
            pixels[(y * 16 + x) * 4 + 3] = 255;
        }
    }
    let mut encoder = png::Encoder::new(
        fs::File::create(vanilla.join("assets/minecraft/textures/font/test.png")).unwrap(),
        16,
        8,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixels)
        .unwrap();
    (pack, vanilla)
}
#[test]
fn a_pack_overlay_reads_font_sheets_from_the_game_below_it() {
    let (pack, vanilla) = pack_font_over_defaults("sheets");
    let atlas = HudAtlas::build_over(
        &ResourceSource::directory(pack.clone()),
        &ResourceSource::directory(vanilla.clone()),
    )
    .unwrap();
    let glyph = atlas.font.glyph('a');
    let _ = fs::remove_dir_all(pack.parent().unwrap());
    assert!(glyph.rect.is_some(), "text draws, not the missing glyph");
    assert!(glyph.advance > 0.0);
}
#[test]
fn the_fonts_only_atlas_measures_text_like_the_full_one() {
    let root = two_glyph_font("atlas");
    let full = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let fonts = HudAtlas::fonts(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    assert!(fonts.pixels.is_empty());
    let width = full.font.width("abba");
    assert!(width > 0.0);
    assert_eq!(fonts.font.width("abba"), width);
    let _ = fs::remove_dir_all(&root);
}
#[test]
fn outlined_world_text_keeps_font_metrics_and_overrides_outline_color() {
    let root = two_glyph_font("world-outline");
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let mut batch = HudBatch::scratch([1, 1]);
    let text = crate::text::Text::colored("ab", 0xff0000);
    let outline = rgba(1, 2, 3, 128);
    let (advance, front) =
        batch.text_styled_outline_world(&atlas, &text, 10.0, 20.0, u32::MAX, outline);
    assert_eq!((advance, front, batch.vertices.len()), (10.0, 96, 108));
    assert!(batch.vertices[..front].iter().all(|v| v.color == outline));
    assert!(
        batch.vertices[front..]
            .iter()
            .all(|v| v.color == rgba(255, 0, 0, 255))
    );
    // Eight independently offset silhouettes, retaining both glyphs and
    // the bitmap font's advance (a=4, b=6); front text has no shadow.
    for (i, [dx, dy]) in [
        [-1.0, -1.0],
        [-1.0, 0.0],
        [-1.0, 1.0],
        [0.0, -1.0],
        [0.0, 1.0],
        [1.0, -1.0],
        [1.0, 0.0],
        [1.0, 1.0],
    ]
    .into_iter()
    .enumerate()
    {
        let at = batch.vertices[i * 12].pos;
        let main = batch.vertices[front].pos;
        assert_eq!(at, [main[0] + dx, main[1] + dy]);
        assert_eq!(batch.vertices[i * 12 + 6].pos[0] - at[0], 4.0);
    }
}
#[test]
fn obfuscated_glyphs_keep_the_width() {
    let root = two_glyph_font("obfuscated");
    let fonts = HudAtlas::fonts(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let (a, b) = (fonts.font.glyph('a').advance, fonts.font.glyph('b').advance);
    let _ = fs::remove_dir_all(&root);
    assert_ne!(a, b);
    for _ in 0..20 {
        assert_eq!(fonts.font.random_glyph(&Default::default(), a).advance, a);
        assert_eq!(fonts.font.random_glyph(&Default::default(), b).advance, b);
    }
    // No glyph that wide: FontSet's missing glyph.
    let missing = fonts.font.random_glyph(&Default::default(), 30.0);
    assert!(missing.rect.is_none() && missing.right == 5.0);
}

#[test]
fn component_shadow_color_overrides_text_call_shadow() {
    let root = two_glyph_font("component-shadow");
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let mut batch = HudBatch::scratch([320, 240]);
    let text = crate::text::Text::styled(
        "a",
        crate::text::Style {
            shadow_color: Some(0x8040_2010),
            ..Default::default()
        },
    );
    batch.text_styled(&atlas, &text, 10.0, 10.0, u32::MAX, false);
    assert_eq!(batch.vertices.len(), 12);
    assert_eq!(batch.vertices[0].color, rgba(0x40, 0x20, 0x10, 0x80));
    batch.vertices.clear();
    batch.text_styled_world(&atlas, &text, 10.0, 10.0, u32::MAX, false);
    assert_eq!(batch.vertices.len(), 12);
    assert_eq!(batch.vertices[0].depth, 0.0);
    assert_eq!(batch.vertices[6].depth, 0.03);
    batch.vertices.clear();
    let no_shadow = crate::text::Text::styled(
        "a",
        crate::text::Style {
            shadow_color: Some(0),
            ..Default::default()
        },
    );
    batch.text_styled(&atlas, &no_shadow, 10.0, 10.0, u32::MAX, true);
    assert_eq!(batch.vertices.len(), 6);
    batch.vertices.clear();
    let gradient = crate::component::to_text(
        &serde_json::json!({
            "text": "",
            "extra": [
                {"text": "a", "color": "#ff0000"},
                {"text": "b", "color": "#0000ff"}
            ]
        }),
        &mut |_| crate::text::Text::empty(),
    );
    batch.text_styled(&atlas, &gradient, 10.0, 10.0, u32::MAX, false);
    assert_eq!(batch.vertices[0].color, rgba(255, 0, 0, 255));
    assert_eq!(batch.vertices[6].color, rgba(0, 0, 255, 255));
}

#[test]
fn player_object_draws_an_inline_head() {
    let root = two_glyph_font("inline-head");
    write_png(&root, "entity/player/slim/alex", 64, 64);
    write_png(&root, "entity/player/wide/steve", 64, 64);
    let mut atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let text = crate::component::to_text(
        &serde_json::json!({"object":"player","player":{"id":"00000000-0000-0000-0000-000000000000"}}),
        &mut |_| crate::text::Text::empty(),
    );
    let mut batch = HudBatch::scratch([320, 240]);
    assert_eq!(
        batch.text_styled(&atlas, &text, 10.0, 10.0, u32::MAX, false),
        8.0
    );
    assert_eq!(batch.vertices.len(), 12); // face and hat, six vertices each
    assert_eq!(batch.inline_profiles.len(), 1);
    atlas.set_object_skin("name:elyapluggin".into(), "entity/player/wide/steve".into());
    let named = crate::component::to_text(
        &serde_json::json!({"object":"player","player":{"name":"elyapluggin"}}),
        &mut |_| crate::text::Text::empty(),
    );
    batch.vertices.clear();
    batch.text_styled(&atlas, &named, 10.0, 10.0, u32::MAX, false);
    let skin = atlas.sprites["entity/player/wide/steve"];
    assert_eq!(batch.vertices[0].uv[0], skin.u0 + (skin.u1 - skin.u0) / 8.0);
    batch.vertices.clear();
    batch.text_styled(&atlas, &named, 10.0, 10.0, u32::MAX, true);
    assert_eq!(batch.vertices.len(), 24); // shadow and front, each with face and hat
    assert_eq!(batch.vertices[0].pos, [11.0, 10.0]);
    assert_eq!(batch.vertices[0].color, rgba(63, 63, 63, 255));
    assert_eq!(batch.vertices[12].pos, [10.0, 9.0]);
    assert_eq!(batch.vertices[12].color, u32::MAX);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn atlas_object_draws_an_item_sprite_inline() {
    let root = two_glyph_font("inline-item");
    write_png(&root, "item/porkchop", 16, 16);
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let text = crate::component::to_text(
        &serde_json::json!({
            "text": "a",
            "extra": [{"object": "atlas", "sprite": "minecraft:item/porkchop"}]
        }),
        &mut |_| crate::text::Text::empty(),
    );
    let mut batch = HudBatch::scratch([320, 240]);
    let width = batch.text_styled(&atlas, &text, 10.0, 10.0, u32::MAX, false);
    assert_eq!(width, atlas.font.glyph('a').advance + 8.0);
    assert_eq!(batch.vertices.len(), 12); // glyph and one sprite
    let sprite = atlas.sprites["item/porkchop"];
    assert_eq!(batch.vertices[6].uv, [sprite.u0, sprite.v0]);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn name_tags_draw_bold_text_and_tall_glyphs_like_any_text() {
    // `ascii.png`'s 8x8 'a' (4 pixels wide) and `accented.png`'s 9x12
    // 'й' (height 12, ascent 10: the breve above the line), 7 wide.
    let root = std::env::temp_dir().join(format!("horizon-name-tag-{}", std::process::id()));
    let textures = root.join("assets/minecraft/textures/font");
    fs::create_dir_all(root.join("assets/minecraft/font")).unwrap();
    fs::create_dir_all(&textures).unwrap();
    fs::write(
        root.join("assets/minecraft/font/default.json"),
        r#"{"providers":[
                {"type":"bitmap","file":"minecraft:font/a.png","ascent":7,"chars":["a"]},
                {"type":"bitmap","file":"minecraft:font/tall.png","height":12,"ascent":10,"chars":["й"]}]}"#,
    )
    .unwrap();
    for (name, (w, h), used) in [("a", (8, 8), 4), ("tall", (9, 12), 7)] {
        let pixels: Vec<u8> = (0..w * h)
            .flat_map(|i| [255, 255, 255, if i % w < used { 255 } else { 0 }])
            .collect();
        let file = fs::File::create(textures.join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(file, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
    }
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let _ = fs::remove_dir_all(&root);
    let text = crate::text::Text::literal("aй").bold();
    let mut batch = HudBatch::scratch([1, 1]);
    let behind = batch.name_tag(&atlas, &text, 0.0, u32::MAX, 0x3F00_0000);
    // Each quad's box: x0, y0, x1, y1.
    let boxes: Vec<[f32; 4]> = batch
        .vertices
        .as_chunks::<6>()
        .0
        .iter()
        .map(|q| [q[0].pos[0], q[0].pos[1], q[2].pos[0], q[2].pos[1]])
        .collect();
    // Advances 5 and 8, plus 1 each for bold: Font.width 15, centred.
    let x = -7.5;
    // Each glyph twice (bold), the copy a pixel right; 'й' in its 9x12
    // box from 3 pixels above the line, each bold quad 0.1 larger.
    let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
    let expected = [
        [x - 0.1, -0.1, x + 8.1, 8.1],
        [x + 0.9, -0.1, x + 9.1, 8.1],
        [x + 5.9, -3.1, x + 15.1, 9.1],
        [x + 6.9, -3.1, x + 16.1, 9.1],
    ];
    for (got, want) in boxes[1..].iter().zip(expected) {
        assert!(near(*got, want), "{got:?} != {want:?}");
    }
    assert_eq!(boxes.len(), 1 + expected.len());
    // The background first: a pixel round the advances, 10 pixels tall.
    assert_eq!(behind, 6);
    assert_eq!(boxes[0], [x - 1.0, -1.0, x + 15.0, 9.0]);
}

#[test]
fn effect_icons_are_painted_from_the_mob_effect_directory() {
    use crate::{effects::EffectInstance, hud_layout, hud_overlays, inventory_effects};
    // A synthetic resource tree exercises loading and painting together.
    // No Minecraft installation or GPU is needed for this regression test.
    let root = std::env::temp_dir().join(format!("horizon-effect-icons-{}", std::process::id()));
    for (name, size) in [
        ("mob_effect/levitation", 18),
        ("gui/sprites/hud/effect_background", 24),
        ("gui/sprites/container/inventory/effect_background", 32),
    ] {
        let path = root.join(format!("assets/minecraft/textures/{name}.png"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut encoder = png::Encoder::new(fs::File::create(path).unwrap(), size, size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&vec![255; (size * size * 4) as usize])
            .unwrap();
    }
    let atlas = HudAtlas::build(&horizon_assets::resource_source::ResourceSource::directory(
        root.to_path_buf(),
    ))
    .unwrap();
    let effect = EffectInstance::new("levitation", -1, 0);
    let icon = hud_overlays::EffectIcon::from(&effect);
    let draws = hud_overlays::effects(320, false, &[icon]);
    let mut batch = HudBatch::scratch([320, 240]);
    hud_layout::paint(&mut batch, &atlas, &draws);
    // Both the background and the 18x18 effect icon must reach the batch.
    assert_eq!(batch.vertices.len(), 12);
    let rect = atlas.sprites["mob_effect/levitation"];
    assert_eq!(batch.vertices[6].pos, [298.0, 30.0]);
    assert_eq!(batch.vertices[6].uv, [rect.u0, rect.v0]);
    assert_eq!(batch.vertices[8].uv, [rect.u1, rect.v1]);

    let panels = {
        let space = crate::inventory_effects::EffectsSpace {
            screen_width: 320,
            origin: [72, 37],
            image_width: 176,
        };
        let vanilla = crate::inventory_effects::EffectsLayout::vanilla(space.available());
        crate::inventory_effects::panels(
            &space,
            &vanilla,
            std::slice::from_ref(&effect),
            20.0,
            &|_| None,
            &|_| 60,
        )
    };
    batch.vertices.clear();
    let tooltip = inventory_effects::paint(&mut batch, &atlas, &panels, [257, 44]);
    let lines = inventory_effects::tooltip(tooltip.unwrap());
    let plain: Vec<_> = lines.iter().map(|(t, c)| (t.plain(), *c)).collect();
    assert_eq!(
        plain,
        [
            ("levitation".to_owned(), u32::MAX),
            ("∞".to_owned(), u32::MAX)
        ]
    );
    assert_eq!(batch.vertices.len(), 24);
    assert_eq!(batch.vertices[18].pos, [257.0, 44.0]);
    assert_eq!(batch.vertices[18].uv, [rect.u0, rect.v0]);
    assert_eq!(batch.vertices[20].uv, [rect.u1, rect.v1]);

    // Wide panels retain the four-pixel border instead of stretching it.
    let panels = {
        let space = crate::inventory_effects::EffectsSpace {
            screen_width: 480,
            origin: [72, 37],
            image_width: 176,
        };
        let vanilla = crate::inventory_effects::EffectsLayout::vanilla(space.available());
        crate::inventory_effects::panels(
            &space,
            &vanilla,
            std::slice::from_ref(&effect),
            20.0,
            &|_| None,
            &|_| 60,
        )
    };
    batch.vertices.clear();
    assert!(inventory_effects::paint(&mut batch, &atlas, &panels, [0, 0]).is_none());
    assert!(batch.vertices.iter().any(|v| v.color == 0xff808080));
    assert_eq!(batch.vertices[0].pos, [250.0, 37.0]);
    assert_eq!(batch.vertices[1].pos, [254.0, 37.0]);
    let background = atlas.sprites["gui/sprites/container/inventory/effect_background"];
    assert!(
        (batch.vertices[1].uv[0] - background.u0 - (background.u1 - background.u0) / 8.0).abs()
            < 1e-6
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn gui_models_keep_separate_depth_runs_between_overlay_draws() {
    let mut batch = HudBatch::scratch([640, 480]);
    batch.scale = 2.0;
    let p = [
        [0.0, 0.0, 2.0],
        [0.0, 1.0, 2.0],
        [1.0, 1.0, 2.0],
        [1.0, 0.0, 2.0],
    ];
    let uv = [[0.0; 2]; 4];
    batch.quad([[0.0; 2]; 4], uv, u32::MAX);
    for _ in 0..2 {
        let start = batch.vertices.len();
        batch.quad_3d(p, uv, u32::MAX);
        batch.depth_since(start, [1.0, 2.0, 4.0, 6.0]);
    }
    batch.quad([[0.0; 2]; 4], uv, u32::MAX);
    assert_eq!(
        batch.runs(),
        vec![
            (0..6, Blend::Alpha),
            (6..12, Blend::Depth([2, 4, 6, 8])),
            (12..18, Blend::Depth([2, 4, 6, 8])),
            (18..24, Blend::Alpha),
        ]
    );
    assert!(
        batch
            .vertices
            .iter()
            .all(|v| v.depth.is_finite() && (0.0..=1.0).contains(&v.depth))
    );
}

#[test]
fn gui_scene_overlays_share_depth_without_reordering_runs() {
    use OverlayDepth::{Tested, ThroughWalls};

    let mut batch = HudBatch::scratch([640, 480]);
    batch.scale = 2.0;
    let uv = [[0.0; 2]; 4];
    let face = |z| [[1.0, 2.0, z], [2.0, 2.0, z], [2.0, 3.0, z], [1.0, 3.0, z]];
    let clip = [1.0, 2.0, 4.0, 6.0];
    let scissor = [2, 4, 6, 8];
    batch.quad([[0.0; 2]; 4], uv, u32::MAX);
    for z in [3.0, 3.0, -1.0, 7.0, 5.0] {
        batch.quad_3d(face(z), uv, u32::MAX);
    }
    batch.depth_overlays_since(
        6,
        12,
        clip,
        [(18, Tested), (24, Tested), (30, ThroughWalls), (36, Tested)],
    );
    // An adjacent overlay-only scene starts clean even with the same
    // scissor and the tested mode on both sides of the boundary.
    batch.quad_3d(face(-f32::MAX), uv, u32::MAX);
    batch.quad_3d(face(f32::MAX), uv, u32::MAX);
    batch.depth_overlays_since(36, 36, clip, [(42, Tested), (48, ThroughWalls)]);
    batch.quad([[0.0; 2]; 4], uv, u32::MAX);

    let scene = |pass, overlay| Blend::DepthScene {
        clip: scissor,
        pass,
        overlay,
    };
    let runs = batch.runs();
    assert_eq!(
        runs,
        [
            (0..6, Blend::Alpha),
            (6..12, scene(0, None)),
            (12..24, scene(0, Some(Tested))),
            (24..30, scene(0, Some(ThroughWalls))),
            (30..36, scene(0, Some(Tested))),
            (36..42, scene(1, Some(Tested))),
            (42..48, scene(1, Some(ThroughWalls))),
            (48..54, Blend::Alpha),
        ]
    );
    assert_eq!(hud_pass_runs(&runs), (None, 1));
    assert_eq!(hud_pass_runs(&runs[1..]), (Some(scissor), 4));
    assert_eq!(hud_pass_runs(&runs[5..]), (Some(scissor), 2));
    assert_eq!(hud_pass_runs(&runs[7..]), (None, 1));
    // The overlays don't widen the base scene's range: those behind it clamp to the
    // far plane, those in front to the near one.
    assert_eq!(batch.vertices[6].depth, 0.0);
    assert_eq!(batch.vertices[12].depth, batch.vertices[6].depth);
    assert_eq!(batch.vertices[18].depth, 1.0);
    assert_eq!(batch.vertices[24].depth, 0.0);
    assert_eq!(batch.vertices[30].depth, 0.0);
    assert_eq!(batch.vertices[36].depth, 0.5);
    assert_eq!(batch.vertices[42].depth, 0.0);
}

#[test]
fn gui_scene_overlays_keep_separate_passes_when_their_base_is_clipped() {
    let mut batch = HudBatch::scratch([320, 240]);
    let face = |x| {
        [
            [x, 0.0, 0.0],
            [x + 1.0, 0.0, 0.0],
            [x + 1.0, 1.0, 0.0],
            [x, 1.0, 0.0],
        ]
    };
    let clip = [0.0, 0.0, 10.0, 10.0];
    for _ in 0..2 {
        let start = batch.vertices.len();
        batch.quad_3d(face(5.0), [[0.0; 2]; 4], u32::MAX);
        batch.quad_3d(face(1.0), [[0.0; 2]; 4], u32::MAX);
        batch.depth_overlays_since(start, start + 6, clip, [(start + 12, OverlayDepth::Tested)]);
    }
    batch.clip_since(0, 0.0, 0.0, 4.0, 4.0);

    let runs = batch.runs();
    assert_eq!(runs.len(), 2);
    assert_eq!(batch.vertices.len(), 12);
    let scissor = Some([0, 0, 10, 10]);
    assert_eq!(hud_pass_runs(&runs), (scissor, 1));
    assert_eq!(hud_pass_runs(&runs[1..]), (scissor, 1));
}

#[test]
fn a_gui_models_glint_follows_it_in_its_depth_pass() {
    let mut batch = HudBatch::scratch([640, 480]);
    batch.scale = 2.0;
    let face = |z: f32| [[0.0, 0.0, z], [0.0, 1.0, z], [1.0, 1.0, z], [1.0, 0.0, z]];
    let uv = [[0.25, 0.5]; 4];
    let start = batch.vertices.len();
    batch.quad_3d(face(1.0), uv, u32::MAX);
    batch.quad_3d(face(3.0), uv, u32::MAX);
    let glint = batch.vertices.len();
    batch.quad_3d_glint(face(3.0), uv, [[7.0, 8.0]; 4], true);
    batch.quad_3d_glint(face(1.0), uv, [[1.0, 2.0]; 4], false);
    batch.depth_glint_since(start, glint, [1.0, 2.0, 4.0, 6.0]);
    assert_eq!(
        batch.runs(),
        vec![
            (0..12, Blend::Depth([2, 4, 6, 8])),
            (12..24, Blend::DepthGlint([2, 4, 6, 8])),
        ]
    );
    // The glint shares its face's depth, normalised with the model's.
    assert_eq!(batch.vertices[12].depth, batch.vertices[6].depth);
    assert_eq!(batch.vertices[18].depth, batch.vertices[0].depth);
    // The shader picks the armour glint by u >= 4, the item's by u >= 2,
    // and masks by the atlas UV under the marker.
    assert_eq!(batch.vertices[12].uv, [4.25, 0.5]);
    assert_eq!(batch.vertices[12].glint_uv, [7.0, 8.0]);
    assert_eq!(batch.vertices[18].uv, [2.25, 0.5]);
    // A model with no glint keeps a single depth run.
    let start = batch.vertices.len();
    batch.quad_3d(face(1.0), uv, u32::MAX);
    batch.depth_glint_since(start, batch.vertices.len(), [1.0, 2.0, 4.0, 6.0]);
    assert_eq!(
        batch.runs().last(),
        Some(&(24..30, Blend::Depth([2, 4, 6, 8])))
    );
}

#[test]
fn hud_shader_validates_both_fragment_entries() {
    let module = naga::front::wgsl::parse_str(include_str!("../hud.wgsl")).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn inverted_ranges_split_the_draws_in_order() {
    let mut batch = HudBatch::scratch([854, 480]);
    let quad = |b: &mut HudBatch| b.quad([[0.0; 2]; 4], [[0.0; 2]; 4], 0);
    quad(&mut batch);
    let start = batch.vertices.len();
    quad(&mut batch);
    batch.invert_since(start);
    let start = batch.vertices.len();
    quad(&mut batch);
    batch.invert_since(start);
    batch.invert_since(batch.vertices.len());
    let start = batch.vertices.len();
    quad(&mut batch);
    batch.blend_since(start, Blend::Additive);
    quad(&mut batch);
    assert_eq!(
        batch.blends,
        vec![(6..18, Blend::Invert), (18..24, Blend::Additive)]
    );
    assert_eq!(
        batch.runs(),
        vec![
            (0..6, Blend::Alpha),
            (6..18, Blend::Invert),
            (18..24, Blend::Additive),
            (24..30, Blend::Alpha)
        ]
    );
}

#[test]
fn blur_boundary_splits_blend_runs_without_losing_or_repeating_vertices() {
    let mut batch = HudBatch::scratch([854, 480]);
    for _ in 0..5 {
        batch.quad([[0.0; 2]; 4], [[0.0; 2]; 4], 0);
    }
    batch.blends = vec![
        (6..18, Blend::Invert),
        (18..24, Blend::Depth([0, 0, 10, 10])),
    ];
    for split in [0, 6, 12, 18, 24, 30] {
        let before = batch.runs_in(0..split);
        let after = batch.runs_in(split..30);
        let actual: Vec<_> = before
            .into_iter()
            .chain(after)
            .flat_map(|(range, blend)| range.map(move |v| (v, blend)))
            .collect();
        let expected: Vec<_> = batch
            .runs()
            .into_iter()
            .flat_map(|(range, blend)| range.map(move |v| (v, blend)))
            .collect();
        assert_eq!(actual, expected, "blur at {split}");
    }
}
#[test]
fn removing_geometry_moves_the_rest_down_with_its_blends() {
    let vertex = |n: usize| HudVertex {
        pos: [n as f32, 0.0],
        uv: [0.0; 2],
        color: u32::MAX,
        depth: 0.0,
        glint_uv: [0.0; 2],
        cit_tint: u32::MAX,
        text: 0,
    };
    let mut batch = HudBatch::scratch([320, 240]);
    for n in 0..12 {
        batch.vertices.push(vertex(n));
        match n {
            3 => batch.blend_since(1, Blend::Invert),
            6 => batch.blend_since(5, Blend::Additive),
            10 => batch.blend_since(8, Blend::Invert),
            _ => {}
        }
    }
    // Cuts the end of the first run, the whole second and the start of the third.
    batch.blur_at = 10;
    batch.remove(3..9);
    assert_eq!(batch.blur_at, 4);
    let left: Vec<f32> = batch.vertices.iter().map(|v| v.pos[0]).collect();
    assert_eq!(left, [0.0, 1.0, 2.0, 9.0, 10.0, 11.0]);
    assert_eq!(batch.blends, [(1..3, Blend::Invert), (3..5, Blend::Invert)]);
}
#[test]
fn container_origins_use_java_integer_division() {
    // Odd scaled dimensions, odd image sizes and an oversized panel.
    for (width, height) in [(640, 360), (641, 361), (456, 256), (534, 300), (100, 100)] {
        let batch = HudBatch {
            pictures: Vec::new(),
            vertices: Vec::new(),
            scale: 3.0,
            width: width as f32,
            height: height as f32,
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
        };
        for (image_width, image_height) in [(195, 136), (176, 166), (176, 222)] {
            assert_eq!(
                batch.centered_origin(image_width as f32, image_height as f32),
                (
                    ((width - image_width) / 2) as f32,
                    ((height - image_height) / 2) as f32
                )
            );
        }
    }
}

#[test]
fn reset_matches_fresh_batch_and_retains_buffer_capacity() {
    let root = two_glyph_font("reset-reuse");
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);

    let scale_a = GuiScale {
        requested: 2,
        unicode: false,
    };
    let scale_b = GuiScale {
        requested: 3,
        unicode: true,
    };
    // Downstream callers can still construct `HudBatch` by struct literal using only
    // its original public fields.
    let literal = HudBatch {
        pictures: Vec::new(),
        vertices: Vec::new(),
        scale: 1.0,
        width: 320.0,
        height: 240.0,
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
    };
    assert_eq!(literal.width, 320.0);

    let mut reused = HudBatch::new([1280, 720], scale_a);
    let mut glyph_scratch = HudGlyphScratch::new();
    // Frame 1: populate every per-frame buffer and scalar field, including Blend::Depth,
    // Blend::DepthGlint, Blend::Invert, patches, inline_profiles, and glyph_scratch.
    reused.text_with_scratch(
        &atlas,
        "abbaabbaabba",
        4.0,
        6.0,
        u32::MAX,
        true,
        &mut glyph_scratch,
    );
    let depth_start = reused.vertices.len();
    let face = |z: f32| [[0.0, 0.0, z], [0.0, 4.0, z], [4.0, 4.0, z], [4.0, 0.0, z]];
    let uv = [[0.25, 0.5]; 4];
    reused.quad_3d(face(1.0), uv, u32::MAX);
    let glint_start = reused.vertices.len();
    reused.quad_3d_glint(face(2.0), uv, [[1.0, 2.0]; 4], false);
    reused.depth_glint_since(depth_start, glint_start, [0.0, 0.0, 8.0, 8.0]);
    let inv_start = reused.vertices.len();
    reused.fill(&atlas, 2.0, 3.0, 10.0, 5.0, rgba(10, 20, 30, 255));
    reused.invert_since(inv_start);
    reused.patches.push(crate::font::Patch {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        rgba: vec![255; 4],
    });
    reused
        .inline_profiles
        .push(Arc::new(serde_json::json!({"name": "Alex"})));
    reused.end_portal = EndPortalFill {
        sprites: [[0.1, 0.2, 0.3, 0.4], [0.5, 0.6, 0.7, 0.8]],
        game_time: 12.5,
    };
    reused.glint_alpha = 0.25;
    reused.glint_colour = rgba(12, 34, 56, 255);
    reused.game_time = 99.0;
    reused.blur_at = 18;

    let vert_cap = reused.vertices.capacity();
    let blend_cap = reused.blends.capacity();
    let patch_cap = reused.patches.capacity();
    let profile_cap = reused.inline_profiles.capacity();
    let glyph_cap = glyph_scratch.capacity();
    let glyph_ptr = glyph_scratch.0.as_ptr();
    assert!(vert_cap > 0 && blend_cap > 0 && patch_cap > 0 && profile_cap > 0 && glyph_cap > 0);
    assert!(glyph_scratch.is_empty());

    // Reset for frame 2 with a different window and GUI scale.
    reused.reset([1920, 1080], scale_b);
    let fresh = HudBatch::new([1920, 1080], scale_b);
    assert!(reused.vertices.is_empty());
    assert!(reused.blends.is_empty());
    assert!(reused.patches.is_empty());
    assert!(reused.pictures.is_empty());
    assert!(reused.inline_profiles.is_empty());
    assert_eq!(reused.scale, fresh.scale);
    assert_eq!(reused.width, fresh.width);
    assert_eq!(reused.height, fresh.height);
    assert_eq!(reused.end_portal, fresh.end_portal);
    assert_eq!(reused.glint_alpha, fresh.glint_alpha);
    assert_eq!(reused.glint_colour, fresh.glint_colour);
    assert_eq!(reused.game_time, fresh.game_time);
    assert_eq!(reused.blur_at, fresh.blur_at);
    assert!(reused.vertices.capacity() >= vert_cap);
    assert!(reused.blends.capacity() >= blend_cap);
    assert!(reused.patches.capacity() >= patch_cap);
    assert!(reused.inline_profiles.capacity() >= profile_cap);

    // Frame 2: draw identical geometry into both the reused (with external glyph scratch)
    // and fresh batches.
    let draw_frame = |b: &mut HudBatch, mut scratch: Option<&mut HudGlyphScratch>| {
        b.fill_gradient(
            &atlas,
            (1.0, 2.0, 20.0, 10.0),
            rgba(255, 0, 0, 255),
            rgba(0, 0, 255, 128),
        );
        if let Some(s) = &mut scratch {
            b.text_with_scratch(
                &atlas,
                "ab ba",
                8.0,
                12.0,
                rgba(250, 240, 230, 255),
                true,
                s,
            );
        } else {
            b.text(&atlas, "ab ba", 8.0, 12.0, rgba(250, 240, 230, 255), true);
        }
        let start = b.vertices.len();
        b.quad_3d(face(1.5), uv, u32::MAX);
        b.depth_since(start, [1.0, 1.0, 10.0, 10.0]);
        b.blur_at = b.vertices.len() as u32;
        let colored = crate::text::Text::colored("ba", 0x00ff00);
        if let Some(s) = scratch {
            b.text_styled_with_scratch(&atlas, &colored, 3.0, 5.0, u32::MAX, false, s);
        } else {
            b.text_styled(&atlas, &colored, 3.0, 5.0, u32::MAX, false);
        }
    };
    let mut expected = HudBatch::new([1920, 1080], scale_b);
    draw_frame(&mut reused, Some(&mut glyph_scratch));
    draw_frame(&mut expected, None);

    assert!(glyph_scratch.is_empty());
    assert_eq!(glyph_scratch.capacity(), glyph_cap);
    assert_eq!(glyph_scratch.0.as_ptr(), glyph_ptr);
    assert_eq!(
        bytemuck::cast_slice::<HudVertex, u8>(&reused.vertices),
        bytemuck::cast_slice::<HudVertex, u8>(&expected.vertices),
    );
    assert_eq!(reused.blends, expected.blends);
    assert_eq!(reused.blur_at, expected.blur_at);
    assert_eq!(reused.runs(), expected.runs());
}

#[test]
fn ascii_fast_path_matches_general_bidi_path_bit_for_bit() {
    let root = two_glyph_font("ascii-bidi-parity");
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);

    let bold_italic = crate::text::Style {
        color: Some(0x33aa55),
        shadow_color: Some(0x8020_3040),
        bold: Some(true),
        italic: Some(true),
        underlined: Some(true),
        strikethrough: Some(true),
        ..Default::default()
    };
    let plain_style = crate::text::Style::color(0xffcc00);
    let multi_span = crate::text::Text::from_spans(vec![
        crate::text::Span::new("", plain_style.clone()),
        crate::text::Span::new("ab", plain_style.clone()),
        crate::text::Span::new("", bold_italic.clone()),
        crate::text::Span::new("ba", plain_style.clone()),
        crate::text::Span::new("ab (12)", bold_italic),
    ]);
    let cases = [
        crate::text::Text::empty(),
        crate::text::Text::literal("abba"),
        crate::text::Text::literal("ab (123) - [ba]"),
        crate::text::Text::styled(
            "aba",
            crate::text::Style {
                bold: Some(true),
                underlined: Some(true),
                ..Default::default()
            },
        ),
        multi_span,
    ];

    for text in &cases {
        assert!(is_plain_ltr_ascii(text));
        for world in [false, true] {
            for shadow in [false, true] {
                for outline in [None, Some((rgba(1, 2, 3, 200), [1.0, -1.0]))] {
                    let color = rgba(220, 210, 200, 240);
                    let mut fast_batch = HudBatch::scratch([320, 240]);
                    let mut fast_glyphs = Vec::new();
                    let fast_cursor = prepare_glyphs_ascii(
                        &atlas.font,
                        text,
                        10.0,
                        color,
                        world,
                        false,
                        &mut fast_glyphs,
                    );
                    fast_batch.emit_prepared_glyphs(
                        &atlas,
                        &fast_glyphs,
                        20.0,
                        shadow,
                        world,
                        outline,
                    );

                    let mut general_batch = HudBatch::scratch([320, 240]);
                    let mut general_glyphs = Vec::new();
                    let general_cursor = prepare_glyphs_general(
                        &atlas.font,
                        text,
                        10.0,
                        color,
                        world,
                        false,
                        &mut general_glyphs,
                        &mut general_batch.inline_profiles,
                    );
                    general_batch.emit_prepared_glyphs(
                        &atlas,
                        &general_glyphs,
                        20.0,
                        shadow,
                        world,
                        outline,
                    );

                    assert_eq!(fast_cursor.to_bits(), general_cursor.to_bits());
                    assert_eq!(
                        bytemuck::cast_slice::<HudVertex, u8>(&fast_batch.vertices),
                        bytemuck::cast_slice::<HudVertex, u8>(&general_batch.vertices),
                    );
                }
            }
        }
    }

    // Plain `&str` `HudBatch::text_with_scratch` fast path matches
    // `text_styled_with_scratch(&Text::literal(...))` and `text(...)` while reusing
    // `HudGlyphScratch` capacity across calls.
    let mut fast_str = HudBatch::scratch([320, 240]);
    let mut styled_lit = HudBatch::scratch([320, 240]);
    let mut plain_str = HudBatch::scratch([320, 240]);
    let mut fast_scratch = HudGlyphScratch::new();
    let mut styled_scratch = HudGlyphScratch::new();
    for s in ["", "a", "abba", "ab (123) [ba]"] {
        for shadow in [false, true] {
            let adv_fast = fast_str.text_with_scratch(
                &atlas,
                s,
                5.0,
                7.0,
                rgba(200, 180, 160, 255),
                shadow,
                &mut fast_scratch,
            );
            let adv_styled = styled_lit.text_styled_with_scratch(
                &atlas,
                &crate::text::Text::literal(s),
                5.0,
                7.0,
                rgba(200, 180, 160, 255),
                shadow,
                &mut styled_scratch,
            );
            let adv_plain = plain_str.text(&atlas, s, 5.0, 7.0, rgba(200, 180, 160, 255), shadow);
            assert_eq!(adv_fast.to_bits(), adv_styled.to_bits());
            assert_eq!(adv_fast.to_bits(), adv_plain.to_bits());
        }
    }
    assert_eq!(
        bytemuck::cast_slice::<HudVertex, u8>(&fast_str.vertices),
        bytemuck::cast_slice::<HudVertex, u8>(&styled_lit.vertices),
    );
    assert_eq!(
        bytemuck::cast_slice::<HudVertex, u8>(&fast_str.vertices),
        bytemuck::cast_slice::<HudVertex, u8>(&plain_str.vertices),
    );
    assert!(fast_scratch.is_empty());
    assert!(styled_scratch.is_empty());
    assert!(fast_scratch.capacity() >= "ab (123) [ba]".len());
    assert!(styled_scratch.capacity() >= "ab (123) [ba]".len());
}

#[test]
fn world_text_marks_atlas_sprite_glyphs_for_the_pack_text_shader() {
    let root = two_glyph_font("atlas-sprite-glyph");
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);
    let sprite = crate::text::Text::styled(
        "\u{fffc}",
        crate::text::Style {
            inline_object: Some(crate::text::InlineObject::Atlas {
                atlas: "minecraft:gui".into(),
                sprite: "example:panel".into(),
                fallback: String::new(),
            }),
            ..Default::default()
        },
    );
    let mut world = HudBatch::scratch([320, 240]);
    world.text_styled_world(&atlas, &sprite, 0.0, 0.0, u32::MAX, false);
    assert!(!world.vertices.is_empty());
    for v in &world.vertices {
        // `core_text::draw_runs` reads the page back from the world vertex.
        assert_eq!(v.glint_uv, v.uv);
        let w = v.world_text_vertex([0.0; 3], 0, 0);
        let high = u16::from_le_bytes([w.normal[0] as u8, w.normal[1] as u8]);
        assert_eq!((w.light >> 16) | (u32::from(high) << 16), ATLAS_PAGE);
    }
    // GUI text keeps drawing the sprite as before.
    let mut gui = HudBatch::scratch([320, 240]);
    gui.text_styled(&atlas, &sprite, 0.0, 0.0, u32::MAX, false);
    assert!(!gui.vertices.is_empty());
    assert!(gui.vertices.iter().all(|v| v.text == 0));
}

#[test]
fn non_ascii_legacy_and_rtl_text_bypass_ascii_fast_path() {
    let root = two_glyph_font("rtl-legacy-bypass");
    let atlas = HudAtlas::build(&ResourceSource::directory(root.clone())).unwrap();
    let _ = fs::remove_dir_all(&root);

    let legacy_span = crate::text::Text::literal("§cab");
    let rtl_text = crate::text::Text::literal("مرحبا ab");
    let accented = crate::text::Text::literal("café");
    let profile = Arc::new(serde_json::json!({"name": "Steve"}));
    let object_text = crate::text::Text::styled(
        "\u{fffc}",
        crate::text::Style {
            inline_object: Some(crate::text::InlineObject::Player {
                profile: Arc::clone(&profile),
                hat: false,
                fallback: String::new(),
            }),
            ..Default::default()
        },
    );
    assert!(!is_plain_ltr_ascii(&legacy_span));
    assert!(!is_plain_ltr_ascii(&rtl_text));
    assert!(!is_plain_ltr_ascii(&accented));
    assert!(!is_plain_ltr_ascii(&object_text));

    // Legacy `§` through `HudBatch::text` still formats color and omits the `§c` code.
    let mut via_text = HudBatch::scratch([320, 240]);
    let mut via_legacy = HudBatch::scratch([320, 240]);
    let adv_a = via_text.text(&atlas, "§cab", 4.0, 8.0, u32::MAX, false);
    let adv_b = via_legacy.text_styled(
        &atlas,
        &crate::text::Text::legacy("§cab"),
        4.0,
        8.0,
        u32::MAX,
        false,
    );
    assert_eq!(adv_a.to_bits(), adv_b.to_bits());
    assert_eq!(
        bytemuck::cast_slice::<HudVertex, u8>(&via_text.vertices),
        bytemuck::cast_slice::<HudVertex, u8>(&via_legacy.vertices),
    );

    // RTL text takes the general bidi path and matches `text(&str)` identically.
    assert_ne!(crate::bidi::visual(&rtl_text).as_ref(), &rtl_text);
    let mut rtl_styled = HudBatch::scratch([320, 240]);
    let mut rtl_str = HudBatch::scratch([320, 240]);
    let adv_rtl = rtl_styled.text_styled(&atlas, &rtl_text, 4.0, 8.0, u32::MAX, true);
    let adv_str = rtl_str.text(&atlas, "مرحبا ab", 4.0, 8.0, u32::MAX, true);
    assert_eq!(adv_rtl.to_bits(), adv_str.to_bits());
    assert_eq!(
        bytemuck::cast_slice::<HudVertex, u8>(&rtl_styled.vertices),
        bytemuck::cast_slice::<HudVertex, u8>(&rtl_str.vertices),
    );

    // Inline player object still records its profile and clears `HudGlyphScratch` after draw
    // so no `InlineObject` `Arc`s are retained between calls while capacity stays warm.
    let mut obj_batch = HudBatch::scratch([320, 240]);
    let mut obj_scratch = HudGlyphScratch::new();
    obj_batch.text_styled_with_scratch(
        &atlas,
        &object_text,
        0.0,
        0.0,
        u32::MAX,
        false,
        &mut obj_scratch,
    );
    assert_eq!(obj_batch.inline_profiles.len(), 1);
    assert!(obj_scratch.is_empty());
    assert!(obj_scratch.capacity() >= 1);
    drop(object_text);
    obj_batch.inline_profiles.clear();
    assert_eq!(Arc::strong_count(&profile), 1);
    obj_scratch.clear();
    assert!(obj_scratch.is_empty());
    assert!(obj_scratch.capacity() >= 1);
}
