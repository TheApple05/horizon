//! Read pack identity and inventory without extracting archives or running pack code.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::Path,
};
use zip::ZipArchive;

type Check<T> = Result<T, Box<dyn std::error::Error>>;
const MAX_ENTRIES: usize = 32_768;
const MAX_JSON: u64 = 4 << 20;
const MANIFESTS: [&str; 4] = [
    "manifest.json",
    "modrinth.index.json",
    "minecraftinstance.json",
    "mmc-pack.json",
];

pub fn inspect(path: &Path) -> Result<Value, String> {
    inspect_path(path).map_err(|e| e.to_string())
}

fn inspect_path(path: &Path) -> Check<Value> {
    let meta = checked_metadata(path)?;
    if meta.is_dir() {
        let mut files = BTreeSet::new();
        let mut remaining = MAX_ENTRIES;
        let mut inventory = Inventory::default();
        scan(path, "", &mut files, &mut remaining, true, &mut inventory)?;
        let name = manifest(&files)?;
        let bytes = read_json(File::open(path.join(name))?)?;
        let mut report = summary(
            name,
            &bytes,
            &files,
            true,
            path.canonicalize()?.file_name().and_then(|s| s.to_str()),
        )?;
        report["local_sha256"] = json!(inventory.hashes);
        Ok(report)
    } else if meta.is_file() && meta.len() <= 512 << 20 {
        inspect_zip(File::open(path)?)
    } else {
        Err("expected an instance folder or a ZIP up to 512 MiB".into())
    }
}

fn checked_metadata(path: &Path) -> Check<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("instance contains a reparse point".into());
        }
    }
    if !meta.is_dir() && !meta.is_file() {
        return Err("links and special files are unsupported".into());
    }
    Ok(meta)
}

// Hash installed code as a stream. Stay out of saves, accounts and launcher logs.
#[derive(Default)]
struct Inventory {
    hashes: BTreeMap<String, String>,
    bytes: u64,
}

impl Inventory {
    fn record(&mut self, name: &str, path: &Path) -> Check<()> {
        if !(name.starts_with("mods/") && name.ends_with(".jar")
            || name.starts_with("kubejs/") && name.ends_with(".js")
            || name.starts_with("scripts/") && name.ends_with(".zs"))
        {
            return Ok(());
        }
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        self.bytes = self.bytes.checked_add(len).ok_or("oversize instance")?;
        if len > 512 << 20 || self.bytes > 8 << 30 {
            return Err("installed code exceeds inventory limit".into());
        }
        let mut hash = Sha256::new();
        if std::io::copy(&mut file.take(len + 1), &mut hash)? != len {
            return Err("file changed during inspection".into());
        }
        self.hashes
            .insert(name.to_owned(), format!("{:x}", hash.finalize()));
        Ok(())
    }
}

fn scan(
    dir: &Path,
    prefix: &str,
    files: &mut BTreeSet<String>,
    remaining: &mut usize,
    root: bool,
    inventory: &mut Inventory,
) -> Check<()> {
    for entry in fs::read_dir(dir)? {
        *remaining = remaining
            .checked_sub(1)
            .ok_or("instance contains too many files")?;
        let entry = entry?;
        let file = entry
            .file_name()
            .into_string()
            .map_err(|_| "invalid filename")?;
        if prefix.is_empty() {
            match file.as_str() {
                "mods" | "scripts" | "kubejs" | "config" | "defaultconfigs" | "overrides"
                | "client-overrides" | "resourcepacks" | "datapacks" => (),
                ".minecraft" | "minecraft" if root => (),
                item if root && MANIFESTS.contains(&item) => (),
                _ => continue,
            }
        }
        let name = format!("{prefix}{file}");
        safe_path(&name)?;
        if checked_metadata(&entry.path())?.is_dir() {
            let next = if matches!(name.as_str(), ".minecraft" | "minecraft") {
                String::new()
            } else {
                format!("{name}/")
            };
            scan(&entry.path(), &next, files, remaining, false, inventory)?;
        } else if !files.insert(name.clone()) {
            return Err("duplicate instance file".into());
        } else {
            inventory.record(&name, &entry.path())?;
        }
    }
    Ok(())
}

fn safe_path(name: &str) -> Check<()> {
    if name.len() > 1024
        || name.split('/').count() > 32
        || name
            .chars()
            .any(|c| c.is_control() || "\\:*?\"<>|".contains(c))
        || name.split('/').any(|part| {
            let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            part.is_empty()
                || part.ends_with(['.', ' '])
                || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || (stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit())
        })
    {
        return Err("unsafe pack path".into());
    }
    Ok(())
}

