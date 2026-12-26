//! Server-owner decisions are independent of player permissions, launcher build
//! consent, remote configuration and ordinary panel sessions. Native engines
//! still require an explicit whole-process override until OS isolation is available.
mod identity;
mod store;

use crate::api;
use horizon_platform::server_files::mod_http::ModHttp;
use horizon_server_launch::{self as launch, config::Config};
use identity::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path, process::Command};
use store::{Delegate, State, Store};

const WARNING: &str = "Unrestricted execution gives the entire engine and all its mods the server account's access to files, credentials, programs and network. Web decisions only limit Horizon's own HTTP API.";
const RESTART: &str = "Restart the engine to apply changes to a running server.";
const REVIEW: &str = "Run \x60horizon-server permissions review\x60 in the server folder.";
const ENV: &str = "HORIZON_APPROVED_MOD_HTTP";
const NATIVE_RECORD: &str = "HORIZON_REVIEWED_NATIVE_RECORD";

fn digest(data: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn plain_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Decision {
    Allow,
    Deny,
}

#[derive(Serialize)]
struct Service {
    id: String,
    requester: String,
    host: String,
    local_hosts: bool,
    literal: bool,
    max_body_kib: u32,
    timeout_seconds: u32,
}

impl Service {
    fn scope(&self) -> &'static str {
        if self.local_hosts {
            "HTTP and HTTPS including private addresses"
        } else if self.literal {
            "HTTP and HTTPS to a literal IP address"
        } else {
            "HTTP and HTTPS to public addresses only"
        }
    }
}

struct Review {
    engine: Engine,
    requests: BTreeMap<String, Service>,
}

impl Review {
    fn inspect(dir: &Path, config: &Config, program: &Path) -> Result<Option<Self>, String> {
        // An explicit path to the ordinary engine beside the supervisor is still vanilla.
        let pinned = !config.engine.path.is_empty()
            && !launch::program(&Config::default(), dir)
                .ok()
                .and_then(|p| p.canonicalize().ok())
                .is_some_and(|p| program.canonicalize().is_ok_and(|v| p == v));
        let Some(engine) = Engine::inspect(program, pinned)? else {
            return Ok(None);
        };
        let mut requests = BTreeMap::new();
        config.mod_http.check()?;
        for (id, rule) in &config.mod_http.0 {
            if !engine.mods.contains(id) {
                continue;
            }
            for (local, hosts) in [(false, &rule.hosts), (true, &rule.local_hosts)] {
                for host in hosts {
                    let host = host.to_ascii_lowercase();
                    let literal = host.starts_with('[')
                        || host
                            .split(':')
                            .next()
                            .is_some_and(|s| s.parse::<std::net::Ipv4Addr>().is_ok());
                    let key = digest(
                        serde_json::to_vec(&(
                            "server-get-v1",
                            &engine.code,
                            id,
                            local,
                            &host,
                            rule.max_body_kib,
                            rule.timeout_seconds,
                        ))
                        .map_err(|e| e.to_string())?,
                    );
                    requests.insert(
                        key.clone(),
                        Service {
                            id: key,
                            requester: id.clone(),
                            host,
                            local_hosts: local,
                            literal,
                            max_body_kib: rule.max_body_kib,
                            timeout_seconds: rule.timeout_seconds,
                        },
                    );
                }
            }
        }
        Ok(Some(Self { engine, requests }))
    }

    fn selected(dir: &Path) -> Result<Option<Self>, String> {
        let config = Config::load(dir)?;
        let program = launch::program(&config, dir)?;
        Self::inspect(dir, &config, &program)
    }

    fn require_override(&self, state: &State) -> Result<(), String> {
        if state.unrestricted.as_ref() != Some(&self.engine.code) {
            return Err(format!(
                "Stopped before running an unapproved native or custom server engine. {REVIEW}"
            ));
        }
        Ok(())
    }

