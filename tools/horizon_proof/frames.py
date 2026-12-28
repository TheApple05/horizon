"""Join native gameplay frames to display, tick and input traces. See roadmap/1to1/frames.md."""

import argparse
from collections import Counter, deque
import hashlib
from itertools import zip_longest
import json
from pathlib import Path
import re
import sys

if __package__:
    from .proof_check import frame_trace, require, unique
else:
    from proof_check import frame_trace, require, unique

TICK = 50_000_000
BUDGET = 50_000
COLUMNS = {
    "render": 9, "gpu": 6, "present": 6, "ticks": 3, "inputs": 7, "intents": 5,
}


def read_csv(path, digest):
    """Strict signed decimal integers, no CSV quoting or header."""
    width = COLUMNS[path.stem]
    valid = re.compile(rb"-?[0-9]{1,19}(?:,-?[0-9]{1,19})*")
    with path.open("rb") as stream:
        while line := stream.readline(513):
            digest.update(line)
            data = line.rstrip(b"\r\n")
            require(len(line) <= 512 and valid.fullmatch(data), "malformed " + path.name)
            row = tuple(map(int, data.split(b",")))
            require(len(row) == width, "wrong field count in " + path.name)
            yield row


def header(data, names):
    obj = json.loads(data, object_pairs_hook=unique)
    require(type(obj) is dict and set(obj) == set(names.split()), "bad capture header")
    for k, v in obj.items():
        if k.endswith("sha256"):
            require(type(v) is str and re.fullmatch("[0-9a-f]{64}", v)
                    and len(set(v)) > 1, "bad " + k)
        elif k != "schema":
            require(type(v) is int and 0 <= v < 2**63, "bad " + k)
    return obj


class Gaps:
    """Exact through the budget, round larger gaps up to 12 significant binary digits."""

    def __init__(self):
        self.bins = Counter()
        self.streak = self.longest = self.misses = 0
        self.first = self.worst = None

    def add(self, gap, frame, sample, encoded, submission, start, finish, retire, query):
        bits = 0 if gap <= BUDGET else max(0, gap.bit_length() - 12)
        self.bins[(((gap - 1) >> bits) + 1) << bits] += 1
        self.streak = self.streak + 1 if gap > BUDGET else 0
        self.longest = max(self.longest, self.streak)
        self.misses += gap > BUDGET
        if self.worst is None or gap > self.worst["gap_ns"]:
            self.worst = dict(frame=frame, gap_ns=gap, sample_ns=sample, encode_ns=encoded - sample,
                              encode_to_submit_ns=submission - encoded, retirement_ns=retire,
                              queue_ns=None if query else start - submission,
                              gpu_span_ns=None if query else finish - start)
            if self.first is None and self.streak:
                self.first = self.worst

    def tails(self):
        count = sum(self.bins.values())
        ordered = sorted(self.bins.items(), reverse=True)
        result = {}
        for tail, name in [(5000, "p50"), (500, "p95"), (100, "p99"), (10, "p99.9"), (1, "p99.99")]:
            rank = count * tail // 10000
            for gap, n in ordered:
                if n > rank:
                    result[name] = gap
                    break
                rank -= n
        lows = {}
        for scale in (100, 1000):
            remaining = size = (count + scale - 1) // scale
            total = 0
            for gap, n in ordered:
                take = min(n, remaining)
                total += gap * take
                remaining -= take
                if not remaining:
                    break
            lows[f"slowest_1_in_{scale}"] = size * 10**9 // total
        return result, lows


