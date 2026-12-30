//! Mob models posed on the GPU (`gfx::entity_skin`): the store of models
//! uploaded once, and the walk that turns one `render::draw` into the parts'
//! matrices and jobs the shader expands into the very vertices `draw` would
//! push, in its order.
//!
//! A model takes this path only when every polygon faces an axis: the
//! normal matrix times an axis is one of its columns, exactly, so the shader's
//! packed normals are the CPU's to the bit. Positions and UVs are the same
//! sums in the same order (`Mat4::transform_point3`).

use super::{ModelNormals, Part, anim::Poses};
use crate::fast_hash::FxHashMap;
use crate::gfx::entity_skin::{SkinFrame, SkinJob, SkinPart, SkinVertex};
use horizon_assets::item_bake::BakedItemModel;
use std::sync::Arc;

mod creeper;

/// Unique ID for each [`Stored`] model's precomputed pose table.
static NEXT_STORED_TABLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A stored model: where its vertices start, and per part (pre-order) its
/// own vertices and the end of its subtree, for the walk.
struct Stored {
    first: u32,
    creeper: Option<Box<creeper::Rig>>,
    table_id: u64,
    parts: Vec<StoredPart>,
    /// First right and left arms in draw order and their parent parts.
    arms: [Option<(u32, u32)>; 2],
    /// Deduplicated `putIfAbsent` pose table for `Poses::reset_from_table`.
    default_keys: Vec<u64>,
    default_poses: Vec<[f32; 9]>,
    /// The model's bounds in its parts' own space, per part: precomputed
    /// `(center, half_extent)` of its own vertices (none: no polygons).
    bounds: Vec<Option<(glam::Vec3, glam::Vec3)>>,
    /// The model's render type culls back faces (the bat, the baby turtle).
    cull: bool,
}

#[derive(Clone, Copy)]
struct StoredPart {
    /// The part's first vertex, from the model's.
    first: u32,
    count: u32,
    /// One past the last part of its subtree.
    end: u32,
    /// Precomputed `anim::key(&part.name)` for zero-hash fallback lookups.
    key: u64,
    /// Slot index inside `Stored::default_keys` / `default_poses` (for direct O(1) lookup).
    slot: u16,
    /// Part's rest pose (`part.pose`).
    pose: [f32; 9],
}

/// The models on the GPU, by the `Arc` they are drawn from. An entry holds
/// its `Arc`, so the address is never reused while stored; models no one
/// else holds any more are dropped by `begin`.
#[derive(Default)]
pub struct SkinModels {
    stored: FxHashMap<usize, (Arc<Part>, Option<Stored>)>,
    rotations: Rotations,
    rotation_cache_disabled: bool,
    /// Item models, the same way (`item_render::ItemRenderState::submit_skinned`),
    /// paired with a cached translucency bit once checked.
    items: FxHashMap<usize, (Arc<BakedItemModel>, Option<(StoredItem, Option<bool>)>)>,
    vertices: u32,
    /// Whether the layers improved transparency would draw in its stages are
    /// posed here too (`gfx::Renderer::skins_tagged`; set each frame): the eyes
    /// render type's (spiders', endermen's...) as [`SkinJob::FLAT_MODEL`] draws, and
    /// `entityTranslucent` layers (a horse's markings, a slime's outer cube).
    pub tagged: bool,
    /// Plain world frames without hooks or retained poses.
    pub creeper_poses: bool,
    /// Counts the store's restarts: draws kept from before one point at
    /// vertices that are gone.
    generation: u32,
}

/// A stored item model: its quads' vertices in order, by runs of quads that
/// share a sprite and a tint, and its bounds.
pub struct StoredItem {
    pub runs: Vec<ItemRun>,
    pub bounds: (glam::Vec3, glam::Vec3),
}

/// Consecutive quads of an item model with one sprite and tint index.
pub struct ItemRun {
    /// The run's first vertex in the store, and its vertex count.
    pub first: u32,
    pub count: u32,
    /// Its first quad in the model.
    pub quad: usize,
    pub tint_index: i32,
}

/// Models whose store would grow past this restart it (a pack reload's
/// models pile up otherwise).
const STORE_LIMIT: u32 = 4 << 20;

/// Local rotations repeat across bones, entities and frames. Exact input bits
/// keep signed zero and animation precision; collisions only replace an entry.
/// Slots start pre-filled with the valid identity rotation `[0; 3]`, removing
/// `Option` tags and avoiding sentinel collisions.
pub(crate) struct Rotations(Box<[Rotation; 256]>);

