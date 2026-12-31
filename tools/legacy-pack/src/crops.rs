//! Exercise a real, cancellable HEAD injection. The host supplies only the
//! game's tag query and the callback object. Control flow stays in the mod.
use crate::verified::Verified;
use horizon_native_java::{Boxed, Host, MethodRef, NativeError, Value};
use serde_json::json;
use std::path::Path;

pub(crate) const MOD_HASH: &str =
    "210a9a5a4a7d0f6eb6911e1405da82b9fac990cf176f4c658f53ae443de2fb73";
const MIXIN: &str = "io/github/chaosawakens/mixins/CropsBlockMixin";
const TARGET: &str = "net/minecraft/block/CropsBlock";
const DESCRIPTOR: &str = "(Lnet/minecraft/block/BlockState;Lnet/minecraft/world/IBlockReader;Lnet/minecraft/util/math/BlockPos;)Z";
const CALLBACK: &str = "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable";

fn handle(name: &str) -> Value {
    Value::Ref(Some(name.to_owned()))
}

struct Placement<'a> {
    tag: &'a [serde_json::Value],
    ground: &'a str,
    lookups: usize,
    result: Option<bool>,
}

impl Host for Placement<'_> {
    fn get_static(&mut self, field: &MethodRef) -> Result<Value, NativeError> {
        if field.owner == "io/github/chaosawakens/common/registry/CATags$Blocks"
            && field.name == "FARMABLE"
            && field.descriptor == "Lnet/minecraft/tags/ITag$INamedTag;"
        {
            return Ok(handle("chaosawakens:farmable"));
        }
        Err(NativeError::UnknownHostCall(field.clone()))
    }

    fn invoke(&mut self, m: &MethodRef, args: &[Value]) -> Result<Value, NativeError> {
        if m.owner == "java/lang/Boolean"
            && m.name == "valueOf"
            && m.descriptor == "(Z)Ljava/lang/Boolean;"
            && let [Value::Int(bit @ (0 | 1))] = args
        {
            return Ok(Value::Boxed(Boxed::Boolean(*bit == 1)));
        }
        Err(NativeError::UnknownHostCall(m.clone()))
    }

    fn invoke_instance(
        &mut self,
        m: &MethodRef,
        this: &Value,
        args: &[Value],
    ) -> Result<Value, NativeError> {
        if m.owner == "net/minecraft/block/BlockState"
            && m.name == "func_235714_a_"
            && m.descriptor == "(Lnet/minecraft/tags/ITag;)Z"
            && this == &handle(self.ground)
            && args == [handle("chaosawakens:farmable")]
        {
            self.lookups += 1;
            return Ok(Value::Int(i32::from(
                self.tag.iter().any(|id| id == self.ground),
            )));
        }
        if m.owner == CALLBACK
            && m.name == "setReturnValue"
            && m.descriptor == "(Ljava/lang/Object;)V"
            && this == &handle("callback")
            && let [Value::Boxed(Boxed::Boolean(answer))] = args
        {
            self.result = Some(*answer);
            return Ok(Value::Void);
        }
        Err(NativeError::UnknownHostCall(m.clone()))
    }
}

