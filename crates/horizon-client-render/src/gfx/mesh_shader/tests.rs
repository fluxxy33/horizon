use super::*;

#[test]
fn mesh_dispatch_capacity_applies_per_page() {
    assert!(pages_fit_dispatch([512].into_iter(), 2, 1024));
    assert!(!pages_fit_dispatch([1025].into_iter(), 1, 1024));
    assert!(pages_fit_dispatch([512, 512].into_iter(), 2, 1024));
}

#[test]
fn mesh_dispatch_must_fit_a_frame() {
    let limits = |dim, total| wgpu::Limits {
        max_mesh_workgroups_per_dimension: dim,
        max_mesh_workgroup_total_count: total,
        ..Default::default()
    };
    // Metal Apple7/Apple8 (M1/M2): 1024 per draw drops all but 1024 slices of a frame (#24141).
    assert_eq!(mesh_dispatch_capacity(&limits(1024, 1024)), 1024);
    assert!(!dispatch_fits_frame(&limits(1024, 1024)));
    // Metal Apple9 (2^20): x = 65 535 (dimension clamp), y = 2^20 / 65 535 = 16.
    assert_eq!(
        mesh_dispatch_capacity(&limits(1 << 20, 1 << 20)),
        65_535 * 16
    );
    assert!(dispatch_fits_frame(&limits(1 << 20, 1 << 20)));
    // Desktop Vulkan/D3D12: 65 535 per dimension, 2^22 total.
    // x = 65 535, y = floor(2^22 / 65 535) = 64.
    assert_eq!(
        mesh_dispatch_capacity(&limits(65_535, 1 << 22)),
        65_535 * 64
    );
    assert!(dispatch_fits_frame(&limits(65_535, 1 << 22)));
    // Total below the dimension limit caps x and leaves one row.
    assert_eq!(mesh_dispatch_capacity(&limits(65_535, 4096)), 4096);
    // A device that reports no mesh limits is treated as one workgroup.
    assert_eq!(mesh_dispatch_capacity(&limits(0, 0)), 1);
}

fn validate_wgsl(label: &str, source: &str) -> naga::Module {
    let module = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|e| panic!("{label} WGSL parse failed:\n{}", e.emit_to_string(source)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| panic!("{label} naga validation failed: {e}"));
    module
}

#[test]
fn mesh_shader_switch_resolution() {
    use crate::graphics::TerrainPipelineMode;
    let os = |v: &str| Some(std::ffi::OsString::from(v));
    assert_eq!(resolve(None), Switch::Off);
    assert_eq!(resolve(os("1").as_deref()), Switch::On);
    assert_eq!(resolve(os("mesh").as_deref()), Switch::On);
    assert_eq!(resolve(os("auto").as_deref()), Switch::Auto);
    assert_eq!(resolve(os("0").as_deref()), Switch::Off);
    assert_eq!(resolve(os("mdi").as_deref()), Switch::Off);
    assert_eq!(resolve(os("true").as_deref()), Switch::Off);
    assert_eq!(resolve(os("").as_deref()), Switch::Off);

    // Player setting applies when env var is unset; env var overrides setting.
    assert_eq!(resolve_with(None, TerrainPipelineMode::Mdi), Switch::Off);
    assert_eq!(resolve_with(None, TerrainPipelineMode::Auto), Switch::Auto);
    assert_eq!(resolve_with(None, TerrainPipelineMode::Mesh), Switch::On);
    assert_eq!(
        resolve_with(os("0").as_deref(), TerrainPipelineMode::Mesh),
        Switch::Off
    );
    assert_eq!(
        resolve_with(os("1").as_deref(), TerrainPipelineMode::Mdi),
        Switch::On
    );
}

#[test]
fn mesh_shader_only_when_asked_and_offered() {
    let all = wgpu::Features::all();
    assert_eq!(pick(true, all), MESH_SHADER);
    assert!(pick(false, all).is_empty());
    assert!(pick(true, all - MESH_SHADER).is_empty());
    assert!(!experimental(wgpu::Features::empty()).is_enabled());
    assert!(experimental(MESH_SHADER).is_enabled());
}

#[test]
fn expand_mesh_wgsl_is_byte_for_byte_identical_for_all_tunable_configs() {
    let template = include_str!("../../terrain_mesh.wgsl");
    let legacy_template = template
        .replace("@binding($MESH_BINDING_BASE+2)", "@binding(2)")
        .replace("@binding($MESH_BINDING_BASE+1)", "@binding(1)")
        .replace("@binding($MESH_BINDING_BASE)", "@binding(0)");
    assert!(
        !legacy_template.contains("$MESH_BINDING_BASE"),
        "legacy reference template must have all binding tokens resolved"
    );

    let legacy_expand = |src: &str, cfg: MeshShaderConfig| -> String {
        let cull_field = if cfg.primitive_cull {
            "@builtin(cull_primitive) cull: bool,"
        } else {
            ""
        };
        src.replace("$SLICE_QUADS", &format!("{}u", cfg.slice_quads))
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
    };

    let mut tested = 0usize;
    for sq in [8u32, 16, 32] {
        for wg in [16u32, 32, 64] {
            for cull in [false, true] {
                let cfg = MeshShaderConfig::with_params(sq, wg, cull);
                if !cfg.is_valid() {
                    continue;
                }
                tested += 1;
                let actual = expand_mesh_wgsl(template, cfg);
                let expected = legacy_expand(&legacy_template, cfg);
                assert_eq!(
                    actual.as_bytes(),
                    expected.as_bytes(),
                    "expand_mesh_wgsl drifted for {}",
                    cfg.tag()
                );
                assert!(
                    !actual.contains('$'),
                    "unexpanded token left in {} output",
                    cfg.tag()
                );
                assert!(actual.contains("@group(2) @binding(0) var<storage, read> active_slices"));
                assert!(actual.contains("@group(2) @binding(1) var<uniform> mesh_draw"));
                assert!(actual.contains("@group(2) @binding(2) var<storage, read> draw_meta"));
            }
        }
    }
    assert_eq!(tested, 10, "expected all 10 valid tunable configs");

    // Non-zero binding base shifts all three @group(2) bindings and still validates.
    let shifted = "enable wgpu_mesh_shader;\n".to_owned()
        + &crate::gfx::terrain_shader()
        + &expand_mesh_wgsl_with_binding_base(template, MeshShaderConfig::default(), 3);
    assert!(shifted.contains("@group(2) @binding(3) var<storage, read> active_slices"));
    assert!(shifted.contains("@group(2) @binding(4) var<uniform> mesh_draw"));
    assert!(shifted.contains("@group(2) @binding(5) var<storage, read> draw_meta"));
    validate_wgsl("terrain_mesh_shifted_bindings", &shifted);
}

#[test]
fn mesh_frame_allowed_truth_table() {
    use crate::gfx::external::Capabilities;

    let base = MeshGateInputs {
        has_mesh_terrain: true,
        mesh_oom_backing_off: false,
        has_flat: true,
        visbuf_pages_fit: true,
        gpu_frame: false,
        world_warp: false,
        msaa_on: false,
        title: false,
        pack_terrain: false,
        terrain_looks: false,
        has_external: false,
        external_caps: None,
        has_mirror_plane: false,
        has_shadow_view: false,
        has_lods: false,
        cull_non_hiz_active: false,
        counters_frame: false,
    };
    assert!(mesh_frame_allowed(&base));

    // Post/sky/tonemap-only Horizon v0.2 pack (e.g. golden_hour) is allowed.
    let post_sky_tonemap_pack = MeshGateInputs {
        has_external: true,
        external_caps: Some(Capabilities {
            replaces_sky: true,
            tone_curve: true,
            ..Default::default()
        }),
        ..base
    };
    assert!(
        mesh_frame_allowed(&post_sky_tonemap_pack),
        "post/sky/tonemap-only v0.2 pack must be allowed on mesh path"
    );

    // v0.2 [material] pack that built valid mesh terrain pipelines is allowed.
    let material_mesh_pack = MeshGateInputs {
        has_external: true,
        external_caps: Some(Capabilities {
            material: true,
            mesh_terrain: true,
            ..Default::default()
        }),
        ..base
    };
    assert!(
        mesh_frame_allowed(&material_mesh_pack),
        "v0.2 [material] pack with mesh_terrain=true must be allowed on mesh path"
    );

    // v0.2 [shadow] pack: its shadow pass draws the CPU shadow list, not flat frames.
    let native_shadow_pack = MeshGateInputs {
        has_external: true,
        external_caps: Some(Capabilities {
            shadow: true,
            ..Default::default()
        }),
        has_shadow_view: true,
        ..base
    };
    assert!(
        mesh_frame_allowed(&native_shadow_pack),
        "v0.2 [shadow] pack must be allowed on mesh path"
    );
    let material_shadow_pack = MeshGateInputs {
        has_external: true,
        external_caps: Some(Capabilities {
            shadow: true,
            material: true,
            mesh_terrain: true,
            ..Default::default()
        }),
        has_shadow_view: true,
        ..base
    };
    assert!(
        mesh_frame_allowed(&material_shadow_pack),
        "v0.2 [material]+[shadow] pack with mesh_terrain=true must be allowed on mesh path"
    );

    let blocked_cases: &[(&str, fn(&mut MeshGateInputs))] = &[
        ("no mesh_terrain", |g| g.has_mesh_terrain = false),
        ("oom backoff", |g| g.mesh_oom_backing_off = true),
        ("no flat", |g| g.has_flat = false),
        ("visbuf pages overflow", |g| g.visbuf_pages_fit = false),
        ("gpu_frame active", |g| g.gpu_frame = true),
        ("world_warp active", |g| g.world_warp = true),
        ("msaa_on", |g| g.msaa_on = true),
        ("title frame", |g| g.title = true),
        ("pack_terrain", |g| g.pack_terrain = true),
        ("terrain_looks", |g| g.terrain_looks = true),
        ("external pipeline without capabilities", |g| {
            g.has_external = true;
            g.external_caps = None;
        }),
        ("v0.2 [material] pack without mesh_terrain", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                material: true,
                mesh_terrain: false,
                ..Default::default()
            });
        }),
        (
            "v0.2 [material] pack with mesh_terrain + displacement",
            |g| {
                g.has_external = true;
                g.external_caps = Some(Capabilities {
                    material: true,
                    mesh_terrain: true,
                    displacement: true,
                    ..Default::default()
                });
            },
        ),
        ("v0.2 [material] pack with mesh_terrain + looks", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                material: true,
                mesh_terrain: true,
                looks: true,
                ..Default::default()
            });
        }),
        (
            "v0.2 [material] pack with mesh_terrain + water mirror",
            |g| {
                g.has_external = true;
                g.external_caps = Some(Capabilities {
                    material: true,
                    mesh_terrain: true,
                    reflection: true,
                    ..Default::default()
                });
                g.has_mirror_plane = true;
            },
        ),
        ("v0.2 [displacement] pack", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                displacement: true,
                ..Default::default()
            });
        }),
        ("v0.2 looks pack", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                looks: true,
                ..Default::default()
            });
        }),
        ("water mirror / reflection plane", |g| {
            g.has_mirror_plane = true;
        }),
        ("post/sky pack with active water mirror", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                reflection: true,
                replaces_sky: true,
                tone_curve: true,
                ..Default::default()
            });
            g.has_mirror_plane = true;
        }),
        ("shaders/ pack shadow_view", |g| g.has_shadow_view = true),
        ("v0.2 material pack with lods present", |g| {
            g.has_external = true;
            g.external_caps = Some(Capabilities {
                material: true,
                mesh_terrain: true,
                ..Default::default()
            });
            g.has_lods = true;
        }),
        ("non-Hi-Z cull override", |g| g.cull_non_hiz_active = true),
        ("counters_frame", |g| g.counters_frame = true),
    ];
    for (label, mutate) in blocked_cases {
        let mut inputs = base;
        mutate(&mut inputs);
        assert!(
            !mesh_frame_allowed(&inputs),
            "expected mesh_frame_allowed=false for {label}"
        );
    }
    // Vanilla and post-only frames allow far-terrain LODs alongside hardware mesh shaders.
    let mut vanilla_lods = base;
    vanilla_lods.has_lods = true;
    assert!(mesh_frame_allowed(&vanilla_lods));
}

#[test]
fn direct_mesh_vis_and_cull_shaders_validate_for_16_and_32_slices() {
    use naga::ShaderStage::{Compute, Fragment, Mesh, Task};
    let has_entry = |module: &naga::Module, name: &str, stage| {
        module
            .entry_points
            .iter()
            .any(|ep| ep.name == name && ep.stage == stage)
    };
    for slice_quads in [16u32, 32u32] {
        let cfg = MeshShaderConfig::new(slice_quads);
        let mesh_mod = validate_wgsl("terrain_mesh", &shader_with(cfg));
        assert!(
            !mesh_mod.entry_points.iter().any(|ep| ep.stage == Task),
            "direct mesh pipeline must have no task stage"
        );
        assert!(has_entry(&mesh_mod, "ms_terrain", Mesh));

        let vis_mod = validate_wgsl("terrain_vis_mesh", &vis_shader_with(cfg));
        assert!(has_entry(&vis_mod, "ms_vis_opaque", Mesh));
        assert!(has_entry(&vis_mod, "ms_vis_cutout", Mesh));
        assert!(has_entry(&vis_mod, "fs_vis_mesh_id", Fragment));
        assert!(has_entry(&vis_mod, "fs_vis_mesh_cutout", Fragment));

        let cull_mod = validate_wgsl("terrain_mesh_cull", &cull_shader_with(cfg));
        for ep in [
            "cs_cull_meshlets_phase1",
            "cs_finalize_meshlets",
            "cs_scan_cutout_blocks",
            "cs_scan_cutout_block_sums",
            "cs_scatter_slices",
            "cs_reset_phase2",
            "cs_hiz_test_meshlets",
        ] {
            assert!(
                has_entry(&cull_mod, ep, Compute),
                "missing compute entry point {ep}"
            );
        }
    }
}

