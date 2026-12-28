//! End-to-end checks of `--kill`, and of the command and folder `--json` shows. Each test
//! starts its own listener and kills only that.
//!
//! The listener is this test binary run again with [`HELPER_ENV`] set: the
//! `listener_helper` test then binds a free port, prints it, and waits to be killed.
//!
//! [`answer_in_terminal`] gives killport a pretend terminal, for tests of its questions.
//!
//! Docker tests never run the real `docker`: [`FakeDocker`] puts a script of that name
//! first on killport's PATH.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use assert_cmd::Command;
use predicates::prelude::*;
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

const HELPER_ENV: &str = "KILLPORT_TEST_LISTENER";
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;

/// How long the slow listener takes to shut down after SIGTERM.
const SLOW_SHUTDOWN: Duration = Duration::from_secs(1);

/// Not a real test: runs only as the listener started by [`Listener::start`].
/// With `KILLPORT_TEST_LISTENER=slow` it exits [`SLOW_SHUTDOWN`] after SIGTERM, like a
/// server closing its connections. With `pair` it also listens on the next port up.
#[test]
fn listener_helper() {
    let Some(mode) = std::env::var_os(HELPER_ENV) else {
        return;
    };
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a free port");
    let port = listener.local_addr().expect("local address").port();

    if mode == "pair" {
        let (first, _listeners) = bind_two_ports_in_a_row();
        println!("LISTENING {first}");
        loop {
            thread::sleep(Duration::from_secs(60));
        }
    }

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

/// Binds a free port and the port after it. Returns the first one.
fn bind_two_ports_in_a_row() -> (u16, [TcpListener; 2]) {
    for _ in 0..100 {
        let first = TcpListener::bind("127.0.0.1:0").expect("bind a free port");
        let port = first.local_addr().expect("local address").port();
        if let Some(next) = port.checked_add(1)
            && let Ok(second) = TcpListener::bind(("127.0.0.1", next))
        {
            return (port, [first, second]);
        }
    }
    panic!("no two free ports in a row");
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
        let program = std::env::current_exe().expect("test binary path");
        Self::spawn(Self::ignoring_sigterm(&program), "1")
    }

    /// Runs `program` with SIGTERM ignored.
    fn ignoring_sigterm(program: &Path) -> StdCommand {
        let mut command = StdCommand::new("sh");
        command
            .arg("-c")
            .arg("trap '' TERM; exec \"$0\" \"$@\"")
            .arg(program);
        command
    }

    /// A listener run from a copy of this test binary named `com.docker.backend`, so
    /// killport sees Docker Desktop's port forwarder.
    fn start_as_docker_forwarder(dir: &Path) -> Self {
        Self::start_copy(dir, "com.docker.backend", "1")
    }

    /// A listener run from a copy of this test binary in `dir`. Tests that kill a range
    /// filter by that folder, so they can't reach any other process on this computer.
    fn start_copy(dir: &Path, name: &str, mode: &str) -> Self {
        let copy = dir.join(name);
        fs::copy(std::env::current_exe().expect("test binary path"), &copy)
            .expect("copy the test binary");
        Self::spawn(StdCommand::new(copy), mode)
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

/// Runs killport in a pretend terminal and types `answer` when it asks a question. With
/// `hide_stderr`, stderr is discarded, as with `2>/dev/null`. Returns the exit code and
/// what the terminal showed.
fn answer_in_terminal(args: &[&str], answer: &str, hide_stderr: bool) -> (Option<i32>, String) {
    let terminal = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("open a terminal");
    grantpt(&terminal).expect("grant the terminal");
    unlockpt(&terminal).expect("unlock the terminal");
    let name = ptsname(&terminal, Vec::new()).expect("terminal name");
    let open_end = || {
        File::options()
            .read(true)
            .write(true)
            .open(OsStr::from_bytes(name.to_bytes()))
            .map(Stdio::from)
            .expect("open the terminal's program end")
    };
    // The command holds the program end, so it goes out of scope as soon as it has started.
    let mut child = StdCommand::new(env!("CARGO_BIN_EXE_killport"))
        .args(args)
        .env("NO_COLOR", "1")
        .stdin(open_end())
        .stdout(open_end())
        .stderr(if hide_stderr {
            Stdio::null()
        } else {
            open_end()
        })
        .spawn()
        .expect("start killport");

    let mut terminal = File::from(terminal);
    let mut screen = terminal.try_clone().expect("second handle to the terminal");
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut buffer = [0; 4096];
        // Reading ends or fails once killport has exited.
        while let Ok(count @ 1..) = screen.read(&mut buffer) {
            if sender.send(buffer[..count].to_vec()).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut shown = Vec::new();
    let mut answered = false;
    loop {
        match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(bytes) => shown.extend(bytes),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Best effort: the test is failing anyway.
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "killport did not exit within 10 seconds: {}",
                    String::from_utf8_lossy(&shown)
                );
            }
        }
        if !answered && String::from_utf8_lossy(&shown).contains("(y/N)") {
            terminal
                .write_all(answer.as_bytes())
                .expect("type the answer");
            answered = true;
        }
    }
    let code = child.wait().expect("wait for killport").code();
    (code, String::from_utf8_lossy(&shown).into_owned())
}

