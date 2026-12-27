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

#[derive(Default)]
struct Audit {
    moved: FxHashSet<u32>,
    exploded: FxHashSet<u32>,
    digest: FxHasher,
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
        }
    }

    pub(in crate::game) fn blast(
        &mut self,
        id: u32,
        center: [f64; 3],
        hits: usize,
        targets: &[[i32; 3]],
    ) {
        self.exploded += 1;
        self.hits += hits;
        if let Some(a) = &mut self.audit {
            a.exploded.insert(id);
            a.digest.write_u32(id.wrapping_sub(self.first_id));
            center.map(f64::to_bits).hash(&mut a.digest);
            targets.hash(&mut a.digest);
        }
    }

    pub(in crate::game) fn finish(&mut self, began: Instant, time: i64, live: usize, drops: usize) {
        let elapsed = began.elapsed().as_secs_f64() * 1e3;
        self.ticks += 1;
        let audit = self.audit.as_mut().map(|a| {
            let value = json!({
                "distinct_moved": a.moved.len(), "distinct_blasts": a.exploded.len(),
                "digest": format!("{:016x}", a.digest.finish()),
            });
            a.digest = FxHasher::default();
            a.moved.clear();
            a.exploded.clear();
            value
        });
        let row = json!({
            "stage_ms":self.stages, "index":self.ticks, "game_time":time, "world_ms":elapsed,
            "end_ms":self.origin.elapsed().as_secs_f64() * 1e3,
            "primed":self.primed, "moved":self.moved, "blasts":self.exploded,
            "block_hits":self.hits, "live":live, "drops":drops, "audit":audit,
        });
        if let Some(ms) = &mut self.stages {
            ms.fill(0.0);
        }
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

impl Game<'_> {
    pub(in crate::game) fn tnt_bench(&mut self, args: &[&str]) -> Result<Value> {
        if args == ["read"] {
            let feed = self.agent.tnt_feed.as_ref().ok_or("no active TNT probe")?;
            let Feed { rows, overflow } = std::mem::take(&mut *feed.lock().unwrap());
            let pose = self.player.as_ref().map(|p| {
                json!({
                    "position":[p.position.x, p.position.y, p.position.z],
                    "yaw":self.yaw,"pitch":self.pitch,"flying":p.flying,"health":p.health.health()
                })
            });
            return Ok(
                json!({"rows":rows, "overflow":overflow, "tracked":self.tnts.len(), "pose":pose}),
            );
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
        let count = server
            .call(move |game| {
                game.in_owner_level(move |g| -> std::result::Result<usize, String> {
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
                    g.agent.tnt_probe = Some(Probe {
                        origin: Instant::now(),
                        first_id: g.next_entity,
                        reader,
                        ticks: 0,
                        primed: 0,
                        moved: 0,
                        exploded: 0,
                        hits: 0,
                        audit: audit.then(Audit::default),
                        stages: profile.then_some([0.0; 5]),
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
                    Ok(g.tnts.len())
                })
            })
            .ok_or(NO_ANSWER)??;
        self.agent.tnt_feed = Some(feed);
        Ok(json!({"initial_live":count,"audit":audit}))
    }
}