#[test]
fn dispatch_2d_splits_large_counts_safely() {
    assert_eq!(dispatch_2d(0, 65_535, 4_194_304), (0, 1, 1));
    assert_eq!(dispatch_2d(1, 65_535, 4_194_304), (1, 1, 1));
    assert_eq!(dispatch_2d(65_535, 65_535, 4_194_304), (65_535, 1, 1));
    assert_eq!(dispatch_2d(65_536, 65_535, 4_194_304), (65_535, 2, 1));
    assert_eq!(dispatch_2d(131_071, 65_535, 4_194_304), (65_535, 3, 1));
    // Respects max_total cap when total exceeds hardware total limit.
    let (x, y, z) = dispatch_2d(10_000_000, 65_535, 262_140);
    assert_eq!((x, y, z), (65_535, 4, 1));
    assert!(u64::from(x) * u64::from(y) <= 262_140);

    // Regression: max_total < max_dim must clamp wg_x to max_total so wg_x * wg_y <= max_total.
    assert_eq!(dispatch_2d(2_000, 65_535, 1_000), (1_000, 1, 1));
    assert_eq!(dispatch_2d(500, 65_535, 1_000), (500, 1, 1));
    assert_eq!(dispatch_2d(100, 64, 10), (10, 1, 1));
    assert_eq!(dispatch_2d(100, 0, 0), (1, 1, 1));

    // Exhaustive grid covering small/boundary/large (total, max_dim, max_total) triples,
    // including max_total < max_dim, max_total == max_dim, and max_total > max_dim.
    let totals = [
        0u32, 1, 2, 3, 7, 8, 9, 15, 16, 17, 63, 64, 65, 255, 256, 1_000, 65_535, 65_536, 131_071,
        4_194_304, 10_000_000,
    ];
    let dims = [1u32, 2, 7, 8, 16, 64, 1_000, 65_535];
    let max_totals = [
        1u32, 2, 5, 8, 15, 16, 32, 64, 256, 1_000, 65_535, 262_140, 4_194_304,
    ];
    for &max_dim in &dims {
        for &max_total in &max_totals {
            for &total in &totals {
                let (wg_x, wg_y, wg_z) = dispatch_2d(total, max_dim, max_total);
                assert_eq!(wg_z, 1);
                if total == 0 {
                    assert_eq!((wg_x, wg_y), (0, 1));
                    continue;
                }
                assert!(
                    wg_x >= 1 && wg_x <= max_dim,
                    "wg_x={wg_x} out of 1..={max_dim} for ({total}, {max_dim}, {max_total})"
                );
                assert!(
                    wg_y >= 1 && wg_y <= max_dim,
                    "wg_y={wg_y} out of 1..={max_dim} for ({total}, {max_dim}, {max_total})"
                );
                let dispatched = u64::from(wg_x) * u64::from(wg_y);
                assert!(
                    dispatched <= u64::from(max_total),
                    "wg_x*wg_y={dispatched} > max_total={max_total} for ({total}, {max_dim}, {max_total})"
                );
                // Must cover all slices whenever total fits in a single row or a full 2D grid
                // whose rounded-up workgroup count fits within max_total and max_dim^2.
                if total <= max_dim.min(max_total) {
                    assert_eq!(
                        (wg_x, wg_y),
                        (total, 1),
                        "single-row dispatch mismatch for ({total}, {max_dim}, {max_total})"
                    );
                } else if u64::from(total) <= u64::from(max_total)
                    && u64::from(max_dim) * u64::from(max_dim) >= u64::from(total)
                    && u64::from(total.div_ceil(wg_x)) * u64::from(wg_x) <= u64::from(max_total)
                {
                    assert!(
                        dispatched >= u64::from(total),
                        "dispatch {wg_x}x{wg_y}={dispatched} under-covers total={total} for ({total}, {max_dim}, {max_total})"
                    );
                }
            }
        }
    }
}

#[test]
fn teleport_threshold_allows_fast_flight_and_resets_on_teleport() {
    assert_eq!(TELEPORT_DIST_SQ, 64.0 * 64.0);
    let origin = glam::DVec3::ZERO;
    // First frame (no previous camera) always resets temporal history.
    assert!(is_teleport(None, origin));
    // Fast creative / elytra flight (< 64 blocks in a single frame) must NOT reset history.
    assert!(!is_teleport(Some(origin), glam::DVec3::new(16.0, 0.0, 0.0)));
    assert!(!is_teleport(
        Some(origin),
        glam::DVec3::new(32.0, 16.0, 0.0)
    ));
    assert!(!is_teleport(Some(origin), glam::DVec3::new(63.9, 0.0, 0.0)));
    assert!(!is_teleport(Some(origin), glam::DVec3::new(64.0, 0.0, 0.0)));
    // Genuine teleport (> 64 blocks in a single frame) resets history.
    assert!(is_teleport(Some(origin), glam::DVec3::new(64.1, 0.0, 0.0)));
    assert!(is_teleport(
        Some(origin),
        glam::DVec3::new(40.0, 40.0, 40.0)
    ));
}

#[test]
fn four_band_compaction_and_seen_bitset_sizing() {
    assert_eq!(band_for_distance_sq(false, 10.0 * 10.0), 0);
    assert_eq!(band_for_distance_sq(false, 63.9 * 63.9), 0);
    assert_eq!(band_for_distance_sq(false, 64.0 * 64.0), 1);
    assert_eq!(band_for_distance_sq(false, 128.0 * 128.0), 2);
    assert_eq!(band_for_distance_sq(false, 256.0 * 256.0), 3);
    assert_eq!(band_for_distance_sq(true, 1.0), 4);
    assert_eq!(band_for_distance_sq(true, 500.0 * 500.0), 4);

    assert_eq!(seen_bitset_words(0), 1);
    assert_eq!(seen_bitset_words(1), 1);
    assert_eq!(seen_bitset_words(32), 1);
    assert_eq!(seen_bitset_words(33), 2);
    assert_eq!(seen_bitset_words(100_000), 3125);

    assert_eq!(meshlet_slices_for(0, 32), 0);
    assert_eq!(meshlet_slices_for(32, 32), 1);
    assert_eq!(meshlet_slices_for(33, 32), 2);
    assert_eq!(meshlet_slices_for(64, 16), 4);
    assert_eq!(meshlet_slices_for(17, 16), 2);
}

#[test]
fn sub_aabb_frustum_and_bucket_culling() {
    let meshlet = |bucket, sub_aabb| MeshletDesc::new(0, 40, bucket, 0, 0, sub_aabb);
    let box_aabb = [8, 4, 2, 12, 8, 6];
    assert!(meshlet_facing(&meshlet(0, box_aabb), [9.0, 0.0, 0.0], 0.0));
    assert!(!meshlet_facing(&meshlet(0, box_aabb), [7.5, 0.0, 0.0], 0.0));
    assert!(meshlet_facing(&meshlet(3, box_aabb), [0.0, 5.0, 0.0], 0.0));
    assert!(!meshlet_facing(&meshlet(3, box_aabb), [0.0, 3.5, 0.0], 0.0));
    assert!(meshlet_facing(&meshlet(6, box_aabb), [0.0, 20.0, 0.0], 7.0));
    assert!(!meshlet_facing(
        &meshlet(6, box_aabb),
        [0.0, 20.0, 0.0],
        9.0
    ));

    let planes = [
        [1.0, 0.0, 0.0, -6.0],
        [-1.0, 0.0, 0.0, 20.0],
        [0.0, 1.0, 0.0, 20.0],
        [0.0, -1.0, 0.0, 20.0],
        [0.0, 0.0, 1.0, 20.0],
        [0.0, 0.0, -1.0, 20.0],
    ];
    assert!(meshlet_in_frustum(
        &meshlet(2, [8, 0, 0, 12, 4, 4]),
        [0.0; 3],
        &planes
    ));
    assert!(!meshlet_in_frustum(
        &meshlet(2, [0, 0, 0, 4, 4, 4]),
        [0.0; 3],
        &planes
    ));
}

#[test]
fn meshlet_table_stages_rebased_gpu_meshlets_per_page() {
    use crate::mesher::packed::PACKED_BASE;

    let mut table = MeshletTable::new();
    let m0 = MeshletDesc::new(0, 16, 2, 0, 0, [0, 0, 0, 4, 4, 4]);
    let m1 = MeshletDesc::new(16, 24, 3, MeshletDesc::FLAG_CUTOUT, 10, [4, 4, 4, 8, 8, 8]);
    let base_a = PACKED_BASE + 4 * 100;
    let base_b = PACKED_BASE + 4 * 400;
    let base_c = PACKED_BASE + 4 * 200;

    table.insert_section(0, base_b, &[m0]);
    table.insert_section(0, base_a, &[m0, m1]);
    table.insert_section(1, base_c, &[m1]);

    let (rebuilt_p0, staged_p0) = table.stage_page(0);
    assert!(rebuilt_p0);
    assert_eq!(
        staged_p0,
        &[m0.to_gpu(base_a), m1.to_gpu(base_a), m0.to_gpu(base_b)]
    );
    assert!(!table.stage_page(0).0);

    table.relocate_section(0, base_b, 1, base_c + 400);
    assert_eq!(table.page_count(0), 2);
    assert_eq!(table.page_count(1), 2);
    table.clear();
    assert_eq!(table.page_count(0), 0);
}

fn mesh_shader_adapter() -> Option<wgpu::Adapter> {
    let instance = crate::gfx::test_gpu::instance();
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()))
        .into_iter()
        .find(|adapter| adapter.features().contains(MESH_SHADER));
    if adapter.is_none() {
        crate::gfx::test_gpu::skip_or_fail("no adapter with EXPERIMENTAL_MESH_SHADER");
    }
    adapter
}

fn open_mesh_device(adapter: &wgpu::Adapter, label: &str) -> Option<(wgpu::Device, wgpu::Queue)> {
    let desc = wgpu::DeviceDescriptor {
        label: Some(label),
        required_features: MESH_SHADER,
        required_limits: adapter.limits(),
        experimental_features: horizon_hdr::experimental_features(),
        ..Default::default()
    };
    crate::gfx::test_gpu::request_device(adapter, &desc)
}

fn read_buffer_u32(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    buf: &wgpu::Buffer,
    words: usize,
) -> Vec<u32> {
    let bytes = (words * 4) as u64;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh test readback"),
        size: bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(buf, 0, &staging, 0, bytes);
    queue.submit([enc.finish()]);
    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().unwrap().unwrap();
    let data = slice.get_mapped_range().unwrap();
    let out: Vec<u32> = bytemuck::cast_slice(&data).to_vec();
    drop(data);
    staging.unmap();
    out
}

#[test]
fn without_mesh_shaders_there_is_no_store() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some((_adapter, device, _queue)) = crate::gfx::test_gpu::optional_device() else {
        return;
    };
    assert!(!on(&device));
    assert!(new_store(&device, None, MeshShaderConfig::default()).is_none());
}

