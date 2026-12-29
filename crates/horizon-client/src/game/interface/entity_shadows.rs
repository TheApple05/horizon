//! Who casts an entity shadow (`EntityRenderer.extractShadow`): every entity
//! whose renderer has a shadow radius above 0, the living ones and the objects
//! Horizon keeps in their own lists. The quads are `horizon_client::shadows`.
use super::Game;
use glam::DVec3;
use horizon_client::join_seq::ListStamp;
use horizon_client::shadows::{mob_casters, shadow_params};
use horizon_core::geometry::Vec3;

fn lerp(p: Vec3, q: Vec3, alpha: f64) -> DVec3 {
    DVec3::new(
        p.x + (q.x - p.x) * alpha,
        p.y + (q.y - p.y) * alpha,
        p.z + (q.z - p.z) * alpha,
    )
}

/// A held level can draw thousands of frames of the same entity list. Keep
/// only nearby *casters*, independently of model visibility. A shadow can
/// enter the frustum even if the TNT itself is completely outside it.
#[derive(Default)]
pub(super) struct TntShadows {
    at: Option<(ListStamp, DVec3, f64)>,
    pub(super) rows: Vec<(u32, DVec3)>,
}

impl TntShadows {
    pub(super) fn current(&self, stamp: ListStamp, camera: DVec3, alpha: f64) -> bool {
        // shadow_gates reaches strictly less than 16 blocks. Gather out
        // to 20 so a camera move <= 3 cannot introduce a missing caster.
        self.at.is_some_and(|(key, origin, phase)| {
            key == stamp && phase == alpha && origin.distance_squared(camera) <= 9.0
        })
    }

    pub(super) fn nearby(
        previous: Vec3,
        position: Vec3,
        camera: DVec3,
        alpha: f64,
    ) -> Option<DVec3> {
        // Interpolate before checking range, including fast projectiles.
        let at = lerp(previous, position, alpha);
        (at.distance_squared(camera) < 400.0).then_some(at)
    }

    /// A parallel model pass already visited all live rows. Store its
    /// independent caster runs in list order for the later shadow pass.
    pub(super) fn gathered(
        &mut self,
        stamp: ListStamp,
        camera: DVec3,
        alpha: f64,
        rows: impl Iterator<Item = (u32, DVec3)>,
    ) {
        self.at = None;
        self.rows.clear();
        self.rows.extend(rows);
        self.at = Some((stamp, camera, alpha));
    }

