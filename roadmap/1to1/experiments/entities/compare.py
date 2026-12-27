"""Compare two trusted Horizon entity batchers offline. Emit only raw paired CSV to stdout."""
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
BASE = '4bcd74458f919f4f109dc80bcc19dfe1742d531d'
MODULE = 'crates/horizon-client-render/src/gfx/entity_batch.rs'
VERTEX = 'crates/horizon-client-render/src/mesher.rs'


def baseline(path):
    return subprocess.check_output(['git', 'show', f'{BASE}:{path}'], cwd=ROOT)


def vertex(source):
    start = source.index(b'pub struct Vertex {')
    return source[source.rindex(b'#[repr(C)]', 0, start):source.index(b'}', start) + 1]


def main():
    old = baseline(MODULE)
    new = (ROOT / MODULE).read_bytes()
    shape = vertex(baseline(VERTEX))
    if shape != vertex((ROOT / VERTEX).read_bytes()):
        raise SystemExit('Vertex has changed. Review both layouts before comparing.')
    for label, data in [('previous', old), ('candidate', new), ('vertex', shape)]:
        print(label, hashlib.sha256(data).hexdigest(), file=sys.stderr)
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        (root / 'Cargo.toml').write_text("""[package]
name = "batch-comparison"
version = "0.0.0"
edition = "2024"
[dependencies]
bytemuck = { version = "=1.25.2", features = ["derive"] }
""", encoding='utf-8')
        (root / 'src').mkdir()
        (root / 'src/previous.rs').write_bytes(old)
        (root / 'src/candidate.rs').write_bytes(new)
        (root / 'src/main.rs').write_bytes(
            b'#![allow(dead_code)]\n' + shape + b'\n' + (HERE / 'paired.rs').read_bytes())
        subprocess.run(['cargo', 'run', '--offline', '--release'], cwd=root, check=True)


if __name__ == '__main__':
    main()
