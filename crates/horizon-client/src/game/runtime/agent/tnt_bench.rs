//! Test-build only. Sample on the level thread, including every tick a control
//! client misses. Reading the drain from the window never waits for a blast.
use crate::game::{Dim, Game, integrated::NO_ANSWER};
use horizon_client::Result;
use horizon_core::{
    fast_hash::{FxHashSet, FxHasher},
    position::BlockPos,
    random::RandomSource,
};
use horizon_gameplay::tnt::PrimedTnt;
use serde_json::{Value, json};
use std::{
    hash::{Hash, Hasher},
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Default)]
pub(in crate::game) struct Feed {
    rows: Vec<Value>,
    overflow: bool,
}

pub(in crate::game) type Reader = Arc<Mutex<Feed>>;

// Report client prediction separately from the level thread. A common
// generation during a hold is evidence about when work could start, not
// permission to reuse collisions, callbacks or a world-border decision.
type Generation = (horizon_client::join_seq::ListStamp, (u64, u64));

struct Held {
    generation: Generation,
    frame: u64,
    since: Instant,
}

#[derive(Default)]
pub(super) struct Prediction {
    held: Option<Held>,
    rows: Vec<Value>,
    slow_polls: Vec<Value>,
    polls_missed: usize,
    missed: usize,
}

pub(in crate::game) struct Step {
    start: Instant,
    before: usize,
    held: Option<Held>,
}

impl Game<'_> {
    pub(in crate::game) fn tnt_poll_timer(&self) -> Option<Instant> {
        self.agent.tnt_prediction.as_ref().map(|_| Instant::now())
    }

    /// Snapshot only expensive turns and only in an instrumented flight.
    /// Packet counts exclude bundles already pending at the start of this turn.
    pub(in crate::game) fn finish_tnt_poll(
        &mut self,
        started: Instant,
        before_tick: bool,
        admission_ms: f64,
        limit: Option<usize>,
        count: usize,
        direct: usize,
    ) {
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        if ms < 25.0 {
            return;
        }
        let waiting = self.pending_tnt_discards();
        let Some(probe) = self.agent.tnt_prediction.as_mut() else {
            return;
        };
        if probe.slow_polls.len() >= 64 {
            probe.polls_missed += 1;
            return;
        }
        let remaining = self
            .remote
            .as_ref()
            .map_or(0, |r| r.session.queued_events());
        probe.slow_polls.push(json!({
            "frame":self.frames,"poll_ms":ms,"admission_ms":admission_ms,
            "before_tick":before_tick,"limit":limit,"turn":count,"direct":direct,
            "remaining":remaining,"live":self.tnts.len(),"expired":waiting
        }));
    }

    pub(in crate::game) fn note_tnt_hold(&mut self, held: bool) {
        let Some(probe) = self.agent.tnt_prediction.as_mut() else {
            return;
        };
        let generation = (self.tnts.stamp(), self.world.chunks.touch_cursor());
        if !held || self.tnts.is_empty() {
            probe.held = None;
        } else if probe
            .held
            .as_ref()
            .is_none_or(|h| h.generation != generation)
        {
            probe.held = Some(Held {
                generation,
                frame: self.frames,
                since: Instant::now(),
            });
        }
    }

    pub(in crate::game) fn start_tnt_step(&mut self) -> Option<Step> {
        let held = self.agent.tnt_prediction.as_mut()?.held.take();
        (!self.tnts.is_empty()).then(|| Step {
            start: Instant::now(),
            before: self.tnts.len(),
            held: held
                .filter(|h| h.generation == (self.tnts.stamp(), self.world.chunks.touch_cursor())),
        })
    }

    pub(in crate::game) fn finish_tnt_step(&mut self, step: Step) {
        let elapsed = step.start.elapsed();
        let Some(probe) = self.agent.tnt_prediction.as_mut() else {
            return;
        };
        // Bound output independently of the control client's poll rate.
        if probe.rows.len() == 64 {
            probe.missed += 1;
            return;
        }
        let (frames, ms) = step.held.map_or((0, 0.0), |h| {
            (
                self.frames.saturating_sub(h.frame),
                step.start.duration_since(h.since).as_secs_f64() * 1000.0,
            )
        });
        probe.rows.push(json!({
            "frame": self.frames, "before": step.before, "after": self.tnts.len(),
            "predict_ms": elapsed.as_secs_f64() * 1000.0, "stable_frames": frames, "stable_ms": ms
        }));
    }
}

