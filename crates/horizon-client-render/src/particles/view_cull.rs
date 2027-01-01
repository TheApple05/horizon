//! The camera's view frustum for particles: vanilla's always-on point test, and the section
//! cache behind the opt-in Particle Culling setting.

use super::{Particle, ParticleEngine, ParticleQuads, Vertex};
use glam::{DVec3, Quat, Vec3 as FVec3};
use std::array;

const PARTICLE_SECTION_CACHE_SIZE: usize = 128;
/// How far back, in blocks, the camera's frustum is pulled for the particle test (vanilla's
/// `Frustum.offset` in `ParticleEngine.extract`).
pub(super) const PARTICLE_FRUSTUM_OFFSET: f32 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SectionFrustumResult {
    Outside,
    Intersects,
    Inside,
}

#[derive(Clone, Copy)]
struct CachedSectionFrustum {
    section: [i32; 3],
    radius_quarters: i32,
    result: SectionFrustumResult,
}

pub(super) struct ParticleSectionFrustumCache {
    entries: [Option<CachedSectionFrustum>; PARTICLE_SECTION_CACHE_SIZE],
}

impl Default for ParticleSectionFrustumCache {
    fn default() -> Self {
        Self {
            entries: [None; PARTICLE_SECTION_CACHE_SIZE],
        }
    }
}

impl ParticleSectionFrustumCache {
    pub(super) fn result(
        &mut self,
        world: [f64; 3],
        camera: DVec3,
        radius: f64,
        frustum: &crate::gfx::JoinedFrusta,
    ) -> SectionFrustumResult {
        let Some(section) = world_section(world) else {
            return SectionFrustumResult::Intersects;
        };
        if !radius.is_finite() || radius < 0.0 || radius * 4.0 > f64::from(i32::MAX) {
            return SectionFrustumResult::Intersects;
        }
        let radius_quarters = crate::fast_round::ceil_f64_to_i32(radius * 4.0);
        let hash = (section[0] as u32).wrapping_mul(73_856_093)
            ^ (section[1] as u32).wrapping_mul(19_349_663)
            ^ (section[2] as u32).wrapping_mul(83_492_791)
            ^ (radius_quarters as u32).wrapping_mul(2_654_435_761);
        let slot = hash as usize & (PARTICLE_SECTION_CACHE_SIZE - 1);
        if let Some(entry) = self.entries[slot]
            && entry.section == section
            && entry.radius_quarters == radius_quarters
        {
            return entry.result;
        }

        let pad = f64::from(radius_quarters) * 0.25;
        let camera = camera.to_array();
        let min = array::from_fn(|axis| f64::from(section[axis]) * 16.0 - pad - camera[axis]);
        let max = array::from_fn(|axis| min[axis] + 16.0 + 2.0 * pad);
        let result = if min.into_iter().chain(max).any(|v| !v.is_finite()) {
            SectionFrustumResult::Intersects
        } else {
            let min = FVec3::from_array(min.map(|v| v as f32));
            let max = FVec3::from_array(max.map(|v| v as f32));
            if !min.is_finite() || !max.is_finite() {
                SectionFrustumResult::Intersects
            } else if frustum.contains(min, max) {
                SectionFrustumResult::Inside
            } else if frustum.intersects(min, max) {
                SectionFrustumResult::Intersects
            } else {
                SectionFrustumResult::Outside
            }
        };
        self.entries[slot] = Some(CachedSectionFrustum {
            section,
            radius_quarters,
            result,
        });
        result
    }
}

fn world_section(position: [f64; 3]) -> Option<[i32; 3]> {
    let mut block = [0; 3];
    for axis in 0..3 {
        let x = position[axis];
        if !x.is_finite() || x < f64::from(i32::MIN) || x >= f64::from(i32::MAX) + 1.0 {
            return None;
        }
        block[axis] = crate::fast_round::floor_f64_to_i32(x);
    }
    Some([block[0] >> 4, block[1] >> 4, block[2] >> 4])
}

fn point_position(particle: &Particle) -> DVec3 {
    DVec3::from_array(particle.position) + FVec3::from_array(particle.render_offset).as_dvec3()
}

// Test the exact same current positions as in_view. Near the limit a tick can
// span many frames. Reuse world-space bounds, never a past camera decision.
// Keep the ordinary single-frame case free of a second walk or allocation.
const BATCH: usize = 128;

#[derive(Default)]
pub(super) struct ParticleBounds {
    viewed: bool,
    boxes: Vec<[DVec3; 2]>,
}

impl ParticleBounds {
    pub(super) fn reset(&mut self) {
        self.viewed = false;
        self.boxes.clear();
    }

