//! The complete uploader with a small, deterministic allocation failure.
//! The display is private to this test. All geometry is generated.
use super::{Renderer, TileKey};
use crate::{
    gfx::{
        arena::{Arena, GRAIN},
        panorama,
    },
    graphics::GraphicsApi,
    mesher::{SectionMesh, TerrainVertex},
};
use bytemuck::Zeroable;
use std::{sync::Arc, time::Duration};
use winit::{event_loop::EventLoop, platform::x11::EventLoopBuilderExtX11, window::Window};

fn mesh(solid: usize, water: usize, color: u32) -> SectionMesh {
    let mut tile = SectionMesh::default();
    let quad = [[0., 0., 0.], [0., 0., 1.], [1., 0., 1.], [1., 0., 0.]].map(|pos| {
        let mut v = TerrainVertex::zeroed();
        v.pos = pos;
        v.color = color;
        v
    });
    tile.solid = quad.repeat(solid);
    tile.translucent = quad.repeat(water);
    tile.bounds = tile.compute_bounds();
    tile
}

fn check_tile(r: &mut Renderer, key: TileKey, slot: u32, expected: SectionMesh) {
    if let Some(cmd) = r.take_section_copies() {
        r.queue.submit([cmd]);
    }
    let tile = &r.lods[&key];
    assert_eq!(tile.cull_slot, slot);
    check_buffers(r, tile.drawn(), expected);
}

