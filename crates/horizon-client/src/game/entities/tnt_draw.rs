//! `TntRenderer`: the block centred on the entity, swelling over the last 10 ticks
//! and flashing white every 5 ticks, or a mod's registered `minecraft:tnt` renderer
//! (`register_entity_renderers`) when present.
use super::Game;
use super::entity_shadows::TntShadows;
use super::tnt::PrimedTnt;
use horizon_client::gfx::{BlockInstances, PreparedModelDraw};
use horizon_client::join_seq::{JoinSeq, Joined, ListStamp, sweep::Sweep};
use horizon_client::mesher::Vertex;
use horizon_core::geometry::Vec3;
use horizon_core::position::BlockPos;

/// Sparse words keep a million consecutive IDs small without allocating
/// memory for gaps in a peer's entity numbering. Completion and client
/// prediction use separate sets. Neither can remove a server pairing.
#[derive(Default)]
pub(super) struct EntityIds {
    words: horizon_core::fast_hash::FxHashMap<u32, u64>,
}

impl EntityIds {
    pub(super) fn insert(&mut self, id: u32) -> bool {
        let word = self.words.entry(id >> 6).or_default();
        let mask = 1 << (id & 63);
        let fresh = *word & mask == 0;
        *word |= mask;
        fresh
    }

    pub(super) fn contains(&self, id: u32) -> bool {
        self.words
            .get(&(id >> 6))
            .is_some_and(|word| word & (1 << (id & 63)) != 0)
    }

    // A page contains at most 16 consecutive IDs, in up to two words.
    fn page(&self, first: u32, len: usize) -> u64 {
        debug_assert!(len <= PAGE);
        let bit = first & 63;
        let mut key = first >> 6;
        let mut hits = self.words.get(&key).copied().unwrap_or(0) >> bit;
        if bit as usize + len > 64 {
            key = first.wrapping_add(64) >> 6;
            hits |= self.words.get(&key).copied().unwrap_or(0) << (64 - bit);
        }
        hits & ((1 << len) - 1)
    }

    fn forget(&mut self, id: u32) -> bool {
        let key = id >> 6;
        if let Some(word) = self.words.get_mut(&key) {
            let mask = 1u64 << (id & 63);
            if *word & mask == 0 {
                return false;
            }
            *word &= !mask;
            if *word == 0 {
                self.words.remove(&key);
                if self.words.is_empty() {
                    horizon_core::room::map(&mut self.words);
                }
            }
            return true;
        }
        false
    }

    #[cfg(feature = "testing")]
    pub(super) fn count(&self) -> usize {
        self.words.values().map(|n| n.count_ones() as usize).sum()
    }
}

/// Prediction has discarded these ids. They must no longer move, emit smoke,
/// accept hits or receive entity updates. For a Horizon clock, hang on to the
/// final lit pose until the authoritative removal arrives. Never hold a copy
/// of the actual entity or its mod attachments.
#[derive(Default)]
pub(super) struct Departures {
    pub(super) completed: EntityIds,
    ids: EntityIds,
    flashes: Vec<Flash>,
}

pub(super) struct Flash {
    id: u32,
    join: JoinSeq,
    position: Vec3,
}

impl Joined for Flash {
    fn join_seq(&self) -> JoinSeq {
        self.join
    }
    fn set_join_seq(&mut self, join: JoinSeq) {
        self.join = join;
    }
}

impl Departures {
    pub(super) fn contains(&self, id: &i32) -> bool {
        self.ids.contains(*id as u32)
    }

    #[cfg(feature = "testing")]
    pub(super) fn len(&self) -> usize {
        self.ids.count()
    }

    pub(super) fn discard(&mut self, t: &PrimedTnt, present: bool) {
        if self.ids.insert(t.id) && present && t.fuse == 0 {
            self.flashes.push(Flash {
                id: t.id,
                join: t.join,
                position: t.previous,
            });
        }
    }

    /// Each tick contributes a sorted run. Different fuse lengths can
    /// interleave those runs. Preserve submission order among other families.
    pub(super) fn finish_run(&mut self, start: usize) {
        if start > 0
            && self.flashes.len() > start
            && self.flashes[start - 1].join > self.flashes[start].join
        {
            self.flashes.sort_unstable_by_key(|f| f.join);
        }
    }

    pub(super) fn flashes(&self) -> &[Flash] {
        &self.flashes
    }

    pub(super) fn remove(&mut self, id: &i32) -> bool {
        self.completed.forget(*id as u32);
        self.ids.forget(*id as u32)
    }

    pub(super) fn compact(&mut self) {
        if self.ids.words.is_empty() {
            self.flashes.clear();
            horizon_core::room::vec(&mut self.flashes, 0);
        } else {
            self.flashes.retain(|f| self.ids.contains(f.id));
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Copy)]
struct Pose {
    id: u32,
    previous: Vec3,
    position: Vec3,
    fuse: i32,
}

impl Pose {
    fn live(t: &PrimedTnt) -> Self {
        Pose {
            id: t.id,
            previous: t.previous,
            position: t.position,
            fuse: t.fuse,
        }
    }

    fn retired(t: &Flash) -> Self {
        Pose {
            id: t.id,
            previous: t.position,
            position: t.position,
            fuse: 1,
        }
    }

    fn place(
        &self,
        light_at: &mut impl FnMut([i32; 3]) -> u8,
        camera: glam::DVec3,
        alpha: f64,
    ) -> ([i32; 3], u32, glam::DVec3) {
        let t = self;
        let block = [
            t.position.x.floor() as i32,
            (t.position.y + 0.5).floor() as i32,
            t.position.z.floor() as i32,
        ];
        let light = light_at(block);
        let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
        let feet = glam::DVec3::new(
            t.previous.x + (t.position.x - t.previous.x) * alpha,
            t.previous.y + (t.position.y - t.previous.y) * alpha,
            t.previous.z + (t.position.z - t.previous.z) * alpha,
        ) - camera;
        (block, packed, feet)
    }

