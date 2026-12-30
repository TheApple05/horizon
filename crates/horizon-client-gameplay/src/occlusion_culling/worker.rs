use super::*;
use snapshot::{ChunkSlot, MAX_SNAPSHOT_CHUNKS};

const OPACITY_GRID_SIZE: usize = 1_024;
const MAX_OCCLUSION_RAY_STEPS: usize = 512;

#[derive(Default)]
pub(super) struct LastChunk {
    slots: [ChunkSlot; 4],
}

impl LastChunk {
    fn clear(&mut self) {
        self.slots = Default::default();
    }

    fn slot(&mut self, position: [i32; 3]) -> &mut ChunkSlot {
        let key = snapshot::chunk_key(position);
        // Any 2x2 neighborhood of adjacent chunks has distinct (x & 1, z & 1)
        // parities. Keep all four around so rays crossing a border do not churn
        // Weak::upgrade and Arc::drop on every voxel.
        &mut self.slots[(((key.0 as usize) & 1) << 1) | ((key.1 as usize) & 1)]
    }
}

#[derive(Clone, Copy, Default)]
struct OpacityCell {
    position: [i32; 3],
    epoch: u16,
    opaque: bool,
}

/// A direct-mapped voxel cache shared by the rays and box checks in one job.
pub(super) struct OpacityGrid {
    epoch: u16,
    cells: [OpacityCell; OPACITY_GRID_SIZE],
}

impl Default for OpacityGrid {
    fn default() -> Self {
        Self {
            epoch: 1,
            cells: [OpacityCell::default(); OPACITY_GRID_SIZE],
        }
    }
}

impl OpacityGrid {
    fn clear(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.cells.fill(OpacityCell::default());
            self.epoch = 1;
        }
    }

    fn opaque<const GHOSTS: bool>(
        &mut self,
        snapshot: &OcclusionSnapshot,
        position: [i32; 3],
        last_chunk: &mut LastChunk,
    ) -> bool {
        let hash = (position[0] as u32).wrapping_mul(73_856_093)
            ^ (position[1] as u32).wrapping_mul(19_349_663)
            ^ (position[2] as u32).wrapping_mul(83_492_791);
        let mixed = hash ^ (hash >> 10) ^ (hash >> 20);
        let slot = mixed as usize & (OPACITY_GRID_SIZE - 1);
        let cell = &mut self.cells[slot];
        if cell.epoch == self.epoch && cell.position == position {
            return cell.opaque;
        }
        let opaque = snapshot.opaque::<GHOSTS>(position, last_chunk.slot(position));
        *cell = OpacityCell {
            position,
            epoch: self.epoch,
            opaque,
        };
        opaque
    }
}

pub(super) fn bounds_have_clear_ray<const GHOSTS: bool>(
    camera: [f64; 3],
    min: [f64; 3],
    max: [f64; 3],
    snapshot: &OcclusionSnapshot,
    last_chunk: &mut LastChunk,
    opacity_grid: &mut OpacityGrid,
) -> bool {
    let center = std::array::from_fn(|axis| min[axis] + (max[axis] - min[axis]) * 0.5);
    ray_reaches_without_opaque::<GHOSTS>(center, camera, snapshot, last_chunk, opacity_grid)
}