class Response:
    def __init__(self, files, period):
        self.period = period
        self.files = files
        self.tick = next(files["ticks"], None)
        self.input = next(files["inputs"], None)
        self.present = next(files["present"], None)
        self.pending_ticks = deque()
        self.pending_inputs = deque()
        self.ticks = self.inputs = self.presents = self.covered_periods = 0
        self.published = self.last_scan = self.last_call = self.last_input = self.last_sampled = 0
        self.last_photon = 0
        self.counters = dict.fromkeys((
            "camera_to_retire_max_ns", "missed_ticks", "late_tick_views", "late_inputs", "late_presents", "avoidable_delay_ns",
            "input_to_photon_max_ns", "tick_to_view_max_ns", "sample_delay_max_ns", "max_scanout_gap_ns",
        ), 0)

    def sample(self, frame, sample_ns, snapshot, retire):
        c = self.counters
        c["camera_to_retire_max_ns"] = max(c["camera_to_retire_max_ns"], retire - sample_ns)
        while self.tick and self.tick[1] <= sample_ns:
            tick, ready, due = self.tick
            require(tick == self.ticks + 1 and max(self.published, (tick - 1) * TICK) <= ready,
                    "missing or unordered tick")
            # This is the first native completion sampling the publication.
            # A delayed presentation cannot redefine its own deadline.
            first_due = (retire + self.period - 1) // self.period
            require(due == first_due, "invalid tick opportunity")
            self.ticks, self.published = tick, ready
            c["missed_ticks"] += ready > tick * TICK
            # The measured due ID still has to match the GPU join. A backlog
            # of old samples must not postpone the independent response target.
            target = (ready + BUDGET + self.period - 1) // self.period
            self.pending_ticks.append((tick, ready, min(due, target)))
            while self.input and self.input[3] == tick:
                event, os_ns, sampled, _, first, visible, photon = self.input
                intent = next(self.files["intents"], None)
                require(intent and intent[0] == event == self.inputs + 1, "lost or reordered input")
                _, legal_sample, legal_tick, legal_present, deadline = intent
                require(self.last_input <= os_ns <= legal_sample <= sampled <= ready
                        and sampled >= self.last_sampled
                        and 1 <= legal_tick <= tick and 1 <= legal_present <= visible
                        and os_ns < photon and deadline >= legal_sample, "invalid input timeline")
                require(first == frame, "input missed first eligible native frame")
                require(visible > self.presents and
                        (not self.pending_inputs or visible >= self.pending_inputs[-1][0]),
                        "reordered input responses")
                self.pending_inputs.append((visible, photon, os_ns))
                excess = max(sampled - legal_sample, (tick - legal_tick) * TICK,
                             (visible - legal_present) * self.period, photon - deadline)
                c["late_inputs"] += excess > 0
                c["avoidable_delay_ns"] = max(c["avoidable_delay_ns"], excess)
                c["sample_delay_max_ns"] = max(c["sample_delay_max_ns"], sampled - os_ns)
                self.inputs, self.last_input, self.last_sampled = event, os_ns, sampled
                self.input = next(self.files["inputs"], None)
            self.tick = next(self.files["ticks"], None)
        require(snapshot == self.ticks, "stale or invented tick snapshot")

    def display(self, frame, generation, submitted, retire, duration):
        if not self.present or self.present[1] > frame:
            return
        pid, source, image, call, accepted, scanned = self.present
        require(pid == self.presents + 1 and source == frame and image == generation
                and 0 < retire <= duration, "missing, repeated or foreign presentation")
        require(max(self.last_call, submitted) <= call <= accepted <= scanned
                and scanned >= retire and scanned > self.last_scan, "invalid display path")
        c = self.counters
        c["late_presents"] += scanned > pid * self.period
        # A scan at exactly k * period belongs to the interval ending there.
        # With increasing timestamps, only a change of interval adds coverage.
        slot = (scanned - 1) // self.period
        if (self.last_scan - 1) // self.period < slot < duration // self.period:
            self.covered_periods += 1
        if self.last_scan:
            c["max_scanout_gap_ns"] = max(c["max_scanout_gap_ns"], scanned - self.last_scan)
        require(len(self.pending_ticks) <= 1, "skipped physical tick view")
        if self.pending_ticks:
            tick, ready, due = self.pending_ticks.popleft()
            require(self.tick is None or scanned < self.tick[1],
                    f"tick {tick} first scanned after replacement")
            require(pid >= due, f"tick {tick} precedes declared opportunity")
            c["late_tick_views"] += pid > due
            c["tick_to_view_max_ns"] = max(c["tick_to_view_max_ns"], scanned - ready)
            c["avoidable_delay_ns"] = max(c["avoidable_delay_ns"], (pid - due) * self.period)
        while self.pending_inputs and self.pending_inputs[0][0] == pid:
            _, photon, os_ns = self.pending_inputs.popleft()
            require(scanned <= photon <= duration, "photon before scanout or outside capture")
            # The ordered marker path spans scanouts. Batching actions into
            # one image can tie their timestamps, but cannot reverse them.
            require(photon >= self.last_photon, "reordered photon responses")
            self.last_photon = photon
            c["input_to_photon_max_ns"] = max(c["input_to_photon_max_ns"], photon - os_ns)
        self.presents, self.last_scan, self.last_call = pid, scanned, call
        self.present = next(self.files["present"], None)

    def finish(self, duration, inputs):
        require(self.tick is None and not self.pending_ticks and self.ticks == duration // TICK,
                "missing or unobserved tick")
        require(self.input is None and not self.pending_inputs and self.inputs == inputs
                and next(self.files["intents"], None) is None, "lost input or photon")
        require(self.present is None and self.presents == duration // self.period, "dropped required present")
        self.counters["dropped_required_presents"] = duration // self.period - self.covered_periods


def reduce_frames(profile_path, folder, *, native_csv=None):
    data = profile_path.read_bytes()
    plan = header(data, "schema duration_ns present_period_ns inputs intents_sha256 workload_sha256")
    capture = header((folder / "capture.json").read_bytes(),
                     "profile_sha256 frames lost_events observer_overhead_ns clock_error_ns")
    duration, period = plan["duration_ns"], plan["present_period_ns"]
    require(plan["schema"] == "horizon-frames-1" and duration >= 10**9 and duration % TICK == 0
            and 0 < period <= TICK and plan["inputs"], "unsupported active window")
    require(hashlib.sha256(data).hexdigest() == capture["profile_sha256"]
            and not capture["lost_events"], "wrong profile or trace losses")
    hashes = {name: hashlib.sha256() for name in COLUMNS}
    files = {k: read_csv((profile_path.parent if k == "intents" else folder) / f"{k}.csv", h)
             for k, h in hashes.items()}
    response = Response(files, period)
    gaps, queries = Gaps(), Counter()
    queue_max = 0

    def completions():
        nonlocal queue_max
        prev = None
        for render, gpu in zip_longest(files["render"], files["gpu"]):
            require(render and gpu, "missing render or GPU completion")
            frame, generation, camera, snapshot, sample, encoded, submitted, native, correct = render
            fid, image, start, end, retire, query = gpu
            require(frame == fid and generation == image, "GPU join mismatch")
            require(native == 1 and correct == 1, f"generated or incorrect frame {frame}")
            require(generation >= 0 and camera >= 0 and sample <= encoded <= submitted < retire,
                    "invalid frame stages")
            require(0 <= query <= 4, "invalid query status")
            if query == 0:
                require(submitted <= start < end <= retire and start and end, "invalid query span")
                queue_max = max(queue_max, start - submitted)
            else:
                require(start == end == 0, "unexpected timestamps on missing query")
            queries[("successful", "missing", "invalid", "failed", "unresolved")[query]] += 1
            if prev:
                old_image, old_camera, old_sample, old_submit, last = prev
                require(generation > old_image and camera > old_camera, "duplicate buffer or camera")
                require(sample >= old_sample and submitted >= old_submit and retire > last,
                        "reordered frame stages")
                gaps.add(retire - last, frame, sample, encoded, submitted, start, end, retire, query)
            if 0 < retire <= duration:
                response.sample(frame, sample, snapshot, retire)
                response.display(frame, generation, submitted, retire, duration)
            elif retire <= 0:
                require(snapshot == 0, "invalid leading guard snapshot")
            elif sample <= duration:
                require(snapshot == response.ticks, "invalid trailing guard snapshot")
            else:
                # After the capture only a range can be checked. The guard
                # cannot go backwards or reference a tick yet to start.
                require(response.ticks <= snapshot <= sample // TICK + 1,
                        "invalid post-window snapshot")
            prev = generation, camera, sample, submitted, retire
            if native_csv is not None:
                require(next(native_csv, "").strip() == f"{frame},{retire}", "foreign native completion")
            yield f"{frame},{retire}"
        if native_csv is not None:
            require(next(native_csv, None) is None, "trailing native completions")

    timeline = hashlib.sha256()
    try:
        count, rolling, worst = frame_trace(completions(), duration, timeline=timeline)
        require(capture["frames"] == count, "frame count mismatch")
        response.finish(duration, plan["inputs"])
        require(hashes["intents"].hexdigest() == plan["intents_sha256"], "wrong input schedule")
    finally:
        for stream in files.values():
            stream.close()
    error = capture["clock_error_ns"]
    c = response.counters
    c.setdefault("missed_ticks", 0)
    failed = (not error and (rolling < 20000 or worst > BUDGET or c["missed_ticks"]
                             or c["late_presents"] or c["dropped_required_presents"]
                             or c["late_tick_views"] or c["late_inputs"]))
    incomplete = error or queries["successful"] != count + 2
    tails, lows = gaps.tails()
    return dict(status="MISSED" if failed else "OPEN" if incomplete else "WITHIN_TRACE",
                workload_sha256=plan["workload_sha256"],
                **capture, **c, observed_ns=duration, native_frames=count, queries=dict(queries),
                rolling_observed=rolling, min_rolling_native_frames_lower=None if error else rolling,
                max_gap_ns_upper=worst + 2 * error, queue_max_observed_ns=queue_max,
                missed_frame_intervals=gaps.misses, longest_miss_streak=gaps.longest,
                first_miss=gaps.first, worst=gaps.worst, gap_percentile_upper_ns=tails,
                fps_lows_lower=lows, ticks=response.ticks, inputs=response.inputs,
                presents=response.presents, timeline_sha256=timeline.hexdigest(),
                stream_sha256={k: h.hexdigest() for k, h in hashes.items()})


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", type=Path)
    parser.add_argument("folder", type=Path)
    args = parser.parse_args(argv)
    try:
        result = reduce_frames(args.profile, args.folder)
    except (OSError, ValueError, TypeError, KeyError, RuntimeError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))
    return 0 if result["status"] == "WITHIN_TRACE" else 1


if __name__ == "__main__":
    sys.exit(main())
