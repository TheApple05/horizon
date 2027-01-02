use super::*;
use crate::graphics::LeafCullingMode;
use crate::mesher::{MeshScratch, TerrainSource, source_tests};
use horizon_core::biome::BiomeZoom;
use horizon_world::block_render::FaceVisibility;

#[test]
fn opt_in_faces_keep_their_light_and_owner_after_edits_and_pack_removal() {
    let (_fixture, assets, mut render, tables, biomes) = source_tests::fixture();
    let temp = tempfile::tempdir().unwrap();
    let resource = ResourceRoot::directory(temp.path().to_path_buf());
    let load = || {
        Landscape::load(
            &resource,
            &assets.registry,
            &mut Sprites::new(resource.source().clone()),
        )
    };
    assert!(load().is_none());
    let folder = temp.path().join("assets/riverlight");
    std::fs::create_dir_all(&folder).unwrap();
    let marker = folder.join("geometry.json");
    std::fs::write(&marker, b"{").unwrap();
    assert!(load().is_none());
    std::fs::write(&marker, br#"{"understorey":false}"#).unwrap();
    let mut terrain = load().unwrap();
    // Substitute one fixture face for the grass block. The other part stays
    // an extended quad, as a resource pack can supply on that same block.
    terrain.kinds[1] = Kind::Meadow;
    terrain.blade = Some(7);
    for (variant, model) in render.model_catalog.models_mut() {
        if variant.model == "fixture:block/low" {
            model.faces[0].quad.positions =
                [[0., 1., 0.], [0., 1., 1.], [1., 1., 1.], [1., 1., 0.]];
        }
    }
    let mut chunk = Chunk::with_layout(-1, 0, crate::chunk::ColumnLayout::new(0, 16).unwrap());
    chunk.set(15, 4, 6, 1);
    std::sync::Arc::make_mut(&mut chunk.sections[0]).light =
        crate::chunk::Light::full(&[0xf3; 4096]);
    let run = |render: &super::super::RenderAssets, column: &Chunk, old| {
        let mut mesher = Mesher {
            hidden_states: &[],
            part_tables: Default::default(),
            model_data: &[],
            nether_shading: false,
            shader_pack_lighting: false,
            separate_ao: false,
            shader_pack: true,
            looks: true,
            assets: &assets,
            render,
            tables: &tables,
            biomes: &biomes,
            visibility: FaceVisibility::empty(),
            zoom: BiomeZoom::new(0),
            blend_radius: 0,
            smooth_lighting: false,
            cutout_leaves: true,
            opaque_ice: false,
            translucent_layers: &[],
            leaf_culling: LeafCullingMode::Off,
        };
        let mut region = [[None; 3]; 3];
        region[1][1] = Some(column);
        mesher.mesh_reusing(&region, 0, old, &mut MeshScratch::default())
    };
    let original = run(&render, &chunk, SectionMesh::default());
    render.riverlight = Some(terrain);
    let shaped = run(&render, &chunk, SectionMesh::default());
    assert_eq!(original.blades.len(), 0);
    assert_eq!(shaped.blades.len(), 1);
    assert!(!shaped.solid.iter().any(|v| v.layer == 7));
    assert!(shaped.sprite_layers.contains(&7));
    let patches = shaped.blades.clone();
    let (_, count, blade) = patches[0].instance([-15., -5., -6.], 1.).unwrap();
    assert!(count > 0);
    assert_eq!(blade.material[0], 7);
    assert_eq!(blade.corners[2][3], 0x30f0 as f32);
    assert!(blade.corners.iter().flatten().all(|c| c.is_finite()));
    assert_eq!(shaped.solid_looks.len() * 4, shaped.solid.len());
    assert_eq!(shaped.solid_sources.len() * 4, shaped.solid.len());
    assert!(
        shaped
            .solid_sources
            .iter()
            .all(|s| *s == TerrainSource::new(1, [15, 4, 6], 0, false))
    );
    assert_eq!(shaped.visibility, original.visibility);
    assert_eq!(shaped.lights, original.lights);
    let before = bytemuck::cast_slice::<_, u8>(&shaped.solid).to_vec();
    chunk.set(15, 4, 6, 0);
    let empty = run(&render, &chunk, shaped);
    assert!(empty.blades.is_empty());
    assert!(empty.solid.is_empty() && empty.solid_sources.is_empty());
    chunk.set(15, 4, 6, 1);
    let rebuilt = run(&render, &chunk, empty);
    assert_eq!(rebuilt.blades, patches);
    assert_eq!(bytemuck::cast_slice::<_, u8>(&rebuilt.solid), before);
    // A neighbouring water source changes this same host into 16 bank
    // patches. The samples either side of a tile edge must remain identical.
    render.riverlight.as_mut().unwrap().kinds[2] = Kind::Water;
    chunk.set(14, 4, 6, 2);
    let bank = run(&render, &chunk, rebuilt);
    assert_eq!(bank.blades.len(), 16);
    let points = bank
        .blades
        .iter()
        .map(|p| {
            let (_, _, instance) = p.instance([-15., -5., -6.], 1.).unwrap();
            instance.corners.map(|[x, y, z, _]| Vec3::new(x, y, z))
        })
        .collect::<Vec<_>>();
    for (tile, [a, b, c, d]) in points.iter().copied().enumerate() {
        assert!((c - a).cross(b - d).y > 0.);
        if tile % 4 != 3 {
            assert_eq!([b, c], [points[tile + 1][0], points[tile + 1][3]]);
        }
        if tile < 12 {
            assert_eq!([d, c], [points[tile + 4][0], points[tile + 4][1]]);
        }
    }
    chunk.set(14, 4, 6, 0);
    std::fs::remove_file(&marker).unwrap();
    render.riverlight = load();
    assert!(render.riverlight.is_none());
    let vanilla = run(&render, &chunk, bank);
    assert!(vanilla.blades.is_empty());
    assert_eq!(
        bytemuck::cast_slice::<_, u8>(&vanilla.solid),
        bytemuck::cast_slice::<_, u8>(&original.solid)
    );
}

#[test]
fn bend_clay_face_stays_sloped_under_seagrass() {
    let (_fixture, assets, _render, _tables, _biomes) = source_tests::fixture();
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("assets/riverlight");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("geometry.json"), b"{}").unwrap();
    let resource = ResourceRoot::directory(temp.path().to_path_buf());
    let mut terrain = Landscape::load(
        &resource,
        &assets.registry,
        &mut Sprites::new(resource.source().clone()),
    )
    .unwrap();
    terrain.kinds = vec![
        Kind::Open,
        Kind::Soil,
        Kind::Water,
        Kind::Aquatic { upper: false },
        Kind::Aquatic { upper: true },
        Kind::Fixed,
    ]
    .into_boxed_slice();
    // Saved bend at (-565,61,68). The west column is two cells deep,
    // the east column one. Roots occupy just the north-west quarter.
    let mut chunk = Chunk::with_layout(-36, 4, crate::chunk::ColumnLayout::new(48, 32).unwrap());
    for x in 10..=11 {
        for z in 3..=4 {
            chunk.set(x, 60, z, 1);
            chunk.set(x, 61, z, if x == 10 { 2 } else { 1 });
            chunk.set(x, 62, z, 2);
        }
    }
    let masks = |column: &Chunk| {
        let mut region = [[None; 3]; 3];
        region[1][1] = Some(column);
        let pad = Padded::new(&region, 0);
        [13, 14].map(|y| terrain.stencil(&pad, IVec3::new(11, y, 4)))
    };
    let expected = [Some((0xaf, 0x50)), Some((0x0a, 0xf5))];
    assert_eq!(masks(&chunk), expected);
    chunk.set(10, 61, 3, 3);
    assert_eq!(masks(&chunk), expected);
    chunk.set(10, 62, 3, 4);
    assert_eq!(masks(&chunk), expected);
    chunk.set(10, 61, 3, 5);
    assert_eq!(masks(&chunk), [None, None]);
}
