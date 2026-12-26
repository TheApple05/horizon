use super::*;
use crate::export::{export, Format};
use std::io::Write;
use std::time::Duration;

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "horizon-launcher-import-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn zip_file(path: &Path, files: &[(&str, &[u8])]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in files {
        if name.ends_with('/') {
            zip.add_directory(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            continue;
        }
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// Makes instances as folders of `root`, refusing a name already taken, as the launcher does.
fn maker(root: &Path) -> impl Fn(&str) -> Result<Instance, String> + '_ {
    move |name: &str| {
        let home = root.join(crate::modpacks::slug(name));
        if home.exists() {
            return Err(format!("There is already an instance called {name}."));
        }
        fs::create_dir_all(&home).unwrap();
        Ok(Instance {
            id: crate::modpacks::slug(name),
            name: name.into(),
            kind: instances::Kind::Own,
            work: home.clone(),
            home,
            icon: None,
            group: None,
            version: None,
            played: Duration::ZERO,
            last_played: None,
            launch: Default::default(),
            java: None,
        })
    }
}

const NONE: &dyn Fn(&str, f32) = &|_, _| {};

#[test]
fn native_source_archives_roundtrip_without_builds_or_accounts() {
    let dir = scratch("native-roundtrip");
    let home = dir.join("from");
    for (id, extension) in [("terrain", "hmod"), ("legacy", "hnmod")] {
        let manifest = serde_json::to_vec(&serde_json::json!({
            "schema": 1, "id": id, "version": "1", "game": "26.3",
            "horizon": "a".repeat(40), "mixins": "b".repeat(40),
        }))
        .unwrap();
        let mixin = format!(
            "[mod]\nid = \"{id}\"\nversion = \"1\"\n[compatibility]\nhorizon_revision = \"{}\"\n",
            "a".repeat(40)
        );
        let prefix = format!("mixins/{id}");
        let path = home.join(format!("horizon-native-mods/{id}.{extension}"));
        zip_file(
            &path,
            &[
                ("horizon-native.json", &manifest),
                (&format!("{prefix}/horizon-mixin.toml"), mixin.as_bytes()),
                (&format!("{prefix}/terrain.rs"), b"pub fn terrain() {}\n"),
                (&format!("{prefix}/data/table.bin"), b"\x00\xff\x01\x80"),
            ],
        );
        horizon_mods::index::native::Bundle::read(&path).unwrap();
    }
    put(&home.join("horizon-mods.txt"), b"mod.terrain:true\n");
    for private in [
        "versions/native-terrain/horizon-client.exe",
        "native-mods/target/debug/horizon-client",
        "accounts.json",
        "session.json",
        "horizon-player.txt",
    ] {
        put(&home.join(private), b"private");
    }
    for format in [Format::Mrpack, Format::Zip] {
        let out = dir.join(format!("Sources.{}", format.extension()));
        let done = export(&home, "Sources", format, &[], &[], &out).unwrap();
        assert_eq!(
            done.copied, 3,
            "only installed source archives and mod settings"
        );
        let instance = import_into(&out, NONE, &maker(&dir.join("instances"))).unwrap();
        for file in [
            "horizon-native-mods/terrain.hmod",
            "horizon-native-mods/legacy.hnmod",
            "horizon-mods.txt",
        ] {
            assert_eq!(
                fs::read(instance.home.join(file)).unwrap(),
                fs::read(home.join(file)).unwrap(),
                "{file}"
            );
        }
        assert!(crate::browser::java::is_enabled(&instance.home, "terrain"));
        assert!(!crate::browser::java::is_enabled(&instance.home, "legacy"));
        assert_eq!(fs::read_dir(&instance.home).unwrap().count(), 2);
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// Bytes `build_import::is_game` accepts as a game build: this platform's
/// executable magic followed by the mod API mark every Horizon program
/// carries. Not a real program -- `what` only has to recognise one.
fn fake_program() -> Vec<u8> {
    let magic: &[u8] = if cfg!(windows) {
        b"MZ"
    } else if cfg!(target_os = "macos") {
        &[0xcf, 0xfa, 0xed, 0xfe]
    } else {
        b"ELF"
    };
    let mut bytes = magic.to_vec();
    bytes.extend_from_slice(&horizon_mods::api_level::MARK);
    bytes
}

#[test]
fn says_what_a_dropped_file_is() {
    let dir = scratch("what");
    let mrpack = |name: &str, deps: &str| {
        let path = dir.join(name);
        let index = format!(r#"{{"formatVersion":1,"name":"P","files":[],"dependencies":{deps}}}"#);
        zip_file(&path, &[("modrinth.index.json", index.as_bytes())]);
        path
    };
    let cases: Vec<(PathBuf, Result<Dropped, ()>)> = vec![
        (
            mrpack("shared.mrpack", r#"{"minecraft":"26.3"}"#),
            Ok(Dropped::Instance),
        ),
        (
            mrpack(
                "java.mrpack",
                r#"{"minecraft":"1.21.1","fabric-loader":"0.16"}"#,
            ),
            Ok(Dropped::Modpack),
        ),
        {
            let p = dir.join("cf.zip");
            zip_file(
                &p,
                &[("manifest.json", b"{}"), ("overrides/config/a.toml", b"")],
            );
            (p, Ok(Dropped::Modpack))
        },
        {
            let p = dir.join("rp.zip");
            zip_file(&p, &[("pack.mcmeta", b"{}"), ("assets/a.png", b"")]);
            (p, Ok(Dropped::Pack(packs::Kind::Resource)))
        },
        {
            let p = dir.join("dp.zip");
            zip_file(
                &p,
                &[
                    ("pack.mcmeta", b"{}"),
                    ("data/a/function/f.mcfunction", b""),
                ],
            );
            (p, Ok(Dropped::DataPack))
        },
        {
            let p = dir.join("sp.zip");
            zip_file(&p, &[("shaders/final.fsh", b"")]);
            (p, Ok(Dropped::Pack(packs::Kind::Shader)))
        },
        {
            let p = dir.join("glow.hshader");
            put(&p, b"PK");
            (p, Ok(Dropped::Pack(packs::Kind::Shader)))
        },
        {
            let p = dir.join("folder.zip");
            zip_file(
                &p,
                &[("options.txt", b"lang:fr_ch\n"), ("saves/W/level.dat", b"")],
            );
            (p, Ok(Dropped::Instance))
        },
        {
            let p = dir.join("native-only.zip");
            zip_file(
                &p,
                &[("horizon-native-mods/terrain.hmod", b"source archive")],
            );
            (p, Ok(Dropped::Instance))
        },
        // A game build: the Windows program, taken on its extension without
        // being read, so `build_import` is the one to say why a file is not a
        // game for this computer.
        {
            let p = dir.join("horizon-client.exe");
            put(&p, b"not read");
            (p, Ok(Dropped::Build))
        },
        // A browser's second copy keeps the extension, so it is a build too.
        {
            let p = dir.join("horizon-client (1).exe");
            put(&p, b"not read");
            (p, Ok(Dropped::Build))
        },
        // A build for Linux or macOS has no extension: read, and recognised
        // by its magic and the mod API mark.
        {
            let p = dir.join("horizon-client");
            put(&p, &fake_program());
            (p, Ok(Dropped::Build))
        },
        // An Actions artifact is a zip around the program: nothing a pack or
        // an instance holds matches, so the build check is the one that does.
        {
            let p = dir.join("artifact.zip");
            // Named as the game is on this platform: from_zip looks for that
            // entry, which is horizon-client.exe on Windows.
            zip_file(&p, &[(crate::backend::CLIENT, fake_program().as_slice())]);
            (p, Ok(Dropped::Build))
        },
        // Named as the game but holding nothing like it: not a build.
        {
            let p = dir.join("horizon-client-notes");
            put(&p, b"just notes");
            (p, Err(()))
        },
        // An extensionless file that is not the game is still nothing.
        {
            let p = dir.join("README");
            put(&p, b"hello");
            (p, Err(()))
        },
        {
            let p = dir.join("random.zip");
            zip_file(&p, &[("readme.txt", b"")]);
            (p, Err(()))
        },
        {
            let p = dir.join("picture.png");
            put(&p, b"png");
            (p, Err(()))
        },
    ];
    for (file, want) in cases {
        assert_eq!(what(&file).map_err(|_| ()), want, "{}", file.display());
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_export_comes_back_as_an_instance_and_nothing_escapes_its_folder() {
    let dir = scratch("roundtrip");
    let home = dir.join("from");
    put(&home.join("options.txt"), b"lang:fr_ch\n");
    put(&home.join("resourcepacks/Glass.zip"), b"glass");
    put(
        &home.join("horizon-mods/coords/horizon-mod.toml"),
        b"id = \"coords\"\n",
    );
    put(&home.join("saves/Base/region/r.0.0.mca"), b"region");
    put(&home.join("saves/Base/level.dat"), b"not nbt");
    let made = dir.join("instances");
    for format in [Format::Mrpack, Format::Zip] {
        let out = dir.join(format!("Shared.{}", format.extension()));
        export(&home, "Shared", format, &["Base".into()], &[], &out).unwrap();
        let i = import_into(&out, NONE, &maker(&made)).unwrap();
        for f in [
            "options.txt",
            "resourcepacks/Glass.zip",
            "horizon-mods/coords/horizon-mod.toml",
            "saves/Base/region/r.0.0.mca",
        ] {
            assert_eq!(
                fs::read(i.home.join(f)).unwrap(),
                fs::read(home.join(f)).unwrap(),
                "{f}"
            );
        }
    }
    // The .mrpack took the pack's name; the zip came second and got "(2)".
    assert!(made.join("shared").is_dir() && made.join("shared-2").is_dir());

    // A zip that reaches out of its folder, or carries what an instance doesn't keep.
    let evil = dir.join("evil.zip");
    zip_file(
        &evil,
        &[
            ("options.txt", b"ok"),
            ("../outside.txt", b"no"),
            ("saves/../../up.txt", b"no"),
            ("logs/latest.log", b"no"),
            ("session.json", b"no"),
        ],
    );
    let i = import_into(&evil, NONE, &maker(&made)).unwrap();
    assert!(i.home.join("options.txt").is_file());
    assert!(!dir.join("outside.txt").exists() && !made.join("up.txt").exists());
    assert!(!i.home.join("logs").exists() && !i.home.join("session.json").exists());

    // A file to download from anywhere but Modrinth is refused, and the half-made folder goes.
    let index = r#"{"formatVersion":1,"name":"Far","dependencies":{"minecraft":"26.3"},
        "files":[{"path":"resourcepacks/x.zip","hashes":{"sha1":"00","sha512":"00"},
        "downloads":["https://example.com/x.zip"],"fileSize":1}]}"#;
    let far = dir.join("far.mrpack");
    zip_file(&far, &[("modrinth.index.json", index.as_bytes())]);
    let refused = import_into(&far, NONE, &maker(&made)).unwrap_err();
    assert!(refused.contains("resourcepacks/x.zip"), "{refused}");
    assert!(!made.join("far").exists());

    let java = dir.join("java.mrpack");
    zip_file(
        &java,
        &[(
            "modrinth.index.json",
            br#"{"name":"J","files":[],"dependencies":{"neoforge":"21"}}"#,
        )],
    );
    assert!(import_into(&java, NONE, &maker(&made)).is_err());
    fs::remove_dir_all(&dir).unwrap();
}

fn constrained_fill(file: &Path, home: &Path, limits: ExtractionLimits) -> Result<(), String> {
    fs::create_dir_all(home).unwrap();
    let (mut zip, archive_bytes) = open(file).unwrap();
    fill_with_limits(&mut zip, archive_bytes, None, home, false, NONE, limits)
}

fn small_limits() -> ExtractionLimits {
    ExtractionLimits {
        entries: 8,
        entry_bytes: 64,
        expanded_bytes: 256,
        compression_ratio: 1_000,
        ratio_slack: 1_024,
    }
}

fn assert_nothing_published(home: &Path) {
    assert_eq!(fs::read_dir(home).unwrap().count(), 0);
}

#[test]
fn too_many_archive_entries_are_rejected_before_staging() {
    let dir = scratch("entry-count-limit");
    let file = dir.join("many.zip");
    zip_file(
        &file,
        &[
            ("options.txt", b"one"),
            ("resourcepacks/a.zip", b"two"),
            ("saves/W/level.dat", b"three"),
        ],
    );
    let home = dir.join("instance");
    let error = constrained_fill(
        &file,
        &home,
        ExtractionLimits {
            entries: 2,
            ..small_limits()
        },
    )
    .unwrap_err();
    assert!(error.contains("3 > 2"), "{error}");
    assert_nothing_published(&home);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn per_entry_expansion_limit_cleans_staging() {
    let dir = scratch("entry-size-limit");
    let file = dir.join("large.zip");
    zip_file(&file, &[("options.txt", &[b'x'; 65])]);
    let home = dir.join("instance");
    let error = constrained_fill(&file, &home, small_limits()).unwrap_err();
    assert!(error.contains("65 B > 64 B"), "{error}");
    assert_nothing_published(&home);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn aggregate_expansion_limit_cleans_staging() {
    let dir = scratch("aggregate-size-limit");
    let file = dir.join("large.zip");
    zip_file(
        &file,
        &[
            ("resourcepacks/a.zip", &[b'a'; 40]),
            ("resourcepacks/b.zip", &[b'b'; 40]),
        ],
    );
    let home = dir.join("instance");
    let error = constrained_fill(
        &file,
        &home,
        ExtractionLimits {
            expanded_bytes: 64,
            ..small_limits()
        },
    )
    .unwrap_err();
    assert!(error.contains("80 B > 64 B"), "{error}");
    assert_nothing_published(&home);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn compression_ratio_limit_cleans_staging() {
    let dir = scratch("compression-ratio-limit");
    let file = dir.join("compressed.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&file).unwrap());
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("options.txt", options).unwrap();
    zip.write_all(&[0; 4_096]).unwrap();
    zip.finish().unwrap();
    let home = dir.join("instance");
    let error = constrained_fill(
        &file,
        &home,
        ExtractionLimits {
            entry_bytes: 8_192,
            expanded_bytes: 8_192,
            compression_ratio: 2,
            ratio_slack: 0,
            ..small_limits()
        },
    )
    .unwrap_err();
    assert!(
        error.contains("options.txt") && error.contains(" B > "),
        "{error}"
    );
    assert_nothing_published(&home);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_completed_staging_tree_preserves_initial_files() {
    let dir = scratch("staging-publish");
    let file = dir.join("ordinary.zip");
    zip_file(&file, &[("options.txt", b"lang:fr_ch\n")]);
    let home = dir.join("instance");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("horizon-player.txt"), b"Alex").unwrap();
    fs::write(home.join("options.txt"), b"lang:en_us\n").unwrap();
    constrained_fill(&file, &home, small_limits()).unwrap();
    assert_eq!(fs::read(home.join("options.txt")).unwrap(), b"lang:fr_ch\n");
    assert_eq!(fs::read(home.join("horizon-player.txt")).unwrap(), b"Alex");
    assert_eq!(fs::read_dir(&home).unwrap().count(), 2);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn publication_refuses_to_replace_an_existing_directory_with_a_file() {
    let dir = scratch("staging-conflict");
    let file = dir.join("settings.zip");
    zip_file(&file, &[("options.txt", b"lang:fr_ch\n")]);
    let home = dir.join("instance");
    let existing = home.join("options.txt/keep");
    put(&existing, b"original");
    assert!(constrained_fill(&file, &home, small_limits()).is_err());
    assert_eq!(fs::read(existing).unwrap(), b"original");
    assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn java_mrpack_with_explicit_override_directories_imports_its_files() {
    let dir = scratch("java-directories");
    let file = dir.join("ordinary.mrpack");
    zip_file(
        &file,
        &[
            (INDEX, br#"{"name":"Example","files":[]}"#),
            ("overrides/", b""),
            ("overrides/options.txt", b"lang:fr_ch\n"),
            ("client-overrides/", b""),
            ("client-overrides/config/example.toml", b"x = 1"),
        ],
    );
    let i = import_mrpack_into(&file, NONE, &maker(&dir.join("instances"))).unwrap();
    assert_eq!(
        fs::read(i.home.join("options.txt")).unwrap(),
        b"lang:fr_ch\n"
    );
    assert_eq!(
        fs::read(i.home.join("config/example.toml")).unwrap(),
        b"x = 1"
    );
    assert_eq!(fs::read_dir(i.home).unwrap().count(), 2);
    fs::remove_dir_all(&dir).unwrap();
}
