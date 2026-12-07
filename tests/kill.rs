//! End-to-end checks of `--kill`, and of the command and folder `--json` shows. Each test
//! starts its own listener and kills only that.
//!
//! The listener is this test binary run again with [`HELPER_ENV`] set: the
//! `listener_helper` test then binds a free port, prints it, and waits to be killed.

use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command as StdCommand, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use assert_cmd::Command;
use predicates::prelude::*;

const HELPER_ENV: &str = "KILLPORT_TEST_LISTENER";
const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;

/// How long the slow listener takes to shut down after SIGTERM.
const SLOW_SHUTDOWN: Duration = Duration::from_secs(1);

/// Not a real test: runs only as the listener started by [`Listener::start`].
/// With `KILLPORT_TEST_LISTENER=slow` it exits [`SLOW_SHUTDOWN`] after SIGTERM, like a
/// server closing its connections.
#[test]
fn listener_helper() {
    let Some(mode) = std::env::var_os(HELPER_ENV) else {
        return;
    };
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free port");
    let port = listener.local_addr().expect("local address").port();

    if mode == "slow" {
        let terminated = Arc::new(AtomicBool::new(false));
        signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&terminated))
            .expect("handle SIGTERM");
        println!("LISTENING {port}");
        while !terminated.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(SLOW_SHUTDOWN);
        std::process::exit(0);
    }

    println!("LISTENING {port}");
    loop {
        thread::sleep(Duration::from_secs(60));
    }
}

/// A listener process owned by one test.
struct Listener {
    pid: u32,
    port: u16,
    /// Waits for the process, so it is reaped the moment it exits. Otherwise it would
    /// linger as a zombie, which killport's "still running?" check counts as running.
    waiter: Option<JoinHandle<ExitStatus>>,
}

impl Listener {
    fn start() -> Self {
        Self::spawn(Self::helper_command(), "1")
    }

    /// A listener that exits [`SLOW_SHUTDOWN`] after SIGTERM.
    fn start_slow() -> Self {
        Self::spawn(Self::helper_command(), "slow")
    }

    /// A listener that ignores SIGTERM. An ignored signal stays ignored across `exec`.
    fn start_ignoring_sigterm() -> Self {
        let mut command = StdCommand::new("sh");
        command
            .arg("-c")
            .arg("trap '' TERM; exec \"$0\" \"$@\"")
            .arg(std::env::current_exe().expect("test binary path"));
        Self::spawn(command, "1")
    }

    fn helper_command() -> StdCommand {
        StdCommand::new(std::env::current_exe().expect("test binary path"))
    }

    fn spawn(mut command: StdCommand, mode: &str) -> Self {
        let mut child = command
            .args([
                "--exact",
                "listener_helper",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(HELPER_ENV, mode)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the listener");
        // The test harness prints `test listener_helper ... ` without a newline first, so
        // the marker is looked for anywhere in a line. Reading happens on a thread so a
        // listener that never reports fails the test instead of hanging it.
        let stdout = child.stdout.take().expect("listener stdout");
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let port = BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
                .find_map(|line| line.split_once("LISTENING ")?.1.trim().parse::<u16>().ok());
            // The receiver is gone only if the test already gave up.
            let _ = sender.send(port);
        });
        let Ok(Some(port)) = receiver.recv_timeout(Duration::from_secs(10)) else {
            // Best effort: the test is failing anyway.
            let _ = child.kill();
            let _ = child.wait();
            panic!("the listener did not report its port within 10 seconds");
        };
        let pid = child.id();
        let waiter = thread::spawn(move || child.wait().expect("wait for the listener"));
        Self {
            pid,
            port,
            waiter: Some(waiter),
        }
    }

    fn is_running(&self) -> bool {
        self.waiter
            .as_ref()
            .is_some_and(|waiter| !waiter.is_finished())
    }

    /// Waits up to 5 seconds for the listener to exit and returns how it exited.
    fn wait_for_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.is_running() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!self.is_running(), "listener {} did not exit", self.pid);
        self.waiter
            .take()
            .expect("listener is tracked")
            .join()
            .expect("waiter thread")
    }
}

impl Drop for Listener {
    /// Stops a listener left running by a failed test.
    fn drop(&mut self) {
        if let Some(waiter) = self.waiter.take() {
            if !waiter.is_finished() {
                // Best effort: the waiter below reaps the process either way.
                let _ = StdCommand::new("kill")
                    .args(["-KILL", &self.pid.to_string()])
                    .status();
            }
            let _ = waiter.join();
        }
    }
}

