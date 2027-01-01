//! Who casts an entity shadow (`EntityRenderer.extractShadow`): every entity
//! whose renderer has a shadow radius above 0, the living ones and the objects
//! Horizon keeps in their own lists. The quads are `horizon_client::shadows`.
use super::Game;
use glam::DVec3;
use horizon_client::join_seq::{JoinList, ListStamp};
use horizon_client::shadows::{Caster, mob_casters, shadow_params};
use horizon_core::geometry::Vec3;

/// Keep nearby interpolated positions across frames of the same tick. Model
/// visibility is independent: an offscreen charge can cast a visible shadow.
#[derive(Default)]
pub(super) struct TntShadows {
    phase: Option<(ListStamp, f64)>,
    origin: Option<DVec3>,
    rows: Vec<(u32, DVec3)>,
    scanned: usize,
}

impl TntShadows {
    // At most 1 MiB of rows. Stream the rest in original order.
    const MAX_ROWS: usize = 32_768;

    /// Stream the first frame of each interpolation phase directly. Only a
    /// repeated draw at the same phase needs a copy of nearby positions.
    pub(super) fn prepare(
        &mut self,
        list: &JoinList<super::tnt::PrimedTnt>,
        camera: DVec3,
        alpha: f64,
    ) {
        if list.len() < 1024 {
            if self.phase.is_some() {
                *self = Self::default();
            }
            return;
        }
        let phase = (list.stamp(), alpha);
        if self.phase != Some(phase) {
            self.phase = Some(phase);
            self.origin = None;
            return;
        }
        // shadow_gates fades to zero at 16 blocks. A 20-block search leaves
        // room for a three-block camera move, including rounding at the edge.
        if self
            .origin
            .is_some_and(|origin| origin.distance_squared(camera) <= 9.0)
        {
            return;
        }
        self.rows.clear();
        self.scanned = list.len();
        for (i, t) in list.iter().enumerate() {
            let at = DVec3::from_array(t.previous.lerp(t.position, alpha).components());
            if at.distance_squared(camera) < 400.0 {
                self.rows.push((t.id, at));
                if self.rows.len() == Self::MAX_ROWS {
                    self.scanned = i + 1;
                    break;
                }
            }
        }
        self.origin = Some(camera);
    }

    /// The nearby positions followed by the starting index of the uncached tail.
    fn prefix(&self, stamp: ListStamp, alpha: f64) -> (&[(u32, DVec3)], usize) {
        if self.origin.is_some() && self.phase == Some((stamp, alpha)) {
            (&self.rows, self.scanned)
        } else {
            (&[], 0)
        }
    }
}

