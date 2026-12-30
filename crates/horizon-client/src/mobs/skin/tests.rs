use super::*;
use crate::gfx::entity_skin::expand;
use crate::mobs::{Mob, MobData, MobTypes, render};

#[test]
fn an_arm_belongs_to_the_last_visible_body_pose() {
    let model = Arc::new(Part::parse(
        "root",
        &serde_json::json!({"children": {"body": {
            "pose": [2, 3, 0, 0.4, -0.1, 0, 1, 0.75, 1],
            "children": {"left_arm": {"pose": [5, 2, -1, 0, 0.7, -0.3]}}
        }}}),
    ));
    let mut poses = Poses::new(&model);
    let mut models = SkinModels::default();
    let mut frame = SkinFrame::default();
    let mut skin = Skin::new(&mut models, &mut frame);
    let base = glam::Mat4::from_rotation_y(0.33);
    let paint = Paint {
        uv: [0.0, 0.0, 1.0, 1.0],
        scroll: 0.0,
        color: !0,
        light: 0,
        overlay: 0,
    };
    assert!(skin.draw(&model, base, &poses, paint));
    for offset in [0.0, -1.0] {
        let expected = render::part_matrix(&model, base, &poses, "left_arm", offset).unwrap();
        let arm = skin.arm_matrix(&model, base, &poses, true, offset).unwrap();
        assert_eq!(
            arm.to_cols_array().map(f32::to_bits),
            expected.to_cols_array().map(f32::to_bits)
        );
    }
    poses.visible("body", false);
    assert!(skin.arm_matrix(&model, base, &poses, true, 0.0).is_none());
    assert!(skin.draw(&model, base, &poses, paint));
    assert!(skin.arm_matrix(&model, base, &poses, true, 0.0).is_none());
}

#[test]
fn a_kept_pose_moves_and_turns_with_its_entity() {
    let model = Arc::new(Part::parse(
        "root",
        &serde_json::json!({
            "pose": [0, 2, 0, 0.3, 0, 0, 1, 1, 1],
            "polygons": [[[0, 0, 0, 0, 0], [0, 16, 0, 0, 1],
                          [0, 16, 16, 1, 1], [0, 0, 16, 1, 0]]],
            "normals": [[1, 0, 0]]
        }),
    ));
    let paint = Paint {
        uv: [0.0, 0.0, 1.0, 1.0],
        scroll: 0.0,
        color: !0,
        light: 0,
        overlay: 0,
    };
    let poses = Poses::new(&model);
    let stands = |x: f32, turn: f32| {
        glam::Mat4::from_translation(glam::Vec3::new(x, 1.0, -30.0))
            * glam::Mat4::from_rotation_y(turn)
            * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
    };
    let mut models = SkinModels::default();
    let mut posed = |base| {
        let mut frame = SkinFrame::default();
        let mut skin = Skin::new(&mut models, &mut frame);
        assert!(skin.draw(&model, base, &poses, paint));
        let bounds = skin.bounds;
        (frame, bounds)
    };
    let (then, bounds) = posed(stands(1.0, 0.4));
    let mut kept = Retained::default();
    kept.copy(&then, (0, 0, 0), bounds, stands(1.0, 0.4));
    // Moved, then moved and turned: what posing it there would draw.
    for base in [stands(3.0, 0.4), stands(3.0, 1.9)] {
        let (expected, expected_bounds) = posed(base);
        let mut frame = SkinFrame::default();
        let got = kept.push(&mut frame, base).unwrap();
        assert_eq!(frame.vertices, expected.vertices);
        for (a, b) in frame.parts.iter().zip(&expected.parts) {
            for (a, b) in a
                .matrix
                .iter()
                .chain(&a.normal)
                .zip(b.matrix.iter().chain(&b.normal))
            {
                assert!((a - b).abs() < 1.0e-5, "{a} {b}");
            }
        }
        let (lo, hi) = expected_bounds.unwrap();
        // A turned box's bounds only grow.
        assert!((got.0 - lo).max_element() < 1.0e-5 && (hi - got.1).max_element() < 1.0e-5);
    }
    // Squashed: the normals keep their length.
    let squashed = stands(3.0, 0.4) * glam::Mat4::from_scale(glam::Vec3::new(1.3, 0.7, 1.3));
    let mut frame = SkinFrame::default();
    kept.push(&mut frame, squashed);
    for part in &frame.parts {
        for column in glam::Mat3::from_cols_array(&part.normal).to_cols_array_2d() {
            assert!((glam::Vec3::from_array(column).length() - 1.0).abs() < 1.0e-5);
        }
    }
}