#[derive(Clone, Copy)]
struct Rotation {
    key: [u32; 3],
    matrix: glam::Mat4,
    normal: glam::Mat3,
}

impl Default for Rotations {
    fn default() -> Self {
        Self(Box::new(
            [Rotation {
                key: [0; 3],
                matrix: glam::Mat4::IDENTITY,
                normal: glam::Mat3::IDENTITY,
            }; 256],
        ))
    }
}

impl Rotations {
    #[inline]
    fn get(&mut self, p: [f32; 9]) -> &Rotation {
        let key = [p[3].to_bits(), p[4].to_bits(), p[5].to_bits()];
        // Mix each angle with a distinct odd constant so mirrored limb poses
        // (opposite signs) spread across buckets without FxHasher loop overhead.
        let h = key[0].wrapping_mul(0x9E37_79B1)
            ^ key[1].wrapping_mul(0x85EB_CA77)
            ^ key[2].wrapping_mul(0xC2B2_AE3D);
        let index = ((h ^ (h >> 16)) as usize) & 255;
        let slot = &mut self.0[index];
        if slot.key != key {
            *slot = Rotation {
                key,
                matrix: glam::Mat4::from_quat(glam::Quat::from_euler(
                    glam::EulerRot::ZYX,
                    p[5],
                    p[4],
                    p[3],
                )),
                normal: ModelNormals::rotation(p[3], p[4], p[5]),
            };
        }
        slot
    }
}

impl SkinModels {
    /// Select the original per-part rotation arithmetic when reuse is disabled.
    /// The caller can change this between frames without rebuilding the model store.
    pub fn set_rotation_cache_enabled(&mut self, enabled: bool) {
        self.rotation_cache_disabled = !enabled;
    }

    /// Starts a frame: drops the models nothing else holds (their vertices
    /// stay in the store until it restarts), restarts the store when it grew
    /// too large or the renderer's (`stored`, its size) is out of step.
    pub fn begin(&mut self, frame: &mut SkinFrame, stored: u32) {
        if self.vertices > STORE_LIMIT || stored + frame.new_model.len() as u32 != self.vertices {
            self.restart(frame);
        }
        self.stored
            .retain(|_, (model, _)| Arc::strong_count(model) > 1);
        self.items
            .retain(|_, (model, _)| Arc::strong_count(model) > 1);
        frame.clear_draws();
    }

    pub fn restart(&mut self, frame: &mut SkinFrame) {
        self.stored.clear();
        self.items.clear();
        self.vertices = 0;
        self.generation += 1;
        frame.new_model.clear();
        frame.base = 0;
        frame.reset = true;
    }

    /// Stores a fixed mesh (an item frame's model): its first vertex and count, good until
    /// [`Self::generation`] changes.
    pub fn append(
        &mut self,
        frame: &mut SkinFrame,
        vertices: impl IntoIterator<Item = SkinVertex>,
    ) -> (u32, u32) {
        let (first, before) = (self.vertices, frame.new_model.len());
        frame.new_model.extend(vertices);
        let count = (frame.new_model.len() - before) as u32;
        self.vertices += count;
        (first, count)
    }

    /// Changes when the store restarts, which [`Retained`] draws don't outlive.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Returns the precomputed `Poses` reset table for `model` when it is
    /// already stored on the GPU, avoiding tree traversal and part-name hashing.
    #[inline]
    pub(crate) fn cached_default_poses(
        &self,
        model: &Arc<Part>,
    ) -> Option<(u64, &[u64], &[[f32; 9]])> {
        let key = Arc::as_ptr(model) as usize;
        let (_, stored) = self.stored.get(&key)?;
        let stored = stored.as_ref()?;
        Some((stored.table_id, &stored.default_keys, &stored.default_poses))
    }

    fn entry(
        &mut self,
        model: &Arc<Part>,
        frame: &mut SkinFrame,
    ) -> Option<(&Stored, &mut Rotations)> {
        let key = Arc::as_ptr(model) as usize;
        let vertices = &mut self.vertices;
        let (_, stored) = self.stored.entry(key).or_insert_with(|| {
            // The renderer appends `new_model` to its store in order, so a
            // model's first vertex is the store's size when it is added.
            let before = frame.new_model.len();
            let stored = flatten(model, *vertices, &mut frame.new_model);
            *vertices += (frame.new_model.len() - before) as u32;
            (model.clone(), stored)
        });
        Some((stored.as_ref()?, &mut self.rotations))
    }