#[test]
fn an_unknown_process_is_killed_only_after_a_yes() {
    let dir = ScratchDir::new("ask");
    let mut listener = Listener::start_copy(&dir.0, "unknown-tool", "1");
    let port = listener.port.to_string();

    // Enter, no and Esc.
    for answer in ["\r", "n\r", "\u{1b}"] {
        // `--force` says how to kill, not whether to.
        for args in [&["--kill", &port][..], &["--kill", &port, "--force"]] {
            let (code, screen) = answer_in_terminal(args, answer, false);
            assert_eq!(code, Some(1), "{args:?} {answer:?}: {screen}");
            assert!(screen.contains("Unknown process:"), "{screen}");
            assert!(screen.contains("listener_helper"), "{screen}");
            assert!(screen.contains("Cancelled."), "{screen}");
            assert!(listener.is_running(), "{args:?} {answer:?}: {screen}");
        }
    }

    let (code, screen) = answer_in_terminal(&["--kill", &port], "y\r", false);
    assert_eq!(code, Some(0), "{screen}");
    assert!(screen.contains("Killed unknown-tool"), "{screen}");
    assert_eq!(listener.wait_for_exit().signal(), Some(SIGTERM));
}

#[test]
fn yes_skips_the_question_about_an_unknown_process() {
    let dir = ScratchDir::new("ask-yes");
    let mut listener = Listener::start_copy(&dir.0, "unknown-tool", "1");

    let args = ["--kill", &listener.port.to_string(), "--yes"];
    let (code, screen) = answer_in_terminal(&args, "n\r", false);

    assert_eq!(code, Some(0), "{screen}");
    assert!(!screen.contains("(y/N)"), "{screen}");
    assert_eq!(listener.wait_for_exit().signal(), Some(SIGTERM));
}

#[test]
fn one_no_leaves_every_port_running_and_known_processes_do_not_ask() {
    let dir = ScratchDir::new("ask-several");
    let unknown = Listener::start_copy(&dir.0, "unknown-tool", "1");
    let mut known = Listener::start_copy(&dir.0, "node-server", "1");
    let (unknown_port, known_port) = (unknown.port.to_string(), known.port.to_string());

    let args = ["--kill", &known_port, &unknown_port];
    let (code, screen) = answer_in_terminal(&args, "n\r", false);
    assert_eq!(code, Some(1), "{screen}");
    assert!(screen.contains("Stop all 2?"), "{screen}");
    assert!(unknown.is_running() && known.is_running(), "{screen}");

    let (code, screen) = answer_in_terminal(&["--kill", &known_port], "n\r", false);
    assert_eq!(code, Some(0), "{screen}");
    assert!(!screen.contains("(y/N)"), "{screen}");
    assert_eq!(known.wait_for_exit().signal(), Some(SIGTERM));
}