    fn approved(&self, state: &State) -> ModHttp {
        let mut rules = ModHttp::default();
        for req in self.requests.values() {
            if state.web.get(&req.id) != Some(&Decision::Allow) {
                continue;
            }
            let rule = rules.0.entry(req.requester.clone()).or_default();
            rule.max_body_kib = req.max_body_kib;
            rule.timeout_seconds = req.timeout_seconds;
            if req.local_hosts {
                rule.local_hosts.push(req.host.clone());
            } else {
                rule.hosts.push(req.host.clone());
            }
        }
        rules
    }

    fn print(&self, state: &State) {
        let status = if self.require_override(state).is_ok() {
            "unrestricted"
        } else {
            "blocked"
        };
        println!(
            "Server engine ({status}) {}\nNative group {:?}\n{WARNING}",
            self.engine.code, self.engine.mods
        );
        println!(
            "Only after reviewing all code, the owner can run \x60horizon-server permissions unrestricted {} --accept-risk\x60.",
            self.engine.code
        );
        for request in self.requests.values() {
            println!(
                "{}  {}  {}  GET {} ({}, {} KiB, {} s)",
                request.id,
                state.status(&request.id),
                request.requester,
                request.host,
                request.scope(),
                request.max_body_kib,
                request.timeout_seconds
            );
        }
        for (name, grant) in &state.delegates {
            println!("Reviewer {name}  {}", grant.service);
        }
    }
}

/// Called before engine probes, before world preparation and on every new engine selection.
pub fn check(dir: &Path, config: &Config, program: &Path) -> Result<(), String> {
    reviewed_record(dir, config, program).map(|_| ())
}

pub fn reviewed_record(
    dir: &Path,
    config: &Config,
    program: &Path,
) -> Result<Option<String>, String> {
    if let Some(review) = Review::inspect(dir, config, program)? {
        review.require_override(&Store::open(dir)?.state)?;
        return Ok(review.engine.record_digest);
    }
    Ok(None)
}

/// Re-read the selected inputs after taking the runtime leases. Pass only the approved
/// GET destinations to this engine. An exported server carries no host approvals.
pub fn prepare(dir: &Path, program: &Path, command: &mut Command) -> Result<(), String> {
    command
        .env_remove(ENV)
        .env_remove(NATIVE_RECORD)
        .env_remove("HORIZON_CLIENT_WEB_GRANTS")
        .env_remove("HORIZON_CLIENT_WEB_REVIEW");
    let config = Config::load(dir)?;
    if let Some(review) = Review::inspect(dir, &config, program)? {
        let store = Store::open(dir)?;
        review.require_override(&store.state)?;
        if let Some(hash) = &review.engine.record_digest {
            command.env(NATIVE_RECORD, hash);
        }
        let rules = review.approved(&store.state);
        if review
            .requests
            .keys()
            .any(|key| !store.state.web.contains_key(key))
        {
            eprintln!("Horizon: optional mod web requests are blocked pending review. {REVIEW}");
        }
        if !rules.is_default() {
            let text = serde_json::to_string(&rules).map_err(|e| e.to_string())?;
            if text.len() <= 24 * 1024 {
                command.env(ENV, text);
            } else {
                eprintln!(
                    "Horizon: too many approved web destinations. Web access remains disabled."
                );
            }
        }
    }
    Ok(())
}

impl State {
    fn status(&self, id: &str) -> &'static str {
        match self.web.get(id) {
            None => "pending",
            Some(Decision::Allow) => "allowed",
            Some(Decision::Deny) => "denied",
        }
    }

    fn decide(&mut self, review: &Review, action: &str, id: &str) -> Result<(), String> {
        if !review.requests.contains_key(id) {
            return Err(format!("The request changed or no longer exists. {REVIEW}"));
        }
        match action {
            "allow" => {
                self.web.insert(id.to_owned(), Decision::Allow);
            }
            "deny" => {
                self.web.insert(id.to_owned(), Decision::Deny);
            }
            "revoke" => {
                self.web.remove(id);
            }
            _ => return Err("Choose allow, deny or revoke".into()),
        }
        Ok(())
    }

    fn delegate(&mut self, review: &Review, name: &str, id: &str) -> Result<String, String> {
        if !plain_name(name) || !review.requests.contains_key(id) {
            return Err("Choose a reviewer name (1–64 letters, digits, hyphens or underscores) and a current request ID".into());
        }
        let key = format!("{}{}", api::random_token(), api::random_token());
        self.delegates.insert(
            name.to_owned(),
            Delegate {
                service: id.to_owned(),
                key_hash: digest(&key),
            },
        );
        Ok(key)
    }
}

