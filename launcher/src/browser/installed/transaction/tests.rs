use super::*;
use std::cell::Cell;
use std::process::Command;

const FLAGS: &[u8] = b"mod.unrelated:true\n";
const EXIT: i32 = 76;

thread_local! {
    static INTERRUPT: Cell<Option<usize>> = const { Cell::new(None) };
    static DISK_FULL: Cell<bool> = const { Cell::new(false) };
}

// Called immediately after each rename or sync. Exiting the test subprocess here skips
// all destructors and drops the kernel lock, just like an interrupted launcher.
pub(super) fn checkpoint() -> io::Result<()> {
    if let Some(remaining) = INTERRUPT.get() {
        INTERRUPT.set(remaining.checked_sub(1));
        if remaining == 0 {
            if DISK_FULL.get() {
                return Err(io::ErrorKind::StorageFull.into());
            }
            std::process::exit(EXIT);
        }
    }
    Ok(())
}

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let home = scratch(&std::env::temp_dir()).unwrap();
        fs::create_dir(&home).unwrap();
        populate(&home, "old");
        fs::write(home.join(java::MODS_LIST), FLAGS).unwrap();
        Self(home)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn populate(home: &Path, version: &str) -> Vec<u8> {
    let mut entries = vec![];
    for (id, kind, name) in [
        (
            "a",
            "resource-pack",
            format!("resourcepacks/a-{version}.zip"),
        ),
        ("b", "mod", "mods/b.jar".into()),
    ] {
        let bytes = format!("{id} {version}");
        let file = if id == "b" {
            format!("{name}.disabled")
        } else {
            name.clone()
        };
        let file = home.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, &bytes).unwrap();
        entries.push(serde_json::json!({
            "source":"modrinth","project":id,"slug":id,"title":id,"kind":kind,
            "version":version,"number":version,"file":name,"page":"",
            "checksum":format!("SHA-256:{:x}", Sha256::digest(bytes.as_bytes()))
        }));
    }
    let manifest = serde_json::to_vec(&serde_json::json!({"entries":entries})).unwrap();
    fs::write(home.join(MANIFEST), &manifest).unwrap();
    manifest
}

fn selection() -> Vec<Selection> {
    vec![
        (SourceId::Modrinth, "a".into(), false),
        (SourceId::Modrinth, "b".into(), true),
    ]
}

fn prepared(home: &Path) -> Transaction<'_> {
    let tx = Transaction::begin(home).unwrap();
    populate(&tx.stage, "new");
    tx.prepare(
        selection(),
        &fs::read(home.join(MANIFEST)).unwrap(),
        Some(FLAGS),
    )
    .unwrap();
    tx
}

fn interrupt(home: &Path, count: usize) {
    let _tx = prepared(home);
    let plan = inspect(home, &home.join(UPDATE)).unwrap();
    for (from, to) in &plan.moves[..count] {
        relocate(from, to).unwrap();
    }
}

fn assert_generation(home: &Path, version: &str, manifest: &[u8]) {
    assert!(!home.join(UPDATE).exists());
    assert_eq!(fs::read(home.join(MANIFEST)).unwrap(), manifest);
    assert_eq!(fs::read(home.join(java::MODS_LIST)).unwrap(), FLAGS);
    assert_eq!(fs::read_dir(home.join("resourcepacks")).unwrap().count(), 1);
    assert_eq!(
        fs::read_to_string(home.join(format!("resourcepacks/a-{version}.zip"))).unwrap(),
        format!("a {version}")
    );
    assert!(!home.join("mods/b.jar").exists());
    assert_eq!(
        fs::read_to_string(home.join("mods/b.jar.disabled")).unwrap(),
        format!("b {version}")
    );
}

#[test]
fn restart_after_each_publication_and_rollback_boundary() {
    const CHILD: &str = "HORIZON_TEST_CRASH_AT";
    if let Ok(point) = std::env::var(CHILD) {
        let home = PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap());
        assert_eq!(home.parent(), Some(std::env::temp_dir().as_path()));
        assert!(home
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(UPDATE));
        let point = Some(point.parse().unwrap());
        if home.join(UPDATE).exists() {
            INTERRUPT.set(point);
            ensure_ready(&home).unwrap();
        } else {
            let tx = Transaction::begin(&home).unwrap();
            populate(&tx.stage, "new");
            INTERRUPT.set(point);
            tx.publish(
                selection(),
                &fs::read(home.join(MANIFEST)).unwrap(),
                Some(FLAGS),
            )
            .unwrap();
        }
        return;
    }
    let reference = Home::new();
    let old = fs::read(reference.0.join(MANIFEST)).unwrap();
    let new = populate(&reference.0, "new");
    for rollback in [false, true] {
        let mut point = 0;
        let mut started = rollback;
        loop {
            let fixture = Home::new();
            let home = &fixture.0;
            if rollback {
                interrupt(home, 6); // every package and manifest moved, no commit
            }
            let result = Command::new(std::env::current_exe().unwrap())
                .arg("transaction::tests::restart_after_each_publication_and_rollback_boundary")
                .env(CHILD, point.to_string())
                .env("HORIZON_HOME", home)
                .output()
                .unwrap();
            let active = home.join(UPDATE).exists();
            started |= active;
            assert!(
                result.status.success() || result.status.code() == Some(EXIT),
                "{result:?}"
            );
            ensure_ready(home).unwrap();
            ensure_ready(home).unwrap();
            if !rollback && started && !active {
                assert_generation(home, "new", &new);
            } else {
                assert_generation(home, "old", &old);
            }
            if result.status.success() {
                assert!(started && point > 6);
                eprintln!("rollback={rollback}: {point} interruptions");
                break;
            }
            point += 1;
        }
    }
}