/// Questions are drawn on stderr. Waiting for an answer to a hidden one would hang.
#[test]
fn a_question_nobody_can_see_is_not_asked() {
    let dir = ScratchDir::new("ask-hidden");
    let mut listener = Listener::start_copy(&dir.0, "unknown-tool", "1");
    let port = listener.port.to_string();

    let range = format!("{port}-{port}");
    let args = ["--kill", &range, "--process", &dir.name()];
    let (code, screen) = answer_in_terminal(&args, "", true);
    assert_eq!(code, Some(1), "{screen}");
    assert!(listener.is_running(), "{screen}");

    let (code, screen) = answer_in_terminal(&["--kill", &port], "", true);
    assert_eq!(code, Some(0), "{screen}");
    assert_eq!(listener.wait_for_exit().signal(), Some(SIGTERM));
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

/// Scripts can't answer a question, so a port they name is killed as before, even when
/// the process is unknown. Its command line may hold secrets, so it stays out of the output.
#[test]
fn an_unknown_process_is_killed_without_a_question_outside_a_terminal() {
    let dir = ScratchDir::new("unknown");
    let mut listener = Listener::start_copy(&dir.0, "unknown-tool", "1");
    assert_eq!(
        killport::safety::classify(listener.port, "unknown-tool"),
        killport::safety::Label::Check
    );

    killport()
        .args(["--kill", &listener.port.to_string()])
        .assert()
        .success()
        .stdout(predicate::str::contains("Killed unknown-tool"))
        .stdout(predicate::str::contains("listener_helper").not())
        .stderr(predicate::str::contains("Unknown process").not())
        .stderr(predicate::str::contains("listener_helper").not());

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
fn several_ports_are_killed_in_one_go() {
    let mut first = Listener::start();
    let mut second = Listener::start();

    killport()
        .args(["--kill", &first.port.to_string(), &second.port.to_string()])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!("on port :{}", first.port)))
        .stdout(predicate::str::contains(format!(
            "on port :{}",
            second.port
        )));

    assert_eq!(first.wait_for_exit().signal(), Some(SIGTERM));
    assert_eq!(second.wait_for_exit().signal(), Some(SIGTERM));
}

#[test]
fn a_free_port_in_the_list_fails_but_the_rest_are_killed() {
    let dir = ScratchDir::new("free-port");
    let mut listener = Listener::start_copy(&dir.0, "killport-listed", "1");
    let free = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("find a free port")
        .port();

    killport()
        .args(["--kill", &free.to_string(), &listener.port.to_string()])
        .args(["--process", &dir.name()])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(format!(
            "on port :{}",
            listener.port
        )))
        .stderr(predicate::str::contains(format!(
            "No process found listening on port :{free}"
        )));

    assert_eq!(listener.wait_for_exit().signal(), Some(SIGTERM));
}

#[test]
fn a_process_on_two_ports_is_killed_once() {
    let dir = ScratchDir::new("pair");
    let mut listener = Listener::start_copy(&dir.0, "killport-pair", "pair");
    let next = listener.port + 1;

    killport()
        .args(["--kill", &listener.port.to_string(), &next.to_string()])
        .args(["--process", &dir.name()])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "on port :{}",
            listener.port
        )))
        .stdout(predicate::str::contains(format!("on port :{next}")))
        // Reported for both ports, not as "already exited" for the second.
        .stdout(predicate::str::contains("Killed ").count(2));

    assert_eq!(listener.wait_for_exit().signal(), Some(SIGTERM));
}

