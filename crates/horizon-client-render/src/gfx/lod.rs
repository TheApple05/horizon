//! Far meshes share the terrain arenas and passes, with their actual bounds
//! rather than the 16³ boxes used by the near-section residency walk.
use super::{Frustum, MeshRanges, Renderer, SectionGpu};
use crate::{
    fast_hash::{FxHashMap, FxHashSet},
    lod::{MAX_LEVEL, TileKey},
    mesher::SectionMesh,
};
use glam::{DVec3, Vec3};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Finished tile meshes not uploaded yet, the tiles they replace (removed
/// once every mesh is in) and the columns they leave out.
#[derive(Default)]
pub(super) struct Pending {
    meshes: FxHashMap<TileKey, SectionMesh>,
    /// The order they go up in: as handed over (`Lod::update`: finer tiles
    /// first, so no tile clipped around a finer one is drawn before it).
    order: VecDeque<TileKey>,
    /// True while the removed key still has a slot in `order`. A mesh
    /// arriving before that slot is consumed reuses its original priority.
    removed: FxHashMap<TileKey, bool>,
    cutout: Option<FxHashSet<(i32, i32)>>,
}

impl Pending {
    /// Takes in the next job, with the same result as applying both in
    /// turn: newer meshes replace waiting ones, tiles meshed again are not
    /// removed, and tiles removed now drop their waiting meshes.
    fn add(
        &mut self,
        meshes: Vec<(TileKey, SectionMesh)>,
        removed: Vec<TileKey>,
        cutout: Option<FxHashSet<(i32, i32)>>,
    ) {
        for (key, mesh) in meshes {
            let queued = self.removed.remove(&key).unwrap_or(false);
            if self.meshes.insert(key, mesh).is_none() && !queued {
                self.order.push_back(key);
            }
        }
        for key in removed {
            // Repeated removal leaves the original slot intact.
            let queued = self.meshes.remove(&key).is_some();
            self.removed.entry(key).or_insert(queued);
        }
        if cutout.is_some() {
            self.cutout = cutout;
        }
    }

    fn pop_mesh(&mut self) -> Option<(TileKey, SectionMesh)> {
        while let Some(key) = self.order.pop_front() {
            if let Some(mesh) = self.meshes.remove(&key) {
                return Some((key, mesh));
            }
            *self.removed.get_mut(&key).expect("removed tile") = false;
        }
        None
    }
}

// Clipping can remove a peak from the replacement. Keep the bounds of
// the mesh we actually draw until the handoff finishes.
struct StandIn {
    mesh: SectionGpu,
    bounds: Bounds,
    since: Option<Instant>,
}

pub(super) struct Tile {
    pub mesh: SectionGpu,
    bounds: Bounds,
    /// When it began to fade in; none while the rest of its job uploads.
    shown: Option<Instant>,
    /// When its replacements began to fade in; it goes once they have.
    dying: Option<Instant>,
    /// Dying with nothing to replace it (out of range): it fades out.
    alone: bool,
    /// Its mesh before near chunks took some of its columns, drawn in its
    /// place until they have faded in (from the job's end, the instant), so
    /// no hole shows through them.
    previous: Option<StandIn>,
    /// Its slot in occlusion culling's results (`cull::TILE`), kept while
    /// meshes of the same tile replace one another.
    pub cull_slot: u32,
}

/// How long a tile takes to fade in over the ones it replaces.
pub(super) const FADE: Duration = Duration::from_millis(600);

/// A tile or section fading in: 0 drawn whole, else 1 + `level` * 129 +
/// `shown`, `shown` 1 to 63 sixty-fourths of `FADE` (`fade_out_code`: 65 to
/// 128, fading out). Chunk by chunk (columns of its own grid, wider for
/// coarse tiles: 2^`level` blocks), each starting in turn over the first half
/// and fading over the second, as a fine ordered pattern fixed to the terrain
/// (terrain.wgsl's `faded`). It is drawn a hair toward the camera, the newest
/// most, over the solid tiles it replaces, which stay until it is whole
/// (`upload_lods`): no pixel fought over, no hole. None: nothing to draw yet.
pub(super) fn fade_code(shown: Option<Instant>, level: u8, now: Instant) -> Option<u32> {
    let faded = now.saturating_duration_since(shown?).as_secs_f32() / FADE.as_secs_f32();
    let shown = (faded * 64.0) as u32 + 1;
    Some(if shown >= 64 {
        0
    } else {
        1 + u32::from(level) * 129 + shown
    })
}
/// A section past the render distance that far terrain is coming in under:
/// whole, a fading-out code at its start (terrain.wgsl's `fade_depth` draws
/// leaving sections in front of far terrain).
pub(super) const HELD: u32 = 1 + 64;
/// `fade_code` for one leaving since `since`, chunk by chunk as it came, over
/// what stays behind it; once `FADE` has passed it draws nothing.
pub(super) fn fade_out_code(since: Instant, level: u8, now: Instant) -> u32 {
    let faded = now.saturating_duration_since(since).as_secs_f32() / FADE.as_secs_f32();
    1 + u32::from(level) * 129 + 64 + ((faded * 64.0) as u32 + 1).min(64)
}

#[derive(Clone, Copy)]
struct Bounds {
    min: Vec3,
    max: Vec3,
}

impl Bounds {
    fn mesh(mesh: &SectionMesh) -> Option<Self> {
        let [min, max] = mesh.bounds?;
        Some(Self { min, max })
    }

    /// In view: the plan alone decides which tiles are in range (a circle),
    /// so a tile leaving it fades out (`upload_lods`). Cut here at the range,
    /// tiles popped out as the player moved, before the plan dropped them.
    fn visible(self, origin: DVec3, frustum: &Frustum) -> Option<u64> {
        let min = origin + self.min.as_dvec3();
        let max = origin + self.max.as_dvec3();
        if !frustum.intersects(min.as_vec3(), max.as_vec3()) {
            return None;
        }
        Some(((min + max) * 0.5).length_squared().to_bits())
    }
}

/// A tile's instance: like a section's, with the UV step of merged faces.
/// A fading tile's step is negated past its `fade_code`, which the shaders
/// read back as the whole part (they take the step as `fract(abs(w))`).
pub(super) fn instance(origin: [f32; 3], fade: u32) -> [f32; 4] {
    let step = 1.0 / crate::mesher::TILED_UV_STEPS;
    [
        origin[0],
        origin[1],
        origin[2],
        if fade == 0 {
            step
        } else {
            -(fade as f32 + step)
        },
    ]
}

pub(super) struct Visible {
    pub key: TileKey,
    pub distance: u64,
    pub origin: [f32; 3],
    pub fade: u32,
    /// Replaced, standing until its replacements are whole: its water goes
    /// after theirs (`Renderer::render`'s water tiers), so depth leaves it only
    /// where they have none yet.
    pub old: bool,
}

impl Tile {
    /// The mesh drawn this frame: the previous one while it stands in.
    pub fn drawn(&self) -> &SectionGpu {
        self.previous.as_ref().map_or(&self.mesh, |old| &old.mesh)
    }
    pub fn drawn_mut(&mut self) -> &mut SectionGpu {
        match &mut self.previous {
            Some(old) => &mut old.mesh,
            None => &mut self.mesh,
        }
    }
    /// The box occlusion culling tests (`cull::Cull`), around its origin: its
    /// mesh's bounds grown by a block, while that mesh is the one drawn
    /// whole (no stand-in, no fade). A fading tile's dither moves its depth
    /// toward the camera (terrain.wgsl's `fade_depth`), out of the box.
    pub fn cull_bounds(&self, fade: u32) -> Option<[[f32; 3]; 2]> {
        (fade == 0 && self.previous.is_none()).then(|| {
            [
                (self.bounds.min - 1.0).to_array(),
                (self.bounds.max + 1.0).to_array(),
            ]
        })
    }
    // The mesh chosen for drawing is only one of the allocations kept live.
    fn resident_meshes(&self) -> impl Iterator<Item = &SectionGpu> {
        std::iter::once(&self.mesh).chain(self.previous.as_ref().map(|old| &old.mesh))
    }

    pub(super) fn vertex_bytes(&self) -> u64 {
        self.resident_meshes().map(SectionGpu::vertex_bytes).sum()
    }

    pub(super) fn animated_layer_bytes(&self) -> usize {
        self.resident_meshes()
            .map(SectionGpu::animated_layer_bytes)
            .sum()
    }

    /// Both meshes it holds in the arena: its own and the stand-in, if any.
    pub fn meshes_mut(&mut self) -> impl Iterator<Item = &mut SectionGpu> {
        std::iter::once(&mut self.mesh).chain(self.previous.as_mut().map(|old| &mut old.mesh))
    }
    pub fn visible(
        &self,
        key: TileKey,
        camera: DVec3,
        frustum: &Frustum,
        now: Instant,
    ) -> Option<Visible> {
        let fade = match self.dying {
            Some(since) if self.alone => fade_out_code(since, key.level, now),
            _ => fade_code(self.shown, key.level, now)?,
        };
        let origin = DVec3::from(key.origin().map(f64::from)) - camera;
        let bounds = self.previous.as_ref().map_or(self.bounds, |old| old.bounds);
        Some(Visible {
            key,
            distance: bounds.visible(origin, frustum)?,
            origin: origin.as_vec3().to_array(),
            fade,
            old: self.dying.is_some() || self.previous.is_some(),
        })
    }
}

/// Oldest scheduled fade. Replacing an individual tile can leave an
/// earlier date here, causing one extra sweep, never a late release.
#[derive(Default)]
struct Expiry(Option<Instant>);

impl Expiry {
    fn watch(&mut self, since: Instant) {
        if self.0.is_none_or(|first| since < first) {
            self.0 = Some(since);
        }
    }

    fn due(&mut self, now: Instant) -> bool {
        self.0
            .take_if(|first| now.saturating_duration_since(*first) >= FADE)
            .is_some()
    }

    fn expired(&mut self, now: Instant, since: Instant) -> bool {
        if now.saturating_duration_since(since) >= FADE {
            return true;
        }
        self.watch(since);
        false
    }
}

#[derive(Default)]
pub(super) struct Retirements {
    tiles: Expiry,
    previous: Expiry,
}

impl TileKey {
    /// Check four cutout columns at a time. The low `level` bits
    /// choose a chunk within a tile. All higher bits must match.
    fn covers_any(self, columns: &[(i32, i32)]) -> bool {
        let (groups, tail) = columns.as_chunks::<4>();
        let x = self.x << self.level;
        let z = self.z << self.level;
        for group in groups {
            let mut found = false;
            for &(cx, cz) in group {
                found |= ((cx ^ x) | (cz ^ z)) >> self.level == 0;
            }
            if found {
                return true;
            }
        }
        tail.iter().any(|&column| self.covers_chunk(column))
    }
}

impl Renderer {
    /// Meshes awaiting upload, transitioning tiles and near sections (each
    /// counted once), and whether a job still has to publish its handoff.
    /// These are CPU-side diagnostics, independent of GPU fences.
    pub fn lod_backlog(&self) -> (usize, usize, bool) {
        let now = Instant::now();
        let fading = |since| now.saturating_duration_since(since) < FADE;
        let mut transitions = self
            .lods
            .values()
            .filter(|tile| {
                tile.dying.is_some() || tile.previous.is_some() || tile.shown.is_none_or(fading)
            })
            .count();
        if self.sections_fading_over_lods(now) {
            let in_flight = |section: &SectionGpu| {
                section.leaving.is_some() || section.fading.is_some_and(fading)
            };
            transitions += self
                .sections
                .values()
                .filter(|section| in_flight(section))
                .count();
            // A held section can still be fading in when the player turns.
            transitions += self
                .lod_retiring
                .iter()
                .filter(|&&key| self.sections.find(key).is_some_and(|s| !in_flight(s)))
                .count();
        }
        (
            self.lod_pending.as_ref().map_or(0, |p| p.meshes.len()),
            transitions,
            self.lod_pending.is_some(),
        )
    }

    /// A tile meshed again (finer detail) takes its place at once, but for
    /// one meshed around near chunks or finer tiles that are new (`keep`):
    /// its old mesh stands in while they fade in. A new one waits for the rest of its job
    /// (`upload_lods`), then fades in.
    /// Failed allocations leave the previous tile in place. Queued jobs retry.
    pub fn upload_lod(&mut self, key: TileKey, mesh: &SectionMesh, keep: bool) {
        self.try_upload_lod(key, mesh, keep);
    }

    // An empty tile or one without bounds intentionally clears its
    // geometry. A failed allocation leaves the old tile drawable instead.
    fn try_upload_lod(&mut self, key: TileKey, mesh: &SectionMesh, keep: bool) -> bool {
        let bounds =
            Bounds::mesh(mesh).filter(|_| mesh.solid.len() >= 4 || mesh.translucent.len() >= 4);
        let old = self.lods.remove(&key);
        let mut uploaded = None;
        if bounds.is_some() {
            let ready = match &old {
                // This tile's current mesh will be released below. Prepare
                // its replacement before returning any of its ranges.
                Some(tile) if !keep || tile.previous.is_some() || tile.dying.is_some() => {
                    self.prepare_replacement(&tile.mesh, mesh)
                }
                _ => {
                    uploaded = self.upload_mesh(mesh, MeshRanges::default());
                    uploaded.is_some()
                }
            };
            if !ready {
                if let Some(tile) = old {
                    self.lods.insert(key, tile);
                }
                return false;
            }
        }
        let old_slot = old.as_ref().map(|tile| tile.cull_slot);
        let mut ranges = MeshRanges::default();
        let (shown, previous) = match old {
            Some(old) if old.dying.is_none() => match old.previous {
                Some(previous) => {
                    ranges = self.detach_mesh(old.mesh);
                    (old.shown, Some(previous))
                }
                None if keep => (
                    old.shown,
                    Some(StandIn {
                        mesh: old.mesh,
                        bounds: old.bounds,
                        since: None,
                    }),
                ),
                None => {
                    ranges = self.detach_mesh(old.mesh);
                    (old.shown, None)
                }
            },
            Some(old) => {
                self.release_tile(old);
                (None, None)
            }
            None => (None, None),
        };
        if let Some(copies) = &mut self.capture_copies {
            copies.tile(key, mesh);
        }
        match bounds {
            Some(bounds) => {
                let mesh = uploaded.unwrap_or_else(|| {
                    self.upload_mesh(mesh, ranges)
                        .expect("prepared replacement")
                });
                let cull_slot = old_slot.unwrap_or_else(|| {
                    self.lod_cull_free.pop().unwrap_or_else(|| {
                        self.lod_cull_next += 1;
                        self.lod_cull_next - 1
                    })
                });
                self.lods.insert(
                    key,
                    Tile {
                        mesh,
                        bounds,
                        shown,
                        dying: None,
                        alone: false,
                        previous,
                        cull_slot,
                    },
                );
            }
            None => {
                self.release_ranges(ranges);
                if let Some(previous) = previous {
                    self.release_mesh(previous.mesh);
                }
                self.lod_cull_free.extend(old_slot);
            }
        }
        true
    }

    fn release_tile(&mut self, tile: Tile) {
        self.release_mesh(tile.mesh);
        if let Some(previous) = tile.previous {
            self.release_mesh(previous.mesh);
        }
    }

    pub fn remove_lod(&mut self, key: TileKey) {
        if let Some(copies) = &mut self.capture_copies {
            copies.forget_tile(key);
        }
        if let Some(tile) = self.lods.remove(&key) {
            self.lod_cull_free.push(tile.cull_slot);
            self.release_tile(tile);
        }
    }

    pub fn clear_lods(&mut self) {
        if let Some(copies) = &mut self.capture_copies {
            copies.clear_tiles();
        }
        self.lod_pending = None;
        self.lod_retirements = Default::default();
        // No far terrain left to fade out over.
        for (key, since) in std::mem::take(&mut self.lod_leaving) {
            if self
                .sections
                .find(key)
                .is_some_and(|s| s.leaving == Some(since))
            {
                self.release_section(key);
            }
        }
        for (_, tile) in std::mem::take(&mut self.lods) {
            self.release_tile(tile);
        }
        self.lod_cull_free.clear();
        self.lod_cull_next = 0;
        self.set_lod_cutout(Default::default());
    }

    /// Queues a finished mesh job (`Lod::update`, `Lod::removed`,
    /// `Lod::take_cutout`) for `upload_lods`, joining one still uploading
    /// (`Pending::add`).
    pub fn queue_lods(
        &mut self,
        meshes: Vec<(TileKey, SectionMesh)>,
        removed: Vec<TileKey>,
        cutout: Option<FxHashSet<(i32, i32)>>,
    ) {
        if meshes.is_empty() && removed.is_empty() && cutout.is_none() {
            return;
        }
        self.lod_pending
            .get_or_insert_default()
            .add(meshes, removed, cutout);
    }

    fn retire_lods(&mut self, now: Instant) {
        if self.lod_retirements.tiles.due(now) {
            let faded: Vec<_> = self
                .lods
                .iter()
                .filter(|(_, tile)| {
                    tile.dying
                        .is_some_and(|d| self.lod_retirements.tiles.expired(now, d))
                })
                .map(|(&key, _)| key)
                .collect();
            for key in faded {
                self.remove_lod(key);
            }
        }
        if self.lod_retirements.previous.due(now) {
            let stood_in: Vec<_> = self
                .lods
                .values_mut()
                .filter_map(|tile| match tile.previous {
                    Some(StandIn {
                        since: Some(since), ..
                    }) if self.lod_retirements.previous.expired(now, since) => tile.previous.take(),
                    _ => None,
                })
                .collect();
            for previous in stood_in {
                self.release_mesh(previous.mesh);
            }
        }
    }

    /// Uploads queued tile meshes for about `budget` (at least one), then,
    /// once all are in, fades them in over the tiles they replace.
    pub fn upload_lods(&mut self, budget: Duration) {
        let start = Instant::now();
        if self.lod_pending.is_some() {
            // Far tiles fill the arenas too: large translucent pages wait for them.
            self.shrink_gate.wait(start, super::SHRINK_SETTLE);
        }
        self.release_left(start);
        self.retire_lods(start);
        if self.lod_pending.is_none() {
            return;
        }
        // The columns near chunks take in this job, and the tiles holding the
        // job's new finer ones: a tile meshed again around them keeps its
        // old mesh until they are in, so no hole shows through them.
        let mut around_new = FxHashSet::default();
        let new = self
            .lod_pending
            .iter()
            .flat_map(|pending| pending.meshes.keys())
            .filter(|key| !self.lods.contains_key(key))
            .chain(
                self.lods
                    .iter()
                    .filter(|(_, tile)| tile.shown.is_none())
                    .map(|(key, _)| key),
            );
        for &key in new {
            let mut key = key;
            while key.level < MAX_LEVEL && around_new.insert(key.parent()) {
                key = key.parent();
            }
        }
        let taken: Vec<_> = self
            .lod_pending
            .iter()
            .flat_map(|pending| pending.cutout.iter().flatten())
            .filter(|column| !self.lod_cutout.contains(column))
            .copied()
            .collect();
        while let Some(pending) = &mut self.lod_pending {
            let Some((key, mesh)) = pending.pop_mesh() else {
                let pending = self.lod_pending.take().expect("pending tiles");
                // A tile fades in over the ones it replaces. One over nothing
                // shows whole: its hidden chunks would open holes to the sky
                // or the sea bed (dark patches, as far terrain first loads).
                let replaced: FxHashSet<TileKey> = pending
                    .removed
                    .keys()
                    .copied()
                    .filter(|key| self.lods.contains_key(key))
                    .collect();
                let mut above_replaced = FxHashSet::default();
                for &key in &replaced {
                    let mut key = key;
                    while key.level < MAX_LEVEL && above_replaced.insert(key.parent()) {
                        key = key.parent();
                    }
                }
                let over_replaced = |key: TileKey| {
                    let mut ancestor = key;
                    replaced.contains(&key)
                        || above_replaced.contains(&key)
                        || (key.level..MAX_LEVEL).any(|_| {
                            ancestor = ancestor.parent();
                            replaced.contains(&ancestor)
                        })
                };
                // A removed tile no new tile overlaps, and no near chunk takes
                // a column of, leaves the plan (out of range): it fades out.
                // Over near chunks fading in it stays whole: two patterns
                // fading at once left holes between them.
                // Two tiles overlap when one is the other or its ancestor:
                // `kept` holds the new tiles and the near chunks' columns
                // (level 0), `above` their ancestors.
                let mut kept: FxHashSet<TileKey> = self
                    .lods
                    .iter()
                    .filter(|(_, tile)| tile.shown.is_none())
                    .map(|(&key, _)| key)
                    .collect();
                let cut = pending.cutout.as_ref().unwrap_or(&self.lod_cutout);
                kept.extend(cut.iter().map(|&(x, z)| TileKey { x, z, level: 0 }));
                let mut above = FxHashSet::default();
                for &key in &kept {
                    let mut key = key;
                    while key.level < MAX_LEVEL && above.insert(key.parent()) {
                        key = key.parent();
                    }
                }
                let alone = |key: TileKey| {
                    let mut ancestor = key;
                    !kept.contains(&key)
                        && !above.contains(&key)
                        && !(key.level..MAX_LEVEL).any(|_| {
                            ancestor = ancestor.parent();
                            kept.contains(&ancestor)
                        })
                };
                let whole = start.checked_sub(FADE).unwrap_or(start);
                for (&key, tile) in &mut self.lods {
                    if tile.shown.is_none() {
                        tile.shown = Some(if over_replaced(key) { start } else { whole });
                    }
                    if let Some(previous) = &mut tile.previous {
                        self.lod_retirements
                            .previous
                            .watch(*previous.since.get_or_insert(start));
                    }
                }
                for key in pending.removed.into_keys() {
                    let alone = alone(key);
                    if let Some(tile) = self.lods.get_mut(&key)
                        && tile.dying.is_none()
                    {
                        tile.dying = Some(start);
                        self.lod_retirements.tiles.watch(start);
                        tile.alone = alone;
                    }
                }
                if let Some(cutout) = pending.cutout {
                    self.set_lod_cutout(cutout);
                }
                return;
            };
            let keep = mesh.keep || around_new.contains(&key) || key.covers_any(&taken);
            if !self.try_upload_lod(key, &mesh, keep) {
                // Give other uploads a turn before this retry. Never publish
                // the removals and cutout until all replacements are ready.
                let pending = self.lod_pending.as_mut().expect("pending tiles");
                pending.meshes.insert(key, mesh);
                pending.order.push_back(key);
                return;
            }
            if start.elapsed() >= budget {
                return;
            }
        }
    }

    /// The tiles drawn for good, not fading out (`render-capture`).
    pub(super) fn standing_lods(&self) -> FxHashSet<TileKey> {
        self.lods
            .iter()
            .filter(|(_, tile)| tile.dying.is_none())
            .map(|(&key, _)| key)
            .collect()
    }

    /// The chunk columns the resident tiles now leave out (`Lod::take_cutout`).
    /// Removed sections they no longer leave out are released.
    pub fn set_lod_cutout(&mut self, cutout: crate::fast_hash::FxHashSet<(i32, i32)>) {
        self.lod_cutout = cutout;
        let released: Vec<_> = self
            .lod_retiring
            .iter()
            .copied()
            .filter(|key| !self.lod_cutout.contains(&(key.0, key.2)))
            .collect();
        for key in released {
            self.lod_retiring.remove(&key);
            self.leave_section(key);
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod pressure;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesher::TerrainVertex;

    #[test]
    fn a_cutout_can_cover_any_position_or_only_miss_the_tile() {
        for level in 0..=MAX_LEVEL {
            let side = 1 << level;
            for x in [i32::MIN / (16 * side), -1, 0, i32::MAX / (16 * side)] {
                let key = TileKey { x, z: -1, level };
                let last = (x + 1) * side - 1;
                let miss = (last, 0);
                let mut columns = [miss; 17];
                for len in 0..=columns.len() {
                    assert!(!key.covers_any(&columns[..len]));
                    for index in 0..len {
                        columns[index] = (last, -1);
                        assert!(key.covers_any(&columns[..len]));
                        columns[index] = (last + 1, -1);
                        assert!(!key.covers_any(&columns[..len]));
                        columns[index] = miss;
                    }
                }
            }
        }
    }

    #[test]
    fn a_sweep_rearms_for_the_earliest_remaining_fade() {
        let start = Instant::now();
        let tick = Duration::from_nanos(1);
        let end = start + FADE;
        let mut expiry = Expiry::default();
        assert!(!expiry.due(end));
        expiry.watch(start + 2 * tick);
        expiry.watch(start);
        expiry.watch(start + tick);
        assert!(!expiry.due(end - tick));
        assert!(expiry.due(end));
        assert!(!expiry.expired(end, start + 2 * tick));
        assert!(expiry.expired(end, start));
        assert!(!expiry.expired(end, start + tick));
        assert!(!expiry.due(end));
        assert!(expiry.due(end + tick));
        assert!(expiry.expired(end + tick, start + tick));
        assert!(!expiry.expired(end + tick, start + 2 * tick));
        assert!(expiry.due(end + 2 * tick));
        assert!(expiry.expired(end + 2 * tick, start + 2 * tick));
        assert!(!expiry.due(end + FADE));
    }

    #[test]
    fn both_generations_occupy_memory_until_the_stand_in_is_released() {
        use super::super::tests::section;
        let mut current = section(3, 2, None);
        current.animated_layers = vec![2, 4].into_boxed_slice();
        let mut old = section(9, 1, None);
        old.packed = true;
        old.solid_slots = 11;
        old.animated_layers = vec![4, 6, 8].into_boxed_slice();
        let mut tile = Tile {
            mesh: current,
            bounds: Bounds {
                min: Vec3::ZERO,
                max: Vec3::ONE,
            },
            shown: None,
            dying: None,
            alone: false,
            previous: Some(StandIn {
                mesh: old,
                bounds: Bounds {
                    min: Vec3::ZERO,
                    max: Vec3::ONE,
                },
                since: None,
            }),
            cull_slot: 0,
        };
        // 12 solid and 8 water slots plus the old 11 packed and 4 water.
        // Each generation owns its own boxed list, including shared layer 4.
        let stride = std::mem::size_of::<TerrainVertex>() as u64;
        for since in [None, Some(Instant::now())] {
            tile.previous.as_mut().unwrap().since = since;
            assert_eq!(tile.drawn().solid, 9);
            assert_eq!(tile.vertex_bytes(), 35 * stride);
            assert_eq!(tile.animated_layer_bytes(), 10);
        }
        tile.previous.take();
        assert_eq!(tile.drawn().solid, 3);
        assert_eq!(tile.vertex_bytes(), 20 * stride);
        assert_eq!(tile.animated_layer_bytes(), 4);
    }

    #[test]
    fn a_stand_in_stays_visible_above_its_clipped_replacement_until_release() {
        use super::super::tests::section;
        let start = Instant::now();
        let key = TileKey {
            x: 0,
            z: 0,
            level: 0,
        };
        let camera = DVec3::new(8.0, 100.0, -16.0);
        let view = Frustum {
            planes: super::super::frustum(
                super::super::world_projection(70.0, 16.0 / 9.0, 8192.0)
                    * crate::camera::view_matrix(0.0, 0.0),
            ),
        };
        let high = Bounds {
            min: Vec3::ZERO,
            max: Vec3::new(16.0, 100.0, 16.0),
        };
        let low = Bounds {
            max: Vec3::new(16.0, 8.0, 16.0),
            ..high
        };
        let expected = high.visible(-camera, &view).expect("old peak in view");
        assert!(low.visible(-camera, &view).is_none());
        let mut tile = Tile {
            mesh: section(1, 0, None),
            bounds: low,
            shown: Some(start),
            dying: None,
            alone: false,
            previous: Some(StandIn {
                mesh: section(2, 0, None),
                bounds: high,
                since: None,
            }),
            cull_slot: 0,
        };
        let handoff = start + FADE;
        for since in [None, Some(handoff)] {
            tile.previous.as_mut().unwrap().since = since;
            assert_eq!(tile.drawn().solid, 2);
            let visible = tile.visible(key, camera, &view, handoff + FADE / 2);
            assert_eq!(visible.map(|v| v.distance), Some(expected));
        }
        tile.previous.take();
        assert_eq!(tile.drawn().solid, 1);
        assert!(tile.visible(key, camera, &view, handoff + FADE).is_none());
    }

    #[test]
    fn tiles_fade_in_on_their_own_grid() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        // terrain.wgsl's `faded` reads the level and sixty-fourths back.
        let decode = |code: u32| ((code - 1) / 129, (code - 1) % 129);
        assert_eq!(fade_code(None, 0, at(0)), None, "waits for its job");
        assert_eq!(fade_code(Some(start), 3, at(0)).map(decode), Some((3, 1)));
        let mut last = 0;
        for ms in [0, 100, 300, 500, 590] {
            let (level, shown) = decode(fade_code(Some(start), 10, at(ms)).unwrap());
            assert_eq!(level, 10);
            assert!(shown > last && shown < 64, "{shown} at {ms} ms");
            last = shown;
        }
        assert_eq!(fade_code(Some(start), 10, at(600)), Some(0), "whole");
        // Fading out: 65 to 128, then nothing drawn (128) until released.
        let mut last = 64;
        for ms in [0, 100, 300, 500, 590] {
            let (level, out) = decode(fade_out_code(start, 3, at(ms)));
            assert_eq!(level, 3);
            assert!(out > last && out < 128, "{out} at {ms} ms");
            last = out;
        }
        assert_eq!(decode(fade_out_code(start, 3, at(700))), (3, 128));
        // A section's largest code keeps its UV step exact (terrain_uv).
        let w = 129.0f32 + 1.0 / 32768.0;
        assert_eq!(w.fract(), 1.0 / 32768.0);
    }

    #[test]
    fn joined_jobs_apply_as_if_in_turn() {
        let key = |x| TileKey { x, z: 0, level: 0 };
        let mut pending = Pending::default();
        // The first job meshes 1 and 2 and retires 3 and 4.
        pending.add(
            vec![
                (key(1), SectionMesh::default()),
                (key(2), SectionMesh::default()),
            ],
            vec![key(3), key(4)],
            Some([(0, 0)].into_iter().collect()),
        );
        // The second meshes 3 again and retires 2.
        pending.add(vec![(key(3), SectionMesh::default())], vec![key(2)], None);
        let mut meshes: Vec<_> = pending.meshes.keys().map(|k| k.x).collect();
        meshes.sort_unstable();
        let mut removed: Vec<_> = pending.removed.keys().map(|k| k.x).collect();
        removed.sort_unstable();
        assert_eq!((meshes, removed), (vec![1, 3], vec![2, 4]));
        assert!(pending.cutout.as_ref().is_some_and(|c| c.contains(&(0, 0))));
        // They go up in the order handed over, each once.
        pending.add(vec![(key(1), SectionMesh::default())], vec![], None);
        let order: Vec<_> = pending
            .order
            .iter()
            .filter(|k| pending.meshes.contains_key(k))
            .map(|k| k.x)
            .collect();
        assert_eq!(order, [1, 3]);
    }

    #[test]
    fn repeated_replacement_uses_one_upload_slot_and_keeps_the_latest_mesh() {
        let a = TileKey {
            x: 1,
            z: 0,
            level: 0,
        };
        let b = TileKey { x: 2, ..a };
        let mut job = Pending::default();
        job.add(
            vec![(a, SectionMesh::default()), (b, SectionMesh::default())],
            vec![],
            None,
        );
        for i in 0..1024 {
            job.add(vec![], vec![a, a], None);
            let mesh = SectionMesh {
                keep: i == 1023,
                ..Default::default()
            };
            job.add(vec![(a, mesh)], vec![], None);
        }
        assert_eq!(job.order.len(), 2);
        let (first, mesh) = job.pop_mesh().unwrap();
        assert_eq!(first, a);
        assert!(mesh.keep);
        assert_eq!(job.pop_mesh().unwrap().0, b);
        assert!(job.pop_mesh().is_none() && job.removed.is_empty());
    }

    #[test]
    fn removed_tile_queued_after_its_slot_was_skipped_goes_to_the_back() {
        let key = |x| TileKey { x, z: 0, level: 0 };
        let mut job = Pending::default();
        job.add(
            (0..3).map(|x| (key(x), SectionMesh::default())).collect(),
            vec![key(0)],
            None,
        );
        assert_eq!(job.pop_mesh().unwrap().0, key(1));
        job.add(vec![(key(0), SectionMesh::default())], vec![], None);
        assert_eq!(job.pop_mesh().unwrap().0, key(2));
        assert_eq!(job.pop_mesh().unwrap().0, key(0));
        assert!(job.pop_mesh().is_none() && job.meshes.is_empty());
    }

    #[test]
    fn large_tile_bounds_include_water_and_do_not_cull_by_origin() {
        let vertex = |pos| TerrainVertex::tiled(pos, [0.0; 2], 0, 0, 0);
        let mesh = SectionMesh {
            solid: vec![vertex([0.0, -64.0, 0.0]), vertex([1024.0, 100.0, 1024.0])],
            translucent: vec![vertex([512.0, 120.0, 512.0])],
            bounds: Some([Vec3::new(0.0, -64.0, 0.0), Vec3::new(1024.0, 120.0, 1024.0)]),
            ..Default::default()
        };
        let bounds = Bounds::mesh(&mesh).unwrap();
        assert_eq!(bounds.min, Vec3::new(0.0, -64.0, 0.0));
        assert_eq!(bounds.max, Vec3::new(1024.0, 120.0, 1024.0));
        let view = Frustum {
            planes: super::super::frustum(
                super::super::world_projection(70.0, 16.0 / 9.0, 8192.0)
                    * crate::camera::view_matrix(0.0, 0.0),
            ),
        };
        // The tile origin is far behind, but its far edge reaches the camera.
        // Negative world origins therefore remain visible.
        assert!(
            bounds
                .visible(DVec3::new(-1000.0, -80.0, -512.0), &view)
                .is_some()
        );
        // Wholly behind the camera: out of view.
        assert!(
            bounds
                .visible(DVec3::new(-512.0, -80.0, -2000.0), &view)
                .is_none()
        );
        assert!(Bounds::mesh(&SectionMesh::default()).is_none());
    }
}
