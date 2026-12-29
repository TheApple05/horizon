use super::*;
use crate::browser::{download, FileRef, Query, GAME};
use sha2::Digest;
use std::collections::HashMap;
use std::sync::Mutex;

/// A source in memory: projects, their versions, and the bytes each file URL serves.
#[derive(Default)]
struct Fake {
    projects: HashMap<String, Project>,
    versions: Mutex<HashMap<String, Vec<Version>>>,
    bytes: Mutex<HashMap<String, Vec<u8>>>,
}

impl Source for Fake {
    fn id(&self) -> SourceId {
        SourceId::Modrinth
    }
    fn search(&self, _: &Query) -> Result<Vec<Project>, String> {
        Ok(self.projects.values().cloned().collect())
    }
    fn project(&self, id: &str) -> Result<Project, String> {
        self.projects
            .get(id)
            .cloned()
            .ok_or_else(|| "not a pack".into())
    }
    fn versions(&self, p: &Project) -> Result<Vec<Version>, String> {
        Ok(self
            .versions
            .lock()
            .unwrap()
            .get(&p.id)
            .cloned()
            .unwrap_or_default())
    }
    fn fetch(
        &self,
        file: &FileRef,
        folder: &Path,
        progress: &dyn Fn(f32),
    ) -> Result<PathBuf, String> {
        let body = self
            .bytes
            .lock()
            .unwrap()
            .get(&file.url)
            .cloned()
            .unwrap_or_default();
        download::save(file, &body[..], folder, progress)
    }
}

fn project(id: &str, kind: Kind) -> Project {
    Project {
        source: SourceId::Modrinth,
        id: id.into(),
        slug: format!("{id}-slug"),
        title: format!("Pack {id}"),
        summary: String::new(),
        author: String::new(),
        downloads: 0,
        page: format!("https://modrinth.com/resourcepack/{id}-slug"),
        icon: None,
        license: "MIT".into(),
        kind,
        game_versions: vec![GAME.into()],
        loaders: vec!["minecraft".into()],
    }
}

impl Fake {
    fn add(&mut self, p: Project) {
        self.projects.insert(p.id.clone(), p);
    }
    /// A new newest version of `id`, its file serving `body`; `tamper` serves other bytes.
    fn release(&self, id: &str, number: &str, needs: &[&str], body: &[u8], tamper: bool) {
        let url = format!("https://cdn.modrinth.com/data/{id}/versions/{number}/{id}-{number}.zip");
        let file = FileRef {
            url: url.clone(),
            name: format!("{id}-{number}.zip"),
            size: body.len() as u64,
            sha512: Some(
                sha2::Sha512::digest(body)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            ),
            sha256: None,
            sha1: None,
            primary: true,
        };
        let version = Version {
            id: format!("{id}@{number}"),
            number: number.into(),
            published: number.into(),
            game_versions: vec![GAME.into()],
            loaders: self.projects[id].loaders.clone(),
            files: vec![file],
            required: needs.iter().map(|s| s.to_string()).collect(),
            blocked: None,
        };
        let mut served = body.to_vec();
        if tamper {
            served[0] ^= 1;
        }
        self.bytes.lock().unwrap().insert(url, served);
        let mut versions = self.versions.lock().unwrap();
        versions.entry(id.into()).or_default().insert(0, version);
    }
}

