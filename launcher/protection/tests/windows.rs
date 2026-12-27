#![cfg(windows)]

use horizon_protection::windows::{run, run_with_diagnostics};
use std::{
    env, fs, io,
    net::{TcpListener, TcpStream},
    process::Command,
    time::Duration,
};

fn game_fixture() {
    let home = env::current_dir().unwrap();
    let temp = env::temp_dir();
    assert!(temp.starts_with(&home));
    assert!(env::var_os("CARGO_MANIFEST_DIR").is_none());
    assert_eq!(env::var("EXPLICIT").unwrap(), "visible");
    assert_eq!(fs::read_to_string("map.txt").unwrap(), "tile");
    assert_eq!(
        fs::read_to_string("../resources/asset.txt").unwrap(),
        "model"
    );
    assert_eq!(fs::read_to_string("../selected.txt").unwrap(), "waypoints");
    assert!(fs::read("../private.txt").is_err());
    assert!(fs::write("../private.txt", "denied").is_err());
    assert!(fs::write("../selected.txt", "denied").is_err());
    assert!(fs::write("../resources/asset.txt", "denied").is_err());
    fs::write("map.tmp", "new tile").unwrap();
    fs::rename("map.tmp", "map.txt").unwrap();
    let exe = env::current_exe().unwrap();
    assert!(Command::new(exe).arg("--list").spawn().is_err());
    let addr = env::var("LOCAL_TEST_ADDRESS").unwrap().parse().unwrap();
    assert!(TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_err());
    fs::write("done.txt", "passed").unwrap();
}

#[test]
fn protected_game_reads_allowed_files_only_and_keeps_settings() -> io::Result<()> {
    if env::var_os("HORIZON_SANDBOX_TEST").is_some() {
        game_fixture();
        return Ok(());
    }
    let root = tempfile::tempdir()?;
    let private = root.path().join("private.txt");
    let selected = root.path().join("selected.txt");
    let app = root.path().join("resources");
    let home = root.path().join("game");
    fs::create_dir(&app)?;
    fs::create_dir(&home)?;
    let exe = app.join("game fixture.exe");
    fs::copy(env::current_exe()?, &exe)?;
    fs::write(&private, "untouched")?;
    fs::write(&selected, "waypoints")?;
    fs::write(app.join("asset.txt"), "model")?;
    fs::write(home.join("map.txt"), "tile")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    // An ordinary process can reach this same listener in the same environment.
    drop(TcpStream::connect(listener.local_addr()?)?);
    drop(listener.accept()?);
    let mut game = Command::new(&exe);
    game.args([
        "--include-ignored",
        "--exact",
        "protected_game_reads_allowed_files_only_and_keeps_settings",
        "--nocapture",
    ])
    .env_clear()
    .env("HORIZON_SANDBOX_TEST", "1")
    .env("LOCAL_TEST_ADDRESS", listener.local_addr()?.to_string())
    .env("EXPLICIT", "visible")
    .current_dir(&home);
    let status = run(
        &game,
        &[app.clone(), selected.clone()],
        std::slice::from_ref(&home),
    )?;
    assert!(status.success(), "{status:?}");
    listener.set_nonblocking(true)?;
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(fs::read_to_string(private)?, "untouched");
    assert_eq!(fs::read_to_string(selected)?, "waypoints");
    assert_eq!(fs::read_to_string(app.join("asset.txt"))?, "model");
    assert_eq!(fs::read_to_string(home.join("map.txt"))?, "new tile");
    assert_eq!(fs::read_to_string(home.join("done.txt"))?, "passed");
    root.close()
}

#[test]
fn processor_failure_keeps_a_private_bounded_tail() -> io::Result<()> {
    if env::var_os("HORIZON_TEST_PROCESSOR").is_some() {
        use io::Write;
        assert!(env::var_os("CARGO_MANIFEST_DIR").is_none());
        assert!(fs::read("../private.txt").is_err());
        assert!(
            Command::new(env::current_exe()?)
                .arg("--list")
                .spawn()
                .is_err()
        );

        // An unterminated line much larger than an anonymous pipe. Waiting
        // for exit before draining stdout would deadlock this processor.
        let mut stdout = io::stdout().lock();
        for _ in 0..128 {
            stdout.write_all(&[b'x'; 8192])?;
        }
        stdout.write_all(b"\r\n")?;
        for line in 0..14 {
            writeln!(stdout, "step {line}")?;
        }
        stdout.flush()?;
        let mut stderr = io::stderr().lock();
        stderr.write_all(b"\x1b[31mfailed\x1b[0m\x1b]0;hidden title\x07\x00\r\n")?;
        stderr.flush()?;
        drop((stdout, stderr));
        std::process::exit(23);
    }

    let root = tempfile::tempdir()?;
    let app = root.path().join("runtime");
    let home = root.path().join("work");
    fs::create_dir(&app)?;
    fs::create_dir(&home)?;
    fs::write(root.path().join("private.txt"), "must stay private")?;
    let exe = app.join("processor fixture.exe");
    fs::copy(env::current_exe()?, &exe)?;
    let mut processor = Command::new(exe);
    processor
        .args([
            "--include-ignored",
            "--exact",
            "processor_failure_keeps_a_private_bounded_tail",
            "--nocapture",
        ])
        .current_dir(&home)
        .env_clear()
        .env("HORIZON_TEST_PROCESSOR", "1");
    let (status, tail) = run_with_diagnostics(&processor, &[app], std::slice::from_ref(&home))?;
    assert_eq!(status.code(), Some(23), "{tail}");
    let mut expected: Vec<_> = (3..14).map(|line| format!("step {line}")).collect();
    expected.push("failed".into());
    assert_eq!(tail, expected.join("\n"));
    root.close()
}

