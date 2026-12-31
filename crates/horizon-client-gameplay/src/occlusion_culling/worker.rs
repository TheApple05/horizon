use super::*;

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