    fn cube(&self, feet: glam::DVec3, alpha: f64, packed: u32) -> Cube {
        let t = self;
        let fuse = t.fuse as f32 - alpha as f32 + 1.0;
        let scale = if fuse < 10.0 {
            let g = (1.0 - fuse / 10.0).clamp(0.0, 1.0);
            1.0 + g * g * g * g * 0.3
        } else {
            1.0
        };
        let lit = fuse >= 0.0 && (fuse / 5.0) as i32 % 2 == 0;
        let o = (feet + glam::DVec3::new(0.0, 0.5, 0.0)).as_vec3();
        Cube {
            id: self.id,
            o,
            // Two packed light components, each in one byte.
            packed: packed as u16,
            scale,
            lit,
        }
    }
}

#[derive(Copy, Clone)]
struct Cube {
    id: u32,
    o: glam::Vec3,
    packed: u16,
    scale: f32,
    lit: bool,
}

/// Immutable result of the frame's visibility, light and animation calculations.
struct Visible {
    join: JoinSeq,
    cube: Cube,
}

// Keep the white overlay in a separate lane. In mixed runs, use four
// mantissa bits to spread the swelling scales over a small direct cache.
// A collision only costs a lookup. Both writers compare every scale bit.
pub(super) const SINGLE_SCALE: usize = 2;
pub(super) const MIXED_SCALES: usize = 32;
type MeshCache<const N: usize> = [Option<(u32, Option<u32>)>; N];

impl Cube {
    fn mesh_slot<const N: usize>(&self) -> usize {
        let scale = ((self.scale.to_bits() >> 8) as usize) & (N / 2 - 1);
        scale * 2 + self.lit as usize
    }
}

#[derive(Default)]
struct Part {
    #[cfg(feature = "testing")]
    completed: usize,
    visible: Vec<Visible>,
    shadows: Vec<(u32, glam::DVec3)>,
}

/// Keep the workers' output runs. Joining the runs by iteration avoids
/// allocating and copying another frame's worth of visible TNT every draw.
#[derive(Default)]
pub(super) struct Batches {
    #[cfg(feature = "testing")]
    camera: glam::DVec3,
    parts: Vec<std::sync::Mutex<Part>>,
    used: usize,
    input_len: usize,
}

impl Batches {
    /// Read a model from the most recent gather. Use the origin of that
    /// frame, since the player may have kept flying during a long turn.
    #[cfg(feature = "testing")]
    pub(super) fn last_visible(&mut self, t: &PrimedTnt) -> Option<([f64; 3], f32, bool)> {
        for slot in &mut self.parts[..self.used] {
            let rows = &slot
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .visible;
            if let Ok(i) = rows.binary_search_by_key(&t.join, |r| r.join) {
                let cube = rows[i].cube;
                if cube.id == t.id {
                    let center = self.camera + cube.o.as_dvec3();
                    return Some((center.to_array(), cube.scale, cube.lit));
                }
            }
        }
        None
    }

    fn begin(&mut self, count: usize) {
        // Release idle storage after a blast. Keep capacity during
        // transient fallback frames, such as a glowing outline.
        if count < 8192 {
            self.parts.clear();
        } else if self.used != 0 {
            self.parts.truncate(self.used);
        }
        self.input_len = count;
        self.used = 0;
    }

    /// Select a frame-local cache from a short prefix. Both paths still
    /// process all visible models and check each mesh for exact equality.
    pub(super) fn mixed_scales(&mut self) -> bool {
        let mut scales = self.iter().take(32).map(|e| e.cube.scale.to_bits());
        scales
            .next()
            .is_some_and(|first| scales.any(|s| s != first))
    }

    fn iter(&mut self) -> impl Iterator<Item = &Visible> {
        self.parts[..self.used].iter_mut().flat_map(|slot| {
            slot.get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .visible
                .iter()
        })
    }

    fn shadows(&mut self) -> impl Iterator<Item = (u32, glam::DVec3)> + '_ {
        self.parts[..self.used].iter_mut().flat_map(|slot| {
            slot.get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .shadows
                .iter()
                .copied()
        })
    }

    fn extend<T: Sync>(&mut self, rows: &[T], gather: impl Fn(usize, &[T], &mut Part) + Sync) {
        if rows.is_empty() {
            return;
        }
        // Size runs for the configured pool even when the tick needs all
        // its helpers. frame_pool then gathers them on this thread without
        // throwing away the cached poses or reallocating one enormous run.
        let helpers = horizon_threads::sizing::for_pool(horizon_threads::sizing::Pool::TickHelper);
        let parts = (helpers + 1) * 4;
        // The cached prefix and the live remainder use the same run size.
        // Moving their boundary should not resize every worker's output.
        let chunk = self
            .input_len
            .max(rows.len())
            .div_ceil(parts)
            .next_multiple_of(PAGE);
        let count = rows.len().div_ceil(chunk);
        let first = self.used;
        self.used += count;
        if self.parts.len() < self.used {
            self.parts.resize_with(self.used, Default::default);
        }
        let slots = &self.parts[first..self.used];
        horizon_client::parallel::frame_pool(count, &|i| {
            let lo = i * chunk;
            let part = &rows[lo..(lo + chunk).min(rows.len())];
            let mut out = slots[i]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            out.visible.clear();
            out.shadows.clear();
            #[cfg(feature = "testing")]
            {
                out.completed = 0;
            }
            horizon_core::room::vec(&mut out.visible, part.len());
            horizon_core::room::vec(&mut out.shadows, part.len());
            out.visible.reserve(part.len());
            gather(lo, part, &mut out);
        });
    }
}

/// A contiguous TNT run can't interleave with another family. Return both
/// buffers before the merge invokes any other drawer or mod callback.
struct InstanceRun<'a> {
    blocks: std::cell::RefMut<'a, BlockInstances>,
    draws: std::cell::RefMut<'a, Vec<PreparedModelDraw>>,
}

// The instanced path only reads the pose and join order. Keep them
// together without pulling in the much larger simulation state on each
// frame. View culling, interpolation and lighting still run every time.
struct RenderRow {
    join: JoinSeq,
    pose: Pose,
}

impl RenderRow {
    fn copy_from(t: &PrimedTnt) -> Self {
        Self {
            join: t.join_seq(),
            pose: Pose::live(t),
        }
    }
}

