//! Asset-free far density microbenchmark. Compare one bulk call per vertical
//! column with one shared bulk call for the same Full-detail lattice points.
//! This uses the real sparse sampler on synthetic seeded noise. It measures
//! neither surface rules, biome paint, decoration nor a complete terrain tile.
//!
//! cargo run --release -p horizon-core --example lod_density_bench -- --seed 7 --pairs 8
//! CSV on stdout, setup and validation on stderr. Each pair shares coordinates.
use horizon_core::{
    density::{BlendedNoise, DensitySampler, SamplerContext},
    noise::DensityVolume,
    random::XoroshiroRandom,
};
use std::time::{Duration, Instant};

type Error = Box<dyn std::error::Error>;

// As in GeneratorWorker::lod_grid, use centres of 16 cells per axis,
// horizontal spacing of at least 4 and the Full vertical spacing of 8.
fn lattice(level: u8, tx: i32, tz: i32) -> DensityVolume {
    let width = 1i32 << level;
    let spacing = width.max(4);
    let axis = |tile: i32| {
        let first = tile * 16 * width + width / 2;
        let start = first.div_euclid(4) * 4;
        let last = first + 15 * width;
        (start, (last - start + spacing - 1) / spacing + 1)
    };
    let (x, nx) = axis(tx);
    let (z, nz) = axis(tz);
    DensityVolume::new([nx, 49, nz], [x, -64, z], [spacing, 8, spacing]).unwrap()
}

fn columns(tile: DensityVolume) -> Vec<DensityVolume> {
    let [x, y, z] = tile.minimum();
    let [nx, ny, nz] = tile.sizes();
    let [dx, _, dz] = tile.steps();
    let mut result = Vec::with_capacity(nx * nz);
    for iz in 0..nz {
        for ix in 0..nx {
            let start = [x + ix as i32 * dx, y, z + iz as i32 * dz];
            result.push(DensityVolume::new([1, ny as i32, 1], start, tile.steps()).unwrap());
        }
    }
    result
}

fn sample(
    sampler: &dyn DensitySampler,
    context: &mut SamplerContext,
    calls: &[DensityVolume],
    output: &mut [f32],
) -> Result<Duration, Error> {
    // Scratch allocation is warmed independently; density cache results
    // never cross samples. An unwritten value must fail validation.
    context.reset();
    output.fill(f32::NAN);
    let start = Instant::now();
    let mut offset = 0;
    for &volume in calls {
        let end = offset + volume.size();
        sampler.sample_volume(context, &mut output[offset..end], volume)?;
        offset = end;
    }
    Ok(start.elapsed())
}

fn validate(direct: &[f32], shared: &[f32]) -> Result<u64, Error> {
    if direct.len() != shared.len() || direct.is_empty() {
        return Err("wrong output size".into());
    }
    let mut hash = 0xcbf29ce484222325u64;
    for (i, (&a, &b)) in direct.iter().zip(shared).enumerate() {
        if !a.is_finite() || a.to_bits() != b.to_bits() {
            return Err(format!("sample {i} differs or is invalid: {a:?} versus {b:?}").into());
        }
        // FNV-1a for convenient cross-run comparison. Equality above checks
        // all bits directly, independent of the checksum.
        for byte in a.to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    }
    Ok(hash)
}

fn main() -> Result<(), Error> {
    let mut args = std::env::args().skip(1);
    let (mut seed, mut pairs) = (7i64, 8usize);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seed" => seed = args.next().ok_or("--seed N")?.parse()?,
            "--pairs" => pairs = args.next().ok_or("--pairs N")?.parse()?,
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    if pairs < 2 || pairs & 1 != 0 {
        return Err("--pairs expects a positive even count".into());
    }
    let start = Instant::now();
    let sampler = BlendedNoise {
        xz_scale: 0.25,
        y_scale: 0.125,
        xz_factor: 80.,
        y_factor: 160.,
        smear_scale_multiplier: 8.,
    }
    .compile_terrain(&mut XoroshiroRandom::new(seed))?;
    eprintln!(
        "synthetic_blended_noise setup_ns={}",
        start.elapsed().as_nanos()
    );
    println!("seed,level,tx,tz,pair,first,columns,samples,direct_ns,shared_ns,check_ns,fnv1a64");
    for level in [0, 1, 2, 3, 4, 6] {
        let mut a = SamplerContext::sparse();
        let mut b = SamplerContext::sparse();
        let mut direct = vec![0.; lattice(level, 0, 0).size()];
        let mut shared = vec![0.; direct.len()];
        let mut rows = Vec::with_capacity(pairs);
        for pair in 0..=pairs {
            // Each measured coordinate occurs twice with opposite ordering.
            let n = (pair.div_ceil(2) % 5) as i32;
            let (tx, tz) = (n - 2, 1 - (n * 3 % 5));
            let tile = lattice(level, tx, tz);
            let slices = columns(tile);
            let bulk = [tile];
            let direct_first = pair % 2 == 1;
            let (direct_time, shared_time);
            if direct_first {
                direct_time = sample(sampler.as_ref(), &mut a, &slices, &mut direct)?;
                shared_time = sample(sampler.as_ref(), &mut b, &bulk, &mut shared)?;
            } else {
                shared_time = sample(sampler.as_ref(), &mut b, &bulk, &mut shared)?;
                direct_time = sample(sampler.as_ref(), &mut a, &slices, &mut direct)?;
            }
            let start = Instant::now();
            let hash = validate(&direct, &shared)
                .map_err(|error| format!("level={level} tile={tx},{tz} pair={pair}: {error}"))?;
            let check_ns = start.elapsed().as_nanos();
            if pair == 0 {
                eprintln!(
                    "level={level} warmup_ns={}",
                    (direct_time + shared_time).as_nanos()
                );
                continue;
            }
            let first = if direct_first { "direct" } else { "shared" };
            rows.push(format!(
                "{seed},{level},{tx},{tz},{pair},{first},{},{},{},{},{check_ns},{hash:016x}",
                slices.len(),
                tile.size(),
                direct_time.as_nanos(),
                shared_time.as_nanos()
            ));
        }
        for row in rows {
            println!("{row}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_slices_cover_the_same_negative_origin_lattice_in_storage_order() {
        for (level, side) in [(0, 5), (1, 9), (2, 17), (3, 16), (6, 16)] {
            let grid = lattice(level, -1, -2);
            assert_eq!(grid.sizes(), [side, 49, side]);
            let slices = columns(grid);
            assert_eq!(slices.len(), side * side);
            for (i, column) in slices.iter().enumerate() {
                let [x, y, z] = column.minimum();
                assert_eq!(grid.index_of_block([x, y, z]), Some(i * 49));
                assert_eq!(grid.index_of_block([x, 320, z]), Some(i * 49 + 48));
            }
        }
    }

    #[test]
    fn comparisons_reject_a_bit_change_an_omission_and_nonfinite_values() {
        assert!(validate(&[1.0], &[f32::from_bits(1f32.to_bits() + 1)]).is_err());
        assert!(validate(&[0.0], &[-0.0]).is_err());
        assert!(validate(&[1.0], &[]).is_err());
        assert!(validate(&[f32::NAN], &[f32::NAN]).is_err());
    }
}
