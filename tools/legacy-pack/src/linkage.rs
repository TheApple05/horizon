//! Audit the pinned Forge mod's constant pool without executing bytecode.
//! A declaration match does not prove that a call is reachable or runnable.
use crate::{combat::CLIENT_HASH, crops::MOD_HASH, forge::Methods, verified::Verified};
use horizon_native_java::{ClassFile, MethodRef};
use noak::reader::{Class, cpool::Item};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

type References = BTreeMap<(String, String, String), Vec<String>>;

fn references(bytes: &[u8], caller: &str, out: &mut References) -> Result<(), String> {
    let error = |e: noak::error::DecodeError| format!("{caller}: {e}");
    let class = Class::new(bytes).map_err(error)?;
    let pool = class.pool();
    for item in pool.iter() {
        let (owner, signature) = match item {
            Item::MethodRef(m) => (m.class, m.name_and_type),
            Item::InterfaceMethodRef(m) => (m.class, m.name_and_type),
            _ => continue,
        };
        let owner = pool
            .get(pool.get(owner).map_err(error)?.name)
            .map_err(error)?
            .content
            .to_str()
            .ok_or("unsupported modified UTF-8 symbol")?
            .to_owned();
        if !owner.starts_with("net/minecraft/") && !owner.starts_with("net/minecraftforge/") {
            continue;
        }
        let sig = pool.get(signature).map_err(error)?;
        let name = pool
            .get(sig.name)
            .map_err(error)?
            .content
            .to_str()
            .ok_or("unsupported modified UTF-8 symbol")?
            .to_owned();
        let desc = pool
            .get(sig.descriptor)
            .map_err(error)?
            .content
            .to_str()
            .ok_or("unsupported modified UTF-8 symbol")?
            .to_owned();
        let callers = out.entry((owner, name, desc)).or_default();
        if callers.last().is_none_or(|previous| previous != caller) {
            callers.push(caller.into());
        }
    }
    Ok(())
}

struct Client {
    jar: Verified,
    names: HashSet<String>,
    parsed: HashMap<String, ClassFile>,
    index: Methods,
}

fn symbol(r: &MethodRef) -> String {
    format!("{}.{}{}", r.owner, r.name, r.descriptor)
}

impl Client {
    fn find(&mut self, r: &MethodRef) -> Result<(&'static str, Option<MethodRef>), String> {
        if r.owner.starts_with("net/minecraftforge/") {
            return Ok(("forge_api", None));
        }
        let Some(first) = self.index.client_owner(&r.owner) else {
            return Ok(("unmapped_owner", None));
        };
        let mut owner = first.to_owned();
        // Walk the class chain, collecting interface roots separately. Multiple
        // plausible interface declarations require JVM dispatch rules.
        let mut interfaces = Vec::new();
        let mut visited = HashSet::new();
        let mut found = None;
        let mut interface = false;
        loop {
            if self.names.contains(&owner) && visited.insert(owner.clone()) {
                let class = match self.parsed.entry(owner.clone()) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert(self.jar.parsed(&owner)?)
                    }
                };
                if let Some(target) = self.index.declaration(&owner, r)
                    && class.method(&target.name, &target.descriptor).is_some()
                {
                    if !interface {
                        return Ok((
                            if owner == first {
                                "direct"
                            } else {
                                "superclass"
                            },
                            Some(target),
                        ));
                    }
                    if found.replace(target).is_some() {
                        return Ok(("multiple_interfaces", None));
                    }
                }
                if r.name == "<init>" {
                    break;
                }
                interfaces.extend(class.interface_names());
                if !interface {
                    owner = class.super_name.clone();
                    continue;
                }
            }
            if let Some(next) = interfaces.pop() {
                interface = true;
                owner = next;
            } else {
                break;
            }
        }
        Ok((
            if found.is_some() {
                "interface"
            } else {
                "no_declaration"
            },
            found,
        ))
    }
}

pub fn report(game: &Path, mcp: &Path, jar: &Path) -> Result<Value, String> {
    let mut module = Verified::open(jar, MOD_HASH, "Modrinth Chaos Awakens 1.16.5-0.12.1.1")?;
    let game = Verified::open(game, CLIENT_HASH, "Minecraft 1.16.5 client")?;
    let mut client = Client {
        names: game.classes()?.into_iter().collect(),
        jar: game,
        parsed: HashMap::new(),
        index: Methods::load(mcp)?,
    };
    let mut classes = module.classes()?;
    classes.sort_unstable();
    let mut refs = References::new();
    for name in &classes {
        references(&module.entry(&format!("{name}.class"))?, name, &mut refs)?;
    }
    let mut counts = BTreeMap::new();
    let mut items = Vec::new();
    for ((owner, name, descriptor), callers) in refs {
        let r = MethodRef {
            owner,
            name,
            descriptor,
        };
        let (status, target) = client.find(&r)?;
        *counts.entry(status).or_insert(0usize) += 1;
        items.push(json!({"reference":symbol(&r),"status":status,
            "declaration":target.as_ref().map(symbol),"referencing_classes":callers.len(),
            "first_class":callers[0]}));
    }
    Ok(
        json!({"minecraft":"1.16.5","client_sha256":CLIENT_HASH,"mod_sha256":MOD_HASH,
        "scope":"constant_pool_minecraft_and_forge_only","executed":false,
        "classes":classes.len(),"distinct_references":items.len(),"counts":counts,"methods":items}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_class_is_an_error_not_a_zero_reference_report() {
        let mut refs = References::new();
        assert!(references(&[0xca, 0xfe, 0xba, 0xbe], "truncated", &mut refs).is_err());
    }
}