    /// An item model's runs, stored on first sight; `None` when it has no
    /// quads, or one that glows (`light_emission`) or is forced translucent.
    pub fn item(
        &mut self,
        model: &Arc<BakedItemModel>,
        frame: &mut SkinFrame,
    ) -> Option<&StoredItem> {
        let key = Arc::as_ptr(model) as usize;
        let vertices = &mut self.vertices;
        let (_, stored) = self.items.entry(key).or_insert_with(|| {
            let before = frame.new_model.len();
            let stored = flatten_item(model, *vertices, &mut frame.new_model).map(|s| (s, None));
            *vertices += (frame.new_model.len() - before) as u32;
            (model.clone(), stored)
        });
        stored.as_ref().map(|(s, _)| s)
    }

    /// [`Self::item`], also rejecting models whose sprites have translucent pixels
    /// and caching that answer once per stored model so repeated copies skip the
    /// sprite-table mutex.
    pub fn item_opaque(
        &mut self,
        model: &Arc<BakedItemModel>,
        frame: &mut SkinFrame,
        is_translucent: impl Fn(&str) -> bool,
    ) -> Option<&StoredItem> {
        let key = Arc::as_ptr(model) as usize;
        let vertices = &mut self.vertices;
        let (_, stored) = self.items.entry(key).or_insert_with(|| {
            let before = frame.new_model.len();
            let stored = flatten_item(model, *vertices, &mut frame.new_model).map(|s| (s, None));
            *vertices += (frame.new_model.len() - before) as u32;
            (model.clone(), stored)
        });
        let (stored, translucent) = stored.as_mut()?;
        let has_translucent = *translucent.get_or_insert_with(|| {
            stored
                .runs
                .iter()
                .any(|run| is_translucent(&model.quads[run.quad].material.sprite))
        });
        (!has_translucent).then_some(&*stored)
    }
}

/// The model's quads as `item_render::submit_quads` reads them, appended to
/// `out` (part 0, the layer's pose); `None` when a quad glows or is forced
/// translucent (another material).
fn flatten_item(
    model: &BakedItemModel,
    first: u32,
    out: &mut Vec<SkinVertex>,
) -> Option<StoredItem> {
    use horizon_assets::model::Direction as D;
    let other =
        |q: &horizon_assets::bake::ModelQuad| q.light_emission != 0 || q.material.force_translucent;
    if model.quads.is_empty() || model.quads.iter().any(other) {
        return None;
    }
    let mut runs: Vec<ItemRun> = Vec::new();
    let mut lo = glam::Vec3::INFINITY;
    let mut hi = glam::Vec3::NEG_INFINITY;
    for (i, q) in model.quads.iter().enumerate() {
        let vertex = first + 4 * i as u32;
        match runs.last_mut() {
            Some(run)
                if model.quads[run.quad].material.sprite == q.material.sprite
                    && run.tint_index == q.tint_index =>
            {
                run.count += 4;
            }
            _ => runs.push(ItemRun {
                first: vertex,
                count: 4,
                quad: i,
                tint_index: q.tint_index,
            }),
        }
        let axis = match q.facing {
            D::East => 0,
            D::Up => 1,
            D::South => 2,
            D::West => 3,
            D::Down => 4,
            D::North => 5,
        };
        for (pos, uv) in q.positions.iter().zip(q.uv) {
            lo = lo.min(glam::Vec3::from_array(*pos));
            hi = hi.max(glam::Vec3::from_array(*pos));
            out.push(SkinVertex {
                pos: *pos,
                uv,
                axis,
                part: 0,
            });
        }
    }
    Some(StoredItem {
        runs,
        bounds: (lo, hi),
    })
}