fn manifest(files: &BTreeSet<String>) -> Check<&'static str> {
    let mut found = MANIFESTS.into_iter().filter(|f| files.contains(*f));
    let file = found.next().ok_or("no supported manifest at pack root")?;
    if found.next().is_some() {
        return Err("ambiguous pack manifests".into());
    }
    Ok(file)
}

fn read_json(source: impl Read) -> Check<Vec<u8>> {
    let mut bytes = Vec::new();
    source.take(MAX_JSON + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JSON {
        return Err("manifest exceeds 4 MiB".into());
    }
    Ok(bytes)
}

// ZipArchive allocates its index before len() is available. Check the end record
// first. Client packs within our limits fit classic ZIP, so reject ZIP64 here.
fn check_directory(source: &mut (impl Read + Seek)) -> Check<()> {
    let len = source.seek(SeekFrom::End(0))?;
    let bytes = len.min(20 + 22 + u16::MAX as u64) as usize;
    source.seek(SeekFrom::Start(len - bytes as u64))?;
    let mut tail = vec![0; bytes];
    source.read_exact(&mut tail)?;
    let position = tail
        .windows(22)
        .rposition(|w| w.starts_with(b"PK\x05\x06"))
        .ok_or("missing ZIP end record")?;
    let end = &tail[position..];
    if end.len() != 22 + usize::from(u16::from_le_bytes([end[20], end[21]]))
        || tail[..position].windows(4).any(|s| s == b"PK\x05\x06")
    {
        return Err("ambiguous ZIP end record".into());
    }
    if position >= 20 && tail[position - 20..].starts_with(b"PK\x06\x07") {
        return Err("ZIP64 packs are unsupported".into());
    }
    let count = u16::from_le_bytes([end[10], end[11]]);
    let size = u32::from_le_bytes([end[12], end[13], end[14], end[15]]);
    if count as usize > MAX_ENTRIES || size > 32 << 20 {
        return Err("oversized ZIP directory".into());
    }
    source.rewind()?;
    Ok(())
}

fn inspect_zip(mut source: impl Read + Seek) -> Check<Value> {
    check_directory(&mut source)?;
    let mut zip = ZipArchive::new(source)?;
    if zip.len() > MAX_ENTRIES || zip.has_duplicate_names() {
        return Err("too many or duplicate ZIP entries".into());
    }
    let mut files = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut remaining = 2_u64 << 30;
    for index in 0..zip.len() {
        let entry = zip.by_index_data(index)?;
        let member = entry.name()?;
        let name = member.strip_suffix('/').unwrap_or(&member);
        safe_path(name)?;
        if entry.is_symlink() || entry.encrypted() || !names.insert(name.to_lowercase()) {
            return Err("linked, encrypted or duplicate ZIP entry".into());
        }
        remaining = remaining
            .checked_sub(entry.size())
            .ok_or("expanded pack exceeds 2 GiB")?;
        if entry.is_file() {
            files.insert(name.to_owned());
        }
    }
    let name = manifest(&files)?;
    if !matches!(name, "manifest.json" | "modrinth.index.json") {
        return Err("expected CurseForge or Modrinth ZIP".into());
    }
    let file = zip.by_name(name)?;
    if file.size() > MAX_JSON || file.compressed_size() > MAX_JSON + 65536 {
        return Err("oversized manifest".into());
    }
    let bytes = read_json(file)?;
    summary(name, &bytes, &files, false, None)
}

fn text(value: &Value) -> Check<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .ok_or_else(|| "missing or invalid pack field".into())
}

fn exact(value: &str) -> Check<&str> {
    if !value.as_bytes().first().is_some_and(u8::is_ascii_digit)
        || value.contains("..")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".+-_".contains(&b))
    {
        return Err("missing or ambiguous version".into());
    }
    Ok(value)
}

fn loader(id: &str) -> Check<(&'static str, &str)> {
    let (kind, version) = id.split_once('-').ok_or("invalid loader identifier")?;
    let kind = match kind.to_ascii_lowercase().as_str() {
        "forge" => "forge",
        "neoforge" => "neoforge",
        "fabric" => "fabric",
        "quilt" => "quilt",
        _ => return Err("unknown loader".into()),
    };
    Ok((
        kind,
        exact(version.strip_prefix("loader-").unwrap_or(version))?,
    ))
}

