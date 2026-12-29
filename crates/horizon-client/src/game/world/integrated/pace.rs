//! Present a slow world on completed server turns. The window
//! still runs every local-player tick. No level, packet or render work runs
//! under the lock protecting these timestamps.
use std::time::{Duration, Instant};

/// A local owner can take longer to apply a large turn than the server
/// takes to generate it. The local outbox intentionally accepts arbitrarily
/// large *individual* turns. Let it drain before producing the next one.
#[derive(Default)]
pub(super) struct Delivery {
    waiting: Option<Drain>,
}

struct Drain {
    bytes: usize,
    first: Instant,
    progress: Instant,
}

impl Delivery {
    /// The actual cadence of completed turns includes time spent handing
    /// the previous turn to the owner. The server's tick timer does not.
    pub(super) fn started(&self) -> Option<Instant> {
        self.waiting.as_ref().map(|w| w.first)
    }

    pub(super) fn defer(&mut self, now: Instant, pending: usize) -> bool {
        // Use hysteresis so a single frame releasing a few packets does
        // not start another full turn. Count the sender's retained runs
        // and the framed bytes still waiting for space in the local pipe.
        const ENTER: usize = 4 << 20;
        const LEAVE: usize = 1 << 20;
        if pending < if self.waiting.is_some() { LEAVE } else { ENTER } {
            self.waiting = None;
            return false;
        }
        // A closed connection or a client waiting on a tick must be able
        // to make progress. Never wait indefinitely for a receipt.
        let drain = self.waiting.get_or_insert(Drain {
            bytes: pending,
            first: now,
            progress: now,
        });
        if pending < drain.bytes {
            drain.progress = now;
        }
        drain.bytes = pending;
        if now.saturating_duration_since(drain.progress) >= Duration::from_secs(2) {
            self.waiting = None;
            return false;
        }
        true
    }
}

#[derive(Default)]
pub(crate) struct Pace {
    started: Option<Instant>,
    last_cost: Duration,
    owner_wait: Option<Instant>,
    completed: u64,
    displayed: Option<u64>,
    motion: Option<(Instant, Duration)>,
    held: bool,
    level_stopped: bool,
    // Local samples at the last three remote turn markers. A marker
    // reports completed work, not an acknowledgement of our latest move.
    views: [Option<[f64; 3]>; 3],
}

impl Pace {
    /// The integrated server's large local outbox has started draining.
    /// The owner may still be receiving a frozen world's initial entities.
    pub(super) fn wait_for_owner(&mut self, since: Option<Instant>) {
        self.owner_wait = since;
    }

    pub(crate) fn begin(&mut self, now: Instant) {
        // The server includes its delivery wait. If presentation started
        // during that wait, count only its remaining part on the next turn.
        self.started = Some(self.owner_wait.take().map_or(now, |at| at.max(now)));
    }

    /// A frozen integrated server still services connections every turn.
    /// Those turns can finish before the owner has received the freeze
    /// packet behind a long batch. They cannot advance client prediction.
    pub(crate) fn finish_turn(&mut self, now: Instant, level_ran: bool) {
        self.level_stopped = !level_ran;
        if level_ran {
            self.finish(now);
        }
    }

    fn finish(&mut self, now: Instant) {
        if let Some(start) = self.started.take() {
            self.last_cost = now.saturating_duration_since(start);
            self.completed = self.completed.wrapping_add(1);
        }
    }

    /// A negotiated marker follows all level changes for this turn. Use the
    /// server's actual work time, never packet jitter, for interpolation.
    pub(crate) fn receive(&mut self, now: Instant, cost: Duration, budget: Duration) {
        if cost.is_zero() {
            *self = Self::default();
            return;
        }
        // Allow one extra window for an early/late packet on a healthy server.
        self.started = now.checked_add(budget);
        self.last_cost = cost;
        self.completed = self.completed.wrapping_add(1);
    }

    /// Pause, export, replay and explicit tick controls own their clock.
    pub(crate) fn reset(&mut self) {
        self.displayed = None;
        self.motion = None;
        self.held = false;
    }