#[test]
fn active_updater_excludes_other_updaters_and_launch_until_recovery() {
    let fixture = Home::new();
    let home = &fixture.0;
    let before = fs::read(home.join(MANIFEST)).unwrap();
    ensure_ready(home).unwrap();
    assert!(!home.join(LOCK).exists());
    let staging = Transaction::begin(home).unwrap();
    assert!(ensure_ready(home).is_err());
    assert!(super::super::remove(home, "a").is_err());
    let _inherited = staging._lock.0.try_clone().unwrap();
    drop(staging);
    let tx = prepared(home);
    assert!(ensure_ready(home).is_err());
    assert!(Transaction::begin(home).is_err());
    drop(tx);
    let _retry = Transaction::begin(home).unwrap();
    assert_generation(home, "old", &before);
}

#[test]
fn no_space_after_the_first_move_restores_files_and_unlocks() {
    let fixture = Home::new();
    let home = &fixture.0;
    let old = fs::read(home.join(MANIFEST)).unwrap();
    let tx = Transaction::begin(home).unwrap();
    populate(&tx.stage, "new");
    // Count staging checkpoints separately so the injected failure lands after the
    // first live move, regardless of the number of files synced during preparation.
    let probe = Home::new();
    INTERRUPT.set(Some(1000));
    drop(prepared(&probe.0));
    let count = 1000 - INTERRUPT.get().unwrap();
    INTERRUPT.set(Some(count));
    DISK_FULL.set(true);
    assert!(tx.publish(selection(), &old, Some(FLAGS)).is_err());
    DISK_FULL.set(false);
    assert_generation(home, "old", &old);
    let _retry = Transaction::begin(home).unwrap();
}

#[test]
fn ambiguous_or_edited_state_never_starts_rollback() {
    for path in [
        "old-0",
        "old-1",
        "old",
        "new",
        "seal",
        "moves",
        "unknown",
        "../mods/b.jar",
        "../horizon-mods.txt",
        "../mods/b.jar.disabled",
        "../resourcepacks/a-new.zip",
    ] {
        let fixture = Home::new();
        let home = &fixture.0;
        interrupt(home, 5);
        let root = home.join(UPDATE);
        let changed = root.join(path);
        fs::write(&changed, "player edit").unwrap();
        assert!(ensure_ready(home).is_err(), "{path}");
        assert!(Transaction::begin(home).is_err());
        assert_eq!(fs::read(changed).unwrap(), b"player edit");
        assert!(!home.join(MANIFEST).exists());
        assert!(home.join("mods/b.jar.disabled").is_file());
        assert!(home.join("resourcepacks/a-new.zip").is_file());
        assert!(root.join("old-0").is_file());
    }
}

#[test]
fn legacy_or_forged_journal_cannot_move_a_players_files() {
    let fixture = Home::new();
    let home = &fixture.0;
    let root = home.join(UPDATE);
    interrupt(home, 3);
    let old = root.join("old");
    let mut corrupt: serde_json::Value = serde_json::from_slice(&fs::read(&old).unwrap()).unwrap();
    corrupt["entries"][0]["file"] = "../../options.txt".into();
    let old_bytes = serde_json::to_vec(&corrupt).unwrap();
    fs::write(&old, &old_bytes).unwrap();
    let moves = root.join("moves");
    let mut journal: Journal = serde_json::from_slice(&fs::read(&moves).unwrap()).unwrap();
    journal.previous = digest(&old_bytes);
    let altered = serde_json::to_vec(&journal).unwrap();
    fs::write(&moves, &altered).unwrap();
    fs::write(root.join("seal"), digest(&altered)).unwrap();
    assert!(ensure_ready(home).is_err());
    fs::write(&moves, "options.txt\tmod-browser.json\n").unwrap();
    assert!(ensure_ready(home).is_err());
    assert_eq!(fs::read(root.join("old-0")).unwrap(), b"a old");
}

#[cfg(unix)]
#[test]
fn linked_package_parent_and_unexpected_slot_order_are_refused() {
    let fixture = Home::new();
    let home = &fixture.0;
    interrupt(home, 2);
    let root = home.join(UPDATE);
    fs::rename(home.join("mods"), home.join("other")).unwrap();
    std::os::unix::fs::symlink(home.join("other"), home.join("mods")).unwrap();
    assert!(ensure_ready(home).is_err());
    fs::remove_file(home.join("mods")).unwrap();
    fs::rename(home.join("other"), home.join("mods")).unwrap();
    fs::rename(root.join("old-0"), home.join("resourcepacks/a-old.zip")).unwrap();
    assert!(ensure_ready(home).is_err());
    assert_eq!(fs::read(root.join("old-1")).unwrap(), b"b old");
}

