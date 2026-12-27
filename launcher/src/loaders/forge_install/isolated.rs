//! Run the installer against a disposable copy. Only declared libraries
//! may be published, and only after the last processor exits.
use super::*;
use horizon_protection::windows::Staging;
use std::collections::{BTreeMap, BTreeSet};
use std::os::windows::fs::MetadataExt;

mod mappings;
mod publish;

/// Split-client FML looks up three jars by Maven coordinate *after*
/// BootstrapLauncher starts. They need not be in the launch classpath or
/// the processor checksum list. Keep only the named runtime outputs for
/// the selected game and loader, never arbitrary profile data or scratch.
pub(super) fn split_client(
    profile: &Value,
    game: &Value,
    kind: Kind,
    minecraft: &str,
    version: &str,
) -> Result<Vec<PathBuf>, String> {
    let data = &profile["data"];
    if data["MC_EXTRA"]["client"].is_null() {
        return Ok(Vec::new());
    }
    let stamp = game["arguments"]["game"].as_array().and_then(|args| {
        args.windows(2)
            .find(|pair| pair[0] == "--fml.mcpVersion" || pair[0] == "--fml.neoFormVersion")
            .and_then(|pair| pair[1].as_str())
    });
    let Some(stamp) = stamp else {
        return Ok(Vec::new());
    };
    if stamp.is_empty() || !stamp.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err("Invalid client mappings version".into());
    }
    let (_, group, name) = artifact(kind, minecraft);
    let group = group.replace('/', ".");
    let full = maven_version(kind, minecraft, version);
    let client = format!("net.minecraft:client:{minecraft}-{stamp}");
    let mut paths = Vec::new();
    for (key, coordinate) in [
        ("MC_EXTRA", format!("{client}:extra")),
        ("MC_SRG", format!("{client}:srg")),
        ("PATCHED", format!("{group}:{name}:{full}:client")),
    ] {
        if data[key]["client"].is_null() {
            continue;
        }
        if data[key]["client"] != format!("[{coordinate}]") {
            return Err(format!("Unexpected {key} library for {minecraft}"));
        }
        paths.push(crate::mojang::relative(&maven_path(&coordinate)?)?);
    }
    Ok(paths)
}

/// Every profile shares libraries, so the lock must cover the cache rather
/// than a single Forge version. Repair an interrupted handoff before trusting
/// even an existing loader's completion marker.
pub(crate) fn lock_cache(dir: &Path) -> Result<crate::backend::installation::VersionLock, String> {
    check_child(dir, &dir.join(".locks/loader-cache.lock"))?;
    let guard = crate::backend::version_lock_in(dir, "loader-cache", true)?;
    publish::recover(dir)?;
    Ok(guard)
}

// A lexical prefix alone does not exclude junctions or Windows stream names.
pub(super) fn check_path<'a>(dir: &Path, file: &'a Path) -> Result<&'a Path, String> {
    let relative = file
        .strip_prefix(dir.join("libraries"))
        .map_err(|_| "Installer output outside the library folder")?;
    if relative.as_os_str().is_empty() {
        return Err("Missing library name".into());
    }
    check_child(dir, file)?;
    Ok(relative)
}