    /// Only gate prediction when an actual level turn has exceeded its
    /// budget. A client timing wobble on a healthy host is not overload.
    pub(crate) fn step(&mut self, now: Instant, budget: Duration) -> bool {
        if self.level_stopped {
            self.held = true;
            return false;
        }
        let previous = self.displayed.replace(self.completed);
        if previous.is_none()
            && self.last_cost > budget
            && let Some(since) = self.owner_wait
        {
            // The first ordinary tick can reach the client halfway through
            // a large pairing. Leaving the interpolation at 1 would snap
            // straight to the end of that tick for the rest of the wait.
            // Use only time we have actually observed, and never run any
            // extra prediction to make up for time spent frozen.
            let waited = now.saturating_duration_since(since);
            self.held = false;
            self.motion = Some((now, self.last_cost.saturating_add(waited)));
            self.owner_wait = Some(now);
            return true;
        }
        let overdue = self
            .started
            .is_some_and(|start| now.saturating_duration_since(start) > budget);
        if previous.is_none() || (!overdue && self.last_cost <= budget) {
            self.held = false;
            self.motion = None;
            return true;
        }
        self.held = previous == Some(self.completed);
        if !self.held {
            self.motion = Some((now, self.last_cost.max(budget)));
        }
        !self.held
    }

    pub(crate) fn note_view(&mut self, position: [f64; 3]) {
        self.views.rotate_right(1);
        self.views[0] = Some(position);
    }

    /// A remote spectator can otherwise travel several seconds before a
    /// stalled host next handles movement. Stretch the ordinary player tick
    /// gently, based on time observed here. No debt to replay on recovery.
    /// Receiving a turn or a release immediately restores the regular clock.
    pub(crate) fn spectator_target(&self, now: Instant, normal_ms: f32, at: [f64; 3]) -> f32 {
        let Some(start) = self.started.filter(|_| self.held) else {
            return normal_ms;
        };
        // receive already allowed one window of jitter. Leave another
        // normal interval before gradually winding down to a quarter rate.
        let elapsed_ms = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
        let late = (elapsed_ms - normal_ms).max(0.0);
        let base = normal_ms + (late * 0.5).min(normal_ms * 3.0);
        if late <= normal_ms * 2.0 {
            return base;
        }
        // The hub can receive a long run of moves in one turn. A fixed
        // quarter rate still let a visitor cross ten blocks in that run.
        // Ease off as the unconfirmed distance grows. Measure displacement
        // in all axes so a reversal restores control. Position samples
        // come from this client, never from a peer's proposed speed.
        let mut farthest = 0.0_f64;
        for &[x, y, z] in self.views.iter().flatten() {
            let [dx, dy, dz] = [at[0] - x, at[1] - y, at[2] - z];
            farthest = farthest.max(dx * dx + dy * dy + dz * dz);
        }
        if farthest <= 16.0 {
            return base;
        }
        // Bound the extra delay even on a silent connection. The window
        // still interpolates the existing motion and turns on every frame.
        let fraction = ((8.0 - farthest.sqrt() as f32) * 0.25).clamp(0.4, 1.0);
        (base / (fraction * fraction)).min(base.max(1250.0))
    }

    pub(crate) fn receiving(&self) -> bool {
        self.started.is_some()
    }

    #[cfg(feature = "testing")]
    pub(crate) fn completed(&self) -> u64 {
        self.completed
    }

    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn held(&self) -> bool {
        self.held
    }