/// The listener's folder as killport shows it: the folder the tests run in, which the
/// listener inherits, with the home folder as `~`.
fn listener_folder() -> String {
    killport::display::folder(&listener_cwd(), std::env::var("HOME").ok().as_deref())
}

fn listener_cwd() -> String {
    std::env::current_dir()
        .and_then(std::fs::canonicalize)
        .expect("current directory")
        .to_string_lossy()
        .into_owned()
}

/// killport with stdin that is not a terminal, so it never prompts.
fn killport() -> Command {
    let mut command = Command::cargo_bin("killport").expect("the killport binary is built");
    command.write_stdin("");
    command
}

#[test]
fn kill_stops_the_listener_with_sigterm() {
    let mut listener = Listener::start();

    killport()
        .args(["--kill", &listener.port.to_string()])
        .assert()
        .success()
        .stdout(predicate::str::contains("Killed "))
        .stdout(predicate::str::contains(format!(
            "(PID {}) in {} on port :{}",
            listener.pid,
            listener_folder(),
            listener.port
        )));

    assert_eq!(listener.wait_for_exit().signal(), Some(SIGTERM));
}

#[test]
fn json_shows_the_listener_command_and_folder() {
    let listener = Listener::start();

    let output = killport()
        .args(["--json", "--port", &listener.port.to_string()])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let entries: serde_json::Value = serde_json::from_slice(&output).expect("stdout is JSON");
    let entry = &entries[0];

    assert_eq!(entry["pid"], listener.pid);
    let exe = std::env::current_exe().expect("test binary path");
    let name = exe.file_name().expect("file name").to_string_lossy();
    let command = entry["command"].as_str().expect("command is a string");
    assert!(command.contains(&*name), "{command}");
    assert!(command.contains("listener_helper"), "{command}");
    assert_eq!(entry["cwd"], listener_cwd());
}

#[test]
fn a_slow_shutdown_counts_as_killed() {
    let mut listener = Listener::start_slow();
    let started = Instant::now();

    killport()
        .args(["--kill", &listener.port.to_string()])
        .assert()
        .success()
        .stdout(predicate::str::contains("Killed "))
        .stderr(predicate::str::contains("still running").not());

    // killport waited for the shutdown rather than giving up early.
    assert!(started.elapsed() >= SLOW_SHUTDOWN);
    assert_eq!(listener.wait_for_exit().code(), Some(0));
}

#[test]
fn force_sends_sigkill() {
    let mut listener = Listener::start();

    killport()
        .args(["--kill", &listener.port.to_string(), "--force"])
        .assert()
        .success();

    assert_eq!(listener.wait_for_exit().signal(), Some(SIGKILL));
}

#[test]
fn a_listener_that_ignores_sigterm_needs_force() {
    let mut listener = Listener::start_ignoring_sigterm();
    let port = listener.port.to_string();

    killport()
        .args(["--kill", &port])
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains("Process is still running..."))
        .stderr(predicate::str::contains(
            "Process is still running. Re-run with --force to send SIGKILL.",
        ));
    assert!(listener.is_running(), "SIGTERM should have been ignored");

    killport()
        .args(["--kill", &port, "--force"])
        .assert()
        .success();
    assert_eq!(listener.wait_for_exit().signal(), Some(SIGKILL));
}

#[test]
fn port_with_no_listener_is_an_error() {
    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("find a free port")
        .port();

    killport()
        .args(["--kill", &port.to_string()])
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains(format!(
            "No process found listening on port :{port}"
        )));
}

#[test]
fn process_filter_finds_what_to_kill_by_its_command_line() {
    // The listener's name is the test binary's, cut to 9 characters; only its command
    // line holds `listener_helper`.
    let mut listener = Listener::start();

    killport()
        .args([
            "--kill",
            &listener.port.to_string(),
            "--process",
            "LISTENER_HELPER",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "(PID {}) in {} on port :{}",
            listener.pid,
            listener_folder(),
            listener.port
        )));

    assert_eq!(listener.wait_for_exit().signal(), Some(SIGTERM));
}

#[test]
fn filters_apply_before_choosing_what_to_kill() {
    let listener = Listener::start();

    killport()
        .args([
            "--kill",
            &listener.port.to_string(),
            "--process",
            "no-such-process-name-for-killport-tests",
        ])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "No process found listening on port",
        ));

    assert!(listener.is_running());
}
