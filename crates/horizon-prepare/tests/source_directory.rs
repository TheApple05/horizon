//! Run the same build script executable for a different checkout.
use std::{env, fs, process::Command};

#[path = "../build.rs"]
mod build_script;

#[test]
fn reused_build_script_hashes_the_active_package() {
    const CHILD: &str = "HORIZON_PREPARE_SOURCE_TEST_CHILD";
    if env::var_os(CHILD).is_some() {
        build_script::main();
        return;
    }
    let dir = env::temp_dir().join(format!("horizon prepare source {}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(dir.join("Cargo.toml"), "[package]\n").unwrap();
    fs::write(dir.join("build.rs"), "fn main() {}\n").unwrap();
    fs::write(dir.join("src/lib.rs"), "// second checkout\r\n").unwrap();
    fs::write(dir.join("src/extra.rs"), "// sorted before lib.rs\n").unwrap();
    fs::write(dir.join("src/notes.txt"), "not a Rust source").unwrap();
    let expected = horizon_prepare::sources_sha256(&dir).unwrap();
    assert_ne!(expected, horizon_prepare::SOURCES_SHA256);

    let output = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "reused_build_script_hashes_the_active_package",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("CARGO_MANIFEST_DIR", &dir)
        .current_dir(&dir)
        .output()
        .unwrap();
    fs::remove_dir_all(&dir).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let assignment = format!("cargo:rustc-env=HORIZON_PREPARE_SOURCES_SHA256={expected}");
    assert!(stdout.lines().any(|line| line == assignment), "{stdout}");
}
