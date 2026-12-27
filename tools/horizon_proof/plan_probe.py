"""Audit the pinned view planner against an independent square, without game assets.
Usage: python3 plan_probe.py /path/to/horizon > plan_results.json
Requires rustc with edition 2021. Only accepts the reviewed source hash.
"""

from collections import defaultdict
import hashlib
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

PIN = "7535b39bb4c7a82ed45527ef67f60c3ab458b831"
LOD = "crates/horizon-client-render/src/lod.rs"
SHA = "ab922f3d0cc07a48e4ab06b95bb94b905b13bc907cd94d1d4190a0879c801bea"
EDGE = 29_999_984
POINT = EDGE - 4

MAIN = """
fn main() {
    let mut args = std::env::args().skip(1);
    let pos = [args.next().unwrap().parse().unwrap(), args.next().unwrap().parse().unwrap()];
    let p = Plan::with_previous(pos, 12, MAX_CHUNKS, &Plan::default(), 0, false, None);
    println!("{}", p.nodes.len());
    for k in p.nodes.iter().filter(|k| !p.split.contains(k)) {
        let [x, _, z] = k.origin();
        println!("{} {} {}", x, z, k.size());
    }
}
"""


def audit(tiles, point, edge=EDGE):
    # Half-open integer rectangles. Track union and multiply covered area separately.
    events = defaultdict(list)
    hits = 0
    for x, z, width in tiles:
        hits += x <= point[0] < x + width and z <= point[1] < z + width
        left, right = max(-edge, x), min(edge, x + width)
        lo, hi = max(-edge, z), min(edge, z + width)
        if left < right and lo < hi:
            events[left].append((lo, hi, 1))
            events[right].append((lo, hi, -1))
    length = defaultdict(int)
    last = -edge
    covered = multiple = 0
    for x in sorted(events):
        prev, active = -edge, 0
        for z, delta in sorted(length.items()):
            area = (x - last) * (z - prev)
            if active > 0:
                covered += area
            if active > 1:
                multiple += area
            active += delta
            assert active >= 0
            prev = z
        assert active == 0
        for a, b, delta in events[x]:
            for k, d in ((a, delta), (b, -delta)):
                length[k] += d
                if not length[k]:
                    del length[k]
        last = x
    assert not length
    total = (2 * edge) ** 2
    return dict(
        missing_area=total - covered,
        missing_pct=round((total - covered) * 100 / total, 8),
        multiple_area=multiple,
        opposite_point_owners=hits,
    )


def run(root):
    source = (root / LOD).read_bytes().replace(b"\r\n", b"\n")
    if hashlib.sha256(source).hexdigest() != SHA:
        raise SystemExit(
            "Unreviewed source. Use the exact pinned lod.rs or port this test into the new crate."
        )
    lines = source.decode().splitlines(keepends=True)
    # Keep the exact planner geometry. Replace only the hash set type. No game-specific deps.
    rs = "use std::collections::HashSet as FxHashSet;\n"
    rs += "".join(lines[22:23] + lines[86:197] + lines[627:816]) + "}\n" + MAIN
    with TemporaryDirectory() as d:
        program = Path(d) / "planner.rs"
        binary = Path(d) / "planner"
        # Trial B is only a fixed square indexing experiment, not an edit to the game.
        criterion = "if key.reach(camera) > i64::from(range) * i64::from(range) {"
        assert rs.count(criterion) == 1
        variant = rs.replace(criterion, f"if !key.overlaps([{-EDGE}, {-EDGE}, {EDGE}, {EDGE}]) {{")
        results = {}
        for name, body in [("view_radius", rs), ("square_index_trial", variant)]:
            program.write_text(body)
            results[name] = measure(program, binary)
    return dict(
        commit=PIN,
        source=LOD,
        source_sha256=SHA,
        lines="23, 87-197, 628-816",
        compiler=subprocess.check_output(["rustc", "--version"], text=True).strip(),
        detail=12,
        elevation=0,
        reduced=False,
        zoom=False,
        history="empty",
        distance_chunks=2**22,
        square_half_open=[-EDGE, EDGE],
        total_area=(2 * EDGE) ** 2,
        cases=results,
    )


def measure(program, binary):
    subprocess.run(
        ["rustc", "--edition=2021", "-A", "dead_code", str(program), "-o", str(binary)], check=True
    )
    results = []
    for x, z in [(0, 0), (POINT, 0), (-POINT, 0), (0, POINT), (0, -POINT)] + [
        (x, z) for x in (-POINT, POINT) for z in (-POINT, POINT)
    ]:
        text = subprocess.check_output([str(binary), str(x), str(z)], text=True).splitlines()
        tiles = [tuple(map(int, s.split())) for s in text[1:]]
        results.append(dict(camera=[x, z], nodes=int(text[0]), leaves=len(tiles), **audit(tiles, (-x, -z))))
    return results


if __name__ == "__main__":
    assert audit([(-2, -2, 4)], (0, 0), 2)["missing_area"] == 0
    trial = audit([(-2, -2, 2), (-2, -2, 2), (0, 0, 2)], (0, 0), 2)
    assert (trial["multiple_area"], trial["missing_area"], trial["opposite_point_owners"]) == (4, 8, 1)
    print(json.dumps(run(Path(sys.argv[1])), indent=2))