impl Game<'_> {
    /// `EntityRenderer.extractShadow`'s casters `alpha` into the tick: each at
    /// its render state's position (`EntityRenderer.extractRenderState`:
    /// `Mth.lerp(partialTicks, xOld, getX())`, also for a minecart drawn on its
    /// rail lerp) with its renderer's shadow radius and strength. Besides mobs,
    /// items, orbs and displays: `AbstractBoatRenderer` (0.8, rafts too),
    /// `AbstractMinecartRenderer` (0.7, every cart), `TntRenderer`,
    /// `FallingBlockRenderer`, `EndCrystalRenderer` and `EnderDragonRenderer`
    /// (0.5). The camera entity seen from its own eyes is never extracted
    /// (`LevelRenderer`), so it casts none, nor does an entity that isn't living whose
    /// `render_non_living_pre` was canceled.
    pub(in crate::game) fn entity_shadow_casters(
        &self,
        alpha: f64,
    ) -> impl Iterator<Item = Caster> + '_ {
        let lerp = move |p: Vec3, q: Vec3| DVec3::from_array(p.lerp(q, alpha).components());
        let item = shadow_params("minecraft:item");
        let items = self
            .dropped
            .iter()
            .filter(move |i| !self.render_canceled(i.id))
            .map(move |i| Caster::new(lerp(i.previous, i.position), item.0, item.1));
        let orb = shadow_params("minecraft:experience_orb");
        let orbs = self
            .orbs
            .iter()
            .filter(move |o| !self.render_canceled(o.id))
            .map(move |o| Caster::new(lerp(o.previous, o.position), orb.0, orb.1));
        let displays = self
            .text_displays
            .iter()
            .filter(move |(id, _)| !self.render_canceled(**id as u32))
            .filter_map(move |(_, d)| d.shadow(alpha))
            .map(|(pos, radius, strength)| Caster::new(pos, radius, strength));
        let object = move |id: u32, kind: &str, previous: Vec3, position: Vec3| {
            if self.hides_as_camera(id) || self.render_canceled(id) {
                return None;
            }
            let (radius, strength) = shadow_params(kind);
            Some(Caster::new(lerp(previous, position), radius, strength))
        };
        let boats = self
            .boats
            .iter()
            .filter_map(move |b| object(b.id, "minecraft:boat", b.previous, b.position));
        let carts = self
            .carts
            .iter()
            .filter_map(move |c| object(c.id, "minecraft:minecart", c.previous, c.position));
        // Evaluate dynamic exclusions every frame, even on a cache hit.
        let (radius, strength) = shadow_params("minecraft:tnt");
        let (rows, scanned) = self
            .entity_draw
            .tnt_shadows
            .prefix(self.tnts.stamp(), alpha);
        let tnt = rows
            .iter()
            .filter(move |&&(id, _)| !self.hides_as_camera(id) && !self.render_canceled(id))
            .map(move |&(_, at)| Caster::new(at, radius, strength))
            .chain(
                self.tnts[scanned..]
                    .iter()
                    .filter_map(move |t| object(t.id, "minecraft:tnt", t.previous, t.position)),
            );
        let falling = self
            .falling
            .iter()
            .filter_map(move |f| object(f.id, "minecraft:falling_block", f.previous, f.position));
        // An end crystal never moves itself (`EndCrystal.tick`).
        let crystals = self
            .crystals
            .iter()
            .filter_map(move |c| object(c.id, "minecraft:end_crystal", c.position, c.position));
        let dragons = self
            .dragon
            .iter()
            .filter_map(move |d| object(d.id, "minecraft:ender_dragon", d.previous, d.position));
        mob_casters(&self.mobs, alpha)
            .chain(items)
            .chain(orbs)
            .chain(displays)
            .chain(boats)
            .chain(carts)
            .chain(tnt)
            .chain(falling)
            .chain(crystals)
            .chain(dragons)
    }
}

#[cfg(test)]
mod tests {
    use super::super::boats::Boat;
    use super::super::minecarts::{CartKind, Minecart};
    use super::super::native_entity_refs::tests::with_game;
    use glam::DVec3;
    use horizon_core::geometry::Vec3;
    use horizon_core::position::BlockPos;

    #[test]
    fn tnt_shadow_candidates_follow_the_camera_phase_and_list() {
        let eye = DVec3::new(0.0, 64.0, 0.0);
        let mut list = super::JoinList::default();
        let mut cache = super::TntShadows::default();
        let (tnt, _) = crate::game::tnt::PrimedTnt::new_with_uuid(903, Vec3::new(20., 64., 0.));
        list.push(tnt);
        let (far, _) = crate::game::tnt::PrimedTnt::new_with_uuid(904, Vec3::new(200., 64., 0.));
        list.extend((904..1927).map(|id| crate::game::tnt::PrimedTnt { id, ..far.clone() }));
        cache.prepare(&list, eye, 0.5);
        assert_eq!(cache.prefix(list.stamp(), 0.5), (&[][..], 0));
        cache.prepare(&list, eye, 0.5);
        assert_eq!(cache.prefix(list.stamp(), 0.5), (&[][..], list.len()));
        cache.prepare(&list, eye + DVec3::X * 5., 0.5);
        assert_eq!(
            cache.prefix(list.stamp(), 0.5).0,
            [(903, eye + DVec3::X * 20.)]
        );
        // Both endpoints are out of range, but the interpolated body is close.
        list[0].previous.x = -20.;
        cache.prepare(&list, eye, 0.5);
        assert_eq!(cache.prefix(list.stamp(), 0.5), (&[][..], 0));
        cache.prepare(&list, eye, 0.5);
        assert_eq!(cache.prefix(list.stamp(), 0.5).0, [(903, eye)]);
        cache.prepare(&list, eye, 0.);
        assert_eq!(cache.prefix(list.stamp(), 0.), (&[][..], 0));
        cache.prepare(&list, eye, 0.);
        assert_eq!(cache.prefix(list.stamp(), 0.), (&[][..], list.len()));
        list.clear();
        cache.prepare(&list, eye, 0.);
        assert_eq!(cache.prefix(list.stamp(), 0.), (&[][..], 0));
    }

