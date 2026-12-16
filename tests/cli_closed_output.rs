//! The command line must not crash when the shell that started it has stopped listening.
//!
//! winglide.exe is a Windows GUI program, so PowerShell does not wait for
//! `& winglide.exe --version`: it closes the pipe it handed over, and WinGlide's write fails. On
//! 16 Dec 2026 (v0.10.15) that write panicked ("failed printing to stdout: The pipe is being
//! closed. (os error 232)") and the panic logger put a false `CRASH PANIC` line into
//! winglide.log and winglide-crash.log.
//!
//! Every run points LOCALAPPDATA at a scratch folder, so the panic logger of the WinGlide under
//! test can never write into this PC's real logs.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("winglide-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the scratch folder");
    dir
}

fn winglide(local_app_data: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_winglide"));
    cmd.env("LOCALAPPDATA", local_app_data)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

#[test]
fn version_exits_cleanly_when_nobody_reads_its_output() {
    let local = scratch_dir("closed-stdout");
    let (reader, writer) = std::io::pipe().expect("create a pipe");
    // The reader is gone before WinGlide writes, as when PowerShell has already moved on.
    drop(reader);
    let status = winglide(&local)
        .arg("--version")
        .stdout(writer)
        .status()
        .expect("run winglide --version");
    let crash_log = local.join("winglide").join("winglide-crash.log");
    let crash = std::fs::read_to_string(&crash_log).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&local);
    assert!(
        crash.is_empty(),
        "a closed stdout was logged as a crash: {crash}"
    );
    assert!(status.success(), "--version ended with {status}");
}

#[test]
fn version_still_prints_the_version() {
    let local = scratch_dir("version");
    let out = winglide(&local)
        .arg("--version")
        .output()
        .expect("run winglide --version");
    let _ = std::fs::remove_dir_all(&local);
    assert!(out.status.success(), "--version ended with {}", out.status);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        format!("winglide {}", env!("CARGO_PKG_VERSION"))
    );
}

/// `println!`, `print!`, `eprintln!` and `eprint!` panic when their write fails, so WinGlide prints
/// through `outln!`, `out!` and `errln!` (src/cli_out.rs) instead. This fails when one comes back.
#[test]
fn nothing_under_src_prints_with_a_macro_that_panics() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    let mut files = 0;
    for entry in std::fs::read_dir(&src).expect("read src") {
        let path = entry.expect("read src entry").path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        files += 1;
        let text = std::fs::read_to_string(&path).expect("read a source file");
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            // `eprintln!(` holds `println!(`, so one test per line is enough.
            if ["println!(", "print!(", "eprint!("]
                .iter()
                .any(|bad| code.contains(bad))
            {
                found.push(format!("{}:{}: {}", path.display(), n + 1, line.trim()));
            }
        }
    }
    assert!(
        files > 20,
        "only {files} source files were read from {}",
        src.display()
    );
    assert!(
        found.is_empty(),
        "print through outln!/out!/errln! (src/cli_out.rs), not a macro that panics on a closed pipe:\n{}",
        found.join("\n")
    );
}