#[test]
fn a_range_needs_yes_when_it_cannot_ask() {
    let dir = ScratchDir::new("range");
    let mut listener = Listener::start_copy(&dir.0, "killport-range", "pair");
    let range = format!("{}-{}", listener.port, listener.port + 1);
    let kill_range = || {
        let mut command = killport();
        command.args(["--kill", &range, "--process", &dir.name()]);
        command
    };

    kill_range()
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains("In use:"))
        .stderr(predicate::str::contains("listener_helper").not())
        .stderr(predicate::str::contains(format!("(PID {})", listener.pid)))
        .stderr(predicate::str::contains("Re-run with --yes"));
    assert!(listener.is_running());

    kill_range().arg("--yes").assert().success();
    assert_eq!(listener.wait_for_exit().signal(), Some(SIGTERM));
}

#[test]
fn a_process_that_survives_is_reported_on_each_port() {
    let dir = ScratchDir::new("survivor");
    let copy = dir.0.join("killport-survivor");
    fs::copy(std::env::current_exe().expect("test binary path"), &copy)
        .expect("copy the test binary");
    let listener = Listener::spawn(Listener::ignoring_sigterm(&copy), "pair");
    let next = listener.port + 1;

    killport()
        .args(["--kill", &listener.port.to_string(), &next.to_string()])
        .args(["--process", &dir.name()])
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains(format!(
            "on port :{}",
            listener.port
        )))
        .stderr(predicate::str::contains(format!(
            "Port :{next} is still in use by the same process"
        )));

    assert!(listener.is_running());
}

#[test]
fn an_empty_range_is_an_error() {
    killport()
        .args(["--kill", "3000-3010"])
        .args(["--process", "no-such-process-name-for-killport-tests"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(predicate::str::contains(
            "No process found listening on ports :3000-3010",
        ));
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

/// A directory of one test's own under the system temp directory, removed on drop.
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(test: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("killport-test-{}-{test}", std::process::id()));
        // Best effort: a directory left by an earlier crash would make `create_dir` fail.
        let _ = fs::remove_dir_all(&path);
        fs::create_dir(&path).expect("create the scratch directory");
        Self(path)
    }

    /// The folder's own name, which no other process's command line contains.
    fn name(&self) -> String {
        let name = self.0.file_name().expect("the directory has a name");
        name.to_string_lossy().into_owned()
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        // Best effort: a leftover temp directory harms nothing.
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What the fake `docker ps` answers.
#[derive(Clone, Copy)]
enum Ps {
    /// Lists container `fake-web` (ID `0123abcd`) publishing the listener's port.
    ListsTheContainer,
    /// Lists no container.
    ListsNothing,
    /// Fails like `docker ps` with a stopped daemon.
    Fails,
}

/// A fake Docker for one test: a listener that looks like Docker's port forwarder, and a
/// `docker` script that records its arguments. The script's `stop` and `kill` end the
/// listener with SIGINT, a signal killport never sends, so a listener that exits with
/// SIGINT was stopped through `docker`.
struct FakeDocker {
    listener: Listener,
    dir: ScratchDir,
}

impl FakeDocker {
    const ID: &str = "0123abcd";
    const NAME: &str = "fake-web";

    fn start(test: &str, ps: Ps) -> Self {
        let dir = ScratchDir::new(test);
        let listener = Listener::start_as_docker_forwarder(&dir.0);

        let ps_answer = match ps {
            Ps::ListsTheContainer => format!(
                "printf '%s\\t%s\\t%s\\n' {} {} '127.0.0.1:{}->80/tcp'",
                Self::ID,
                Self::NAME,
                listener.port
            ),
            Ps::ListsNothing => ":".to_owned(),
            Ps::Fails => "echo 'Cannot connect to the Docker daemon' >&2; exit 1".to_owned(),
        };
        let script = format!(
            "#!/bin/sh\n\
             echo \"$*\" >> '{log}'\n\
             case \"$1\" in\n\
             ps) {ps_answer} ;;\n\
             stop|kill) kill -INT {pid}; echo \"$2\" ;;\n\
             *) exit 64 ;;\n\
             esac\n",
            log = dir.0.join("docker.log").display(),
            pid = listener.pid,
        );
        let docker = dir.0.join("docker");
        fs::write(&docker, script).expect("write the fake docker");
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755))
            .expect("make the fake docker executable");

        Self { listener, dir }
    }

    /// killport with the fake `docker` first on PATH, followed by the system directories
    /// that hold `lsof`, `ps` and `sh`.
    fn killport(&self) -> Command {
        let mut command = killport();
        command.env(
            "PATH",
            format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.dir.0.display()),
        );
        command
    }

    fn port(&self) -> String {
        self.listener.port.to_string()
    }

    /// The `docker` commands run so far, one per line.
    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.dir.0.join("docker.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Whether the fake `docker stop` or `docker kill` ran.
    fn stopped_anything(&self) -> bool {
        self.calls()
            .iter()
            .any(|call| call.starts_with("stop") || call.starts_with("kill"))
    }
}

#[test]
fn kill_on_a_docker_port_stops_the_container_not_docker() {
    let mut docker = FakeDocker::start("docker-stop", Ps::ListsTheContainer);

    docker
        .killport()
        .args(["--kill", &docker.port()])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "Stopped container fake-web on port :{}",
            docker.port()
        )));

    assert!(
        docker.calls().contains(&format!("stop {}", FakeDocker::ID)),
        "{:?}",
        docker.calls()
    );
    assert_eq!(docker.listener.wait_for_exit().signal(), Some(SIGINT));
}

