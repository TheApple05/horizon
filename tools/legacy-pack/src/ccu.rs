//! Declarative import of two registry scripts and one shapeless recipe in Crazy Craft Updated.
//! The exact archive is pinned. No JavaScript, startup commands or other mods run.
use crate::{pack, verified::Verified};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Cursor, Write},
    path::Path,
};
use zip::{ZipWriter, write::SimpleFileOptions};

const PACK: &str = "5c776e6405c974f1f28d3d8a1d479c96ae416a1c20e3f2b703e442a3b7bd7b6d";
const ASSETS: &str = "overrides/kubejs/assets/kubejs";
const START: &str = "overrides/kubejs/startup_scripts";

/// This is a parser for the pinned fluent declarations, not a JavaScript engine.
/// Reject every unrecognized expression, including trailing statements.
fn declarations(text: &str, kind: &str) -> Result<Vec<BTreeMap<String, String>>, String> {
    let script = text
        .lines()
        .map(|s| s.split("//").next().unwrap_or("").trim())
        .collect::<String>();
    let body = script
        .strip_prefix(&format!("onEvent('{kind}.registry', event => {{"))
        .and_then(|s| s.strip_suffix("})"))
        .ok_or("unexpected registry event")?;
    let mut result = Vec::new();
    for entry in body
        .strip_prefix("event.")
        .ok_or("empty event")?
        .split("event.")
    {
        let mut tail = entry;
        let mut fields = BTreeMap::new();
        while !tail.is_empty() {
            let (name, rest) = tail.split_once('(').ok_or("invalid declaration")?;
            let (argument, next) = rest.split_once(')').ok_or("unterminated argument")?;
            let quoted = argument
                .strip_prefix('\'')
                .and_then(|a| a.strip_suffix('\''))
                .or_else(|| argument.strip_prefix('"')?.strip_suffix('"'));
            match (kind, name) {
                (_, "create" | "displayName")
                | ("item", "tooltip")
                | ("block", "tag" | "soundType" | "material")
                    if quoted.is_some() => {}
                ("item", "glow") if argument == "true" => {}
                ("block", "harvestTool") if argument == "'shovel', 0" => {}
                ("block", "hardness" | "resistance")
                    if argument
                        .parse::<f32>()
                        .is_ok_and(|n| n.is_finite() && n >= 0.) => {}
                _ => return Err(format!("unsupported {kind} registration: {name}")),
            }
            if fields
                .insert(name.to_owned(), quoted.unwrap_or(argument).into())
                .is_some()
            {
                return Err(format!("duplicate property {name}"));
            }
            tail = if next.is_empty() {
                next
            } else {
                next.strip_prefix('.').ok_or("unexpected trailing code")?
            };
        }
        if !fields.get("create").is_some_and(|id: &String| {
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        }) || !fields.contains_key("displayName")
        {
            return Err("invalid registry name".into());
        }
        result.push(fields);
    }
    Ok(result)
}

fn file(zip: &mut ZipWriter<Cursor<Vec<u8>>>, name: &str, bytes: &[u8]) -> Result<(), String> {
    zip.start_file(name, SimpleFileOptions::default())
        .map_err(|e| e.to_string())?;
    zip.write_all(bytes).map_err(|e| e.to_string())
}