#[test]
fn direct_mesh_pipeline_and_hiz_occlusion_hardware_parity() {
    use crate::mesher::packed::{PACKED_BASE, layout};
    use crate::mesher::{OPAQUE_LAYER, TerrainVertex, UV_STEPS, meshlet::build_section_meshlets};

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = mesh_shader_adapter() else {
        return;
    };
    let Some((device, queue)) = open_mesh_device(&adapter, "Direct mesh + Hi-Z parity test") else {
        return;
    };
    let color_format = wgpu::TextureFormat::Rgba8Unorm;
    let depth_format = wgpu::TextureFormat::Depth32Float;
    let mut cull =
        crate::gfx::cull::Cull::new(&device, color_format, crate::gfx::cull::DepthTest::Compute)
            .expect("compute Hi-Z cull available on mesh shader adapter");
    let hiz_layout = cull.hiz_read_layout().expect("Hi-Z read layout");

    let g0_layout = group0_layout(&device);
    let g1_layout = group1_layout(&device);
    let mut terrain = MeshTerrain::new_with_config(
        &device,
        &g0_layout,
        &g1_layout,
        Some(hiz_layout),
        (color_format, false),
        &[("SPRITE_ARRAYS", 1.0), ("SPRITE_SPLIT", 2048.0)],
        false,
        MeshShaderConfig::default().with_hiz(true),
    )
    .expect("MeshTerrain initialized");
    assert!(terrain.uses_hiz());

    // Camera at origin looking -Y with -Z as up (FOV 90 deg, aspect 1.0).
    let proj = crate::gfx::world_projection(90.0, 1.0, 256.0);
    let view = glam::Mat4::look_at_rh(glam::Vec3::ZERO, glam::Vec3::NEG_Y, glam::Vec3::NEG_Z);
    let view_proj = proj * view;
    let frustum = crate::gfx::Frustum::from_view_projection(view_proj);
    let planes = frustum.planes().map(|p| p.to_array());

    let mut globals: crate::gfx::Globals = bytemuck::Zeroable::zeroed();
    globals.view_proj = view_proj.to_cols_array_2d();
    globals.fog = [1000.0, 2000.0, 1000.0, 2000.0];
    globals.filtering = [0.0, 16.0, 0.0, 0.0];
    globals.world_view = [1.0, 0.0, 0.0, 0.0];
    let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh test globals"),
        size: std::mem::size_of::<crate::gfx::Globals>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&globals_buf, 0, bytemuck::bytes_of(&globals));

    let make_white = |label: &str, layers: u32| {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        for z in 0..layers {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: 0, z },
                    aspect: wgpu::TextureAspect::All,
                },
                &[255, 255, 255, 255],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4),
                    rows_per_image: Some(1),
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
        tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(if layers > 1 {
                wgpu::TextureViewDimension::D2Array
            } else {
                wgpu::TextureViewDimension::D2
            }),
            ..Default::default()
        })
    };
    let sprite_view = make_white("sprites", 2);
    let sprite_views: [wgpu::TextureView; 8] = std::array::from_fn(|_| sprite_view.clone());
    let lightmap_view = make_white("lightmap", 1);
    let emission_view = make_white("emission", 1);
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
    let group0 = crate::gfx::terrain_group(
        &device,
        "Mesh test group0",
        &g0_layout,
        &globals_buf,
        &sprite_views,
        &sampler,
        &lightmap_view,
        &sampler,
        &emission_view,
    );

    // Two sections on page 0:
    // - Near occluder section at origin [-8, -10, -8] (y=-8, dist=8 < 24 -> always Phase 1)
    //   filling the full screen with opaque RED.
    // - Far occluded section at origin [-8, -60, -8] (y=-58, dist=58 > 24) behind the red wall
    //   with opaque GREEN.
    let make_wall = |layer: u16, color: u32| -> Vec<TerrainVertex> {
        let mut verts = Vec::new();
        for gx in 0..16 {
            for gz in 0..16 {
                let x = gx as f32;
                let z = gz as f32;
                let v = |dx, dz| TerrainVertex {
                    pos: [x + dx, 2.0, z + dz],
                    uv: [0, 0],
                    layer,
                    light: 0xF0F0,
                    color,
                };
                verts.extend_from_slice(&[v(0.0, 0.0), v(0.0, 1.0), v(1.0, 1.0), v(1.0, 0.0)]);
            }
        }
        verts
    };

    let mut near_solid = make_wall(OPAQUE_LAYER, 0xFF00_00FF); // RED
    let mut near_tints = vec![0xFF_0000; 256];
    let near_sides = crate::mesher::sort_tinted(&mut near_solid, &mut near_tints);
    let near_packed = layout(&near_solid, &near_tints);
    let near_meshlets = build_section_meshlets(&near_sides, &near_solid, &near_packed);

    let mut far_solid = make_wall(OPAQUE_LAYER, 0xFF00_FF00); // GREEN
    let mut far_tints = vec![0x00_FF00; 256];
    let far_sides = crate::mesher::sort_tinted(&mut far_solid, &mut far_tints);
    let far_packed = layout(&far_solid, &far_tints);
    let far_meshlets = build_section_meshlets(&far_sides, &far_solid, &far_packed);

    // Place near at slot 0 (block 0..), far at slot 512 (block 8..).
    let near_slot = 0u32;
    let far_slot = 512u32;
    let total_slots = (far_slot as usize) + far_packed.len().max(64);
    let mut arena_words = vec![[0u32; 6]; total_slots];
    arena_words[..near_packed.len()].copy_from_slice(&near_packed);
    arena_words[far_slot as usize..far_slot as usize + far_packed.len()]
        .copy_from_slice(&far_packed);
    let arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Test arena page 0"),
        size: (arena_words.len() * 24) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&arena_buf, 0, bytemuck::cast_slice(&arena_words));

    let mut block_slots = vec![0u32; total_slots.div_ceil(64).max(16)];
    for slot in block_slots.iter_mut().take(near_packed.len().div_ceil(64)) {
        *slot = 1;
    }
    let far_start_blk = far_slot as usize / 64;
    let far_end_blk = (far_slot as usize + far_packed.len()).div_ceil(64);
    for slot in &mut block_slots[far_start_blk..far_end_blk] {
        *slot = 2;
    }
    let origins: [[f32; 4]; 3] = [
        [0.0, 0.0, 0.0, 0.0],
        [-8.0, -10.0, -8.0, 1.0 / UV_STEPS],
        [-8.0, -60.0, -8.0, 1.0 / UV_STEPS],
    ];
    let block_slots_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Test block_slots"),
        size: (block_slots.len() * 4) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&block_slots_buf, 0, bytemuck::cast_slice(&block_slots));
    let origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Test slot_origins"),
        size: std::mem::size_of_val(&origins) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&origins_buf, 0, bytemuck::cast_slice(&origins));
    let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Test group1"),
        layout: &g1_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: block_slots_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: origins_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: crate::gfx::flat::ARENA_BINDING,
                resource: arena_buf.as_entire_binding(),
            },
        ],
    });
    let mut uploads = crate::gfx::upload::Uploads::new(&device);

    terrain
        .store
        .insert_section(0, PACKED_BASE + near_slot * 4, &near_meshlets);
    terrain
        .store
        .insert_section(0, PACKED_BASE + far_slot * 4, &far_meshlets);

    let size = wgpu::Extent3d {
        width: 64,
        height: 64,
        depth_or_array_layers: 1,
    };
    let color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Test color"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: color_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let color_view = color_tex.create_view(&Default::default());
    let vis_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Test vis IDs"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: crate::gfx::visbuffer::IDS,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let vis_view = vis_tex.create_view(&Default::default());
    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Test depth"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: depth_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let depth_view = depth_tex.create_view(&Default::default());
    cull.bind_depth(&device, &depth_view);

    // Run 9 frames so the 1/8th periodic retest retires all occluded far meshlets in `seen_bits`.
    let cam = glam::DVec3::ZERO;
    for _ in 0..9 {
        let mut enc = device.create_command_encoder(&Default::default());
        let calls = terrain.store.prepare_gpu_cull_pages(
            &device,
            &mut uploads,
            &mut enc,
            |p| (p == 0).then_some(&group1),
            cam,
            planes,
            view_proj.to_cols_array_2d(),
            [0.0; 4],
            [64.0, 64.0],
            false,
            true,
            None,
        );
        assert_eq!(calls, Some(2));
        {
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Phase 1 color"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            rpass.set_bind_group(0, &group0, &[]);
            terrain.draw_passes(
                &mut rpass,
                |p| (p == 0).then_some(&group1),
                &terrain.opaque_plain,
                &terrain.cutout_plain,
            );
        }
        cull.build_hiz(&mut enc, None);
        let hiz = cull.hiz_read_group().expect("hiz read group");
        terrain
            .store
            .run_phase2_hiz(&mut enc, |p| (p == 0).then_some(&group1), hiz, None);
        {
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Phase 2 color"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            rpass.set_bind_group(0, &group0, &[]);
            terrain.draw_passes(
                &mut rpass,
                |p| (p == 0).then_some(&group1),
                &terrain.opaque_plain,
                &terrain.cutout_plain,
            );
        }
        uploads.finish(&enc);
        queue.submit([enc.finish()]);
    }

    // Verify Phase 2 state drew 0 slices (far wall completely occluded by near wall!).
    let pg = &terrain.store.gpu_pages[&0];
    let state = read_buffer_u32(&device, &queue, &pg.state, INDIRECT_STATE_WORDS);
    assert_eq!(
        state[3], 0,
        "far wall behind full-screen near wall must be 100% Hi-Z occluded (state={state:?})"
    );
    // Verify far meshlets were retired (bit = 0) in `seen_bits`.
    let seen = read_buffer_u32(&device, &queue, &pg.seen_bits, pg.seen_words);
    let far_start = near_meshlets.len();
    for idx in far_start..far_start + far_meshlets.len() {
        let bit = (seen[idx >> 5] >> (idx & 31)) & 1;
        assert_eq!(
            bit, 0,
            "occluded far meshlet {idx} must be retired in seen_bits"
        );
    }

    // Verify color output is solid RED (near wall) and visbuffer IDs with @per_primitive match!
    let mut enc = device.create_command_encoder(&Default::default());
    let calls = terrain.store.prepare_gpu_cull_pages(
        &device,
        &mut uploads,
        &mut enc,
        |p| (p == 0).then_some(&group1),
        cam,
        planes,
        view_proj.to_cols_array_2d(),
        [0.0; 4],
        [64.0, 64.0],
        false,
        false,
        None,
    );
    assert_eq!(calls, Some(2));
    {
        let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Visbuffer ID pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &vis_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        rpass.set_bind_group(0, &group0, &[]);
        terrain.draw_passes(
            &mut rpass,
            |p| (p == 0).then_some(&group1),
            &terrain.vis_opaque,
            &terrain.vis_cutout,
        );
    }
    let vis_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Vis readback"),
        size: 64 * 256,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let color_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Color readback"),
        size: 64 * 256,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    enc.copy_texture_to_buffer(
        vis_tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &vis_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(64),
            },
        },
        size,
    );
    enc.copy_texture_to_buffer(
        color_tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &color_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(64),
            },
        },
        size,
    );
    uploads.finish(&enc);
    queue.submit([enc.finish()]);

    let read_tex = |buf: &wgpu::Buffer| {
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range().unwrap().to_vec();
        buf.unmap();
        bytes
    };
    let color_bytes = read_tex(&color_buf);
    let center_px = &color_bytes[32 * 256 + 32 * 4..32 * 256 + 32 * 4 + 4];
    assert_eq!(
        center_px,
        &[255, 0, 0, 255],
        "center pixel must be near RED wall"
    );

    let vis_bytes = read_tex(&vis_buf);
    let vis_id = u32::from_le_bytes(
        vis_bytes[32 * 256 + 32 * 4..32 * 256 + 32 * 4 + 4]
            .try_into()
            .unwrap(),
    );
    assert_ne!(
        vis_id, 0,
        "visbuffer center pixel must have a valid @per_primitive quad ID"
    );
    assert_eq!(
        vis_id & 0xC000_0000,
        0xC000_0000,
        "packed page-0 visbuffer ID flag bits"
    );
    assert!(
        (vis_id & 0x00FF_FFFF) < near_packed.len() as u32,
        "visbuffer ID must belong to near wall"
    );
}

