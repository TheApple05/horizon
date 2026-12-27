//! Supply Installertools' client mappings before starting any Java process.
//! The installer never chooses a URL and never gets a network capability.
use super::*;

mod tsrg;

fn destination(step: &Step, work: &Path, minecraft: &str) -> Option<PathBuf> {
    let libraries = work.join("libraries");
    if ![
        "net/minecraftforge/installertools",
        "net/neoforged/installertools/installertools",
    ]
    .iter()
    .any(|group| step.jar.starts_with(libraries.join(group)))
        || step.tool != "installertools"
    {
        return None;
    }
    let args = &step.args;
    if args.get(..2)? != ["--task", "DOWNLOAD_MOJMAPS"] {
        return None;
    }
    let (args, ext) = if args.get(2)? == "--sanitize" {
        if !step
            .jar
            .starts_with(libraries.join("net/minecraftforge/installertools"))
        {
            return None;
        }
        (&args[3..], "tsrg")
    } else {
        (&args[2..], "txt")
    };
    if args.len() != 6 || args[..5] != ["--version", minecraft, "--side", "client", "--output"] {
        return None;
    }
    let path = Path::new(&args[5]);
    let version = path.parent()?.file_name()?.to_str()?;
    if version != minecraft {
        let stamp = version.strip_prefix(minecraft)?.strip_prefix('-')?;
        let (date, time) = stamp.split_once('.')?;
        if date.len() != 8
            || time.len() != 6
            || !date.bytes().chain(time.bytes()).all(|b| b.is_ascii_digit())
        {
            return None;
        }
    }
    let expected = libraries
        .join("net/minecraft/client")
        .join(version)
        .join(format!("client-{version}-mappings.{ext}"));
    (path == expected).then_some(expected)
}

fn supply(step: &mut Step, file: PathBuf, body: Vec<u8>, hash: String) -> Result<(), String> {
    if file.extension().is_some_and(|ext| ext == "tsrg") {
        let [(output, pin)] = step.outputs.as_slice() else {
            return Err("Missing Forge client mappings checksum".into());
        };
        let converted = tsrg::convert(&body).ok_or("Invalid Minecraft client mappings")?;
        if output != &file || crate::sources::sha1_hex(&converted) != *pin {
            return Err("Converted Forge client mappings checksum mismatch".into());
        }
        return write_file(&file, &converted);
    }
    write_file(&file, &body)?;
    // The normal processor loop skips the Java invocation only after
    // checking every output, including this independent Mojang pin.
    step.outputs.push((file, hash));
    Ok(())
}

