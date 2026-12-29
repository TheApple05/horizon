//! Only a sealed, fully staged publication is visible at UPDATE. Its presence means undo,
//! even if the process died after the last rename. Moving that directory out of the way
//! commits a verified generation before any original can be discarded.
use super::{updates, Entry, Installed, MANIFEST};
use crate::browser::{java, SourceId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

mod storage;
pub(super) mod undo;
pub(in crate::browser) use storage::{directory, exists, move_into_empty};
use storage::{read, sync_dir, sync_tree};

const UPDATE: &str = ".mod-browser-update";
const LOCK: &str = ".mod-browser-update.lock";

/// Keep the lock inode across updates. A crashed process releases its OS lock.
pub struct InstanceLock(File);

impl Drop for InstanceLock {
    fn drop(&mut self) {
        // A concurrent fork can briefly inherit a copy. Closing just this descriptor
        // would keep the lock until the child execs, breaking an immediate retry.
        let _ = self.0.unlock();
    }
}

fn acquire(home: &Path) -> Result<InstanceLock, String> {
    fs::create_dir_all(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let path = home.join(LOCK);
    storage::lock(&path)
        .map(InstanceLock)
        .map_err(|e| format!("{}: {e}", path.display()))
}

pub fn lock_instance(home: &Path) -> Result<InstanceLock, String> {
    let lock = acquire(home)?;
    recover(home).map_err(|e| format!("{}: {e}", home.join(UPDATE).display()))?;
    Ok(lock)
}

/// Even an unreadable transaction or dangling link needs attention.
pub fn needs_recovery(home: &Path) -> bool {
    !matches!(exists(&home.join(UPDATE)), Ok(false))
}

/// Ordinary startup does not create files. Never interpret an old text journal as paths.
pub fn ensure_ready(home: &Path) -> Result<(), String> {
    if needs_recovery(home) || !matches!(exists(&home.join(LOCK)), Ok(false)) {
        drop(lock_instance(home)?);
    }
    Ok(())
}

pub(in crate::browser) fn scratch(home: &Path) -> io::Result<PathBuf> {
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(home.join(format!("{UPDATE}-{:032x}", u128::from_le_bytes(nonce))))
}

pub(super) struct Transaction<'a> {
    home: &'a Path,
    _lock: InstanceLock,
    root: PathBuf,
    pub stage: PathBuf,
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        // The visible transaction is a different name and is never deleted by Drop.
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub(super) type Selection = (SourceId, String, bool);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    schema: u8,
    instance: String,
    previous: String,
    next: String,
    flags: Option<String>,
    selected: Vec<Selection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backup: Option<String>,
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn instance(home: &Path) -> io::Result<String> {
    Ok(digest(home.canonicalize()?.as_os_str().as_encoded_bytes()))
}

fn require(valid: bool) -> io::Result<()> {
    valid.then_some(()).ok_or(io::ErrorKind::InvalidData.into())
}

fn package(entry: &Entry, disabled: bool) -> io::Result<String> {
    if disabled {
        require(entry.file.starts_with("mods/"))?;
        Ok(format!("{}.disabled", entry.file))
    } else {
        Ok(entry.file.clone())
    }
}

/// Both active packs and accepted incompatibilities are keyed by ZIP name.
/// Read all matching lines. Never rewrite the player's preferences during recovery.
pub(super) fn pack_references(home: &Path) -> io::Result<HashSet<String>> {
    let path = home.join("options.txt");
    let mut ids = HashSet::new();
    if exists(&path)? {
        let bytes = read(&path)?;
        let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
        for line in text.lines() {
            if let Some(("resourcePacks" | "incompatibleResourcePacks", value)) =
                line.split_once(':')
            {
                for id in serde_json::from_str::<Vec<String>>(value)? {
                    if let Some(name) = id.strip_prefix("file/") {
                        ids.insert(format!("resourcepacks/{name}"));
                    }
                }
            }
        }
    }
    Ok(ids)
}

impl<'a> Transaction<'a> {
    pub fn begin(home: &'a Path) -> Result<Self, String> {
        let lock = lock_instance(home)?;
        let root = scratch(home).map_err(|e| e.to_string())?;
        fs::create_dir(&root).map_err(|e| e.to_string())?;
        let tx = Self {
            home,
            _lock: lock,
            stage: root.join("stage"),
            root,
        };
        fs::create_dir(&tx.stage).map_err(|e| e.to_string())?;
        Ok(tx)
    }

    fn backup(&self) -> io::Result<(u64, Option<String>)> {
        let limit = undo::limit(self.home)?;
        Ok((
            limit,
            (limit > 0).then(|| digest(self.root.as_os_str().as_encoded_bytes())),
        ))
    }

    pub fn stage_manifest(&self, next: &Installed) -> Result<(), String> {
        let (_, generation) = self.backup().map_err(|e| e.to_string())?;
        next.save_generation(&self.stage, generation.as_deref())
    }

    fn prepare(
        &self,
        selected: Vec<Selection>,
        manifest: &[u8],
        flags: Option<&[u8]>,
    ) -> io::Result<()> {
        let path = self.stage.join(MANIFEST);
        let next = read(&path)?;
        let staged = strict_manifest(&next)?;
        let (limit, backup) = self.backup()?;
        require(staged.undo_generation == backup)?;
        let entries = staged.entries;
        let journal = Journal {
            schema: 1,
            instance: instance(self.home)?,
            previous: digest(manifest),
            next: digest(&next),
            flags: flags.map(digest),
            backup,
            selected,
        };
        for (i, (source, id, disabled)) in journal.selected.iter().enumerate() {
            let entry = find(&entries, *source, id)?;
            let path = self.stage.join(package(entry, *disabled)?);
            directory(path.parent().unwrap())?;
            move_into_empty(&path, &self.root.join(format!("new-{i}")))?;
        }
        move_into_empty(&self.stage.join(MANIFEST), &self.root.join("new"))?;
        fs::remove_dir_all(&self.stage)?;
        let bytes = serde_json::to_vec(&journal)?;
        File::create_new(self.root.join("moves"))?.write_all(&bytes)?;
        File::create_new(self.root.join("seal"))?.write_all(digest(&bytes).as_bytes())?;
        sync_tree(&self.root)?;
        require(inspect(self.home, &self.root)?.completed == 0)?;
        if limit > 0 {
            undo::preflight(self, &journal, manifest, &entries, bytes.len(), limit)?;
        }
        move_into_empty(&self.root, &self.home.join(UPDATE))?;
        sync_dir(self.home)
    }

    pub fn publish(
        self,
        selected: Vec<Selection>,
        manifest: &[u8],
        flags: Option<&[u8]>,
    ) -> Result<(), String> {
        self.prepare(selected, manifest, flags)
            .map_err(|e| e.to_string())?;
        let root = self.home.join(UPDATE);
        let plan = inspect(self.home, &root).map_err(|e| e.to_string())?;
        for (from, to) in &plan.moves {
            if let Err(e) = relocate(from, to) {
                recover(self.home).map_err(|undo| format!("{}: {e}. {undo}", root.display()))?;
                return Err(format!("{}: {e}", to.display()));
            }
        }
        finish(self.home, plan.moves.len()).map_err(|e| {
            if needs_recovery(self.home) {
                if let Err(undo) = recover(self.home) {
                    return format!("{}: {e}. {undo}", root.display());
                }
            }
            e.to_string()
        })
    }
}

// Deserialize all entries strictly. Browsing tolerates unknown entries, recovery must not.
#[derive(Deserialize)]
struct Manifest {
    entries: Vec<Entry>,
    undo_generation: Option<String>,
}

fn strict_manifest(bytes: &[u8]) -> io::Result<Manifest> {
    let list: Manifest = serde_json::from_slice(bytes)?;
    updates::validate_owners(&list.entries).map_err(io::Error::other)?;
    Ok(list)
}

pub(super) fn strict_entries(bytes: &[u8]) -> io::Result<Vec<Entry>> {
    Ok(strict_manifest(bytes)?.entries)
}

fn find<'a>(entries: &'a [Entry], source: SourceId, id: &str) -> io::Result<&'a Entry> {
    entries
        .iter()
        .find(|e| e.source == source && e.project == id)
        .ok_or(io::ErrorKind::InvalidData.into())
}