#[derive(Default)]
struct Audit {
    moved: FxHashSet<u32>,
    exploded: FxHashSet<u32>,
    touched: FxHashSet<[i32; 3]>,
    contact_count: u64,
    drop_count: u64,
    audience: std::collections::BTreeMap<i32, u32>,
    digest: FxHasher,
    first_held_sound: bool,
    trace_from: usize,
    remaining: usize,
}

impl Audit {
    /// Bounded diagnostics only. Each record includes the digest *through*
    /// this event, so the first mismatch can be located inside a long turn.
    fn record(&mut self, done: usize, event: std::fmt::Arguments<'_>) {
        self.remaining -= 1;
        eprintln!(
            "tnt-audit {} {:016x} {event}",
            done + 1,
            self.digest.finish()
        );
        if self.remaining == 0 {
            self.trace_from = usize::MAX;
            eprintln!("tnt-audit record limit reached");
        }
    }
}

pub(in crate::game) struct Probe {
    reader: Reader,
    origin: Instant,
    first_id: u32,
    primed: usize,
    moved: usize,
    exploded: usize,
    hits: usize,
    ticks: usize,
    audit: Option<Audit>,
    stages: Option<[f64; 5]>,
    tracking: [usize; 2],
}

impl Probe {
    pub(in crate::game) fn timer(&self) -> Option<Instant> {
        self.stages.as_ref().map(|_| Instant::now())
    }

    pub(in crate::game) fn lap(&mut self, timer: &mut Instant, index: usize) {
        let now = Instant::now();
        if let Some(ms) = &mut self.stages {
            ms[index] += now.duration_since(*timer).as_secs_f64() * 1e3;
        }
        *timer = now;
    }

    pub(in crate::game) fn track_lookups(&mut self, states: usize, misses: usize) {
        self.tracking[0] += states;
        self.tracking[1] += misses;
    }

    // Log the first queued sound only. Its timing is a delivery detail and
    // must stay out of the world digest used for mechanical comparisons.
    pub(in crate::game) fn held_sound(
        &mut self,
        ready: usize,
        sounds: &[horizon_client::audio::CapturedSound],
    ) {
        if let Some(audit) = &mut self.audit
            && !audit.first_held_sound
            && let Some(sound) = sounds.get(ready)
        {
            audit.first_held_sound = true;
            eprintln!(
                "tnt-audio turn={} blasts={} ready={ready} queued={} event={} at={:?} entity={} except={}",
                self.ticks + 1,
                self.exploded,
                sounds.len(),
                sound.event,
                sound.position,
                sound.entity.is_some(),
                sound.except_entity.is_some(),
            );
        }
    }

    pub(in crate::game) fn prime(&mut self) {
        self.primed += 1;
    }

    pub(in crate::game) fn moved(&mut self, t: &PrimedTnt) {
        self.moved += 1;
        if let Some(a) = &mut self.audit {
            a.moved.insert(t.id);
            a.digest.write_u32(t.id.wrapping_sub(self.first_id));
            a.digest.write_i32(t.fuse);
            for v in [t.position, t.velocity] {
                [v.x, v.y, v.z].map(f64::to_bits).hash(&mut a.digest);
            }
            t.on_ground.hash(&mut a.digest);
            t.in_water.hash(&mut a.digest);
            if self.ticks >= a.trace_from {
                a.record(
                    self.ticks,
                    format_args!(
                        "move {} {} {:?} {:?} {} {}",
                        t.id.wrapping_sub(self.first_id),
                        t.fuse,
                        t.position,
                        t.velocity,
                        t.on_ground,
                        t.in_water
                    ),
                );
            }
        }
    }

    pub(in crate::game) fn block(&mut self, pos: [i32; 3], state: u32) {
        if let Some(a) = &mut self.audit {
            a.touched.insert(pos.map(|n| n >> 4));
            (1u8, pos, state).hash(&mut a.digest);
            if self.ticks >= a.trace_from {
                a.record(self.ticks, format_args!("block {pos:?} {state}"));
            }
        }
    }