    /// The objects `AbstractBoatRenderer`, `AbstractMinecartRenderer`,
    /// `TntRenderer`, `FallingBlockRenderer`, `EndCrystalRenderer` and
    /// `EnderDragonRenderer` draw cast a shadow of their renderer's radius
    /// (0.8, 0.7 and 0.5) at full strength, halfway between their old and new
    /// position half a tick in.
    #[test]
    #[ignore = "daily"]
    fn boats_carts_tnt_falling_blocks_crystals_and_the_dragon_cast_shadows() {
        with_game(|game| {
            let mut boat = Boat::new(901, "bamboo".into(), Vec3::new(2.0, 64.0, 0.0), 0.0);
            boat.previous = Vec3::new(1.0, 64.0, 0.0);
            game.boats.push(boat);
            let mut cart = Minecart::new(902, CartKind::Tnt, Vec3::new(10.0, 64.0, 0.0));
            cart.previous = Vec3::new(10.0, 65.0, 0.0);
            game.carts.push(cart);
            let tnt_at = Vec3::new(20.0, 64.0, 0.0);
            let (mut tnt, _) = crate::game::tnt::PrimedTnt::new_with_uuid(903, tnt_at);
            tnt.fuse = 400;
            tnt.on_ground = true;
            game.tnts.push(tnt);
            let sand = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sand")
                .unwrap();
            game.falling.push(Box::new(crate::game::FallingBlock {
                random: crate::game::FallingBlock::initial_random().0,
                on_ground: false,
                support: Default::default(),
                attachment_lifetime: Default::default(),
                rotation: [0.0; 2],
                join: Default::default(),
                id: 904,
                state: sand,
                start_pos: BlockPos::new(30, 70, 0),
                position: Vec3::new(30.5, 68.0, 0.5),
                previous: Vec3::new(30.5, 69.0, 0.5),
                velocity: Vec3::ZERO,
                age: 0,
                no_gravity: false,
                portal: Default::default(),
                drop_item: true,
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                touched_water: false,
                damage: Default::default(),
                saved: None,
                size_answer: None,
            }));
            game.crystals.push(crate::game::dragon::Crystal {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id: 905,
                position: Vec3::new(40.5, 64.0, 0.5),
                show_bottom: true,
                time: 0,
                beam: None,
                invulnerable: false,
                fire_ticks: 0,
                fall: (false, 0.0),
                motion: Vec3::ZERO,
                rotation: [0.0, 0.0],
            });
            let mut dragon = crate::game::dragon::Dragon::new(Vec3::new(50.0, 80.0, 0.0), 0.0, 0);
            dragon.id = 906;
            dragon.previous = Vec3::new(50.0, 82.0, 0.0);
            game.dragon.replace(dragon);

            let casters: Vec<_> = game.entity_shadow_casters(0.5).collect();
            for (pos, radius, what) in [
                (DVec3::new(1.5, 64.0, 0.0), 0.8, "raft"),
                (DVec3::new(10.0, 64.5, 0.0), 0.7, "tnt minecart"),
                (DVec3::new(20.0, 64.0, 0.0), 0.5, "primed tnt"),
                (DVec3::new(30.5, 68.5, 0.5), 0.5, "falling sand"),
                (DVec3::new(40.5, 64.0, 0.5), 0.5, "end crystal"),
                (DVec3::new(50.0, 81.0, 0.0), 0.5, "ender dragon"),
            ] {
                assert!(
                    casters.contains(&super::Caster::new(pos, radius, 1.0)),
                    "{what} casts a shadow of {radius} at {pos}: {casters:?}"
                );
            }
        });
    }
}