/// A clear sample only short-circuits culling; blocked samples still need the
/// conservative complete-plane test before the worker can hide geometry.
pub(super) fn ray_reaches_without_opaque<const GHOSTS: bool>(
    from: [f64; 3],
    to: [f64; 3],
    snapshot: &OcclusionSnapshot,
    last_chunk: &mut LastChunk,
    opacity_grid: &mut OpacityGrid,
) -> bool {
    if from.into_iter().chain(to).any(|value| !value.is_finite()) {
        return true;
    }
    let [Some(x), Some(y), Some(z)] = from.map(snapshot_cell) else {
        return true;
    };
    let mut cell = [x, y, z];
    let [Some(x), Some(y), Some(z)] = to.map(snapshot_cell) else {
        return true;
    };
    let target = [x, y, z];
    if opacity_grid.opaque::<GHOSTS>(snapshot, cell, last_chunk) {
        return false;
    }
    if cell == target {
        return true;
    }
    if opacity_grid.opaque::<GHOSTS>(snapshot, target, last_chunk) {
        return false;
    }

    let delta: [f64; 3] = std::array::from_fn(|axis| to[axis] - from[axis]);
    let mut step = [0_i32; 3];
    let mut t_max = [f64::INFINITY; 3];
    let mut t_delta = [f64::INFINITY; 3];
    for axis in 0..3 {
        if delta[axis] > 0.0 {
            step[axis] = 1;
            t_max[axis] = (f64::from(cell[axis]) + 1.0 - from[axis]) / delta[axis];
            t_delta[axis] = 1.0 / delta[axis];
        } else if delta[axis] < 0.0 {
            step[axis] = -1;
            t_max[axis] = (from[axis] - f64::from(cell[axis])) / -delta[axis];
            t_delta[axis] = -1.0 / delta[axis];
        }
    }

    for _ in 0..MAX_OCCLUSION_RAY_STEPS {
        let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
            0
        } else if t_max[1] <= t_max[2] {
            1
        } else {
            2
        };
        if t_max[axis] > 1.0 {
            return true;
        }
        let Some(next) = cell[axis].checked_add(step[axis]) else {
            return true;
        };
        cell[axis] = next;
        if cell == target {
            return true;
        }
        if opacity_grid.opaque::<GHOSTS>(snapshot, cell, last_chunk) {
            return false;
        }
        t_max[axis] += t_delta[axis];
    }
    // An overlong ray is not a proof of occlusion, so keep geometry visible.
    true
}

/// Scratch owned by the ray stage. The query vectors cross the channel with a
/// job, while these buffers retain their capacity for the next job. Keeping
/// the direct-mapped grid between unchanged snapshots also preserves spatial
/// coherence across frames without retaining a chunk allocation.
#[derive(Default)]
pub(super) struct RayWorkerScratch {
    input: Vec<CullKey>,
    blocked: Vec<CullKey>,
    clear_visible: Vec<CullKey>,
    last_chunk: LastChunk,
    opacity_grid: OpacityGrid,
    snapshot_epoch: Option<u64>,
}

impl RayWorkerScratch {
    fn prepare(&mut self, snapshot_epoch: u64) {
        if self.snapshot_epoch != Some(snapshot_epoch) {
            self.opacity_grid.clear();
            self.snapshot_epoch = Some(snapshot_epoch);
        }
        self.last_chunk.clear();
        self.blocked.clear();
        self.clear_visible.clear();
    }
}

/// Scratch owned by the plane stage. The covered-cell and section buffers are
/// reused for every entity and every job so proof construction only allocates
/// the exact deduplicated section count.
#[derive(Default)]
pub(super) struct PlaneWorkerScratch {
    covered: Vec<[i32; 3]>,
    sections: Vec<SectionKey>,
    last_chunk: LastChunk,
    opacity_grid: OpacityGrid,
    snapshot_epoch: Option<u64>,
}

impl PlaneWorkerScratch {
    fn prepare(&mut self, snapshot_epoch: u64) {
        if self.snapshot_epoch != Some(snapshot_epoch) {
            self.opacity_grid.clear();
            self.snapshot_epoch = Some(snapshot_epoch);
        }
        self.last_chunk.clear();
        self.covered.clear();
        self.sections.clear();
    }
}