fn checked(manifest: &[u8], fetch: Fetch) -> Result<(Vec<u8>, String), String> {
    let version: Value = serde_json::from_slice(manifest).map_err(|e| e.to_string())?;
    let file = &version["downloads"]["client_mappings"];
    let hash = file["sha1"]
        .as_str()
        .filter(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Missing client mappings checksum")?;
    let size = file["size"]
        .as_u64()
        .filter(|n| (1..=16_777_216).contains(n))
        .ok_or("Invalid client mappings size")?;
    let url = format!("https://piston-data.mojang.com/v1/objects/{hash}/client.txt");
    if file["url"] != url {
        return Err("Unexpected client mappings source".into());
    }
    let body = fetch_checked(fetch, &url, hash)?;
    if body.len() as u64 != size {
        return Err("Client mappings size mismatch".into());
    }
    Ok((body, hash.to_owned()))
}

pub(super) fn stage(install: &Install, work: &Path, steps: &mut [Step]) -> Result<(), String> {
    let mc = install.minecraft;
    let mut matches = steps
        .iter_mut()
        .filter_map(|step| destination(step, work, mc).map(|path| (step, path)));
    let Some((step, file)) = matches.next() else {
        return Ok(());
    };
    if matches.next().is_some() {
        return Err("Multiple client mappings download steps".into());
    }
    check_path(work, &file)?;
    let versions = crate::minecraft_versions::load()?;
    let version = versions.find(mc)?;
    let pins = crate::sources::Pins::for_version(mc, &version.sha1);
    // Reuse only verified bytes from the owner's game. A refreshed version
    // file belongs in scratch, never over a live launch profile.
    let cached = install
        .dir
        .join("versions")
        .join(mc)
        .join(format!("{mc}.json"));
    let manifest = match fs::read(cached) {
        Ok(data) if crate::sources::sha1_hex(&data) == version.sha1 => data,
        _ => crate::sources::fetch_manifest(
            &pins,
            &work.join(".horizon-install/version.json"),
            install.fetch,
            install.log,
        )?,
    };
    (install.log)(format!(
        "Downloading Minecraft {mc} client mappings from Mojang"
    ));
    let (body, hash) = checked(&manifest, install.fetch)
        .map_err(|e| format!("Minecraft {mc} client mappings: {e}"))?;
    supply(step, file, body, hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_matching_client_task_can_use_the_download() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path();
        for (jar, mc, version) in [
            (
                "net.minecraftforge:installertools:1.4.1",
                "1.20.1",
                "1.20.1-20230612.114412",
            ),
            (
                "net.neoforged.installertools:installertools:2.1.2",
                "1.21.1",
                "1.21.1-20240808.144430",
            ),
        ] {
            let profile = json!({"processors":[{"jar":jar, "args":["--task","DOWNLOAD_MOJMAPS",
                "--version",mc,"--side","client","--output",format!("[net.minecraft:client:{version}:mappings@txt]")]}]});
            let mut step = steps(&profile, &HashMap::new(), work)
                .unwrap()
                .pop()
                .unwrap();
            let output = destination(&step, work, mc).unwrap();
            assert_eq!(output, Path::new(&step.args[7]));
            assert!(destination(&step, work, "1.19").is_none());
            step.args[5] = "server".into();
            assert!(destination(&step, work, mc).is_none());
            step.args[5] = "client".into();
            step.args[7] = work.join("libraries/other.jar").display().to_string();
            assert!(destination(&step, work, mc).is_none());
        }
    }

    #[test]
    fn sanitized_forge_mappings_need_the_declared_output_and_checksum() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path();
        let pin = crate::sources::sha1_hex(b"example/Test a\n");
        for version in ["1.20.4-20231207.112700", "1.20.4"] {
            let target = format!("[net.minecraft:client:{version}:mappings@tsrg]");
            let profile = json!({"processors":[{
                "jar": "net.minecraftforge:installertools:1.4.0",
                "args":["--task","DOWNLOAD_MOJMAPS","--sanitize","--version","1.20.4",
                        "--side","client","--output",target],
                "outputs":{(target.clone()):pin}
            }]});
            let mut step = steps(&profile, &HashMap::new(), work)
                .unwrap()
                .pop()
                .unwrap();
            let file = destination(&step, work, "1.20.4").unwrap();
            let apply = |step: &mut Step| {
                supply(
                    step,
                    file.clone(),
                    b"example.Test -> a:\n".to_vec(),
                    String::new(),
                )
            };
            let output = step.outputs.pop().unwrap();
            assert!(apply(&mut step).is_err());
            step.outputs.push((file.clone(), "bad".into()));
            assert!(apply(&mut step).is_err());
            assert!(!file.exists());
            step.outputs[0] = output;
            apply(&mut step).unwrap();
            assert_eq!(fs::read(&file).unwrap(), b"example/Test a\n");
        }
    }

    #[test]
    fn client_mappings_must_match_mojang() {
        let data = b"client mappings";
        let hash = crate::sources::sha1_hex(data);
        let url = format!("https://piston-data.mojang.com/v1/objects/{hash}/client.txt");
        let mut v =
            json!({"downloads":{"client_mappings":{"sha1":hash,"size":data.len(),"url":url}}});
        let fetch = |requested: &str| {
            assert_eq!(requested, url);
            Ok(data.to_vec())
        };
        let bytes = v.to_string();
        assert_eq!(
            checked(bytes.as_bytes(), &fetch).unwrap(),
            (data.to_vec(), hash)
        );
        assert!(checked(bytes.as_bytes(), &|_| Ok(b"other".to_vec())).is_err());
        v["downloads"]["client_mappings"]["size"] = json!(1);
        assert!(checked(v.to_string().as_bytes(), &fetch).is_err());
        v["downloads"]["client_mappings"]["url"] = json!("https://example.invalid");
        assert!(checked(v.to_string().as_bytes(), &|_| panic!("unexpected fetch")).is_err());
    }
}