struct Plan {
    moves: Vec<(PathBuf, PathBuf)>,
    completed: usize,
}

fn journal(home: &Path, root: &Path) -> io::Result<Journal> {
    directory(home)?;
    directory(root)?;
    let bytes = read(&root.join("moves"))?;
    let restoring = exists(&root.join(undo::RESTORING))?;
    let seal = if restoring { undo::RESTORING } else { "seal" };
    require(read(&root.join(seal))? == digest(&bytes).as_bytes())?;
    let journal: Journal = serde_json::from_slice(&bytes)?;
    require(!restoring || journal.backup.is_some())?;
    require(
        journal.schema == 1 && journal.instance == instance(home)? && !journal.selected.is_empty(),
    )?;
    Ok(journal)
}

fn check_flags(home: &Path, expected: &Option<String>) -> io::Result<()> {
    let flags = home.join(java::MODS_LIST);
    let flags_digest = if exists(&flags)? {
        Some(digest(&read(&flags)?))
    } else {
        None
    };
    require(flags_digest == *expected)
}

/// The private slot for each old file is full iff that move happened. A new slot is
/// empty iff its move happened. This also describes every prefix reached during undo.
/// Verify *all* live and private bytes before the first reverse rename.
fn inspect(home: &Path, root: &Path) -> io::Result<Plan> {
    let journal = journal(home, root)?;
    check_flags(home, &journal.flags)?;
    let manifest = |slot: &str, hash: &str| {
        let file = root.join(slot);
        let path = if exists(&file)? {
            file
        } else {
            home.join(MANIFEST)
        };
        let data = read(&path)?;
        require(digest(&data) == hash)?;
        strict_entries(&data)
    };
    let old = manifest("old", &journal.previous)?;
    let new = manifest("new", &journal.next)?;
    let mut selected = HashSet::new();
    for (source, id, _) in &journal.selected {
        require(selected.insert((*source, id)))?;
    }
    require(old.len() == new.len())?;
    for e in &old {
        let next = find(&new, e.source, &e.project)?;
        require(if selected.contains(&(e.source, &e.project)) {
            e.kind == next.kind
                && e.version != next.version
                && e.dependency == next.dependency
                && crate::browser::horizon::mod_id(e) == crate::browser::horizon::mod_id(next)
                && crate::native_status::is_native_file(&e.file)
                    == crate::native_status::is_native_file(&next.file)
                && (e.verdict.as_deref() != Some("Verified") || next.verdict == e.verdict)
        } else {
            e == next
        })?;
    }
    let mut plan = Plan {
        moves: vec![],
        completed: 0,
    };
    let mut private_count = 2; // moves and seal
    let mut paths = HashSet::new();
    let mut occupied = HashSet::new();
    for (saving, slot, entries) in [(true, "old", old), (false, "new", new)] {
        let mut steps = vec![];
        for (i, (source, id, disabled)) in journal.selected.iter().enumerate() {
            let entry = find(&entries, *source, id)?;
            let name = package(entry, *disabled)?;
            let live = home.join(&name);
            directory(live.parent().unwrap())?;
            if entry.file.starts_with("mods/") {
                paths.insert(home.join(&entry.file));
                paths.insert(home.join(format!("{}.disabled", entry.file)));
            }
            steps.push((live, root.join(format!("{slot}-{i}")), Some(entry)));
        }
        steps.push((home.join(MANIFEST), root.join(slot), None));
        for (live, private, entry) in steps {
            let stored = exists(&private)?;
            if stored == saving {
                require(plan.completed == plan.moves.len())?;
                plan.completed += 1;
            }
            paths.insert(live.clone());
            if stored {
                private_count += 1;
            } else {
                require(occupied.insert(live.clone()))?;
            }
            if let Some(entry) = entry {
                let path = if stored { &private } else { &live };
                require(exists(path)?)?;
                updates::check_file(home, entry, path).map_err(io::Error::other)?;
            }
            plan.moves.push(if saving {
                (live, private)
            } else {
                (private, live)
            });
        }
    }
    for unused in paths.difference(&occupied) {
        require(!exists(unused)?)?;
    }
    require(fs::read_dir(root)?.collect::<io::Result<Vec<_>>>()?.len() == private_count)?;
    Ok(plan)
}

fn relocate(from: &Path, to: &Path) -> io::Result<()> {
    directory(from.parent().unwrap())?;
    directory(to.parent().unwrap())?;
    move_into_empty(from, to)?;
    sync_dir(to.parent().unwrap())?;
    sync_dir(from.parent().unwrap())
}

fn recover(home: &Path) -> io::Result<()> {
    let root = home.join(UPDATE);
    if !exists(&root)? {
        return Ok(());
    }
    let plan = inspect(home, &root)?;
    if plan.completed == plan.moves.len() && journal(home, &root)?.backup.is_some() {
        undo::resume(home)?;
    }
    for (from, to) in plan.moves[..plan.completed].iter().rev() {
        relocate(to, from)?;
    }
    finish(home, 0)
}

fn finish(home: &Path, expected: usize) -> io::Result<()> {
    let root = home.join(UPDATE);
    require(inspect(home, &root)?.completed == expected)?;
    if expected > 0 && journal(home, &root)?.backup.is_some() {
        return undo::commit(home, &root);
    }
    let retired = scratch(home)?;
    move_into_empty(&root, &retired)?;
    sync_dir(home)?;
    let _ = fs::remove_dir_all(retired);
    Ok(())
}

#[cfg(test)]
mod tests;