/// The model's vertices in pre-order (a part's polygons, then its children),
/// appended to `out`; `None` when a polygon does not face an axis.
fn flatten(model: &Part, first: u32, out: &mut Vec<SkinVertex>) -> Option<Stored> {
    let start = out.len();
    let mut parts = Vec::new();
    let mut bounds = Vec::new();
    let mut default_keys = Vec::new();
    let mut default_poses = Vec::new();
    fn walk(
        part: &Part,
        start: usize,
        out: &mut Vec<SkinVertex>,
        parts: &mut Vec<StoredPart>,
        bounds: &mut Vec<Option<(glam::Vec3, glam::Vec3)>>,
        default_keys: &mut Vec<u64>,
        default_poses: &mut Vec<[f32; 9]>,
    ) -> bool {
        let index = parts.len();
        let own = (out.len() - start) as u32;
        let k = super::anim::key(&part.name);
        let slot = match default_keys.iter().position(|&x| x == k) {
            Some(pos) => pos,
            None => {
                let pos = default_keys.len();
                default_keys.push(k);
                default_poses.push(part.pose);
                pos
            }
        };
        parts.push(StoredPart {
            first: own,
            count: 0,
            end: 0,
            key: k,
            slot: u16::try_from(slot).unwrap_or(u16::MAX),
            pose: part.pose,
        });
        bounds.push(None);
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for poly in &part.polygons {
            let Some(axis) = axis(poly.normal) else {
                return false;
            };
            for v in poly.vertices {
                let pos = (glam::Vec3::new(v[0], v[1], v[2]) / 16.0).to_array();
                for a in 0..3 {
                    lo[a] = lo[a].min(pos[a]);
                    hi[a] = hi[a].max(pos[a]);
                }
                out.push(SkinVertex {
                    pos,
                    uv: [v[3], v[4]],
                    axis,
                    part: index as u32,
                });
            }
        }
        parts[index].count = (out.len() - start) as u32 - own;
        if !part.polygons.is_empty() {
            let lo = glam::Vec3::from_array(lo);
            let hi = glam::Vec3::from_array(hi);
            bounds[index] = Some(((lo + hi) * 0.5, (hi - lo) * 0.5));
        }
        for child in &part.children {
            if !walk(
                child,
                start,
                out,
                parts,
                bounds,
                default_keys,
                default_poses,
            ) {
                return false;
            }
        }
        parts[index].end = parts.len() as u32;
        true
    }
    if !walk(
        model,
        start,
        out,
        &mut parts,
        &mut bounds,
        &mut default_keys,
        &mut default_poses,
    ) {
        out.truncate(start);
        return None;
    }
    let table_id = if default_keys.len() <= u16::MAX as usize {
        NEXT_STORED_TABLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    } else {
        0
    };
    let arms = ["right_arm", "left_arm"].map(|name| {
        let key = super::anim::key(name);
        let arm = parts.iter().position(|p| p.key == key)?;
        let parent = parts[..arm].iter().rposition(|p| p.end > arm as u32)?;
        Some((arm as u32, parent as u32))
    });
    Some(Stored {
        first,
        creeper: creeper::Rig::new(&parts, &bounds),
        table_id,
        parts,
        arms,
        default_keys,
        default_poses,
        bounds,
        cull: has_cull(model),
    })
}

/// Whether the model's polygons cull back faces (all or none, set per model).
fn has_cull(part: &Part) -> bool {
    part.polygons.iter().any(|p| p.cull_back) || part.children.iter().any(has_cull)
}

/// 0..2 for +x, +y, +z, 3..5 for -x, -y, -z; `None` for any other normal.
fn axis(n: [f32; 3]) -> Option<u32> {
    let mut found = None;
    for (a, &c) in n.iter().enumerate() {
        if c == 1.0 || c == -1.0 {
            if found.is_some() {
                return None;
            }
            found = Some(a as u32 + if c < 0.0 { 3 } else { 0 });
        } else if c != 0.0 {
            return None;
        }
    }
    found
}

/// One draw's parameters (`render::draw_scrolled`'s).
#[derive(Clone, Copy)]
pub struct Paint {
    pub uv: [f32; 4],
    pub scroll: f32,
    pub color: u32,
    pub light: u32,
    pub overlay: u32,
}

/// Where a frame's posed draws go, and the bounds of the current mob's.
pub struct Skin<'a> {
    pub(crate) store: Store<'a>,
    /// Whether a shared store lacked a model this draw asked for: what was
    /// drawn is incomplete, and must be drawn again with the store its own.
    pub missed: bool,
    pub frame: &'a mut SkinFrame,
    /// Camera-relative bounds of what this mob drew here (for culling).
    pub bounds: Option<(glam::Vec3, glam::Vec3)>,
    /// The last walk, for a draw that repeats it.
    last: Option<Walked>,
}

