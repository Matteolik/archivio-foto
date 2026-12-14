//! Running external tools safely: arguments as a vector (never a shell), low CPU/IO priority,
//! killed on cancellation or timeout.

use std::ffi::OsString;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("{0} not available: {1}")]
    Spawn(String, std::io::Error),
    #[error("interrupted")]
    Cancelled,
    #[error("timed out")]
    Timeout,
    #[error("{0}")]
    Failed(String),
}

fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
        .unwrap_or(false)
}

fn has_nice() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| which("nice"))
}

fn has_ionice() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| which("ionice"))
}

/// Builds a command; `low_priority` wraps it in `ionice -c2 -n7 nice -n 10`.
pub fn command(program: &str, args: &[OsString], low_priority: bool) -> Command {
    let mut argv: Vec<OsString> = Vec::new();
    if low_priority && has_ionice() {
        argv.extend(["ionice", "-c2", "-n7"].map(OsString::from));
    }
    if low_priority && has_nice() {
        argv.extend(["nice", "-n", "10"].map(OsString::from));
    }
    argv.push(program.into());
    argv.extend(args.iter().cloned());
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

pub struct Output {
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub success: bool,
}

/// Runs a tool to completion.
pub async fn run(
    program: &str,
    args: &[OsString],
    low_priority: bool,
    cancel: &CancellationToken,
    timeout: Duration,
) -> Result<Output, RunError> {
    let child = command(program, args, low_priority)
        .spawn()
        .map_err(|e| RunError::Spawn(program.to_string(), e))?;
    let wait = child.wait_with_output();
    tokio::select! {
        r = wait => {
            let out = r.map_err(|e| RunError::Failed(e.to_string()))?;
            Ok(Output {
                stdout: out.stdout,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                success: out.status.success(),
            })
        }
        _ = cancel.cancelled() => Err(RunError::Cancelled),
        _ = tokio::time::sleep(timeout) => Err(RunError::Timeout),
    }
}

/// Runs a tool and fails with the last line of its error output.
pub async fn run_ok(
    program: &str,
    args: &[OsString],
    cancel: &CancellationToken,
    timeout: Duration,
) -> Result<Output, RunError> {
    let out = run(program, args, true, cancel, timeout).await?;
    if out.success {
        Ok(out)
    } else {
        Err(RunError::Failed(last_line(&out.stderr, program)))
    }
}

/// Last meaningful line of a tool's stderr (warnings from libvips are skipped).
pub fn last_line(stderr: &str, program: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.contains("WARNING"))
        .map(|l| l.chars().take(200).collect())
        .unwrap_or_else(|| format!("errore di {program}"))
}

pub fn args<I, S>(items: I) -> Vec<OsString>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    items.into_iter().map(Into::into).collect()
}