#[test]
fn rotation_cache_can_be_bypassed_between_frames() {
    let model = Arc::new(Part::parse(
        "root",
        &serde_json::json!({
            "pose": [0, 0, 0, 0, 0, 0, 1, 1, 1],
            "polygons": [[[0, 0, 0, 0, 0], [0, 16, 0, 0, 1],
                          [0, 16, 16, 1, 1], [0, 0, 16, 1, 0]]],
            "normals": [[1, 0, 0]]
        }),
    ));
    let mut models = SkinModels::default();
    let mut frame = SkinFrame::default();
    let mut store = Vec::new();
    let paint = Paint {
        uv: [0.125, 0.25, 0.75, 0.875],
        scroll: 0.0,
        color: 0xff80_c0ff,
        light: 0x70a0,
        overlay: 0,
    };
    for (i, enabled) in [false, true, false, true].into_iter().enumerate() {
        let mut poses = Poses::new(&model);
        poses.get("root")[3..6].copy_from_slice(&[0.3 + i as f32 * 0.1, -0.7, 1.2]);
        let base = glam::Mat4::from_scale(glam::Vec3::new(-0.75, 1.25, 0.5));
        let mut expected = Vec::new();
        render::draw(
            &model,
            base,
            &poses,
            paint.uv,
            paint.color,
            paint.light,
            paint.overlay,
            &mut expected,
        );
        let before: Vec<_> = models.rotations.0.iter().map(|r| r.key).collect();
        models.set_rotation_cache_enabled(enabled);
        models.begin(&mut frame, store.len() as u32);
        assert!(Skin::new(&mut models, &mut frame).draw(&model, base, &poses, paint));
        let after: Vec<_> = models.rotations.0.iter().map(|r| r.key).collect();
        if enabled {
            assert_ne!(before, after, "enabled cache must record the new rotation");
        } else {
            assert_eq!(
                before, after,
                "bypass must not access or populate the cache"
            );
        }
        store.extend_from_slice(&frame.new_model);
        frame.handed();
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&expand(&store, &frame)),
            bytemuck::cast_slice::<_, u8>(&expected),
        );
    }
}