type PlacementResults = Vec<(&'static str, Option<bool>)>;

fn evaluate(path: &Path) -> Result<(serde_json::Value, PlacementResults), String> {
    let mut archive = Verified::open(path, MOD_HASH, "Modrinth Chaos Awakens 1.16.5-0.12.1.1")?;
    let config = archive.json("chaosawakens.mixins.json")?;
    if config["package"] != "io.github.chaosawakens.mixins"
        || !config["mixins"]
            .as_array()
            .is_some_and(|a| a.iter().any(|m| m == "CropsBlockMixin"))
    {
        return Err("CropsBlockMixin is not enabled".into());
    }
    let mapping = archive.json("chaosawakens.refmap.json")?;
    let selector = format!("L{TARGET};mayPlaceOn{DESCRIPTOR}");
    let forge_target = format!("L{TARGET};func_200014_a_{DESCRIPTOR}");
    if mapping["mappings"][MIXIN][&selector] != forge_target {
        return Err("missing Forge crop selector".into());
    }
    let tags = archive.json("data/chaosawakens/tags/blocks/farmable.json")?;
    let tag = tags["values"].as_array().ok_or("missing farmland tag")?;
    let methods = archive.class(MIXIN)?;
    let plans = methods.mixin_injection_plans();
    let [plan] = plans.as_slice() else {
        return Err(format!("expected one crop injection, got {plans:?}"));
    };
    // Forge 1.16.5 ships owner-qualified selectors. Decaf can preserve
    // that prefix in the name. Strip it only when it agrees with the owner.
    let name = plan
        .target
        .name
        .strip_prefix(&format!("L{};", plan.target.owner))
        .unwrap_or(&plan.target.name);
    if plan.target.owner != TARGET
        || name != "mayPlaceOn"
        || plan.target.descriptor != DESCRIPTOR
        || !plan.cancellable
        || plan.at != "HEAD"
        || plan.callback.owner != MIXIN
    {
        return Err(format!("unrecognized crop injection {plan:?}"));
    }
    let callback = &plan.callback;
    let mut rows = Vec::new();
    for (ground, expected) in [
        ("minecraft:farmland", Some(true)),
        ("chaosawakens:dense_farmland", Some(true)),
        ("chaosawakens:terra_preta_farmland", Some(true)),
        ("minecraft:dirt", None),
        ("minecraft:stone", None),
    ] {
        let mut host = Placement {
            tag,
            ground,
            lookups: 0,
            result: None,
        };
        let result = methods
            .invoke_method_with_args(
                &callback.owner,
                &callback.name,
                &callback.descriptor,
                Some(handle("crop")),
                &[
                    handle(ground),
                    handle("world"),
                    handle("position"),
                    handle("callback"),
                ],
                &mut host,
            )
            .map_err(|e| format!("{ground}: {e}"))?;
        if result != Value::Void || host.lookups != 1 || host.result != expected {
            return Err(format!(
                "{ground}: {} tag queries, override {:?}, expected {expected:?}",
                host.lookups, host.result
            ));
        }
        rows.push((ground, host.result));
    }
    let placements = rows
        .iter()
        .map(|(ground, result)| json!({"ground":ground,"override":result}))
        .collect::<Vec<_>>();
    Ok((
        json!({"minecraft":"1.16.5","mod_sha256":MOD_HASH,"target":forge_target,
        "at":plan.at,"callback":callback.name,"placements":placements}),
        rows,
    ))
}

pub fn verify(path: &Path) -> Result<serde_json::Value, String> {
    evaluate(path).map(|(report, _)| report)
}

/// This pinned injection reads exactly one tag. Its positive overrides can be
/// represented as extra crop supports for the current Horizon registry.
/// Other farmland behavior (growth, drying, trampling) is outside this adapter.
pub fn export(path: &Path, out: &Path) -> Result<serde_json::Value, String> {
    use std::{
        fs::File,
        io::{Cursor, Write},
    };
    use zip::{ZipWriter, write::SimpleFileOptions};
    if out.extension().and_then(|e| e.to_str()) != Some("hmod") {
        return Err("choose a new .hmod file".into());
    }
    let (mut report, rows) = evaluate(path)?;
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, body: &str| -> Result<(), String> {
        zip.start_file(name, SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        zip.write_all(body.as_bytes()).map_err(|e| e.to_string())
    };
    add(
        "horizon-mod.toml",
        r#"id = "chaosawakens"
name = "Chaos Awakens crop placement experiment"
version = "0.1.0"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#,
    )?;
    let mut accepted = Vec::new();
    let mut names = serde_json::Map::new();
    for (ground, result) in rows {
        if result != Some(true) {
            continue;
        }
        let Some(id) = ground.strip_prefix("chaosawakens:") else {
            continue;
        };
        let label = match id {
            "dense_farmland" => "Dense Farmland",
            "terra_preta_farmland" => "Terra Preta Farmland",
            _ => return Err("unexpected soil in pinned callback".into()),
        };
        add(
            &format!("data/chaosawakens/horizon/block/{id}.json"),
            r#"{"template":"minecraft:farmland","item":true}"#,
        )?;
        names.insert(format!("block.chaosawakens.{id}"), json!(label));
        accepted.push(ground);
    }
    if accepted.len() != 2 {
        return Err("incomplete soil registrations".into());
    }
    add(
        "assets/chaosawakens/lang/en_us.json",
        &json!(names).to_string(),
    )?;
    add(
        "data/minecraft/tags/block/supports_crops.json",
        &json!({"replace":false,"values":accepted}).to_string(),
    )?;
    let bytes = zip.finish().map_err(|e| e.to_string())?.into_inner();
    File::create_new(out)
        .and_then(|mut f| f.write_all(&bytes))
        .map_err(|e| format!("{}: {e}", out.display()))?;
    report["registered_soils"] = json!(accepted);
    Ok(report)
}