    /// A held window tick must never rewind the last interpolation to zero.
    /// Do not extrapolate through an unconfirmed collision or detonation.
    pub(crate) fn fraction(&self, now: Instant) -> Option<f64> {
        if let Some((start, span)) = self.motion {
            Some((now.saturating_duration_since(start).as_secs_f64() / span.as_secs_f64()).min(1.0))
        } else {
            self.held.then_some(1.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mass_transfer_waits_only_while_it_is_draining() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut flow = Delivery::default();
        assert!(!flow.defer(at(0), 3 << 20));
        assert!(flow.defer(at(5), 26 << 20));
        assert!(flow.defer(at(1500), 2 << 20));
        assert!(flow.defer(at(3000), 2 << 20));
        assert_eq!(flow.started(), Some(at(5)));
        assert!(!flow.defer(at(3500), 2 << 20));
        assert_eq!(flow.started(), None);
        assert!(flow.defer(at(3501), 4 << 20));
        assert_eq!(flow.started(), Some(at(3501)));
        assert!(!flow.defer(at(3502), 0));
        assert!(!flow.defer(at(3503), 2 << 20));
    }

    #[test]
    fn prolonged_turn_holds_prediction_and_recovery_rejoins_the_window_clock() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let tick = Duration::from_millis(50);
        let mut clock = Pace::default();
        clock.begin(at(0));
        assert!(clock.step(at(5), tick));
        assert!(!clock.step(at(55), tick));
        assert_eq!(clock.fraction(at(95)), Some(1.0));
        assert!(!clock.step(at(155), tick));
        clock.finish(at(200));
        clock.begin(at(200));
        assert!(clock.step(at(205), tick));
        assert!(!clock.step(at(255), tick));
        assert_eq!(clock.fraction(at(305)), Some(0.5));
        assert_eq!(clock.fraction(at(440)), Some(1.0));
        clock.finish(at(450));
        assert!(clock.step(at(455), tick));
        clock.begin(at(456));
        clock.finish(at(488));
        assert!(clock.step(at(505), tick));
        assert_eq!(clock.fraction(at(519)), None);
        assert!(!clock.held());
    }

    #[test]
    fn large_frozen_pairing_animates_on_resume_without_counting_the_wait_twice() {
        let mut p = Pace::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let tick = Duration::from_millis(50);
        p.begin(start);
        p.finish_turn(at(2100), true);
        p.wait_for_owner(Some(at(2100)));
        p.reset(); // The local client has not received its unfreeze yet.
        assert!(p.step(at(5700), tick));
        assert!(!p.step(at(5750), tick));
        assert_eq!(p.fraction(at(8550)), Some(0.5));
        // begin uses the time the server started waiting.
        p.begin(at(2100));
        assert!(!p.step(at(10350), tick));
        p.finish_turn(at(10700), true);
        assert!(p.step(at(10700), tick));
        assert_eq!(p.fraction(at(13200)), Some(0.5));
        assert_eq!(p.fraction(at(16600)), Some(1.0));
        assert_eq!(p.completed, 2);
        p.wait_for_owner(Some(at(16650)));
        p.reset();
        assert_eq!(p.fraction(at(16700)), None);
        // Server-side pause cancelled delivery. No stale interval on resume.
        p.wait_for_owner(None);
        assert!(p.step(at(98000), tick));
        assert_eq!(p.fraction(at(98000)), None);
    }

    #[test]
    fn connection_only_turns_do_not_age_fuses_before_freeze_delivery() {
        let start = Instant::now();
        let tick = Duration::from_millis(50);
        let mut clock = Pace::default();
        clock.begin(start);
        assert!(clock.step(start + tick, tick));
        clock.finish_turn(start + tick * 20, true);
        assert!(clock.step(start + tick * 20, tick));
        for i in 21..55 {
            let now = start + tick * i;
            clock.begin(now);
            clock.finish_turn(now + tick / 2, false);
            assert!(!clock.step(now + tick, tick));
        }
        assert_eq!(clock.completed, 1);
        assert_eq!(clock.fraction(start + tick * 56), Some(1.0));
        // Once the freeze reaches the owner, explicit controls take over.
        clock.reset();
        clock.begin(start + tick * 60);
        clock.finish_turn(start + tick * 61, true);
        assert!(clock.step(start + tick * 61, tick));
        assert!(!clock.held());
    }

    #[test]
    fn remote_timing_tolerates_jitter_then_holds_and_releases() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let tick = Duration::from_millis(50);
        let mut clock = Pace::default();
        assert!(clock.step(start, tick));
        clock.receive(at(0), Duration::from_millis(18), tick);
        assert!(clock.step(at(70), tick));
        assert!(!clock.step(at(125), tick));
        clock.receive(at(200), Duration::from_millis(180), tick);
        assert!(clock.step(at(210), tick));
        assert!(!clock.step(at(260), tick));
        assert_eq!(clock.fraction(at(300)), Some(0.5));
        clock.receive(at(305), Duration::ZERO, tick);
        assert!(clock.step(at(310), tick));
        assert!(clock.step(at(700), tick));
        assert_eq!(clock.fraction(at(700)), None);
    }