fn summary(
    file: &str,
    bytes: &[u8],
    files: &BTreeSet<String>,
    installed: bool,
    fallback: Option<&str>,
) -> Check<Value> {
    let doc: Value = serde_json::from_slice(bytes)?;
    let mut loaders = Vec::new();
    let mut required = 0usize;
    let mut missing = Vec::new();
    let mut dependencies = Vec::new();
    let mut override_dir = "overrides";
    let mut declared = 0;
    let mut version = doc.get("version");
    let (format, game) = match file {
        "manifest.json" => {
            // CurseForge exports can leave the display version blank (CCU
            // file 10478344). Never infer a release from the ZIP filename.
            version = version.filter(|value| value.as_str() != Some(""));
            let mc = &doc["minecraft"];
            for item in mc["modLoaders"].as_array().ok_or("missing modLoaders")? {
                loaders.push(loader(text(&item["id"])?)?);
            }
            if let Some(value) = doc.get("overrides") {
                override_dir = text(value)?;
                safe_path(override_dir)?;
            }
            let entries = doc["files"].as_array().ok_or("missing CurseForge files")?;
            declared = entries.len();
            let mut projects = BTreeSet::new();
            for item in entries {
                let project = item["projectID"].as_u64().ok_or("invalid project ID")?;
                if project == 0
                    || !projects.insert(project)
                    || item["fileID"].as_u64().unwrap_or(0) == 0
                {
                    return Err("invalid or duplicate CurseForge project".into());
                }
                let required_on_client = item["required"].as_bool().unwrap_or(true);
                dependencies.push(json!({"project_id":project, "file_id": item["fileID"],
                    "required":required_on_client}));
                if required_on_client {
                    required += 1;
                }
            }
            ("curseforge", text(&mc["version"])?)
        }
        "modrinth.index.json" => {
            if doc["game"] != "minecraft" {
                return Err("unsupported Modrinth game".into());
            }
            let deps = &doc["dependencies"];
            for (key, kind) in [
                ("forge", "forge"),
                ("neoforge", "neoforge"),
                ("fabric-loader", "fabric"),
                ("quilt-loader", "quilt"),
            ] {
                if let Some(value) = deps.get(key) {
                    loaders.push((kind, exact(text(value)?)?));
                }
            }
            let entries = doc["files"].as_array().ok_or("missing Modrinth files")?;
            declared = entries.len();
            let mut seen = BTreeSet::new();
            for item in entries {
                let path = text(&item["path"])?;
                safe_path(path)?;
                if !seen.insert(path.to_lowercase()) {
                    return Err("duplicate Modrinth file".into());
                }
                let side = |key: &str| -> Check<&str> {
                    match item["env"].get(key) {
                        None => Ok("required"),
                        Some(v) => match v.as_str() {
                            Some(s @ ("required" | "optional" | "unsupported")) => Ok(s),
                            _ => Err("invalid Modrinth side requirement".into()),
                        },
                    }
                };
                let sha = match item["hashes"].get("sha512") {
                    Some(v) => Some(
                        v.as_str()
                            .filter(|s| {
                                s.len() == 128 && s.as_bytes().iter().all(u8::is_ascii_hexdigit)
                            })
                            .ok_or("invalid Modrinth SHA-512")?,
                    ),
                    None => None,
                };
                dependencies.push(json!({"path":path, "client":side("client")?,
                    "server":side("server")?,"expected_sha512":sha}));
                if matches!(
                    item["env"]["client"].as_str(),
                    Some("unsupported" | "optional")
                ) {
                    continue;
                }
                required += 1;
                if installed
                    && !files.contains(path)
                    && (path.starts_with("mods/") || path.starts_with("config/"))
                {
                    missing.push(path);
                }
            }
            version = doc.get("versionId");
            ("modrinth", text(&deps["minecraft"])?)
        }
        "minecraftinstance.json" => {
            loaders.push(loader(text(&doc["baseModLoader"]["name"])?)?);
            version = doc["installedModpack"].get("version");
            if let Some(items) = doc["installedAddons"].as_array() {
                declared = items.len();
                for addon in items {
                    if let Some(name) = addon["fileNameOnDisk"]
                        .as_str()
                        .filter(|s| s.ends_with(".jar"))
                    {
                        safe_path(name)?;
                        dependencies.push(json!({"path":format!("mods/{name}"),
                            "project_id":addon["addonID"].as_u64(), "file_id":addon["installedFile"]["id"].as_u64()}));
                        required += 1;
                        if !files.contains(&format!("mods/{name}")) {
                            missing.push(name);
                        }
                    }
                }
            }
            ("curseforge_instance", text(&doc["gameVersion"])?)
        }
        "mmc-pack.json" => {
            let mut game = None;
            for component in doc["components"]
                .as_array()
                .ok_or("missing Prism components")?
            {
                let kind = match component["uid"].as_str() {
                    Some("net.minecraft") => {
                        if game.replace(text(&component["version"])?).is_some() {
                            return Err("multiple Minecraft components".into());
                        }
                        continue;
                    }
                    Some("net.minecraftforge") => "forge",
                    Some("net.neoforged") => "neoforge",
                    Some("net.fabricmc.fabric-loader") => "fabric",
                    Some("org.quiltmc.quilt-loader") => "quilt",
                    _ => continue,
                };
                loaders.push((kind, exact(text(&component["version"])?)?));
            }
            version = None;
            ("prism", game.ok_or("missing Minecraft component")?)
        }
        _ => return Err("unsupported manifest".into()),
    };
    let [(kind, build)] = loaders.as_slice() else {
        return Err("expected exactly one mod loader".into());
    };
    let game = exact(game)?;
    if !(2..=3).contains(&game.split('.').count())
        || game.split('.').any(|part| part.parse::<u16>().is_err())
    {
        return Err("expected a stable Minecraft release".into());
    }
    let name = match doc.get("name") {
        Some(value) => text(value)?,
        None => fallback.ok_or("missing pack name")?,
    };
    let version = version.filter(|v| !v.is_null()).map(text).transpose()?;
    if declared > MAX_ENTRIES {
        return Err("too many declared files".into());
    }
    let prefix = format!("{override_dir}/");
    let mut overrides = 0;
    let mut scripts = 0;
    let mut jars = 0;
    for file in files {
        let path = if let Some(path) = file
            .strip_prefix(&prefix)
            .or_else(|| file.strip_prefix("client-overrides/"))
        {
            overrides += 1;
            path
        } else if installed {
            file.as_str()
        } else {
            continue;
        };
        if path.starts_with("mods/") && path.ends_with(".jar") {
            jars += 1;
        }
        if path.starts_with("scripts/") || (path.starts_with("kubejs/") && path.ends_with(".js")) {
            scripts += 1;
        }
    }
    missing.sort_unstable();
    // A CurseForge project ID alone cannot identify the local JAR, even if counts match.
    let status = if !missing.is_empty() || (required > 0 && (!installed || format == "curseforge"))
    {
        "unresolved"
    } else {
        "metadata_only"
    };
    Ok(json!({
        "name": name, "version": version, "format": format, "installed": installed,
        "minecraft": game, "loader": kind, "loader_version": build,
        "manifest_sha256": format!("{:x}", Sha256::digest(bytes)),
        "declared_files": declared, "required_files": required, "mod_jars": jars,
        "override_files": overrides, "script_files": scripts,
        "status": status, "missing_files": missing, "dependencies":dependencies,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn archive(name: &str, doc: Value, extras: &[&str]) -> Check<Value> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        zip.start_file(name, options)?;
        zip.write_all(&serde_json::to_vec(&doc)?)?;
        for path in extras {
            zip.start_file(*path, options)?;
        }
        inspect_zip(Cursor::new(zip.finish()?.into_inner()))
    }

    fn curse() -> Value {
        json!({"name":"Machines","version":"0.13.6",
             "minecraft":{"version":"1.16.5","modLoaders":[{"id":"forge-36.2.39","primary":true}]},
             "files":[{"projectID":42,"fileID":7,"required":true},{"projectID":13,"fileID":3,"required":false}],
             "overrides":"content"})
    }

    #[test]
    fn curseforge_blank_release_keeps_the_exact_forge_and_file_ids() -> Check<()> {
        let mut doc = curse();
        doc["version"] = json!("");
        doc["minecraft"]["modLoaders"][0]["id"] = json!("forge-36.2.35");
        let report = archive("manifest.json", doc.clone(), &[])?;
        assert!(report["version"].is_null());
        assert_eq!(report["loader_version"], "36.2.35");
        assert_eq!(report["dependencies"][0]["file_id"], 7);
        assert_eq!(report["status"], "unresolved");
        doc["version"] = json!(42);
        assert!(archive("manifest.json", doc, &[]).is_err());
        Ok(())
    }

    #[test]
    fn curseforge_keeps_exact_build_and_marks_missing_downloads() -> Check<()> {
        let report = archive(
            "manifest.json",
            curse(),
            &[
                "content/kubejs/server_scripts/a.js",
                "content/mods/helper.jar",
                "modlist.html",
            ],
        )?;
        assert_eq!(report["minecraft"], "1.16.5");
        assert_eq!(report["loader_version"], "36.2.39");
        assert_eq!(report["status"], "unresolved");
        assert_eq!(report["required_files"], 1);
        assert_eq!(report["declared_files"], 2);
        assert_eq!(
            report["dependencies"][0],
            json!({"project_id":42,"file_id":7,"required":true})
        );
        assert_eq!(report["dependencies"][1]["required"], false);
        assert_eq!(report["mod_jars"], 1);
        assert_eq!(report["script_files"], 1);
        assert_eq!(report["override_files"], 2);
        Ok(())
    }

    #[test]
    fn modrinth_excludes_server_and_optional_files() -> Check<()> {
        let report = archive(
            "modrinth.index.json",
            json!({"name":"Village","game":"minecraft","versionId":"v5",
            "dependencies":{"minecraft":"1.21.1","fabric-loader":"0.16.9"},
            "files":[{"path":"mods/a.jar"},{"path":"mods/b.jar","env":{"client":"unsupported"}},
                       {"path":"mods/c.jar","env":{"client":"optional"}}]}),
            &[
                "client-overrides/scripts/c.zs",
                "server-overrides/scripts/s.zs",
            ],
        )?;
        assert_eq!(report["loader"], "fabric");
        assert_eq!(report["version"], "v5");
        assert_eq!(report["required_files"], 1);
        assert_eq!(report["script_files"], 1);
        Ok(())
    }

    #[test]
    fn installed_profiles_keep_unknown_releases_and_report_missing_mods() -> Check<()> {
        let files = BTreeSet::from(["mods/a.jar".to_owned()]);
        let prism = json!({"components":[{"uid":"org.lwjgl3"},{"uid":"net.minecraft","version":"1.21.1"},
            {"uid":"net.neoforged","version":"21.1.259"}]});
        let report = summary(
            "mmc-pack.json",
            &serde_json::to_vec(&prism)?,
            &files,
            true,
            Some("My Pack"),
        )?;
        assert_eq!(report["loader"], "neoforge");
        assert!(report["version"].is_null());
        let instance = json!({"name":"Test","gameVersion":"1.7.10","baseModLoader":{"name":"forge-10.13.4.1614-1.7.10"},
            "installedAddons":[{"fileNameOnDisk":"a.jar"},{"fileNameOnDisk":"b.jar"}]});
        let report = summary(
            "minecraftinstance.json",
            &serde_json::to_vec(&instance)?,
            &files,
            true,
            None,
        )?;
        assert_eq!(report["missing_files"], json!(["b.jar"]));
        assert_eq!(report["status"], "unresolved");
        Ok(())
    }

    #[test]
    fn side_and_digest_metadata_are_validated_without_exporting_download_tokens() -> Check<()> {
        let mut doc = json!({"name":"Pack","game":"minecraft","versionId":"1.0",
          "dependencies":{"minecraft":"1.21.1","neoforge":"21.1.234"},
          "files":[{"path":"mods/only-client.jar","hashes":{"sha512":"a".repeat(128)},
                    "env":{"server":"unsupported"},"downloads":["private-download-url"]}]});
        let report = archive("modrinth.index.json", doc.clone(), &[])?;
        assert_eq!(report["dependencies"][0]["server"], "unsupported");
        assert_eq!(report["dependencies"][0]["client"], "required");
        assert_eq!(
            report["dependencies"][0]["expected_sha512"],
            "a".repeat(128)
        );
        assert!(!report.to_string().contains("private-download-url"));
        doc["files"][0]["hashes"]["sha512"] = json!("abcd");
        assert!(archive("modrinth.index.json", doc, &[]).is_err());
        Ok(())
    }

    #[test]
    fn unsafe_or_ambiguous_inputs_fail_before_reporting_a_pack() {
        for path in [
            "overrides/../escape",
            "C:/game/mods/a.jar",
            r"overrides\bad",
            "mods/NUL.jar",
            "Manifest.json",
            "modrinth.index.json",
        ] {
            assert!(
                archive("manifest.json", curse(), &[path]).is_err(),
                "{path}"
            );
        }
        let mut doc = curse();
        doc["minecraft"]["modLoaders"] = json!([{"id":"forge-36.2.1"},{"id":"forge-36.2.2"}]);
        assert!(archive("manifest.json", doc, &[]).is_err());
        assert!(read_json(std::io::repeat(0)).is_err());
        let mut end = [0_u8; 22];
        end[..4].copy_from_slice(b"PK\x05\x06");
        end[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(check_directory(&mut Cursor::new(end)).is_err());
    }
}