/// The models a [`Skin`] draws from: its own, which stores what it lacks, or
/// one shared by the threads posing a frame's mobs, each with its own
/// rotations ([`super::skin_batch`]).
pub(crate) enum Store<'a> {
    Own(&'a mut SkinModels),
    Shared(&'a SkinModels, &'a mut Rotations),
}

impl Store<'_> {
    /// [`SkinModels::item`]; a shared store only finds what was stored.
    pub(crate) fn item(
        &mut self,
        model: &Arc<BakedItemModel>,
        frame: &mut SkinFrame,
    ) -> Option<&StoredItem> {
        match self {
            Store::Own(models) => models.item(model, frame),
            Store::Shared(models, _) => models
                .items
                .get(&(Arc::as_ptr(model) as usize))
                .and_then(|(_, stored)| stored.as_ref())
                .map(|(stored, _)| stored),
        }
    }
}

/// Posed draws kept to push again, their parts relative to where the entity
/// stands ([`Skin::record`], [`Skin::replay`]). Good while the store's
/// [`SkinModels::generation`] and everything they were drawn from hold.
#[derive(Default)]
pub struct Retained {
    parts: Vec<SkinPart>,
    /// `part` and `dst` count from the first of these draws.
    jobs: Vec<SkinJob>,
    vertices: u32,
    bounds: Option<(glam::Vec3, glam::Vec3)>,
    /// Where [`Retained::copy`] took them: the entity's transform then.
    base: glam::Mat4,
}

impl Retained {
    /// Keeps the draws `frame` got since `mark` ([`SkinFrame::mark`]), posed
    /// under the entity's transform `base`, to [`Self::push`] them again.
    pub fn copy(
        &mut self,
        frame: &SkinFrame,
        (jobs, parts, vertices): (usize, usize, u32),
        bounds: Option<(glam::Vec3, glam::Vec3)>,
        base: glam::Mat4,
    ) {
        self.parts.clear();
        self.parts.extend_from_slice(&frame.parts[parts..]);
        self.jobs.clear();
        self.jobs
            .extend(frame.jobs[jobs..].iter().map(|job| SkinJob {
                part: job.part - parts as u32,
                dst: job.dst - vertices,
                ..*job
            }));
        self.vertices = frame.vertices - vertices;
        self.bounds = bounds;
        self.base = base;
    }

    /// Pushes the kept pose with the entity's transform now `base`: moved and
    /// turned with it, its limbs as they were. Returns the draws' bounds.
    pub fn push(
        &self,
        frame: &mut SkinFrame,
        base: glam::Mat4,
    ) -> Option<(glam::Vec3, glam::Vec3)> {
        let part = frame.parts.len() as u32;
        let dst = frame.vertices;
        frame.jobs.extend(self.jobs.iter().map(|job| SkinJob {
            part: job.part + part,
            dst: job.dst + dst,
            ..*job
        }));
        frame.vertices += self.vertices;
        // Most frames only the place changes: add it, and multiply only for a turn.
        if glam::Mat3::from_mat4(base) == glam::Mat3::from_mat4(self.base) {
            let by = (base.w_axis - self.base.w_axis).truncate();
            frame
                .parts
                .extend(self.parts.iter().map(|p| p.translated(by)));
            return self.bounds.map(|(lo, hi)| (lo + by, hi + by));
        }
        let moved = base * self.base.inverse();
        // Normals only turn: a change of size (a slime's squish) keeps them unit.
        let unit = |m: glam::Mat4| {
            let m = glam::Mat3::from_mat4(m);
            glam::Mat3::from_cols(
                m.x_axis.normalize_or_zero(),
                m.y_axis.normalize_or_zero(),
                m.z_axis.normalize_or_zero(),
            )
        };
        let turn = unit(base) * unit(self.base).transpose();
        let turned = glam::Mat3::from_mat4(moved);
        frame.parts.extend(self.parts.iter().map(|p| {
            SkinPart::new(
                moved * p.transform(),
                turn * glam::Mat3::from_cols_array(&p.normal),
            )
        }));
        self.bounds.map(|(lo, hi)| {
            let center = moved.transform_point3((lo + hi) * 0.5);
            let half = (hi - lo) * 0.5;
            let extent = turned.x_axis.abs() * half.x
                + turned.y_axis.abs() * half.y
                + turned.z_axis.abs() * half.z;
            (center - extent, center + extent)
        })
    }
}