#[test]
fn direct_mesh_full_framebuffer_and_visbuffer_hardware_parity() {
    use crate::mesher::packed::{FULL, PACKED_BASE, layout};
    use crate::mesher::{OPAQUE_LAYER, TerrainVertex, UV_STEPS, meshlet::build_section_meshlets};

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = mesh_shader_adapter() else {
        return;
    };
    let Some((device, queue)) = open_mesh_device(&adapter, "Direct mesh full parity test") else {
        return;
    };
    let color_format = wgpu::TextureFormat::Rgba8Unorm;
    let depth_format = wgpu::TextureFormat::Depth32Float;
    let g0_layout = group0_layout(&device);
    let g1_layout = group1_layout(&device);
    let sprite_consts: &[(&str, f64)] = &[("SPRITE_ARRAYS", 1.0), ("SPRITE_SPLIT", 2048.0)];
    let frame_consts = crate::gfx::linear_blend::frame_constants(color_format, false);
    let mut plain_consts = Vec::with_capacity(sprite_consts.len() + frame_consts.len() + 1);
    plain_consts.extend_from_slice(sprite_consts);
    plain_consts.push(("HDR_LIGHTING", 0.0));
    plain_consts.extend_from_slice(&frame_consts);

    // Reference vertex-shader terrain & visbuffer pipelines for exact full-framebuffer parity.
    let ref_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Mesh parity reference layout"),
        bind_group_layouts: &[Some(&g0_layout), Some(&g1_layout)],
        ..Default::default()
    });
    let terrain_ref_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Terrain vertex reference shader"),
        source: wgpu::ShaderSource::Wgsl(crate::gfx::terrain_shader().into()),
    });
    let vis_ref_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Visbuffer vertex reference shader"),
        source: wgpu::ShaderSource::Wgsl(
            (crate::gfx::terrain_shader() + include_str!("../../visbuffer.wgsl")).into(),
        ),
    });
    let make_ref_pipe =
        |module: &wgpu::ShaderModule, vs: &str, fs: &str, target_format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(&ref_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: depth_format,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &plain_consts,
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
    let ref_opaque = make_ref_pipe(
        &terrain_ref_mod,
        "vs_section_flat_opaque",
        "fs_opaque",
        color_format,
    );
    let ref_cutout = make_ref_pipe(
        &terrain_ref_mod,
        "vs_section_flat_cutout",
        "fs_solid",
        color_format,
    );
    let ref_vis_opaque = make_ref_pipe(
        &vis_ref_mod,
        "vs_vis_opaque",
        "fs_vis_id",
        crate::gfx::visbuffer::IDS,
    );
    let ref_vis_cutout = make_ref_pipe(
        &vis_ref_mod,
        "vs_vis_cutout",
        "fs_vis_cutout",
        crate::gfx::visbuffer::IDS,
    );

    // Shared quad index buffer for the vertex-shader reference passes.
    let mut quad_indices = Vec::with_capacity(256 * 6);
    for q in 0..256u32 {
        let b = q * 4;
        quad_indices.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    }
    let index_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh parity quad indices"),
        size: (quad_indices.len() * 4) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&index_buf, 0, bytemuck::cast_slice(&quad_indices));

    // Camera at origin looking -Y with -Z up (FOV 90 deg, aspect 1.0):
    // at world y = -8.0, visible frustum covers x in [-8, +8], z in [-8, +8].
    let proj = crate::gfx::world_projection(90.0, 1.0, 256.0);
    let view = glam::Mat4::look_at_rh(glam::Vec3::ZERO, glam::Vec3::NEG_Y, glam::Vec3::NEG_Z);
    let view_proj = proj * view;
    let frustum = crate::gfx::Frustum::from_view_projection(view_proj);
    let planes = frustum.planes().map(|p| p.to_array());

    let mut globals: crate::gfx::Globals = bytemuck::Zeroable::zeroed();
    globals.view_proj = view_proj.to_cols_array_2d();
    globals.fog = [1000.0, 2000.0, 1000.0, 2000.0];
    globals.filtering = [0.0, 16.0, 0.0, 0.0];
    globals.world_view = [1.0, 0.0, 0.0, 0.0];
    let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh parity globals"),
        size: std::mem::size_of::<crate::gfx::Globals>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&globals_buf, 0, bytemuck::bytes_of(&globals));

    // 2x2 sprite array with 2 layers:
    // - layer 0: solid white (alpha = 255)
    // - layer 1: 2x2 alpha checkerboard (50% opaque, 50% alpha = 0 for cutout discard parity)
    let sprite_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Mesh parity sprites"),
        size: wgpu::Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let solid_2x2: [u8; 16] = [255; 16];
    #[rustfmt::skip]
    let checker_2x2: [u8; 16] = [
        255, 255, 255, 255,   0,   0,   0,   0,
          0,   0,   0,   0, 255, 255, 255, 255,
    ];
    for (z, pixels) in [(0u32, &solid_2x2), (1u32, &checker_2x2)] {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &sprite_tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z },
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: Some(2),
            },
            wgpu::Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
        );
    }
    let sprite_view = sprite_tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let sprite_views: [wgpu::TextureView; 8] = std::array::from_fn(|_| sprite_view.clone());

    let make_1x1_white = |label: &str| {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[255, 255, 255, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        tex.create_view(&Default::default())
    };
    let lightmap_view = make_1x1_white("Mesh parity lightmap");
    let emission_view = make_1x1_white("Mesh parity emission");
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
    let group0 = crate::gfx::terrain_group(
        &device,
        "Mesh parity group0",
        &g0_layout,
        &globals_buf,
        &sprite_views,
        &sampler,
        &lightmap_view,
        &sampler,
        &emission_view,
    );

    let uv_max = UV_STEPS as u16;
    let make_tile_quads = |layer: u16, color: u32, flip_winding: bool| -> Vec<TerrainVertex> {
        let mut verts = Vec::with_capacity(16 * 4);
        for gx in 0..4 {
            for gz in 0..4 {
                let x = gx as f32;
                let z = gz as f32;
                let v = |dx, dz, u, vv| TerrainVertex {
                    pos: [x + dx, 2.0, z + dz],
                    uv: [u, vv],
                    layer,
                    light: 0xF0F0,
                    color,
                };
                if flip_winding {
                    // -Y facing (bucket 6): back-facing to camera at y = 0.
                    verts.extend_from_slice(&[
                        v(0.0, 0.0, 0, 0),
                        v(1.0, 0.0, uv_max, 0),
                        v(1.0, 1.0, uv_max, uv_max),
                        v(0.0, 1.0, 0, uv_max),
                    ]);
                } else {
                    // +Y facing (bucket 3): front-facing to camera at y = 0.
                    verts.extend_from_slice(&[
                        v(0.0, 0.0, 0, 0),
                        v(0.0, 1.0, 0, uv_max),
                        v(1.0, 1.0, uv_max, uv_max),
                        v(1.0, 0.0, uv_max, 0),
                    ]);
                }
            }
        }
        verts
    };

    // --- Page 0 sections (non-overlapping 4x4 tiles at world y = -8.0) ---
    // A: Opaque packed at slot 0 (block 0), world x in [-8..-4], z in [-8..-4].
    let mut tile_a_solid = make_tile_quads(OPAQUE_LAYER, 0xFF00_00FF, false);
    let mut tile_a_tints = vec![0xFF_0000; 16];
    let tile_a_sides = crate::mesher::sort_tinted(&mut tile_a_solid, &mut tile_a_tints);
    let tile_a_packed = layout(&tile_a_solid, &tile_a_tints);
    let tile_a_meshlets = build_section_meshlets(&tile_a_sides, &tile_a_solid, &tile_a_packed);

    // B: Cutout packed (layer 1 checkerboard) at slot 64 (block 1: non-zero GRAIN=64),
    //    world x in [-4..0], z in [-8..-4], including a partial-block `RECT` cutout quad
    //    (replacing the last cube quad so tile B stays 16 quads = 1 slice at slice_quads=16).
    let mut tile_b_solid = make_tile_quads(1, 0xFF00_FF00, false);
    tile_b_solid.truncate(15 * 4);
    let rect_cutout = |x, z, u, vv, light| TerrainVertex {
        pos: [x, 2.5, z],
        uv: [u, vv],
        layer: 1,
        light,
        color: 0xFF88_EE44,
    };
    tile_b_solid.extend_from_slice(&[
        rect_cutout(0.25, 0.125, 0, 0, 0xF4D8),
        rect_cutout(0.25, 0.875, 0, uv_max, 0xE4C8),
        rect_cutout(0.75, 0.875, uv_max, uv_max, 0xD4B8),
        rect_cutout(0.75, 0.125, uv_max, 0, 0xC4A8),
    ]);
    let mut tile_b_tints = vec![0x00_FF00; 16];
    let tile_b_sides = crate::mesher::sort_tinted(&mut tile_b_solid, &mut tile_b_tints);
    let tile_b_packed = layout(&tile_b_solid, &tile_b_tints);
    assert!(
        tile_b_packed
            .iter()
            .any(|w| (w[5] & 0x4000_0000) != 0 && (w[5] & 0x8000_0000) == 0),
        "tile B must contain a RECT packed cutout quad"
    );
    let tile_b_meshlets = build_section_meshlets(&tile_b_sides, &tile_b_solid, &tile_b_packed);

    // C: Packed section containing compact cube quads, a partial-block `RECT` quad
    //    (1/16-grid slab face with shared colour and 16-bit light), AND a `FULL` spilled quad
    //    at slot 128 (block 2: non-zero GRAIN=64), world x in [0..4], z in [-8..-4].
    let mut tile_c_solid = Vec::with_capacity(10 * 4);
    for gx in 0..2 {
        for gz in 0..4 {
            let x = gx as f32;
            let z = gz as f32;
            let v = |dx, dz| TerrainVertex {
                pos: [x + dx, 2.0, z + dz],
                uv: [0, 0],
                layer: OPAQUE_LAYER,
                light: 0xF0F0,
                color: 0xFFFF_0000,
            };
            tile_c_solid.extend_from_slice(&[v(0.0, 0.0), v(0.0, 1.0), v(1.0, 1.0), v(1.0, 0.0)]);
        }
    }
    // Partial-block 1/16-grid slab top packs as a `RECT` record (`hi.z & 0x40000000 != 0`).
    let rect_opaque = |x, z, u, vv, light| TerrainVertex {
        pos: [x, 2.5, z],
        uv: [u, vv],
        layer: OPAQUE_LAYER,
        light,
        color: 0xFF33_99CC,
    };
    tile_c_solid.extend_from_slice(&[
        rect_opaque(0.25, 0.125, 0, 0, 0xF4D8),
        rect_opaque(0.25, 0.875, 0, uv_max, 0xE4C8),
        rect_opaque(0.75, 0.875, uv_max, uv_max, 0xD4B8),
        rect_opaque(0.75, 0.125, uv_max, 0, 0xC4A8),
    ]);
    // 2x4-block extent exceeds 1 block, forcing `pack_quad` to return `None` -> `FULL` spilled record.
    // A flat top, still in the up slice, but with more than two x positions: neither a
    // record nor a box quad fits it.
    let spill_v = |x: f32, z: f32| TerrainVertex {
        pos: [x - x * z * 1.2e-7, 2.25, z],
        uv: [0, 0],
        layer: OPAQUE_LAYER,
        light: 0xF0F0,
        color: 0xFFFF_4040,
    };
    tile_c_solid.extend_from_slice(&[
        spill_v(2.0, 0.0),
        spill_v(2.0, 4.0),
        spill_v(4.0, 4.0),
        spill_v(4.0, 0.0),
    ]);
    let mut tile_c_tints = vec![0x00_00FF; 10];
    let tile_c_sides = crate::mesher::sort_tinted(&mut tile_c_solid, &mut tile_c_tints);
    let tile_c_packed = layout(&tile_c_solid, &tile_c_tints);
    assert!(
        tile_c_packed
            .iter()
            .any(|w| (w[5] & 0x4000_0000) != 0 && (w[5] & 0x8000_0000) == 0),
        "tile C must contain a RECT packed opaque quad"
    );
    let spill_local_idx = tile_c_packed
        .iter()
        .position(|w| w[5] == FULL)
        .expect("tile C must contain a FULL spilled packed quad");
    let tile_c_meshlets = build_section_meshlets(&tile_c_sides, &tile_c_solid, &tile_c_packed);

    // D: Unpacked / raw `TerrainVertex` opaque quads at vertex_base = 256 (< PACKED_BASE, block 4),
    //    world x in [4..8], z in [-8..-4].
    let mut tile_d_solid = make_tile_quads(OPAQUE_LAYER, 0xFF00_FFFF, false);
    let mut tile_d_tints = vec![0xFF_FF00; 16];
    let tile_d_sides = crate::mesher::sort_tinted(&mut tile_d_solid, &mut tile_d_tints);
    let tile_d_meshlets = build_section_meshlets(&tile_d_sides, &tile_d_solid, &[]);

    // E: Fading opaque-layer section (`fade_code(origin.w) == 4 != 0`) routed to cutout pass,
    //    at slot 384 (block 6), world x in [-8..-4], z in [0..4].
    let mut tile_e_solid = make_tile_quads(OPAQUE_LAYER, 0xFFFF_FF00, false);
    let mut tile_e_tints = vec![0x00_FFFF; 16];
    let tile_e_sides = crate::mesher::sort_tinted(&mut tile_e_solid, &mut tile_e_tints);
    let tile_e_packed = layout(&tile_e_solid, &tile_e_tints);
    let tile_e_meshlets = build_section_meshlets(&tile_e_sides, &tile_e_solid, &tile_e_packed);

    // Culled 1: Backface (-Y, bucket 6) culled by `meshlet_facing`, at slot 448 (block 7),
    //           world x in [-4..0], z in [0..4] (empty background region).
    let mut culled_bf_solid = make_tile_quads(OPAQUE_LAYER, 0xFFFF_00FF, true);
    let mut culled_bf_tints = vec![0xFF_00FF; 16];
    let culled_bf_sides = crate::mesher::sort_tinted(&mut culled_bf_solid, &mut culled_bf_tints);
    let culled_bf_packed = layout(&culled_bf_solid, &culled_bf_tints);
    let culled_bf_meshlets =
        build_section_meshlets(&culled_bf_sides, &culled_bf_solid, &culled_bf_packed);
    assert!(
        culled_bf_meshlets.iter().all(|m| m.bucket == 6),
        "backface section must be in -Y bucket 6"
    );

    // Culled 2: Inactive origin (`origin.w == 0.0`) front-facing section at slot 512 (block 8),
    //           world x in [0..4], z in [0..4] (empty background region).
    let mut culled_inact_solid = make_tile_quads(OPAQUE_LAYER, 0xFFFF_00FF, false);
    let mut culled_inact_tints = vec![0xFF_00FF; 16];
    let culled_inact_sides =
        crate::mesher::sort_tinted(&mut culled_inact_solid, &mut culled_inact_tints);
    let culled_inact_packed = layout(&culled_inact_solid, &culled_inact_tints);
    let culled_inact_meshlets = build_section_meshlets(
        &culled_inact_sides,
        &culled_inact_solid,
        &culled_inact_packed,
    );

    // --- Page 1 sections (multi-page rendering in the SAME frame) ---
    // F: Page 1 opaque packed at slot 128 (block 2: non-zero GRAIN=64), world x in [4..8], z in [0..4].
    let mut tile_f_solid = make_tile_quads(OPAQUE_LAYER, 0xFF00_80FF, false);
    let mut tile_f_tints = vec![0xFF_8000; 16];
    let tile_f_sides = crate::mesher::sort_tinted(&mut tile_f_solid, &mut tile_f_tints);
    let tile_f_packed = layout(&tile_f_solid, &tile_f_tints);
    let tile_f_meshlets = build_section_meshlets(&tile_f_sides, &tile_f_solid, &tile_f_packed);

    // G: Page 1 cutout unpacked (`vertex_base = 192 < PACKED_BASE`, block 3, layer 1 checkerboard),
    //    world x in [-8..-4], z in [4..8].
    let mut tile_g_solid = make_tile_quads(1, 0xFFFF_80FF, false);
    let mut tile_g_tints = vec![0xFF_80FF; 16];
    let tile_g_sides = crate::mesher::sort_tinted(&mut tile_g_solid, &mut tile_g_tints);
    let tile_g_meshlets = build_section_meshlets(&tile_g_sides, &tile_g_solid, &[]);

    // Build Page 0 arena (576 slots = 9 GRAIN=64 blocks).
    let mut p0_arena = vec![[0u32; 6]; 576];
    p0_arena[..tile_a_packed.len()].copy_from_slice(&tile_a_packed);
    p0_arena[64..64 + tile_b_packed.len()].copy_from_slice(&tile_b_packed);
    p0_arena[128..128 + tile_c_packed.len()].copy_from_slice(&tile_c_packed);
    let tile_d_words: &[[u32; 6]] = bytemuck::cast_slice(&tile_d_solid);
    p0_arena[256..256 + tile_d_words.len()].copy_from_slice(tile_d_words);
    p0_arena[384..384 + tile_e_packed.len()].copy_from_slice(&tile_e_packed);
    p0_arena[448..448 + culled_bf_packed.len()].copy_from_slice(&culled_bf_packed);
    p0_arena[512..512 + culled_inact_packed.len()].copy_from_slice(&culled_inact_packed);

    let p0_block_slots: [u32; 16] = [1, 2, 3, 0, 4, 0, 5, 6, 7, 0, 0, 0, 0, 0, 0, 0];
    let step = 1.0 / UV_STEPS;
    let origins: [[f32; 4]; 10] = [
        [0.0, 0.0, 0.0, 0.0],              // 0: unused
        [-8.0, -10.0, -8.0, step],         // 1: Page 0 tile A (opaque packed)
        [-4.0, -10.0, -8.0, step],         // 2: Page 0 tile B (cutout packed)
        [0.0, -10.0, -8.0, step],          // 3: Page 0 tile C (FULL spilled packed)
        [4.0, -10.0, -8.0, step],          // 4: Page 0 tile D (unpacked opaque)
        [-8.0, -10.0, 0.0, -(4.0 + step)], // 5: Page 0 tile E (fading -> cutout pass)
        [-4.0, -10.0, 0.0, step],          // 6: Page 0 backface-culled (-Y)
        [0.0, -10.0, 0.0, 0.0],            // 7: Page 0 inactive origin (origin.w == 0)
        [4.0, -10.0, 0.0, step],           // 8: Page 1 tile F (opaque packed)
        [-8.0, -10.0, 4.0, step],          // 9: Page 1 tile G (cutout unpacked)
    ];

    // Build Page 1 arena (256 slots = 4 GRAIN=64 blocks).
    let mut p1_arena = vec![[0u32; 6]; 256];
    p1_arena[128..128 + tile_f_packed.len()].copy_from_slice(&tile_f_packed);
    let tile_g_words: &[[u32; 6]] = bytemuck::cast_slice(&tile_g_solid);
    p1_arena[192..192 + tile_g_words.len()].copy_from_slice(tile_g_words);
    let p1_block_slots: [u32; 16] = [0, 0, 8, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    let origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Mesh parity origins"),
        size: std::mem::size_of_val(&origins) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&origins_buf, 0, bytemuck::cast_slice(&origins));

    let make_page_group = |label: &str, arena: &[[u32; 6]], blocks: &[u32]| {
        let arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (arena.len() * 24) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&arena_buf, 0, bytemuck::cast_slice(arena));
        let blocks_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (blocks.len() * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&blocks_buf, 0, bytemuck::cast_slice(blocks));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &g1_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: blocks_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: origins_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: crate::gfx::flat::ARENA_BINDING,
                    resource: arena_buf.as_entire_binding(),
                },
            ],
        })
    };
    let page_groups = [
        make_page_group("Mesh parity page 0", &p0_arena, &p0_block_slots),
        make_page_group("Mesh parity page 1", &p1_arena, &p1_block_slots),
    ];

    const W: u32 = 128;
    const H: u32 = 128;
    const ROW_BYTES: u32 = W * 4;
    let size = wgpu::Extent3d {
        width: W,
        height: H,
        depth_or_array_layers: 1,
    };
    let make_rt = |label: &str, format: wgpu::TextureFormat| {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = tex.create_view(&Default::default());
        (tex, view)
    };
    let (color_tex, color_view) = make_rt("Parity color", color_format);
    let (vis_tex, vis_view) = make_rt("Parity vis", crate::gfx::visbuffer::IDS);
    let (_depth_tex, depth_view) = make_rt("Parity depth", depth_format);
    let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Parity texture readback"),
        size: u64::from(ROW_BYTES * H),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let read_texture_u32 = |tex: &wgpu::Texture| -> Vec<u32> {
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(ROW_BYTES),
                    rows_per_image: Some(H),
                },
            },
            size,
        );
        queue.submit([enc.finish()]);
        let slice = readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let out: Vec<u32> = bytemuck::cast_slice(&slice.get_mapped_range().unwrap()).to_vec();
        readback_buf.unmap();
        out
    };

    // Visible draws for the vertex-shader ground truth (culled backface & inactive-origin omitted).
    let visible_ref_draws: [(u32, u32, u32); 7] = [
        (0, PACKED_BASE, 16),           // Tile A: Page 0 opaque packed
        (0, PACKED_BASE + 64 * 4, 16),  // Tile B: Page 0 cutout packed
        (0, PACKED_BASE + 128 * 4, 10), // Tile C: Page 0 cube + RECT + FULL spilled packed
        (0, 256, 16),                   // Tile D: Page 0 unpacked opaque
        (0, PACKED_BASE + 384 * 4, 16), // Tile E: Page 0 fading -> cutout
        (1, PACKED_BASE + 128 * 4, 16), // Tile F: Page 1 opaque packed
        (1, 192, 16),                   // Tile G: Page 1 cutout unpacked
    ];

    // Render vertex-shader reference color & visbuffer IDs once.
    let (ref_color, ref_vis) = {
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Ref color"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            rpass.set_bind_group(0, &group0, &[]);
            rpass.set_index_buffer(index_buf.slice(..), wgpu::IndexFormat::Uint32);
            for pipe in [&ref_opaque, &ref_cutout] {
                rpass.set_pipeline(pipe);
                for &(page, vbase, quads) in &visible_ref_draws {
                    rpass.set_bind_group(1, &page_groups[page as usize], &[]);
                    rpass.draw_indexed(0..quads * 6, vbase as i32, page..page + 1);
                }
            }
        }
        {
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Ref vis"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &vis_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            rpass.set_bind_group(0, &group0, &[]);
            rpass.set_index_buffer(index_buf.slice(..), wgpu::IndexFormat::Uint32);
            for pipe in [&ref_vis_opaque, &ref_vis_cutout] {
                rpass.set_pipeline(pipe);
                for &(page, vbase, quads) in &visible_ref_draws {
                    rpass.set_bind_group(1, &page_groups[page as usize], &[]);
                    rpass.draw_indexed(0..quads * 6, vbase as i32, page..page + 1);
                }
            }
        }
        queue.submit([enc.finish()]);
        (read_texture_u32(&color_tex), read_texture_u32(&vis_tex))
    };

    // Helper to sample a 32x32 screen tile interior (avoiding 1px tile borders).
    let tile_pixels = |buf: &[u32], tx: u32, tz: u32| -> Vec<u32> {
        let x0 = tx * 32 + 2;
        let x1 = (tx + 1) * 32 - 2;
        let y0 = tz * 32 + 2;
        let y1 = (tz + 1) * 32 - 2;
        let mut out = Vec::with_capacity(((x1 - x0) * (y1 - y0)) as usize);
        for y in y0..y1 {
            for x in x0..x1 {
                out.push(buf[(y * W + x) as usize]);
            }
        }
        out
    };

    let mut uploads = crate::gfx::upload::Uploads::new(&device);
    let test_configs = [
        MeshShaderConfig::with_params(8, 16, true),
        MeshShaderConfig::with_params(16, 32, true),
        MeshShaderConfig::with_params(16, 32, false),
        MeshShaderConfig::with_params(32, 32, true),
        MeshShaderConfig::with_params(32, 64, false),
    ];
    for cfg in test_configs {
        let slice_quads = cfg.slice_quads;
        let mut terrain = MeshTerrain::new_with_config(
            &device,
            &g0_layout,
            &g1_layout,
            None,
            (color_format, false),
            sprite_consts,
            false,
            cfg,
        )
        .expect("MeshTerrain initialized");

        // Insert all 9 sections (7 visible + 2 culled) across Page 0 and Page 1.
        terrain
            .store
            .insert_section(0, PACKED_BASE, &tile_a_meshlets);
        terrain
            .store
            .insert_section(0, PACKED_BASE + 64 * 4, &tile_b_meshlets);
        terrain
            .store
            .insert_section(0, PACKED_BASE + 128 * 4, &tile_c_meshlets);
        terrain.store.insert_section(0, 256, &tile_d_meshlets);
        terrain
            .store
            .insert_section(0, PACKED_BASE + 384 * 4, &tile_e_meshlets);
        terrain
            .store
            .insert_section(0, PACKED_BASE + 448 * 4, &culled_bf_meshlets);
        terrain
            .store
            .insert_section(0, PACKED_BASE + 512 * 4, &culled_inact_meshlets);
        terrain
            .store
            .insert_section(1, PACKED_BASE + 128 * 4, &tile_f_meshlets);
        terrain.store.insert_section(1, 192, &tile_g_meshlets);

        // 1. Run GPU compute cull + opaque-only pass to prove cutout & fading sections
        //    are strictly routed to PASS_CUTOUT (0 pixels in opaque pass).
        {
            let mut enc = device.create_command_encoder(&Default::default());
            let active = terrain.store.prepare_gpu_cull_pages(
                &device,
                &mut uploads,
                &mut enc,
                |p| page_groups.get(p as usize),
                glam::DVec3::ZERO,
                planes,
                view_proj.to_cols_array_2d(),
                [0.0; 4],
                [W as f32, H as f32],
                false,
                false,
                None,
            );
            assert_eq!(
                active,
                Some(4),
                "2 active pages * 2 passes (opaque + cutout)"
            );
            assert_eq!(
                terrain.active_pages(),
                &[0, 1],
                "both page 0 and page 1 must be active"
            );
            {
                let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Mesh opaque-only vis"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &vis_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                rpass.set_bind_group(0, &group0, &[]);
                rpass.set_pipeline(&terrain.vis_opaque);
                for &page in terrain.active_pages() {
                    let draw = terrain.store.page_draw(page, PASS_OPAQUE).unwrap();
                    rpass.set_bind_group(1, &page_groups[page as usize], &[]);
                    rpass.set_bind_group(2, draw.bind_group, &[draw.uniform_offset]);
                    rpass.draw_mesh_tasks_indirect(draw.indirect_buffer, draw.indirect_offset);
                }
            }
            uploads.finish(&enc);
            queue.submit([enc.finish()]);
        }
        let opaque_only_vis = read_texture_u32(&vis_tex);
        // Cutout tiles B (tx=1,tz=0), G (tx=0,tz=3) and fading tile E (tx=0,tz=2) must have 0 vis IDs in opaque pass!
        for (name, tx, tz) in [
            ("cutout tile B", 1, 0),
            ("fading tile E", 0, 2),
            ("page-1 cutout tile G", 0, 3),
        ] {
            assert!(
                tile_pixels(&opaque_only_vis, tx, tz)
                    .iter()
                    .all(|&id| id == 0),
                "slice_quads={slice_quads}: {name} must not draw in opaque pass"
            );
        }

        // Verify exact emitted slice counts in `pg.state` (proving backface & inactive-origin emitted 0 slices).
        let p0_state = read_buffer_u32(
            &device,
            &queue,
            &terrain.store.gpu_pages[&0].state,
            INDIRECT_STATE_WORDS,
        );
        let p1_state = read_buffer_u32(
            &device,
            &queue,
            &terrain.store.gpu_pages[&1].state,
            INDIRECT_STATE_WORDS,
        );
        // Page 0 visible opaque: A(16q) + C(9q) + D(16q).
        // Page 0 visible cutout: B(16q) + E(16q). Backface & inactive-origin contribute 0!
        let expected_p0_opaque =
            16u32.div_ceil(slice_quads) + 9u32.div_ceil(slice_quads) + 16u32.div_ceil(slice_quads);
        let expected_p0_cutout = 16u32.div_ceil(slice_quads) + 16u32.div_ceil(slice_quads);
        assert_eq!(
            (p0_state[3], p0_state[7]),
            (expected_p0_opaque, expected_p0_cutout),
            "cfg={}: page 0 must emit exact opaque + cutout slices (culled sections = 0)",
            cfg.tag()
        );
        // Page 1 visible opaque: F(16q); cutout: G(16q).
        let expected_p1_each = 16u32.div_ceil(slice_quads);
        assert_eq!(
            (p1_state[3], p1_state[7]),
            (expected_p1_each, expected_p1_each),
            "cfg={}: page 1 must emit exact opaque + cutout slices",
            cfg.tag()
        );

        // 2. Render full mesh color (opaque + cutout) and full mesh visbuffer (opaque + cutout).
        {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Mesh full color"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                rpass.set_bind_group(0, &group0, &[]);
                terrain.draw_passes(
                    &mut rpass,
                    |p| page_groups.get(p as usize),
                    &terrain.opaque_plain,
                    &terrain.cutout_plain,
                );
            }
            {
                let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Mesh full vis"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &vis_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                rpass.set_bind_group(0, &group0, &[]);
                terrain.draw_passes(
                    &mut rpass,
                    |p| page_groups.get(p as usize),
                    &terrain.vis_opaque,
                    &terrain.vis_cutout,
                );
            }
            queue.submit([enc.finish()]);
        }
        let mesh_color = read_texture_u32(&color_tex);
        let mesh_vis = read_texture_u32(&vis_tex);

        // Exact full-framebuffer pixel parity (all 128*128 = 16,384 Rgba8Unorm pixels).
        let color_mismatches = mesh_color
            .iter()
            .zip(&ref_color)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .count();
        assert_eq!(
            color_mismatches, 0,
            "slice_quads={slice_quads}: full-framebuffer color must match vertex shader bit-for-bit"
        );

        // Exact full-framebuffer R32Uint visbuffer ID parity (all 128*128 = 16,384 pixels).
        let vis_mismatches = mesh_vis
            .iter()
            .zip(&ref_vis)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .count();
        assert_eq!(
            vis_mismatches, 0,
            "slice_quads={slice_quads}: full-framebuffer visbuffer IDs must match vertex shader bit-for-bit"
        );

        // Explicit bit-exact visbuffer ID verification for every feature region:
        // - Tile A (page 0, packed, slots 0..16)
        let vis_a = tile_pixels(&mesh_vis, 0, 0);
        assert!(
            vis_a
                .iter()
                .all(|&id| (id & 0xFF00_0000) == 0xC000_0000 && (id & 0x00FF_FFFF) < 16),
            "slice_quads={slice_quads}: Tile A packed page-0 vis IDs mismatch"
        );
        // - Tile B (page 0, cutout packed, GRAIN=64 slot 64..80, ~50% alpha-discarded == 0)
        let vis_b = tile_pixels(&mesh_vis, 1, 0);
        let b_kept = vis_b.iter().filter(|&&id| id != 0).count();
        let b_disc = vis_b.len() - b_kept;
        assert!(
            b_kept > 0 && b_disc > 0,
            "slice_quads={slice_quads}: Tile B cutout must have both kept ({b_kept}) and alpha-discarded ({b_disc}) pixels"
        );
        assert!(
            vis_b.iter().filter(|&&id| id != 0).all(|&id| {
                (id & 0xFF00_0000) == 0xC000_0000 && (64..80).contains(&(id & 0x00FF_FFFF))
            }),
            "slice_quads={slice_quads}: Tile B cutout page-0 GRAIN=64 vis IDs mismatch"
        );
        // - Tile C (page 0, FULL spilled packed quad on right half of tile C: x in [80..94], y in [2..30])
        let expected_spill_id = 0xC000_0000u32 | (128 + spill_local_idx as u32);
        let mut spill_hits = 0usize;
        for y in 4..28u32 {
            for x in 82..94u32 {
                let id = mesh_vis[(y * W + x) as usize];
                assert_eq!(
                    id, expected_spill_id,
                    "slice_quads={slice_quads}: Tile C FULL spilled quad exact vis ID mismatch at ({x},{y})"
                );
                spill_hits += 1;
            }
        }
        assert!(spill_hits > 0);
        // - Tile D (page 0, unpacked TerrainVertex: bit 30 == 0, vertex_base = 256 -> quad slots 64..80)
        let vis_d = tile_pixels(&mesh_vis, 3, 0);
        assert!(
            vis_d.iter().all(|&id| {
                (id & 0xFF00_0000) == 0x8000_0000 && (64..80).contains(&(id & 0x00FF_FFFF))
            }),
            "slice_quads={slice_quads}: Tile D unpacked page-0 vis IDs mismatch"
        );
        // - Tile E (page 0, fading opaque-layer routed to cutout pass: slot 384..400, dithered)
        let vis_e = tile_pixels(&mesh_vis, 0, 2);
        let e_kept = vis_e.iter().filter(|&&id| id != 0).count();
        let e_disc = vis_e.len() - e_kept;
        assert!(
            e_kept > 0 && e_disc > 0,
            "slice_quads={slice_quads}: Tile E fading section must have dithered kept ({e_kept}) and discarded ({e_disc}) pixels"
        );
        assert!(
            vis_e.iter().filter(|&&id| id != 0).all(|&id| {
                (id & 0xFF00_0000) == 0xC000_0000 && (384..400).contains(&(id & 0x00FF_FFFF))
            }),
            "slice_quads={slice_quads}: Tile E fading page-0 vis IDs mismatch"
        );
        // - Culled regions (backface at tx=1,tz=2 and inactive-origin at tx=2,tz=2): 0 vis IDs & black color!
        for (name, tx, tz) in [("backface culled", 1, 2), ("inactive-origin culled", 2, 2)] {
            assert!(
                tile_pixels(&mesh_vis, tx, tz).iter().all(|&id| id == 0),
                "slice_quads={slice_quads}: {name} region must have zero visbuffer IDs"
            );
            assert!(
                tile_pixels(&mesh_color, tx, tz)
                    .iter()
                    .all(|&px| px == 0xFF00_0000),
                "slice_quads={slice_quads}: {name} region must remain cleared black"
            );
        }
        // - Tile F (page 1, opaque packed, GRAIN=64 slot 128..144 -> page bit 1 = 0xC100_0000)
        let vis_f = tile_pixels(&mesh_vis, 3, 2);
        assert!(
            vis_f.iter().all(|&id| {
                (id & 0xFF00_0000) == 0xC100_0000 && (128..144).contains(&(id & 0x00FF_FFFF))
            }),
            "slice_quads={slice_quads}: Tile F page-1 packed vis IDs mismatch"
        );
        // - Tile G (page 1, cutout unpacked: bit 30 == 0, page bit 1 = 0x8100_0000, vertex_base = 192 -> 48..64)
        let vis_g = tile_pixels(&mesh_vis, 0, 3);
        let g_kept = vis_g.iter().filter(|&&id| id != 0).count();
        let g_disc = vis_g.len() - g_kept;
        assert!(
            g_kept > 0 && g_disc > 0,
            "slice_quads={slice_quads}: Tile G page-1 unpacked cutout must have both kept ({g_kept}) and discarded ({g_disc}) pixels"
        );
        assert!(
            vis_g.iter().filter(|&&id| id != 0).all(|&id| {
                (id & 0xFF00_0000) == 0x8100_0000 && (48..64).contains(&(id & 0x00FF_FFFF))
            }),
            "slice_quads={slice_quads}: Tile G page-1 unpacked cutout vis IDs mismatch"
        );
    }
}

