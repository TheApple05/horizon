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
    fn inspect(config: &Config, program: &Path) -> Result<Self, String> {
        // Neither a path discovered by the resolver nor the absence of a mod
        // record establishes that an executable came from a verified release.
        let engine = Engine::inspect(program)?;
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
        Ok(Self { engine, requests })
    }

    fn selected(dir: &Path) -> Result<Self, String> {
        let config = Config::load(dir)?;
        let program = launch::program(&config, dir)?;
        Self::inspect(&config, &program)
    }

    fn require_override(&self, state: &State) -> Result<(), String> {
        if state.unrestricted.as_ref() != Some(&self.engine.code)
            && state.previous.as_ref() != Some(&self.engine.code)
            && !state.verified_updates.contains(&self.engine.code)
        {
            return Err(format!(
                "Stopped before running an unapproved server engine. {REVIEW}"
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

    fn policy(&self, state: &State) -> Result<Option<String>, String> {
        let rules = self.approved(state);
        if rules.is_default() {
            return Ok(None);
        }
        let text = serde_json::to_string(&rules).map_err(|e| e.to_string())?;
        if text.len() > 24 * 1024 {
            return Err("Approved web destinations would exceed the 24 KiB limit. Revoke an unused destination first.".into());
        }
        Ok(Some(text))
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

/// Called only inside the verified updater's fresh extraction, before publication.
/// An update may carry on an approved stock installation, never authorize a mod
/// record, restore a blocked server or take a program from PATH.
pub(crate) fn verified_update(dir: &Path, program: &Path) -> Result<(), String> {
    let engine = Engine::inspect(program)?;
    if engine.record_digest.is_some() {
        return Ok(());
    }
    let mut store = Store::open(dir)?;
    if store.state.unrestricted.is_some() {
        store.state.verified_updates.insert(engine.code);
        store.save()?;
    }
    Ok(())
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
    let review = Review::inspect(config, program)?;
    review.require_override(&Store::open(dir)?.state)?;
    Ok(review.engine.record_digest)
}

/// Re-read the selected inputs after taking the runtime leases. Pass only the approved
/// GET destinations to this engine. An exported server carries no host approvals.
pub fn prepare(dir: &Path, program: &Path, command: &mut Command) -> Result<bool, String> {
    command
        .env_remove(ENV)
        .env_remove(NATIVE_RECORD)
        .env_remove("HORIZON_CLIENT_WEB_GRANTS")
        .env_remove("HORIZON_CLIENT_WEB_REVIEW");
    let config = Config::load(dir)?;
    let review = Review::inspect(&config, program)?;
    let store = Store::open(dir)?;
    review.require_override(&store.state)?;
    if let Some(hash) = &review.engine.record_digest {
        command.env(NATIVE_RECORD, hash);
    }
    if review
        .requests
        .keys()
        .any(|key| !store.state.web.contains_key(key))
    {
        eprintln!("Horizon: optional mod web requests are blocked pending review. {REVIEW}");
    }
    if let Some(text) = review.policy(&store.state)? {
        command.env(ENV, text);
    }
    // Even an empty approved set needs a compatible reader when the original
    // file contains requests. Older engines read the whole file themselves.
    Ok(!config.mod_http.is_default())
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
                let previous = self.web.insert(id.to_owned(), Decision::Allow);
                if let Err(error) = review.policy(self) {
                    if let Some(old) = previous {
                        self.web.insert(id.to_owned(), old);
                    } else {
                        self.web.remove(id);
                    }
                    return Err(error);
                }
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
        ["block"] => {
            store.state.unrestricted = None;
            store.state.previous = None;
            store.state.verified_updates.clear();
        }
        ["withdraw", name] => {
            if store.state.delegates.remove(*name).is_none() {
                return Err("No reviewer by that name".into());
            }
            store.save()?;
            println!("Reviewer access removed. Existing decisions are unchanged.");
            return Ok(());
        }
        _ => {
            let review = Review::selected(dir)?;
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
                    // An unattended rollback may need the last reviewed release.
                    if store.state.unrestricted.as_ref() != Some(&review.engine.code) {
                        store.state.previous = store.state.unrestricted.replace(review.engine.code);
                    }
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
        .ok_or("No current review for this server")?;
    panel_decision(&mut store, &review, &request)
}

#[cfg(test)]
pub(crate) mod tests;
