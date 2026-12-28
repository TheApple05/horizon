//! One optional, instance-local backup. An offer identifies a specific publication,
//! including when the same versions have since been installed a second time.
use super::*;
use crate::browser::{horizon, Kind};
use crate::i18n::tr;

const LIMIT: &str = ".mod-browser-undo-mib";
pub(super) const RESTORING: &str = "undo-seal";
const UNDO: &str = ".mod-browser-undo";
const PRIOR: &str = ".mod-browser-undo-prior";
const MIB: u64 = 1 << 20;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UndoOffer {
    generation: String,
    count: usize,
}

impl UndoOffer {
    pub fn count(&self) -> usize {
        self.count
    }
}

pub(super) fn limit(home: &Path) -> io::Result<u64> {
    let path = home.join(LIMIT);
    if !exists(&path)? {
        return Ok(0);
    }
    let mib = serde_json::from_slice::<u64>(&read(&path)?)?;
    mib.checked_mul(MIB)
        .ok_or(io::ErrorKind::InvalidData.into())
}

pub fn undo_limit(home: &Path) -> Result<u64, String> {
    limit(home).map(|n| n / MIB).map_err(|e| e.to_string())
}

pub fn set_undo_limit(home: &Path, mib: u64) -> Result<(), String> {
    let _lock = lock_instance(home)?;
    let write = || -> io::Result<()> {
        require(mib.checked_mul(MIB).is_some())?;
        let path = home.join(LIMIT);
        if exists(&path)? {
            limit(home)?;
        }
        let temp = scratch(home)?;
        let mut file = File::create_new(&temp)?;
        write!(file, "{mib}")?;
        file.sync_all()?;
        drop(file);
        fs::rename(temp, path)?;
        sync_dir(home)
    };
    write().map_err(|e| format!("{LIMIT}: {e}"))
}

fn eligible(entry: &Entry) -> bool {
    !entry.dependency
        && match entry.kind {
            Kind::ResourcePack => {
                entry.file.starts_with("resourcepacks/") && entry.file.ends_with(".zip")
            }
            Kind::Mod => {
                entry.source == SourceId::Horizon
                    && entry.file == format!("horizon-mods/{}.hmod", entry.project)
            }
            _ => false,
        }
}

// Check a retired slot independently of the mutable live generation. Never recursively
// delete a directory merely because its name looks like one of ours.
fn stored(home: &Path, root: &Path, j: &Journal) -> io::Result<Vec<Entry>> {
    let bytes = read(&root.join("old"))?;
    require(j.backup.is_some() && digest(&bytes) == j.previous)?;
    let old = strict_entries(&bytes)?;
    require(fs::read_dir(root)?.collect::<io::Result<Vec<_>>>()?.len() == 3 + j.selected.len())?;
    for (i, (source, id, disabled)) in j.selected.iter().enumerate() {
        let e = find(&old, *source, id)?;
        let path = root.join(format!("old-{i}"));
        require(!disabled && eligible(e) && exists(&path)? && path.is_file())?;
        updates::check_file(home, e, &path).map_err(io::Error::other)?;
    }
    Ok(old)
}

fn retire_prior(home: &Path) -> io::Result<()> {
    let prior = home.join(PRIOR);
    if exists(&prior)? {
        stored(home, &prior, &journal(home, &prior)?)?;
        let retired = scratch(home)?;
        move_into_empty(&prior, &retired)?;
        sync_dir(home)?;
        fs::remove_dir_all(retired)?;
    }
    Ok(())
}

pub(super) fn preflight(
    tx: &Transaction<'_>,
    j: &Journal,
    manifest: &[u8],
    entries: &[Entry],
    size: usize,
    limit: u64,
) -> io::Result<()> {
    let home = tx.home;
    let old = strict_entries(manifest)?;
    let mut registry = vec![];
    let mut bytes = (size + 64 + manifest.len()) as u64; // journal, seal, original manifest
    for (i, (source, id, disabled)) in j.selected.iter().enumerate() {
        let e = find(&old, *source, id)?;
        let next = find(entries, *source, id)?;
        if *disabled || !eligible(e) || !eligible(next) || e.verdict != next.verdict {
            return Err(io::Error::other(format!(
                "{} · {}",
                e.title,
                tr("Independent data mods and resource packs only")
            )));
        }
        if *source == SourceId::Horizon {
            registry.push((e, home.join(&e.file)));
            registry.push((next, tx.root.join(format!("new-{i}"))));
        }
        let file = fs::metadata(home.join(&e.file))?;
        require(file.is_file())?;
        bytes = bytes
            .checked_add(file.len())
            .ok_or(io::ErrorKind::InvalidData)?;
    }
    if bytes > limit {
        return Err(io::Error::other(format!(
            "{} · {bytes} B > {} MiB",
            tr("Backups"),
            limit / MIB
        )));
    }
    horizon::check_restore(home, &registry).map_err(io::Error::other)?;
    retire_prior(home)?;
    let slot = home.join(UNDO);
    if exists(&slot)? {
        stored(home, &slot, &journal(home, &slot)?)?;
    }
    Ok(())
}