    pub(in crate::game) fn contact(&mut self, id: u32, exposure: f32, raw: f32, push: [f64; 3]) {
        if let Some(a) = &mut self.audit {
            a.contact_count += 1;
            (
                2u8,
                id.wrapping_sub(self.first_id),
                exposure.to_bits(),
                raw.to_bits(),
                push.map(f64::to_bits),
            )
                .hash(&mut a.digest);
            if self.ticks >= a.trace_from {
                a.record(
                    self.ticks,
                    format_args!(
                        "contact {} {exposure:?} {raw:?} {push:?}",
                        id.wrapping_sub(self.first_id)
                    ),
                );
            }
        }
    }

    pub(in crate::game) fn loot(&mut self, pos: [i32; 3], item: &str, count: u32, damage: u32) {
        if let Some(a) = &mut self.audit {
            a.drop_count += u64::from(count);
            (3u8, pos, item, count, damage).hash(&mut a.digest);
            if self.ticks >= a.trace_from {
                a.record(
                    self.ticks,
                    format_args!("loot {pos:?} {item:?} {count} {damage}"),
                );
            }
        }
    }

    pub(in crate::game) fn blast(
        &mut self,
        id: u32,
        center: [f64; 3],
        hits: usize,
        targets: impl FnOnce() -> Vec<[i32; 3]>,
        host: Option<&crate::game::lan::LanHost>,
    ) {
        self.exploded += 1;
        self.hits += hits;
        if let Some(a) = &mut self.audit {
            a.exploded.insert(id);
            a.digest.write_u32(id.wrapping_sub(self.first_id));
            center.map(f64::to_bits).hash(&mut a.digest);
            targets().as_slice().hash(&mut a.digest);
            if self.ticks >= a.trace_from {
                a.record(
                    self.ticks,
                    format_args!("blast {} {center:?} {hits}", id.wrapping_sub(self.first_id)),
                );
            }
            // A separate full scan checks the normal spatially indexed
            // broadcast. Use each player's feet at this blast, not where
            // either player or charge was at the beginning of the turn.
            if let Some(host) = host {
                for guest in &host.hub.guests {
                    let [x, y, z] = guest.position;
                    let d2 =
                        (x - center[0]).powi(2) + (y - center[1]).powi(2) + (z - center[2]).powi(2);
                    if d2 < 4096.0 && host.hub.here(guest) {
                        *a.audience.entry(guest.entity_id).or_default() += 1;
                    }
                }
            }
        }
    }

    pub(in crate::game) fn finish(
        &mut self,
        began: Instant,
        network: std::time::Duration,
        world: &horizon_client::world::World,
        live: usize,
        drops: usize,
        host: Option<&crate::game::lan::LanHost>,
    ) {
        let elapsed = began.elapsed().as_secs_f64() * 1e3;
        self.ticks += 1;
        let audit = self.audit.as_mut().map(|a| {
            let mut sections: Vec<_> = a.touched.drain().collect();
            sections.sort_unstable();
            let value = json!({
                "hit_sections":sections,
                "contacts":std::mem::take(&mut a.contact_count),
                "drop_items":std::mem::take(&mut a.drop_count),
                "audience": std::mem::take(&mut a.audience),
                "distinct_moved": a.moved.len(), "distinct_blasts": a.exploded.len(),
                "digest": format!("{:016x}", a.digest.finish()),
            });
            a.digest = FxHasher::default();
            a.moved.clear();
            a.exploded.clear();
            value
        });
        let mut row = json!({
            "stage_ms":self.stages, "index":self.ticks, "game_time":world.game_time, "world_ms":elapsed,
            "network_ms":network.as_secs_f64() * 1e3,
            "end_ms":self.origin.elapsed().as_secs_f64() * 1e3,
            "primed":self.primed, "moved":self.moved, "blasts":self.exploded,
            "block_hits":self.hits, "live":live, "drops":drops, "audit":audit,
        });
        if self.audit.is_some() {
            // Two wall-clock flights can submit the same input at different
            // server ticks. Record the authority's state separately from the
            // TNT digest, without advancing either random stream.
            row["level_random"] = json!({
                "state": world.random.state(),
                "cached_gaussian_bits": world.random.cached_gaussian().map(f64::to_bits),
            });
        }
        if (self.audit.is_some() || self.stages.is_some())
            && let Some(host) = host
        {
            let mut pending = [0usize; 2];
            for g in &host.hub.guests {
                let remote = g.address != horizon_client::lan::conn::MEMORY_ADDRESS;
                if !remote && self.audit.is_some() {
                    row["owner_pose"] = json!({
                        "position": g.position, "creative": g.creative(),
                        "spectator": g.spectator(), "flying": g.abilities.flying,
                    });
                }
                let bytes = &mut pending[usize::from(remote)];
                *bytes = (*bytes).max(g.sender.delivery_bytes());
            }
            row["outbox_bytes"] = json!({"local":pending[0], "remote":pending[1]});
        }
        if let Some(ms) = &mut self.stages {
            row["tracking"] = json!({"states":self.tracking[0],"uuid_lookups":self.tracking[1]});
            ms.fill(0.0);
        }
        self.tracking = [0; 2];
        self.moved = 0;
        self.primed = 0;
        self.exploded = 0;
        self.hits = 0;
        let mut feed = self.reader.lock().unwrap();
        if feed.rows.len() < 8192 {
            feed.rows.push(row);
        } else {
            feed.overflow = true;
        }
    }
}