/// One walk of [`Skin::draw`]: what it drew, and the jobs it pushed.
struct Walked {
    model: usize,
    base: glam::Mat4,
    poses: u64,
    first_part: u32,
    jobs: std::ops::Range<usize>,
}

impl<'a> Skin<'a> {
    /// One entity's draws into `frame`.
    pub fn new(models: &'a mut SkinModels, frame: &'a mut SkinFrame) -> Self {
        Self::with_store(Store::Own(models), frame)
    }

    /// [`Self::new`] over a store other threads read too.
    pub(super) fn shared(
        models: &'a SkinModels,
        rotations: &'a mut Rotations,
        frame: &'a mut SkinFrame,
    ) -> Self {
        Self::with_store(Store::Shared(models, rotations), frame)
    }

    fn with_store(store: Store<'a>, frame: &'a mut SkinFrame) -> Self {
        Self {
            store,
            missed: false,
            frame,
            bounds: None,
            last: None,
        }
    }

    /// Grows the bounds of what this entity drew here by `lo..hi` posed by `m`.
    pub fn grow_bounds(&mut self, m: glam::Mat4, (lo, hi): (glam::Vec3, glam::Vec3)) {
        let center = m.transform_point3((lo + hi) * 0.5);
        let half = (hi - lo) * 0.5;
        let r = glam::Mat3::from_mat4(m);
        let extent = r.x_axis.abs() * half.x + r.y_axis.abs() * half.y + r.z_axis.abs() * half.z;
        let (a, b) = (center - extent, center + extent);
        self.bounds = Some(match self.bounds {
            Some((l, h)) => (l.min(a), h.max(b)),
            None => (a, b),
        });
    }

    pub(super) fn models(&self) -> &SkinModels {
        match &self.store {
            Store::Own(models) => models,
            Store::Shared(models, _) => models,
        }
    }

    /// Keeps what `draw` posed under matrices relative to the entity's
    /// position, taking it back out of the frame.
    pub fn record(&mut self, draw: impl FnOnce(&mut Self)) -> Retained {
        let mark = self.frame.mark();
        let bounds = self.bounds.take();
        draw(self);
        let (jobs, parts, vertices) = mark;
        let retained = Retained {
            parts: self.frame.parts[parts..].to_vec(),
            jobs: self.frame.jobs[jobs..]
                .iter()
                .map(|job| SkinJob {
                    part: job.part - parts as u32,
                    dst: job.dst - vertices,
                    ..*job
                })
                .collect(),
            vertices: self.frame.vertices - vertices,
            bounds: self.bounds,
            base: glam::Mat4::IDENTITY,
        };
        self.frame.truncate(mark);
        self.bounds = bounds;
        self.last = None;
        retained
    }

    /// Pushes `retained` again with its entity at `at`.
    pub fn replay(&mut self, retained: &Retained, at: glam::Vec3) {
        let part = self.frame.parts.len() as u32;
        let dst = self.frame.vertices;
        self.frame
            .parts
            .extend(retained.parts.iter().map(|p| p.translated(at)));
        self.frame
            .jobs
            .extend(retained.jobs.iter().map(|job| SkinJob {
                part: job.part + part,
                dst: job.dst + dst,
                ..*job
            }));
        self.frame.vertices += retained.vertices;
        if let Some((lo, hi)) = retained.bounds {
            let (lo, hi) = (lo + at, hi + at);
            self.bounds = Some(match self.bounds {
                Some((l, h)) => (l.min(lo), h.max(hi)),
                None => (lo, hi),
            });
        }
    }

    /// Whether this model can be posed here (stored on first sight).
    pub fn supports(&mut self, model: &Arc<Part>) -> bool {
        match &mut self.store {
            Store::Own(models) => models.entry(model, self.frame).is_some(),
            Store::Shared(models, _) => match models.stored.get(&(Arc::as_ptr(model) as usize)) {
                Some((_, stored)) => stored.is_some(),
                None => {
                    self.missed = true;
                    false
                }
            },
        }
    }

