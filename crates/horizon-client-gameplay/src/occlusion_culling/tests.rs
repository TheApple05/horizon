use super::worker::{
    PlaneWorkerScratch, RayWorkerScratch, bounds_have_clear_ray, cull_job, filter_rays,
    snapshot_bounds,
};
use super::*;
use horizon_client::chunk::ColumnLayout;
use snapshot::wall;

#[test]
fn timing_samples_keep_a_bounded_recent_window_and_use_nearest_rank() {
    let mut samples = TimingSamples::default();
    assert_eq!(samples.percentiles_ns(), (None, None));
    for value in 10..=270 {
        samples.record(value);
    }
    assert_eq!(samples.len, TIMING_SAMPLE_CAPACITY);
    assert_eq!(samples.percentiles_ns(), (Some(142), Some(258)));
}

fn run_job(job: CullJob) -> CullResults {
    cull_job(job, &AtomicU64::new(0), &mut PlaneWorkerScratch::default())
}

fn job(snapshot: Arc<OcclusionSnapshot>) -> CullJob {
    let camera = [0.0; 3];
    let min = [7.95, -0.55, -0.55];
    let max = [10.05, 0.55, 0.55];
    CullJob {
        stamp: SnapshotKey {
            world_revision: 1,
            chunks_revision: 1,
            ghosts_revision: 0,
            bottom_y: ColumnLayout::VANILLA.min_y(),
        },
        snapshot_epoch: 0,
        generation: 0,
        snapshot,
        queries: vec![CullKey {
            camera: camera.map(f64::to_bits),
            min: min.map(f64::to_bits),
            max: max.map(f64::to_bits),
        }],
        clear_visible: Vec::new(),
        hidden: Vec::new(),
        rays_filtered: false,
    }
}

#[test]
fn async_snapshot_is_bounded_and_handles_negative_chunk_edges() {
    let camera = [-16.0, 0.0, -16.0];
    let key = CullKey {
        camera: camera.map(f64::to_bits),
        min: [-8.0, -1.0, -8.0].map(f64::to_bits),
        max: [8.0, 1.0, 8.0].map(f64::to_bits),
    };
    assert_eq!(
        snapshot_bounds(camera, &[key]),
        Some(ChunkBounds {
            min_x: -2,
            max_x: 0,
            min_z: -2,
            max_z: 0,
        })
    );

    let huge = CullKey {
        camera: [0.0; 3].map(f64::to_bits),
        min: [5_000.0, 0.0, 5_000.0].map(f64::to_bits),
        max: [5_001.0, 1.0, 5_001.0].map(f64::to_bits),
    };
    assert_eq!(snapshot_bounds([0.0; 3], &[huge]), None);
}

#[test]
fn async_worker_only_hides_bounds_behind_a_complete_opaque_plane() {
    let (snapshot, live) = wall(None);
    let results = run_job(job(snapshot));
    assert_eq!(results.hidden.len(), 1);
    assert!(results.visible.is_empty());
    assert_eq!(results.hidden[0].1.sections.len(), 4);
    assert_eq!(results.hidden[0].1.chunks.len(), 2);
    drop(live);

    let (snapshot, live) = wall(Some([4, 0, 0]));
    let results = run_job(job(snapshot));
    assert!(results.hidden.is_empty());
    assert_eq!(results.visible.len(), 1);
    drop(live);
}

#[test]
fn entity_rays_only_short_circuit_when_a_sample_path_is_clear() {
    let (snapshot, live) = wall(None);
    let mut last_chunk = LastChunk::default();
    let mut opacity_grid = OpacityGrid::default();
    assert!(!ray_reaches_without_opaque::<false>(
        [0.0; 3],
        [8.0, 0.0, 0.0],
        &snapshot,
        &mut last_chunk,
        &mut opacity_grid,
    ));
    drop(live);

    let (snapshot, live) = wall(Some([4, 0, 0]));
    let mut last_chunk = LastChunk::default();
    let mut opacity_grid = OpacityGrid::default();
    assert!(bounds_have_clear_ray::<false>(
        [0.0; 3],
        [7.95, -0.55, -0.55],
        [10.05, 0.55, 0.55],
        &snapshot,
        &mut last_chunk,
        &mut opacity_grid,
    ));
    drop(live);
}

#[test]
fn ray_scratch_invalidates_cached_voxels_when_the_snapshot_refreshes() {
    let (opaque_snapshot, opaque_live) = wall(None);
    let (hole_snapshot, hole_live) = wall(Some([4, 0, 0]));
    let mut scratch = RayWorkerScratch::default();
    let generation = AtomicU64::new(0);

    let mut blocked = job(opaque_snapshot);
    blocked.snapshot_epoch = 1;
    filter_rays(&mut blocked, &generation, &mut scratch);
    assert!(blocked.clear_visible.is_empty());
    assert_eq!(blocked.queries.len(), 1);

    let mut clear = job(hole_snapshot);
    clear.snapshot_epoch = 2;
    filter_rays(&mut clear, &generation, &mut scratch);
    assert!(clear.queries.is_empty());
    assert_eq!(clear.clear_visible.len(), 1);

    drop((opaque_live, hole_live));
}
