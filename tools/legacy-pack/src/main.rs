//! Standalone import and compatibility diagnostics for the Skyline fork.
#![forbid(unsafe_code)]

mod ccu;
mod combat;
// Reuse the exact native implementation without building the whole renderer.
#[path = "../../../crates/horizon-world/src/combat_rules.rs"]
mod combat_rules;
mod crops;
mod deferred;
mod forge;
mod linkage;
mod pack;
mod rotation;
mod seeds;
mod verified;

use std::{env, path::Path, process::ExitCode};

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [cmd, path] if cmd == "inspect" => pack::inspect(Path::new(path))?,
        [cmd, input, out] if cmd == "export-ccu-116" => ccu::export(Path::new(input), Path::new(out))?,
        [cmd, pack, prism, out] if cmd == "export-core-116" => ccu::core(Path::new(pack),Path::new(prism),Path::new(out))?,
        [cmd, forge, iron, chaos] if cmd == "deferred-116" => deferred::run(Path::new(forge), Path::new(iron), Path::new(chaos))?,
        [cmd, game, mcp, jar] if cmd == "link-116" => {
            linkage::report(Path::new(game), Path::new(mcp), Path::new(jar))?
        }
        [cmd, jar, cases] if cmd == "seed-116" => seeds::verify(Path::new(jar), Path::new(cases))?,
        [cmd, path] if cmd == "crop-116" => crops::verify(Path::new(path))?,
        [cmd, game, mcp, jar, cases] if cmd == "rotation-116" => rotation::verify(
            Path::new(game), Path::new(mcp), Path::new(jar), Path::new(cases)
        )?,
        [cmd, jar, out] if cmd == "export-soils-116" => {
            crops::export(Path::new(jar), Path::new(out))?
        }
        [cmd, jar, cases] if cmd == "combat-116" => {
            combat::verify(Path::new(jar), Path::new(cases))?
        }
        _ => return Err("usage: skyline-legacy inspect <pack or instance>\n       skyline-legacy export-ccu-116 <CCU-0.13.6.zip> <new.hmod>\n       skyline-legacy export-core-116 <CCU-0.13.6.zip> <Prism instance> <new.hmod>\n       skyline-legacy deferred-116 <forge-universal.jar> <ironchest.jar> <chaosawakens.jar>\n       skyline-legacy link-116 <1.16.5 client.jar> <mcp_config.zip> <chaosawakens.jar>\n       skyline-legacy combat-116 <1.16.5 client.jar> <reference.tsv>\n       skyline-legacy seed-116 <chaosawakens.jar> <reference.tsv>\n       skyline-legacy crop-116 <chaosawakens-1.16.5-0.12.1.1.jar>\n       skyline-legacy rotation-116 <client.jar> <mcp_config.zip> <chaosawakens.jar> <reference.tsv>\n       skyline-legacy export-soils-116 <chaosawakens.jar> <new.hmod>".into()),
    };
    println!("{result:#}");
    Ok(())
}

fn main() -> ExitCode {
    // Nested Decaf frames exceed the small default Windows main-thread stack
    // in debug builds. Keep Decaf's own frame and instruction guards enabled.
    let worker = std::thread::Builder::new()
        .name("legacy-pack".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(run);
    let result = worker
        .map_err(|e| e.to_string())
        .and_then(|worker| {
            worker
                .join()
                .map_err(|_| "legacy worker failed".to_string())
        })
        .and_then(|r| r);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