pub fn export(input: &Path, out: &Path) -> Result<Value, String> {
    if out.extension().and_then(|x| x.to_str()) != Some("hmod") {
        return Err("expected a new .hmod path".into());
    }
    let mut source = Verified::open(input, PACK, "Crazy Craft Updated 0.13.6")?;
    let manifest = pack::inspect(input)?;
    if manifest["loader"] != "forge"
        || manifest["minecraft"] != "1.16.5"
        || manifest["loader_version"] != "36.2.35"
        || manifest["required_files"] != 336
    {
        return Err("unexpected 0.13.6 requirements".into());
    }
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    file(
        &mut zip,
        "horizon-mod.toml",
        br#"id = "kubejs"
name = "Crazy Craft Updated registry preview"
version = "0.13.6"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#,
    )?;
    let mut lang = BTreeMap::new();
    let mut ids = Vec::new();
    for kind in ["block", "item"] {
        let bytes = source.entry(&format!("{START}/custom_{kind}s.js"))?;
        let entries = declarations(
            std::str::from_utf8(&bytes).map_err(|e| e.to_string())?,
            kind,
        )?;
        for entry in entries {
            let id = &entry["create"];
            let key = format!("kubejs:{id}");
            if ids.contains(&key) {
                return Err(format!("duplicate {key}"));
            }
            lang.insert(format!("{kind}.kubejs.{id}"), entry["displayName"].clone());
            let model = format!("kubejs:{kind}/{id}");
            let texture = format!("textures/{kind}/{id}.png");
            let pixels = source.entry(&format!("{ASSETS}/{texture}"))?;
            file(&mut zip, &format!("assets/kubejs/{texture}"), &pixels)?;
            let mut add = |path: String, v: Value| file(&mut zip, &path, v.to_string().as_bytes());
            add(
                format!("assets/kubejs/items/{id}.json"),
                json!({"model":{"type":"minecraft:model","model":model}}),
            )?;
            if kind == "block" {
                for (name, expected) in [
                    ("material", "dirt"),
                    ("soundType", "gravel"),
                    ("tag", "minecraft:dirt"),
                    ("harvestTool", "'shovel', 0"),
                ] {
                    if entry.get(name).map(String::as_str) != Some(expected) {
                        return Err(format!("unhandled {name}"));
                    }
                }
                let number = |name: &str| {
                    entry
                        .get(name)
                        .and_then(|v| v.parse::<f32>().ok())
                        .ok_or("missing physical property")
                };
                add(
                    format!("data/kubejs/horizon/block/{id}.json"),
                    json!({"template":"minecraft:dirt","item":true,"properties":{
                        "hardness":number("hardness")?,"explosion_resistance":number("resistance")?,
                        "sounds":"minecraft:gravel","requires_tool":false
                    }}),
                )?;
                add(
                    format!("assets/kubejs/blockstates/{id}.json"),
                    json!({"variants":{"":{"model":model}}}),
                )?;
                add(
                    format!("assets/kubejs/models/block/{id}.json"),
                    json!({"parent":"minecraft:block/cube_all","textures":{"all":model}}),
                )?;
                for tag in ["dirt", "mineable/shovel"] {
                    add(
                        format!("data/minecraft/tags/block/{tag}.json"),
                        json!({"replace":false,"values":[key]}),
                    )?;
                }
                add(
                    format!("data/kubejs/loot_table/blocks/{id}.json"),
                    json!({"type":"minecraft:block","random_sequence":format!("kubejs:blocks/{id}"),"pools":[{
                    "rolls":1,"entries":[{"type":"minecraft:item","name":key}],
                    "condition":{"type":"minecraft:survives_explosion"}}]}),
                )?;
            } else {
                let mut components = json!({});
                if entry.contains_key("glow") {
                    components["minecraft:enchantment_glint_override"] = json!(true);
                }
                if let Some(tooltip) = entry.get("tooltip") {
                    components["minecraft:lore"] = json!([{"text":tooltip,"italic":false}]);
                }
                add(
                    format!("data/kubejs/horizon/item/{id}.json"),
                    json!({"template":"minecraft:brick","components":components}),
                )?;
                add(
                    format!("assets/kubejs/models/item/{id}.json"),
                    json!({"parent":"minecraft:item/generated","textures":{"layer0":model}}),
                )?;
            }
            ids.push(key);
        }
    }
    if ids.len() != 19 {
        return Err("incomplete CCU registry".into());
    }
    file(
        &mut zip,
        "assets/kubejs/lang/en_us.json",
        json!(lang).to_string().as_bytes(),
    )?;
    let bytes = zip.finish().map_err(|e| e.to_string())?.into_inner();
    File::create_new(out)
        .and_then(|mut f| f.write_all(&bytes))
        .map_err(|e| e.to_string())?;
    Ok(
        json!({"source_sha256":PACK,"source_file_id":10478344,"release":"0.13.6","forge":"36.2.35","registered":ids,
        "scope":"static_registry_preview","mod_jars_executed":0,"unresolved_dependencies":manifest["required_files"]}),
    )
}