fn check_buffers(r: &Renderer, gpu: &super::SectionGpu, expected: SectionMesh) {
    assert_eq!(gpu.solid as usize, expected.solid.len() / 4);
    assert_eq!(gpu.translucent as usize, expected.translucent.len() / 4);
    for (arena, (page, start), vertices) in [
        (&r.arena, (gpu.page, gpu.start), expected.solid),
        (
            r.translucent_arena.as_ref().unwrap_or(&r.arena),
            gpu.translucent_at,
            expected.translucent,
        ),
    ] {
        if vertices.is_empty() {
            continue;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let want: &[u8] = bytemuck::cast_slice(&vertices);
        let at = start * arena.stride();
        let slice = arena.buffer(page).slice(at..at + want.len() as u64);
        wgpu::util::DownloadBuffer::read_buffer(&r.device, &r.queue, &slice, move |b| {
            tx.send(b.unwrap().to_vec()).unwrap()
        });
        r.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert!(rx.recv().unwrap() == want, "changed tile bytes");
    }
}

#[test]
#[ignore = "requires an isolated X11 display and software Vulkan"]
fn allocation_failure_holds_the_handoff() {
    let events = EventLoop::builder()
        .with_x11()
        .with_any_thread(true)
        .build()
        .unwrap();
    #[allow(deprecated)]
    let window = Arc::new(
        events
            .create_window(
                Window::default_attributes()
                    .with_visible(false)
                    .with_inner_size(winit::dpi::PhysicalSize::new(32, 32)),
            )
            .unwrap(),
    );
    let white = [255; 4];
    let mut r = pollster::block_on(Renderer::new(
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
        Arc::new(panorama::Faces::colour([0; 4])),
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
    // A cutout in the last representable column still needs the old
    // mesh until publication. One column outside the tile does not.
    let last = i32::MAX / 16;
    let edge = TileKey {
        x: last / 2,
        z: -1,
        level: 1,
    };
    for (column, stand_in) in [((last, -1), true), ((last, 0), false)] {
        r.clear_lods();
        r.queue_lods(vec![(edge, mesh(2, 2, 3))], vec![], None);
        r.upload_lods(Duration::MAX);
        let slot = r.lods[&edge].cull_slot;
        r.queue_lods(
            vec![(edge, mesh(3, 1, 4))],
            vec![],
            Some([column].into_iter().collect()),
        );
        r.upload_lods(Duration::MAX);
        assert!(!r.lod_backlog().2);
        let tile = &r.lods[&edge];
        assert_eq!(tile.previous.is_some(), stand_in);
        if let Some(old) = &tile.previous {
            let end = old.since.unwrap() + super::FADE;
            check_tile(&mut r, edge, slot, mesh(2, 2, 3));
            r.retire_lods(end);
        }
        check_tile(&mut r, edge, slot, mesh(3, 1, 4));
    }
    r.clear_lods();
    let key = TileKey {
        x: -1,
        z: 2,
        level: 1,
    };
    let peer = TileKey { x: 3, ..key };
    for split in [false, true] {
        for deny in 0..3 {
            if !split && deny == 1 {
                continue;
            }
            r.clear_lods();
            let stride = size_of::<TerrainVertex>() as u64;
            r.arena = Arena::new(&r.device, stride, GRAIN, true);
            r.translucent_arena = split.then(|| Arena::new(&r.device, stride, GRAIN, true));
            r.sorted_indices = Arena::indices(&r.device, GRAIN, true);
            r.queue_lods(vec![(key, mesh(2, 2, 7))], vec![], None);
            r.upload_lods(Duration::MAX);
            let slot = r.lods[&key].cull_slot;
            check_tile(&mut r, key, slot, mesh(2, 2, 7));

            // No free page, but the existing ranges fit the next mesh.
            r.arena.block_growth = true;
            r.sorted_indices.block_growth = true;
            if let Some(a) = &mut r.translucent_arena {
                a.block_growth = true;
            }
            r.queue_lods(vec![(key, mesh(7, 3, 9))], vec![], None);
            r.upload_lods(Duration::MAX);
            assert!(!r.lod_backlog().2);
            check_tile(&mut r, key, slot, mesh(7, 3, 9));

            // Force each reservation in turn to fail. Earlier reservations
            // within this attempt must be returned to their own arenas.
            r.arena.block_growth = deny == 0;
            if let Some(a) = &mut r.translucent_arena {
                a.block_growth = deny == 1;
            }
            r.sorted_indices.block_growth = deny == 2;
            let (solid, water) = if deny == 0 && split { (0, 1) } else { (1, 0) };
            let cut = [(-2, 4)]
                .into_iter()
                .collect::<crate::fast_hash::FxHashSet<_>>();
            r.queue_lods(
                vec![(key, mesh(80, 80, 11)), (peer, mesh(solid, water, 12))],
                vec![],
                Some(cut.clone()),
            );
            r.upload_lods(Duration::MAX);
            assert_eq!(r.lod_backlog().0, 2);
            assert!(r.lod_cutout.is_empty());
            assert_eq!(r.arena.used(0), GRAIN);
            assert_eq!(r.sorted_indices.used(0), GRAIN);
            if let Some(a) = &r.translucent_arena {
                assert_eq!(a.used(0), GRAIN);
            }
            check_tile(&mut r, key, slot, mesh(7, 3, 9));
            if split || deny != 0 {
                // An independent tile can run even before capacity returns.
                r.upload_lods(Duration::ZERO);
                assert_eq!(r.lod_backlog().0, 1);
                assert!(r.lod_cutout.is_empty());
                assert!(r.lods[&peer].shown.is_none());
                let peer_slot = r.lods[&peer].cull_slot;
                assert_ne!(slot, peer_slot);
                check_tile(&mut r, peer, peer_slot, mesh(solid, water, 12));
                check_tile(&mut r, key, slot, mesh(7, 3, 9));
            }
            r.arena.block_growth = false;
            if let Some(a) = &mut r.translucent_arena {
                a.block_growth = false;
            }
            r.sorted_indices.block_growth = false;
            r.upload_lods(Duration::MAX);
            assert!(!r.lod_backlog().2);
            assert_eq!(r.lod_cutout, cut);
            // The cutout holds the old tile during the fade.
            assert_eq!(r.lods[&key].mesh.solid, 80);
            let end = r.lods[&key].previous.as_ref().unwrap().since.unwrap() + super::FADE;
            r.retire_lods(end - Duration::from_nanos(1));
            check_tile(&mut r, key, slot, mesh(7, 3, 9));
            r.retire_lods(end);
            assert!(r.lods[&key].previous.is_none());
            check_tile(&mut r, key, slot, mesh(80, 80, 11));
            r.clear_lods();
            for arena in [&r.arena, &r.sorted_indices]
                .into_iter()
                .chain(&r.translucent_arena)
            {
                assert!(arena.page_buffers().all(|(page, _)| arena.used(page) == 0));
            }
        }
    }

    // No spare page can fit the entire mesh. Joining an old grain to the
    // adjacent hole, including when the sorted index range grows, suffices.
    let stride = size_of::<TerrainVertex>() as u64;
    for split in [false, true] {
        r.clear_lods();
        r.arena = Arena::new(
            &r.device,
            stride,
            if split { GRAIN } else { 2 * GRAIN },
            true,
        );
        r.translucent_arena = split.then(|| Arena::new(&r.device, stride, 2 * GRAIN, true));
        let water = if split { 128 } else { 64 };
        let index_grains = if split { 3 } else { 2 };
        r.sorted_indices = Arena::indices(&r.device, index_grains * GRAIN, true);
        r.queue_lods(vec![(key, mesh(1, 1, 5))], vec![], None);
        r.upload_lods(Duration::MAX);
        let slot = r.lods[&key].cull_slot;
        check_tile(&mut r, key, slot, mesh(1, 1, 5));
        r.arena.block_growth = true;
        r.sorted_indices.block_growth = true;
        if let Some(a) = &mut r.translucent_arena {
            a.block_growth = true;
        }
        // One quad past the limit must fail. Exactly full must fit.
        r.queue_lods(vec![(key, mesh(65, water, 10))], vec![], None);
        r.upload_lods(Duration::MAX);
        assert_eq!(r.lod_backlog().0, 1);
        check_tile(&mut r, key, slot, mesh(1, 1, 5));
        r.queue_lods(vec![(key, mesh(64, water, 6))], vec![], None);
        r.upload_lods(Duration::MAX);
        assert!(!r.lod_backlog().2, "adjacent hole was not reused");
        check_tile(&mut r, key, slot, mesh(64, water, 6));

        // The old tile must survive on a page closed for compaction.
        r.arena.close(0);
        r.queue_lods(vec![(key, mesh(2, 2, 14))], vec![], None);
        r.upload_lods(Duration::MAX);
        assert_eq!(r.lod_backlog().0, 1);
        check_tile(&mut r, key, slot, mesh(64, water, 6));
        r.arena.reopen();
        r.queue_lods(vec![(key, mesh(2, 2, 15))], vec![], None);
        r.upload_lods(Duration::MAX);
        assert!(!r.lod_backlog().2);
        check_tile(&mut r, key, slot, mesh(2, 2, 15));

        // A permanently blocked request can be cancelled by a newer job.
        r.queue_lods(vec![(key, mesh(256, 256, 16))], vec![], None);
        r.upload_lods(Duration::MAX);
        assert_eq!(r.lod_backlog().0, 1);
        check_tile(&mut r, key, slot, mesh(2, 2, 15));
        r.queue_lods(vec![], vec![key], None);
        r.upload_lods(Duration::MAX);
        assert!(!r.lod_backlog().2);
        let end = r.lods[&key].dying.unwrap() + super::FADE;
        r.retire_lods(end - Duration::from_nanos(1));
        check_tile(&mut r, key, slot, mesh(2, 2, 15));
        assert!(!r.lod_cull_free.contains(&slot));
        r.retire_lods(end);
        assert!(!r.lods.contains_key(&key));
        assert_eq!(r.lod_cull_free, [slot]);
        assert_eq!(r.arena.used(0), 0);
        assert_eq!(r.sorted_indices.used(0), 0);
        if let Some(a) = &r.translucent_arena {
            assert_eq!(a.used(0), 0);
        }
    }
    // Near meshes have no fallible preflight. A failed assignment must
    // release old, reused and freshly allocated slots alike.
    let near = (0, 1, 0);
    for split in [false, true] {
        for deny in 0..3 {
            if !split && deny == 1 {
                continue;
            }
            r.arena = Arena::new(&r.device, stride, GRAIN, true);
            r.translucent_arena = split.then(|| Arena::new(&r.device, stride, GRAIN, true));
            r.sorted_indices = Arena::indices(&r.device, GRAIN, true);
            r.upload(near, &mesh(3, 3, 17));
            r.arena.block_growth = true;
            r.sorted_indices.block_growth = true;
            if let Some(a) = &mut r.translucent_arena {
                a.block_growth = true;
            }
            r.upload(near, &mesh(7, 11, 18));
            if let Some(cmd) = r.take_section_copies() {
                r.queue.submit([cmd]);
            }
            let section = r.sections.find(near).unwrap();
            assert_eq!(section.sorted_indices, Some((0, 0)));
            check_buffers(&r, section, mesh(7, 11, 18));
            let (solid, water) = [(65, 1), (1, 65), (1, 43)][deny];
            r.upload(near, &mesh(solid, water, 19));
            assert!(!r.has_section(near));
            for arena in [&r.arena, &r.sorted_indices]
                .into_iter()
                .chain(&r.translucent_arena)
            {
                assert_eq!(arena.used(0), 0);
            }
            // Reuse the same pages and drop first one part, then all parts.
            r.upload(near, &mesh(0, 4, 20));
            assert!(r.has_section(near));
            r.upload(near, &mesh(3, 0, 21));
            assert_eq!(r.sorted_indices.used(0), 0);
            if let Some(a) = &r.translucent_arena {
                assert_eq!(a.used(0), 0);
            }
            if let Some(cmd) = r.take_section_copies() {
                r.queue.submit([cmd]);
            }
            check_buffers(&r, r.sections.find(near).unwrap(), mesh(3, 0, 21));
            r.upload(near, &SectionMesh::default());
            assert!(!r.has_section(near));
            assert_eq!(r.arena.used(0), 0);
        }
    }
    println!(
        "handoff check allocation {:?} {:?}",
        r.info.backend, r.info.device_type
    );
}