    /// `render::draw_scrolled` on the GPU: false (nothing done) when the
    /// model cannot take this path.
    pub fn draw(
        &mut self,
        model: &Arc<Part>,
        base: glam::Mat4,
        poses: &Poses,
        paint: Paint,
    ) -> bool {
        let key = Arc::as_ptr(model) as usize;
        // A draw that repeats the last walk (a villager's type, profession and
        // level over its body, a spider's eyes): the same model, matrix and
        // poses give the same part matrices and parts left out, so its jobs
        // are the last ones' over the same parts, with this paint.
        if let Some(last) = &self.last
            && last.model == key
            && last.base == base
            && last.poses == poses.version()
        {
            for i in last.jobs.clone() {
                let job = self.frame.jobs[i];
                self.frame.jobs.push(SkinJob {
                    dst: self.frame.vertices,
                    ..paint.job(job.first, job.count, job.part, job.cull)
                });
                self.frame.vertices += job.count;
            }
            return true;
        }
        let compact = self.models().creeper_poses;
        let cache_enabled = !self.models().rotation_cache_disabled;
        let entry = match &mut self.store {
            Store::Own(models) => models.entry(model, self.frame),
            Store::Shared(models, rotations) => match models.stored.get(&key) {
                Some((_, stored)) => stored.as_ref().map(|s| (s, &mut **rotations)),
                None => {
                    self.missed = true;
                    None
                }
            },
        };
        let Some((stored, rotations)) = entry else {
            return false;
        };
        let jobs = self.frame.jobs.len();
        let first_part = self.frame.parts.len() as u32;
        let direct = stored.table_id != 0 && poses.table_id() == stored.table_id;
        if compact
            && let Some(rig) = &stored.creeper
            && let Some((pose, normal)) = rig.pose(stored, poses, direct, base)
        {
            let mut job = paint.job(
                stored.first,
                rig.vertices,
                first_part,
                u32::from(stored.cull),
            );
            job.mode = SkinJob::CREEPER;
            job.dst = self.frame.vertices;
            self.frame.parts.push(SkinPart::new(base, normal));
            self.frame
                .parts
                .extend(bytemuck::cast::<_, [SkinPart; 2]>(pose));
            self.frame.jobs.push(job);
            self.frame.vertices += job.count;
            self.last = None;
            let bounds = rig.bounds;
            self.grow_bounds(base, bounds);
            return true;
        }
        self.frame.parts.resize(
            self.frame.parts.len() + stored.parts.len(),
            bytemuck::Zeroable::zeroed(),
        );
        let mut walk = Walk {
            rotations,
            stored,
            poses,
            direct,
            parts: &mut self.frame.parts[first_part as usize..],
            jobs: &mut self.frame.jobs,
            vertices: &mut self.frame.vertices,
            bounds: &mut self.bounds,
            first_part,
            paint,
            index: 0,
        };
        let normals = ModelNormals::new(base);
        if cache_enabled {
            walk.part::<true>(model, base, normals);
        } else {
            walk.part::<false>(model, base, normals);
        }
        // The walk's first job never extends an earlier draw's: those have
        // other parts.
        self.last = Some(Walked {
            model: key,
            base,
            poses: poses.version(),
            first_part,
            jobs: jobs..self.frame.jobs.len(),
        });
        true
    }

    /// Read the arm already posed for this body, before its armour layers draw.
    /// A different walk (including parts hidden by a mod) uses the normal lookup.
    pub(super) fn arm_matrix(
        &self,
        model: &Part,
        base: glam::Mat4,
        poses: &Poses,
        left: bool,
        offset: f32,
    ) -> Option<glam::Mat4> {
        let last = self.last.as_ref()?;
        if last.model != std::ptr::from_ref(model) as usize
            || last.base != base
            || last.poses != poses.version()
        {
            return None;
        }
        let stored = self.models().stored.get(&last.model)?.1.as_ref()?;
        let (arm, parent) = stored.arms[usize::from(left)]?;
        let parts = &self.frame.parts[last.first_part as usize..];
        let part = parts[arm as usize];
        // Hidden and zero-scale subtrees leave their slots zeroed.
        if part.matrix == [0.0; 12] {
            return None;
        }
        let mut matrix = part.transform();
        if offset != 0.0 {
            // SkeletonModel shifts the pivot before rotating. Keep the same
            // rounding as translateAndRotate, even under a scaled parent.
            let arm = stored.parts[arm as usize];
            let p = poses.pose_by_key(arm.key, arm.pose);
            let pivot = glam::Vec3::new(p[0] + offset, p[1], p[2]) / 16.0;
            matrix.w_axis = parts[parent as usize].transform() * pivot.extend(1.0);
        }
        Some(matrix)
    }
}

