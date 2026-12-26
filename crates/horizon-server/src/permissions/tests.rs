use super::*;
use serde_json::json;
use std::path::PathBuf;

thread_local! {
    pub(super) static PROFILE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

struct Fixture {
    root: PathBuf,
    server: PathBuf,
    export: PathBuf,
    program: PathBuf,
    config: Config,
}

impl Fixture {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("horizon-permissions-{}", api::random_token()));
        let server = root.join("server");
        let export = root.join("export");
        fs::create_dir_all(&server).unwrap();
        fs::create_dir_all(&export).unwrap();
        let program = export.join("engine");
        fs::write(&program, b"mock engine").unwrap();
        fs::write(export.join("helper.so"), b"helper").unwrap();
        fs::write(export.join("audit.dll"), b"code").unwrap();
        fs::write(
            export.join("native-mods.json"),
            json!({
                "mods":[{"id":"audit","version":"1.0"},{"id":"maps","version":"1.0"}],
                "libraries":[{"mod":"audit","file":"audit.dll","sha256":digest(b"code")}]
            })
            .to_string(),
        )
        .unwrap();
        let mut config = Config::default();
        config.engine.path = program.to_str().unwrap().to_owned();
        config.mod_http = serde_json::from_value(json!({
            "audit":{"hosts":["api.example.com","other.example.com:8443","api.example.com"],"local_hosts":["api.example.com"]},
            "maps":{"hosts":["api.example.com"]},
            "absent":{"hosts":["api.example.com"]},
        })).unwrap();
        fs::write(
            server.join(launch::config::FILE),
            toml::to_string(&config).unwrap(),
        )
        .unwrap();
        PROFILE.set(Some(root.clone()));
        Self {
            root,
            server,
            export,
            program,
            config,
        }
    }

    fn review(&self) -> Review {
        Review::inspect(&self.config, &self.program).unwrap()
    }

    fn store(&self) -> Store {
        Store::open(&self.server).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        PROFILE.set(None);
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn service(review: &Review) -> String {
    review
        .requests
        .values()
        .find(|req| req.requester == "audit" && !req.local_hosts && req.host == "api.example.com")
        .unwrap()
        .id
        .clone()
}

#[test]
fn required_override_tracks_engine_and_shared_code_but_not_world_data() {
    let f = Fixture::new();
    let mut state = State::default();
    let reviewed = f.review();
    assert!(reviewed.require_override(&state).is_err());
    state.unrestricted = Some(reviewed.engine.code.clone());
    state
        .decide(&reviewed, "allow", &service(&reviewed))
        .unwrap();
    fs::write(f.server.join("tiles"), b"ordinary save").unwrap();
    f.review().require_override(&state).unwrap();
    fs::write(f.export.join("helper.so"), b"new helper").unwrap();
    let new = f.review();
    assert!(new.require_override(&state).is_err());
    assert!(new.approved(&state).is_default());
    fs::write(f.export.join("helper.so"), b"helper").unwrap();
    fs::write(&f.program, b"different executable").unwrap();
    assert!(f.review().require_override(&state).is_err());
    fs::write(&f.program, b"mock engine").unwrap();
    let path = f.export.join("native-mods.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["mods"][1]["id"] = json!("different");
    fs::write(path, record.to_string()).unwrap();
    assert!(f.review().require_override(&state).is_err());
    fs::write(f.export.join("audit.dll"), b"replaced library").unwrap();
    assert!(Review::inspect(&f.config, &f.program).is_err());
}

#[test]
fn default_resolution_and_missing_records_do_not_establish_trust() {
    let f = Fixture::new();
    let before = f.review();
    fs::remove_file(f.export.join("native-mods.json")).unwrap();
    let auto = Review::inspect(&Config::default(), &f.program).unwrap();
    assert!(f.review().requests.is_empty());
    assert_eq!(auto.engine.code, f.review().engine.code);
    assert_ne!(before.engine.code, auto.engine.code);
    assert!(auto.require_override(&State::default()).is_err());
    command(
        &f.server,
        &[
            "unrestricted".into(),
            auto.engine.code,
            "--accept-risk".into(),
        ],
    )
    .unwrap();
    check(&f.server, &Config::default(), &f.program).unwrap();
    fs::write(&f.program, b"different engine").unwrap();
    assert!(check(&f.server, &Config::default(), &f.program).is_err());
}

#[test]
fn only_reviewed_servers_continue_on_verified_unmodified_updates() {
    let f = Fixture::new();
    let stock = f.root.join("stock");
    fs::create_dir(&stock).unwrap();
    let program = stock.join("engine");
    fs::write(&program, "new release").unwrap();
    verified_update(&f.server, &program).unwrap();
    assert!(check(&f.server, &Config::default(), &program).is_err());
    command(
        &f.server,
        &[
            "unrestricted".into(),
            f.review().engine.code,
            "--accept-risk".into(),
        ],
    )
    .unwrap();
    verified_update(&f.server, &f.program).unwrap();
    assert!(f.store().state.verified_updates.is_empty());
    verified_update(&f.server, &program).unwrap();
    check(&f.server, &Config::default(), &program).unwrap();
    fs::write(stock.join("addon.dll"), "new code").unwrap();
    assert!(check(&f.server, &Config::default(), &program).is_err());
    fs::remove_file(stock.join("addon.dll")).unwrap();
    command(&f.server, &["block".into()]).unwrap();
    assert!(check(&f.server, &Config::default(), &program).is_err());
}

#[test]
fn sdk_library_rows_supply_mod_identities_without_a_top_level_list() {
    let f = Fixture::new();
    let path = f.export.join("native-mods.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record.as_object_mut().unwrap().remove("mods");
    fs::write(&path, record.to_string()).unwrap();
    let review = f.review();
    assert!(review.engine.mods.contains("audit"));
    assert_eq!(review.requests.len(), 3);
    assert!(review.requests.values().all(|req| req.requester == "audit"));
    record["mods"] = json!([{"id":"maps"}]);
    fs::write(path, record.to_string()).unwrap();
    assert!(Engine::inspect(&f.program).is_err());
}

#[test]
fn only_the_last_two_approvals_survive_for_rollback_and_block_clears_both() {
    let f = Fixture::new();
    for code in ["first", "second", "third", "third"] {
        fs::write(&f.program, code).unwrap();
        command(
            &f.server,
            &[
                "unrestricted".into(),
                f.review().engine.code,
                "--accept-risk".into(),
            ],
        )
        .unwrap();
    }
    for (code, allowed) in [("first", false), ("second", true), ("third", true)] {
        fs::write(&f.program, code).unwrap();
        assert_eq!(check(&f.server, &f.config, &f.program).is_ok(), allowed);
    }
    command(&f.server, &["block".into()]).unwrap();
    for code in ["second", "third"] {
        fs::write(&f.program, code).unwrap();
        assert!(check(&f.server, &f.config, &f.program).is_err());
    }
}

#[test]
fn oversized_approval_leaves_the_previous_policy_and_decision_intact() {
    let mut f = Fixture::new();
    f.config.mod_http.0.get_mut("audit").unwrap().hosts = (0..400)
        .map(|i| format!("host-{i}.{}.example.com", "a".repeat(52)))
        .collect();
    let review = f.review();
    let mut state = State::default();
    for key in review.requests.keys() {
        state.decide(&review, "deny", key).unwrap();
        let before = review.policy(&state).unwrap();
        if let Err(error) = state.decide(&review, "allow", key) {
            assert!(error.contains("24 KiB"));
            assert_eq!(state.status(key), "denied");
            assert!(before.is_some());
            assert_eq!(review.policy(&state).unwrap(), before);
            return;
        }
    }
    panic!("test destinations did not reach the handoff limit");
}

#[test]
fn a_service_grant_does_not_expand_to_another_mod_host_or_local_address() {
    let mut f = Fixture::new();
    let review = f.review();
    assert_eq!(review.requests.len(), 4);
    let mut state = State::default();
    let id = service(&review);
    assert!(review.approved(&state).is_default());
    state.decide(&review, "allow", &id).unwrap();
    let rules = review.approved(&state);
    let audit = rules.rule("audit").unwrap();
    let target = audit.allow("https://api.example.com/path").unwrap();
    assert!(target.may_dial("8.8.8.8".parse().unwrap()));
    assert!(!target.may_dial("127.0.0.1".parse().unwrap()));
    assert!(audit.allow("https://api.example.com:8443").is_err());
    assert!(audit.allow("https://other.example.com:8443").is_err());
    assert!(rules.rule("maps").is_none());
    f.config.mod_http.0.get_mut("audit").unwrap().max_body_kib = 512;
    assert!(f.review().approved(&state).is_default());
    state.decide(&review, "revoke", &id).unwrap();
    assert!(review.approved(&state).is_default());
    state.decide(&review, "deny", &id).unwrap();
    assert_eq!(state.status(&id), "denied");
}

#[test]
fn one_reviewer_one_service_and_revocation_applies_to_an_open_session() {
    let f = Fixture::new();
    let review = f.review();
    let id = service(&review);
    let mut store = f.store();
    let key = store.state.delegate(&review, "alex", &id).unwrap();
    store.save().unwrap();
    drop(store);
    let decide = |key: &str, action: &str, id: &str| {
        let request = json!({"key":key, "action":action, "id":id});
        panel(&f.server, request.to_string().as_bytes())
    };
    let other = review.requests.keys().find(|k| *k != &id).unwrap();
    assert!(decide(&api::random_token(), "allow", &id).is_err());
    assert!(decide(&key, "allow", other).is_err());
    assert!(decide(&key, "unrestricted", &id).is_err());
    assert!(f.store().state.unrestricted.is_none());
    assert_eq!(decide(&key, "review", &id).unwrap()["status"], "pending");
    assert_eq!(decide(&key, "allow", &id).unwrap()["status"], "allowed");
    command(&f.server, &["withdraw".into(), "alex".into()]).unwrap();
    assert!(decide(&key, "deny", &id).is_err());
    assert_eq!(f.store().state.status(&id), "allowed");
}

#[test]
fn owner_must_approve_before_probe_and_only_current_grants_reach_a_restart() {
    let f = Fixture::new();
    let review = f.review();
    let id = service(&review);
    let owner = |args: &[&str]| {
        command(
            &f.server,
            &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    };
    let start = || {
        let mut cmd = Command::new(&f.program);
        // Stale launch state must be discarded, including client-only approvals.
        cmd.env(ENV, "stale")
            .env("HORIZON_CLIENT_WEB_GRANTS", "stale")
            .env("HORIZON_CLIENT_WEB_REVIEW", "stale");
        assert!(prepare(&f.server, &f.program, &mut cmd)?);
        let value = |name: &str| {
            cmd.get_envs()
                .find(|(k, _)| *k == name)
                .and_then(|(_, v)| v)
        };
        assert!(value("HORIZON_CLIENT_WEB_GRANTS").is_none());
        assert!(value("HORIZON_CLIENT_WEB_REVIEW").is_none());
        Ok::<_, String>(
            value(ENV).map(|text| serde_json::from_str::<ModHttp>(text.to_str().unwrap()).unwrap()),
        )
    };
    owner(&["allow", &id]).unwrap();
    assert!(reviewed_record(&f.server, &f.config, &f.program).is_err());
    assert!(start().is_err());
    assert!(owner(&["unrestricted", &review.engine.code]).is_err());
    assert!(owner(&["unrestricted", "different", "--accept-risk"]).is_err());
    owner(&["unrestricted", &review.engine.code, "--accept-risk"]).unwrap();
    let rules = start().unwrap().unwrap();
    assert_eq!(rules.0.len(), 1);
    assert_eq!(rules.0["audit"].hosts, ["api.example.com"]);
    assert!(rules.0["audit"].local_hosts.is_empty());
    owner(&["revoke", &id]).unwrap();
    assert!(start().unwrap().is_none());
    owner(&["block"]).unwrap();
    assert!(start().is_err());
}

#[test]
fn host_permissions_are_not_imported_from_an_export_or_copied_server() {
    let f = Fixture::new();
    let review = f.review();
    let mut store = f.store();
    store.state.unrestricted = Some(review.engine.code.clone());
    store
        .state
        .decide(&review, "allow", &service(&review))
        .unwrap();
    store.save().unwrap();
    drop(store);
    assert_eq!(fs::read_dir(&f.server).unwrap().count(), 1);
    let other = f.root.join("second-server");
    fs::create_dir(&other).unwrap();
    fs::copy(
        f.server.join(launch::config::FILE),
        other.join(launch::config::FILE),
    )
    .unwrap();
    // Even copying a valid decision file into the restored server tree cannot import approvals.
    let source = fs::read_dir(f.root.join(".horizon-server-permissions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .unwrap();
    fs::copy(source, other.join("permissions.json")).unwrap();
    assert!(check(&other, &f.config, &f.program).is_err());
    let fresh = Store::open(&other).unwrap();
    assert!(review.require_override(&fresh.state).is_err());
    assert!(review.approved(&fresh.state).is_default());
    assert!(Store::at(&other.join("untrusted"), &other).is_err());
}

/// A test's owner profile outlives the supervised child and is reset even on panic.
#[cfg(unix)]
pub(crate) struct FixtureOwner(Option<PathBuf>);

#[cfg(unix)]
impl Drop for FixtureOwner {
    fn drop(&mut self) {
        PROFILE.set(self.0.take());
    }
}

/// The only executables approved are the exact synthetic builds the test wrote.
/// Keep the old grant when testing a switch, as a real server does for rollback.
#[cfg(unix)]
pub(crate) fn approve_fixture_engines(
    profile: &Path,
    server: &Path,
    programs: &[PathBuf],
) -> FixtureOwner {
    let owner = FixtureOwner(PROFILE.replace(Some(profile.canonicalize().unwrap())));
    let mut store = Store::open(server).unwrap();
    for program in programs {
        let code = Engine::inspect(program).unwrap().code;
        store.state.previous = store.state.unrestricted.replace(code);
    }
    store.save().unwrap();
    owner
}