/// Translate the pinned pack's two-ingot recipe. Only the two declared input
/// assets are imported from the user's installed mod. No scripts are evaluated.
pub fn core(pack_path: &Path, instance: &Path, out: &Path) -> Result<Value, String> {
    use crate::crops::MOD_HASH;
    use sha2::{Digest, Sha256};
    const SCRIPT: &str =
        "kubejs/server_scripts/recipe_modifications/recipe_modifications/new_recipes.js";
    const JAR: &str = "mods/chaosawakens-1.16.5-0.12.1.1.jar";
    if out.extension().and_then(|x| x.to_str()) != Some("hmod") {
        return Err("expected a new .hmod path".into());
    }
    let mut source = Verified::open(pack_path, PACK, "Crazy Craft Updated 0.13.6")?;
    let script = source.entry(&format!("overrides/{SCRIPT}"))?;
    let receipt = pack::inspect(instance)?;
    if receipt["format"] != "prism"
        || receipt["installed"] != true
        || receipt["minecraft"] != "1.16.5"
        || receipt["loader"] != "forge"
        || receipt["loader_version"] != "36.2.35"
        || receipt["local_sha256"][JAR] != MOD_HASH
        || receipt["local_sha256"][SCRIPT] != format!("{:x}", Sha256::digest(&script))
    {
        return Err(
            "expected the original CCU recipe script and Chaos Awakens in Prism Forge 36.2.35"
                .into(),
        );
    }
    let mut roots = ["minecraft", ".minecraft"]
        .map(|dir| instance.join(dir))
        .into_iter()
        .filter(|p| p.is_dir());
    let root = roots.next().ok_or("missing Prism game folder")?;
    if roots.next().is_some() {
        return Err("ambiguous Prism game folders".into());
    }
    let mut ca = Verified::open(&root.join(JAR), MOD_HASH, "Chaos Awakens 0.12.1.1")?;
    let text = std::str::from_utf8(&script).map_err(|e| e.to_string())?;
    let inputs = core_ingredients(text)?;
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    file(
        &mut zip,
        "horizon-mod.toml",
        br#"id = "chaosawakens"
name = "Crazy Craft Updated ingots"
version = "0.13.6"
api = "0.2"
side = "both"
capabilities = ["registries"]
"#,
    )?;
    let language = ca.json("assets/chaosawakens/lang/en_us.json")?;
    let mut names = BTreeMap::new();
    for key in &inputs {
        let id = key.trim_start_matches("chaosawakens:");
        let name = format!("item.chaosawakens.{id}");
        names.insert(
            name.clone(),
            language[&name].as_str().ok_or("missing ingot name")?,
        );
        for path in [
            format!("assets/chaosawakens/textures/item/{id}.png"),
            format!("assets/chaosawakens/models/item/{id}.json"),
        ] {
            file(&mut zip, &path, &ca.entry(&path)?)?;
        }
        file(
            &mut zip,
            &format!("assets/chaosawakens/items/{id}.json"),
            json!({"model":{"type":"minecraft:model","model":format!("chaosawakens:item/{id}")}})
                .to_string()
                .as_bytes(),
        )?;
        file(
            &mut zip,
            &format!("data/chaosawakens/horizon/item/{id}.json"),
            br#"{"template":"minecraft:iron_ingot"}"#,
        )?;
    }
    file(
        &mut zip,
        "assets/chaosawakens/lang/en_us.json",
        json!(names).to_string().as_bytes(),
    )?;
    let recipe = json!({"type":"minecraft:crafting_shapeless","ingredients":inputs,
        "result":{"id":"kubejs:ultimate_core","count":1}});
    file(
        &mut zip,
        "data/chaosawakens/recipe/ccu_ultimate_core.json",
        recipe.to_string().as_bytes(),
    )?;
    let bytes = zip.finish().map_err(|e| e.to_string())?.into_inner();
    File::create_new(out)
        .and_then(|mut f| f.write_all(&bytes))
        .map_err(|e| e.to_string())?;
    Ok(
        json!({"scope":"one_recipe","recipe":recipe,"prism_jars_seen":receipt["mod_jars"],"chaos_sha256":MOD_HASH,"pack_sha256":PACK}),
    )
}

fn core_ingredients(text: &str) -> Result<Vec<String>, String> {
    let compact: String = text.split_ascii_whitespace().collect();
    let mut parts = compact.split("event.shapeless(Item.of('kubejs:ultimate_core'),[");
    parts.next();
    let body = parts
        .next()
        .and_then(|s| s.split_once("])"))
        .ok_or("missing Ultimate Core recipe")?
        .0;
    let inputs = body
        .strip_suffix(',')
        .unwrap_or(body)
        .split(',')
        .map(|s| {
            s.strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
                .map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>()
        .ok_or("unexpected ingredient")?;
    if parts.next().is_some()
        || inputs != ["chaosawakens:titanium_ingot", "chaosawakens:uranium_ingot"]
    {
        return Err("ambiguous or unsupported Ultimate Core recipe".into());
    }
    Ok(inputs)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn core_requires_one_complete_recipe() {
        let script = "event.shapeless(Item.of('kubejs:ultimate_core'), ['chaosawakens:titanium_ingot', 'chaosawakens:uranium_ingot',])";
        assert_eq!(core_ingredients(script).unwrap().len(), 2);
        assert!(core_ingredients(&script.repeat(2)).is_err());
        assert!(core_ingredients(&script.replace("uranium_ingot", "other")).is_err());
        assert!(core_ingredients(&script.replace("',]", "', dynamic(),]")).is_err());
    }
    #[test]
    fn reject_untranslated_statements_and_unsafe_item_ids() {
        let script = r#"onEvent('item.registry', event => {event.create('gem').displayName('Gem').tooltip("Reward.").glow(true)})"#;
        assert_eq!(
            declarations(script, "item").unwrap()[0]["tooltip"],
            "Reward."
        );
        assert_eq!(
            declarations(script, "item").unwrap()[0]["displayName"],
            "Gem"
        );
        for other in [
            script.replace("gem", "../gem"),
            script.replace("glow", "unexpected"),
            script.replace("true)", "true); extra()"),
            script.replace("true)", "true).glow(true)"),
        ] {
            assert!(declarations(&other, "item").is_err());
        }
    }
}