#[test]
fn a_rigid_creeper_uses_the_same_vertices_and_falls_back_when_edited() {
    let mut root = Part::parse(
        "root",
        &serde_json::json!({
            "pose": [0,0,0,0,0,0,1,1,1]
        }),
    );
    for (i, name) in [
        "left_front_leg",
        "body",
        "head",
        "right_front_leg",
        "left_hind_leg",
        "right_hind_leg",
    ]
    .into_iter()
    .enumerate()
    {
        root.children.push(Part::parse(
            name,
            &serde_json::json!({
                "pose": [i,6,2,0,0,0,1,1,1],
                "polygons": [[[0,0,0,0,0], [0,16,0,0,1], [0,16,16,1,1], [0,0,16,1,0]]],
                "normals": [[1,0,0]]
            }),
        ));
    }
    let model = Arc::new(root);
    let paint = Paint {
        uv: [0., 0., 0.5, 0.5],
        scroll: 0.,
        color: 0xfffedcba,
        light: 0x70a0,
        overlay: 0,
    };
    for case in 0..5 {
        let mut poses = Poses::new(&model);
        poses.xrot("head", -0.19);
        poses.yrot("head", 0.83);
        poses.xrot("left_hind_leg", 0.91);
        poses.xrot("right_front_leg", 0.91);
        let mut base = glam::Mat4::from_rotation_y(-1.13);
        match case {
            1 => poses.visible("head", false),
            2 => poses.xrot("left_front_leg", -0.75),
            3 => base *= glam::Mat4::from_scale(glam::Vec3::new(1., 1.1, 1.)),
            4 => poses.get("body")[1] += 2.0,
            _ => {}
        }
        let mut frame = SkinFrame::default();
        let mut models = SkinModels {
            creeper_poses: true,
            ..Default::default()
        };
        let mut skin = Skin::new(&mut models, &mut frame);
        assert!(skin.draw(&model, base, &poses, paint));
        let (lo, hi) = skin.bounds.unwrap();
        assert_eq!(frame.parts.len(), if case == 0 { 3 } else { 7 });
        let mut expected = Vec::new();
        render::draw(
            &model,
            base,
            &poses,
            paint.uv,
            paint.color,
            paint.light,
            paint.overlay,
            &mut expected,
        );
        let actual = expand(&frame.new_model, &frame);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&actual),
            bytemuck::cast_slice::<_, u8>(&expected)
        );
        for v in actual {
            let p = glam::Vec3::from_array(v.pos);
            assert!(
                p.cmpge(lo - glam::Vec3::splat(1e-5)).all()
                    && p.cmple(hi + glam::Vec3::splat(1e-5)).all()
            );
        }
    }
}

#[test]
fn reused_rotations_keep_scaled_and_animated_vertices_bit_exact() {
    let leaf = |name: &str| {
        Part::parse(
            name,
            &serde_json::json!({
                "pose": [0, 0, 0, 0, 0, 0, 1, 1, 1],
                "polygons": [[[0, 0, 0, 0, 0], [0, 16, 0, 0, 1],
                              [0, 16, 16, 1, 1], [0, 0, 16, 1, 0]]],
                "normals": [[1, 0, 0]]
            }),
        )
    };
    let mut root = leaf("root");
    let mut child = leaf("child");
    child.children.push(leaf("tip"));
    root.children.push(child);
    let model = Arc::new(root);
    let mut models = SkinModels::default();
    let mut frame = SkinFrame::default();
    let mut store = Vec::new();
    let angles = [0.0, -0.0, 0.7, f32::from_bits(0.7f32.to_bits() + 1), -1.2];
    // More distinct rotations than the cache holds, interspersed with hits.
    // Translation, parent transforms and scale keep changing under a reused
    // rotation, including mirrored and nonuniform normal stacks.
    for i in 0..512 {
        let mut poses = Poses::new(&model);
        for (j, name) in ["root", "child", "tip"].into_iter().enumerate() {
            let pose = poses.get(name);
            pose[0] = i as f32 * 0.03125;
            pose[1] = j as f32 * -2.25;
            pose[3] = angles[(i + j) % angles.len()];
            pose[4] = if i % 3 == 0 { i as f32 * 0.013 } else { 0.0 };
            pose[5] = angles[(i / 2 + j) % angles.len()];
            pose[6..9].copy_from_slice(match (i + j) % 4 {
                0 => &[1.0, 1.0, 1.0],
                1 => &[-1.0, 1.0, -1.0],
                2 => &[0.75, 1.25, 0.5],
                _ => &[0.0, 0.0, 0.0],
            });
        }
        if i % 17 == 0 {
            poses.visible("child", false);
        }
        if i % 19 == 0 {
            poses.skip_draw("root");
        }
        let base = glam::Mat4::from_translation(glam::Vec3::new(i as f32 * 0.1, -3.25, 7.0))
            * glam::Mat4::from_rotation_y(i as f32 * 0.017);
        let paint = Paint {
            uv: [0.125, 0.25, 0.75, 0.875],
            scroll: 0.0,
            color: 0xff80_c0ff,
            light: 0x70a0,
            overlay: 0,
        };
        let mut expected = Vec::new();
        render::draw(
            &model,
            base,
            &poses,
            paint.uv,
            paint.color,
            paint.light,
            paint.overlay,
            &mut expected,
        );
        models.begin(&mut frame, store.len() as u32);
        assert!(Skin::new(&mut models, &mut frame).draw(&model, base, &poses, paint));
        store.extend_from_slice(&frame.new_model);
        frame.handed();
        let actual = expand(&store, &frame);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&actual),
            bytemuck::cast_slice::<_, u8>(&expected),
            "draw {i}"
        );
    }
}