#[test]
fn reject_linked_staging_before_grants() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("game");
    fs::create_dir(&home)?;
    let exe = root.path().join("fixture.exe");
    fs::write(&exe, "placeholder")?;
    fs::hard_link(&exe, home.join("copy.exe"))?;
    let mut game = Command::new(&exe);
    game.current_dir(&home);
    let result = run(&game, &[exe], &[home]);
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
    root.close()
}
#[test]
fn staging_refuses_overflow_links_and_recursive_copies() -> std::io::Result<()> {
    use horizon_protection::windows::Staging;
    use std::fs;
    let tmp = tempfile::tempdir()?;
    let src = tmp.path().join("input");
    let out = tmp.path().join("output");
    fs::create_dir(&src)?;
    fs::write(src.join("waypoint.dat"), b"safe")?;
    assert!(Staging::new(3, 2).copy(&src, &out).is_err());
    assert!(Staging::new(4, 2).copy(&src, &src.join("copy")).is_err());
    let file = src.join("waypoint.dat");
    Staging::new(4, 1).copy(&file, &out.join("selected.dat"))?;
    fs::hard_link(&file, src.join("linked"))?;
    assert!(Staging::new(4, 1).copy(&file, &out.join("other")).is_err());
    assert_eq!(fs::read(out.join("selected.dat"))?, b"safe");
    Ok(())
}

#[test]
fn runtime_copy_excludes_unrelated_files() -> io::Result<()> {
    use horizon_protection::windows::Staging;
    let root = tempfile::tempdir()?;
    let source = root.path().join("jdk");
    let dest = root.path().join("copy");
    fs::create_dir_all(source.join("bin"))?;
    fs::write(source.join("bin/javaw.exe"), b"runtime")?;
    fs::write(source.join("private.txt"), b"unrelated")?;
    Staging::new(1024, 10).copy_runtime(&source, &dest)?;
    assert_eq!(fs::read(dest.join("bin/javaw.exe"))?, b"runtime");
    assert!(!dest.join("private.txt").try_exists()?);
    Ok(())
}

/// Also exercise a real JVM when a trusted JDK 17+ is provided by the runner.
#[test]
fn staged_jvm_keeps_session_and_unselected_files_private() -> io::Result<()> {
    use horizon_protection::windows::Staging;
    let root = tempfile::tempdir()?;
    let home = root.path().join("game");
    let jdk = root.path().join("jdk");
    fs::create_dir_all(home.join("imports"))?;
    // A missing runtime must stop before granting any writable access.
    let mut command = Command::new(jdk.join("bin/javaw.exe"));
    command.current_dir(&home).env_clear();
    assert!(
        run(
            &command,
            std::slice::from_ref(&jdk),
            std::slice::from_ref(&home)
        )
        .is_err()
    );
    let Some(source) = env::var_os("HORIZON_TEST_JAVA_HOME").map(std::path::PathBuf::from) else {
        eprintln!("Set HORIZON_TEST_JAVA_HOME to also exercise a staged JVM.");
        return root.close();
    };
    let mut budget = Staging::new(1 << 30, 20_000);
    budget.copy_runtime(&source, &jdk)?;
    for name in ["permissions.json", "other.dat", "session.json"] {
        fs::write(root.path().join(name), "private fixture")?;
    }
    let chosen = root.path().join("map.dat");
    fs::write(&chosen, "waypoint")?;
    budget.copy(&chosen, &home.join("imports/waypoints.dat"))?;
    fs::write(
        home.join("GameProbe.java"),
        r#"
import java.nio.file.*;
class GameProbe {
    public static void main(String[] args) throws Exception {
        for (String name : new String[]{"permissions.json","other.dat","session.json","map.dat"}) {
            if (Files.isReadable(Path.of("..",name))) throw new AssertionError();
        }
        if (Files.isWritable(Path.of("../jdk/release"))) throw new AssertionError();
        if (System.getenv("HORIZON_TEST_JAVA_HOME") != null) throw new AssertionError();
        Path file = Path.of("imports/waypoints.dat");
        if (!Files.readString(file).equals("waypoint")) throw new AssertionError();
        Files.writeString(file,"edited copy");
        Files.writeString(Path.of("saved.txt"),"saved");
    }
}"#,
    )?;
    command.args([
        "-Xms8m",
        "-Xmx64m",
        "-XX:ActiveProcessorCount=1",
        "-XX:+UseSerialGC",
        "-Djava.awt.headless=true",
        "GameProbe.java",
    ]);
    let status = run(&command, &[jdk], std::slice::from_ref(&home))?;
    assert!(status.success(), "{status}");
    assert_eq!(fs::read_to_string(home.join("saved.txt"))?, "saved");
    assert_eq!(
        fs::read_to_string(home.join("imports/waypoints.dat"))?,
        "edited copy"
    );
    assert_eq!(fs::read_to_string(chosen)?, "waypoint");
    root.close()
}
