//! Follow an actual Forge call from a mob controller into two nested 1.16.5
//! methods without implementing either angle calculation in Rust.
use crate::{
    combat::{CLIENT_HASH, bits},
    crops::MOD_HASH,
    forge::Methods,
    verified::{Verified, bounded_read},
};
use horizon_native_java::{Host, MethodRef, NativeError, NativeJar, Value};
use serde_json::json;
use std::{collections::HashSet, fs::File, path::Path};

const CONTROLLER: &str =
    "io/github/chaosawakens/common/entity/ai/controllers/body/base/SmoothBodyController";

struct Strict;
impl Host for Strict {
    fn invoke(&mut self, m: &MethodRef, _: &[Value]) -> Result<Value, NativeError> {
        Err(NativeError::UnknownHostCall(m.clone()))
    }
}

struct Linked<'a> {
    index: &'a Methods,
    math: NativeJar,
    calls: usize,
}

impl Host for Linked<'_> {
    fn invoke(&mut self, reference: &MethodRef, args: &[Value]) -> Result<Value, NativeError> {
        let target = self
            .index
            .resolve(reference)
            .ok_or_else(|| NativeError::UnknownHostCall(reference.clone()))?;
        // This host currently has one audited pure entry point. A successful
        // symbol lookup alone is not permission to execute arbitrary bytecode.
        if target.owner != "afm" || target.name != "c" || target.descriptor != "(FF)F" {
            return Err(NativeError::UnknownHostCall(reference.clone()));
        }
        self.calls += 1;
        self.math.invoke_method_with_args(
            &target.owner,
            &target.name,
            &target.descriptor,
            None,
            args,
            &mut Strict,
        )
    }
}

pub fn verify(
    game: &Path,
    mcp: &Path,
    jar: &Path,
    reference: &Path,
) -> Result<serde_json::Value, String> {
    let controller = Verified::open(jar, MOD_HASH, "Modrinth Chaos Awakens 1.16.5-0.12.1.1")?
        .class(CONTROLLER)?;
    let index = Methods::load(mcp)?;
    let mut math = Verified::open(game, CLIENT_HASH, "Minecraft 1.16.5 client")?.parsed("afm")?;
    // Both verified static methods are field-free. Link just this closed
    // pair, which needs neither the sine table nor the rest of the game's
    // class initializer. This specialization is specific to the pinned client.
    math.methods.retain(|m| {
        matches!(
            (m.name.as_str(), m.descriptor.as_str()),
            ("c", "(FF)F") | ("g", "(F)F")
        )
    });
    if math.methods.len() != 2 || !math.methods.iter().all(|m| m.is_static()) {
        return Err("bad angle method closure".into());
    }
    let mut host = Linked {
        index: &index,
        math: NativeJar::from_classes([math]),
        calls: 0,
    };
    let rows = String::from_utf8(bounded_read(
        File::open(reference).map_err(|e| e.to_string())?,
        65536,
    )?)
    .map_err(|e| e.to_string())?;
    let mut seen = HashSet::new();
    for (n, row) in rows.lines().enumerate() {
        let values = row.split('\t').map(bits).collect::<Result<Vec<_>, _>>()?;
        let [a, b, step, expected] = *values.as_slice() else {
            return Err(format!("bad rotation case {}", n + 1));
        };
        let input = [a, b, step];
        if !seen.insert(input) {
            return Err(format!("duplicate rotation input at {}", n + 1));
        }
        let args = input.map(|x| Value::Float(f64::from(f32::from_bits(x))));
        let before = host.calls;
        let result = controller
            .invoke_method_with_args(CONTROLLER, "approachRot", "(FFF)F", None, &args, &mut host)
            .map_err(|e| format!("rotation case {}: {e}", n + 1))?;
        let Value::Float(actual) = result else {
            return Err("expected float rotation".into());
        };
        if (actual as f32).to_bits() != expected || host.calls != before + 1 {
            return Err(format!(
                "rotation case {}: {:08x} expected {expected:08x}, {} game calls",
                n + 1,
                (actual as f32).to_bits(),
                host.calls - before
            ));
        }
    }
    if seen.len() != 48 {
        return Err(format!(
            "expected 48 distinct angle cases, got {}",
            seen.len()
        ));
    }
    Ok(
        json!({"minecraft":"1.16.5","mod_sha256":MOD_HASH,"client_sha256":CLIENT_HASH,
        "caller":format!("{CONTROLLER}.approachRot(FFF)F"),"forge":"MathHelper.func_203302_c(FF)F",
        "linked":["afm.c(FF)F","afm.g(F)F"],"rotation_matches":seen.len(),"game_calls":host.calls}),
    )
}