/// Draws recorded without a position and pushed again at one are the
/// draws posed there.
#[test]
fn retained_draws_land_where_posed_draws_do() {
    let mut root = Part::parse(
        "root",
        &serde_json::json!({
            "pose": [0, 0, 0, 0.4, -0.3, 0.2, 1, 1, 1],
            "polygons": [[[0, 0, 0, 0, 0], [0, 16, 0, 0, 1],
                          [0, 16, 16, 1, 1], [0, 0, 16, 1, 0]]],
            "normals": [[1, 0, 0]]
        }),
    );
    root.children.push(root.clone());
    let model = Arc::new(root);
    let poses = Poses::new(&model);
    let paint = Paint {
        uv: [0.0, 0.0, 1.0, 1.0],
        scroll: 0.0,
        color: !0,
        light: 0x70a0,
        overlay: 0,
    };
    let local = glam::Mat4::from_rotation_y(0.7);
    let at = glam::Vec3::new(5.25, -3.5, 11.0);
    let (mut models, mut frame) = (SkinModels::default(), SkinFrame::default());
    models.begin(&mut frame, 0);
    let mut skin = Skin::new(&mut models, &mut frame);
    assert!(skin.draw(
        &model,
        glam::Mat4::from_translation(at) * local,
        &poses,
        paint
    ));
    let bounds = skin.bounds.take().unwrap();
    let store = skin.frame.new_model.clone();
    let posed = expand(&store, skin.frame);
    let retained = skin.record(|skin| assert!(skin.draw(&model, local, &poses, paint)));
    assert!(skin.bounds.is_none());
    skin.replay(&retained, at);
    let replayed = expand(&store, skin.frame);
    assert_eq!(replayed.len(), 2 * posed.len());
    for (a, b) in posed.iter().zip(&replayed[posed.len()..]) {
        assert!(glam::Vec3::from(a.pos).abs_diff_eq(glam::Vec3::from(b.pos), 1e-5));
        assert_eq!((a.uv, a.color), (b.uv, b.color));
    }
    let kept = skin.bounds.unwrap();
    assert!(bounds.0.abs_diff_eq(kept.0, 1e-5) && bounds.1.abs_diff_eq(kept.1, 1e-5));
}

#[test]
fn restart_clears_models_and_marks_frame_reset() {
    let mut models = SkinModels::default();
    let mut frame = SkinFrame::default();
    frame.jobs.push(Default::default());
    frame
        .parts
        .push(SkinPart::new(glam::Mat4::ZERO, glam::Mat3::ZERO));
    frame.vertices = 4;
    frame.outline_jobs.push(Default::default());
    frame.outline_vertices = 4;
    assert!(frame.pending());

    models.restart(&mut frame);
    frame.clear_draws();

    assert_eq!(models.vertices, 0);
    assert_eq!(frame.base, 0);
    assert_eq!(frame.vertices, 0);
    assert_eq!(frame.outline_vertices, 0);
    assert!(frame.jobs.is_empty());
    assert!(frame.parts.is_empty());
    assert!(frame.outline_jobs.is_empty());
    assert!(frame.reset);
}