    pub(super) fn prepare(
        &mut self,
        list: &horizon_client::join_seq::sweep::Sweep<super::tnt::PrimedTnt>,
        camera: DVec3,
        alpha: f64,
    ) {
        if self.current(list.stamp(), camera, alpha) {
            return;
        }
        self.at = None;
        self.rows.clear();
        self.rows.reserve(256);
        for slice in list.parts().slices() {
            horizon_client::par::extend_frame(
                slice,
                slice.len() >= 8192,
                &mut self.rows,
                |part, out| {
                    for tnt in part {
                        if let Some(at) = Self::nearby(tnt.previous, tnt.position, camera, alpha) {
                            out.push((tnt.id, at));
                        }
                    }
                },
            );
        }
        self.at = Some((list.stamp(), camera, alpha));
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
    ///
    /// Stream in the original order. A large group can have a million casters
    /// and only a few in shadow range, so don't materialize all the positions.
    pub(in crate::game) fn visit_shadow_casters(
        &self,
        alpha: f64,
        nearby_tnt: Option<&[(u32, DVec3)]>,
        mut emit: impl FnMut((DVec3, f32, f32)),
    ) {
        let position = |p, q| lerp(p, q, alpha);
        mob_casters(&self.mobs, alpha).for_each(&mut emit);
        let item = shadow_params("minecraft:item");
        for i in self.dropped.iter().filter(|i| !self.render_canceled(i.id)) {
            emit((position(i.previous, i.position), item.0, item.1));
        }
        let orb = shadow_params("minecraft:experience_orb");
        for o in self.orbs.iter().filter(|o| !self.render_canceled(o.id)) {
            emit((position(o.previous, o.position), orb.0, orb.1));
        }
        // Text, block and item displays (DisplayRenderer's shadow radius).
        self.text_displays
            .iter()
            .filter(|(id, _)| !self.render_canceled(**id as u32))
            .filter_map(|(_, d)| d.shadow(alpha))
            .for_each(&mut emit);
        let mut object = |id: u32, (radius, strength), at| {
            if !self.hides_as_camera(id) && !self.render_canceled(id) {
                emit((at, radius, strength));
            }
        };
        let params = shadow_params("minecraft:boat");
        for b in &self.boats {
            object(b.id, params, position(b.previous, b.position));
        }
        let params = shadow_params("minecraft:minecart");
        for c in &self.carts {
            object(c.id, params, position(c.previous, c.position));
        }
        let params = shadow_params("minecraft:tnt");
        // The entity list and its cached shadow candidates can be unchanged
        // while more blasts finish. Filter when visiting either source.
        let done = self.completed_tnt();
        if let Some(rows) = nearby_tnt {
            for &(id, at) in rows {
                if !done.is_some_and(|ids| ids.contains(id)) {
                    object(id, params, at);
                }
            }
        } else {
            for t in &self.tnts {
                if !done.is_some_and(|ids| ids.contains(t.id)) {
                    object(t.id, params, position(t.previous, t.position));
                }
            }
        }
        let params = shadow_params("minecraft:falling_block");
        for f in &self.falling {
            object(f.id, params, position(f.previous, f.position));
        }
        // An end crystal never moves itself. Its old position is its own.
        let params = shadow_params("minecraft:end_crystal");
        for c in &self.crystals {
            object(c.id, params, position(c.position, c.position));
        }
        let params = shadow_params("minecraft:ender_dragon");
        for d in self.dragon.iter() {
            object(d.id, params, position(d.previous, d.position));
        }
    }

    #[cfg(test)]
    pub(in crate::game) fn entity_shadow_casters(&self, alpha: f64) -> Vec<(DVec3, f32, f32)> {
        let mut casters = Vec::new();
        self.visit_shadow_casters(alpha, None, |caster| casters.push(caster));
        casters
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
            game.tnts.push(crate::game::tnt::PrimedTnt {
                ticks: 0,
                attachment_lifetime: Default::default(),
                rotation: [0.0, 0.0],
                id: 903,
                position: tnt_at,
                previous: tnt_at,
                velocity: Vec3::ZERO,
                fuse: 400,
                on_ground: true,
                support: Default::default(),
                fall_distance: 0.0,
                stuck: Vec3::ZERO,
                in_water: false,
                owner: None,
                guest: None,
                primer: None,
                no_gravity: false,
                power: 4.0,
                used_portal: false,
                block_state: None,
                join: Default::default(),
                size_answer: None,
            });
            // A shot traveling from outside one side of the view to the
            // other still casts a shadow at the interpolated position.
            let mut shadows = super::TntShadows::default();
            let eye = DVec3::new(0.0, 64.0, 0.0);
            shadows.prepare(&game.tnts, eye, 0.5);
            assert!(shadows.rows.is_empty());
            shadows.prepare(&game.tnts, eye + DVec3::X * 5.0, 0.5);
            assert_eq!(shadows.rows[0].0, 903);
            game.tnts[0].previous.x = -20.0;
            shadows.prepare(&game.tnts, eye + DVec3::X * 5.0, 0.5);
            assert_eq!(shadows.rows, [(903, eye)]);
            shadows.prepare(&game.tnts, eye, 0.0);
            assert!(shadows.rows.is_empty());
            game.tnts[0].previous = tnt_at;
            let sand = game
                .pack
                .assets
                .registry
                .default_state("minecraft:sand")
                .unwrap();
            game.falling.push(Box::new(crate::game::FallingBlock {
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

            let casters = game.entity_shadow_casters(0.5);
            for (pos, radius, what) in [
                (DVec3::new(1.5, 64.0, 0.0), 0.8, "raft"),
                (DVec3::new(10.0, 64.5, 0.0), 0.7, "tnt minecart"),
                (DVec3::new(20.0, 64.0, 0.0), 0.5, "primed tnt"),
                (DVec3::new(30.5, 68.5, 0.5), 0.5, "falling sand"),
                (DVec3::new(40.5, 64.0, 0.5), 0.5, "end crystal"),
                (DVec3::new(50.0, 81.0, 0.0), 0.5, "ender dragon"),
            ] {
                assert!(
                    casters.contains(&(pos, radius, 1.0)),
                    "{what} casts a shadow of {radius} at {pos}: {casters:?}"
                );
            }
        });
    }
}