// UPDATE + PRIOR means the swap did not commit. UNDO + PRIOR without UPDATE
// means it did. The next operation can finish discarding the old backup.
pub(super) fn commit(home: &Path, root: &Path) -> io::Result<()> {
    let slot = home.join(UNDO);
    if exists(&slot)? {
        move_into_empty(&slot, &home.join(PRIOR))?;
        sync_dir(home)?;
    }
    move_into_empty(root, &slot)?;
    sync_dir(home)?;
    let _ = retire_prior(home);
    Ok(())
}

pub(super) fn resume(home: &Path) -> io::Result<()> {
    let prior = home.join(PRIOR);
    if exists(&prior)? {
        stored(home, &prior, &journal(home, &prior)?)?;
        move_into_empty(&prior, &home.join(UNDO))?;
        sync_dir(home)?;
    }
    Ok(())
}

pub fn undo_offer(home: &Path) -> Option<UndoOffer> {
    let root = home.join(UNDO);
    let j = journal(home, &root).ok()?;
    check_flags(home, &j.flags).ok()?;
    if needs_recovery(home) || digest(&read(&home.join(MANIFEST)).ok()?) != j.next {
        return None;
    }
    Some(UndoOffer {
        generation: j.backup?,
        count: j.selected.len(),
    })
}

pub fn undo_last(home: &Path, offer: &UndoOffer) -> Result<(), String> {
    let _lock = lock_instance(home)?;
    restore(home, offer)
}

/// A CLI retry may be the very operation which finishes the interrupted
/// restore. Never consume a second backup after recovering a publication.
pub fn undo_current(home: &Path) -> Result<(), String> {
    let _lock = acquire(home)?;
    if needs_recovery(home) {
        let restoring = exists(&home.join(UPDATE).join(RESTORING)).map_err(|e| e.to_string())?;
        recover(home).map_err(|e| e.to_string())?;
        return if restoring {
            Ok(())
        } else {
            Err(tr("Check again").into())
        };
    }
    let offer = undo_offer(home).ok_or_else(|| tr("No backup yet."))?;
    restore(home, &offer)
}

fn restore(home: &Path, offer: &UndoOffer) -> Result<(), String> {
    let restore = || -> io::Result<()> {
        require(undo_offer(home).as_ref() == Some(offer))?;
        let root = home.join(UNDO);
        let j = journal(home, &root)?;
        let plan = inspect(home, &root)?;
        require(plan.completed == plan.moves.len())?;
        let old = stored(home, &root, &j)?;
        let live = strict_entries(&read(&home.join(MANIFEST))?)?;
        let mut registry = vec![];
        for (i, (source, id, _)) in j.selected.iter().enumerate() {
            let entry = find(&old, *source, id)?;
            let next = find(&live, *source, id)?;
            require(eligible(next) && entry.verdict == next.verdict)?;
            // Earlier launchers could publish a renamed pack. Refuse to orphan a
            // current selection or silently activate a stale one on rollback.
            if entry.kind == Kind::ResourcePack && entry.file != next.file {
                let ids = pack_references(home)?;
                require(!ids.contains(&next.file) && !ids.contains(&entry.file))?;
            }
            if *source == SourceId::Horizon {
                registry.push((entry, root.join(format!("old-{i}"))));
            }
        }
        horizon::check_restore(home, &registry).map_err(io::Error::other)?;
        retire_prior(home)?;
        // Distinguish this from an interrupted publication without adding
        // any backup bytes. While still in UNDO the offer remains retryable.
        if !exists(&root.join(RESTORING))? {
            move_into_empty(&root.join("seal"), &root.join(RESTORING))?;
        }
        sync_dir(&root)?;
        // This one rename durably requests rollback. Ordinary recovery can resume
        // at every subsequent prefix, even if the registry is now offline.
        move_into_empty(&root, &home.join(UPDATE))?;
        sync_dir(home)?;
        recover(home)
    };
    restore().map_err(|e| format!("{} · {e}", tr("Undo last update")))
}