impl Joined for RenderRow {
    fn join_seq(&self) -> JoinSeq {
        self.join
    }
    fn set_join_seq(&mut self, seq: JoinSeq) {
        self.join = seq;
    }
}

// Each page encloses both interpolation endpoints. A camera-facing
// block may need its shadow even when the whole page is off screen.
const PAGE: usize = 16;
#[derive(PartialEq, Eq)]
enum Coverage {
    Outside,
    Partial,
    Inside,
}

#[derive(Clone, Copy)]
struct PageBounds {
    // Present only while every row has exactly the next ID in join order.
    first_id: Option<u32>,
    lo: glam::DVec3,
    hi: glam::DVec3,
}

impl Default for PageBounds {
    fn default() -> Self {
        Self {
            first_id: None,
            lo: glam::DVec3::splat(f64::INFINITY),
            hi: glam::DVec3::splat(f64::NEG_INFINITY),
        }
    }
}

impl PageBounds {
    fn include(&mut self, t: &Pose) {
        use glam::DVec3;
        let a = DVec3::new(t.previous.x, t.previous.y, t.previous.z);
        let b = DVec3::new(t.position.x, t.position.y, t.position.z);
        if !a.is_finite() || !b.is_finite() {
            self.lo = DVec3::splat(f64::NEG_INFINITY);
            self.hi = DVec3::splat(f64::INFINITY);
            return;
        }
        self.lo = self.lo.min(a).min(b);
        self.hi = self.hi.max(a).max(b);
    }

    fn check(
        &self,
        camera: glam::DVec3,
        range: f64,
        shadows: bool,
        f: Option<&horizon_client::gfx::JoinedFrusta>,
    ) -> (Coverage, bool) {
        use glam::DVec3;
        if self.lo.abs().max(self.hi.abs()).max_element() > 1.0e9 {
            return (Coverage::Partial, shadows);
        }
        // The extra metre covers rounding of both interpolation forms.
        let a = self.lo - camera;
        let b = self.hi - camera;
        let closest = a.max(-b).max(DVec3::ZERO).length_squared();
        let casts = shadows && closest <= 21.0 * 21.0;
        if closest > (range + 1.0) * (range + 1.0) {
            return (Coverage::Outside, casts);
        }
        let Some(view) = f else {
            // Includes warped cameras. Always ask about each model.
            return (Coverage::Partial, casts);
        };
        // Outer extent 0.98 plus 0.5 for the visibility box, strictly
        // under two even at the world limits. Full coverage also requires
        // the farthest possible current position to pass the range test.
        let lo = (a - DVec3::splat(2.0)).as_vec3();
        let hi = (b + DVec3::splat(2.0)).as_vec3();
        let models = if !view.intersects(lo, hi) {
            Coverage::Outside
        } else if range > 1.0
            && a.abs().max(b.abs()).length_squared() < (range - 1.0) * (range - 1.0)
            && view.contains(lo, hi)
        {
            Coverage::Inside
        } else {
            Coverage::Partial
        };
        (models, casts)
    }
}

#[derive(Default)]
struct RenderRows {
    rows: Vec<RenderRow>,
    pages: Vec<PageBounds>,
    stamp: Option<ListStamp>,
    count: usize,
}

impl RenderRows {
    /// Build only after the same generation is drawn twice. Never copy
    /// an entire crowded list on one frame. As it fills, use each complete
    /// page immediately. A new generation starts with the full live list.
    fn current(&mut self, tnts: &Sweep<PrimedTnt>) -> Option<(&[RenderRow], &[PageBounds])> {
        const PER_FRAME: usize = 131_072;
        let n = tnts.len();
        let stamp = tnts.stamp();
        if self.stamp != Some(stamp) || self.count != n {
            self.count = n;
            self.stamp = Some(stamp);
            self.rows.clear();
            self.pages.clear();
            horizon_core::room::vec(&mut self.rows, n);
            horizon_core::room::vec(&mut self.pages, n.div_ceil(PAGE));
            return None;
        }
        let ready = self.rows.len();
        if ready < n {
            if self.rows.try_reserve_exact(n - ready).is_err()
                || self
                    .pages
                    .try_reserve_exact(n.div_ceil(PAGE) - self.pages.len())
                    .is_err()
            {
                *self = Self::default();
                return None;
            }
            // Only the final page may be short. Track bounds and ID order
            // while the row is still in hand, before advancing the sweep.
            debug_assert!(ready.is_multiple_of(PAGE));
            let mut first = 0;
            let mut bounds = PageBounds::default();
            for (i, t) in tnts.iter().skip(ready).take(PER_FRAME).enumerate() {
                let row = RenderRow::copy_from(t);
                let local = i % PAGE;
                if local == 0 {
                    first = row.pose.id;
                    bounds = PageBounds {
                        first_id: Some(first),
                        ..Default::default()
                    };
                } else if row.pose.id != first.wrapping_add(local as u32) {
                    bounds.first_id = None;
                }
                bounds.include(&row.pose);
                self.rows.push(row);
                if local == PAGE - 1 {
                    self.pages.push(bounds);
                }
            }
            if !self.rows.len().is_multiple_of(PAGE) {
                self.pages.push(bounds);
            }
        }
        Some((&self.rows, &self.pages))
    }
}

impl Prepared {
    /// Read the last completed gather, independent of the number of
    /// incoming completions or whether the next frame has begun.
    #[cfg(feature = "testing")]
    pub(super) fn last_gather(&mut self) -> [usize; 3] {
        let mut built = 0;
        let mut retired = 0;
        for batch in [&mut self.live, &mut self.flashes] {
            for slot in &mut batch.parts[..batch.used] {
                let part = slot
                    .get_mut()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                built += part.visible.len();
                retired += part.completed;
            }
        }
        [built, retired, self.inputs.rows.len()]
    }

    /// A velocity update does not affect model placement. A fuse update
    /// changes only the flash and scale, never the page's swept bounds.
    /// Keep only a cache that already represented the pre-packet list.
    pub(super) fn same_positions(
        &mut self,
        before: ListStamp,
        after: ListStamp,
        fuse: Option<(usize, i32)>,
    ) {
        let cache = &mut self.inputs;
        if cache.stamp == Some(before) {
            if let Some((i, value)) = fuse
                && let Some(row) = cache.rows.get_mut(i)
            {
                row.pose.fuse = value;
            }
            cache.stamp = Some(after);
        }
    }

