"""An exact HLC1 byte bound for a specified finite partition and codec search.

Run python3 -m tools.lod_column_proof --help from a trusted repo checkout.
Certificates contain costs and column numbers only. No game files are needed.
"""
import argparse
import bisect
import hashlib
import io
import itertools
import json
import struct
from pathlib import Path
import zlib

from . import lod_column_bench as c

SCHEMA = "hlc1-partitions-v1"
MAX_EDGES = 100_000
MAX_PROOF_BYTES = 12 << 20
FIELDS = set("schema cap stride chunk cuts zlib edges prefix_bytes winner bytes greedy "
             "source_sha256 winner_sha256".split())


def require(ok, why):
    if not ok:
        raise ValueError(why)


def unique(pairs):
    result = {}
    for k, v in pairs:
        require(k not in result, "duplicate field")
        result[k] = v
    return result


def costs(page):
    """All legal HLC1 local codecs. A null entry means the representation is ineligible."""
    original = b"".join(page)
    result = [len(original)]
    for code in range(1, len(c.CODECS)):
        src = original if code == 1 else c.transform(page, code)
        if src is None:
            result.append(None)
        else:
            size = len(c.deflate(src))
            result.append(size if size <= len(original) else None)
    return result


def reference_costs(page):
    """Regenerate each plane from spans, without the encoder's pruning rules."""
    raw = b"".join(page)
    heads, planes, gaps, indexed = [], [], [], []
    ids = {}
    for col in page:
        start, _ = c.prefix(col, 0)
        heads.append(col[:start])
        last = 0
        for lo, hi, mat, light in c.SPAN.iter_unpack(col[start:]):
            idx = ids.setdefault(mat, len(ids))
            delta, height = (lo - last) % 65536, (hi - lo) % 65536
            for target, a, b in ((planes, lo, hi), (gaps, delta, height)):
                target.append(struct.pack("BB6sBB2s", a % 256, b % 256, mat, a // 256, b // 256, light))
            if idx < 255:
                indexed.append(bytes((delta % 256, height % 256, idx, delta // 256, height // 256)) + light)
            last = hi

    def transpose(rows):
        return b"".join(map(bytes, zip(*rows)))

    def length(buf):
        if len(buf) <= len(raw):
            # Pin the compressor here so a change to the encoder's helper
            # cannot silently change the domain of an existing certificate.
            encoder = zlib.compressobj(6, wbits=-15)
            size = len(encoder.compress(buf)) + len(encoder.flush())
            if size <= len(raw):
                return size
        return None

    head = b"".join(heads)
    palette = None
    if len(ids) < 256:
        palette = length(head + bytes([len(ids)]) + b"".join(ids) + transpose(indexed))
    return [len(raw), length(raw), length(head + transpose(planes)), length(head + transpose(gaps)), palette]


def domain(cap, stride, chunk):
    require(type(cap) is int and 1 <= cap <= c.MAX_INPUT, "invalid page limit")
    require(type(stride) is int and 1 <= stride <= 16384, "invalid stride")
    source = c.synthetic()
    key, rows, _ = c.read_hlod(io.BytesIO(source))
    if chunk is not None:
        require(type(chunk) is int and 0 <= chunk < len(rows), "invalid sorted chunk number")
        rows = [rows[chunk]]
    units = [v for _, _, row in rows for v in c.columns(row)]
    offsets = list(itertools.accumulate(map(len, units), initial=0))
    # Include the greedy baseline exactly, even when it uses off-grid boundaries.
    boundaries = itertools.accumulate((len(p) for p in c.partition(rows, cap)), initial=0)
    cuts = sorted(set(range(0, len(units), stride)) | set(boundaries))
    endbytes = [offsets[p] for p in cuts]
    count = sum(j - bisect.bisect_left(endbytes, size - cap)
                for j, size in enumerate(endbytes))
    require(count <= MAX_EDGES, "edge limit exceeded, increase stride or select one chunk")
    return key, rows, units, cuts, endbytes, hashlib.sha256(source).hexdigest()


def build(key, rows, units, path):
    """Serialize the chosen pages and all framing, including the directory checksum."""
    meta = c.HEADER.pack(b"HLC1", key, rows[0][0] >> 5, rows[0][1] >> 5, len(rows), len(path))
    meta += b"".join(c.SLOT.pack((x & 31) + (z & 31) * 32) for x, z, _ in rows)
    blocks = []
    for start, stop in path:
        header, block = c.best(units[start:stop])
        meta += header
        blocks.append(block)
    return meta + c.CRC.pack(zlib.crc32(meta)) + b"".join(blocks)


def search(cap, stride, chunk=None):
    key, rows, units, cuts, endbytes, fingerprint = domain(cap, stride, chunk)
    dist, parent, edges = [0], [None], []
    for j, stop in enumerate(cuts[1:], 1):
        candidates = []
        for i in range(bisect.bisect_left(endbytes, endbytes[j] - cap), j):
            options = costs(units[cuts[i]:stop])
            edges.append([i, j, options])
            candidates.append((dist[i] + c.PAGE.size + min(x for x in options if x is not None), i))
        length, at = min(candidates)
        dist.append(length)
        parent.append(at)
    path = [len(cuts) - 1]
    while path[-1]:
        path.append(parent[path[-1]])
    path.reverse()
    blob = build(key, rows, units, [(cuts[i], cuts[j]) for i, j in itertools.pairwise(path)])
    return dict(schema=SCHEMA, cap=cap, stride=stride, chunk=chunk, cuts=cuts,
                zlib=zlib.ZLIB_RUNTIME_VERSION, edges=edges, prefix_bytes=dist, winner=path,
                bytes=len(blob), greedy=len(c.serialize(key, rows, cap)), source_sha256=fingerprint,
                winner_sha256=hashlib.sha256(blob).hexdigest())


def vector(values, length=None):
    require(type(values) is list and (length is None or len(values) == length)
            and all(type(x) is int and x >= 0 for x in values), "invalid integer vector")
    return values


def verify(proof):
    """Recompute every legal edge and byte cost. A witness must attain the bound."""
    require(type(proof) is dict and set(proof) == FIELDS and proof["schema"] == SCHEMA, "bad schema")
    cap = proof["cap"]
    key, rows, units, cuts, endbytes, fingerprint = domain(cap, proof["stride"], proof["chunk"])
    require(proof["source_sha256"] == fingerprint, "fixture changed")
    require(vector(proof["cuts"]) == cuts and proof["zlib"] == zlib.ZLIB_RUNTIME_VERSION,
            "search space or implementation changed")
    require(type(proof["greedy"]) is int and len(c.serialize(key, rows, cap)) == proof["greedy"],
            "greedy control changed")
    n = len(cuts)
    dist = vector(proof["prefix_bytes"], n)
    require(dist[0] == 0, "nonzero initial cost")
    require(type(proof["edges"]) is list and len(proof["edges"]) <= MAX_EDGES, "invalid edge list")
    edges = {}
    for edge in proof["edges"]:
        require(type(edge) is list and len(edge) == 3, "bad edge")
        i, j, options = edge
        require(type(i) is int and type(j) is int and 0 <= i < j < n and (i, j) not in edges,
                "duplicate or invalid edge")
        require(type(options) is list and len(options) == len(c.CODECS)
                and all(v is None or (type(v) is int and v > 0) for v in options), "bad codec list")
        edges[i, j] = options

    # Traverse forward from each boundary, independently of the solver's
    # backward search. The inequalities telescope along every legal path.
    seen = 0
    for i, left in enumerate(cuts):
        for j in range(i + 1, n):
            if endbytes[j] - endbytes[i] > cap:
                break
            require((i, j) in edges, "missing edge")
            options = edges[i, j]
            page = units[left:cuts[j]]
            require(reference_costs(page) == options, "altered codec cost")
            for v in options:
                if v is not None:
                    require(dist[j] <= dist[i] + c.PAGE.size + v, "lower bound exceeds a path")
            seen += 1
    require(seen == len(edges), "ineligible edge")

    path = vector(proof["winner"])
    require(path and path[0] == 0 and path[-1] == n - 1, "missing endpoint")
    layout = []
    for i, j in itertools.pairwise(path):
        require((i, j) in edges, "invalid partition")
        layout.append((cuts[i], cuts[j]))
    blob = build(key, rows, units, layout)
    fixed = c.HEADER.size + c.SLOT.size * len(rows) + c.CRC.size
    require(type(proof["bytes"]) is int and len(blob) == dist[-1] + fixed
            == proof["bytes"] <= proof["greedy"], "unattained bound")
    require(hashlib.sha256(blob).hexdigest() == proof["winner_sha256"], "serialized bytes changed")
    for seed in (1234, 0, 79141):
        recovered_key, result, stats = c.reopen(blob, cap, seed)
        require((recovered_key, result) == (key, rows), "content mismatch")
    return dict(scope=SCHEMA, cap=cap, stride=proof["stride"], chunk=proof["chunk"],
                edges=seen, greedy=proof["greedy"], minimum_bytes=len(blob),
                pages=stats["pages"], product_ceiling="OPEN")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", type=Path)
    parser.add_argument("--create", action="store_true", help="generate a new proof and replay it")
    parser.add_argument("--cap", type=int, default=32768)
    parser.add_argument("--stride", type=int, default=64)
    parser.add_argument("--chunk", type=int, help="single sorted chunk in 0..63, omit for all 64")
    args = parser.parse_args()
    try:
        if args.create:
            proof = search(args.cap, args.stride, args.chunk)
        else:
            with args.file.open("rb") as source:
                data = source.read(MAX_PROOF_BYTES + 1)
            require(len(data) <= MAX_PROOF_BYTES, "oversized proof")
            proof = json.loads(data, object_pairs_hook=unique)
            require(type(proof) is dict and all(proof.get(k) == getattr(args, k)
                    for k in ("cap", "stride", "chunk")), "unexpected workload")
        summary = verify(proof)
        if args.create:
            with args.file.open("x", encoding="utf-8") as out:
                json.dump(proof, out, separators=(",", ":"))
                out.write("\n")
        print(json.dumps(summary, sort_keys=True))
    except (OSError, ValueError, RecursionError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
