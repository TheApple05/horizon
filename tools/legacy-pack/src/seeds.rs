//! Exercise a real @ModifyVariable HEAD seed hook with static state.
//! This calls the hook directly. It does not weave the world's generator.
use crate::{
    crops::MOD_HASH,
    verified::{Verified, bounded_read},
};
use horizon_native_java::{AnnotationValue as A, NativeJar, StdHost, Value};
use serde_json::json;
use std::{fs::File, path::Path};

const MIXIN: &str = "io/github/chaosawakens/mixins/NoiseChunkGeneratorMixin";
const CALLBACK: &str = "chaosawakens$init";
const TARGET: &str = "<init>(Lnet/minecraft/world/biome/provider/BiomeProvider;Lnet/minecraft/world/biome/provider/BiomeProvider;JLjava/util/function/Supplier;)V";
const INPUTS: [i64; 14] = [
    0,
    441165,
    0,
    -99,
    0,
    i64::MAX,
    0,
    i64::MIN,
    0,
    9007199254740993,
    0,
    0,
    -1,
    0,
];

fn load(jar: &Path) -> Result<NativeJar, String> {
    let mut archive = Verified::open(jar, MOD_HASH, "Modrinth Chaos Awakens 1.16.5-0.12.1.1")?;
    let config = archive.json("chaosawakens.mixins.json")?;
    if config["package"] != "io.github.chaosawakens.mixins"
        || !config["mixins"]
            .as_array()
            .is_some_and(|a| a.iter().any(|m| m == "NoiseChunkGeneratorMixin"))
    {
        return Err("seed mixin disabled".into());
    }
    let class = archive.parsed(MIXIN)?;
    let change = class
        .method(CALLBACK, "(J)J")
        .ok_or("missing seed method")?;
    let plan = change
        .annotations
        .iter()
        .find(|a| a.descriptor == "Lorg/spongepowered/asm/mixin/injection/ModifyVariable;")
        .ok_or("missing @ModifyVariable")?;
    if !change.is_static()
        || plan.values.get("method") != Some(&A::Array(vec![A::String(TARGET.into())]))
        || plan.values.get("argsOnly") != Some(&A::Bool(true))
        || !matches!(plan.values.get("at"), Some(A::Annotation(at)) if at.values.get("value")==Some(&A::String("HEAD".into())))
    {
        return Err(format!("unsupported seed hook {plan:?}"));
    }
    Ok(NativeJar::from_classes([class]))
}

pub fn verify(jar: &Path, reference: &Path) -> Result<serde_json::Value, String> {
    let methods = load(jar)?;
    let bytes = bounded_read(File::open(reference).map_err(|e| e.to_string())?, 4096)?;
    let mut rows = std::str::from_utf8(&bytes)
        .map_err(|e| e.to_string())?
        .lines();
    let mut observations = Vec::new();
    for session in 0..2 {
        let mut host = StdHost::new().with_strict_unknown_host_calls();
        let mut invoke = |name, desc, args: &[Value]| match methods
            .invoke_method_with_args(MIXIN, name, desc, None, args, &mut host)
        {
            Ok(Value::Long(n)) => Ok(n),
            other => Err(format!("expected a long from {name}, got {other:?}")),
        };
        for input in INPUTS {
            let before = invoke("getGenerationSeed", "()J", &[])?;
            let result = invoke(CALLBACK, "(J)J", &[Value::Long(input)])?;
            let after = invoke("getGenerationSeed", "()J", &[])?;
            let expected = rows.next().ok_or("incomplete seed reference")?;
            let actual = format!("{session}\t{input}\t{before}\t{result}\t{after}");
            if expected != actual {
                return Err(format!("seed mismatch, expected {expected}, got {actual}"));
            }
            observations.push([session, input, before, result, after]);
        }
        if !host.unknown_host_calls().is_empty() {
            return Err("unresolved seed call".into());
        }
    }
    if rows.next().is_some() {
        return Err("unexpected extra seed cases".into());
    }
    Ok(
        json!({"minecraft":"1.16.5","mod_sha256":MOD_HASH,"target":TARGET,"callback":CALLBACK,
        "matches":observations.len(),"columns":["session","input","before","return","after"],"observations":observations}),
    )
}
