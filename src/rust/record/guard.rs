//! Cargo and the tests end with the `record` that started them, however that one is stopped: cargo runs below a guard,
//! which notices the end by a pipe that only `record` holds open.

use std::io::{PipeReader, PipeWriter, Read};
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result};

/// As long as it lives, so does what it starts.
pub struct Alive {
    ends: PipeReader,
    _open: PipeWriter,
}

impl Alive {
    pub fn new() -> Result<Alive> {
        let (ends, _open) = std::io::pipe()?;
        Ok(Alive { ends, _open })
    }

    /// Cargo, below a guard.
    pub fn cargo(&self) -> Result<Command> {
        let mut c = Command::new(std::env::current_exe()?);
        c.args(["record-guard", "cargo"]).stdin(self.ends.try_clone()?);
        // A group of its own, which the guard can end as a whole. Ctrl-C then reaches only `record`.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        Ok(c)
    }
}

/// The guard: runs a command, and stops it with all it started once `record` is gone.
pub fn guard(command: &[String]) -> Result<ExitCode> {
    let (program, args) = command.split_first().context("no command")?;
    std::thread::spawn(|| {
        // Nothing is ever written: this waits for the end.
        let _ = std::io::stdin().read(&mut [0]);
        stop_all();
    });
    let status = Command::new(program).args(args).stdin(Stdio::null()).status().with_context(|| format!("running {program}"))?;
    Ok(ExitCode::from(status.code().unwrap_or(1) as u8))
}

#[cfg(unix)]
fn stop_all() {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    // Its own group, with itself in it.
    unsafe { kill(0, SIGKILL) };
}

#[cfg(not(unix))]
fn stop_all() {
    let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &std::process::id().to_string()]).status();
}
