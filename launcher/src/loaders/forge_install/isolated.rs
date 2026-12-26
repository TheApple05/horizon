//! Run the installer against a disposable copy. The host decides which
//! outputs were missing before any processor ran. Never merge the tree.
use super::*;
use horizon_protection::windows::Staging;
use std::collections::BTreeSet;
use std::os::windows::fs::MetadataExt;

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
    pub minecraft: &'a str,
    pub dir: &'a Path,
    pub java: &'a Path,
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
        let mut budget = Staging::new(8 << 30, 80_000);
        budget
            .copy_runtime(home, &runtime)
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
            budget
                .copy(&self.dir.join(&file), &work.join(&file))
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
        run_processors(self.profile, &values, &work, &executable, self.log)?;
        promote(&work, self.dir, made)?;
        temp.close().map_err(|e| e.to_string())
    }
}

fn promote(work: &Path, dir: &Path, made: &[(PathBuf, Option<String>)]) -> Result<(), String> {
    let mut budget = Staging::new(2 << 30, 4096);
    let mut checked = Vec::new();
    for (dest, sha1) in made {
        let relative = check_path(dir, dest)?;
        let src = work.join("libraries").join(relative);
        let parent = dest.parent().ok_or("Missing library folder")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let temp = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
        let verified = temp.path().join("output");
        if !src.is_file() {
            return Err("Missing processor output".into());
        }
        budget.copy(&src, &verified).map_err(|e| e.to_string())?;
        if sha1.is_some() && sha1_file(&verified).as_ref() != sha1.as_ref() {
            return Err(format!(
                "{} failed its installer checksum",
                relative.display()
            ));
        }
        let old = temp.path().join("previous");
        if dest.try_exists().map_err(|e| e.to_string())? {
            if !dest.is_file() {
                return Err("Expected a library file".into());
            }
            budget.copy(dest, &old).map_err(|e| e.to_string())?;
        }
        checked.push((temp, verified, dest, old));
    }
    for (i, (_, verified, dest, _)) in checked.iter().enumerate() {
        if let Err(e) = fs::rename(verified, dest) {
            let mut reason = format!("{}: {e}", dest.display());
            for (_, _, written, old) in checked[..i].iter().rev() {
                let restored = if old.is_file() {
                    fs::rename(old, written)
                } else {
                    fs::remove_file(written)
                };
                if let Err(e) = restored {
                    reason.push_str(&format!("; could not restore {}: {e}", written.display()));
                }
            }
            return Err(reason);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(promote(work.path(), dir.path(), &outputs).is_err());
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
        assert!(promote(work.path(), dir.path(), &outputs).is_err());
        assert!(!dest.join("a.jar").exists());
        fs::write(root.join("b.jar"), b"b").unwrap();
        promote(work.path(), dir.path(), &outputs).unwrap();
        assert_eq!(fs::read(dest.join("b.jar")).unwrap(), b"b");
        assert!(!dest.join("other.jar").exists());
    }
}
