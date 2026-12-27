// Compiled by compare.py with both implementations and their actual shared vertex layout.
mod candidate;
mod previous;

use std::{hint::black_box, time::Instant};

fn scene(n: usize, pattern: &str) -> Vec<Vertex> {
    (0..n)
        .flat_map(|i| {
            let layer = match pattern {
                "single" => 0,
                "mixed" => [7, 11, 14, 35, 12, 4, 13, 15, 0][i % 9],
                "runs" => match i % 26 {
                    0..16 => 0,
                    16..20 => 11,
                    20..24 => 12,
                    _ => 4,
                },
                "late" if i < n - 1 => 0,
                "late" => 35,
                _ => {
                    let slot = ((i as u64).wrapping_mul(0x6771_2389_2f98_731a) >> 32) as usize;
                    [0, 32, 33, 11, 12, 13, 14, 15, 34, 35, 1 << 24][slot % 11]
                }
            };
            [Vertex {
                pos: [i as f32, 3.0, 4.0],
                uv: [2.0, 5.0],
                layer,
                color: i as u32,
                light: (i * 3) as u32,
                normal: [1; 4],
                glint_uv: [0.0; 2],
            }; 4]
        })
        .collect()
}

fn main() {
    println!("pattern,quads,pair,first,repeats,before_ns,after_ns,before_bytes,after_bytes");
    for n in [512usize, 4095, 4096, 4097, 32768, 65536, 262144] {
        for pattern in ["mixed", "single", "runs", "varied", "late"] {
            let data = scene(n, pattern);
            let mut old = previous::EntityBatch::default();
            let mut new = candidate::EntityBatch::default();
            let repeats = (256000 / n).max(2);
            for k in 0..24 {
                let mut elapsed = [0u128; 2];
                for mode in [k % 2, 1 - k % 2] {
                    let t = Instant::now();
                    for _ in 0..repeats {
                        if mode == 0 {
                            black_box(old.update(black_box(&data), &[], &[], &[], true));
                            black_box(&old.combined);
                        } else {
                            black_box(new.update(black_box(&data), &[], &[], &[], true));
                            black_box(&new.combined);
                        }
                    }
                    elapsed[mode] = t.elapsed().as_nanos();
                }
                assert_eq!(
                    old.update(&data, &[], &[], &[], true),
                    new.update(&data, &[], &[], &[], true)
                );
                assert_eq!(
                    bytemuck::cast_slice::<_, u8>(&old.combined),
                    bytemuck::cast_slice::<_, u8>(&new.combined)
                );
                if k >= 4 {
                    println!(
                        "{pattern},{n},{},{},{repeats},{},{},{},{}",
                        k - 4,
                        k % 2,
                        elapsed[0],
                        elapsed[1],
                        old.scratch_bytes(),
                        new.scratch_bytes()
                    );
                }
            }
        }
    }
}
