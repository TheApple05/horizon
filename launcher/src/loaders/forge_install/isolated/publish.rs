//! A pending directory belongs to the cache lock holder. Its presence means
//! undo the handoff before using a profile. Detaching it commits the set.
use super::{check_child, check_path, sha1_file, Output, Staging};
use crate::i18n::{tr, trf};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const PENDING: &str = ".horizon-libraries-pending";
const JOURNAL: &str = "changes.json";
const MAX_JOURNAL: u64 = 2 << 20;
const MAX_FILES: usize = 4096;
const MAX_BYTES: u64 = 2 << 30;

#[derive(Serialize, Deserialize)]
struct Change {
    relative: PathBuf,
    replacement: String,
    original: Option<String>,
}

fn digest(path: &Path, remaining: &mut u64) -> io::Result<String> {
    let mut hash = Sha256::new();
    let n = io::copy(&mut fs::File::open(path)?.take(*remaining + 1), &mut hash)?;
    *remaining = remaining.checked_sub(n).ok_or(io::ErrorKind::InvalidData)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn sync(path: &Path) -> io::Result<()> {
    fs::File::options().write(true).open(path)?.sync_all()
}

fn prepare(
    work: &Path,
    dir: &Path,
    outputs: impl Iterator<Item = Output>,
) -> Result<Vec<Change>, String> {
    let stage = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
    let mut copies = Staging::new(MAX_BYTES, MAX_FILES);
    let mut remaining = MAX_BYTES;
    let mut changes = Vec::new();
    for Output { relative, hashes } in outputs {
        let dest = dir.join("libraries").join(&relative);
        check_path(dir, &dest)?;
        let src = work.join("libraries").join(&relative);
        check_path(work, &src)?;
        if !src.is_file() {
            return Err(tr("Missing processor output").into());
        }
        let index = changes.len();
        let new = stage.path().join(format!("new-{index}"));
        copies.copy(&src, &new).map_err(|e| e.to_string())?;
        if !hashes.is_empty() {
            let actual = sha1_file(&new);
            if hashes.iter().any(|hash| Some(hash) != actual.as_ref()) {
                return Err(trf(
                    "{file} failed its installer checksum",
                    &[("file", &relative.display().to_string())],
                ));
            }
            if sha1_file(&dest) == actual {
                fs::remove_file(&new).map_err(|e| e.to_string())?;
                continue;
            }
        }
        let original = if dest.try_exists().map_err(|e| e.to_string())? {
            if !dest.is_file() {
                return Err(tr("Expected a library file").into());
            }
            let backup = stage.path().join(format!("old-{index}"));
            copies.copy(&dest, &backup).map_err(|e| e.to_string())?;
            sync(&backup).map_err(|e| e.to_string())?;
            Some(digest(&backup, &mut remaining).map_err(|e| e.to_string())?)
        } else {
            let parent = dest
                .parent()
                .ok_or_else(|| tr("Missing library folder").to_owned())?;
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            None
        };
        sync(&new).map_err(|e| e.to_string())?;
        changes.push(Change {
            relative,
            replacement: digest(&new, &mut remaining).map_err(|e| e.to_string())?,
            original,
        });
    }
    if !changes.is_empty() {
        let bytes = serde_json::to_vec(&changes).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_JOURNAL {
            return Err(tr("Too many installer outputs").into());
        }
        let write = || -> io::Result<()> {
            let mut file = fs::File::create_new(stage.path().join(JOURNAL))?;
            file.write_all(&bytes)?;
            file.sync_all()
        };
        write().map_err(|e| e.to_string())?;
        fs::rename(stage.path(), dir.join(PENDING)).map_err(|e| e.to_string())?;
    }
    Ok(changes)
}

// Move the whole journal out of the recovery slot before removing any backups.
fn detach(dir: &Path) -> io::Result<()> {
    let trash = tempfile::tempdir_in(dir)?;
    fs::rename(dir.join(PENDING), trash.path().join("finished"))
}

fn undo(
    dir: &Path,
    pending: &Path,
    index: usize,
    change: &Change,
    remaining: &mut u64,
) -> Result<(), String> {
    let dest = dir.join("libraries").join(&change.relative);
    check_path(dir, &dest)?;
    let new = pending.join(format!("new-{index}"));
    check_child(dir, &new)?;
    if new.try_exists().map_err(|e| e.to_string())? {
        return Ok(()); // This file was never published.
    }
    if change.original.is_none() && !dest.try_exists().map_err(|e| e.to_string())? {
        return Ok(());
    }
    let current = digest(&dest, remaining).map_err(|e| e.to_string())?;
    if change.original.as_ref() == Some(&current) {
        return Ok(()); // A previous rollback restored it before being interrupted.
    }
    if current != change.replacement {
        return Err(tr("The library was changed by another program.").into());
    }
    if let Some(original) = &change.original {
        let backup = pending.join(format!("old-{index}"));
        check_child(dir, &backup)?;
        if &digest(&backup, remaining).map_err(|e| e.to_string())? != original {
            return Err(tr("The library backup changed.").into());
        }
        fs::rename(&backup, dest).map_err(|e| format!("{}: {e}", backup.display()))
    } else {
        fs::remove_file(dest).map_err(|e| e.to_string())
    }
}

pub(super) fn recover(dir: &Path) -> Result<(), String> {
    let pending = dir.join(PENDING);
    let restore = || -> Result<(), String> {
        let journal = pending.join(JOURNAL);
        check_child(dir, &journal)?;
        if !pending.try_exists().map_err(|e| e.to_string())? {
            return Ok(());
        }
        let bytes =
            crate::instances::read_capped(&journal, MAX_JOURNAL).map_err(|e| e.to_string())?;
        let changes: Vec<Change> = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if changes.is_empty() || changes.len() > MAX_FILES {
            return Err(tr("Invalid library recovery record.").into());
        }
        let mut remaining = MAX_BYTES;
        let mut failure = None;
        for (index, change) in changes.iter().enumerate().rev() {
            if let Err(e) = undo(dir, &pending, index, change, &mut remaining) {
                failure.get_or_insert_with(|| format!("{}: {e}", change.relative.display()));
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        detach(dir).map_err(|e| e.to_string())
    };
    restore().map_err(|e| {
        trf(
            "Could not restore the game libraries. Recovery files are in {path}. {error}",
            &[("path", &pending.display().to_string()), ("error", &e)],
        )
    })
}

pub(super) fn apply(
    work: &Path,
    dir: &Path,
    outputs: impl Iterator<Item = Output>,
) -> Result<(), String> {
    let changes = prepare(work, dir, outputs)?;
    if changes.is_empty() {
        return Ok(());
    }
    let publish = || -> Result<(), String> {
        for (index, change) in changes.iter().enumerate() {
            let dest = dir.join("libraries").join(&change.relative);
            check_path(dir, &dest)?;
            let new = dir.join(PENDING).join(format!("new-{index}"));
            fs::rename(new, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        }
        detach(dir).map_err(|e| e.to_string())
    };
    publish().map_err(|error| match recover(dir) {
        Ok(()) => error,
        Err(rollback) => format!("{error}. {rollback}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loaders::Cache;

    // Leave the disk exactly as after two of three successful renames and
    // an abrupt stop. The middle library did not previously exist.
    fn interrupted(dir: &Path) {
        let work = tempfile::tempdir().unwrap();
        let live = dir.join("libraries");
        let staged = work.path().join("libraries");
        fs::create_dir(&live).unwrap();
        fs::create_dir(&staged).unwrap();
        let outputs = ["a.jar", "b.jar", "c.jar"].into_iter().map(|name| {
            if name != "b.jar" {
                fs::write(live.join(name), b"original").unwrap();
            }
            fs::write(staged.join(name), b"replacement").unwrap();
            Output {
                relative: name.into(),
                hashes: Default::default(),
            }
        });
        prepare(work.path(), dir, outputs).unwrap();
        let pending = dir.join(PENDING);
        fs::rename(pending.join("new-0"), live.join("a.jar")).unwrap();
        fs::rename(pending.join("new-1"), live.join("b.jar")).unwrap();
    }

    #[test]
    fn a_locked_restore_retains_its_backup_and_retries_on_cache_open() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        interrupted(dir);
        let pending = dir.join(PENDING);
        let live = dir.join("libraries");
        let locked = fs::File::options()
            .read(true)
            .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
            .open(live.join("a.jar"))
            .unwrap();
        let Err(error) = Cache::open(dir) else {
            panic!("cannot restore the locked library");
        };
        assert!(error.contains(&pending.display().to_string()), "{error}");
        assert_eq!(fs::read(pending.join("old-0")).unwrap(), b"original");
        assert!(!live.join("b.jar").try_exists().unwrap());
        assert_eq!(fs::read(live.join("c.jar")).unwrap(), b"original");
        drop(locked);
        let _cache = Cache::open(dir).unwrap();
        assert_eq!(fs::read(live.join("a.jar")).unwrap(), b"original");
        assert!(!pending.try_exists().unwrap());
    }

    #[test]
    fn recovery_never_overwrites_an_independent_replacement() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        interrupted(dir);
        let live = dir.join("libraries/a.jar");
        fs::write(&live, b"changed after interruption").unwrap();
        assert!(Cache::open(dir).is_err());
        assert_eq!(fs::read(live).unwrap(), b"changed after interruption");
        assert_eq!(
            fs::read(dir.join(PENDING).join("old-0")).unwrap(),
            b"original"
        );
    }

    #[test]
    fn cache_lease_excludes_a_second_launcher_until_release() {
        const CHILD: &str = "HORIZON_TEST_INSTALL_CACHE";
        if let Some(root) = std::env::var_os(CHILD) {
            let dir = Path::new(&root);
            assert!(
                crate::backend::installation::try_version_lock_in(dir, "loader-cache").is_none()
            );
            fs::File::create_new(dir.join("blocked")).unwrap();
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let first = Cache::open(dir).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--include-ignored", "--exact", "loaders::forge_install::isolated::publish::tests::cache_lease_excludes_a_second_launcher_until_release"])
            .current_dir(dir)
            .env(CHILD, dir)
            .env("HORIZON_LAUNCHER_HOME", dir.join("launcher"))
            .env("HORIZON_HOME", dir.join("home"))
            .env("XDG_DATA_HOME", dir.join("xdg-data"))
            .env("XDG_CONFIG_HOME", dir.join("xdg-config"))
            .env("HORIZON_LAUNCHER_NO_SELF_UPDATE", "1")
            .env("HORIZON_NO_AUDIO", "1")
            .env("HORIZON_LAUNCHER_TRASH", dir.join("trash"))
            .env("HORIZON_LAUNCHER_CLIPBOARD", dir.join("clipboard"))
            .env("HORIZON_LAUNCHER_DESKTOP", dir.join("desktop"))
            .status()
            .unwrap();
        assert!(status.success() && dir.join("blocked").is_file());
        drop(first);
        assert!(crate::backend::installation::try_version_lock_in(dir, "loader-cache").is_some());
    }
}