/// Every vanilla mob, at a few ages and turns: the GPU path's vertices
/// (its jobs expanded as `entity_skin.wgsl` does) are the CPU path's, to
/// the bit and in the same order, for each mob it takes; the mobs it
/// leaves to the CPU draw exactly as before. Twice: with the eyes render
/// type's layers left to the CPU (improved transparency on), then posed
/// too with a horse's markings and a slime's outer cube (`SkinModels::tagged`).
/// Needs the prepared resources.
#[test]
fn posed_on_the_gpu_every_mob_draws_what_the_cpu_draws() {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1");
    if !root.join("entity-models.json").exists() {
        eprintln!("no prepared resources: skipped");
        return;
    }
    let types = MobTypes::load(&root).unwrap();
    let data = MobData {
        states: Vec::new(),
        placements: Default::default(),
        heightmaps: Default::default(),
        animations: MobData::load_animations(&root),
        biome_tags: Default::default(),
        entity_tags: Default::default(),
        villager_hats: Default::default(),
        cem: Default::default(),
        random_textures: Default::default(),
        emissive: Default::default(),
        blinks: Default::default(),
        pois: Default::default(),
        species_placements: Default::default(),
        mod_spawns: Default::default(),
        resolved: Default::default(),
    };
    // Every texture its own rect, so a swapped texture shows.
    let atlas = |name: &str| {
        let h = name
            .bytes()
            .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
        let u = (h % 61) as f32 / 64.0;
        let v = (h / 61 % 61) as f32 / 64.0;
        Some([u, v, u + 1.0 / 64.0, v + 1.0 / 32.0])
    };
    let camera = glam::DVec3::new(0.3, 62.0, -4.0);
    let mut models = SkinModels::default();
    let mut frame = SkinFrame::default();
    let mut store: Vec<crate::gfx::entity_skin::SkinVertex> = Vec::new();
    let (mut posed, mut kept) = (0, 0);
    let mut ids: Vec<_> = types.types.keys().cloned().collect();
    ids.sort();
    // The mobs posed at least once, without and with the tagged layers.
    let mut taken = [std::collections::BTreeSet::new(), Default::default()];
    for eyes in [false, true] {
        for (n, id) in ids.iter().enumerate() {
            let kind = Arc::new(types.types[id].clone());
            for (age, yaw) in [(0u32, 0.0f32), (37, 123.0), (412, -71.5)] {
                let at = horizon_core::geometry::Vec3::new(1.5 + n as f64 % 5.0, 64.0, 3.25);
                let mut m = Mob::new(n as u32 + 1, kind.clone(), at, yaw);
                m.previous = horizon_core::geometry::Vec3::new(at.x - 0.1, at.y, at.z + 0.05);
                m.age = age;
                m.limb_speed = 0.6;
                m.limb_position = age as f32 * 0.37;
                // A farmer: its type, profession and level layers repeat
                // the body's draw (`Skin::draw` reuses its walk).
                if matches!(
                    id.as_str(),
                    "minecraft:villager" | "minecraft:zombie_villager"
                ) {
                    m.extra.profession = crate::mobs::villager::ProfessionState::from_index(5);
                    m.extra.villager_level = 3;
                }
                // White field markings (`entityTranslucent`).
                if id == "minecraft:horse" {
                    m.extra.variant2 = 2;
                }
                let mut cpu = Vec::new();
                render::render_with(
                    &m,
                    0.4,
                    camera,
                    &atlas,
                    0x50a0,
                    &data,
                    &Default::default(),
                    &[],
                    &mut cpu,
                );
                models.begin(&mut frame, store.len() as u32);
                models.tagged = eyes;
                let mut gpu = Vec::new();
                let mut skin = Skin::new(&mut models, &mut frame);
                render::render_skinned(
                    &m,
                    0.4,
                    camera,
                    &atlas,
                    0x50a0,
                    &data,
                    &Default::default(),
                    Default::default(),
                    None,
                    &mut gpu,
                    &mut skin,
                );
                let bounds = skin.bounds;
                if frame.reset {
                    store.clear();
                }
                assert_eq!(store.len() as u32, frame.base);
                store.extend_from_slice(&frame.new_model);
                frame.handed();
                if frame.jobs.is_empty() {
                    kept += 1;
                    assert_eq!(
                        bytemuck::cast_slice::<_, u8>(&gpu),
                        bytemuck::cast_slice::<_, u8>(&cpu),
                        "{id} age {age}: the CPU path changed"
                    );
                    continue;
                }
                posed += 1;
                taken[usize::from(eyes)].insert(id.as_str());
                assert!(gpu.is_empty(), "{id}: a posed mob left vertices on the CPU");
                let expanded = expand(&store, &frame);
                assert_eq!(expanded.len(), cpu.len(), "{id} age {age}: vertex count");
                for (i, (a, b)) in expanded.iter().zip(&cpu).enumerate() {
                    assert_eq!(
                        bytemuck::bytes_of(a),
                        bytemuck::bytes_of(b),
                        "{id} age {age} vertex {i}: {a:?} != {b:?}"
                    );
                }
                // The culling bounds hold every vertex.
                let (lo, hi) = bounds.expect("a posed mob has bounds");
                for v in &cpu {
                    let p = glam::Vec3::from_array(v.pos);
                    assert!(
                        p.cmpge(lo - 1e-4).all() && p.cmple(hi + 1e-4).all(),
                        "{id}: {p} outside {lo}..{hi}"
                    );
                }
            }
        }
    }
    eprintln!("posed on the GPU: {posed} mob draws; kept on the CPU: {kept}");
    assert!(posed > 2 * 3 * 40, "only {posed} draws took the GPU path");
    let added: Vec<_> = taken[1].difference(&taken[0]).copied().collect();
    eprintln!("posed only with the tagged layers: {added:?}");
    for id in [
        "minecraft:spider",
        "minecraft:cave_spider",
        "minecraft:enderman",
        "minecraft:phantom",
        "minecraft:copper_golem",
        "minecraft:horse",
        "minecraft:slime",
    ] {
        assert!(added.contains(&id), "{id} not posed with its tagged layers");
    }
    assert!(taken[0].is_subset(&taken[1]));
}