fn in_box(lo: [i32; 3], hi: [i32; 3]) -> impl Fn(f64, f64, f64) -> bool {
    move |x, y, z| {
        [x, y, z]
            .into_iter()
            .enumerate()
            .all(|(i, v)| f64::from(lo[i]) <= v && v < f64::from(hi[i]) + 1.0)
    }
}

impl Game<'_> {
    // A consistent server-side sample. Called only between test intervals or
    // while stepping the game one tick at a time, never on the timed hot path.
    fn inspect_load(&self, lo: [i32; 3], hi: [i32; 3]) -> Value {
        let mut result = self.server_blocks_json(lo, hi);
        result["time"] = json!(self.world.game_time);
        let mut inventory = Vec::new();
        for y in lo[1]..=hi[1] {
            for z in lo[2]..=hi[2] {
                for x in lo[0]..=hi[0] {
                    if let Some(be) = self.world.block_entities.get(&(x, y, z))
                        && !be.slots().is_empty()
                    {
                        let slots: Vec<_> = be
                            .slots()
                            .iter()
                            .map(|s| s.as_ref().map(|s| self.stack_value(s)))
                            .collect();
                        inventory.push(json!([x, y, z, slots]));
                    }
                }
            }
        }
        result["inventory"] = json!(inventory);
        let inside = in_box(lo, hi);
        let mut entities = Vec::new();
        for m in self.mobs.iter().filter(|m| !m.removed) {
            let p = m.position;
            if inside(p.x, p.y, p.z) {
                let kind = m.kind.id.as_str();
                let profession = (kind == "minecraft:villager")
                    .then(|| horizon_client::mobs::villager::reported_profession(m));
                entities.push(json!({"id":m.id,"type":kind,"p":[p.x,p.y,p.z],
                    "hp":m.health,"target":m.ai.target.is_some(),"path":m.ai.nav.path.is_some(),
                    "profession":profession}));
            }
        }
        for c in &self.carts {
            let p = c.position;
            if inside(p.x, p.y, p.z) {
                entities.push(json!({"id":c.id,"type":"minecraft:minecart","p":[p.x,p.y,p.z]}));
            }
        }
        self.collect_loot(inside, &mut entities);
        result["entities"] = json!(entities);
        result
    }

    fn collect_loot(&self, inside: impl Fn(f64, f64, f64) -> bool, entities: &mut Vec<Value>) {
        for d in &self.dropped {
            let p = d.position;
            if inside(p.x, p.y, p.z) {
                entities.push(json!({"id":d.id,"type":"minecraft:item","p":[p.x,p.y,p.z],
                    "stack":self.stack_value(&d.stack)}));
            }
        }
        for o in &self.orbs {
            let p = o.position;
            if inside(p.x, p.y, p.z) {
                entities.push(
                    json!({"id":o.id,"type":"minecraft:experience_orb","p":[p.x,p.y,p.z],
                    "xp":i64::from(o.value) * i64::from(o.count)}),
                );
            }
        }
    }

    pub(in crate::game) fn tnt_bench(&mut self, args: &[&str]) -> Result<Value> {
        // One census after delivery, outside the measured window. The live
        // fixture allocates sequential ids with a repeating 20-tick offset.
        if let ["fuses", base, count, ticks] = args {
            let base: u32 = base.parse()?;
            let count: usize = count.parse()?;
            let ticks: i32 = ticks.parse()?;
            if !(1..=1_000_000).contains(&count) || !(1..80).contains(&ticks) {
                return Err("expected 1 to 1000000 rows and 1 to 79 turns".into());
            }
            let mut seen = vec![0u64; count.div_ceil(64)];
            let (mut same, mut predicted, mut unexpected, mut duplicate) = (0, 0, 0, 0);
            let mut first = None;
            for t in &self.tnts {
                let i = t.id.wrapping_sub(base) as usize;
                if i >= count {
                    unexpected += 1;
                    continue;
                }
                let bit = 1u64 << (i % 64);
                if seen[i / 64] & bit != 0 {
                    duplicate += 1;
                }
                seen[i / 64] |= bit;
                let expected = 80 + (i % 20) as i32 - ticks;
                match expected.checked_sub(t.fuse) {
                    Some(0) => same += 1,
                    Some(1) => predicted += 1,
                    _ => {
                        unexpected += 1;
                        first.get_or_insert((t.id, t.fuse, expected));
                    }
                }
            }
            return Ok(
                json!({"tracked":self.tnts.len(), "matches":same, "one_ahead":predicted,
                "unexpected":unexpected, "duplicate":duplicate, "first_mismatch":first,
                "expired_waiting":self.pending_tnt_discards()}),
            );
        }
        // A single actor turn for the entire loot census. This never walks
        // terrain. Ordinary block inspections retain their normal volume cap.
        if let ["loot", side] = args {
            let side: i32 = side.parse()?;
            if !(1..=100).contains(&side) {
                return Err("expected side 1 to 100".into());
            }
            let edge = -(side / 2);
            let high = edge + side - 1;
            let lo = [edge - 16, 200 + edge - 35, edge - 16];
            let hi = [high + 16, 200 + high + 16, high + 16];
            let server = self
                .integrated
                .as_ref()
                .ok_or("requires an integrated test world")?;
            return server
                .call(move |g| {
                    g.in_owner_level(move |g| {
                        let mut entities = Vec::new();
                        g.collect_loot(in_box(lo, hi), &mut entities);
                        json!({"lo":lo, "hi":hi, "entities": entities})
                    })
                })
                .ok_or_else(|| NO_ANSWER.into());
        }
        if let ["inspect", xyz @ ..] = args {
            if xyz.len() != 6 {
                return Err("inspect X Y Z X Y Z".into());
            }
            let mut corners = [[0; 3]; 2];
            for (coord, n) in corners.iter_mut().flatten().zip(xyz) {
                *coord = n.parse()?;
            }
            let (lo, hi) = super::block_box(corners[0], corners[1])?;
            let server = self
                .integrated
                .as_ref()
                .ok_or("requires an integrated test world")?;
            return server
                .call(move |g| g.in_owner_level(move |g| g.inspect_load(lo, hi)))
                .ok_or_else(|| NO_ANSWER.into());
        }
        if args == ["clip", "start"] {
            let renderer = self.renderer.as_mut().ok_or("no renderer")?;
            let size = renderer.begin_live_sample()?;
            // The game mixer writes the WAV in output frames. Take its
            // cursor beside the live sampler's origin, after GPU setup.
            let audio = self.audio.capture_snapshot();
            return Ok(json!({
                "size": size,
                "audio_frame": audio.active.then_some(audio.frames_pushed),
            }));
        }
        if args == ["clip", "finish"] {
            let renderer = self.renderer.as_mut().ok_or("no renderer")?;
            let audio = self.audio.capture_snapshot();
            let (frames, micros) = renderer.finish_live_sample()?;
            return Ok(json!({
                "frames": frames, "elapsed_us": micros,
                "audio_end_frame": audio.active.then_some(audio.frames_pushed),
            }));
        }
        if args == ["effects"] {
            return Ok(json!({
                "viewer":self.remote.as_ref().map(|r| r.entity_id),
                "sounds": self.audio.census(), "heard": self.audio.heard,
                "particles": self.particles.made(), "pickups": self.pickups.made(),
            }));
        }
        if args == ["wire"] {
            let server = self
                .integrated
                .as_ref()
                .ok_or("requires an integrated test world")?;
            return server
                .call(|g| {
                    let mut samples = Vec::new();
                    if let Some(host) = &g.lan {
                        for guest in &host.hub.guests {
                            if let Some((input, output)) = guest.sender.wire_bytes() {
                                samples.push(
                                    json!({"name":guest.name,"received":input,"sent":output}),
                                );
                            }
                        }
                    }
                    json!({"connections":samples})
                })
                .ok_or_else(|| NO_ANSWER.into());
        }
        if args == ["read"] || args == ["view"] {
            let Feed { rows, overflow } = if args == ["read"] {
                let feed = self.agent.tnt_feed.as_ref().ok_or("no active TNT probe")?;
                std::mem::take(&mut *feed.lock().unwrap())
            } else {
                Feed::default()
            };
            let first = self.tnts.first().map(|t| {
                json!({
                    "id":t.id, "fuse":t.fuse, "p":[t.position.x, t.position.y, t.position.z]
                })
            });
            let [prepared, retired, cached] = self.entity_draw.tnt.last_gather();
            // A moving camera, an advancing tick clock and an interpolated
            // TNT model are three different observations. Keep the sample
            // bounded and follow the same joins while the list is stable.
            let mut models = Vec::new();
            if prepared != 0 && self.tnts.len() >= 8192 {
                for k in [2, 3, 5, 7, 9] {
                    let t = &self.tnts[k * self.tnts.len() / 11];
                    if let Some((center, scale, lit)) = self.entity_draw.tnt.live.last_visible(t) {
                        models.push(json!({"id":t.id, "center":center, "lit":lit, "scale":scale}));
                    }
                }
            }
            let pose = self.player.as_ref().map(|p| {
                json!({
                    "position":[p.position.x, p.position.y, p.position.z],
                    "yaw":self.yaw,"pitch":self.pitch,"flying":p.flying,"health":p.health.health()
                })
            });
            let mut result = json!({"rows":rows, "overflow":overflow, "tracked":self.tnts.len(), "first":first, "pose":pose,
                    "level_fraction":self.frame_world_partial_tick(),
                    "external_markers":self.remote.as_ref().map_or(0, |r| r.level_pace.completed()),
                    "holding":self.integrated.as_ref().is_some_and(|s| s.holding_presentation())
                        || self.remote.as_ref().is_some_and(|r| r.level_pace.held()),
                    "queued_events":self.remote.as_ref().map_or(0, |r| r.session.queued_events()),
                    "ingress_pressure":self.remote.as_ref().is_some_and(|r| r.session.ingress_pressure(16_384)),
                    "client_backlog":self.remote_backlog(),
                    "client_frozen":self.clock.frozen(),
                    "expired_waiting":self.pending_tnt_discards(),
                    "terminal_poses":self.tnt_flashes().len(),
                    "progress_ids":self.completed_tnt().map_or(0, |done| done.count()),
                    "gathered_models":prepared, "gathered_finished":retired, "cached_poses":cached,
                    "prepared_sample":models,
                    "explosion_sounds":self.audio.heard.get("minecraft:entity.generic.explode").copied().unwrap_or(0),
                    "frame":self.frames, "recorded":self.frame_stats.recorded_frames()});
            if args == ["read"]
                && let Some(probe) = self.agent.tnt_prediction.as_mut()
            {
                result["prediction"] = json!({
                    "steps": std::mem::take(&mut probe.rows),
                    "missed": std::mem::take(&mut probe.missed),
                    "slow_polls":std::mem::take(&mut probe.slow_polls),
                    "polls_missed":std::mem::take(&mut probe.polls_missed),
                });
            }
            return Ok(result);
        }
        let ["start", kind, side, rest @ ..] = args else {
            return Err(
                "usage: tnt-bench start chain|live|burst|track SIDE [audit|profile] or tnt-bench read"
                    .into(),
            );
        };
        let audit = rest == ["audit"];
        let profile = rest == ["profile"];
        let side: i32 = side.parse()?;
        if !(1..=100).contains(&side) || !(rest.is_empty() || audit || profile) {
            return Err("expected side 1 to 100 and optional audit".into());
        }
        let fuse = match *kind {
            "live" => Some(80),
            "burst" => Some(20),
            "track" | "chain" => None,
            _ => return Err("unknown TNT scene".into()),
        };
        let track = *kind == "track";
        let feed = Reader::default();
        let reader = feed.clone();
        let server = self
            .integrated
            .as_ref()
            .ok_or("requires an integrated test world")?;
        let (count, flight, start_id) = server
            .call(move |game| {
                game.in_owner_level(move |g| {
                    let flight = g.lan.as_ref().and_then(|host| {
                        let player = host.hub.guests.iter().find(|guest| {
                            guest.address == horizon_client::lan::conn::MEMORY_ADDRESS
                        })?;
                        Some((
                            player.creative(),
                            player.spectator(),
                            player.abilities.flying,
                        ))
                    });
                    if g.dim != Dim::Overworld
                        || !g.clock.frozen()
                        || g.clock.stepping()
                        || g.clock.sprinting()
                    {
                        return Err("freeze the overworld before starting".into());
                    }
                    if !track && !g.tnts.is_empty() {
                        return Err("test scene already has primed TNT".into());
                    }
                    let lo = -(side / 2);
                    let edge = lo..lo + side;
                    if !track
                        && edge
                            .clone()
                            .any(|x| edge.clone().any(|z| !g.world.loaded(x, z)))
                    {
                        return Err("load the entire test area first".into());
                    }
                    let start_id = g.next_entity.wrapping_add(1);
                    g.agent.tnt_probe = Some(Probe {
                        origin: Instant::now(),
                        first_id: g.next_entity,
                        reader,
                        ticks: 0,
                        primed: 0,
                        moved: 0,
                        exploded: 0,
                        hits: 0,
                        audit: audit.then(|| Audit {
                            trace_from: std::env::var("HORIZON_TEST_TNT_TRACE")
                                .ok()
                                .and_then(|s| s.parse::<usize>().ok())
                                .and_then(|tick| tick.checked_sub(1))
                                .unwrap_or(usize::MAX),
                            remaining: 4096,
                            ..Audit::default()
                        }),
                        stages: profile.then_some([0.0; 5]),
                        tracking: [0; 2],
                    });
                    if !track {
                        g.world.random.set_seed(42);
                    }
                    if let Some(base) = fuse {
                        // Set up a dense volume via the normal constructor. No test
                        // code replaces movement, tracking, detonation or damage.
                        for y in 0..side {
                            for z in edge.clone() {
                                for x in edge.clone() {
                                    let n = (y * side + z - lo) * side + x - lo;
                                    let angle = f64::from(n % 997) * (std::f64::consts::TAU / 997.);
                                    let ticks = base + if base == 80 { n % 20 } else { 0 };
                                    g.add_primed_tnt(
                                        BlockPos::new(x, 200 + lo + y, z),
                                        angle,
                                        ticks,
                                        None,
                                        None,
                                    );
                                }
                            }
                        }
                    }
                    Ok::<_, String>((g.tnts.len(), flight, start_id))
                })
            })
            .ok_or(NO_ANSWER)??;
        self.agent.tnt_feed = Some(feed);
        self.agent.tnt_prediction =
            std::env::var_os("HORIZON_PROFILE").map(|_| Prediction::default());
        Ok(
            json!({"initial_live":count,"audit":audit,"loot_census":true,"start_id":start_id,
            "owner_flight":flight.map(|(creative,spectator,flying)|json!({
                "creative":creative, "spectator":spectator, "flying":flying
            })),
            "tnt_row_bytes":std::mem::size_of::<PrimedTnt>()}),
        )
    }
}