#[test]
fn meshlet_table_incremental_resident_count_matches_exact_sum() {
    let mut table = MeshletTable::new();
    let make = |n: usize| -> Vec<MeshletDesc> {
        (0..n)
            .map(|i| MeshletDesc::new(i as u32 * 4, 4, 0, 0, 0, [0, 0, 0, 4, 4, 4]))
            .collect()
    };
    let assert_exact = |table: &MeshletTable| {
        for (&page, entry) in &table.pages {
            let exact: usize = entry.sections.values().map(|s| s.meshlets.len()).sum();
            assert_eq!(
                entry.resident_count, exact,
                "page {page} resident_count diverged from exact section sum"
            );
            assert_eq!(table.page_count(page), exact as u32);
        }
    };

    // Insert across multiple pages and sections.
    table.insert_section(0, 100, &make(3));
    table.insert_section(0, 200, &make(5));
    table.insert_section(2, 300, &make(4));
    assert_exact(&table);
    assert_eq!(table.page_count(0), 8);
    assert_eq!(table.page_count(2), 4);

    // Replace existing section with smaller and larger counts.
    table.insert_section(0, 100, &make(1));
    assert_exact(&table);
    assert_eq!(table.page_count(0), 6);
    table.insert_section(0, 100, &make(7));
    assert_exact(&table);
    assert_eq!(table.page_count(0), 12);

    // Relocate within same page and across pages (including overwriting an existing slot).
    table.relocate_section(0, 200, 0, 250);
    assert_exact(&table);
    assert_eq!(table.page_count(0), 12);
    table.relocate_section(0, 250, 2, 400);
    assert_exact(&table);
    assert_eq!(table.page_count(0), 7);
    assert_eq!(table.page_count(2), 9);
    table.relocate_section(0, 100, 2, 300);
    assert_exact(&table);
    assert_eq!(table.page_count(0), 0);
    assert_eq!(table.page_count(2), 12);

    // Insert empty removes the section.
    table.insert_section(2, 300, &[]);
    assert_exact(&table);
    assert_eq!(table.page_count(2), 5);

    // Clear drops everything.
    table.clear();
    assert!(table.pages.is_empty());
    assert_eq!(table.page_count(5), 0);
}