/// `BatModel` and `BabyTurtleModel` draw with `entityCutoutCull`: their
/// zero-depth ears, wings, feet and legs put two quads in one place, and
/// only culling tells them apart. Their vertices ask for the shaded cull
/// encoding, other mobs keep -127, on both paths (the whole-mob test above
/// holds them bit-equal).
#[test]
fn only_culled_render_types_ask_for_culled_back_faces() {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1");
    if !root.join("entity-models.json").exists() {
        eprintln!("no prepared resources: skipped");
        return;
    }
    let types = MobTypes::load(&root).unwrap();
    let turtle = &types.types["minecraft:turtle"];
    let baby_turtle = turtle.layer("turtle_baby#main").expect("baby turtle model");
    let cases: [(&str, &std::sync::Arc<crate::mobs::Part>, i8, u32); 5] = [
        (
            "minecraft:bat",
            &types.types["minecraft:bat"].model,
            crate::mesher::SHADED_CULL_W,
            1,
        ),
        (
            "minecraft:turtle_baby",
            baby_turtle,
            crate::mesher::SHADED_CULL_W,
            1,
        ),
        ("minecraft:turtle", &turtle.model, -127, 0),
        (
            "minecraft:cow",
            &types.types["minecraft:cow"].model,
            -127,
            0,
        ),
        (
            "minecraft:cat",
            &types.types["minecraft:cat"].model,
            -127,
            0,
        ),
    ];
    for (id, model, w, _) in cases {
        let mut part = vec![&**model];
        let mut seen = 0;
        while let Some(p) = part.pop() {
            for poly in &p.polygons {
                let n = poly.vertex_normal(ModelNormals::new(glam::Mat4::IDENTITY));
                assert_eq!(n[3], w, "{id}");
                seen += 1;
            }
            part.extend(&p.children);
        }
        assert!(seen > 0, "{id} has polygons");
    }
    // The GPU path flags the job, the CPU path the polygons.
    let mut models = SkinModels::default();
    let mut frame = SkinFrame::default();
    for (id, model, _, cull) in cases {
        models.begin(&mut frame, 0);
        let mut skin = Skin::new(&mut models, &mut frame);
        assert!(skin.draw(
            model,
            glam::Mat4::IDENTITY,
            &Poses::default(),
            Paint {
                uv: [0.0, 0.0, 1.0, 1.0],
                scroll: 0.0,
                color: u32::MAX,
                light: 0,
                overlay: 0
            },
        ));
        assert!(frame.jobs.iter().all(|j| j.cull == cull), "{id}");
        frame.clear_draws();
    }
}

