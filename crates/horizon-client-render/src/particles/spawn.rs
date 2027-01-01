//! Particle creation and server particle-event admission.
use super::*;

impl ParticleEngine {
    /// Each live TNT offers an ordinary smoke particle. Keep each offer's
    /// position and private seed in FIFO order. Unlike a general provider its
    /// constructor consumes no shared randoms and never ticks at creation.
    /// Group admission can then reject it without constructing a whole particle.
    pub fn add_tnt_smoke(&mut self, positions: impl Iterator<Item = [f64; 3]>) {
        let ty = ParticleType::Smoke;
        let smoke = ParticleOptions::simple(ty);
        // Staging costs an extra pass when the entire batch fits. Estimate
        // pressure here only to choose the path. Admission still runs in FIFO order.
        let count = positions.size_hint().0;
        let room = GROUP_THINNING_START.saturating_sub(self.particles.len());
        let room = self
            .live_limit
            .map_or(room, |n| room.min(n.saturating_sub(self.len())));
        if count < 4096
            || count < room.saturating_sub(self.pending.len())
            || self.requested.is_some()
            || self.created_requests.is_some()
            || !mod_api::__private::mods().is_empty()
            || mod_api::__private::listened(mod_api::HookId::ClientParticleAdded)
            || mod_api::__private::listened(mod_api::HookId::ClientParticleOptions)
            || self.polytone_overrides.contains_key(&ty)
            || self
                .polytone
                .as_ref()
                .is_some_and(|r| r.modifies_particles())
            || ty.override_limiter()
        {
            for p in positions {
                self.add(&smoke, p, [0.0; 3]);
            }
            return;
        }
        let mut offers = Vec::new();
        for p in positions {
            // Decreased consumes a level draw even for a distant charge.
            if self.should_create(&smoke, p, false, false) {
                offers.push((p, self.seeds.next_long()));
            }
        }
        if !offers.is_empty() {
            self.made_counts[ty as usize] += offers.len() as u64;
            self.pending.push(PendingParticle::TntSmoke {
                offers,
                set: self.set_of(ty),
                sprite: self.first(ty),
            });
        }
    }

    pub(super) fn admit_tnt_smoke(
        &mut self,
        offers: Vec<([f64; 3], i64)>,
        set: Option<u32>,
        sprite: Sprite,
    ) {
        let smoke = ParticleOptions::simple(ParticleType::Smoke);
        for (position, seed) in offers {
            if self.live_limit.is_none_or(|limit| self.len() < limit)
                && self.group_has_space(self.particles.len())
            {
                // Preserve the age-zero sprite and set resolved at request
                // time, even across a resource reload before admission.
                let mut q = self
                    .make_standard(&smoke, position, [0.0; 3], seed, None)
                    .expect("ordinary smoke always has a quad");
                q.set = set;
                q.sprite = sprite.clone();
                self.particles.push(q);
            }
        }
    }

    /// `ClientPacketListener.handleParticleEvent` for `ServerLevel.sendParticles`.
    pub fn send_particles(
        &mut self,
        options: &ParticleOptions,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
    ) {
        if count == 0 {
            let v = [speed * spread[0], speed * spread[1], speed * spread[2]];
            self.add(options, at, v);
            return;
        }
        for _ in 0..count {
            let r = &mut self.random;
            let p = [
                at[0] + r.next_gaussian() * spread[0],
                at[1] + r.next_gaussian() * spread[1],
                at[2] + r.next_gaussian() * spread[2],
            ];
            let v = [
                r.next_gaussian() * speed,
                r.next_gaussian() * speed,
                r.next_gaussian() * speed,
            ];
            self.add(options, p, v);
        }
    }
    /// `ParticleEngine.createParticle`: always spawned, but `ParticleEngine.add`
    /// drops a spore blossom air particle once `ParticleLimit.SPORE_BLOSSOM` is full.
    pub fn create(&mut self, options: &ParticleOptions, p: [f64; 3], v: [f64; 3]) {
        if let Some(requests) = &mut self.created_requests {
            requests.push((options.clone(), p, v));
            return;
        }
        // `client_particle_added` then `client_particle_options`: a mod may
        // cancel the particle, or recolour or resize it through its
        // options, before it is made; without a listener this costs one
        // check.
        let Some(options) = self.particle_added(options, p, v) else {
            return;
        };
        let options = &*options;
        let seed = self.seeds.next_long();
        let pending_before = self.pending.len();
        if let Some(mut particle) = self.make(options, p, v, seed) {
            self.made_counts[options.ty as usize] += 1;
            // Resource packs' Polytone particle modifiers (#11486), once as it spawns.
            if let Some(registry) = &self.polytone
                && registry.modifies_particles()
            {
                let id = match &options.mod_particle {
                    Some(name) => name.clone(),
                    None => format!("minecraft:{}", options.ty.name()).into(),
                };
                polytone::modify(registry, &id, options.source.as_deref(), &mut particle);
            }
            // The provider has drawn, so rejecting here keeps vanilla's RNG order.
            // shortcut: counts live plus queued particles by scanning instead of
            // vanilla's counted map; use a counter if spore spawning shows in profiles.
            if particle.ty == ParticleType::SporeBlossomAir
                && self.particles.len() + self.pending.len() >= SPORE_BLOSSOM_LIMIT
                && self
                    .particles
                    .iter()
                    .chain(self.pending.iter().filter_map(PendingParticle::ordinary))
                    .filter(|q| q.ty == ParticleType::SporeBlossomAir)
                    .count()
                    >= SPORE_BLOSSOM_LIMIT
            {
                return;
            }
            self.pending.push(PendingParticle::Ordinary(particle));
        } else if self.pending.len() > pending_before {
            // `make` queued a non-quad particle instead of returning one
            // (the elder guardian apparition): it was still made.
            self.made_counts[options.ty as usize] += 1;
        }
    }
}

/// `Mth.nextDouble(random, min, max)`.
pub(super) fn next_double_between(random: &mut impl RandomSource, min: f64, max: f64) -> f64 {
    if min >= max {
        min
    } else {
        random.next_double() * (max - min) + min
    }
}