#[test]
fn morton3d_section_ordering_clusters_spatially_and_preserves_on_relocate() {
    let mut table = MeshletTable::new();
    let make_desc = |quad_off: u32| {
        vec![MeshletDesc {
            quad_offset: quad_off,
            quad_count: 16,
            bucket: 0,
            flags: 0,
            plane_quant: 0,
            sub_aabb: [0, 0, 0, 16, 16, 16],
            padding: [0; 2],
        }]
    };
    // Insert sections in arbitrary arena allocation order across negative and positive coords.
    let coords = [
        (1000u32, [10, 4, 10]),
        (200u32, [0, 0, 0]),
        (800u32, [1, 0, 0]),
        (400u32, [-1, 0, 0]),
        (600u32, [0, 1, 0]),
        (900u32, [0, 0, 1]),
    ];
    for &(solid_base, pos) in &coords {
        table.insert_section_at(0, solid_base, pos, &make_desc(0));
    }

    let (rebuilt, staged) = table.stage_page(0);
    assert!(rebuilt);
    assert_eq!(staged.len(), coords.len());

    // Independent expected spatial order for X, Y, Z bit-interleaved 3D Morton keys:
    // [-1, 0, 0] (400) < [0, 0, 0] (200) < [1, 0, 0] (800) < [0, 1, 0] (600)
    // < [0, 0, 1] (900) < [10, 4, 10] (1000).
    let actual_bases: Vec<u32> = staged.iter().map(|m| m.vertex_base).collect();
    let expected_bases = vec![400u32, 200, 800, 600, 900, 1000];
    assert_eq!(
        actual_bases, expected_bases,
        "stage_page must emit meshlets ordered by (morton3d(section_pos), solid_base)"
    );

    // Relocating a section to a different solid_base must preserve its Morton spatial key.
    table.relocate_section(0, 800, 0, 100);
    let (rebuilt2, staged2) = table.stage_page(0);
    assert!(rebuilt2);
    let actual_bases2: Vec<u32> = staged2.iter().map(|m| m.vertex_base).collect();
    assert_eq!(
        actual_bases2,
        vec![400u32, 200, 100, 600, 900, 1000],
        "relocate_section must preserve 3D Morton ordering"
    );
}

#[test]
fn naga_validates_all_tunable_mesh_shader_variants() {
    let caps = naga::valid::Capabilities::MESH_SHADER;
    for slice_quads in [8u32, 16, 32] {
        for workgroup_size in [16u32, 32, 64] {
            for primitive_cull in [false, true] {
                let cfg = MeshTuneConfig::with_params(slice_quads, workgroup_size, primitive_cull);
                if !cfg.is_valid() {
                    continue;
                }
                for (name, src) in [
                    ("cull", cull_shader_with(cfg)),
                    ("terrain_mesh", shader_with(cfg)),
                    ("terrain_vis_mesh", vis_shader_with(cfg)),
                ] {
                    let module = naga::front::wgsl::parse_str(&src).unwrap_or_else(|e| {
                        panic!("WGSL parse failed for {name} ({}): {e}", cfg.tag())
                    });
                    let mut validator =
                        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), caps);
                    validator.validate(&module).unwrap_or_else(|e| {
                        panic!("Naga validation failed for {name} ({}): {e}", cfg.tag())
                    });
                }
            }
        }
    }
}

