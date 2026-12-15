//! `when = "<option>"`: conditional `[[post]]`, `[[before_world]]` and `[[resource]]` entries.
use horizon_shader_api::{MANIFEST, Manifest, Pack, check};

const HEAD: &str = "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.2\"\n";
const LAST: &str = "[[post]]\nfile = \"last.wgsl\"\n";
const POST: &str = "fn post(input: PostInput) -> vec4<f32> { return input.color; }\n";
const COMPUTE: &str = "fn compute(input: ComputeInput) {}\n";
const OPTIONAL: &str =
    "[[options]]\nid = \"optional\"\nname = \"Optional\"\ntype = \"bool\"\ndefault = false\n";

#[test]
fn when_is_read_on_post_before_world_and_resource() {
    let manifest = format!(
        "{HEAD}[[resource]]\nname = \"hist\"\nformat = \"rgba16float\"\nscale = 1\nkeep = \"view\"\n\
         when = \"optional\"\n\
         [[before_world]]\nfile = \"prep.wgsl\"\ndispatch = \"pixels\"\nworkgroup = [8, 8, 1]\n\
         writes = [\"hist\"]\nwhen = \"optional\"\n\
         [[post]]\nfile = \"bloom.wgsl\"\noutput = \"bloom\"\nscale = 0.5\nwhen = \"optional\"\n\
         {LAST}{OPTIONAL}"
    );
    let m = Manifest::parse(&manifest).unwrap();
    assert_eq!(m.kept.resources[0].when.as_deref(), Some("optional"));
    assert_eq!(m.kept.before_world[0].when.as_deref(), Some("optional"));
    assert_eq!(m.post[0].when.as_deref(), Some("optional"));
    assert_eq!(m.post[1].when, None);
}

#[test]
fn when_must_name_a_declared_option() {
    let cases = [
        (
            "[[post]]\nfile = \"a.wgsl\"\nwhen = \"nope\"\n",
            "a.wgsl: when: `nope` is no option",
        ),
        (
            "[[before_world]]\nfile = \"w.wgsl\"\ndispatch = \"pixels\"\nworkgroup = [1, 1, 1]\n\
             when = \"nope\"\n",
            "w.wgsl: when: `nope` is no option",
        ),
        (
            "[[resource]]\nname = \"r\"\nformat = \"r32float\"\nsize = [4, 4]\nkeep = \"view\"\n\
             when = \"nope\"\n",
            "resource \"r\": when: `nope` is no option",
        ),
    ];
    for (body, needle) in cases {
        let e = Manifest::parse(&format!("{HEAD}{body}{LAST}")).unwrap_err();
        assert!(e.contains(needle), "{needle:?} not in {e:?}");
    }
}

#[test]
fn when_is_refused_on_other_stages() {
    let e = Manifest::parse(&format!(
        "{HEAD}[material]\nfile = \"m.wgsl\"\nwhen = \"optional\"\n{OPTIONAL}"
    ))
    .unwrap_err();
    assert!(
        e.contains("`when` is a key of [[post]], [[before_world]] and [[resource]] only"),
        "{e:?}"
    );
}

#[test]
fn the_last_post_entry_cannot_be_conditional() {
    let e = Manifest::parse(&format!(
        "{HEAD}[[post]]\nfile = \"last.wgsl\"\nwhen = \"optional\"\n{OPTIONAL}"
    ))
    .unwrap_err();
    assert!(
        e.contains("the last [[post]] pass draws the picture: no `when`"),
        "{e:?}"
    );
}

#[test]
fn an_option_only_named_by_when_needs_no_override() {
    let manifest = format!(
        "{HEAD}\
         [[resource]]\nname = \"hist\"\nformat = \"rgba16float\"\nscale = 1\nkeep = \"view\"\n\
         when = \"optional\"\n\
         [[before_world]]\nfile = \"prep.wgsl\"\ndispatch = \"pixels\"\nworkgroup = [8, 8, 1]\n\
         reads = [\"hist_previous\"]\nwrites = [\"hist\"]\nwhen = \"optional\"\n\
         [[post]]\nfile = \"extra.wgsl\"\nwhen = \"optional\"\n\
         [[post]]\nfile = \"last.wgsl\"\nreads = [\"hist_previous\"]\n\
         {OPTIONAL}"
    );
    let files = [
        (MANIFEST, manifest),
        ("prep.wgsl", COMPUTE.to_owned()),
        ("extra.wgsl", POST.to_owned()),
        ("last.wgsl", POST.to_owned()),
    ]
    .into_iter()
    .map(|(n, t)| (n.to_owned(), t.into_bytes()))
    .collect();
    let pack = Pack::from_files(files).unwrap();
    check(&pack).unwrap();
}