    #[test]
    fn visitor_keeps_steering_through_a_stall_without_replaying_the_wait() {
        let mut clock = Pace::default();
        let start = Instant::now();
        let tick = Duration::from_millis(50);
        let at = |ms| start + Duration::from_millis(ms);
        clock.receive(start, Duration::from_secs(10), tick);
        assert!(clock.step(start, tick));
        assert!(!clock.step(at(50), tick));
        // A high reported cost cannot slow travel on its own.
        assert_eq!(clock.spectator_target(at(100), 50., [0.; 3]), 50.);
        let mut ticks = 0.;
        for frame in 1..=200 {
            ticks += 10. / clock.spectator_target(at(frame * 10), 50., [0.; 3]);
        }
        assert!((11.0..15.0).contains(&ticks));
        clock.receive(at(2000), tick, tick);
        assert_eq!(clock.spectator_target(at(2001), 50., [0.; 3]), 50.);
        assert!(clock.step(at(2001), tick));
        clock.receive(at(2010), Duration::ZERO, tick);
        assert_eq!(clock.spectator_target(at(5000), 50., [0.; 3]), 50.);
    }

    #[test]
    fn diagonal_flight_during_a_long_burst_eases_before_a_server_pullback() {
        let mut clock = Pace::default();
        let start = Instant::now();
        let tick = Duration::from_millis(50);
        let at = |ms| start + Duration::from_millis(ms);
        for i in 0..3 {
            clock.receive(start, tick, tick);
            clock.note_view([0.5 * f64::from(i), -f64::from(i), 0.0]);
        }
        assert!(clock.step(start, tick));
        assert!(!clock.step(at(150), tick));
        // The observer was two blocks into the descent at the last
        // marker, then held descent and strafe for the seven-second turn.
        let mut pos = [1.0_f64, -2.0, 0.0];
        let mut phase = 0.5;
        for frame in 16..=710 {
            phase += 10. / clock.spectator_target(at(frame * 10), 50., pos);
            if phase >= 1. {
                pos[0] += 0.25;
                pos[1] -= 0.375;
                phase -= 1.;
            }
        }
        let distance = pos[0].hypot(pos[1]);
        assert!((6.0..9.5).contains(&distance), "{distance}");
        assert!(clock.spectator_target(at(7110), 50., pos) > 200.);
        assert_eq!(clock.spectator_target(at(7110), 50., [0.; 3]), 200.);
        clock.receive(at(7120), tick, tick);
        assert_eq!(clock.spectator_target(at(7120), 50., pos), 50.);
        clock.receive(at(7130), Duration::ZERO, tick);
        assert_eq!(clock.views, [None; 3]);
    }

    #[test]
    fn no_work_in_flight_or_an_explicit_step_keeps_normal_timing() {
        let mut clock = Pace::default();
        let start = Instant::now();
        let tick = Duration::from_millis(50);
        assert!(clock.step(start, tick));
        assert!(clock.step(start + tick * 2, tick));
        clock.begin(start + tick * 3);
        assert!(clock.step(start + tick * 4, tick));
        assert!(!clock.step(start + tick * 5, tick));
        clock.reset();
        assert!(!clock.held());
        assert_eq!(clock.fraction(start + tick * 6), None);
        assert!(clock.step(start + tick * 7, tick));
    }
}