#[test]
fn deterministic_cutout_intra_band_order_across_phase1_and_scrambled_phase2() {
    use crate::mesher::packed::{PACKED_BASE, layout};
    use crate::mesher::{OPAQUE_LAYER, TerrainVertex, UV_STEPS, meshlet::build_section_meshlets};

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = mesh_shader_adapter() else {
        return;
    };
    let Some((device, queue)) =
        open_mesh_device(&adapter, "Deterministic cutout intra-band order test")
    else {
        return;
    };
    let color_format = wgpu::TextureFormat::Rgba8Unorm;
    let depth_format = wgpu::TextureFormat::Depth32Float;
    let mut cull =
        crate::gfx::cull::Cull::new(&device, color_format, crate::gfx::cull::DepthTest::Compute)
            .expect("compute Hi-Z cull available on mesh shader adapter");
    let hiz_layout = cull.hiz_read_layout().expect("Hi-Z read layout");

    let g0_layout = group0_layout(&device);
    let g1_layout = group1_layout(&device);
    let mut terrain = MeshTerrain::new_with_config(
        &device,
        &g0_layout,
        &g1_layout,
        Some(hiz_layout),
        (color_format, false),
        &[("SPRITE_ARRAYS", 1.0), ("SPRITE_SPLIT", 2048.0)],
        false,
        MeshShaderConfig::new(MESH_SLICE_QUADS),
    )
    .expect("MeshTerrain initialized");
    assert!(terrain.uses_hiz());

    let proj = crate::gfx::world_projection(90.0, 1.0, 256.0);
    let view = glam::Mat4::look_at_rh(glam::Vec3::ZERO, glam::Vec3::NEG_Y, glam::Vec3::NEG_Z);
    let view_proj = proj * view;
    let frustum = crate::gfx::Frustum::from_view_projection(view_proj);
    let planes = frustum.planes().map(|p| p.to_array());

    let mut globals: crate::gfx::Globals = bytemuck::Zeroable::zeroed();
    globals.view_proj = view_proj.to_cols_array_2d();
    globals.fog = [1000.0, 2000.0, 1000.0, 2000.0];
    globals.filtering = [0.0, 16.0, 0.0, 0.0];
    globals.world_view = [1.0, 0.0, 0.0, 0.0];
    let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Cutout order test globals"),
        size: std::mem::size_of::<crate::gfx::Globals>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&globals_buf, 0, bytemuck::bytes_of(&globals));

    let make_white = |label: &str, layers: u32| {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        for z in 0..layers {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: 0, z },
                    aspect: wgpu::TextureAspect::All,
                },
                &[255, 255, 255, 255],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4),
                    rows_per_image: Some(1),
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
        tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(if layers > 1 {
                wgpu::TextureViewDimension::D2Array
            } else {
                wgpu::TextureViewDimension::D2
            }),
            ..Default::default()
        })
    };
    let sprite_view = make_white("sprites", 2);
    let sprite_views: [wgpu::TextureView; 8] = std::array::from_fn(|_| sprite_view.clone());
    let lightmap_view = make_white("lightmap", 1);
    let emission_view = make_white("emission", 1);
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
    let group0 = crate::gfx::terrain_group(
        &device,
        "Cutout order test group0",
        &g0_layout,
        &globals_buf,
        &sprite_views,
        &sampler,
        &lightmap_view,
        &sampler,
        &emission_view,
    );

    // Build 4 coplanar full-screen cutout walls (256 quads = 4 meshlets each = 1,024 quads
    // total, well over 64 quads) at identical world y = -8.0, plus 260 opaque spacer meshlets
    // between layers 2 and 3 so resident_count > 256 (exercising both cs_scan_cutout_blocks
    // and cs_scan_cutout_block_sums across multiple 256-resident blocks, and non-zero
    // opaque_total in indirect_state[29]).
    let make_wall = |layer: u16, color: u32, tint: u32| -> (Vec<[u32; 6]>, Vec<MeshletDesc>) {
        let mut verts = Vec::with_capacity(256 * 4);
        for gx in 0..16 {
            for gz in 0..16 {
                let x = gx as f32;
                let z = gz as f32;
                let v = |dx, dz| TerrainVertex {
                    pos: [x + dx, 2.0, z + dz],
                    uv: [0, 0],
                    layer,
                    light: 0xF0F0,
                    color,
                };
                verts.extend_from_slice(&[v(0.0, 0.0), v(0.0, 1.0), v(1.0, 1.0), v(1.0, 0.0)]);
            }
        }
        let mut tints = vec![tint; 256];
        let sides = crate::mesher::sort_tinted(&mut verts, &mut tints);
        let packed = layout(&verts, &tints);
        let meshlets = build_section_meshlets(&sides, &verts, &packed);
        (packed, meshlets)
    };

    let (red_packed, red_meshlets) = make_wall(1, 0xFF00_00FF, 0xFF_0000);
    let (green_packed, green_meshlets) = make_wall(1, 0xFF00_FF00, 0x00_FF00);
    let (yellow_packed, yellow_meshlets) = make_wall(1, 0xFF00_FFFF, 0xFF_FF00);
    let (blue_packed, blue_meshlets) = make_wall(1, 0xFFFF_0000, 0x00_00FF);
    let (opaque_packed, _) = make_wall(OPAQUE_LAYER, 0xFF40_4040, 0x40_4040);

    // 260 single-quad opaque meshlets referencing the opaque section at origin 2 (behind the
    // cutout plane at y = -20) to push the final BLUE cutout layer past resident_idx = 256.
    let opaque_spacers: Vec<MeshletDesc> = (0..260u32)
        .map(|i| {
            MeshletDesc::new(
                i % 64,
                1,
                3, // +Y facing
                0, // opaque
                2,
                [0, 2, 0, 16, 2, 16],
            )
        })
        .collect();

    let slot_red = 0u32;
    let slot_green = 256u32;
    let slot_yellow = 512u32;
    let slot_opaque = 768u32;
    let slot_blue = 1024u32;
    let total_slots = (slot_blue as usize) + blue_packed.len().max(64);
    let mut arena_words = vec![[0u32; 6]; total_slots];
    for (slot, packed) in [
        (slot_red, &red_packed),
        (slot_green, &green_packed),
        (slot_yellow, &yellow_packed),
        (slot_opaque, &opaque_packed),
        (slot_blue, &blue_packed),
    ] {
        arena_words[slot as usize..slot as usize + packed.len()].copy_from_slice(packed);
    }
    let arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Cutout order test arena"),
        size: (arena_words.len() * 24) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&arena_buf, 0, bytemuck::cast_slice(&arena_words));

    let mut block_slots = vec![1u32; total_slots.div_ceil(64).max(16)];
    let op_blk_start = slot_opaque as usize / 64;
    let op_blk_end = (slot_opaque as usize + opaque_packed.len()).div_ceil(64);
    for slot in &mut block_slots[op_blk_start..op_blk_end] {
        *slot = 2;
    }
    let origins: [[f32; 4]; 3] = [
        [0.0, 0.0, 0.0, 0.0],
        [-8.0, -10.0, -8.0, 1.0 / UV_STEPS], // y = -8.0 coplanar cutout plane
        [-8.0, -22.0, -8.0, 1.0 / UV_STEPS], // y = -20.0 behind cutout plane
    ];
    let block_slots_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Cutout order test block_slots"),
        size: (block_slots.len() * 4) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&block_slots_buf, 0, bytemuck::cast_slice(&block_slots));
    let origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Cutout order test slot_origins"),
        size: std::mem::size_of_val(&origins) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&origins_buf, 0, bytemuck::cast_slice(&origins));
    let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Cutout order test group1"),
        layout: &g1_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: block_slots_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: origins_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: crate::gfx::flat::ARENA_BINDING,
                resource: arena_buf.as_entire_binding(),
            },
        ],
    });

    // Insert in ascending solid_base order: RED (0..4), GREEN (4..8), YELLOW (8..12),
    // 260 opaque spacers (12..272), BLUE (272..276, in block 1).
    terrain
        .store
        .insert_section(0, PACKED_BASE + slot_red * 4, &red_meshlets);
    terrain
        .store
        .insert_section(0, PACKED_BASE + slot_green * 4, &green_meshlets);
    terrain
        .store
        .insert_section(0, PACKED_BASE + slot_yellow * 4, &yellow_meshlets);
    terrain
        .store
        .insert_section(0, PACKED_BASE + slot_opaque * 4, &opaque_spacers);
    terrain
        .store
        .insert_section(0, PACKED_BASE + slot_blue * 4, &blue_meshlets);

    let expected_res_count = red_meshlets.len()
        + green_meshlets.len()
        + yellow_meshlets.len()
        + opaque_spacers.len()
        + blue_meshlets.len();
    assert!(
        expected_res_count > 256,
        "test must span >1 scan block (got {expected_res_count})"
    );
    let expected_opaque_slices = opaque_spacers.len() as u32;
    let expected_cutout_slices: u32 = [
        &red_meshlets,
        &green_meshlets,
        &yellow_meshlets,
        &blue_meshlets,
    ]
    .into_iter()
    .flat_map(|ms| ms.iter())
    .map(|m| u32::from(m.quad_count).div_ceil(MESH_SLICE_QUADS))
    .sum();
    assert!(
        expected_cutout_slices > 4,
        "test must emit >64 cutout quads (>4 slices at SLICE_QUADS=16)"
    );

    let size = wgpu::Extent3d {
        width: 64,
        height: 64,
        depth_or_array_layers: 1,
    };
    let color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Cutout order color"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: color_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let color_view = color_tex.create_view(&Default::default());
    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Cutout order depth"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: depth_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let depth_view = depth_tex.create_view(&Default::default());
    cull.bind_depth(&device, &depth_view);

    let color_readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Cutout order color readback"),
        size: 64 * 256,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let read_color = |device: &wgpu::Device, queue: &wgpu::Queue| -> Vec<u8> {
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            color_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &color_readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(64),
                },
            },
            size,
        );
        queue.submit([enc.finish()]);
        let slice = color_readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range().unwrap().to_vec();
        color_readback.unmap();
        bytes
    };

    // --- Phase 1: run full compute cull + deterministic cutout scan + scatter + render ---
    let mut uploads = crate::gfx::upload::Uploads::new(&device);
    {
        let mut enc = device.create_command_encoder(&Default::default());
        let calls = terrain.store.prepare_gpu_cull_pages(
            &device,
            &mut uploads,
            &mut enc,
            |p| (p == 0).then_some(&group1),
            glam::DVec3::ZERO,
            planes,
            view_proj.to_cols_array_2d(),
            [0.0; 4],
            [64.0, 64.0],
            false,
            false,
            None,
        );
        assert_eq!(calls, Some(2));
        {
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Phase 1 cutout order render"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            rpass.set_bind_group(0, &group0, &[]);
            terrain.draw_passes(
                &mut rpass,
                |p| (p == 0).then_some(&group1),
                &terrain.opaque_plain,
                &terrain.cutout_plain,
            );
        }
        uploads.finish(&enc);
        queue.submit([enc.finish()]);
    }

    let pg = &terrain.store.gpu_pages[&0];
    let p1_state = read_buffer_u32(&device, &queue, &pg.state, INDIRECT_STATE_WORDS);
    assert_eq!(p1_state[3], expected_opaque_slices, "Phase 1 opaque slices");
    assert_eq!(p1_state[7], expected_cutout_slices, "Phase 1 cutout slices");
    assert_eq!(p1_state[10], expected_opaque_slices, "Phase 1 cutout base");

    let total_slices = (expected_opaque_slices + expected_cutout_slices) as usize;
    let p1_slices = read_buffer_u32(&device, &queue, &pg.active_slices, total_slices * 4);
    let p1_cutout_slices = &p1_slices[(expected_opaque_slices as usize) * 4..];

    // Compute exact expected (vertex_base, quad_count) sequence in strict (resident_idx, sub_slice) order.
    let mut expected_vbase_quads = Vec::with_capacity(expected_cutout_slices as usize);
    for (slot, meshlets) in [
        (slot_red, &red_meshlets),
        (slot_green, &green_meshlets),
        (slot_yellow, &yellow_meshlets),
        (slot_blue, &blue_meshlets),
    ] {
        let base = PACKED_BASE + slot * 4;
        for m in meshlets {
            let qcount = u32::from(m.quad_count);
            let num_slices = qcount.div_ceil(MESH_SLICE_QUADS);
            for s in 0..num_slices {
                let s_quads = (qcount - s * MESH_SLICE_QUADS).min(MESH_SLICE_QUADS);
                let s_vbase = base + m.quad_offset * 4 + s * MESH_SLICE_QUADS * 4;
                expected_vbase_quads.push((s_vbase, s_quads));
            }
        }
    }
    let p1_vbase_quads: Vec<(u32, u32)> = p1_cutout_slices
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| (c[0], c[1]))
        .collect();
    assert_eq!(
        p1_vbase_quads, expected_vbase_quads,
        "Phase 1 band-4 cutout slices must be strictly ordered by (resident_idx, sub_slice)"
    );

    let p1_color = read_color(&device, &queue);
    let center_p1 = &p1_color[32 * 256 + 32 * 4..32 * 256 + 32 * 4 + 4];
    assert_eq!(
        center_p1,
        &[0, 0, 255, 255],
        "Phase 1 coplanar cutout tie must deterministically resolve to last layer (BLUE)"
    );

    // --- Phase 2: inject scrambled occl_candidates order and verify identical output ---
    let res_count = pg.resident_count;
    // Scramble resident indices with a coprime stride + reversal so BLUE (block 1) appears
    // early and RED/GREEN/YELLOW/opaque are interleaved arbitrarily.
    let scrambled: Vec<u32> = (0..res_count)
        .map(|i| {
            let rev = res_count - 1 - i;
            (rev * 97 + 13) % res_count
        })
        .collect();
    // Verify it is a valid bijection of 0..res_count.
    {
        let mut sorted = scrambled.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..res_count).collect::<Vec<_>>());
    }
    // Ensure BLUE's highest resident_idx is NOT at the end of occl_candidates.
    assert_ne!(scrambled.last().copied(), Some(res_count - 1));

    queue.write_buffer(&pg.occl_candidates, 0, bytemuck::cast_slice(&scrambled));
    queue.write_buffer(&pg.state, 15 * 4, bytemuck::bytes_of(&res_count));
    let hiz_dispatch = [res_count.div_ceil(64), 1u32, 1u32];
    queue.write_buffer(
        &pg.indirect,
        HIZ_INDIRECT_OFFSET,
        bytemuck::cast_slice(&hiz_dispatch),
    );

    {
        let mut enc = device.create_command_encoder(&Default::default());
        // Clear Phase 1 slice descriptors so Phase 2 scatter must repopulate `active_slices`.
        enc.clear_buffer(&pg.active_slices, 0, None);
        // Clear depth to 0.0 (reversed-Z far plane) so Hi-Z reports all candidates visible.
        {
            let _rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Clear depth for empty Hi-Z"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
        }
        cull.build_hiz(&mut enc, None);
        let hiz = cull.hiz_read_group().expect("hiz read group");
        terrain
            .store
            .run_phase2_hiz(&mut enc, |p| (p == 0).then_some(&group1), hiz, None);
        {
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Phase 2 cutout order render"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            rpass.set_bind_group(0, &group0, &[]);
            terrain.draw_passes(
                &mut rpass,
                |p| (p == 0).then_some(&group1),
                &terrain.opaque_plain,
                &terrain.cutout_plain,
            );
        }
        queue.submit([enc.finish()]);
    }

    let p2_state = read_buffer_u32(&device, &queue, &pg.state, INDIRECT_STATE_WORDS);
    assert_eq!(p2_state[3], expected_opaque_slices, "Phase 2 opaque slices");
    assert_eq!(p2_state[7], expected_cutout_slices, "Phase 2 cutout slices");
    assert_eq!(p2_state[10], expected_opaque_slices, "Phase 2 cutout base");

    let p2_slices = read_buffer_u32(&device, &queue, &pg.active_slices, total_slices * 4);
    let p2_cutout_slices = &p2_slices[(expected_opaque_slices as usize) * 4..];
    assert_eq!(
        p2_cutout_slices, p1_cutout_slices,
        "Phase 2 cutout active_slices must match Phase 1 bit-for-bit despite scrambled occl_candidates"
    );

    let p2_color = read_color(&device, &queue);
    assert_eq!(
        p2_color, p1_color,
        "Phase 2 rendered coplanar cutout framebuffer must match Phase 1 bit-for-bit"
    );
}

