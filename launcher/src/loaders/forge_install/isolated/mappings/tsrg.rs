//! Convert the verified Mojang ProGuard mapping to the TSRG dialect used
//! by Forge's DOWNLOAD_MOJMAPS --sanitize. Only accept a pinned result.
use std::collections::BTreeMap;

fn descriptor(ty: &str, out: &mut String) {
    let mut base = ty;
    while let Some(element) = base.strip_suffix("[]") {
        out.push('[');
        base = element;
    }
    let code = match base {
        "boolean" => 'Z',
        "byte" => 'B',
        "char" => 'C',
        "double" => 'D',
        "float" => 'F',
        "int" => 'I',
        "long" => 'J',
        "short" => 'S',
        "void" => 'V',
        name => {
            out.push('L');
            out.push_str(name);
            ';'
        }
    };
    out.push(code);
}

#[derive(Default)]
struct Class<'a> {
    mapped: &'a str,
    fields: BTreeMap<&'a str, &'a str>,
    methods: Vec<(&'a str, String, &'a str)>,
}

// SrgUtils 0.5 sorts by original method name. Overloads stay in Java
// HashMap bucket order (name + JVM descriptor, default 0.75 load factor).
// This affects the bytes Forge pins, even though the names are identical.
fn bucket(name: &str, desc: &str, capacity: usize) -> usize {
    let hash = name
        .encode_utf16()
        .chain(desc.encode_utf16())
        .fold(0u32, |h, c| h.wrapping_mul(31).wrapping_add(u32::from(c)));
    (hash ^ (hash >> 16)) as usize & (capacity - 1)
}

pub(super) fn convert(bytes: &[u8]) -> Option<Vec<u8>> {
    use std::fmt::Write;
    let input = std::str::from_utf8(bytes).ok()?.replace('.', "/");
    let mut classes = BTreeMap::new();
    let mut current = None;
    for line in input
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
    {
        let (original, mapped) = line.split_once(" -> ")?;
        if let Some(mapped) = mapped.strip_suffix(':') {
            current = Some(classes.entry(original).or_insert(Class {
                mapped,
                ..Class::default()
            }));
            continue;
        }
        let class = current.as_deref_mut()?;
        let (ty, member) = original.split_once(' ')?;
        if let Some((name, args)) = member.split_once('(') {
            let mut desc = "(".to_string();
            for arg in args.strip_suffix(')')?.split(',').filter(|s| !s.is_empty()) {
                descriptor(arg, &mut desc);
            }
            desc.push(')');
            descriptor(ty.rsplit(':').next()?, &mut desc);
            class.methods.push((name, desc, mapped));
        } else {
            class.fields.insert(member, mapped);
        }
    }
    let mut out = String::with_capacity(bytes.len());
    for (name, mut class) in classes {
        writeln!(out, "{name} {}", class.mapped).ok()?;
        for (field, mapped) in class.fields {
            writeln!(out, "\t{field} {mapped}").ok()?;
        }
        let cap = (class.methods.len() * 4)
            .div_ceil(3)
            .next_power_of_two()
            .max(16);
        class
            .methods
            .sort_by_cached_key(|(name, desc, _)| (*name, bucket(name, desc, cap)));
        for (method, desc, mapped) in class.methods {
            writeln!(out, "\t{method} {desc} {mapped}").ok()?;
        }
    }
    Some(out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proguard_to_tsrg_preserves_forge_overload_order_and_descriptors() {
        let input = b"# ignored\nexample.Thing -> a:\n    2:3:void go(int) -> b\n    4:4:void go() -> c\n    int size -> d\n    example.Thing[] get(java.lang.String[][],boolean) -> f\n";
        let want = b"example/Thing a\n\tsize d\n\tget ([[Ljava/lang/String;Z)[Lexample/Thing; f\n\tgo ()V c\n\tgo (I)V b\n";
        assert_eq!(convert(input).unwrap(), want);
        assert!(convert(b"  int size -> a\n").is_none());
    }
}
