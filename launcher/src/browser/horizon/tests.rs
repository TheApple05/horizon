//! The registry source against the sample index of `horizon_mods::index`
//! (`crates/horizon-mods/tests/index/`), its files served from disk.
use super::*;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/horizon-mods/tests/index")
}

/// The sample index with its files on disk, as a local test registry lists them.
fn sample() -> Index {
    let text = fs::read_to_string(fixtures().join("index-v1.json")).unwrap();
    let mut index = Index::parse(&text).unwrap();
    for p in &mut index.projects {
        for v in &mut p.versions {
            let path = fixtures().join(&v.file.name);
            v.file.url = format!("file://{}", path.canonicalize().unwrap_or(path).display());
        }
    }
    index
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "horizon-launcher-registry-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn hud(index: &Index) -> Project {
    project_of(index.project("coords_hud").unwrap()).unwrap()
}

/// Installs the sample's WebAssembly mod as a modpack does: the browser won't, it needs a native
/// port.
fn put(index: &Index, local: bool, home: &Path) -> Result<Vec<installed::Entry>, String> {
    let p = index.project("coords_hud").unwrap();
    install_version(index, local, p, &p.versions[0], home, &|_, _| {}, None).map(|e| vec![e])
}

#[test]
fn native_registry_entries_are_mods_that_say_they_run_native_code() {
    assert_eq!(kind_of(&index::Kind::NativeMod), Some(Kind::Mod));
    let mut index = sample();
    index.projects[0].kind = index::Kind::NativeMod;
    index.projects[0].versions[0].file.name = "coords_hud-0.1.0.hnmod".into();
    let found = search(&index, &Query::new("", Kind::Mod));
    assert!(found.iter().any(|p| p.id == index.projects[0].id));
    let entry = |file: &str| {
        serde_json::from_value::<installed::Entry>(serde_json::json!({
            "source": "horizon", "project": "p", "slug": "p", "title": "P", "kind": "mod",
            "version": "1", "number": "1", "file": file, "checksum": "", "page": ""
        }))
        .unwrap()
    };
    assert_eq!(
        mod_id(&entry("horizon-native-mods/veinminer.hnmod")),
        Some("veinminer")
    );
    assert_eq!(mod_id(&entry("horizon-mods/zoom.hmod")), Some("zoom"));
    assert_eq!(
        mod_id(&entry("horizon-native-mods/veinminer.hmod")),
        Some("veinminer")
    );
}

#[test]
fn only_horizons_own_projects_go_without_the_not_endorsed_line() {
    let mut p = sample().projects[0].clone();
    p.authors = vec!["Horizon".into()];
    p.source = "https://github.com/horizon-rust/horizon-mod-zoom".into();
    assert!(official(&p));
    p.source = "https://github.com/someone/horizon-mod-zoom".into();
    assert!(!official(&p), "the name alone doesn't make it official");
    p.authors = vec!["levzzz5154".into()];
    assert!(!official(&p));
}

#[test]
fn searches_by_kind_and_words() {
    let index = sample();
    let found = |text: &str, kind| -> Vec<String> {
        search(&index, &Query::new(text, kind))
            .into_iter()
            .map(|p| p.id)
            .collect()
    };
    // The sample's only mod is a WebAssembly one: it stays in the index, not in the browser.
    assert!(found("", Kind::Mod).is_empty());
    assert!(found("coordinates HUD", Kind::Mod).is_empty());
    assert!(found("zoom", Kind::Mod).is_empty());
    // Modpacks under Modpacks; a kind this launcher can't install yet (a world) never.
    assert_eq!(found("", Kind::Modpack), ["cozy"]);
    assert!(found("skyblock", Kind::ResourcePack).is_empty());
    assert_eq!(found("", Kind::Shader), ["glow"]);
    // The index's download counts, most downloaded first (of native mods: the browser lists them).
    let mut counted = index.clone();
    counted.projects[0].kind = index::Kind::NativeMod;
    counted.projects[0].versions[0].file.name = "coords_hud-0.1.0.hnmod".into();
    counted.projects.push(index::Project {
        id: "zoom".into(),
        name: "Zoom".into(),
        downloads: 12_345,
        ..counted.projects[0].clone()
    });
    counted.projects[0].downloads = 80;
    let first = search(&counted, &Query::new("", Kind::Mod));
    let order: Vec<(&str, u64)> = first.iter().map(|p| (p.id.as_str(), p.downloads)).collect();
    assert_eq!(order, [("zoom", 12_345), ("coords_hud", 80)]);
    // Newest orders by the day a project's first version came out, Updated by its latest.
    let mut dated = counted.clone();
    let base = dated.projects[0].versions[0].clone();
    let version_on = |day: &str| index::Version {
        published: day.into(),
        ..base.clone()
    };
    dated.projects[0].versions = vec![version_on("2026-09-01"), version_on("2026-01-01")];
    let zoom = dated.projects.iter().position(|p| p.id == "zoom").unwrap();
    dated.projects[zoom].versions = vec![version_on("2026-05-01")];
    let sorted = |sort| -> Vec<String> {
        let mut q = Query::new("", Kind::Mod);
        q.filters.sort = Some(sort);
        search(&dated, &q).into_iter().map(|p| p.id).collect()
    };
    assert_eq!(
        sorted(super::super::details::Sort::Newest),
        ["zoom", "coords_hud"]
    );
    assert_eq!(
        sorted(super::super::details::Sort::Updated),
        ["coords_hud", "zoom"]
    );
    assert_eq!(
        sorted(super::super::details::Sort::Downloads),
        ["zoom", "coords_hud"]
    );
    let p = hud(&index);
    assert_eq!(p.support(), super::super::Support::Works);
    assert_eq!(p.page, "https://playhorizon.dev/mods/coords_hud");
}