#[test]
fn force_on_a_docker_port_kills_the_container() {
    let mut docker = FakeDocker::start("docker-kill", Ps::ListsTheContainer);

    docker
        .killport()
        .args(["--kill", &docker.port(), "--force"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Killed container fake-web"));

    assert!(
        docker.calls().contains(&format!("kill {}", FakeDocker::ID)),
        "{:?}",
        docker.calls()
    );
    assert_eq!(docker.listener.wait_for_exit().signal(), Some(SIGINT));
}

#[test]
fn a_docker_port_without_a_container_is_never_killed() {
    for (test, ps) in [
        ("docker-no-container", Ps::ListsNothing),
        ("docker-daemon-down", Ps::Fails),
    ] {
        let docker = FakeDocker::start(test, ps);

        for extra in [&[][..], &["--force", "--allow-protected"]] {
            docker
                .killport()
                .args(["--kill", &docker.port()])
                .args(extra)
                .assert()
                .code(1)
                .stdout("")
                .stderr(predicate::str::contains("Refusing to kill Docker"))
                .stderr(predicate::str::contains("docker stop"));
        }

        assert!(docker.listener.is_running(), "{test}");
        assert!(!docker.stopped_anything(), "{test}: {:?}", docker.calls());
    }
}

#[test]
fn a_stopped_docker_daemon_is_not_an_error() {
    let docker = FakeDocker::start("docker-daemon-down-json", Ps::Fails);

    let output = docker
        .killport()
        .args(["--json", "--port", &docker.port()])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).expect("stdout is JSON");

    assert_eq!(json.as_array().map(Vec::len), Some(1), "{json}");
    assert!(
        json[0]["process"]
            .as_str()
            .is_some_and(|process| process.starts_with("com.docke")),
        "{json}"
    );
    assert_eq!(json[0]["container"], serde_json::Value::Null);
    assert!(docker.calls().iter().any(|call| call.starts_with("ps")));
}

#[test]
fn json_table_and_filter_show_the_container() {
    let docker = FakeDocker::start("docker-show", Ps::ListsTheContainer);

    let output = docker
        .killport()
        .args(["--json", "--process", FakeDocker::NAME])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).expect("stdout is JSON");
    assert_eq!(json.as_array().map(Vec::len), Some(1), "{json}");
    assert_eq!(json[0]["port"], docker.listener.port);
    assert_eq!(json[0]["container"], FakeDocker::NAME);

    docker
        .killport()
        .args(["--port", &docker.port()])
        .assert()
        .success()
        .stdout(predicate::str::contains(FakeDocker::NAME))
        .stdout(predicate::str::contains("docker"))
        .stdout(predicate::str::contains("YOUR SERVERS"));

    assert!(!docker.stopped_anything(), "{:?}", docker.calls());
}