fn home(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("horizon-installed-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

const NONE: &dyn Fn(&str, f32) = &|_, _| {};

#[test]
fn removing_either_native_extension_also_removes_preserved_content() {
    let home = home("native-remove");
    fs::create_dir_all(home.join("horizon-native-mods")).unwrap();
    fs::create_dir_all(home.join("horizon-mods")).unwrap();
    for extension in ["hmod", "hnmod"] {
        let file = format!("horizon-native-mods/terrain.{extension}");
        fs::write(home.join(&file), b"native sources").unwrap();
        fs::write(home.join("horizon-mods/terrain.hmod"), b"old content").unwrap();
        let entry = serde_json::from_value(serde_json::json!({
            "source": "horizon", "project": "terrain", "slug": "terrain", "title": "Terrain",
            "kind": "mod", "version": "1", "number": "1", "file": file,
            "checksum": "", "page": "",
        }))
        .unwrap();
        Installed {
            entries: vec![entry],
        }
        .save(&home)
        .unwrap();
        super::super::java::set_enabled(&home, "terrain", true).unwrap();
        remove(&home, "terrain").unwrap();
        assert!(!home.join(&file).exists());
        assert!(!home.join("horizon-mods/terrain.hmod").exists());
        assert!(!super::super::java::is_enabled(&home, "terrain"));
        assert!(Installed::load(&home).entries.is_empty());
    }
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn installs_with_dependencies_then_updates_and_removes() {
    let home = home("cycle");
    let mut fake = Fake::default();
    fake.add(project("base", Kind::ResourcePack));
    fake.add(project("addon", Kind::ResourcePack));
    fake.release("base", "1", &[], b"base pack", false);
    fake.release("addon", "1", &["base"], b"addon pack", false);
    let addon = fake.project("addon").unwrap();

    let done = install(&fake, &addon, false, &home, NONE).unwrap();
    let files: Vec<&str> = done.iter().map(|e| e.file.as_str()).collect();
    assert_eq!(
        files,
        ["resourcepacks/base-1.zip", "resourcepacks/addon-1.zip"]
    );
    assert!(done[0].dependency && !done[1].dependency);
    assert!(done[1].checksum.starts_with("SHA-512:"));
    assert_eq!(
        fs::read(home.join("resourcepacks/addon-1.zip")).unwrap(),
        b"addon pack"
    );
    assert_eq!(Installed::load(&home).entries.len(), 2);

    // Installing again with nothing new downloads nothing.
    fs::remove_file(home.join("resourcepacks/base-1.zip")).unwrap();
    install(&fake, &addon, false, &home, NONE).unwrap();
    assert!(!home.join("resourcepacks/base-1.zip").exists());

    // An update replaces the old file.
    fake.release("addon", "2", &["base"], b"addon pack v2", false);
    let entry = Installed::load(&home).lookup("addon").cloned().unwrap();
    assert_eq!(update_for(&fake, &entry).unwrap().unwrap().number, "2");
    install(&fake, &addon, false, &home, NONE).unwrap();
    assert!(!home.join("resourcepacks/addon-1.zip").exists());
    assert_eq!(
        fs::read(home.join("resourcepacks/addon-2.zip")).unwrap(),
        b"addon pack v2"
    );
    let entry = Installed::load(&home)
        .lookup("addon-slug")
        .cloned()
        .unwrap();
    assert_eq!(entry.number, "2");
    assert!(update_for(&fake, &entry).unwrap().is_none());

    let removed = remove(&home, "addon").unwrap();
    assert_eq!(removed.project, "addon");
    assert!(!home.join("resourcepacks/addon-2.zip").exists());
    assert!(remove(&home, "addon").is_err());
    assert_eq!(Installed::load(&home).entries.len(), 1);
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn nothing_is_installed_when_a_check_fails() {
    let home = home("refuse");
    let mut fake = Fake::default();
    fake.add(project("good", Kind::ResourcePack));
    fake.add(project("bad", Kind::ResourcePack));
    fake.add(project("needs-mod", Kind::ResourcePack));
    fake.release("good", "1", &[], b"good", false);
    fake.release("bad", "1", &[], b"tampered", true);
    fake.release("needs-mod", "1", &["sodium"], b"x", false);

    let e = install(&fake, &fake.project("bad").unwrap(), false, &home, NONE).unwrap_err();
    assert!(e.contains("checksum doesn't match"), "{e}");
    let e = install(
        &fake,
        &fake.project("needs-mod").unwrap(),
        false,
        &home,
        NONE,
    )
    .unwrap_err();
    assert!(e.contains("needs sodium"), "{e}");
    assert!(
        !home.join("resourcepacks").exists()
            || fs::read_dir(home.join("resourcepacks")).unwrap().count() == 0
    );
    assert!(Installed::load(&home).entries.is_empty());

    // The player's own file of the same name is never replaced.
    fs::create_dir_all(home.join("resourcepacks")).unwrap();
    fs::write(home.join("resourcepacks/good-1.zip"), b"mine").unwrap();
    let e = install(&fake, &fake.project("good").unwrap(), false, &home, NONE).unwrap_err();
    assert!(e.contains("wasn't installed by the browser"), "{e}");
    assert_eq!(
        fs::read(home.join("resourcepacks/good-1.zip")).unwrap(),
        b"mine"
    );
    assert!(remove(&home, "good").is_err());
    assert!(home.join("resourcepacks/good-1.zip").exists());

    let pack = project("pack", Kind::Modpack);
    assert!(plan(&fake, &pack, false)
        .unwrap_err()
        .contains("imported, not installed"));
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn modpacks_download_checked() {
    let home = home("kinds");
    let mut fake = Fake::default();
    fake.add(project("atm", Kind::Modpack));
    fake.release("atm", "1", &[], b"mrpack", false);
    let downloads = home.join("downloads");
    let path = fetch_modpack(&fake, &fake.project("atm").unwrap(), &downloads, &|_| {}).unwrap();
    assert_eq!(fs::read(path).unwrap(), b"mrpack");
    fake.release("atm", "2", &[], b"mrpack 2", true);
    assert!(fetch_modpack(&fake, &fake.project("atm").unwrap(), &downloads, &|_| {}).is_err());
    assert!(!downloads.join("atm-2.zip").exists());
    fs::remove_dir_all(&home).unwrap();
}

/// A NeoForge jar with `files` beside its `neoforge.mods.toml` for mod `id`.
fn mod_jar(id: &str, files: &[(&str, &str)]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let toml = format!(
        "modLoader = \"javafml\"\nlicense = \"MIT\"\n[[mods]]\nmodId = \"{id}\"\nversion = \"1.0\"\ndisplayName = \"{id}\"\n"
    );
    for (name, text) in [("META-INF/neoforge.mods.toml", toml.as_str())]
        .into_iter()
        .chain(files.iter().copied())
    {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn java_mods_are_ported_turned_on_refused_on_clashes_and_removed() {
    let home = home("java");
    let mut fake = Fake::default();
    for id in ["ruby", "lib", "gem"] {
        let mut p = project(id, Kind::Mod);
        p.loaders = vec!["neoforge".into()];
        fake.add(p);
    }
    let block = r#"{"variants": {"": {"model": "ruby:block/ruby_block"}}}"#;
    let recipe = r#"{"type": "minecraft:crafting_shapeless", "ingredients": ["minecraft:red_dye"], "result": {"id": "ruby:ruby_block"}}"#;
    let ruby = mod_jar(
        "ruby",
        &[
            ("assets/ruby/blockstates/ruby_block.json", block),
            ("data/ruby/recipe/ruby_block.json", recipe),
        ],
    );
    // A library: nothing to port.
    let lib = mod_jar("lib", &[]);
    // Another project with the same mod id.
    let gem = mod_jar("ruby", &[("assets/ruby/blockstates/gem.json", block)]);
    fake.release("ruby", "1", &["lib"], &ruby, false);
    fake.release("lib", "1", &[], &lib, false);
    fake.release("gem", "1", &[], &gem, false);

    let done = install(&fake, &fake.project("ruby").unwrap(), false, &home, NONE).unwrap();
    assert_eq!(done.len(), 1, "the library isn't installed");
    let entry = &done[0];
    assert_eq!(entry.file, "horizon-mods/ruby");
    assert_eq!(entry.verdict.as_deref(), Some("Works"));
    assert!(
        entry
            .skipped
            .iter()
            .any(|s| s.starts_with("needs Pack lib")),
        "{:?}",
        entry.skipped
    );
    assert!(entry.namespaces.contains(&"ruby".to_owned()));
    assert!(home.join("horizon-mods/ruby/horizon-mod.toml").is_file());
    assert_eq!(
        fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
        "mod.ruby:true\n"
    );
    // The jar isn't kept, its check is.
    assert!(!home
        .join("mod-browser/checks-1/.downloads/ruby-1.zip")
        .exists());

    let clash = install(&fake, &fake.project("gem").unwrap(), false, &home, NONE).unwrap_err();
    assert!(clash.contains("shares its id or namespace"), "{clash}");
    assert!(!home.join("horizon-mods/gem").exists());

    super::super::java::set_enabled(&home, "ruby", false).unwrap();
    fake.release("ruby", "2", &[], &ruby, false);
    install(&fake, &fake.project("ruby").unwrap(), false, &home, NONE).unwrap();
    assert_eq!(Installed::load(&home).lookup("ruby").unwrap().number, "2");
    assert!(!super::super::java::is_enabled(&home, "ruby"));

    let entries = Installed::load(&home).entries;
    fake.release("ruby", "3", &[], &ruby, false);
    let sources: Vec<Box<dyn Source>> = vec![Box::new(fake)];
    let offers = updates::check_with(&sources, &entries, None).unwrap();
    let edit = home.join("horizon-mods/ruby/player-edit.txt");
    fs::write(&edit, b"keep me").unwrap();
    assert!(updates::apply_with(&sources, &home, &entries, None, &offers, NONE).is_err());
    assert_eq!(fs::read(&edit).unwrap(), b"keep me");
    fs::remove_file(edit).unwrap();
    updates::apply_with(&sources, &home, &entries, None, &offers, NONE).unwrap();
    assert!(!super::super::java::is_enabled(&home, "ruby"));
    assert_eq!(Installed::load(&home).lookup("ruby").unwrap().number, "3");

    let removed = remove(&home, "ruby").unwrap();
    assert_eq!(removed.kind, Kind::Mod);
    assert!(!home.join("horizon-mods/ruby").exists());
    assert_eq!(
        fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
        ""
    );
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn shader_packs_older_launchers_installed_are_left_alone() {
    let home = home("old-shader-pack");
    fs::create_dir_all(home.join("shaderpacks")).unwrap();
    fs::write(home.join("shaderpacks/old-pack.zip"), b"shaders").unwrap();
    let entry = |kind: &str, file: &str| {
        serde_json::json!({
            "source": "modrinth", "project": file, "slug": file, "title": file, "kind": kind,
            "version": "1", "number": "1", "file": file, "checksum": "SHA-512:00", "page": ""
        })
    };
    let manifest = serde_json::json!({ "entries": [
        entry("shader-pack", "shaderpacks/old-pack.zip"),
        entry("resource-pack", "resourcepacks/faithful-1.zip"),
    ]});
    fs::write(home.join("mod-browser.json"), manifest.to_string()).unwrap();
    let installed = Installed::load(&home);
    assert_eq!(installed.entries.len(), 1);
    assert_eq!(installed.entries[0].kind, Kind::ResourcePack);
    installed.save(&home).unwrap();
    assert!(home.join("shaderpacks/old-pack.zip").is_file());
    fs::remove_dir_all(&home).unwrap();
}

/// A data pack zip with these files.
fn datapack_zip(files: &[&str]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("pack.mcmeta", options).unwrap();
    zip.write_all(br#"{"pack":{"pack_format":94,"description":"Test"}}"#)
        .unwrap();
    for name in files {
        zip.start_file(*name, options).unwrap();
        zip.write_all(b"{}").unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn data_packs_go_into_a_world_when_something_in_them_runs() {
    let world = home("datapack").join("saves/New World");
    fs::create_dir_all(&world).unwrap();
    let mut fake = Fake::default();
    let mut tools = project("tools", Kind::DataPack);
    tools.loaders = vec!["datapack".into()];
    fake.add(tools);
    let mut terrain = project("terrain", Kind::Mod);
    terrain.loaders = vec!["datapack".into(), "fabric".into()];
    fake.add(terrain);
    let mut jar = project("jar", Kind::Mod);
    jar.loaders = vec!["fabric".into()];
    fake.add(jar);
    let runs = datapack_zip(&[
        "data/t/function/a.mcfunction",
        "data/t/function/b.mcfunction",
        "data/minecraft/tags/function/load.json",
        "data/t/recipe/r.json",
    ]);
    fake.release("tools", "2.0", &[], &runs, false);
    fake.release(
        "terrain",
        "1.0",
        &[],
        &datapack_zip(&["data/t/worldgen/biome/b.json"]),
        false,
    );
    let tools = fake.project("tools").unwrap();
    let off = &|_: f32| {};

    let done = install_datapack(&fake, &tools, false, &world, off).unwrap();
    assert_eq!(done.pack.file, "tools-2.0.zip");
    assert!(done.pack.enabled);
    assert_eq!(done.number, "2.0");
    assert_eq!(
        done.coverage.summary(),
        "Runs its 2 functions, 1 function tag. Not read yet: 1 recipe."
    );
    assert!(world.join("datapacks/tools-2.0.zip").is_file());
    // Nothing of it in the browser's own list.
    assert!(Installed::load(world.parent().unwrap().parent().unwrap())
        .entries
        .is_empty());
    let again = install_datapack(&fake, &tools, false, &world, off).unwrap();
    assert_eq!(again.pack.file, "tools-2.0 (2).zip");

    let terrain = fake.project("terrain").unwrap();
    let refused = install_datapack(&fake, &terrain, false, &world, off)
        .err()
        .unwrap();
    assert_eq!(
        refused,
        "Pack terrain would change nothing in Horizon yet: it has no functions, predicates or \
         item modifiers, and Horizon doesn't read its 1 worldgen yet."
    );
    let jar = fake.project("jar").unwrap();
    assert!(install_datapack(&fake, &jar, false, &world, off).is_err());

    let mut bad = project("bad", Kind::DataPack);
    bad.loaders = vec!["datapack".into()];
    fake.add(bad);
    fake.release("bad", "1", &[], &runs, true);
    let bad = fake.project("bad").unwrap();
    assert!(install_datapack(&fake, &bad, false, &world, off).is_err());
    let names: Vec<String> = fs::read_dir(world.join("datapacks"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    fs::remove_dir_all(world.parent().unwrap().parent().unwrap()).unwrap();
}

#[test]
fn update_all_isolates_failed_downloads_and_catalog_drift() {
    let home = home("staged");
    let mut fake = Fake::default();
    fake.add(project("base", Kind::ResourcePack));
    fake.add(project("addon", Kind::ResourcePack));
    fake.release("base", "1", &[], b"base 1", false);
    fake.release("addon", "1", &["base"], b"addon 1", false);
    install(&fake, &fake.project("addon").unwrap(), false, &home, NONE).unwrap();
    let entries = Installed::load(&home).entries;
    let original = fs::read(home.join(MANIFEST)).unwrap();
    fs::write(home.join("horizon-mods.txt"), b"mod.demo:false\n").unwrap();
    fake.release("base", "2", &[], b"base 2", false);
    fake.release("addon", "2", &["base"], b"addon 2", true);
    let bad: Vec<Box<dyn Source>> = vec![Box::new(fake)];
    let selected = updates::check_with(&bad, &entries, None).unwrap();
    let apply = |sources: &[Box<dyn Source>], selected: &updates::Updates| {
        updates::apply_with(sources, &home, &entries, None, selected, NONE)
    };
    let unchanged = || {
        assert_eq!(fs::read(home.join(MANIFEST)).unwrap(), original);
        for name in ["base", "addon"] {
            let dir = home.join("resourcepacks");
            assert_eq!(
                fs::read_to_string(dir.join(format!("{name}-1.zip"))).unwrap(),
                format!("{name} 1")
            );
            assert!(!dir.join(format!("{name}-2.zip")).exists());
        }
        assert_eq!(
            fs::read(home.join("horizon-mods.txt")).unwrap(),
            b"mod.demo:false\n"
        );
    };
    assert!(updates::check_with(&[], &entries, None).is_err());
    assert!(apply(&bad, &selected).unwrap_err().contains("checksum"));
    unchanged();

    // Even two levels down, an unlisted project cannot quietly join the instance.
    let mut expanded = Fake::default();
    for id in ["base", "addon", "unlisted"] {
        expanded.add(project(id, Kind::ResourcePack));
    }
    expanded.release("unlisted", "1", &[], b"extra", false);
    expanded.release("base", "2", &["unlisted"], b"base 2", false);
    expanded.release("addon", "2", &["base"], b"addon 2", false);
    let extra: Vec<Box<dyn Source>> = vec![Box::new(expanded)];
    let offers = updates::check_with(&extra, &entries, None).unwrap();
    assert!(apply(&extra, &offers).is_err());
    assert!(!home.join("resourcepacks/unlisted-1.zip").exists());
    unchanged();

    let mut fixed = Fake::default();
    fixed.add(project("base", Kind::ResourcePack));
    fixed.add(project("addon", Kind::ResourcePack));
    fixed.release("base", "2", &[], b"base 2", false);
    // Same project, version id and number. Different bytes after the offer.
    fixed.release("addon", "2", &["base"], b"new addon 2", false);
    let good: Vec<Box<dyn Source>> = vec![Box::new(fixed)];
    assert!(apply(&good, &selected).is_err());
    unchanged();

    let checked = updates::check_with(&good, &entries, None).unwrap();
    let mut ambiguous = entries.clone();
    ambiguous[1].file = ambiguous[0].file.clone();
    Installed {
        entries: ambiguous.clone(),
    }
    .save(&home)
    .unwrap();
    let one = checked
        .iter()
        .filter(|((_, project), _)| project == "base")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    assert!(updates::apply_with(&good, &home, &ambiguous, None, &one, NONE).is_err());
    fs::write(home.join(MANIFEST), &original).unwrap();
    unchanged();

    // A local editor races a download after the plan was frozen. Never overwrite it.
    let local_edit = home.join("resourcepacks/base-1.zip");
    let edit = |_: &str, _: f32| fs::write(&local_edit, b"my edit").unwrap();
    assert!(updates::apply_with(&good, &home, &entries, None, &checked, &edit).is_err());
    assert_eq!(fs::read(&local_edit).unwrap(), b"my edit");
    assert_eq!(fs::read(home.join(MANIFEST)).unwrap(), original);
    fs::write(local_edit, b"base 1").unwrap();
    unchanged();

    let mut only_addon = checked.clone();
    only_addon.remove(&(SourceId::Modrinth, "base".into()));
    assert!(apply(&good, &only_addon).is_err(), "base was not selected");
    unchanged();
    // The staged home cannot see an unmanaged collision. Publication must still refuse it.
    let local = home.join("resourcepacks/addon-2.zip");
    fs::write(&local, b"local override").unwrap();
    assert!(apply(&good, &checked).is_err());
    assert_eq!(fs::read(&local).unwrap(), b"local override");
    fs::remove_file(local).unwrap();
    unchanged();

    assert_eq!(apply(&good, &checked).unwrap().len(), 2);
    assert_eq!(
        fs::read(home.join("resourcepacks/addon-2.zip")).unwrap(),
        b"new addon 2"
    );
    assert_eq!(
        fs::read(home.join("resourcepacks/base-2.zip")).unwrap(),
        b"base 2"
    );
    assert_eq!(
        fs::read(home.join("horizon-mods.txt")).unwrap(),
        b"mod.demo:false\n"
    );
    assert!(Installed::load(&home)
        .entries
        .iter()
        .all(|e| e.number == "2"));
    assert!(Installed::load(&home).lookup("base").unwrap().dependency);
    assert!(apply(&good, &checked).is_err(), "the old manifest is stale");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn update_batches_keep_every_offered_file_at_one_ten_and_a_hundred_projects() {
    let mut writes = Vec::new();
    for count in [1, 10, 100] {
        let home = home(&format!("batch-{count}"));
        let mut fake = Fake::default();
        for i in 0..count {
            let id = format!("p{i}");
            fake.add(project(&id, Kind::ResourcePack));
            fake.release(&id, "1", &[], b"old", false);
            install(&fake, &fake.project(&id).unwrap(), false, &home, NONE).unwrap();
            fake.release(&id, "2", &[], id.as_bytes(), false);
        }
        let entries = Installed::load(&home).entries;
        let sources: Vec<Box<dyn Source>> = vec![Box::new(fake)];
        let selected = updates::check_with(&sources, &entries, None).unwrap();
        assert_eq!(selected.len(), count);
        MANIFEST_WRITES.set((0, 0));
        let start = std::time::Instant::now();
        updates::apply_with(&sources, &home, &entries, None, &selected, NONE).unwrap();
        let elapsed = start.elapsed();
        let (n, bytes) = MANIFEST_WRITES.get();
        eprintln!("manifest-count,{count},{n},{bytes},{}", elapsed.as_nanos());
        writes.push(n);
        assert!(
            updates::check_with(&sources, &Installed::load(&home).entries, None)
                .unwrap()
                .is_empty()
        );
        for i in 0..count {
            assert_eq!(
                fs::read_to_string(home.join(format!("resourcepacks/p{i}-2.zip"))).unwrap(),
                format!("p{i}")
            );
            assert!(!home.join(format!("resourcepacks/p{i}-1.zip")).exists());
        }
        fs::remove_dir_all(home).unwrap();
    }
    assert_eq!(writes, [1, 1, 1], "one final staged manifest per update");
}

#[test]
fn staged_port_and_resource_pack_updates_preserve_world_and_settings() {
    use horizon_core::position::ChunkPos;
    use horizon_world::compression::Compression;
    use horizon_world::nbt::{self, Limits, NamedTag, Tag};
    use horizon_world::region::{ChunkRecord, RegionFile};

    let home = home("world-continuity");
    let world = home.join("saves/Fixture");
    fs::create_dir_all(world.join("region")).unwrap();
    fs::create_dir_all(world.join("data/horizon_far_terrain")).unwrap();
    let level = NamedTag {
        name: "".into(),
        tag: Tag::compound([(
            "Data",
            Tag::compound([("LevelName", Tag::String("Test world".into()))]),
        )]),
    };
    let level_bytes = nbt::write_named(&level, Limits::default()).unwrap();
    fs::write(
        world.join("level.dat"),
        Compression::Gzip.encode(&level_bytes).unwrap(),
    )
    .unwrap();
    let pos = ChunkPos::new(-1, 0);
    let chunk = NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("xPos", Tag::Int(-1)),
            ("zPos", Tag::Int(0)),
            ("fixture", Tag::String("ruby:ruby_block".into())),
        ]),
    };
    let path = world.join("region/r.-1.0.mca");
    let record = ChunkRecord::from_nbt(&chunk, Compression::Zlib, 1234, Limits::default()).unwrap();
    RegionFile::open_writable(&path, true)
        .unwrap()
        .write(pos, &record)
        .unwrap();
    // Opaque cache bytes exercise ownership only. Terrain validity needs a game launch.
    fs::write(
        world.join("data/horizon_far_terrain/r.-1.0.hlod"),
        b"cached fixture",
    )
    .unwrap();
    fs::write(home.join("options.txt"), b"renderDistance:17\n").unwrap();

    let catalog = |version: &str, corrupt: bool| {
        let mut fake = Fake::default();
        let mut ruby = project("ruby", Kind::Mod);
        ruby.loaders = vec!["neoforge".into()];
        fake.add(ruby);
        fake.add(project("paint", Kind::ResourcePack));
        let block = format!(r#"{{"variants": {{"": {{"model": "ruby:block/ruby_{version}"}}}}}}"#);
        let port = mod_jar(
            "ruby",
            &[("assets/ruby/blockstates/ruby_block.json", &block)],
        );
        let pack = datapack_zip(&[&format!("assets/paint/models/block/paint_{version}.json")]);
        fake.release("ruby", version, &[], &port, false);
        fake.release("paint", version, &[], &pack, corrupt);
        fake
    };
    let initial = catalog("1", false);
    for name in ["ruby", "paint"] {
        install(
            &initial,
            &initial.project(name).unwrap(),
            false,
            &home,
            NONE,
        )
        .unwrap();
    }
    fs::write(
        home.join("horizon-mods.txt"),
        b"mod.unrelated:true\nmod.ruby:false\n",
    )
    .unwrap();
    let entries = Installed::load(&home).entries;
    let before = fs::read(home.join(MANIFEST)).unwrap();
    let protected = [
        world.join("level.dat"),
        path.clone(),
        world.join("data/horizon_far_terrain/r.-1.0.hlod"),
        home.join("options.txt"),
        home.join("horizon-mods.txt"),
    ]
    .map(|path| {
        let bytes = fs::read(&path).unwrap();
        (path, bytes)
    });
    let intact = || {
        for (file, bytes) in &protected {
            assert_eq!(&fs::read(file).unwrap(), bytes, "{}", file.display());
        }
        assert_eq!(
            crate::worlds::find(&home, "Fixture").unwrap().name,
            "Test world"
        );
        let loaded = RegionFile::open(&path).unwrap().read(pos).unwrap().unwrap();
        assert_eq!(loaded.nbt(Limits::default()).unwrap(), chunk);
        assert!(!crate::browser::java::is_enabled(&home, "ruby"));
        assert!(crate::browser::java::is_enabled(&home, "unrelated"));
    };
    intact();
    let apply = |corrupt| {
        let sources: Vec<Box<dyn Source>> = vec![Box::new(catalog("2", corrupt))];
        let offers = updates::check_with(&sources, &entries, None).unwrap();
        assert_eq!(offers.len(), 2);
        updates::apply_with(&sources, &home, &entries, None, &offers, NONE)
    };
    assert!(apply(true).unwrap_err().contains("checksum"));
    assert_eq!(fs::read(home.join(MANIFEST)).unwrap(), before);
    assert!(home.join("resourcepacks/paint-1.zip").is_file());
    intact();
    assert_eq!(apply(false).unwrap().len(), 2);
    let now = Installed::load(&home);
    assert!(now.entries.iter().all(|e| e.number == "2"));
    assert_ne!(
        now.lookup("ruby").unwrap().port_sha256,
        entries[0].port_sha256
    );
    assert!(home.join("resourcepacks/paint-2.zip").is_file());
    assert!(!home.join("resourcepacks/paint-1.zip").exists());
    intact();
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn pack_identity_survives_update_and_later_selection_before_undo() {
    for (case, opt_in, selected) in [
        ("active", false, "p-1.zip"),
        ("stale", false, "p-2.zip"),
        ("later", true, "unrelated.zip"),
        ("selected", true, "p-1.zip"),
    ] {
        let home = home(&format!("pack-id-{case}"));
        let mut fake = Fake::default();
        fake.add(project("p", Kind::ResourcePack));
        fake.release("p", "1", &[], b"old", false);
        install(&fake, &fake.project("p").unwrap(), false, &home, NONE).unwrap();
        fake.release("p", "2", &[], b"next", false);
        let options = home.join("options.txt");
        let before =
            format!("resourcePacks:[\"vanilla\",\"file/{selected}\"]\r\nrenderDistance:14\r\n");
        fs::write(&options, &before).unwrap();
        if opt_in {
            set_undo_limit(&home, 1).unwrap();
        }
        let entries = Installed::load(&home).entries;
        let sources: Vec<Box<dyn Source>> = vec![Box::new(fake)];
        let selected = updates::check_with(&sources, &entries, None).unwrap();
        let apply = || updates::apply_with(&sources, &home, &entries, None, &selected, NONE);
        let stable = "resourcepacks/p-1.zip";
        let updated = apply().unwrap();
        assert_eq!(updated[0].file, stable, "{case}");
        assert_eq!(Installed::load(&home).entries, updated);
        assert_eq!(fs::read(home.join(stable)).unwrap(), b"next");
        assert!(!home.join("resourcepacks/p-2.zip").exists());
        assert_eq!(fs::read_to_string(&options).unwrap(), before);
        if opt_in {
            let edited = b"resourcePacks:[\"file/p-1.zip\"]\nrenderDistance:22\n";
            fs::write(&options, edited).unwrap();
            undo_current(&home).unwrap();
            assert_eq!(fs::read(home.join(stable)).unwrap(), b"old");
            assert_eq!(fs::read(&options).unwrap(), edited);
            assert_eq!(Installed::load(&home).entries, entries);
        }
        fs::remove_dir_all(home).unwrap();
    }
}