    /// The packet changed just this row. Any other mutation since
    /// the previous snapshot still forces a fresh gather.
    pub(super) fn refresh_row(&mut self, before: ListStamp, tnts: &Sweep<PrimedTnt>, i: usize) {
        let cache = &mut self.inputs;
        if cache.stamp == Some(before) && cache.count == tnts.len() {
            if let Some(row) = cache.rows.get_mut(i) {
                if row.pose.id != tnts[i].id {
                    cache.pages[i / PAGE].first_id = None;
                }
                *row = RenderRow::copy_from(&tnts[i]);
                // Only widen a cached page. Rebuilding the snapshot
                // makes it tight again without rescanning on each packet.
                cache.pages[i / PAGE].include(&row.pose);
            }
            cache.stamp = Some(tnts.stamp());
        }
    }
}
#[derive(Default)]
pub(super) struct Prepared {
    inputs: RenderRows,
    pub live: Batches,
    pub flashes: Batches,
}

impl Game<'_> {
    /// Workers may only read this frame. Mutating the instance table, choosing
    /// a mesh slot and any CPU fallback still happen in joined submission order.
    pub(super) fn prepare_tnt_draws(
        &self,
        camera: glam::DVec3,
        alpha: f64,
        flashes: &[Flash],
        out: &mut Prepared,
        shadows: &mut TntShadows,
    ) -> (bool, bool) {
        let _gather = horizon_client::spans::guard("gather_tnt");
        let live = self.tnts.len() >= 8192;
        let retired = flashes.len() >= 8192;
        out.live.begin(self.tnts.len());
        out.flashes.begin(flashes.len());
        if !(live || retired)
            || !self.instances_entity_blocks()
            || self.native_shaders.ray_reach.is_some()
            // Prepared runs omit the per-model lit wrapper only when
            // both the span and material observers are inactive. The
            // instance guard above also excludes pack entity ids.
            || self.renderer.as_ref().is_some_and(|r| r.names_entity_runs())
            || horizon_client_render::render_slots::needs().entity_spans
            || super::native_entity_renderers::tnt_renderer().is_some()
        {
            out.inputs = RenderRows::default();
            return (false, false);
        }
        let cache = (65_536..=1_048_576).contains(&self.tnts.len());
        if !cache {
            out.inputs = RenderRows::default();
        }
        if live {
            let stamp = self.tnts.stamp();
            let collect = self.settings.entity_shadows && !shadows.current(stamp, camera, alpha);
            let ready = if cache {
                out.inputs.current(&self.tnts)
            } else {
                None
            };
            self.gather_live_tnt(ready, camera, alpha, collect, &mut out.live);
            if collect {
                shadows.gathered(stamp, camera, alpha, out.live.shadows());
            }
        }
        if retired {
            self.gather_tnt(
                flashes,
                &[],
                Pose::retired,
                camera,
                1.0,
                false,
                &mut out.flashes,
            );
        }
        (live, retired)
    }

    fn gather_live_tnt(
        &self,
        ready: Option<(&[RenderRow], &[PageBounds])>,
        camera: glam::DVec3,
        alpha: f64,
        collect: bool,
        out: &mut Batches,
    ) {
        // RenderRows copies Sweep::iter() in join order, which can span
        // both slices. Skip precisely those rows on the live walk.
        let mut skip = 0;
        if let Some((rows, pages)) = ready {
            self.gather_tnt(rows, pages, |r| r.pose, camera, alpha, collect, out);
            skip = rows.len();
            if skip == self.tnts.len() {
                return;
            }
        }
        for slice in self.tnts.parts().slices() {
            if skip >= slice.len() {
                skip -= slice.len();
                continue;
            }
            self.gather_tnt(&slice[skip..], &[], Pose::live, camera, alpha, collect, out);
            skip = 0;
        }
    }

    fn gather_tnt<T: Joined + Sync>(
        &self,
        rows: &[T],
        pages: &[PageBounds],
        pose: impl Fn(&T) -> Pose + Sync,
        camera: glam::DVec3,
        alpha: f64,
        collect_shadows: bool,
        visible: &mut Batches,
    ) {
        use super::entity_culling::{at, default_range, relative_box, standing_box};
        #[cfg(feature = "testing")]
        {
            visible.camera = camera;
        }
        let size = PrimedTnt::SIZE;
        let range = default_range(glam::DVec3::splat(size), self.view_scale());
        let hidden = self.remote_camera_id().filter(|_| !self.view.detached);
        let frustum = self.view_frustum.as_ref();
        let world: &horizon_client::world::World = &self.world;
        let done = self.completed_tnt();
        let pages = if (0.0..=1.0).contains(&alpha)
            && camera.is_finite()
            && camera.abs().max_element() <= 1.0e9
            && range.is_finite()
        {
            pages
        } else {
            &[]
        };
        visible.extend(rows, |start, part, out| {
            let mut light_at = world.lights_by_column();
            // A custom warp is free to bend a parent differently from
            // its children. Only prune planes for ordinary frusta.
            let planar = frustum.filter(|f| f.is_unwarped());
            // When a blast scatters the rows, even a small batch can
            // span most of the scene. Skip broad-phase work if none
            // of eight evenly spaced boxes can classify a whole run.
            // This only chooses between two exact paths.
            let pages = if pages.is_empty() {
                pages
            } else {
                let first = start / PAGE;
                let local = &pages[first..first + part.len().div_ceil(PAGE)];
                if local.len() >= 8
                    && (0..8).all(|i| {
                        local[i * local.len() / 8]
                            .check(camera, range, false, planar)
                            .0
                            == Coverage::Partial
                    })
                {
                    &[]
                } else {
                    local
                }
            };
            let page_size = if pages.is_empty() {
                part.len().max(1)
            } else {
                PAGE
            };
            for (index, part) in part.chunks(page_size).enumerate() {
                let (models, collect_shadows) = if pages.is_empty() {
                    (Coverage::Partial, collect_shadows)
                } else {
                    pages[index].check(camera, range, collect_shadows, planar)
                };
                if models == Coverage::Outside && !collect_shadows {
                    continue;
                }
                // Already confirmed TNT cannot be drawn. Re-evaluate the
                // current bits on every frame, including after an ID reuse.
                // Nearby shadow candidates still need the original rows.
                let mut check = done;
                if let Some(ids) = done
                    && let Some(first) = pages.get(index).and_then(|p| p.first_id)
                {
                    let bits = ids.page(first, part.len());
                    if bits == 0 {
                        check = None;
                    } else if !collect_shadows && bits == (1 << part.len()) - 1 {
                        #[cfg(feature = "testing")]
                        {
                            out.completed += part.len();
                        }
                        continue;
                    }
                }
                for row in part {
                    let t = pose(row);
                    // A caster can cross the view without its model entering
                    // the frustum. Include even the hidden camera entity.
                    if collect_shadows
                        && let Some(at) = TntShadows::nearby(t.previous, t.position, camera, alpha)
                    {
                        out.shadows.push((t.id, at));
                    }
                    if check.is_some_and(|ids| ids.contains(t.id)) {
                        #[cfg(feature = "testing")]
                        {
                            out.completed += 1;
                        }
                        continue;
                    }
                    if models == Coverage::Outside || hidden == Some(t.id) {
                        continue;
                    }
                    if models != Coverage::Inside {
                        let position = at(t.position);
                        let (lo, hi) =
                            standing_box(at(t.previous), position, alpha, size, size, 0.0);
                        let Some((lo, hi)) = relative_box(camera, position, range, lo, hi) else {
                            continue;
                        };
                        if frustum.is_some_and(|v| !v.intersects(lo, hi)) {
                            continue;
                        }
                    }
                    let (_, packed, feet) = t.place(&mut light_at, camera, alpha);
                    out.visible.push(Visible {
                        join: row.join_seq(),
                        cube: t.cube(feet, alpha, packed),
                    });
                }
            }
        });
    }

    fn tnt_run(&self) -> InstanceRun<'_> {
        InstanceRun {
            blocks: self.block_instances.borrow_mut(),
            draws: self.prepared_model_draws.borrow_mut(),
        }
    }

    // Follow the merge contract in entity_draw::family. The prepared path
    // has no per-entity mod callback. Only borrow both instance buffers
    // during our turn, so another family can use them between prefixes.
    pub(super) fn visible_tnt_family<'a, const N: usize>(
        &'a self,
        batches: &'a mut Batches,
    ) -> impl FnMut(Option<JoinSeq>, &mut Vec<Vertex>) -> JoinSeq + 'a {
        let mut rows = batches.iter().peekable();
        let mut submit = self.cube_drawer();
        let mut last = [None; N];
        let mut last_scale = 1.0;
        move |until, out| {
            let Some(until) = until else {
                return rows.peek().map_or(JoinSeq::MAX, |e| e.join);
            };
            let mut run = self.tnt_run();
            while let Some(&e) = rows.peek() {
                if e.join > until {
                    return e.join;
                }
                submit(e.cube, Some(&mut run), out, &mut last);
                rows.next();
                // Stop at the first unknown mesh or other family. Mixed
                // runs can reuse several exact scales in one submission.
                let previous = std::mem::replace(&mut last_scale, e.cube.scale);
                if (N == 2 && e.cube.scale != previous)
                    || !matches!(last[e.cube.mesh_slot::<N>()], Some((_, Some(_))))
                {
                    continue;
                }
                run.blocks.extend_uniform(
                    &mut run.draws,
                    out.len() as u32,
                    std::iter::from_fn(|| {
                        let row = rows.peek()?;
                        if row.join > until {
                            return None;
                        }
                        let c = row.cube;
                        let (bits, mesh) = last[c.mesh_slot::<N>()]?;
                        if c.scale.to_bits() != bits {
                            return None;
                        }
                        let index = mesh?;
                        rows.next();
                        Some((index, c.o.to_array(), c.packed))
                    }),
                );
            }
            JoinSeq::MAX
        }
    }

    fn cube_drawer<const N: usize>(
        &self,
    ) -> impl FnMut(Cube, Option<&mut InstanceRun<'_>>, &mut Vec<Vertex>, &mut MeshCache<N>) + '_
    {
        let mut fallback = None;
        let load_sprites = || {
            let state = self.pack.assets.registry.default_state("minecraft:tnt")?;
            let models = self
                .pack
                .render
                .model_catalog
                .collect(state, BlockPos::new(0, 0, 0))
                .ok()?;
            let mut sprites = [None; 6];
            for face in models.iter().flat_map(|(_, m)| m.faces.iter()) {
                use horizon_assets::model::Direction as D;
                let index = match face.quad.facing {
                    D::Up => 0,
                    D::Down => 1,
                    D::North => 2,
                    D::South => 3,
                    D::West => 4,
                    D::East => 5,
                };
                if sprites[index].is_none() {
                    sprites[index] = self
                        .pack
                        .layer_names
                        .get(&face.layer)
                        .and_then(|name| self.gui.atlas.sprites.get(name).copied());
                }
            }
            Some(sprites)
        };
        move |cube: Cube,
              run: Option<&mut InstanceRun<'_>>,
              out: &mut Vec<Vertex>,
              last: &mut MeshCache<N>| {
            let Cube {
                id,
                o,
                packed,
                scale,
                lit,
            } = cube;
            let start = out.len();
            if let Some(run) = run {
                let slot = &mut last[cube.mesh_slot::<N>()];
                let mesh = match *slot {
                    Some((bits, mesh)) if bits == scale.to_bits() => mesh,
                    _ => {
                        let Some(sprites) = *fallback.get_or_insert_with(load_sprites) else {
                            return;
                        };
                        let mesh = run.blocks.tnt_mesh(scale, lit, || {
                            let mut cube = Vec::with_capacity(24);
                            write_cube(
                                glam::Vec3::ZERO,
                                scale,
                                lit,
                                sprites,
                                u32::from(packed),
                                &mut cube,
                            );
                            cube
                        });
                        *slot = Some((scale.to_bits(), mesh));
                        mesh
                    }
                };
                if let Some(mesh) = mesh {
                    run.blocks.push_uniform(
                        &mut run.draws,
                        start as u32,
                        mesh,
                        o.to_array(),
                        packed,
                    );
                    return;
                }
                self.mark_motion(start, Self::MOTION_OBJECT | u64::from(id));
            }
            if let Some(sprites) = *fallback.get_or_insert_with(load_sprites) {
                write_cube(o, scale, lit, sprites, u32::from(packed), out);
            }
        }
    }

    /// `TntRenderer`: the block centred on the entity, swelling over the last
    /// 10 ticks and flashing white every 5 ticks.
    #[cfg(test)]
    pub(super) fn tnt_geometry(&self, camera: glam::DVec3, alpha: f64, out: &mut Vec<Vertex>) {
        if self.tnts.is_empty() {
            return;
        }
        let mut draw = self.tnt_drawer(camera, alpha);
        for t in &self.tnts {
            draw(t, out);
        }
    }

    pub(super) fn tnt_drawer(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&PrimedTnt, &mut Vec<Vertex>) + '_ {
        let mut draw = self.draw_tnt_pose(camera, alpha, self.tnts.len());
        let done = self.completed_tnt();
        move |t, out| {
            if !done.is_some_and(|ids| ids.contains(t.id)) {
                draw(Pose::live(t), t.rotation, t.ticks, out);
            }
        }
    }

    pub(super) fn completed_tnt(&self) -> Option<&EntityIds> {
        let r = self.remote.as_ref()?;
        let done = &r.discarded.completed;
        (!done.words.is_empty() && r.receives_tnt_progress()).then_some(done)
    }

    pub(super) fn tnt_flashes(&self) -> &[Flash] {
        let Some(remote) = &self.remote else {
            return &[];
        };
        let rows = remote.discarded.flashes();
        // Hooks and custom renderers own the whole live entity drawing
        // contract and must never be called with a retired id.
        if rows.is_empty()
            || !self.automatic_world_prediction()
            || (self.integrated.is_none() && !remote.receives_level_timing())
            || super::native_thing_draw::pre_listened()
            || super::native_thing_draw::post_listened()
            || super::native_entity_renderers::tnt_renderer().is_some()
        {
            return &[];
        }
        rows
    }

    pub(super) fn tnt_flash_drawer(
        &self,
        camera: glam::DVec3,
        count: usize,
    ) -> impl FnMut(&Flash, &mut Vec<Vertex>) + '_ {
        let mut draw = self.draw_tnt_pose(camera, 1.0, count);
        let done = self.completed_tnt();
        move |t, out| {
            if !done.is_some_and(|ids| ids.contains(t.id)) {
                draw(Pose::retired(t), [0.0; 2], 0, out);
            }
        }
    }

    fn draw_tnt_pose(
        &self,
        camera: glam::DVec3,
        alpha: f64,
        count: usize,
    ) -> impl FnMut(Pose, [f32; 2], u32, &mut Vec<Vertex>) + '_ {
        let mut submit = self.cube_drawer();
        let mut last = [None; 2];
        let mut light_at = self.world.lights_by_column();
        let mod_renderer = super::native_entity_renderers::tnt_renderer();
        let instanced = count >= 32 && mod_renderer.is_none() && self.instances_entity_blocks();
        let range = super::entity_culling::default_range(
            glam::DVec3::splat(PrimedTnt::SIZE),
            self.view_scale(),
        );
        move |t, rotation, ticks, out| {
            // LevelExtractor: the camera entity is not drawn from its own eyes.
            if self.hides_as_camera(t.id) {
                return;
            }
            // EntityRenderer.shouldRender.
            let Some(sight) = self.standing_entity_sight(
                camera,
                super::entity_culling::at(t.previous),
                super::entity_culling::at(t.position),
                alpha,
                PrimedTnt::SIZE,
                PrimedTnt::SIZE,
                range,
                0.0,
            ) else {
                return;
            };
            let start = out.len();
            let instance = instanced && sight.camera && !sight.rays;
            if !instance {
                self.mark_motion(start, Self::MOTION_OBJECT | u64::from(t.id));
            }
            let (block, packed, feet) = t.place(&mut light_at, camera, alpha);
            if !self.mod_entity_pre(camera, out, || {
                super::native_thing_draw::Thing::new(
                    t.id,
                    "minecraft:tnt",
                    alpha as f32,
                    super::entity_culling::at(t.previous),
                    super::entity_culling::at(t.position),
                )
                .turned(None, rotation)
                .aged(ticks as f32)
                .lit(packed)
                .seen(sight.camera)
                .in_run()
            }) {
                return;
            }
            if let Some(resolved) = mod_renderer.as_ref() {
                let partial = alpha as f32;
                let mut entity: mod_api::EntityRenderState =
                    mod_api::__private::built::EntityRenderState {
                        id: t.id,
                        partial,
                        age: ticks as f32 + partial,
                        yaw: rotation[0],
                        pitch: rotation[1],
                        living: None,
                        item: None,
                        values: Default::default(),
                    }
                    .into();
                if let Some(entity_ref) = self.entity(t.id) {
                    super::native_entity_render_state_modifiers::apply(
                        self,
                        entity_ref,
                        "minecraft:tnt",
                        &mut entity,
                    );
                }
                // Primed TNT stores no previous rotation: its transform repeats the current one.
                let transform = mod_api::EntityTransform::new(
                    [t.position.x, t.position.y, t.position.z],
                    [t.previous.x, t.previous.y, t.previous.z],
                    rotation,
                    None,
                );
                if self.mod_entity_renderer_geometry(
                    resolved, &entity, transform, feet, block, packed, out,
                ) {
                    if !sight.camera {
                        self.ray_only(out, start);
                    }
                    return;
                }
            }
            let mut run = instance.then(|| self.tnt_run());
            submit(t.cube(feet, alpha, packed), run.as_mut(), out, &mut last);
            if !sight.camera {
                self.ray_only(out, start);
            }
        }
    }
}

