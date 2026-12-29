//! `currents.exe` on Windows: this program under that name starts the client with the arguments as they came, a text of several lines
//! whole. PowerShell, cmd and Git Bash all find it by the name `currents`. install.ps1 puts it there; currents.cmd beside it passes on to it.
//! Where the old name was, `islandmail.exe` is the same program under that name.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// install.ps1 looks for two pieces of this in a program's file. Without "currents.exe starts the client", in a release before 0.5.13, it
/// can't be currents.exe; without "islandmail.exe does too", in one before 0.5.14, it can't be islandmail.exe.
const AGAIN: &str = "currents.exe starts the client, islandmail.exe does too, and something of it is missing. Install again: https://github.com/SauersML/currents#install";

/// The installer's folder beside `bin`, when `exe` is called currents, or by the old name. An install from before the new name has it as islandmail.
fn share(exe: &Path) -> Option<PathBuf> {
    let name = exe.file_stem()?;
    if !["currents", "islandmail"].iter().any(|n| name.eq_ignore_ascii_case(n)) {
        return None;
    }
    let shares = exe.parent()?.parent()?.join("share");
    let of = |n: &str| shares.join(n);
    Some(if of("currents").exists() || !of("islandmail").exists() { of("currents") } else { of("islandmail") })
}

/// The programs before this one, which install.ps1 could only rename while they ran.
fn clear(exe: &Path) {
    for n in 1..=3 {
        let mut old = OsString::from(exe);
        old.push(format!(".replaced{n}"));
        let _ = std::fs::remove_file(old);
    }
}

/// Runs the client if this program was started by the client's name; its exit code then. None: this is the node.
pub fn run() -> Option<i32> {
    let exe = std::env::current_exe().ok()?;
    let (share, bin) = (share(&exe)?, exe.parent()?);
    clear(&exe);
    let (python, script) = (share.join("venv").join("Scripts").join("python.exe"), share.join("currents.py"));
    let missing = |what: &Path, why: &str| {
        eprintln!("currents: {} {why}. {AGAIN}", what.display());
        Some(1)
    };
    if !script.is_file() {
        return missing(&script, "isn't there");
    }
    let mut path = OsString::from(bin);
    if let Some(p) = std::env::var_os("PATH") {
        path.push(";");
        path.push(p);
    }
    // Ctrl-C reaches both programs of a terminal: the client decides what it means, and this one waits for it.
    // SAFETY: the handler is a function of this program and only returns a number.
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(stay), 1) };
    let said = std::process::Command::new(&python).arg("-I").arg(&script).args(std::env::args_os().skip(1))
        .env("PATH", path).env("CURRENTS_SHARE", &share).status();
    match said {
        Ok(s) => Some(s.code().unwrap_or(1)),
        Err(e) => missing(&python, &format!("doesn't start ({e})")),
    }
}

unsafe extern "system" fn stay(_: u32) -> i32 {
    1
}