#[test]
fn pack_material_mesh_hardware_parity() {
    use crate::gfx::native_material::{SURFACE_FORMAT, TerrainShape};
    use crate::gfx::native_pack::NativePack;
    use crate::mesher::packed::{FULL, PACKED_BASE, layout};
    use crate::mesher::{OPAQUE_LAYER, TerrainVertex, UV_STEPS, meshlet::build_section_meshlets};
    use horizon_shader_api::{Pack, check};
    use std::collections::BTreeMap;

    let _gpu = crate::gfx::test_gpu::lock();
    let Some(adapter) = mesh_shader_adapter() else {
        return;
    };
    let info = adapter.get_info();
    let Some((device, queue)) = open_mesh_device(&adapter, "Pack material mesh parity test") else {
        return;
    };
    let color_format = wgpu::TextureFormat::Rgba8Unorm;
    let depth_format = wgpu::TextureFormat::Depth32Float;
    let g0_layout = group0_layout(&device);
    let g1_layout = group1_layout(&device);
    let empty_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Pack parity empty layout"),
        entries: &[],
    });

    let cfg = MeshShaderConfig::new(16);
    let sprite_consts: &[(&str, f64)] = &[("SPRITE_ARRAYS", 1.0), ("SPRITE_SPLIT", 2048.0)];
    let mut terrain = MeshTerrain::new_with_config(
        &device,
        &g0_layout,
        &g1_layout,
        None,
        (color_format, false),
        sprite_consts,
        false,
        cfg,
    )
    .expect("MeshTerrain::new_with_config must succeed");
    let mesh_shape = terrain.mesh_shape(&device);
    let store = &mut terrain.store;

    // Build a real v0.2 [material] pack that writes both color and surface (Rgba32Uint)
    // and exercises frame.resolution, albedo, tint, lightmap, and normal.
    let mut files = BTreeMap::new();
    files.insert(
        horizon_shader_api::MANIFEST.to_owned(),
        b"schema = 1\nid = \"mesh_parity\"\nname = \"Mesh Parity\"\nversion = \"1.0.0\"\napi = \"0.2\"\n[material]\nfile = \"mat.wgsl\"\n".to_vec(),
    );
    files.insert(
        "mat.wgsl".to_owned(),
        b"fn material(input: MaterialInput) -> Surface {\n    let screen = input.screen;\n    let c = input.albedo.rgb * input.tint.rgb * input.lightmap * vec3(0.5 + 0.5 * screen.x, 0.5 + 0.5 * screen.y, 1.0);\n    set_surface(input.normal, 0.35, 0.75);\n    return Surface(vec4(c, input.albedo.a));\n}\n"
            .to_vec(),
    );
    let report = check(&Pack::from_files(files).unwrap()).unwrap();

    // 2x2 sprite array: layer 0 solid white, layer 1 alpha checkerboard for cutout discard.
    let sprite_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Pack parity sprites"),
        size: wgpu::Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let solid_2x2: [u8; 16] = [255; 16];
    #[rustfmt::skip]
    let checker_2x2: [u8; 16] = [
        255, 255, 255, 255,   0,   0,   0,   0,
          0,   0,   0,   0, 255, 255, 255, 255,
    ];
    for (z, pixels) in [(0u32, &solid_2x2), (1u32, &checker_2x2)] {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &sprite_tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z },
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: Some(2),
            },
            wgpu::Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
        );
    }
    let sprite_view = sprite_tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let sprite_views: [wgpu::TextureView; 8] = std::array::from_fn(|_| sprite_view.clone());

    let terrain_shape = TerrainShape {
        globals: &g0_layout,
        flat: Some(&g1_layout),
        sprites: [1.0, 2048.0],
        sprite_views: &sprite_views,
        format: color_format,
        linear: false,
        overlay: color_format,
        msaa: false,
        sprite_tags: &[],
        sprite_materials: &[],
        sprite_textures: &[],
        entities: &empty_layout,
        retained_entities: &empty_layout,
        weather_groups: [&empty_layout, &empty_layout],
        pbr: None,
        entity_maps: [None, None],
        looks: None,
        mesh: Some(&mesh_shape),
        indirect: true,
    };
    let (mut pack, _) = NativePack::new(
        &device,
        &queue,
        &terrain_shape,
        report,
        &[],
        Default::default(),
    )
    .expect("NativePack::new must succeed for minimal [material] pack");
    let hud = crate::hud::HudBatch::scratch([128, 128]);
    let frame = crate::gfx::pack_uniforms::initial_history_tests::frame(&hud);
    pack.write(
        &queue,
        &frame,
        [128, 128],
        crate::gfx::output::DisplayValues::SDR,
        None,
    );

    let caps = pack.capabilities();
    assert!(caps.material, "pack must report material capability");
    assert!(
        caps.mesh_terrain,
        "pack must build mesh_terrain pipelines for 16-quad slice shape"
    );
    let layers = pack
        .terrain_layers()
        .expect("pack must provide terrain_layers");
    let pack_mesh = layers.mesh.expect("pack must provide MeshLayers");
    let ref_flat_solid = &layers.flat.expect("pack must provide flat layers").0;
    let ref_flat_depth = layers.depth.and_then(|d| d.flat);
    eprintln!(
        "pack_material_mesh_hardware_parity on {} ({:?}): uses_prepass={} (@invariant mesh={})",
        info.name, info.backend, pack_mesh.uses_prepass, pack_mesh.uses_prepass
    );

    // Shared quad index buffer for the vertex-shader reference pass.
    let mut quad_indices = Vec::with_capacity(256 * 6);
    for q in 0..256u32 {
        let b = q * 4;
        quad_indices.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    }
    let index_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Pack parity quad indices"),
        size: (quad_indices.len() * 4) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&index_buf, 0, bytemuck::cast_slice(&quad_indices));

    let proj = crate::gfx::world_projection(90.0, 1.0, 256.0);
    let view = glam::Mat4::look_at_rh(glam::Vec3::ZERO, glam::Vec3::NEG_Y, glam::Vec3::NEG_Z);
    let view_proj = proj * view;
    let frustum = crate::gfx::Frustum::from_view_projection(view_proj);
    let planes = frustum.planes().map(|p| p.to_array());

    let mut globals: crate::gfx::Globals = bytemuck::Zeroable::zeroed();
    globals.view_proj = view_proj.to_cols_array_2d();
    globals.fog = [1000.0, 2000.0, 1000.0, 2000.0];
    globals.filtering = [0.0, 16.0, 0.0, 0.0];
    globals.world_view = [1.0, 0.0, 0.0, 0.0];
    let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Pack parity globals"),
        size: std::mem::size_of::<crate::gfx::Globals>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&globals_buf, 0, bytemuck::bytes_of(&globals));

    let make_1x1_white = |label: &str| {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[255, 255, 255, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        tex.create_view(&Default::default())
    };
    let lightmap_view = make_1x1_white("Pack parity lightmap");
    let emission_view = make_1x1_white("Pack parity emission");
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
    let group0 = crate::gfx::terrain_group(
        &device,
        "Pack parity group0",
        &g0_layout,
        &globals_buf,
        &sprite_views,
        &sampler,
        &lightmap_view,
        &sampler,
        &emission_view,
    );

    let uv_max = UV_STEPS as u16;
    let make_tile_quads = |layer: u16, color: u32| -> Vec<TerrainVertex> {
        let mut verts = Vec::with_capacity(16 * 4);
        for gx in 0..4 {
            for gz in 0..4 {
                let x = gx as f32;
                let z = gz as f32;
                let v = |dx, dz, u, vv| TerrainVertex {
                    pos: [x + dx, 2.0, z + dz],
                    uv: [u, vv],
                    layer,
                    light: 0xF0F0,
                    color,
                };
                verts.extend_from_slice(&[
                    v(0.0, 0.0, 0, 0),
                    v(0.0, 1.0, 0, uv_max),
                    v(1.0, 1.0, uv_max, uv_max),
                    v(1.0, 0.0, uv_max, 0),
                ]);
            }
        }
        verts
    };

    // Tile A: packed opaque cube quads (slot 0)
    let mut tile_a_solid = make_tile_quads(OPAQUE_LAYER, 0xFF33_66CC);
    let mut tile_a_tints = vec![0xCC_6633; 16];
    let tile_a_sides = crate::mesher::sort_tinted(&mut tile_a_solid, &mut tile_a_tints);
    let tile_a_packed = layout(&tile_a_solid, &tile_a_tints);
    let tile_a_meshlets = build_section_meshlets(&tile_a_sides, &tile_a_solid, &tile_a_packed);

    // Tile B: packed cutout quads with RECT (slot 64)
    let mut tile_b_solid = make_tile_quads(1, 0xFF22_CC55);
    tile_b_solid.truncate(15 * 4);
    let rect_cutout = |x, z, u, vv, light| TerrainVertex {
        pos: [x, 2.5, z],
        uv: [u, vv],
        layer: 1,
        light,
        color: 0xFF88_EE44,
    };
    tile_b_solid.extend_from_slice(&[
        rect_cutout(0.25, 0.125, 0, 0, 0xF4D8),
        rect_cutout(0.25, 0.875, 0, uv_max, 0xE4C8),
        rect_cutout(0.75, 0.875, uv_max, uv_max, 0xD4B8),
        rect_cutout(0.75, 0.125, uv_max, 0, 0xC4A8),
    ]);
    let mut tile_b_tints = vec![0x55_CC22; 16];
    let tile_b_sides = crate::mesher::sort_tinted(&mut tile_b_solid, &mut tile_b_tints);
    let tile_b_packed = layout(&tile_b_solid, &tile_b_tints);
    let tile_b_meshlets = build_section_meshlets(&tile_b_sides, &tile_b_solid, &tile_b_packed);

    // Tile C: packed cube + RECT + FULL spilled quad (slot 128)
    let mut tile_c_solid = Vec::with_capacity(10 * 4);
    for gx in 0..2 {
        for gz in 0..4 {
            let x = gx as f32;
            let z = gz as f32;
            let v = |dx, dz| TerrainVertex {
                pos: [x + dx, 2.0, z + dz],
                uv: [0, 0],
                layer: OPAQUE_LAYER,
                light: 0xF0F0,
                color: 0xFFEE_4422,
            };
            tile_c_solid.extend_from_slice(&[v(0.0, 0.0), v(0.0, 1.0), v(1.0, 1.0), v(1.0, 0.0)]);
        }
    }
    let rect_opaque = |x, z, u, vv, light| TerrainVertex {
        pos: [x, 2.5, z],
        uv: [u, vv],
        layer: OPAQUE_LAYER,
        light,
        color: 0xFF33_99CC,
    };
    tile_c_solid.extend_from_slice(&[
        rect_opaque(0.25, 0.125, 0, 0, 0xF4D8),
        rect_opaque(0.25, 0.875, 0, uv_max, 0xE4C8),
        rect_opaque(0.75, 0.875, uv_max, uv_max, 0xD4B8),
        rect_opaque(0.75, 0.125, uv_max, 0, 0xC4A8),
    ]);
    // A flat top, still in the up slice, but with more than two x positions: neither a
    // record nor a box quad fits it.
    let spill_v = |x: f32, z: f32| TerrainVertex {
        pos: [x - x * z * 1.2e-7, 2.25, z],
        uv: [0, 0],
        layer: OPAQUE_LAYER,
        light: 0xF0F0,
        color: 0xFFFF_4040,
    };
    tile_c_solid.extend_from_slice(&[
        spill_v(2.0, 0.0),
        spill_v(2.0, 4.0),
        spill_v(4.0, 4.0),
        spill_v(4.0, 0.0),
    ]);
    let mut tile_c_tints = vec![0x22_44EE; 10];
    let tile_c_sides = crate::mesher::sort_tinted(&mut tile_c_solid, &mut tile_c_tints);
    let tile_c_packed = layout(&tile_c_solid, &tile_c_tints);
    assert!(
        tile_c_packed.iter().any(|w| w[5] == FULL),
        "tile C must contain a FULL spilled packed quad"
    );
    let tile_c_meshlets = build_section_meshlets(&tile_c_sides, &tile_c_solid, &tile_c_packed);

    // Tile D: unpacked / wide `TerrainVertex` quads (vertex_base = 256, block 4)
    let mut tile_d_solid = make_tile_quads(OPAQUE_LAYER, 0xFF44_DDDD);
    let mut tile_d_tints = vec![0xDD_DD44; 16];
    let tile_d_sides = crate::mesher::sort_tinted(&mut tile_d_solid, &mut tile_d_tints);
    let tile_d_meshlets = build_section_meshlets(&tile_d_sides, &tile_d_solid, &[]);

    let mut p0_arena = vec![[0u32; 6]; 384];
    p0_arena[..tile_a_packed.len()].copy_from_slice(&tile_a_packed);
    p0_arena[64..64 + tile_b_packed.len()].copy_from_slice(&tile_b_packed);
    p0_arena[128..128 + tile_c_packed.len()].copy_from_slice(&tile_c_packed);
    let tile_d_words: &[[u32; 6]] = bytemuck::cast_slice(&tile_d_solid);
    p0_arena[256..256 + tile_d_words.len()].copy_from_slice(tile_d_words);

    let p0_block_slots: [u32; 16] = [1, 2, 3, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let step = 1.0 / UV_STEPS;
    let origins: [[f32; 4]; 5] = [
        [0.0, 0.0, 0.0, 0.0],
        [-8.0, -10.0, -8.0, step],
        [-4.0, -10.0, -8.0, step],
        [0.0, -10.0, -8.0, step],
        [4.0, -10.0, -8.0, step],
    ];
    let origins_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Pack parity origins"),
        size: std::mem::size_of_val(&origins) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&origins_buf, 0, bytemuck::cast_slice(&origins));

    let arena_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Pack parity arena"),
        size: (p0_arena.len() * 24) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&arena_buf, 0, bytemuck::cast_slice(&p0_arena));
    let blocks_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Pack parity blocks"),
        size: (p0_block_slots.len() * 4) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&blocks_buf, 0, bytemuck::cast_slice(&p0_block_slots));
    let page0_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Pack parity page 0"),
        layout: &g1_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: blocks_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: origins_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: crate::gfx::flat::ARENA_BINDING,
                resource: arena_buf.as_entire_binding(),
            },
        ],
    });

    // Register all 4 sections into the MeshSectionStore.
    store.insert_section(0, PACKED_BASE, &tile_a_meshlets);
    store.insert_section(0, PACKED_BASE + 64 * 4, &tile_b_meshlets);
    store.insert_section(0, PACKED_BASE + 128 * 4, &tile_c_meshlets);
    store.insert_section(0, 256, &tile_d_meshlets);

    const W: u32 = 128;
    const H: u32 = 128;
    let size = wgpu::Extent3d {
        width: W,
        height: H,
        depth_or_array_layers: 1,
    };
    let make_rt = |label: &str, format: wgpu::TextureFormat| {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = tex.create_view(&Default::default());
        (tex, view)
    };
    let (color_tex, color_view) = make_rt("Pack parity color", color_format);
    let (surface_tex, surface_view) = make_rt("Pack parity surface", SURFACE_FORMAT);
    let (depth_tex, depth_view) = make_rt("Pack parity depth", depth_format);

    let read_tex_bytes = |tex: &wgpu::Texture, bytes_per_pixel: u32| -> Vec<u8> {
        let row_bytes = W * bytes_per_pixel;
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Pack parity readback"),
            size: u64::from(row_bytes * H),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(H),
                },
            },
            size,
        );
        queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let out = slice.get_mapped_range().unwrap().to_vec();
        buf.unmap();
        out
    };

    // 1. Render reference via `horizon_material_vs_section_flat` (+ depth pre-pass).
    let ref_draws: [(u32, u32); 4] = [
        (PACKED_BASE, 16),
        (PACKED_BASE + 64 * 4, 16),
        (PACKED_BASE + 128 * 4, 10),
        (256, 16),
    ];
    {
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Pack parity ref"),
                color_attachments: &[
                    Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    }),
                    Some(wgpu::RenderPassColorAttachment {
                        view: &surface_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    }),
                ],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            rpass.set_bind_group(0, &group0, &[]);
            rpass.set_bind_group(1, &page0_group, &[]);
            layers.bind(&mut rpass);
            rpass.set_index_buffer(index_buf.slice(..), wgpu::IndexFormat::Uint32);
            if let Some(depth_pipe) = ref_flat_depth {
                rpass.set_pipeline(depth_pipe);
                for &(vbase, quads) in &ref_draws {
                    rpass.draw_indexed(0..quads * 6, vbase as i32, 0..1);
                }
            }
            rpass.set_pipeline(ref_flat_solid);
            for &(vbase, quads) in &ref_draws {
                rpass.draw_indexed(0..quads * 6, vbase as i32, 0..1);
            }
        }
        queue.submit([enc.finish()]);
    }
    let ref_color = read_tex_bytes(&color_tex, 4);
    let ref_depth = read_tex_bytes(&depth_tex, 4);
    let ref_surface = read_tex_bytes(&surface_tex, 16);
    let lit_pixels = ref_depth
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|bytes| f32::from_le_bytes(**bytes) != 0.0)
        .count();
    assert!(
        lit_pixels > 500,
        "reference pack render must cover substantial pixels (got {lit_pixels})"
    );

    // 2. Render synthesized `@mesh` via `MeshSectionStore` + `pack_mesh`.
    let mut uploads = crate::gfx::upload::Uploads::new(&device);
    {
        let mut enc = device.create_command_encoder(&Default::default());
        let calls = store
            .prepare_gpu_cull_pages(
                &device,
                &mut uploads,
                &mut enc,
                |p| (p == 0).then_some(&page0_group),
                glam::DVec3::ZERO,
                planes,
                view_proj.to_cols_array_2d(),
                [0.0, 0.0, 0.0, 0.0],
                [W as f32, H as f32],
                false,
                false,
                None,
            )
            .expect("prepare_gpu_cull_frame must succeed");
        assert!(calls > 0, "expected active mesh pages");
        {
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Pack parity mesh"),
                color_attachments: &[
                    Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    }),
                    Some(wgpu::RenderPassColorAttachment {
                        view: &surface_view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    }),
                ],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            rpass.set_bind_group(0, &group0, &[]);
            layers.bind(&mut rpass);
            let draw_pipe = |pass: &mut wgpu::RenderPass<'_>, pipe: &wgpu::RenderPipeline| {
                pass.set_pipeline(pipe);
                for pass_kind in [PASS_OPAQUE, PASS_CUTOUT] {
                    let Some(draw) = store.page_draw(0, pass_kind) else {
                        continue;
                    };
                    pass.set_bind_group(1, &page0_group, &[]);
                    pass.set_bind_group(2, draw.bind_group, &[draw.uniform_offset]);
                    pass.draw_mesh_tasks_indirect(draw.indirect_buffer, draw.indirect_offset);
                }
            };
            if pack_mesh.uses_prepass
                && let Some(depth_pipe) = pack_mesh.depth
            {
                draw_pipe(&mut rpass, depth_pipe);
            }
            draw_pipe(&mut rpass, pack_mesh.solid);
        }
        uploads.finish(&enc);
        queue.submit([enc.finish()]);
    }
    let mesh_color = read_tex_bytes(&color_tex, 4);
    let mesh_depth = read_tex_bytes(&depth_tex, 4);
    let mesh_surface = read_tex_bytes(&surface_tex, 16);

    assert_eq!(
        mesh_color, ref_color,
        "pack material @mesh color target must match flat vertex reference pixel-for-pixel"
    );
    assert_eq!(
        mesh_depth, ref_depth,
        "pack material @mesh depth target must match flat vertex reference pixel-for-pixel"
    );
    assert_eq!(
        mesh_surface, ref_surface,
        "pack material @mesh surface (Rgba32Uint) target must match flat vertex reference pixel-for-pixel"
    );
}