impl Paint {
    /// A job drawing `count` stored vertices from `first`, posed by the parts
    /// from `part`, in this paint (`dst` left 0).
    fn job(self, first: u32, count: u32, part: u32, cull: u32) -> SkinJob {
        SkinJob {
            first,
            count,
            part,
            dst: 0,
            rect: self.uv,
            scroll: self.scroll,
            color: self.color,
            light: self.light,
            overlay: self.overlay,
            glint: u32::from(matches!(
                self.overlay,
                super::render::ARMOR_GLINT | super::render::ARMOR_GLINT_ONLY
            )),
            mode: SkinJob::MODEL,
            cull,
            spare: 0,
        }
    }
}

struct Walk<'a> {
    stored: &'a Stored,
    rotations: &'a mut Rotations,
    poses: &'a Poses,
    direct: bool,
    parts: &'a mut [SkinPart],
    jobs: &'a mut Vec<SkinJob>,
    vertices: &'a mut u32,
    bounds: &'a mut Option<(glam::Vec3, glam::Vec3)>,
    first_part: u32,
    paint: Paint,
    /// The pre-order index of the part being walked.
    index: u32,
}

impl Walk<'_> {
    /// `render::draw_normals` without the vertices: the part's matrices, and
    /// its polygons as (part of) a job.
    fn part<const CACHED: bool>(&mut self, part: &Part, base: glam::Mat4, normals: ModelNormals) {
        let index = self.index;
        let stored = self.stored.parts[index as usize];
        let (p, hidden) = if self.direct {
            let slot = stored.slot as usize;
            (
                self.poses.value_at(slot),
                self.poses.is_hidden_slot(slot, stored.key),
            )
        } else {
            (
                self.poses.pose_by_key(stored.key, stored.pose),
                self.poses.is_hidden_key(stored.key),
            )
        };
        if hidden || p[6] == 0.0 && p[7] == 0.0 && p[8] == 0.0 {
            // The whole subtree is left out.
            self.index = stored.end;
            return;
        }
        let (m, normals) = if !CACHED {
            (super::render::posed(base, p), normals.part(p))
        } else if (p[3].to_bits() | p[4].to_bits() | p[5].to_bits()) == 0 {
            (
                super::render::posed_rotated(base, p, glam::Mat4::IDENTITY, true),
                normals.part_rotated(p, glam::Mat3::IDENTITY, true),
            )
        } else {
            let rotation = self.rotations.get(p);
            (
                super::render::posed_rotated(base, p, rotation.matrix, false),
                normals.part_rotated(p, rotation.normal, false),
            )
        };
        let n = if normals.trusted {
            normals.matrix
        } else {
            glam::Mat3::from_cols(
                normals.matrix.x_axis.normalize_or_zero(),
                normals.matrix.y_axis.normalize_or_zero(),
                normals.matrix.z_axis.normalize_or_zero(),
            )
        };
        self.parts[index as usize] = SkinPart::new(m, n);
        let skipped = if self.direct {
            self.poses.is_skipped_slot(stored.slot as usize, stored.key)
        } else {
            self.poses.is_skipped_key(stored.key)
        };
        if !skipped && stored.count > 0 {
            self.emit(stored);
            if let Some((center_local, half)) = self.stored.bounds[index as usize] {
                let center = m.transform_point3(center_local);
                let r = glam::Mat3::from_mat4(m);
                let extent =
                    r.x_axis.abs() * half.x + r.y_axis.abs() * half.y + r.z_axis.abs() * half.z;
                let (a, b) = (center - extent, center + extent);
                *self.bounds = Some(match *self.bounds {
                    Some((l, h)) => (l.min(a), h.max(b)),
                    None => (a, b),
                });
            }
        }
        self.index += 1;
        for child in &part.children {
            self.part::<CACHED>(child, m, normals);
        }
    }

    /// The part's vertices: extends the last job when they follow its own.
    fn emit(&mut self, stored: StoredPart) {
        let first = self.stored.first + stored.first;
        let paint = self.paint;
        if let Some(job) = self.jobs.last_mut()
            && job.first + job.count == first
            && job.part == self.first_part
            && job.dst + job.count == *self.vertices
        {
            job.count += stored.count;
        } else {
            self.jobs.push(SkinJob {
                dst: *self.vertices,
                ..paint.job(
                    first,
                    stored.count,
                    self.first_part,
                    u32::from(self.stored.cull),
                )
            });
        }
        *self.vertices += stored.count;
    }
}

#[cfg(test)]
mod tests;