    fn batch_bounds(
        &mut self,
        particles: &[Particle],
        view: &crate::gfx::JoinedFrusta,
        camera: DVec3,
    ) -> &[[DVec3; 2]] {
        if !self.viewed {
            self.viewed = true;
            return &[];
        }
        // Randomly interleaved positions can make every box straddle
        // the view. In that case avoid building the rest until the camera
        // moves far enough for some boxes to answer the test.
        const PROBE: usize = 4;
        if self.boxes.is_empty() {
            self.boxes
                .extend(particles.chunks(BATCH).take(PROBE).map(batch_box));
        }
        if self.boxes.len() == PROBE {
            if self
                .boxes
                .iter()
                .all(|&b| classify(b, view, camera) == SectionFrustumResult::Intersects)
            {
                return &[];
            }
            self.boxes
                .extend(particles.chunks(BATCH).skip(PROBE).map(batch_box));
        }
        &self.boxes
    }
}

fn batch_box(group: &[Particle]) -> [DVec3; 2] {
    let mut min = DVec3::splat(f64::INFINITY);
    let mut max = DVec3::splat(f64::NEG_INFINITY);
    for p in group {
        let pos = point_position(p);
        if !pos.is_finite() {
            return [DVec3::NAN; 2];
        }
        min = min.min(pos);
        max = max.max(pos);
    }
    [min, max]
}

fn classify(
    [min, max]: [DVec3; 2],
    view: &crate::gfx::JoinedFrusta,
    camera: DVec3,
) -> SectionFrustumResult {
    let min = (min - camera).as_vec3();
    let max = (max - camera).as_vec3();
    if min.is_finite() && max.is_finite() {
        if !view.intersects(min, max) {
            return SectionFrustumResult::Outside;
        }
        if view.contains(min, max) {
            return SectionFrustumResult::Inside;
        }
    }
    SectionFrustumResult::Intersects
}

/// Preserve particle order. An entirely inside batch skips only the point
/// test. Per-particle geometry, occlusion, custom behavior and lighting still
/// run. Warped views and uncertain bounds use the original point test.
pub(super) fn view_batches<'p, 'v>(
    particles: &'p [Particle],
    view: Option<&'v crate::gfx::JoinedFrusta>,
    camera: DVec3,
    bounds: Option<&mut ParticleBounds>,
) -> impl Iterator<Item = (&'p [Particle], Option<&'v crate::gfx::JoinedFrusta>)> {
    let boxes: &[[DVec3; 2]] = match (view, bounds) {
        (Some(view), Some(cache)) if particles.len() >= 1024 && view.is_unwarped() => {
            cache.batch_bounds(particles, view, camera)
        }
        _ => &[],
    };
    let stride = if boxes.is_empty() {
        particles.len().max(1)
    } else {
        BATCH
    };
    particles
        .chunks(stride)
        .enumerate()
        .filter_map(move |(i, group)| {
            if let (Some(view), Some(&b)) = (view, boxes.get(i)) {
                match classify(b, view, camera) {
                    SectionFrustumResult::Outside => return None,
                    SectionFrustumResult::Inside => return Some((group, None)),
                    SectionFrustumResult::Intersects => {}
                }
            }
            Some((group, view))
        })
}

/// Whether `QuadParticleGroup`'s test keeps `particle`: its position this tick (camera-relative, not
/// interpolated) is on or inside `view`, the camera's frustum pulled back [`PARTICLE_FRUSTUM_OFFSET`] blocks.
/// A position that is not finite as a float is dropped: `FrustumIntersection.testPoint`'s
/// comparisons fail on it.
pub(super) fn in_view(view: &crate::gfx::JoinedFrusta, particle: &Particle, camera: DVec3) -> bool {
    let at = (point_position(particle) - camera).as_vec3();
    at.is_finite() && view.contains_point(at)
}

impl ParticleEngine {
    /// [`Self::render`], keeping only the particles inside `view`, the camera's frustum pulled
    /// back [`PARTICLE_FRUSTUM_OFFSET`] blocks (vanilla's `ParticleEngine.extract` and
    /// `QuadParticleGroup`): the test runs whatever the Particle Culling setting says. With
    /// `None`, every particle is drawn.
    pub fn render_in_view(
        &self,
        camera: DVec3,
        base: Quat,
        partial: f32,
        view: Option<&crate::gfx::JoinedFrusta>,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
    ) {
        self.render_quads_in_view(camera, base, partial, view, light_at, out, None);
    }

    /// [`Self::render_in_view`], with `quads` (when given) taking the frame's quads that are not
    /// additive as records instead of `out` their vertices, for the renderer to expand
    /// (`Renderer::stage_particle_quads`). `quads.cut` is `out`'s length before: where they go.
    pub fn render_quads_in_view(
        &self,
        camera: DVec3,
        base: Quat,
        partial: f32,
        view: Option<&crate::gfx::JoinedFrusta>,
        light_at: &dyn Fn([i32; 3]) -> u8,
        out: &mut Vec<Vertex>,
        quads: Option<&mut ParticleQuads>,
    ) {
        self.render_inner::<false>(
            camera,
            base,
            partial,
            0.0,
            view,
            &mut |_, _| false,
            light_at,
            out,
            quads,
        );
    }
}
