//! Exercise the actual LOD upload, fade and release path on an offscreen Vulkan renderer.
//! Uses only generated geometry. Run in an isolated test home with a window system.
mod common;
use bytemuck::Zeroable;
use horizon_client_render::{gfx::Renderer, graphics::GraphicsApi};
use horizon_client_render::{
    lod::TileKey,
    mesher::{SectionMesh, TerrainVertex},
};
use std::sync::Arc;
use std::time::Duration;
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    window::{Window, WindowId},
};

fn mesh(solid: usize, water: usize, keep: bool) -> SectionMesh {
    let mut mesh = SectionMesh::default();
    let quad = [[0., 0., 0.], [0., 0., 1.], [1., 0., 1.], [1., 0., 0.]].map(|pos| {
        let mut v = TerrainVertex::zeroed();
        v.pos = pos;
        v.color = u32::MAX;
        v
    });
    mesh.solid = quad.repeat(solid);
    mesh.translucent = quad.repeat(water);
    mesh.bounds = mesh.compute_bounds();
    mesh.keep = keep;
    mesh
}
fn allocated(r: &Renderer) -> u64 {
    let audit = r.render_audit();
    ["solid_arena", "translucent_arena"]
        .into_iter()
        .map(|k| {
            let a = &audit[k];
            if a.is_null() {
                0
            } else {
                a["reserved_bytes"].as_u64().unwrap() - a["free_bytes"].as_u64().unwrap()
            }
        })
        .sum()
}
fn fixture(window: Arc<Window>) -> Result<(), Box<dyn std::error::Error>> {
    let white = [255; 4];
    let panorama = Arc::new(horizon_client_render::gfx::panorama::Faces::colour([0; 4]));
    let mut renderer = pollster::block_on(Renderer::new(
        window,
        true,
        &white,
        1,
        1,
        1,
        &[],
        &[],
        (&white, 1, 1),
        (&white, 1, 1),
        (&white, 1, 1),
        (&white, 1),
        panorama,
        None,
        None,
        GraphicsApi::Vulkan,
        false,
        false,
        true,
    ))?;
    eprintln!(
        "{}",
        serde_json::json!({
            "device": renderer.info.name,
            "kind": format!("{:?}", renderer.info.device_type),
            "backend": format!("{:?}", renderer.info.backend),
            "driver": renderer.info.driver,
            "driver_info": renderer.info.driver_info,
        })
    );
    assert_eq!(renderer.info.backend, wgpu::Backend::Vulkan);
    let key = TileKey {
        x: -1,
        z: -1,
        level: 2,
    };
    let budget = Duration::from_secs(1);
    let measure = |r: &Renderer, stage: &str, slots: u64, expected: u64| {
        let [reserved, vertices] = r.section_vertex_bytes();
        let census = r.gpu_census();
        let audit = r.render_audit();
        let deferred = audit["deferred_buffer_bytes"].as_u64().unwrap();
        let sorted = audit["sorted_index_arena"]["reserved_bytes"]
            .as_u64()
            .unwrap();
        assert!(census.contains(&("sorted_index_pages", sorted)));
        assert_eq!(deferred, expected);
        assert!(census.contains(&("deferred_buffer_bytes", deferred)));
        let far = census
            .into_iter()
            .find(|x| x.0 == "far_tile_vertices")
            .unwrap()
            .1;
        println!(
            "{stage},{reserved},{vertices},{far},{},{deferred},{sorted}",
            allocated(r)
        );
        assert_eq!(far, slots * std::mem::size_of::<TerrainVertex>() as u64);
        assert_eq!(vertices, far);
        assert!(vertices <= allocated(r));
    };
    let record = |r: &Renderer, stage: &str, slots| measure(r, stage, slots, 0);
    println!(
        "stage,page_bytes,vertex_bytes,far_bytes,allocated_with_padding,deferred_buffer_bytes,sorted_index_bytes"
    );
    record(&renderer, "empty", 0);
    renderer.queue_lods(vec![(key, mesh(7, 2, false))], vec![], None);
    renderer.upload_lods(budget);
    record(&renderer, "first", 36);
    renderer.queue_lods(vec![(key, mesh(2, 1, true))], vec![], None);
    renderer.upload_lods(budget);
    record(&renderer, "both", 48);
    // A second replacement during the same fade keeps only the original stand-in.
    renderer.queue_lods(vec![(key, mesh(3, 2, true))], vec![], None);
    renderer.upload_lods(budget);
    record(&renderer, "superseded", 56);
    std::thread::sleep(Duration::from_millis(650));
    renderer.upload_lods(budget);
    record(&renderer, "faded", 20);
    renderer.remove_lod(key);
    record(&renderer, "removed", 0);
    // No bounds means no drawable tile. The upload must not consume any arena space.
    let before = allocated(&renderer);
    let mut invalid = mesh(7, 2, false);
    invalid.bounds = None;
    for _ in 0..64 {
        renderer.upload_lod(key, &invalid, false);
    }
    record(&renderer, "missing_bounds", 0);
    assert_eq!(allocated(&renderer), before);

    // Cycle small and full regions on this device. Both strides visit every
    // address exactly once for these powers of two, in different orders.
    for (batch, n) in [1, 64, 256, 1024, 1024, 256, 64, 1].into_iter().enumerate() {
        let key = |i: i32| TileKey {
            x: i % 32 - 32,
            z: i / 32,
            level: 1,
        };
        for (stage, solid, water, keep, slots) in [
            ("first", 7, 2, false, 36),
            ("both", 2, 1, true, 48),
            ("superseded", 3, 2, true, 56),
        ] {
            let next = mesh(solid, water, keep);
            for i in 0..n {
                renderer.upload_lod(key(i * 809 % n), &next, keep);
            }
            record(&renderer, &format!("{batch}-{n}-{stage}"), slots * n as u64);
        }
        for i in 0..n {
            renderer.remove_lod(key(i * 673 % n));
        }
        record(&renderer, &format!("{batch}-{n}-removed"), 0);
        assert_eq!(allocated(&renderer), before);
    }
    // Removal makes ranges reusable. Trimming on the next frame moves
    // the empty pages to a deferred queue before background release.
    let vertex_pages = renderer.section_vertex_bytes()[0];
    let index_pages = renderer
        .gpu_census()
        .into_iter()
        .find(|x| x.0 == "sorted_index_pages")
        .unwrap()
        .1;
    assert!(vertex_pages > 0);
    let pages = vertex_pages + index_pages;
    let hud = horizon_client_render::hud::HudBatch::new([32, 32]);
    let frame = common::fixture_frame(&hud);
    for at in 1..=5 {
        renderer.render(&frame)?;
        measure(
            &renderer,
            &format!("cleanup-{at}"),
            0,
            if at < 4 { pages } else { 0 },
        );
        assert_eq!(renderer.section_vertex_bytes(), [0, 0]);
        assert_eq!(
            renderer.render_audit()["sorted_index_arena"]["reserved_bytes"],
            0
        );
    }
    Ok(())
}

struct App;
impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let window = Arc::new(
            event_loop
                .create_window(
                    Window::default_attributes()
                        .with_visible(false)
                        .with_inner_size(winit::dpi::LogicalSize::new(32., 32.)),
                )
                .unwrap(),
        );
        if let Err(error) = fixture(window) {
            eprintln!("LOD handoff fixture failed: {error}");
            std::process::exit(1);
        }
        event_loop.exit();
    }
    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}

fn main() {
    EventLoop::new().unwrap().run_app(&mut App).unwrap();
}