pub(super) fn check_child(dir: &Path, file: &Path) -> Result<(), String> {
    let relative = file
        .strip_prefix(dir)
        .map_err(|_| "Invalid installer path")?;
    let mut path = dir.to_owned();
    for part in relative.components() {
        let std::path::Component::Normal(name) = part else {
            return Err("Invalid installer path".into());
        };
        let text = name.to_string_lossy();
        if text.contains(':') || text.ends_with([' ', '.']) {
            return Err("Invalid installer file name".into());
        }
        path.push(name);
        match path.symlink_metadata() {
            Ok(m)
                if m.file_attributes()
                    & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                    != 0 =>
            {
                return Err("Linked installer path".into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

pub(super) struct Install<'a> {
    pub profile: &'a Value,
    pub libraries: &'a [Value],
    pub launch: &'a [Value],
    pub minecraft: &'a str,
    pub dir: &'a Path,
    pub java: &'a Path,
    pub fetch: Fetch<'a>,
    pub log: &'a dyn Fn(String),
}

impl Install<'_> {
    pub fn run(
        &self,
        installer: &mut Installer,
        made: &[(PathBuf, Option<String>)],
    ) -> Result<(), String> {
        if self.profile["processors"]
            .as_array()
            .is_none_or(Vec::is_empty)
        {
            return Ok(());
        }
        let temp = tempfile::Builder::new()
            .prefix("horizon-installer-")
            .tempdir()
            .map_err(|e| e.to_string())?;
        let root = crate::backend::plain(temp.path().canonicalize().map_err(|e| e.to_string())?);
        let work = root.join("game");
        let runtime = root.join("java");
        let home = self
            .java
            .parent()
            .and_then(Path::parent)
            .ok_or("Missing Java runtime")?;
        let executable = runtime.join(self.java.strip_prefix(home).map_err(|e| e.to_string())?);
        // Scoop selects a JDK through a "current" junction. Resolve that
        // selection once. Links within the JDK still fail staging.
        let home = crate::backend::plain(
            home.canonicalize()
                .map_err(|e| format!("Cannot stage Java: {e}"))?,
        );
        let mut budget = Staging::new(8 << 30, 80_000);
        budget
            .copy_runtime(&home, &runtime)
            .map_err(|e| format!("Cannot stage Java: {e}"))?;
        let mc = crate::mojang::relative(self.minecraft)?;
        let vanilla = Path::new("versions")
            .join(mc)
            .join(format!("{}.jar", self.minecraft));
        if !self.dir.join(&vanilla).is_file() {
            return Err("Missing Minecraft jar".into());
        }
        let mut files = BTreeSet::from([vanilla]);
        let path = installer
            .path
            .strip_prefix(self.dir)
            .map_err(|e| e.to_string())?
            .to_owned();
        files.insert(path.clone());
        for library in self.libraries {
            let (name, _, _) = library_file(library)?;
            let file = Path::new("libraries").join(crate::mojang::relative(&name)?);
            if self
                .dir
                .join(&file)
                .try_exists()
                .map_err(|e| e.to_string())?
            {
                files.insert(file);
            }
        }
        for file in files {
            if !self.dir.join(&file).is_file() {
                return Err(format!(
                    "Expected an installer input file: {}",
                    file.display()
                ));
            }
            // Profiles can spell one Windows library with different casing.
            // Only reuse the staged file if both inputs really agree.
            let staged = work.join(&file);
            if staged.try_exists().map_err(|e| e.to_string())? {
                let actual = sha1_file(&staged);
                if actual.is_none() || actual != sha1_file(&self.dir.join(&file)) {
                    return Err(crate::i18n::tr("Conflicting installer inputs.").into());
                }
                continue;
            }
            budget
                .copy(&self.dir.join(&file), &staged)
                .map_err(|e| format!("Cannot stage {}: {e}", file.display()))?;
        }
        installer.path = work.join(path);
        let values = data(
            self.profile,
            installer,
            self.minecraft,
            &work,
            &work.join(".horizon-install"),
        )?;
        let mut steps = steps(self.profile, &values, &work)?;
        mappings::stage(self, &work, &mut steps)?;
        run_processors(&steps, &work, &executable, self.log)?;
        promote(&work, self.dir, made, self.launch, &steps)?;
        temp.close().map_err(|e| e.to_string())
    }
}

struct Output {
    relative: PathBuf,
    hashes: BTreeSet<String>,
}

// Alias existing files by their resolved path. A platform-specific library
// can be absent from the stage. Match its relative name only, so it is still
// required if an active processor explicitly promised to create it.
fn output_key(work: &Path, file: &Path) -> Result<PathBuf, String> {
    let relative = check_path(work, file)?;
    match file.canonicalize() {
        Ok(key) => Ok(key),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(relative.to_string_lossy().to_lowercase().into())
        }
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

fn promote(
    work: &Path,
    dir: &Path,
    made: &[(PathBuf, Option<String>)],
    launch: &[Value],
    steps: &[Step],
) -> Result<(), String> {
    // Resolve aliases on the actual staging volume. A later processor may
    // have replaced an earlier output, including one whose step was skipped.
    let mut declared = BTreeMap::<PathBuf, BTreeSet<String>>::new();
    for (path, hash) in steps.iter().flat_map(|step| &step.outputs) {
        let key = output_key(work, path)?;
        declared.entry(key).or_default().insert(hash.clone());
    }
    let mut outputs = BTreeMap::<PathBuf, Output>::new();
    let mut include = |dest: &Path, hash: Option<String>, required: bool| -> Result<(), String> {
        let relative = check_path(dir, dest)?;
        let src = work.join("libraries").join(relative);
        let key = output_key(work, &src)?;
        // A processor may have rebuilt a stale launch library that the
        // download phase kept for lack of an artifact checksum. Do not
        // extend that permission to other pre-existing inputs.
        if required || declared.contains_key(&key) || outputs.contains_key(&key) {
            let output = outputs.entry(key.clone()).or_insert_with(|| Output {
                relative: relative.to_owned(),
                hashes: declared.get(&key).cloned().unwrap_or_default(),
            });
            output.hashes.extend(hash);
        }
        Ok(())
    };
    for (dest, hash) in made {
        include(dest, hash.clone(), true)?;
    }
    for library in launch {
        let (name, hash, _) = library_file(library)?;
        let dest = dir.join("libraries").join(crate::mojang::relative(&name)?);
        include(&dest, hash, false)?;
    }
    publish::apply(work, dir, outputs.into_values())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_steps_cannot_replace_a_validated_output() {
        let dir = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let path = "libraries/net/x/patched/1/patched-1.jar";
        let file = work.path().join(path);
        let dest = dir.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, b"later").unwrap();
        let first = crate::sources::sha1_hex(b"first");
        let later = crate::sources::sha1_hex(b"later");
        let profile = json!({"processors": [
            {"jar": "net.x:first:1", "outputs": {"[net.x:patched:1]": first}},
            {"jar": "net.x:later:1", "outputs": {"[net.x:patched:1]": later}}
        ]});
        let steps = steps(&profile, &HashMap::new(), work.path()).unwrap();
        let publish = |hash, steps: &[Step]| {
            promote(work.path(), dir.path(), &[(dest.clone(), hash)], &[], steps)
        };
        // Later changed the bytes without declaring the change, or supplied
        // a conflicting hash of its own. Neither can erase the first check.
        assert!(publish(None, &steps[..1]).is_err());
        assert!(publish(Some(later.clone()), &steps).is_err());
        assert!(!dest.try_exists().unwrap());
        fs::write(&file, b"first").unwrap();
        assert!(publish(Some(later), &steps[..1]).is_err());
        assert!(!dest.try_exists().unwrap());
        publish(Some(first), &steps[..1]).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"first");
    }

    #[test]
    fn only_the_reviewed_launch_library_replaces_a_stale_cached_copy() {
        let dir = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        for (root, bytes) in [(dir.path(), "stale"), (work.path(), "rebuilt")] {
            fs::create_dir_all(root.join("libraries")).unwrap();
            for name in ["client.jar", "unchanged.jar", "private.jar"] {
                fs::write(root.join("libraries").join(name), bytes).unwrap();
            }
        }
        let hash = crate::sources::sha1_hex(b"rebuilt");
        let profile = json!({"processors": [{"jar": "net.x:patch:1", "outputs": {
            "{LIBRARY_DIR}/client.jar": hash,
            "{LIBRARY_DIR}/private.jar": hash
        }}]});
        let data = HashMap::from([(
            "LIBRARY_DIR".into(),
            work.path().join("libraries").display().to_string(),
        )]);
        let steps = steps(&profile, &data, work.path()).unwrap();
        // On the usual case-insensitive Windows volume the profile can
        // spell the same input differently from the processor.
        let client = if work.path().join("libraries/CLIENT.jar").is_file() {
            "CLIENT.jar"
        } else {
            "client.jar"
        };
        let launch = [client, "unchanged.jar", "not-staged.jar"]
            .map(|path| json!({"downloads":{"artifact":{"path":path}}}));
        promote(work.path(), dir.path(), &[], &launch, &steps).unwrap();
        let read = |name| fs::read(dir.path().join("libraries").join(name)).unwrap();
        assert_eq!(read("client.jar"), b"rebuilt");
        assert_eq!(read("unchanged.jar"), b"stale");
        assert_eq!(read("private.jar"), b"stale");
        fs::remove_file(work.path().join("libraries/client.jar")).unwrap();
        assert!(promote(work.path(), dir.path(), &[], &launch, &steps).is_err());
    }

    #[test]
    fn rejects_outputs_outside_libraries_and_rolls_back_a_failed_publish() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let dest = dir.path().join("libraries");
        for name in ["../outside", "data:stream", "folder./name"] {
            assert!(check_path(dir.path(), &dest.join(name)).is_err());
        }
        let root = work.path().join("libraries");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&dest).unwrap();
        let outputs = [(dest.join("a.jar"), None), (dest.join("b.jar"), None)];
        for (file, _) in &outputs {
            fs::write(file, b"original").unwrap();
            fs::write(root.join(file.file_name().unwrap()), b"replacement").unwrap();
        }
        // Permit reading the backup but prevent the second rename.
        let _locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
            .open(&outputs[1].0)
            .unwrap();
        assert!(promote(work.path(), dir.path(), &outputs, &[], &[]).is_err());
        for (file, _) in &outputs {
            assert_eq!(fs::read(file).unwrap(), b"original");
        }
    }

    #[test]
    fn only_declared_outputs_return_after_all_checks_pass() {
        let dir = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let root = work.path().join("libraries");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.jar"), b"a").unwrap();
        fs::write(root.join("b.jar"), b"wrong").unwrap();
        fs::write(root.join("other.jar"), b"unrequested").unwrap();
        let dest = dir.path().join("libraries");
        let outputs = [
            (dest.join("a.jar"), None),
            (dest.join("b.jar"), Some(crate::sources::sha1_hex(b"b"))),
        ];
        assert!(promote(work.path(), dir.path(), &outputs, &[], &[]).is_err());
        assert!(!dest.join("a.jar").exists());
        fs::write(root.join("b.jar"), b"b").unwrap();
        promote(work.path(), dir.path(), &outputs, &[], &[]).unwrap();
        assert_eq!(fs::read(dest.join("b.jar")).unwrap(), b"b");
        assert!(!dest.join("other.jar").exists());
    }
}
