//! The block atlas is read with nearest texels, blended between the two nearest levels: our
//! probe packs (#9307) read `gtexture` in gbuffers_terrain, and the atlas as a custom texture in
//! composite, at levels 0.5 and 1.25 in Iris 1.11.7, and got the two nearest levels mixed.
use super::destination_tests::Fixture;
use super::*;
use std::io::{Cursor, Write};

const VERTEX: &str = "#version 120\nvarying vec2 uv;\nvoid main() { uv = gl_MultiTexCoord0.xy; gl_Position = ftransform(); }\n";

/// The atlas as composite's `noisetex`, read at levels 0.5 (red) and 0.25 (green).
fn pack() -> Post {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, source: &str| {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(source.as_bytes()).unwrap();
    };
    add(
        "shaders/shaders.properties",
        "texture.composite.noisetex=minecraft:textures/atlas/blocks.png\n",
    );
    add("shaders/composite.vsh", VERTEX);
    add(
        "shaders/composite.fsh",
        "#version 130\nuniform sampler2D noisetex;\nvoid main() {\n/* DRAWBUFFERS:0 */\n\
         \x20   gl_FragData[0] = vec4(textureLod(noisetex, vec2(0.5), 0.5).r, textureLod(noisetex, vec2(0.5), 0.25).r, 0.0, 1.0);\n}\n",
    );
    let pack = horizon_shaders::Pack::from_zip_bytes(
        "original-atlas-levels",
        zip.finish().unwrap().into_inner(),
    )
    .unwrap();
    let mut macros = horizon_shaders::Macros::standard();
    let (properties, _) = horizon_shaders::read_properties(&pack, &mut macros);
    horizon_shaders::load_post(&pack, "", &properties, &macros, &Default::default())
}

/// A 4x4 atlas whose first level is black and second white.
fn atlas(gpu: &Fixture) -> wgpu::TextureView {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Original two-level atlas"),
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 2,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, side, value) in [(0u32, 4u32, 0u8), (1, 2, 255)] {
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[value, value, value, 255].repeat((side * side) as usize),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
        );
    }
    texture.create_view(&Default::default())
}

#[test]
fn the_atlas_blends_its_two_nearest_levels() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    // The pack reads no lightmap: any texture serves.
    let lightmap = atlas(&gpu);
    let mut post = PackPost::new(
        &gpu.device,
        &gpu.queue,
        &gpu.adapter,
        pack(),
        wgpu::TextureFormat::Rgba8Unorm,
        World {
            atlas: Some((atlas(&gpu), [4, 4])),
            material_maps: None,
            lightmap,
            terrain: None,
            block_ids: &[],
            sprite_rects: &[],
            celestial: None,
            gui_size: [16, 16],
            clouds: None,
            weather: false,
            hand: false,
        },
        &Default::default(),
    )
    .expect("the pack runs");
    for p in gpu.render(&mut post, [4, 4]) {
        if !gpu.blends_exactly() {
            // A hardware adapter: both between the two levels, 0.25 nearer level 0.
            assert!(0 < p[1] && p[1] < p[0] && p[0] < 255, "{p:?}");
            continue;
        }
        // Half of white, and a quarter (within the blend's 8-bit weight).
        assert!(p[0].abs_diff(128) <= 2 && p[1].abs_diff(64) <= 2, "{p:?}");
    }
}

/// A pack whose composite reads the atlas's first mip at its corner texel boundary, at level 1.
fn anisotropy_pack() -> Post {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, source: &str| {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(source.as_bytes()).unwrap();
    };
    add(
        "shaders/shaders.properties",
        "texture.composite.noisetex=minecraft:textures/atlas/blocks.png\n",
    );
    add("shaders/composite.vsh", VERTEX);
    add(
        "shaders/composite.fsh",
        "#version 130\nuniform sampler2D noisetex;\nvoid main() {\n/* DRAWBUFFERS:0 */\n\
         \x20   gl_FragData[0] = vec4(vec3(textureLod(noisetex, vec2(0.5), 1.0).r), 1.0);\n}\n",
    );
    let pack = horizon_shaders::Pack::from_zip_bytes(
        "atlas-anisotropy",
        zip.finish().unwrap().into_inner(),
    )
    .unwrap();
    let mut macros = horizon_shaders::Macros::standard();
    let (properties, _) = horizon_shaders::read_properties(&pack, &mut macros);
    horizon_shaders::load_post(&pack, "", &properties, &macros, &Default::default())
}

/// A two-level 4x4 atlas whose second level is a 2x2 black/white checkerboard.
fn checker_atlas(gpu: &Fixture) -> wgpu::TextureView {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Checkerboard atlas"),
        size: wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 2,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, side) in [(0u32, 4u32), (1, 2)] {
        let mut pixels = Vec::new();
        for y in 0..side {
            for x in 0..side {
                let v = if (x + y) % 2 == 0 { 255u8 } else { 0 };
                pixels.extend_from_slice(&[v, v, v, 255]);
            }
        }
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(side * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
        );
    }
    texture.create_view(&Default::default())
}

#[test]
fn anisotropic_filtering_switches_the_shader_pack_atlas_sampler() {
    let _gpu = crate::gfx::test_gpu::lock();
    let Some(gpu) = Fixture::new() else { return };
    let lightmap = atlas(&gpu);
    let mut post = PackPost::new(
        &gpu.device,
        &gpu.queue,
        &gpu.adapter,
        anisotropy_pack(),
        wgpu::TextureFormat::Rgba8Unorm,
        World {
            atlas: Some((checker_atlas(&gpu), [4, 4])),
            material_maps: None,
            lightmap,
            terrain: None,
            block_ids: &[],
            sprite_rects: &[],
            celestial: None,
            gui_size: [16, 16],
            clouds: None,
            weather: false,
            hand: false,
        },
        &Default::default(),
    )
    .expect("the pack runs");
    let nearest = gpu.render(&mut post, [2, 2]);
    assert!(
        nearest.iter().all(|p| p[0] == 0 || p[0] == 255),
        "nearest texels pick a checker square: {nearest:?}"
    );
    post.set_texture_filtering(&gpu.device, 2, 4);
    let filtered = gpu.render(&mut post, [2, 2]);
    assert!(
        filtered.iter().all(|p| p[0].abs_diff(128) <= 2),
        "anisotropic filtering blends texels linearly: {filtered:?}"
    );
    post.set_texture_filtering(&gpu.device, 0, 1);
    let nearest_again = gpu.render(&mut post, [2, 2]);
    assert!(
        nearest_again.iter().all(|p| p[0] == 0 || p[0] == 255),
        "turning anisotropic filtering off restores nearest texels: {nearest_again:?}"
    );
}
