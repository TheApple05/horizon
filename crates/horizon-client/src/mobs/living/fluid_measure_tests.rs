//! `check_fall_damage` reuses the dry own-box fluid measure `base_tick` took
//! when nothing changed; every outcome here is what vanilla's second measure
//! gives, with values worked out independently of the implementation.
use super::*;
use crate::health::{DamageLevel, TestLevel};
use crate::mobs::ai::tick_effects;
use crate::mobs::world::with_built_test_world;
use crate::mobs::{MobTypes, ModEffectTicks};
use std::sync::Arc;

const FALL_DISTANCE: f64 = 8.0;
const FALL_DAMAGE: f32 = 5.0;
const LANDING_DUST: i32 = 80;

fn build_floor(
    world: &mut crate::world::World,
    registry: &horizon_world::registry::BlockRegistry,
    water: bool,
    stored_only: bool,
) {
    world
        .chunks
        .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
    let stone = registry.default_state("minecraft:stone").unwrap();
    world.set(0, 0, 0, stone).unwrap();
    if water {
        let water = registry.default_state("minecraft:water").unwrap();
        if stored_only {
            assert!(world.set_stored(0, 1, 0, water));
        } else {
            world.set(0, 1, 0, water).unwrap();
        }
    }
}

fn falling_pig(types: &MobTypes) -> Mob {
    let mut m = Mob::new(
        1,
        Arc::new(types.types["minecraft:pig"].clone()),
        Vec3::new(0.5, 1.0, 0.5),
        0.0,
    );
    m.on_ground = true;
    m.fall_distance = FALL_DISTANCE;
    m
}

fn dry_measured_pig(types: &MobTypes, w: &MobWorld) -> Mob {
    let mut m = falling_pig(types);
    m.update_fluids(w, &mut Vec::new());
    assert!(m.fluids.is_dry());
    m
}

fn landing(m: &mut Mob, w: &MobWorld) -> (f32, f64, Option<i32>) {
    let mut events = Vec::new();
    let mut test_level = TestLevel::new(0);
    let start = m.health;
    m.check_fall_damage(w, &mut test_level.level(), Vec3::ZERO, &mut events);
    let dust = events.iter().find_map(|e| match e {
        MobEvent::LandingDust { count, .. } => Some(*count),
        _ => None,
    });
    (start - m.health, m.fall_distance, dust)
}

#[test]
fn a_dry_fluid_measure_keeps_the_fall_damage_and_dust() {
    let mut out = None;
    let ran = with_built_test_world(
        &[],
        |w, r| build_floor(w, r, false, false),
        |w, types| {
            let mut m = dry_measured_pig(types, w);
            out = Some(landing(&mut m, w));
        },
    );
    if !ran {
        return;
    }
    // Entity.checkFallDamage: 8 blocks over a safe fall of 3 is 5 damage, and
    // the dust is (int)(150 * min(0.2 + 5/15, 2.5)) = 80.
    assert_eq!(out, Some((FALL_DAMAGE, 0.0, Some(LANDING_DUST))));
}

#[test]
fn a_world_change_forces_the_fluid_measure_again() {
    let mut saved = None;
    let ran = with_built_test_world(
        &[],
        |w, r| build_floor(w, r, false, false),
        |w, types| {
            saved = Some(dry_measured_pig(types, w));
        },
    );
    if !ran {
        return;
    }
    let mut m = saved.unwrap();
    let mut out = None;
    let ran = with_built_test_world(
        &[],
        |w, r| build_floor(w, r, true, false),
        |w, _| {
            out = Some(landing(&mut m, w));
        },
    );
    if !ran {
        return;
    }
    // The water written at y 1 puts the pig in water: the repeated measure
    // resets the fall before any landing damage or dust.
    assert_eq!(out, Some((0.0, 0.0, None)));
}

struct NoopModEffect;
impl ModEffectTicks for NoopModEffect {
    fn tick_mod_effect(
        &self,
        _: &mut DamageLevel<'_>,
        _: usize,
        _: &mut Mob,
        _: i32,
        _: i32,
    ) -> bool {
        true
    }
    fn effect_expired(&self, _: u32, _: usize, _: i32, _: &mut bool) {}
}

#[test]
fn a_mod_effect_tick_forces_the_fluid_measure_again() {
    let mut saved = None;
    let ran = with_built_test_world(
        &[],
        |w, r| build_floor(w, r, false, false),
        |w, types| {
            saved = Some(dry_measured_pig(types, w));
        },
    );
    if !ran {
        return;
    }
    let mut m = saved.unwrap();
    let mut out = None;
    let ran = with_built_test_world(
        &[],
        |w, r| build_floor(w, r, true, true),
        |w, _| {
            m.add_effect("testfx:fluid_measure", 10, 0);
            m.extra.effects.last_mut().unwrap().registry_index = Some(0);
            let mut test_level = TestLevel::new(0);
            tick_effects(
                &mut m,
                crate::test_resources::server_loop_context(),
                &mut test_level.level(),
                Some(&NoopModEffect),
                |_| {},
            );
            assert_eq!(m.extra.effects[0].duration, 9);
            let mut events = Vec::new();
            let start = m.health;
            let mut test_level = TestLevel::new(0);
            m.check_fall_damage(w, &mut test_level.level(), Vec3::ZERO, &mut events);
            let dust = events.iter().find_map(|e| match e {
                MobEvent::LandingDust { count, .. } => Some(*count),
                _ => None,
            });
            out = Some((start - m.health, m.fall_distance, dust));
        },
    );
    if !ran {
        return;
    }
    // A mod effect tick ran between the measures, so the water the stored
    // block put in at the same revision is measured instead of reused dry.
    assert_eq!(out, Some((0.0, 0.0, None)));
}

#[test]
fn a_mount_forces_the_fluid_measure_again() {
    let mut saved = None;
    let ran = with_built_test_world(
        &[],
        |w, r| build_floor(w, r, false, false),
        |w, types| {
            saved = Some(dry_measured_pig(types, w));
        },
    );
    if !ran {
        return;
    }
    let mut m = saved.unwrap();
    let mut out = None;
    let ran = with_built_test_world(
        &[],
        |w, r| build_floor(w, r, true, true),
        |w, _| {
            m.extra.mount = Some(7);
            out = Some(landing(&mut m, w));
        },
    );
    if !ran {
        return;
    }
    // Mounted between the measures, the pig measures the stored water anew
    // and its fall is reset, with no damage or dust.
    assert_eq!(out, Some((0.0, 0.0, None)));
}