pub fn command(dir: &Path, args: &[String]) -> Result<(), String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut store = Store::open(dir)?;
    match args.as_slice() {
        ["block"] => store.state.unrestricted = None,
        ["withdraw", name] => {
            if store.state.delegates.remove(*name).is_none() {
                return Err("No reviewer by that name".into());
            }
            store.save()?;
            println!("Reviewer access removed. Existing decisions are unchanged.");
            return Ok(());
        }
        _ => {
            let Some(review) = Review::selected(dir)? else {
                if args.is_empty() || args == ["review"] {
                    println!("The selected engine has no native requests.");
                    return Ok(());
                }
                return Err("No native requests for the selected engine".into());
            };
            match args.as_slice() {
                [] | ["review"] => {
                    review.print(&store.state);
                    return Ok(());
                }
                ["allow" | "deny" | "revoke", id] => store.state.decide(&review, args[0], id)?,
                ["delegate", name, id] => {
                    let key = store.state.delegate(&review, name, id)?;
                    store.save()?;
                    println!(
                        "Private panel review key for {name} (one service only). Keep it private.\n{key}"
                    );
                    return Ok(());
                }
                ["unrestricted", code, "--accept-risk"] if *code == review.engine.code => {
                    eprintln!("{WARNING}");
                    store.state.unrestricted = Some(review.engine.code);
                }
                _ => {
                    return Err(format!(
                        "Use a current request ID or engine fingerprint from review. {REVIEW}"
                    ));
                }
            }
        }
    }
    store.save()?;
    println!("Server permission saved. {RESTART}");
    Ok(())
}

/// The trusted local web panel requires a separate, revocable key for one destination.
/// It cannot issue new keys or authorize unrestricted code.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PanelRequest {
    key: String,
    action: String,
    id: Option<String>,
}

fn authorized<'a>(state: &'a State, key: &str) -> Result<&'a str, String> {
    let hash = digest(key);
    state
        .delegates
        .values()
        .find(|v| api::same_token(&v.key_hash, &hash))
        .map(|v| v.service.as_str())
        .ok_or_else(|| "This review key is invalid or revoked".to_owned())
}

fn panel_decision(
    store: &mut Store,
    review: &Review,
    request: &PanelRequest,
) -> Result<serde_json::Value, String> {
    let id = authorized(&store.state, &request.key)?.to_owned();
    let service = review
        .requests
        .get(&id)
        .ok_or("This request changed. Ask the owner for a new review key.")?;
    if request.action != "review" {
        if request.id.as_ref() != Some(&id) {
            return Err("That service is outside this review key's scope".into());
        }
        store.state.decide(review, &request.action, &id)?;
        store.save()?;
    }
    Ok(serde_json::json!({
        "service": service,
        "scope": service.scope(),
        "status": store.state.status(&id),
        "group": review.engine.mods,
        "warning": WARNING,
    }))
}

pub fn panel(dir: &Path, body: &[u8]) -> Result<serde_json::Value, String> {
    let request: PanelRequest =
        serde_json::from_slice(body).map_err(|_| "Invalid review request")?;
    let mut store = Store::open(dir).map_err(|_| "The review service is unavailable")?;
    authorized(&store.state, &request.key)?;
    let review = Review::selected(dir)
        .ok()
        .flatten()
        .ok_or("No current review for this server")?;
    panel_decision(&mut store, &review, &request)
}

#[cfg(test)]
mod tests;
