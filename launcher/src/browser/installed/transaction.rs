//! Install into a private home. Publish only changed package paths and the two browser
//! metadata files. The exclusive directory also keeps a second updater out. If the process
//! dies mid-rename, retain the plan and original files and refuse another update.
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const UPDATE: &str = ".mod-browser-update";

/// Once active files may have moved, new game launches must wait. If rollback itself
/// fails or the updater is interrupted, preserve originals and the journal for recovery.
pub fn ensure_ready(home: &Path) -> Result<(), String> {
    let journal = home.join(UPDATE).join("moves");
    match journal.try_exists() {
        Ok(false) => Ok(()),
        _ => Err(journal.display().to_string()),
    }
}

pub(super) struct Transaction<'a> {
    home: &'a Path,
    root: PathBuf,
    pub stage: PathBuf,
    retain: bool,
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.retain {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

impl<'a> Transaction<'a> {
    pub fn begin(home: &'a Path) -> Result<Self, String> {
        let root = home.join(UPDATE);
        fs::create_dir(&root).map_err(|e| format!("{}: {e}", root.display()))?;
        let tx = Self {
            home,
            stage: root.join("next"),
            root,
            retain: false,
        };
        fs::create_dir(&tx.stage).map_err(|e| e.to_string())?;
        Ok(tx)
    }

    // Paths are validated by the planner. Never follow a link in the live package tree
    // or replace a file this browser doesn't own, including a dangling symlink.
    fn move_paths(&self, old: &[String], new: &[String]) -> io::Result<Vec<(PathBuf, PathBuf)>> {
        let mut moves = Vec::new();
        for path in old.iter().chain(new) {
            let live = self.home.join(path);
            let parent = live.parent().unwrap();
            if parent != self.home {
                fs::create_dir_all(parent)?;
                if !parent.symlink_metadata()?.is_dir() {
                    return Err(io::Error::other(parent.display().to_string()));
                }
            }
            match live.symlink_metadata() {
                Ok(m) if m.is_symlink() || !old.contains(path) => {
                    return Err(io::Error::other(live.display().to_string()))
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        for path in old {
            let live = self.home.join(path);
            if live.try_exists()? {
                let backup = self.root.join("original").join(path);
                fs::create_dir_all(backup.parent().unwrap())?;
                moves.push((live, backup));
            }
        }
        for path in new {
            moves.push((self.stage.join(path), self.home.join(path)));
        }
        Ok(moves)
    }

    pub fn publish(mut self, old: &[String], new: &[String]) -> Result<(), String> {
        let moves = self.move_paths(old, new).map_err(|e| e.to_string())?;
        let journal = self.root.join("moves");
        let mut file = fs::File::create_new(&journal).map_err(|e| e.to_string())?;
        for (from, to) in &moves {
            writeln!(
                file,
                "{}\t{}",
                from.strip_prefix(self.home).unwrap().display(),
                to.strip_prefix(self.home).unwrap().display()
            )
            .map_err(|e| e.to_string())?;
        }
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        self.retain = true;
        for (i, (from, to)) in moves.iter().enumerate() {
            if let Err(e) = move_into_empty(from, to) {
                for (src, dst) in moves[..i].iter().rev() {
                    move_into_empty(dst, src).map_err(|undo| {
                        format!("{e}. {}: {undo}. {}", src.display(), journal.display())
                    })?;
                }
                self.retain = false;
                return Err(format!("{}: {e}", to.display()));
            }
        }
        self.retain = false;
        Ok(())
    }
}

fn move_into_empty(from: &Path, to: &Path) -> io::Result<()> {
    match to.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::rename(from, to),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::other(to.display().to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_second_move_restores_the_original_files_and_unlocks() {
        let home = std::env::temp_dir().join(format!("horizon-update-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let paths = ["mods/a.jar".to_string(), "mods/b.jar".to_string()];
        fs::create_dir(home.join("mods")).unwrap();
        for path in &paths {
            fs::write(home.join(path), path).unwrap();
        }
        let tx = Transaction::begin(&home).unwrap();
        assert!(Transaction::begin(&home).is_err());
        assert!(ensure_ready(&home).is_ok());
        fs::write(tx.root.join("moves"), b"interrupted").unwrap();
        assert!(ensure_ready(&home).is_err());
        fs::remove_file(tx.root.join("moves")).unwrap();
        fs::create_dir(tx.stage.join("mods")).unwrap();
        fs::write(tx.stage.join(&paths[0]), b"new").unwrap();
        assert!(tx.publish(&paths, &paths).is_err());
        for path in &paths {
            assert_eq!(fs::read_to_string(home.join(path)).unwrap(), *path);
        }
        let tx = Transaction::begin(&home).unwrap();
        fs::create_dir(tx.stage.join("mods")).unwrap();
        for path in &paths {
            fs::write(tx.stage.join(path), b"new").unwrap();
        }
        tx.publish(&paths, &paths).unwrap();
        for path in &paths {
            assert_eq!(fs::read(home.join(path)).unwrap(), b"new");
        }
        fs::remove_dir_all(home).unwrap();
    }
}