/// The armor stand's models (`ArmorStandRenderer`: the stand, the small
/// one, their armour layers) posed like a stand: turned arms and head, a
/// hidden part (scale 0, as a stand without arms or base plate), the
/// armour glint on one layer. The GPU path draws what the CPU path draws,
/// to the bit. Needs the prepared resources.
#[test]
fn armor_stand_models_pose_on_the_gpu_as_on_the_cpu() {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local/horizon-client/26.4.1");
    if !root.join("entity-models.json").exists() {
        eprintln!("no prepared resources: skipped");
        return;
    }
    let document = crate::mobs::EntityModelDocument::load(&root).unwrap();
    let base = glam::Mat4::from_translation(glam::Vec3::new(2.5, -1.0, 6.25))
        * glam::Mat4::from_rotation_y(2.1)
        * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
        * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));
    let (mut models, mut frame) = (SkinModels::default(), SkinFrame::default());
    let mut store = Vec::new();
    let mut drawn = 0;
    for model in ["armor_stand", "armor_stand_small"] {
        for slot in ["main", "helmet", "chestplate", "leggings", "boots"] {
            let key = format!("minecraft:{model}#{slot}");
            let part = Arc::new(document.model(&key).unwrap_or_else(|| panic!("no {key}")));
            let mut poses = Poses::new(&part);
            for (name, turn) in [("head", [0.3, -0.7, 0.1]), ("left_arm", [-1.2, 0.4, 0.25])] {
                if poses.has(name) {
                    poses.get(name)[3..6].copy_from_slice(&turn);
                }
            }
            for hidden in ["base_plate", "right_arm"] {
                if poses.has(hidden) {
                    poses.get(hidden)[6..9].copy_from_slice(&[0.0; 3]);
                }
            }
            let overlay = if slot == "chestplate" {
                render::ARMOR_GLINT
            } else {
                0
            };
            let uv = [0.125, 0.25, 0.1875, 0.28125];
            let mut cpu = Vec::new();
            render::draw(
                &part,
                base,
                &poses,
                uv,
                0xff80_c0ff,
                0x70a0,
                overlay,
                &mut cpu,
            );
            models.begin(&mut frame, store.len() as u32);
            let mut gpu = Vec::new();
            let mut skin = Skin::new(&mut models, &mut frame);
            let paint = (uv, 0.0, 0xff80_c0ff, 0x70a0, overlay);
            render::put(
                &mut Some(&mut skin),
                &part,
                base,
                &poses,
                paint.0,
                paint.1,
                paint.2,
                paint.3,
                paint.4,
                &mut gpu,
            );
            if frame.reset {
                store.clear();
            }
            store.extend_from_slice(&frame.new_model);
            frame.handed();
            assert!(gpu.is_empty(), "{key} stayed on the CPU");
            let expanded = expand(&store, &frame);
            assert_eq!(expanded.len(), cpu.len(), "{key}: vertex count");
            assert!(!cpu.is_empty(), "{key} drew nothing");
            for (i, (a, b)) in expanded.iter().zip(&cpu).enumerate() {
                assert_eq!(
                    bytemuck::bytes_of(a),
                    bytemuck::bytes_of(b),
                    "{key} vertex {i}: {a:?} != {b:?}"
                );
            }
            drawn += 1;
        }
    }
    assert_eq!(drawn, 10);
}
