//! Link SRG calls from a 1.16.5 Forge mod to the user's vanilla client.
//! This is the TSRG v1 format from MCPConfig, before Forge's TSRG2 transition.
use crate::verified::Verified;
use horizon_native_java::MethodRef;
use std::{collections::HashMap, path::Path};

const CONFIG_HASH: &str = "80216a0f4ae79d81a5e11ceccaa97582a1f6a2cf079b7703b88a99a26547b342";

pub struct Methods {
    methods: HashMap<MethodRef, MethodRef>,
    short: HashMap<String, String>,
    named: HashMap<String, String>,
}

fn remap(descriptor: &str, classes: &HashMap<String, String>) -> Result<String, String> {
    let mut tail = descriptor;
    let mut mapped = String::new();
    while let Some((start, object)) = tail.split_once('L') {
        let (name, rest) = object.split_once(';').ok_or("bad object type")?;
        mapped.push_str(start);
        mapped.push('L');
        mapped.push_str(classes.get(name).map(String::as_str).unwrap_or(name));
        mapped.push(';');
        tail = rest;
    }
    mapped.push_str(tail);
    Ok(mapped)
}

impl Methods {
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut archive = Verified::open(path, CONFIG_HASH, "1.16.5 MCPConfig")?;
        let data = archive.entry("config/joined.tsrg")?;
        Self::parse(std::str::from_utf8(&data).map_err(|e| e.to_string())?)
    }

    fn parse(tsrg: &str) -> Result<Self, String> {
        // A descriptor may refer to classes that appear later in the mapping.
        let mut classes = HashMap::new();
        let mut reverse = HashMap::new();
        for line in tsrg.lines().filter(|l| !l.starts_with('\t')) {
            let (short, named) = line.split_once(' ').ok_or("invalid TSRG owner")?;
            if classes.insert(short.to_owned(), named.to_owned()).is_some()
                || reverse.insert(named.to_owned(), short.to_owned()).is_some()
            {
                return Err(format!("duplicate class {short}"));
            }
        }
        let mut methods = HashMap::new();
        let mut owner = None;
        for line in tsrg.lines() {
            if !line.starts_with('\t') {
                owner = line.split_once(' ');
                continue;
            }
            let (short, named) = owner.ok_or("missing TSRG owner")?;
            let mut parts = line.split_ascii_whitespace();
            let method = parts.next().ok_or("empty member")?;
            let descriptor = parts.next().ok_or("missing member name")?;
            if !descriptor.starts_with('(') {
                continue;
            } // field
            let srg = parts.next().ok_or("missing SRG method name")?;
            let mapped = remap(descriptor, &classes)?;
            let from = MethodRef {
                owner: named.into(),
                name: srg.into(),
                descriptor: mapped,
            };
            let to = MethodRef {
                owner: short.into(),
                name: method.into(),
                descriptor: descriptor.into(),
            };
            if methods.insert(from, to).is_some() {
                return Err(format!("ambiguous SRG method {named}.{srg}"));
            }
        }
        Ok(Self {
            methods,
            short: reverse,
            named: classes,
        })
    }

    pub fn resolve(&self, method: &MethodRef) -> Option<&MethodRef> {
        self.methods.get(method)
    }

    pub fn client_owner(&self, owner: &str) -> Option<&str> {
        self.short.get(owner).map(String::as_str)
    }

    pub fn declaration(&self, short: &str, reference: &MethodRef) -> Option<MethodRef> {
        let owner = self.named.get(short)?.clone();
        let named = MethodRef {
            owner,
            ..reference.clone()
        };
        if let Some(target) = self.resolve(&named) {
            return Some(target.clone());
        }
        // Constructors and ordinary methods with stable names can be absent
        // from TSRG. Their parameter types still use the runtime namespace.
        if reference.name.starts_with("func_") || reference.name == "<clinit>" {
            return None;
        }
        Some(MethodRef {
            owner: short.into(),
            name: reference.name.clone(),
            descriptor: remap(&reference.descriptor, &self.short).ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn descriptor_includes_arrays_nested_classes_and_return_type() {
        let methods = Methods::parse(
            "a pack/Block\n\tb ([Lc;Ljava/lang/String;)La; run\n\tb (F)F run\nc pack/Type$Data\n",
        )
        .unwrap();
        let mut request = MethodRef {
            owner: "pack/Block".into(),
            name: "run".into(),
            descriptor: "([Lpack/Type$Data;Ljava/lang/String;)Lpack/Block;".into(),
        };
        let found = methods.resolve(&request).unwrap();
        assert_eq!(
            (
                found.owner.as_str(),
                found.name.as_str(),
                found.descriptor.as_str()
            ),
            ("a", "b", "([Lc;Ljava/lang/String;)La;")
        );
        request.descriptor = "(F)D".into();
        assert!(methods.resolve(&request).is_none());
        request.descriptor = "(F)F".into();
        assert!(methods.resolve(&request).is_some());
        request.owner = "pack/Subclass".into();
        assert_eq!(methods.declaration("a", &request).unwrap().name, "b");
        request.name = "<init>".into();
        request.descriptor = "([Lpack/Type$Data;)V".into();
        assert_eq!(
            methods.declaration("a", &request).unwrap().descriptor,
            "([Lc;)V"
        );
    }
    #[test]
    fn ambiguous_signatures_are_errors() {
        assert!(Methods::parse("a pack/A\n\tb (F)F run\n\tc (F)F run\n").is_err());
    }
}