impl AsyncOcclusionCuller {
    pub fn new() -> std::io::Result<Self> {
        let (job_tx, job_rx) = mpsc::sync_channel::<CullJob>(1);
        let (plane_tx, plane_rx) = mpsc::sync_channel::<CullJob>(1);
        let (result_tx, result_rx) = mpsc::channel::<CullResults>();
        let job_generation = Arc::new(AtomicU64::new(0));
        let worker_generation = Arc::clone(&job_generation);
        let plane_generation = Arc::clone(&job_generation);
        let thread = std::thread::Builder::new()
            .name("world-occlusion-culling".into())
            .spawn(move || {
                let mut scratch = PlaneWorkerScratch::default();
                while let Ok(job) = plane_rx.recv() {
                    if result_tx
                        .send(cull_job(job, &plane_generation, &mut scratch))
                        .is_err()
                    {
                        break;
                    }
                }
            })?;
        let ray_thread = std::thread::Builder::new()
            .name("entity-ray-cull".into())
            .spawn(move || {
                let mut scratch = RayWorkerScratch::default();
                while let Ok(mut job) = job_rx.recv() {
                    filter_rays(&mut job, &worker_generation, &mut scratch);
                    if plane_tx.send(job).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            jobs: job_tx,
            _ray_thread: ray_thread,
            results_rx: result_rx,
            _thread: thread,
            job_generation,
            snapshot: None,
            snapshot_epoch: 0,
            opaque_states: None,
            queries: RefCell::new(Vec::new()),
            query_results: Vec::new(),
            cache_updates: Vec::new(),
            cache_merge: Vec::new(),
            recycled_visible: Vec::new(),
            recycled_hidden: Vec::new(),
            stats: RefCell::new(AsyncCullingStats::default()),
            proof_validation_cache: RefCell::new(FrameProofValidationCache::default()),
            measure_bounds_timing: Cell::new(
                std::env::var("HORIZON_OCCLUSION_PROFILE").is_ok_and(|v| v == "1"),
            ),
            query_cache_stamp: None,
            query_cache_camera_cell: None,
            camera: [0.0; 3],
            previous_camera_key: None,
            camera_stationary: true,
            stamp: SnapshotKey::default(),
            pending: false,
            frame: 0,
            proof_validation_sample_counter: Cell::new(0),
        })
    }

    pub fn finish_frame(&mut self, world: &World, facts: &BlockFacts) {
        let started = self.timing_start();
        self.finish_frame_inner(world, facts);
        self.record_timing(TimingPhase::FrameSubmit, started);
    }

    fn finish_frame_inner(&mut self, world: &World, facts: &BlockFacts) {
        let queries = self.queries.get_mut();
        if self.pending {
            let mut stats = self.stats.borrow_mut();
            stats.queries_dropped_while_pending = stats
                .queries_dropped_while_pending
                .saturating_add(queries.len() as u64);
            drop(stats);
            queries.clear();
            return;
        }
        if queries.is_empty() {
            return;
        }
        // Sort by priority (with full key tie-breaker) in-place and coalesce duplicates
        // in one pass before spending the worker's bounded lookup budget.
        queries.sort_unstable_by(|a, b| {
            query_priority(b)
                .total_cmp(&query_priority(a))
                .then_with(|| a.cmp(b))
        });
        queries.dedup();
        let Some(bounds) = snapshot_bounds(self.camera, queries) else {
            queries.clear();
            return;
        };
        let snapshot = match &mut self.snapshot {
            Some((stamp, cached_bounds, snapshot)) => {
                if !stamp.same_layout(self.stamp)
                    || *cached_bounds != bounds
                    || !snapshot::chunks_match(&snapshot.chunks, world)
                {
                    self.snapshot_epoch = self.snapshot_epoch.wrapping_add(1);
                    let snapshot = Arc::make_mut(snapshot);
                    snapshot.refresh_chunks(world, bounds);
                    *stamp = self.stamp;
                    *cached_bounds = bounds;
                }
                Arc::clone(snapshot)
            }
            None => {
                self.snapshot_epoch = self.snapshot_epoch.wrapping_add(1);
                let snapshot =
                    OcclusionSnapshot::capture(world, bounds, &mut self.opaque_states, facts);
                self.snapshot = Some((self.stamp, bounds, Arc::clone(&snapshot)));
                snapshot
            }
        };
        let queries = std::mem::take(queries);
        let job = CullJob {
            stamp: self.stamp,
            snapshot_epoch: self.snapshot_epoch,
            generation: self.job_generation.load(Ordering::Relaxed),
            snapshot,
            queries,
            clear_visible: std::mem::take(&mut self.recycled_visible),
            hidden: std::mem::take(&mut self.recycled_hidden),
            rays_filtered: false,
        };
        let mut stats = self.stats.borrow_mut();
        stats.worker_jobs = stats.worker_jobs.saturating_add(1);
        drop(stats);
        let query_count = job.queries.len();
        let send_started = self.timing_start();
        match self.jobs.try_send(job) {
            Ok(()) => {
                self.pending = true;
                let mut stats = self.stats.borrow_mut();
                stats.worker_job_queries =
                    stats.worker_job_queries.saturating_add(query_count as u64);
                stats
                    .worker_job_query_count_samples
                    .record(query_count as u64);
            }
            Err(TrySendError::Full(job)) => {
                let mut stats = self.stats.borrow_mut();
                stats.worker_jobs = stats.worker_jobs.saturating_sub(1);
                stats.job_send_full = stats.job_send_full.saturating_add(1);
                drop(stats);
                *self.queries.get_mut() = job.queries;
                self.recycled_visible = job.clear_visible;
                self.recycled_hidden = job.hidden;
            }
            Err(TrySendError::Disconnected(job)) => {
                let mut stats = self.stats.borrow_mut();
                stats.worker_jobs = stats.worker_jobs.saturating_sub(1);
                stats.job_send_disconnected = stats.job_send_disconnected.saturating_add(1);
                drop(stats);
                *self.queries.get_mut() = job.queries;
                self.recycled_visible = job.clear_visible;
                self.recycled_hidden = job.hidden;
            }
        }
        self.record_timing(TimingPhase::JobSend, send_started);
    }
}

pub(super) fn filter_rays(
    job: &mut CullJob,
    generation: &AtomicU64,
    scratch: &mut RayWorkerScratch,
) {
    if job.snapshot.ghosts.is_empty() {
        filter_rays_over::<false>(job, generation, scratch);
    } else {
        filter_rays_over::<true>(job, generation, scratch);
    }
}

/// `GHOSTS`: the snapshot has ghost blocks. Asked once a job, so that rays in a level without any
/// (nearly always) read the chunks alone.
fn filter_rays_over<const GHOSTS: bool>(
    job: &mut CullJob,
    generation: &AtomicU64,
    scratch: &mut RayWorkerScratch,
) {
    let Some(first) = job.queries.first() else {
        job.rays_filtered = true;
        return;
    };
    let camera = first.camera.map(f64::from_bits);
    scratch.prepare(job.snapshot_epoch);
    std::mem::swap(&mut job.queries, &mut scratch.input);
    job.clear_visible.clear();
    let mut input = std::mem::take(&mut scratch.input);
    for key in input.drain(..) {
        if generation.load(Ordering::Relaxed) != job.generation {
            break;
        }
        let min = key.min.map(f64::from_bits);
        let max = key.max.map(f64::from_bits);
        if bounds_have_clear_ray::<GHOSTS>(
            camera,
            min,
            max,
            &job.snapshot,
            &mut scratch.last_chunk,
            &mut scratch.opacity_grid,
        ) {
            scratch.clear_visible.push(key);
        } else {
            scratch.blocked.push(key);
        }
    }
    scratch.input = input;
    std::mem::swap(&mut job.queries, &mut scratch.blocked);
    std::mem::swap(&mut job.clear_visible, &mut scratch.clear_visible);
    scratch.last_chunk.clear();
    job.rays_filtered = true;
}

pub(super) fn cull_job(
    job: CullJob,
    generation: &AtomicU64,
    scratch: &mut PlaneWorkerScratch,
) -> CullResults {
    if job.snapshot.ghosts.is_empty() {
        cull_job_over::<false>(job, generation, scratch)
    } else {
        cull_job_over::<true>(job, generation, scratch)
    }
}

/// `GHOSTS` as in [`filter_rays_over`].
fn cull_job_over<const GHOSTS: bool>(
    mut job: CullJob,
    generation: &AtomicU64,
    scratch: &mut PlaneWorkerScratch,
) -> CullResults {
    let started = Instant::now();
    let camera = job
        .queries
        .first()
        .or_else(|| job.clear_visible.first())
        .map(|key| key.camera.map(f64::from_bits))
        .unwrap_or([0.0; 3]);
    let mut remaining = OCCLUSION_LOOKUP_BUDGET;
    scratch.prepare(job.snapshot_epoch);
    let mut hidden = job.hidden;
    hidden.clear();
    if hidden.capacity() < job.queries.len() {
        hidden.reserve(job.queries.len() - hidden.capacity());
    }
    let mut visible = job.clear_visible;
    visible.clear();
    let mut deferred_entities = 0;
    let mut cancelled = false;
    for &key in &job.queries {
        if generation.load(Ordering::Relaxed) != job.generation {
            cancelled = true;
            break;
        }
        scratch.covered.clear();
        let min = key.min.map(f64::from_bits);
        let max = key.max.map(f64::from_bits);
        if !job.rays_filtered
            && bounds_have_clear_ray::<GHOSTS>(
                camera,
                min,
                max,
                &job.snapshot,
                &mut scratch.last_chunk,
                &mut scratch.opacity_grid,
            )
        {
            visible.push(key);
            continue;
        }
        if remaining == 0 {
            deferred_entities += 1;
            continue;
        }
        let remaining_before = remaining;
        let is_hidden =
            OcclusionCuller::occluded_with_budget(camera, &mut remaining, min, max, |pos| {
                let opaque = scratch.opacity_grid.opaque::<GHOSTS>(
                    &job.snapshot,
                    pos,
                    &mut scratch.last_chunk,
                );
                if opaque {
                    scratch.covered.push(pos);
                }
                opaque
            });
        if !is_hidden && remaining_before != 0 && remaining == 0 {
            deferred_entities += 1;
            continue;
        }
        if !is_hidden {
            visible.push(key);
            continue;
        }
        scratch.sections.clear();
        let mut proof_chunks: Vec<(ChunkKey, Weak<Chunk>)> = Vec::new();
        let mut last_section: Option<SectionKey> = None;
        let mut last_chunk_key: Option<ChunkKey> = None;
        let mut valid = true;
        for &pos in &scratch.covered {
            let chunk_key = (pos[0] >> 4, pos[2] >> 4);
            let Some(y) = pos[1].checked_sub(job.stamp.bottom_y) else {
                valid = false;
                break;
            };
            let section = (chunk_key.0, y >> 4, chunk_key.1);
            if last_section == Some(section) {
                continue;
            }
            last_section = Some(section);
            scratch.sections.push(section);
            if last_chunk_key == Some(chunk_key) {
                continue;
            }
            last_chunk_key = Some(chunk_key);
            if !snapshot::record_chunk(&mut proof_chunks, &job.snapshot.chunks, chunk_key) {
                valid = false;
                break;
            }
        }
        if valid {
            scratch.sections.sort_unstable();
            scratch.sections.dedup();
            hidden.push((
                key,
                OcclusionProof {
                    sections: scratch.sections.clone(),
                    chunks: proof_chunks,
                    validated_epoch: Cell::new(0),
                },
            ));
        } else {
            visible.push(key);
        }
    }
    hidden.sort_unstable_by_key(|(key, _)| *key);
    visible.sort_unstable();
    scratch.last_chunk.clear();
    let hidden_entities = hidden.len();
    let visible_entities = visible.len();
    job.queries.clear();
    CullResults {
        stamp: job.stamp,
        camera: camera.map(f64::to_bits),
        generation: job.generation,
        cancelled,
        hidden,
        visible,
        scratch_queries: job.queries,
        worker_ns: started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64,
        hidden_entities,
        visible_entities,
        deferred_entities,
    }
}

pub(super) fn snapshot_bounds(camera: [f64; 3], queries: &[CullKey]) -> Option<ChunkBounds> {
    let mut min_x = camera[0];
    let mut max_x = camera[0];
    let mut min_z = camera[2];
    let mut max_z = camera[2];
    for query in queries {
        let min = query.min.map(f64::from_bits);
        let max = query.max.map(f64::from_bits);
        min_x = min_x.min(min[0]);
        max_x = max_x.max(max[0]);
        min_z = min_z.min(min[2]);
        max_z = max_z.max(max[2]);
    }
    // Culler::occluded expands projected cells by EPSILON. One block of slack
    // also covers the camera's first cell when it lies exactly on a boundary.
    let min_x = snapshot_cell(min_x - 1.0)? >> 4;
    let max_x = snapshot_cell(max_x + 1.0)? >> 4;
    let min_z = snapshot_cell(min_z - 1.0)? >> 4;
    let max_z = snapshot_cell(max_z + 1.0)? >> 4;
    let width = i64::from(max_x) - i64::from(min_x) + 1;
    let depth = i64::from(max_z) - i64::from(min_z) + 1;
    if width <= 0 || depth <= 0 || width.checked_mul(depth)? > MAX_SNAPSHOT_CHUNKS {
        return None;
    }
    Some(ChunkBounds {
        min_x,
        max_x,
        min_z,
        max_z,
    })
}

fn snapshot_cell(value: f64) -> Option<i32> {
    let cell = value.floor();
    (cell.is_finite() && cell >= f64::from(i32::MIN) && cell <= f64::from(i32::MAX))
        .then_some(cell as i32)
}