/// The instance path asks for this same geometry at the origin and adds the
/// camera-relative centre in the vertex shader. The CPU path adds it here.
fn write_cube(
    o: glam::Vec3,
    scale: f32,
    lit: bool,
    sprites: [Option<horizon_client::hud::Rect>; 6],
    packed: u32,
    out: &mut Vec<Vertex>,
) {
    let v = |x: f32, y: f32, z: f32| o + glam::Vec3::new(x - 0.5, y - 0.5, z - 0.5) * scale;
    let faces = [
        (
            [v(0., 1., 1.), v(1., 1., 1.), v(1., 1., 0.), v(0., 1., 0.)],
            1.0,
        ),
        (
            [v(0., 0., 0.), v(1., 0., 0.), v(1., 0., 1.), v(0., 0., 1.)],
            0.5,
        ),
        (
            [v(1., 0., 0.), v(0., 0., 0.), v(0., 1., 0.), v(1., 1., 0.)],
            0.8,
        ),
        (
            [v(0., 0., 1.), v(1., 0., 1.), v(1., 1., 1.), v(0., 1., 1.)],
            0.8,
        ),
        (
            [v(0., 0., 0.), v(0., 0., 1.), v(0., 1., 1.), v(0., 1., 0.)],
            0.6,
        ),
        (
            [v(1., 0., 1.), v(1., 0., 0.), v(1., 1., 0.), v(1., 1., 1.)],
            0.6,
        ),
    ];
    for ((corners, shade), sprite) in faces.into_iter().zip(sprites) {
        let Some(r) = sprite else { continue };
        let c = (255.0 * shade) as u32;
        let color = 0xFF00_0000 | c << 16 | c << 8 | c;
        for (p, uv) in corners
            .iter()
            .zip([[r.u0, r.v1], [r.u1, r.v1], [r.u1, r.v0], [r.u0, r.v0]])
        {
            // Overlay 5: OverlayTexture white flash.
            out.push(Vertex {
                normal: [0; 4],
                pos: p.to_array(),
                uv,
                layer: if lit { 5 } else { 0 },
                color,
                light: packed,
                glint_uv: [0.0, 0.0],
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_completion_is_idempotent_and_ends_with_the_pairing() {
        let mut discarded = Departures::default();
        for id in [0, 63, 64, u32::MAX, 63] {
            discarded.completed.insert(id);
            assert!(!discarded.contains(&(id as i32)));
        }
        assert_eq!(discarded.completed.words.len(), 3);
        for first in [0, 48, 49, 62, 63, 64, u32::MAX - 4] {
            for len in 1..=PAGE {
                let bits = discarded.completed.page(first, len);
                let mut expected = 0;
                for i in 0..len {
                    if discarded.completed.contains(first.wrapping_add(i as u32)) {
                        expected |= 1 << i;
                    }
                }
                assert_eq!(bits, expected);
            }
        }
        assert!(!discarded.completed.contains(62));
        assert!(!discarded.remove(&63));
        assert!(!discarded.completed.contains(63));
        assert_eq!(discarded.completed.page(63, 2), 2);
        assert!(discarded.completed.contains(0));
        assert!(discarded.completed.contains(64));
        assert!(discarded.completed.contains(u32::MAX));
        discarded.clear();
        assert!(discarded.completed.words.is_empty());
    }

    // Compare the actual prepared stream with ordered single submissions.
    // CPU vertices between prefixes stand in for an interleaved family.
    fn compare_runs(game: &Game<'_>, selected: &mut Batches, separator: &[Vertex]) {
        let joins = selected.iter().map(|e| e.join).collect::<Vec<_>>();
        assert!(joins.len() > 250);
        game.block_instances.borrow_mut().clear();
        game.prepared_model_draws.borrow_mut().clear();
        let mut expected = Vec::new();
        {
            let mut submit = game.cube_drawer();
            for (n, e) in selected.iter().enumerate() {
                // Resolve each reference instance independently so a bad
                // cache hit cannot affect both sides of this comparison.
                let mut cache = [None; 2];
                if n.is_multiple_of(113) {
                    expected.extend_from_slice(separator);
                }
                submit(e.cube, Some(&mut game.tnt_run()), &mut expected, &mut cache);
            }
        }
        let blocks = game.block_instances.take();
        let draws = game.prepared_model_draws.take();
        assert!(!blocks.is_empty());
        let mut actual = Vec::new();
        {
            let mut emit = game.visible_tnt_family::<MIXED_SCALES>(selected);
            assert_eq!(emit(None, &mut actual), joins[0]);
            for (i, part) in joins.chunks(113).enumerate() {
                actual.extend_from_slice(separator);
                let next = joins.get((i + 1) * 113).copied().unwrap_or(JoinSeq::MAX);
                let until = *part.last().unwrap();
                assert_eq!(emit(Some(until), &mut actual), next);
                assert_eq!(emit(Some(until), &mut actual), next);
            }
        }
        assert!(
            blocks == game.block_instances.take(),
            "mesh, light, position or run changed"
        );
        assert!(
            bytemuck::cast_slice::<Vertex, u8>(&expected)
                == bytemuck::cast_slice::<Vertex, u8>(&actual)
        );
        let batched = game.prepared_model_draws.take();
        assert_eq!(draws.len(), batched.len());
        for (a, b) in draws.iter().zip(&batched) {
            assert_eq!(
                (a.cpu_vertices, a.generation, a.slot),
                (b.cpu_vertices, b.generation, b.slot)
            );
            assert_eq!(
                bytemuck::bytes_of(&a.instance),
                bytemuck::bytes_of(&b.instance)
            );
        }
    }

    #[test]
    #[ignore = "daily"]
    fn visible_tnt_matches_the_scalar_vertex_stream() {
        // The server test fixture only loads fonts. The client supplies
        // the block models, layer names and sprites used in both streams.
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.tnts.clear();
            for n in 0..8193 {
                let pos = BlockPos::new(
                    if n % 7 == 0 { 4000 } else { n % 127 - 63 },
                    62 + n % 19,
                    if n == 0 { 9 } else { n % 23 - 11 },
                );
                // Include a long run of identical, already swollen charges.
                let fuse = match n {
                    1664..3072 => 3,
                    3072..5120 => (n * 7) % 10,
                    _ => n % 81,
                };
                game.add_primed_tnt(pos, 0.0, fuse, None, None);
                let t = game.tnts.last_mut().unwrap();
                t.previous.x -= 0.3125;
                if n == 0 {
                    // Outside model range at both endpoints, visible shadow in between.
                    t.previous.x = -0.6 * t.position.x;
                }
                t.previous.y += 0.875;
                t.previous.z -= 0.01;
            }
            let camera = glam::DVec3::new(-1.75, 69.0, 9.5);
            let mut selected = Batches::default();
            for alpha in [0.0, 0.375, 0.99999, 1.0] {
                let mut scalar = Vec::new();
                game.tnt_geometry(camera, alpha, &mut scalar);
                assert!(
                    !scalar.is_empty(),
                    "client TNT model did not submit vertices"
                );
                selected.begin(game.tnts.len());
                // Change run boundaries on every frame. Even a scalar test
                // host exercises several reused runs and an incomplete tail.
                let chunk: usize = if alpha < 0.5 { 2081 } else { 4181 };
                let mut inputs = std::mem::take(&mut game.entity_draw.tnt.inputs);
                let ready = inputs.current(&game.tnts);
                if alpha == 0.375 {
                    // A partial snapshot ends on a page boundary inside
                    // the live list, including a run of swollen charges.
                    let (rows, pages) = ready.unwrap();
                    let prefix = PAGE * 128;
                    game.gather_live_tnt(
                        Some((&rows[..prefix], &pages[..prefix / PAGE])),
                        camera,
                        alpha,
                        true,
                        &mut selected,
                    );
                } else if let Some((rows, pages)) = ready {
                    let chunk = chunk.next_multiple_of(PAGE);
                    for (i, part) in rows.chunks(chunk).enumerate() {
                        game.gather_tnt(
                            part,
                            &pages[i * chunk / PAGE..],
                            |row| row.pose,
                            camera,
                            alpha,
                            true,
                            &mut selected,
                        );
                    }
                } else {
                    for slice in game.tnts.parts().slices() {
                        for part in slice.chunks(chunk) {
                            game.gather_tnt(
                                part,
                                &[],
                                Pose::live,
                                camera,
                                alpha,
                                true,
                                &mut selected,
                            );
                        }
                    }
                }
                game.entity_draw.tnt.inputs = inputs;
                let mut separate = TntShadows::default();
                separate.prepare(&game.tnts, camera, alpha);
                let mut fused = TntShadows::default();
                fused.gathered(game.tnts.stamp(), camera, alpha, selected.shadows());
                assert_eq!(fused.rows, separate.rows);
                assert!(fused.current(game.tnts.stamp(), camera, alpha));
                if alpha == 0.375 {
                    assert_eq!(fused.rows[0].0, game.tnts[0].id);
                }
                #[cfg(feature = "testing")]
                {
                    let join = selected.iter().next().unwrap().join;
                    let t = game.tnts.iter().find(|t| t.join == join).unwrap();
                    let (center, _, _) = selected.last_visible(t).unwrap();
                    let y = t.previous.y + (t.position.y - t.previous.y) * alpha + 0.5;
                    assert!((center[1] - y).abs() < 1.0e-5);
                    assert!(selected.last_visible(&game.tnts[7]).is_none());
                }
                let rows: Vec<_> = selected.iter().collect();
                assert!(!rows.is_empty());
                assert!(rows.len() < game.tnts.len());
                assert!(rows.windows(2).all(|p| p[0].join < p[1].join));
                let mut actual = Vec::new();
                {
                    let mut submit = game.cube_drawer();
                    let mut last = [None; 2];
                    for cube in &rows {
                        submit(cube.cube, None, &mut actual, &mut last);
                    }
                }
                assert_eq!(rows.len() * 24, scalar.len());
                assert!(
                    bytemuck::cast_slice::<Vertex, u8>(&scalar)
                        == bytemuck::cast_slice::<Vertex, u8>(&actual),
                    "changed TNT ordering, projection, light or flash at {alpha}"
                );
                compare_runs(game, &mut selected, &scalar[..24]);
                if alpha == 0.375 {
                    assert_eq!(game.entity_draw.tnt.inputs.rows.len(), game.tnts.len());
                    let before = game.tnts.stamp();
                    let page = 71 / PAGE;
                    assert_eq!(
                        game.entity_draw.tnt.inputs.pages[page].first_id,
                        Some(game.tnts[page * PAGE].id)
                    );
                    game.tnts[71].position.x += 15.5;
                    game.entity_draw.tnt.refresh_row(before, &game.tnts, 71);
                    let before = game.tnts.stamp();
                    // Reuse a slot with an unrelated entity number.
                    let original = game.tnts[71].id;
                    game.tnts[71].id = original.wrapping_add(90_000);
                    game.entity_draw.tnt.refresh_row(before, &game.tnts, 71);
                    assert_eq!(game.entity_draw.tnt.inputs.pages[page].first_id, None);
                    let before = game.tnts.stamp();
                    game.tnts[71].id = original;
                    game.entity_draw.tnt.refresh_row(before, &game.tnts, 71);
                    let before = game.tnts.stamp();
                    game.tnts[71].velocity.x += 1.25;
                    game.entity_draw
                        .tnt
                        .same_positions(before, game.tnts.stamp(), None);
                    let before = game.tnts.stamp();
                    game.tnts[71].fuse = 1;
                    game.entity_draw
                        .tnt
                        .same_positions(before, game.tnts.stamp(), Some((71, 1)));
                    assert_eq!(game.entity_draw.tnt.inputs.stamp, Some(game.tnts.stamp()));
                } else if alpha == 0.99999 {
                    // A write outside the packet path must invalidate all
                    // cached draws, even with another known edit after it.
                    game.tnts[73].position.z += 2000.0;
                    let before = game.tnts.stamp();
                    game.tnts[71].fuse = 77;
                    game.entity_draw
                        .tnt
                        .same_positions(before, game.tnts.stamp(), Some((71, 77)));
                    assert_ne!(game.entity_draw.tnt.inputs.stamp, Some(game.tnts.stamp()));
                }
            }
        });
    }
}
