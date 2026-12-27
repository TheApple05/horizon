//! Far terrain sampling cost (`GeneratorWorker::lod_grid`): milliseconds per
//! far tile at each tile level, as the client's far terrain requests them
//! (16 x 16 columns), with checksums of what they hold.
//!
//! lod_grid_bench <client resource dir> [--seed S] [--tiles N] [--levels 0,2,4,6] [--dump PATH]
//!     [--approximate] [--dimension minecraft:overworld]
//!
//! `--approximate` samples as Reduced far detail does.
use horizon_world::worldgen::generator::{GeneratorData, OverworldGenerator};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

type Error = Box<dyn std::error::Error + Send + Sync>;

fn main() -> Result<(), Error> {
    let mut args = std::env::args().skip(1);
    let resources = PathBuf::from(args.next().ok_or("usage: lod_grid_bench <resources>")?);
    let (mut seed, mut tiles) = (0i64, 25);
    let mut levels = vec![0u8, 2, 4, 6];
    let mut dump: Option<std::fs::File> = None;
    let mut approximate = false;
    let mut dimension = String::from("minecraft:overworld");
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seed" => seed = args.next().ok_or("--seed S")?.parse()?,
            "--approximate" => approximate = true,
            "--dimension" => dimension = args.next().ok_or("--dimension ID")?,
            "--tiles" => tiles = args.next().ok_or("--tiles N")?.parse()?,
            "--dump" => dump = Some(std::fs::File::create(args.next().ok_or("--dump PATH")?)?),
            "--levels" => {
                levels = args
                    .next()
                    .ok_or("--levels 0,2,4")?
                    .split(',')
                    .map(str::parse)
                    .collect::<Result<_, _>>()?
            }
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    if tiles <= 0 {
        return Err("--tiles must be positive".into());
    }
    let start = Instant::now();
    let registry = Box::leak(Box::new(horizon_world::level::data::load_registry(
        &resources,
    )?));
    let data = GeneratorData::load(&resources.join("worldgen"), registry)?;
    let generator = OverworldGenerator::for_dimension(data, seed, "minecraft:normal", &dimension)?;
    let mut worker = generator.worker();
    println!(
        "seed {seed}, dimension {dimension}, approximate={approximate}, generator ready in {:.3}s",
        start.elapsed().as_secs_f64()
    );
    // Warm the worker's caches once.
    let start = Instant::now();
    worker.lod_grid(0, 0, 16, 16, approximate)?;
    println!("warmup_ns={}", start.elapsed().as_nanos());
    for level in levels {
        let size = 16i32 << level;
        let width = size / 16;
        let mut kernel = Duration::ZERO;
        let mut diagnostics = Duration::ZERO;
        let mut output = Duration::ZERO;
        let mut spans = 0;
        // How many spans each column holds, which is what the client's
        // `Spans` inline capacity has to cover: a mean alone hides whether
        // most columns fit inline or nearly all of them spill to the heap.
        let mut histogram = [0usize; 33];
        // Everything the tiles hold: an exact speedup keeps it.
        let mut hash = std::hash::DefaultHasher::new();
        // The terrain's shape alone (surface and water heights): an
        // approximation of materials or biomes keeps this one.
        let mut heights = std::hash::DefaultHasher::new();
        for i in 0..tiles {
            // Tiles around the origin, as a view would request them.
            let (tx, tz) = (i % 5 - 2, i / 5 - 2);
            let start = Instant::now();
            let grid = worker.lod_grid(
                tx * size + width / 2,
                tz * size + width / 2,
                width,
                16,
                approximate,
            )?;
            kernel += start.elapsed();
            if grid.len() != 256 {
                return Err(format!("incomplete grid at level {level} tile {tx},{tz}").into());
            }
            let start = Instant::now();
            spans += grid.iter().map(|(_, s)| s.len()).sum::<usize>();
            for (_, column) in &grid {
                histogram[column.len().min(histogram.len() - 1)] += 1;
            }
            std::hash::Hash::hash(&format!("{grid:?}"), &mut hash);
            for (surface, _) in &grid {
                let shape = surface.as_ref().map(|s| (s.height, s.water.map(|w| w.0)));
                std::hash::Hash::hash(&shape, &mut heights);
            }
            diagnostics += start.elapsed();
            if let Some(file) = &mut dump {
                let start = Instant::now();
                for (surface, _) in &grid {
                    use std::io::Write;
                    let s = surface.as_ref();
                    writeln!(
                        file,
                        "{level} {:?} {:?} {:?}",
                        s.map(|s| s.height),
                        s.map(|s| s.state.0),
                        s.map(|s| s.biome.0)
                    )?;
                }
                output += start.elapsed();
            }
        }
        let ms = kernel.as_secs_f64() * 1000. / tiles as f64;
        println!(
            "level={level} tiles={tiles} kernel_ns={} diagnostics_ns={} dump_ns={}",
            kernel.as_nanos(),
            diagnostics.as_nanos(),
            output.as_nanos()
        );
        println!(
            "level {level} ({size} blocks, stride {width}): {ms:.1} ms/tile, {:.1} spans/column, output {:016x}, heights {:016x}",
            spans as f64 / (tiles * 256) as f64,
            std::hash::Hasher::finish(&hash),
            std::hash::Hasher::finish(&heights)
        );
        let columns: usize = histogram.iter().sum();
        let mut cumulative = 0;
        let mut line = String::new();
        for (count, &n) in histogram.iter().enumerate() {
            if n == 0 {
                continue;
            }
            cumulative += n;
            let last = count == histogram.len() - 1;
            line += &format!(
                "  {count}{}: {:.1}% (<={:.1}%)",
                if last { "+" } else { "" },
                100. * n as f64 / columns as f64,
                100. * cumulative as f64 / columns as f64
            );
        }
        println!("  spans per column:{line}");
    }
    Ok(())
}
