//! Running another program (`lsof`, `netstat`, `ss` or `docker`) without a shell, with a
//! time limit.

use std::io::{self, Read};
use std::process::{Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

/// What a finished program printed, and how it exited.
#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `program` with `args` and no input, and returns its exit status and output.
/// Stops it after `timeout`.
///
/// # Errors
///
/// Fails when the program can't be started (for example, it is not installed), when its
/// output can't be read, or when it runs longer than `timeout`.
pub fn run(program: &str, args: &[&str], timeout: Duration) -> Result<Output> {
    let mut command = Command::new(program);
    command.args(args);
    run_command(command, timeout)
}

/// Runs `command`, built by the caller (for example with environment variables set),
/// like [`run`].
///
/// # Errors
///
/// The same as [`run`].
pub fn run_command(mut command: Command, timeout: Duration) -> Result<Output> {
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not run {program}"))?;

    // Read on other threads so a large output can't fill a pipe and block the program.
    let stdout = read_in_background(child.stdout.take().context("stdout was not captured")?);
    let stderr = read_in_background(child.stderr.take().context("stderr was not captured")?);

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            // Best effort: the timeout is the error worth reporting, not a failed kill.
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "{program} timed out after {} seconds",
                timeout.as_secs_f32()
            );
        }
        thread::sleep(Duration::from_millis(10));
    };

    Ok(Output {
        status,
        stdout: collect(stdout, &program, "output")?,
        stderr: collect(stderr, &program, "error output")?,
    })
}

fn read_in_background(mut pipe: impl Read + Send + 'static) -> JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes).map(|_| bytes)
    })
}

fn collect(reader: JoinHandle<io::Result<Vec<u8>>>, program: &str, what: &str) -> Result<String> {
    let bytes = reader
        .join()
        .map_err(|_| anyhow!("reading {program} {what} panicked"))?
        .with_context(|| format!("could not read {program} {what}"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_stdout_stderr_and_status() {
        let output = run(
            "sh",
            &["-c", "echo out; echo err >&2; exit 3"],
            Duration::from_secs(10),
        )
        .expect("sh runs");

        assert_eq!(output.stdout, "out\n");
        assert_eq!(output.stderr, "err\n");
        assert_eq!(output.status.code(), Some(3));
    }

    #[test]
    fn a_missing_program_is_an_error() {
        let err = run(
            "no-such-program-for-killport-tests",
            &[],
            Duration::from_secs(10),
        )
        .expect_err("the program does not exist");
        assert!(format!("{err:#}").contains("could not run"));
    }

    #[test]
    fn a_slow_program_is_stopped_at_the_timeout() {
        let started = Instant::now();
        let err = run("sleep", &["10"], Duration::from_millis(200)).expect_err("times out");

        assert!(format!("{err:#}").contains("sleep timed out"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
