//! Shared update path for the launcher and CLI. Keep the exact version that was offered,
//! validate the finished installation in a disposable home, then publish the changed files.
//! No downloads or package parsing take place in the live instance.
use super::transaction::Transaction;
use super::{Entry, Installed, MANIFEST};
use crate::browser::{self, horizon, java, java_instance, Source, SourceId, Version};
use crate::native_status::is_native_file;
use std::{collections::HashMap, fs, path::Path};

pub type Updates = HashMap<(SourceId, String), Version>;

fn source<'a>(sources: &'a [Box<dyn Source>], e: &Entry) -> Result<&'a dyn Source, String> {
    sources
        .iter()
        .find(|s| s.id() == e.source)
        .map(|s| &**s)
        .ok_or_else(|| format!("{}: {} isn't available here.", e.title, e.source.label()))
}

pub fn check(entries: &[Entry], java: Option<&java_instance::Target>) -> Result<Updates, String> {
    check_with(&browser::sources(), entries, java)
}

pub(in crate::browser) fn check_with(
    sources: &[Box<dyn Source>],
    entries: &[Entry],
    java: Option<&java_instance::Target>,
) -> Result<Updates, String> {
    if entries.iter().any(|e| e.source == SourceId::Horizon) {
        horizon::update_index()?;
    }
    let mut found = Updates::new();
    for e in entries {
        let src = source(sources, e)?;
        let offered = match java {
            Some(target) => java_instance::update_for(src, target, e),
            None => super::update_for(src, e),
        }
        .map_err(|error| format!("{}: {error}", e.title))?;
        if let Some(v) = offered {
            found.insert((e.source, e.project.clone()), v);
        }
    }
    Ok(found)
}

pub fn apply(
    home: &Path,
    entries: &[Entry],
    java: Option<&java_instance::Target>,
    selected: &Updates,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<Entry>, String> {
    apply_with(&browser::sources(), home, entries, java, selected, progress)
}

fn managed(path: &str) -> Result<(), String> {
    let valid = path.split_once('/').is_some_and(|(dir, name)| {
        matches!(
            dir,
            "mods" | "resourcepacks" | "shaderpacks" | "horizon-mods" | "horizon-native-mods"
        ) && browser::safe_name(name).is_some()
    });
    if valid {
        Ok(())
    } else {
        Err(path.to_owned())
    }
}

pub(in crate::browser) fn validate_owners(entries: &[Entry]) -> Result<(), String> {
    use std::collections::HashSet;
    let mut ids = HashSet::new();
    let mut paths = HashSet::new();
    for e in entries {
        managed(&e.file)?;
        let path = e.file.to_lowercase();
        if !ids.insert((e.source, &e.project))
            || !paths.insert(path.clone())
            || (path.starts_with("mods/") && !paths.insert(format!("{path}.disabled")))
        {
            return Err(e.file.clone());
        }
    }
    Ok(())
}

pub(in crate::browser) fn check_file(
    home: &Path,
    entry: &Entry,
    path: &Path,
) -> Result<(), String> {
    let matches = if entry.source != SourceId::Horizon && entry.file.starts_with("horizon-mods/") {
        java::port_hash(path)? == java::original_port_hash(home, entry)?
    } else {
        browser::download::matches_installed(path, &entry.checksum)?
    };
    if !matches {
        return Err(format!("{} ≠ {}", entry.file, entry.checksum));
    }
    Ok(())
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        result => result
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
    }
}

fn package(home: &Path, e: &Entry) -> String {
    if e.file.starts_with("mods/") && !java_instance::is_on(home, e) {
        format!("{}.disabled", e.file)
    } else {
        e.file.clone()
    }
}

