//! Check equal terrain across mixed LOD boundaries. Assets are generated.
#[path = "../examples/common/perimeter.rs"]
mod perimeter;

use perimeter::Point;

#[test]
fn every_perimeter_interval_is_owned_once() {
    use std::collections::BTreeSet;
    for w in 1..=32 {
        for d in 1..=32 {
            let mut total = 0;
            let mut edges = BTreeSet::new();
            let mut count = 0;
            for [a, b, c, e] in perimeter::quads(w, d) {
                for [p, q, r] in [[a, b, c], [a, c, e]] {
                    let sub =
                        |x: Point, y: Point| [x[0] as i32 - y[0] as i32, x[1] as i32 - y[1] as i32];
                    let [x, z] = sub(q, p);
                    let [u, v] = sub(r, p);
                    let area = z * u - x * v;
                    assert!(area > 0, "zero or reversed triangle");
                    total += area;
                    for (a, b) in [(p, q), (q, r), (r, p)] {
                        assert!(a[0] <= w && a[1] <= d);
                        if !edges.remove(&(b, a)) {
                            assert!(edges.insert((a, b)));
                        }
                    }
                }
                count += 1;
            }
            assert_eq!(count, w + d - 1);
            assert_eq!(total as u32, 2 * w * d);
            for x in 0..w {
                assert!(edges.remove(&([x, d], [x + 1, d])));
                assert!(edges.remove(&([x + 1, 0], [x, 0])));
            }
            for z in 0..d {
                assert!(edges.remove(&([0, z], [0, z + 1])));
                assert!(edges.remove(&([w, z + 1], [w, z])));
            }
            assert!(edges.is_empty());
        }
    }
}

#[cfg(target_os = "linux")]
#[path = "../examples/common/mod.rs"]
mod common;

#[cfg(target_os = "linux")]
mod raster {
    use super::{common, perimeter};
    use horizon_client_render::{
        gfx::{Renderer, ScreenshotRequest, panorama::Faces},
        graphics::GraphicsApi,
        hud::HudBatch,
        lod::TileKey,
        mesher::{SectionMesh, TerrainVertex},
    };
    use std::{path::Path, sync::Arc, time::Duration};
    use winit::{event_loop::EventLoop, platform::x11::EventLoopBuilderExtX11, window::Window};

    fn mesh(size: u32, color: u32, reduced: bool) -> SectionMesh {
        let mut m = SectionMesh::default();
        let mut emit = |q: [perimeter::Point; 4]| {
            for [x, z] in q {
                let (x, z) = (x as f32, z as f32);
                m.solid
                    .push(TerrainVertex::tiled([x, 64., z], [x, z], 0, color, 0xf0f0));
            }
        };
        if reduced {
            perimeter::quads(size, size).for_each(emit);
        } else {
            for z in 0..size {
                for x in 0..size {
                    emit([[x, z], [x, z + 1], [x + 1, z + 1], [x + 1, z]]);
                }
            }
        }
        m.bounds = m.compute_bounds();
        m
    }

    fn load(r: &mut Renderer, reduced: bool) {
        r.clear_lods();
        let mut tiles = Vec::new();
        // Alternate 32-block parents and groups of four 16-block children.
        // A missing vertex on either side can leave a crack at a grazing angle.
        for z in -8..8 {
            for x in -8..8 {
                let color =
                    u32::from_le_bytes([(120 + x * 11) as u8, (130 + z * 10) as u8, 170, 255]);
                let level = if (x + z) & 1 == 0 { 1 } else { 0 };
                let n = 2 >> level;
                for j in 0..n {
                    for i in 0..n {
                        let k = TileKey {
                            x: x * n + i,
                            z: z * n + j,
                            level,
                        };
                        tiles.push((k, mesh(k.size() as u32, color, reduced)));
                    }
                }
            }
        }
        assert_eq!(tiles.len(), 640);
        r.queue_lods(tiles, Vec::new(), None);
        r.upload_lods(Duration::MAX);
        assert_eq!(r.lod_backlog(), (0, 0, false));
        assert_eq!(r.lod_quads(), if reduced { 23936 } else { 262144 });
    }

    const SIZE: [u32; 2] = [320, 180];
    fn picture(r: &mut Renderer, path: &Path, yaw: f32) -> Vec<u8> {
        let hud = HudBatch::new(SIZE);
        let mut f = common::fixture_frame(&hud);
        f.title = false;
        f.yaw = yaw;
        f.pitch = 42.;
        f.eye_rotation = [yaw, f.pitch];
        f.distance = 550.;
        f.detail_distance = f.distance;
        assert!(!path.exists());
        r.screenshot = Some(ScreenshotRequest {
            path: path.into(),
            size: None,
            scaled: false,
        });
        assert!(r.render(&f).unwrap());
        r.queue.wait();
        r.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert_eq!(r.screenshot_result.take().unwrap().unwrap(), SIZE);
        assert_eq!(r.drawn_sections != 0, r.lod_quads() != 0);
        let bytes = std::fs::read(path).unwrap();
        std::fs::remove_file(path).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut out = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut out).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!([info.width, info.height], SIZE);
        assert_eq!(info.buffer_size(), 320 * 180 * 4);
        out.truncate(info.buffer_size());
        out
    }

    #[test]
    #[ignore = "requires a private X11 display and software Vulkan"]
    fn mixed_tile_perimeters_match_unit_faces() {
        let events = EventLoop::builder()
            .with_x11()
            .with_any_thread(true)
            .build()
            .unwrap();
        #[allow(deprecated)]
        let window = Arc::new(
            events
                .create_window(Window::default_attributes().with_visible(false))
                .unwrap(),
        );
        let white = [255; 16 * 16 * 4];
        let zero = [0; 4];
        let mut r = pollster::block_on(Renderer::new(
            window,
            true,
            &white,
            16,
            16,
            1,
            &[],
            &[],
            (&white, 16, 16),
            (&zero, 1, 1),
            (&zero, 1, 1),
            (&zero, 1),
            Arc::new(Faces::colour([0, 0, 0, 255])),
            None,
            None,
            GraphicsApi::Vulkan,
            false,
            false,
            true,
        ))
        .unwrap();
        assert_eq!(r.info.backend, wgpu::Backend::Vulkan);
        assert_eq!(r.info.device_type, wgpu::DeviceType::Cpu);
        r.resize(SIZE[0], SIZE[1]);
        r.set_frame_generation(false);
        let dir = std::env::temp_dir().join(format!("horizon-terrain-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let p = dir.join("frame.png");
        let poses = [0., 90., 180., 270.];
        let blank = poses.map(|yaw| picture(&mut r, &p, yaw));
        load(&mut r, false);
        let unit = poses.map(|yaw| picture(&mut r, &p, yaw));
        load(&mut r, true);
        for (i, yaw) in poses.into_iter().enumerate() {
            assert!(unit[i] != blank[i]);
            assert!(unit[i] != unit[(i + 1) % poses.len()]);
            let frame = picture(&mut r, &p, yaw);
            assert_eq!(
                frame.iter().zip(&unit[i]).position(|(a, b)| a != b),
                None,
                "yaw {yaw}"
            );
        }
        // Removing a visible group must be detectable even with all other
        // positions, tints, camera settings and output dimensions unchanged.
        for x in 0..2 {
            for z in 2..4 {
                r.remove_lod(TileKey { x, z, level: 0 });
            }
        }
        assert!(picture(&mut r, &p, poses[0]) != unit[0]);
        std::fs::remove_dir(dir).unwrap();
        println!(
            "terrain check perimeter {:?} {:?}",
            r.info.backend, r.info.device_type
        );
    }
}
