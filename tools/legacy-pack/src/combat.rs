//! Use the local 1.16.5 CombatRules bytecode as a first cross-language call.
//! Only this verified class is executable here. The pack inspector never runs JARs.
use crate::combat_rules::{self, ArmorWorld};
use crate::verified::{Verified, bounded_read};
use horizon_native_java::{Host, MethodRef, NativeError, Value};
use serde_json::json;
use std::{fs::File, path::Path};

pub(crate) const CLIENT_HASH: &str =
    "00b5ebbc33e95ea88c1ab80601599c9827e9aa861d93ccc2cfcbbfd996e86263";

// The older damage function has no weapon argument or enchantment callback.
struct NoWeapon;

impl ArmorWorld for NoWeapon {
    type Error = String;
    type Weapon = ();
    type ServerLevel = ();
    fn weapon(&mut self) -> Result<Option<()>, String> {
        Ok(None)
    }
    fn server_level(&mut self) -> Result<Option<()>, String> {
        Err("unexpected level query in 1.16.5 combat".into())
    }
    fn modify_armor_effectiveness(&mut self, _: (), _: (), _: f32) -> Result<f32, String> {
        Err("unexpected armor modifier in 1.16.5 combat".into())
    }
}

/// The only nested game operation needed by both 1.16.5 CombatRules overloads.
/// Preserve Java's ordered comparisons, even for signed zero or inverted bounds.
#[derive(Default)]
struct GameMath {
    clamps: usize,
}

impl Host for GameMath {
    fn invoke(&mut self, method: &MethodRef, args: &[Value]) -> Result<Value, NativeError> {
        if method.owner == "afm"
            && method.name == "a"
            && method.descriptor == "(FFF)F"
            && let [Value::Float(x), Value::Float(low), Value::Float(high)] = args
        {
            self.clamps += 1;
            return Ok(Value::Float(if x < low {
                *low
            } else if x > high {
                *high
            } else {
                *x
            }));
        }
        Err(NativeError::UnknownHostCall(method.clone()))
    }
}

pub(crate) fn bits(word: &str) -> Result<u32, String> {
    if word.len() != 8 || !word.as_bytes().iter().all(u8::is_ascii_hexdigit) {
        return Err("expected eight hexadecimal digits".into());
    }
    u32::from_str_radix(word, 16).map_err(|e| e.to_string())
}

pub fn verify(jar: &Path, reference: &Path) -> Result<serde_json::Value, String> {
    let methods = Verified::open(jar, CLIENT_HASH, "Minecraft 1.16.5 client")?.class("api")?;
    let rows = String::from_utf8(bounded_read(
        File::open(reference).map_err(|e| e.to_string())?,
        65536,
    )?)
    .map_err(|e| e.to_string())?;
    let mut host = GameMath::default();
    let mut counts = [0; 2];
    let mut seen = std::collections::BTreeSet::new();
    for (i, row) in rows.lines().enumerate() {
        let fields = row.split('\t').collect::<Vec<_>>();
        let (desc, index) = match fields.as_slice() {
            ["a", "(FFF)F", _, _, _, _] => ("(FFF)F", 0),
            ["a", "(FF)F", _, _, _] => ("(FF)F", 1),
            _ => return Err(format!("invalid combat row {}", i + 1)),
        };
        let numbers = fields[2..]
            .iter()
            .map(|w| bits(w))
            .collect::<Result<Vec<_>, _>>()?;
        let (expected, input) = numbers.split_last().unwrap();
        if !seen.insert((index, input.to_vec())) {
            return Err(format!("duplicate input at row {}", i + 1));
        }
        let args: Vec<_> = input
            .iter()
            .map(|&x| Value::Float(f32::from_bits(x) as f64))
            .collect();
        let before = host.clamps;
        let answer = methods
            .invoke_method_with_args("api", "a", desc, None, &args, &mut host)
            .map_err(|e| format!("row {}: {e}", i + 1))?;
        let Value::Float(f) = answer else {
            return Err(format!("unexpected result {answer:?}"));
        };
        let actual = (f as f32).to_bits();
        let native = match *input {
            [damage, armor, toughness] => combat_rules::after_armor(
                &mut NoWeapon,
                f32::from_bits(damage),
                f32::from_bits(armor),
                f32::from_bits(toughness),
            )?,
            [damage, protection] => {
                combat_rules::after_magic(f32::from_bits(damage), f32::from_bits(protection))
            }
            _ => return Err("bad combat signature".into()),
        }
        .to_bits();
        if actual != *expected || native != *expected || host.clamps != before + 1 {
            return Err(format!(
                "row {} {desc}: interpreter {actual:08x}, Horizon {native:08x}, expected {expected:08x}, {} clamp calls",
                i + 1,
                host.clamps - before
            ));
        }
        counts[index] += 1;
    }
    if counts != [15, 40] {
        return Err(format!("incomplete reference, counts {counts:?}"));
    }
    Ok(
        json!({"minecraft":"1.16.5","client_sha256":CLIENT_HASH,"armor_matches":counts[0],
        "protection_matches":counts[1],"rust_clamp_calls":host.clamps,"interpreter":"Decaf",
        "native_horizon_matches":counts[0] + counts[1]}),
    )
}