pub(in crate::browser) fn apply_with(
    sources: &[Box<dyn Source>],
    home: &Path,
    entries: &[Entry],
    java: Option<&java_instance::Target>,
    selected: &Updates,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<Entry>, String> {
    let lookup = |e: &Entry| source(sources, e);
    apply_from(lookup, home, entries, java, selected, progress)
}

pub(in crate::browser) fn apply_from<'a>(
    lookup: impl Fn(&Entry) -> Result<&'a dyn Source, String>,
    home: &Path,
    entries: &[Entry],
    java: Option<&java_instance::Target>,
    selected: &Updates,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<Entry>, String> {
    if selected.is_empty() {
        return Ok(vec![]);
    }
    let tx = Transaction::begin(home)?;
    let stage = &tx.stage;
    let manifest = read_optional(&home.join(MANIFEST))?.ok_or(MANIFEST)?;
    let was: Installed = serde_json::from_slice(&manifest).map_err(|e| e.to_string())?;
    let decoded: serde_json::Value =
        serde_json::from_slice(&manifest).map_err(|e| e.to_string())?;
    // Installed::load tolerates unreadable entries for browsing. Never drop one on write.
    if decoded["entries"].as_array().map(Vec::len) != Some(entries.len()) || was.entries != entries
    {
        return Err(MANIFEST.into());
    }
    validate_owners(entries)?;
    was.save(stage)?;
    let flags = read_optional(&home.join(java::MODS_LIST))?;
    if let Some(bytes) = &flags {
        fs::write(stage.join(java::MODS_LIST), bytes).map_err(|e| e.to_string())?;
    }
    // A disabled Java instance jar is represented by its suffix. The installer only
    // needs to see the marker. No previous binaries, saves or settings are copied.
    for e in entries {
        let path = package(home, e);
        if path != e.file {
            fs::create_dir_all(stage.join("mods")).map_err(|e| e.to_string())?;
            fs::File::create_new(stage.join(path)).map_err(|e| e.to_string())?;
        }
    }
    let mut done = vec![];
    let pinned = horizon::pack::pinned(home);
    for e in entries {
        let Some(v) = selected.get(&(e.source, e.project.clone())) else {
            continue;
        };
        let src = lookup(e)?;
        if e.source == SourceId::Horizon {
            if pinned.iter().any(|id| id == &e.project) {
                return Err(format!("{} · {}", e.title, crate::i18n::tr("Modpacks")));
            }
            horizon::update_index()?;
        }
        let p = src.project(&e.project)?;
        if (p.source, &p.id, p.kind) != (e.source, &e.project, e.kind) {
            return Err(format!("{}: {}", e.title, p.page));
        }
        let versions = src.versions(&p)?;
        let current = match java {
            Some(target) => target.pick(e.kind, &versions),
            None => browser::pick(e.kind, &versions, true),
        };
        if current != Some(v) {
            return Err(format!(
                "{} {} · {}",
                e.title,
                v.number,
                crate::i18n::tr("Check again")
            ));
        }
        let step = |s: &str, f: f32| progress(s, (done.len() as f32 + f) / selected.len() as f32);
        // The installer's latest choice can change during a download. Pin the actual
        // returned records below, including when a later project updated a dependency.
        match java {
            Some(target) => java_instance::stage_install(src, target, &p, stage, &step),
            None => super::stage_install(src, &p, true, stage, &step),
        }
        .map_err(|err| format!("{} {}: {err}", e.title, v.number))?;
        done.push(e);
    }
    if done.len() != selected.len() {
        return Err(MANIFEST.into());
    }
    let mut now = Installed::load(stage);
    validate_owners(&now.entries)?;
    // Installers also traverse dependencies. Reject any addition, removal or change
    // outside the approved set, even if the new dependency verified successfully.
    let mut pack_ids = None;
    for next in &mut now.entries {
        let prior = was
            .find(next.source, &next.project)
            .ok_or_else(|| next.title.clone())?;
        next.dependency = prior.dependency;
        if !selected.contains_key(&(next.source, next.project.clone())) && next != prior {
            return Err(format!(
                "{} {} → {}",
                prior.title, prior.number, next.number
            ));
        }
        // A pack's filename is its identity in options.txt. Keep that identity
        // when either name is referenced, or when the player could enable the
        // new version before undoing it. Rename only within the private stage.
        if prior.kind == browser::Kind::ResourcePack && next.file != prior.file {
            if pack_ids.is_none() {
                pack_ids =
                    Some(super::transaction::pack_references(home).map_err(|e| e.to_string())?);
            }
            let ids = pack_ids.as_ref().unwrap();
            if ids.contains(&prior.file) || ids.contains(&next.file) || super::undo_limit(home)? > 0
            {
                let zip = |path: &str| {
                    path.starts_with("resourcepacks/")
                        && path.to_ascii_lowercase().ends_with(".zip")
                };
                if !zip(&prior.file)
                    || !zip(&next.file)
                    || super::exists(&home.join(&next.file)).map_err(|e| e.to_string())?
                {
                    return Err(next.file.clone());
                }
                super::move_into_empty(&stage.join(&next.file), &stage.join(&prior.file))
                    .map_err(|e| e.to_string())?;
                next.file.clone_from(&prior.file);
            }
        }
    }
    validate_owners(&now.entries)?;
    if now.entries.len() != entries.len()
        || entries
            .iter()
            .any(|e| now.find(e.source, &e.project).is_none())
    {
        return Err(MANIFEST.into());
    }
    let mut changes = vec![];
    let mut result = vec![];
    for e in done {
        let v = &selected[&(e.source, e.project.clone())];
        let next = now.find(e.source, &e.project).ok_or(MANIFEST)?;
        let (algo, hash) = v
            .file()
            .and_then(|f| f.checksum())
            .ok_or_else(|| e.title.clone())?;
        if is_native_file(&next.file) != is_native_file(&e.file) {
            return Err(format!(
                "{} · {}",
                e.title,
                crate::i18n::tr(crate::native_status::NOTICE)
            ));
        }
        if e.verdict.as_deref() == Some("Verified") && next.verdict != e.verdict {
            return Err(format!("{} · {}", e.title, crate::i18n::tr("Unsigned")));
        }
        if next.version != v.id
            || next.number != v.number
            || next.checksum != format!("{algo}:{hash}")
        {
            return Err(format!(
                "{}: {} ({hash}) ≠ {} ({})",
                e.title, v.number, next.number, next.checksum
            ));
        }
        if horizon::mod_id(e) != horizon::mod_id(next)
            || java_instance::is_on(home, e) != java_instance::is_on(stage, next)
        {
            return Err(e.title.clone());
        }
        let previous = package(home, e);
        changes.push((e.source, e.project.clone(), previous != e.file));
        result.push(next.clone());
    }
    now.save(stage)?;
    if read_optional(&home.join(MANIFEST))?.as_ref() != Some(&manifest)
        || read_optional(&home.join(java::MODS_LIST))? != flags
    {
        return Err(MANIFEST.into());
    }
    if read_optional(&stage.join(java::MODS_LIST))? != flags {
        return Err(java::MODS_LIST.into());
    }
    if let Some(ids) = pack_ids {
        if super::transaction::pack_references(home).map_err(|e| e.to_string())? != ids {
            return Err("options.txt".into());
        }
    }
    tx.publish(changes, &manifest, flags.as_deref())?;
    Ok(result)
}
