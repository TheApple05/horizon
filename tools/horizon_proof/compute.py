"""Reduce independent cumulative counters over the frozen gameplay window."""

import re

from .proof_check import require
from .residency import fields, identity, number, parse

METRICS = ("cpu_core_ns", "gpu_busy_ns", "energy_uj")


def reduce_trace(profile, digest, lines):
    """Allow a unique modular delta only when the physical cap excludes a full turn."""
    fields(profile, "schema kind run device processes observer_sha256 workload_sha256 "
           "start_ns duration_ns max_gap_ns clock_error_ns cores max_power_uw modulus")
    require(profile["schema"] == "horizon-compute-1" and profile["kind"] == "capture",
            "wrong compute schema or source")
    for key in ("run", "device"):
        identity(profile[key])
    processes = profile["processes"]
    require(type(processes) is list and processes, "missing compute process tree")
    for name in processes:
        identity(name)
    require(processes == sorted(set(processes)), "invalid compute process tree")
    for key in ("observer_sha256", "workload_sha256"):
        value = profile[key]
        require(type(value) is str and re.fullmatch("[a-f0-9]{64}", value) and len(set(value)) > 1,
                "invalid compute binding")
    require(number(profile["clock_error_ns"]) == 0, "uncertain compute alignment")
    start = number(profile["start_ns"])
    end = number(start + number(profile["duration_ns"], 1))
    gap = number(profile["max_gap_ns"], 1)
    cores = number(profile["cores"], 1)
    power = number(profile["max_power_uw"], 1)
    modulus = profile["modulus"]
    fields(modulus, " ".join(METRICS))
    for m in modulus.values():
        require(type(m) is int and 1 < m <= 2**64, "invalid compute modulus")

    totals = dict.fromkeys(METRICS, 0)
    excess = 0
    last = None
    for seq, line in enumerate(lines):
        row = parse(line)
        fields(row, "seq ns profile_sha256 resets lost " + " ".join(METRICS))
        require(row["profile_sha256"] == digest, "foreign compute profile")
        require(number(row["seq"]) == seq and number(row["lost"]) == number(row["resets"]) == 0,
                "missing or reset compute sample")
        ns = number(row["ns"])
        for key in METRICS:
            require(number(row[key]) < modulus[key], "compute counter outside modulus")
        if last is None:
            require(ns == start, "missing initial compute sample")
        else:
            dt = ns - last["ns"]
            require(0 < dt <= gap and ns <= end, "invalid compute interval")
            # Cumulative energy is quantized to whole microjoules. Round
            # the physical cap up once per interval, never the observed work.
            limits = (cores * dt, dt, (power * dt + 999_999_999) // 10**9)
            for key, limit in zip(METRICS, limits):
                require(limit < modulus[key], "ambiguous compute rollover " + key)
                delta = (row[key] - last[key]) % modulus[key]
                require(delta <= limit, "impossible compute rate " + key)
                if key == "energy_uj":
                    # The cumulative meter can have one fractional unit of
                    # slack over any span, including one inside the run.
                    # Track maximum suffix excess in femtojoules.
                    excess = max(0, excess + delta * 10**9 - power * dt)
                    require(excess < 10**9, "inconsistent energy quantization")
                totals[key] += delta
        last = row
    require(last is not None and last["ns"] == end, "missing final compute sample")
    require(all(totals.values()), "zero compute total")
    return totals