#[test]
fn installs_checked_turns_on_and_removes() {
    let index = sample();
    let home = scratch("install");
    let p = hud(&index);
    let e = install_from(&index, true, None, &p, &home, &|_, _| {}, None).unwrap_err();
    assert_eq!(e, format!("Coordinates HUD {NEEDS_PORT}."));
    let done = put(&index, true, &home).unwrap();
    assert_eq!(done[0].file, "horizon-mods/coords_hud.hmod");
    assert_eq!(done[0].skipped, [format!("its code ({NEEDS_PORT})")]);
    assert_eq!(done[0].verdict.as_deref(), Some("Verified"));
    assert!(done[0].checksum.starts_with("SHA-256:e1135345"));
    assert!(home.join("horizon-mods/coords_hud.hmod").is_file());
    let list = fs::read_to_string(home.join("horizon-mods.txt")).unwrap();
    assert_eq!(list, "mod.coords_hud:true\n");
    assert_eq!(
        fs::read_dir(home.join("mod-browser/downloads"))
            .unwrap()
            .count(),
        0
    );
    // Installed already: nothing to do.
    let again = put(&index, true, &home).unwrap();
    assert_eq!(again, done);

    let mut revoked = index.clone();
    revoked.revoked.push(index::Revoked {
        id: "coords_hud".into(),
        sha256: None,
        reason: "Test.".into(),
        date: String::new(),
    });
    let said = turn_off_revoked(&revoked, &home);
    assert_eq!(said, ["Coordinates HUD was taken down and is off: Test."]);
    assert_eq!(
        fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
        ""
    );

    installed::remove(&home, "coords_hud").unwrap();
    assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
    assert!(installed::Installed::load(&home).entries.is_empty());
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_mod_that_turned_native_keeps_its_hmod_until_removed() {
    assert!(stays(true, "horizon-mods/coords_hud.hmod"));
    assert!(!stays(false, "horizon-mods/coords_hud.hmod"));
    assert!(!stays(true, "horizon-native-mods/coords_hud.hnmod"));
    assert!(!stays(true, "horizon-native-mods/coords_hud.hmod"));
    let index = sample();
    let home = scratch("turned-native");
    put(&index, true, &home).unwrap();
    // As install_version leaves it after the native update.
    let mut list = installed::Installed::load(&home);
    list.entries[0].file = "horizon-native-mods/coords_hud.hnmod".into();
    list.save(&home).unwrap();
    fs::create_dir_all(home.join("horizon-native-mods")).unwrap();
    fs::write(home.join("horizon-native-mods/coords_hud.hnmod"), "").unwrap();
    installed::remove(&home, "coords_hud").unwrap();
    assert!(!home.join("horizon-native-mods/coords_hud.hnmod").exists());
    assert!(!home.join("horizon-mods/coords_hud.hmod").exists());
    fs::remove_dir_all(&home).unwrap();
}

fn native_registry(dir: &Path, extension: &str, version: &str, content: bool) -> Index {
    use std::io::Write;
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("demo.{extension}"));
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    let horizon = "a".repeat(40);
    let mixins = "b".repeat(40);
    zip.start_file("horizon-native.json", options).unwrap();
    zip.write_all(
        serde_json::json!({
            "schema": 1, "id": "demo", "version": version, "game": "26.3",
            "horizon": horizon, "mixins": mixins,
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    zip.start_file("mixins/demo/horizon-mixin.toml", options)
        .unwrap();
    write!(zip, "[mod]\nid = \"demo\"\nversion = \"{version}\"\n[compatibility]\nhorizon_revision = \"{horizon}\"\n").unwrap();
    if content {
        zip.start_file("horizon-mod.toml", options).unwrap();
        write!(zip, "id = \"demo\"\nname = \"Demo\"\nversion = \"{version}\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\n").unwrap();
        zip.start_file("data/demo/worldgen/biome/meadow.json", options)
            .unwrap();
        zip.write_all(b"{\"temperature\":0.5}").unwrap();
    }
    zip.finish().unwrap();
    let url = format!(
        "file:///{}",
        path.display()
            .to_string()
            .replace('\\', "/")
            .trim_start_matches('/')
    );
    Index::parse_local(&serde_json::json!({
        "schema": 1,
        "projects": [{
            "id": "demo", "kind": "native-mod", "name": "Demo", "summary": "Test native mod",
            "license": "MIT", "source": "https://example.org/demo",
            "versions": [{
                "version": version, "api": format!("native-1/{horizon}/{mixins}"), "game": "26.3",
                "file": { "name": format!("demo.{extension}"), "url": url,
                    "size": fs::metadata(&path).unwrap().len(), "sha256": index::sha256_file(&path).unwrap() }
            }]
        }]
    }).to_string()).unwrap()
}

#[test]
fn a_disabled_native_mod_stays_disabled_through_a_format_and_version_update() {
    let home = scratch("native-disabled");
    let source = home.join("source");
    let first = native_registry(&source, "hnmod", "0.3.0", false);
    let p = project_of(&first.projects[0]).unwrap();
    install_from(&first, true, None, &p, &home, &|_, _| {}, None).unwrap();
    java::set_enabled(&home, "demo", false).unwrap();
    java::set_enabled(&home, "other", true).unwrap();

    let next = native_registry(&source, "hmod", "0.4.0", true);
    install_from(&next, true, None, &p, &home, &|_, _| {}, None).unwrap();
    assert_eq!(
        fs::read_to_string(home.join("horizon-mods.txt")).unwrap(),
        "mod.other:true\n"
    );
    assert!(crate::native_status::enabled(&home).is_empty());
    assert_eq!(
        installed::Installed::load(&home)
            .lookup("demo")
            .unwrap()
            .number,
        "0.4.0"
    );
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn native_install_keeps_combined_bytes_and_migrates_the_legacy_extension() {
    let home = scratch("combined-native");
    let source = home.join("source");
    let legacy = native_registry(&source, "hnmod", "0.3.0", false);
    let p = project_of(&legacy.projects[0]).unwrap();
    let first = install_from(&legacy, true, None, &p, &home, &|_, _| {}, None).unwrap();
    assert_eq!(first[0].file, "horizon-native-mods/demo.hnmod");
    assert!(java::is_enabled(&home, "demo"));

    let combined = native_registry(&source, "hmod", "0.3.0", true);
    let bytes = fs::read(source.join("demo.hmod")).unwrap();
    let done = install_from(&combined, true, None, &p, &home, &|_, _| {}, None).unwrap();
    assert_eq!(done[0].file, "horizon-native-mods/demo.hmod");
    assert_eq!(fs::read(home.join(&done[0].file)).unwrap(), bytes);
    assert!(!home.join(&first[0].file).exists());
    let path = home.join(&done[0].file);
    assert_eq!(
        index::native::Bundle::read(&path).unwrap().manifest.id,
        "demo"
    );
    let package = horizon_mods::Package::read(&path).unwrap();
    let content = horizon_mods::Content::read(&path, &package.manifest).unwrap();
    assert_eq!(
        content
            .reader()
            .unwrap()
            .read("data/demo/worldgen/biome/meadow.json")
            .unwrap(),
        b"{\"temperature\":0.5}"
    );
    assert_eq!(crate::native_status::enabled(&home)[0].0, "demo");

    let next = native_registry(&source, "hmod", "0.4.0", true);
    fs::write(source.join("demo.hmod"), b"tampered").unwrap();
    assert!(install_from(&next, true, None, &p, &home, &|_, _| {}, None).is_err());
    assert_eq!(
        fs::read(&path).unwrap(),
        bytes,
        "a refused update keeps the installed package"
    );
    installed::remove(&home, "demo").unwrap();
    assert!(!path.exists());
    assert!(!java::is_enabled(&home, "demo"));
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn native_install_refuses_an_untracked_copy_with_the_other_extension() {
    let home = scratch("native-extension-clash");
    let index = native_registry(&home.join("source"), "hmod", "0.3.0", true);
    fs::create_dir_all(home.join("horizon-native-mods")).unwrap();
    let other = home.join("horizon-native-mods/demo.hnmod");
    fs::write(&other, b"my existing mod").unwrap();
    let p = project_of(&index.projects[0]).unwrap();
    assert!(install_from(&index, true, None, &p, &home, &|_, _| {}, None).is_err());
    assert_eq!(fs::read(&other).unwrap(), b"my existing mod");
    assert!(!home.join("horizon-native-mods/demo.hmod").exists());
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn installs_a_shader_pack_into_shaderpacks() {
    let index = sample();
    let home = scratch("shader");
    let p = project_of(index.project("glow").unwrap()).unwrap();
    assert_eq!(p.support(), super::super::Support::Works);
    let done = install_from(&index, true, None, &p, &home, &|_, _| {}, None).unwrap();
    assert_eq!(done[0].file, "shaderpacks/glow-1.0.0.hshader");
    assert_eq!(done[0].kind, Kind::Shader);
    assert!(home.join("shaderpacks/glow-1.0.0.hshader").is_file());
    // Not a mod: nothing turns on in horizon-mods.txt; the game's Shader Packs page picks it.
    assert!(!home.join("horizon-mods.txt").exists());

    let mut revoked = index.clone();
    revoked.revoked.push(index::Revoked {
        id: "glow".into(),
        sha256: None,
        reason: "Test.".into(),
        date: String::new(),
    });
    let said = turn_off_revoked(&revoked, &home);
    assert_eq!(said, ["Soft Glow was taken down: Test. Remove it."]);

    installed::remove(&home, "glow").unwrap();
    assert!(!home.join("shaderpacks/glow-1.0.0.hshader").exists());
    // A file of the same name the registry didn't put there is left alone.
    fs::write(home.join("shaderpacks/glow-1.0.0.hshader"), b"mine").unwrap();
    let e = install_from(&index, true, None, &p, &home, &|_, _| {}, None).unwrap_err();
    assert_eq!(
        e,
        "shaderpacks/glow-1.0.0.hshader is already there: move it away first."
    );
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn refuses_a_changed_file_a_taken_id_and_local_files_from_the_real_registry() {
    let index = sample();

    let home = scratch("tampered");
    let mut tampered = index.clone();
    let cozy = tampered.projects[1].versions[0].file.url.clone();
    tampered.projects[0].versions[0].file.url = cozy;
    let e = put(&tampered, true, &home).unwrap_err();
    assert!(e.contains("larger than its source says"), "{e}");
    assert!(!home.join("horizon-mods").exists());

    let e = put(&index, false, &home).unwrap_err();
    assert!(e.contains("file servers"), "{e}");

    fs::create_dir_all(home.join("horizon-mods/coords_hud")).unwrap();
    let e = put(&index, true, &home).unwrap_err();
    assert!(e.contains("already in horizon-mods"), "{e}");

    let mut taken_down = index.clone();
    taken_down.revoked.push(index::Revoked {
        id: "coords_hud".into(),
        sha256: Some(index.projects[0].versions[0].file.sha256.clone()),
        reason: "Test.".into(),
        date: String::new(),
    });
    let e = put(&taken_down, true, &home).unwrap_err();
    assert_eq!(e, "Coordinates HUD was taken down: Test.");
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn registry_versions_run_when_made_for_this_game() {
    use super::super::{pick, support, Support};
    let v = |game: &str| vec![game.to_owned()];
    let horizon = vec![LOADER.to_owned()];
    assert_eq!(support(Kind::Mod, &v(GAME), &horizon), Support::Works);
    assert!(!support(Kind::Mod, &v("26.2"), &horizon).installable());
    let index = sample();
    let versions = |id: &str| -> Vec<Version> {
        let p = index.project(id).unwrap();
        p.versions
            .iter()
            .map(|x| version_of(&index, p, x, None))
            .collect()
    };
    assert_eq!(
        pick(Kind::Modpack, &versions("cozy"), false)
            .unwrap()
            .number,
        "1.0.0"
    );
    // A WebAssembly mod is never picked: it needs a native port.
    let hud = versions("coords_hud");
    assert_eq!(hud[0].blocked.as_deref(), Some(NEEDS_PORT));
    assert!(pick(Kind::Mod, &hud, false).is_none());
}

#[test]
fn owner_links_only_take_github_logins() {
    for ok in ["Stink-O", "ludovic111", "a"] {
        assert!(github_login(ok), "{ok}");
    }
    for bad in [
        "",
        "-x",
        "x-",
        "a--b",
        "bad login",
        "a/b",
        "x?y=1",
        &"a".repeat(40),
    ] {
        assert!(!github_login(bad), "{bad}");
    }
}

/// A version that calls mod API functions the game doesn't have is marked and skipped.
#[test]
fn versions_for_a_newer_horizon_are_not_installed() {
    let mut index = sample();
    index.projects[0].versions[0].api_level = Some(1);
    let p = index.project("coords_hud").unwrap();
    let e = newest(&index, p, Some(0)).unwrap_err();
    assert_eq!(
        e,
        "Coordinates HUD needs a newer Horizon than the game you play: update it first."
    );
    assert!(newest(&index, p, Some(1)).is_ok());
    assert!(newest(&index, p, None).is_ok());
    // In the browser, a WebAssembly mod needs a native port first.
    let v = version_of(&index, p, &p.versions[0], Some(0));
    assert_eq!(v.blocked.as_deref(), Some(NEEDS_PORT));
}

#[test]
fn ratings_keep_only_what_is_well_formed() {
    let text = r#"{"projects": {
        "zoom": {"average": 4.25, "count": 12},
        "minimap": {"average": 9, "count": 3},
        "keystrokes": {"average": 3, "count": 0},
        "Bad Id": {"average": 4, "count": 1},
        "fps_overlay": {"average": "5", "count": 1}
    }}"#;
    let ratings = parse_ratings(text);
    assert_eq!(
        ratings.into_iter().collect::<Vec<_>>(),
        [(
            "zoom".to_owned(),
            Rating {
                average: 4.25,
                count: 12
            }
        )]
    );
    assert!(parse_ratings("not json").is_empty());
    assert!(parse_ratings(r#"{"projects": []}"#).is_empty());
    assert_eq!(
        rate_url("zoom"),
        "https://playhorizon.dev/api/mods/auth/login?back=/mods/zoom"
    );
}

#[test]
fn local_registry_decodes_paths_once_and_keeps_remote_indexes_out() {
    let mut index = sample();
    let home = scratch("escaped");
    let dir = home.join("local 雪 + # %20");
    fs::create_dir_all(&dir).unwrap();
    let file = &mut index.projects[0].versions[0].file;
    fs::copy(fixtures().join(&file.name), dir.join(&file.name)).unwrap();
    let root = home.to_str().unwrap().replace('\\', "/");
    file.url = format!(
        "file:///{}/local%20%E9%9B%AA%20+%20%23%20%2520/{}",
        root.trim_start_matches('/'),
        file.name
    );
    assert!(put(&index, false, &home)
        .unwrap_err()
        .contains("file servers"));
    put(&index, true, &home).unwrap();
    assert!(home.join("horizon-mods/coords_hud.hmod").is_file());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn local_file_escapes_are_not_form_fields_or_path_separators() {
    let encoded = "/C:/a+b%20%2520/%E9%9B%AA%23.hmod";
    let path = if cfg!(windows) {
        "C:/a+b %20/雪#.hmod"
    } else {
        "/C:/a+b %20/雪#.hmod"
    };
    assert_eq!(local_path(encoded).unwrap(), Path::new(path));
    for encoded in ["/cache/a%2fb", "/cache/a%2Fb", "/cache/%00"] {
        assert!(local_path(encoded).is_err());
    }
    #[cfg(windows)]
    {
        assert!(local_path("/C:/a%5cb").is_err());
        assert!(local_path("/C:/a%FFb").is_err());
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            local_path("/a%FF%5Cb").unwrap().as_os_str().as_bytes(),
            b"/a\xff\\b"
        );
    }
}