#[test]
fn recursive_port_tamper_blocks_undo_until_the_original_is_intact() {
    let fixture = Home::new();
    let home = &fixture.0;
    let port = |base: &Path, version: &str| {
        let dir = base.join("horizon-mods/port");
        fs::create_dir_all(dir.join("data")).unwrap();
        fs::write(dir.join("data/item"), version).unwrap();
        let manifest = serde_json::to_vec(&serde_json::json!({"entries":[{
            "source":"modrinth","project":"port","slug":"port","title":"Port","kind":"mod",
            "version":version,"number":version,"file":"horizon-mods/port","page":"",
            "checksum":"unused-jar","port_sha256":java::port_hash(&dir).unwrap()
        }]}))
        .unwrap();
        fs::write(base.join(MANIFEST), &manifest).unwrap();
        manifest
    };
    let old = port(home, "old");
    let tx = Transaction::begin(home).unwrap();
    port(&tx.stage, "new");
    tx.prepare(
        vec![(SourceId::Modrinth, "port".into(), false)],
        &old,
        Some(FLAGS),
    )
    .unwrap();
    let root = home.join(UPDATE);
    for (from, to) in inspect(home, &root).unwrap().moves {
        relocate(&from, &to).unwrap();
    }
    drop(tx);
    let saved = root.join("old-0/data/item");
    let live = home.join("horizon-mods/port/data/item");
    fs::write(&saved, "edited").unwrap();
    assert!(ensure_ready(home).is_err());
    assert_eq!(fs::read(&live).unwrap(), b"new");
    fs::write(saved, "old").unwrap();
    ensure_ready(home).unwrap();
    assert_eq!(fs::read(live).unwrap(), b"old");
    assert_eq!(fs::read(home.join(MANIFEST)).unwrap(), old);
}

#[cfg(windows)]
#[test]
fn windows_sharing_violation_releases_the_active_name_and_allows_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    for staged in [true, false] {
        for name in ["mods/b.jar.disabled", MANIFEST] {
            let fixture = Home::new();
            let home = &fixture.0;
            let old = fs::read(home.join(MANIFEST)).unwrap();
            let tx = Transaction::begin(home).unwrap();
            populate(&tx.stage, "new");
            let path = if staged { &tx.stage } else { home }.join(name);
            // Read and write sharing, but no FILE_SHARE_DELETE. Hold through Drop.
            let held = File::options().read(true).share_mode(3).open(path).unwrap();
            assert!(tx.publish(selection(), &old, Some(FLAGS)).is_err());
            assert_generation(home, "old", &old);
            drop(held);
            let retry = Transaction::begin(home).unwrap();
            let new = populate(&retry.stage, "new");
            retry.publish(selection(), &old, Some(FLAGS)).unwrap();
            assert_generation(home, "new", &new);
        }
    }
}

#[test]
fn retry_ignores_abandoned_private_staging_without_deleting_it() {
    let fixture = Home::new();
    let home = &fixture.0;
    let old = fs::read(home.join(MANIFEST)).unwrap();
    // Leave a private stage behind exactly as if the OS refused its cleanup.
    let abandoned = scratch(home).unwrap();
    populate(&abandoned.join("stage"), "abandoned");
    let retry = Transaction::begin(home).unwrap();
    let new = populate(&retry.stage, "new");
    retry.publish(selection(), &old, Some(FLAGS)).unwrap();
    assert_generation(home, "new", &new);
    assert_eq!(
        fs::read(abandoned.join("stage/mods/b.jar.disabled")).unwrap(),
        b"b abandoned"
    );
    assert!(abandoned.join("stage").join(MANIFEST).is_file());
}

#[test]
fn recovery_preserves_both_save_versions_and_player_settings_edited_after_interruption() {
    let fixture = Home::new();
    let home = &fixture.0;
    let original = fs::read(home.join(MANIFEST)).unwrap();
    let world = home.join("saves/Fixture");
    fs::create_dir_all(&world).unwrap();
    let save = world.join("level.dat");
    let previous = world.join("level.dat_old");
    let options = home.join("options.txt");
    fs::write(&save, b"before update").unwrap();
    fs::write(&options, b"renderDistance:12\n").unwrap();
    interrupt(home, 5);
    fs::rename(&save, &previous).unwrap();
    fs::write(&save, b"saved after interruption").unwrap();
    fs::write(&options, b"renderDistance:20\n").unwrap();
    for _ in 0..2 {
        ensure_ready(home).unwrap();
        assert_generation(home, "old", &original);
        assert_eq!(fs::read(&previous).unwrap(), b"before update");
        assert_eq!(fs::read(&save).unwrap(), b"saved after interruption");
        assert_eq!(fs::read(&options).unwrap(), b"renderDistance:20\n");
    }
}
