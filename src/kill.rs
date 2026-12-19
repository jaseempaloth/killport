//! Killing the process on a port: `--kill`, `--force` and `--allow-protected`.
//!
//! [`action_for`] decides what killing an entry means; [`perform`] carries it out. A
//! port owned by Docker's port forwarder stops its container and never signals Docker.

use std::io::IsTerminal;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use rustix::io::Errno;
use rustix::process::{Pid, Signal};

use crate::display::{Theme, in_folder, paint, paint_prompt, printable, start_spinner};
use crate::docker::{self, Container};
use crate::ports::PortEntry;
use crate::safety::{self, Label, Level};

/// How long to wait after a signal for the process to exit. Servers often take a moment
/// to close connections or write files after SIGTERM.
const EXIT_TIMEOUT: Duration = Duration::from_secs(3);
/// How often to check whether the process has exited while waiting.
const EXIT_POLL: Duration = Duration::from_millis(100);
/// Folders in messages are shown whole, however long.
const FULL_FOLDER: usize = usize::MAX;

/// Why killport will not act on a port.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal<'a> {
    /// Nothing is listening on the port (after the `--port`/`--process` filters).
    NotFound,
    /// The process is protected and `--allow-protected` was not given.
    Protected { target: &'a PortEntry, label: Label },
    /// Docker's port forwarder owns the port, but `docker ps` named no container for it.
    /// The only process left to kill is Docker itself, so nothing allows this.
    NoContainer { target: &'a PortEntry },
}

/// What killing an entry means.
#[derive(Debug, PartialEq, Eq)]
pub enum Action<'a> {
    /// Signal the process.
    Signal(&'a PortEntry),
    /// Stop the Docker container that publishes the port.
    StopContainer {
        target: &'a PortEntry,
        container: &'a Container,
    },
}

/// Picks the entry to kill on `port`, the first one listed (the lowest PID), and decides
/// what killing it means with [`action_for`].
///
/// # Errors
///
/// Refuses when nothing listens on the port, or when [`action_for`] refuses.
pub fn choose_target(
    ports: &[PortEntry],
    port: u16,
    allow_protected: bool,
) -> Result<Action<'_>, Refusal<'_>> {
    let target = ports
        .iter()
        .find(|entry| entry.port == port)
        .ok_or(Refusal::NotFound)?;
    action_for(target, allow_protected)
}

/// Decides what killing `target` means. A Docker-owned port stops its container; any
/// other process is signalled.
///
/// # Errors
///
/// Refuses a Docker-owned port with no container, whatever `allow_protected` says, and a
/// protected process when `allow_protected` is false.
pub fn action_for(target: &PortEntry, allow_protected: bool) -> Result<Action<'_>, Refusal<'_>> {
    if docker::is_docker_owner(&target.process) {
        return match &target.container {
            Some(container) => Ok(Action::StopContainer { target, container }),
            None => Err(Refusal::NoContainer { target }),
        };
    }
    let label = safety::classify(target.port, &target.process);
    if label.level() == Level::Protected && !allow_protected {
        return Err(Refusal::Protected { target, label });
    }
    Ok(Action::Signal(target))
}

/// Runs `--kill <port>` against the scanned ports and returns the exit code.
pub fn direct_kill(
    ports: &[PortEntry],
    port: u16,
    force: bool,
    allow_protected: bool,
    theme: &Theme,
) -> ExitCode {
    match choose_target(ports, port, allow_protected) {
        Ok(action) => {
            let can_prompt = std::io::stdin().is_terminal();
            if perform(&action, force, can_prompt, theme) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(refusal) => {
            print_refusal(&refusal, port, theme);
            ExitCode::FAILURE
        }
    }
}

/// Prints why killport won't act on `port`, on stderr.
pub fn print_refusal(refusal: &Refusal<'_>, port: u16, theme: &Theme) {
    match refusal {
        Refusal::NotFound => {
            anstream::eprintln!(
                "\n  {} No process found listening on port {}\n",
                paint(theme.danger, "✗"),
                paint(theme.port, format!(":{port}")),
            );
        }
        Refusal::Protected { target, label } => {
            anstream::eprintln!(
                "\n  {} Refusing to kill protected {} process {} (PID {}){} on {}",
                paint(theme.danger, "✗"),
                label.as_str(),
                paint(theme.process, printable(&target.process)),
                paint(theme.pid, target.pid),
                paint(theme.folder, in_folder(&target.cwd, FULL_FOLDER)),
                paint(theme.port, format!(":{}", target.port)),
            );
            let reason = printable(&label.reason(&target.process));
            anstream::eprintln!(
                "    {}\n",
                paint(
                    theme.muted,
                    format!("{reason} Re-run with --allow-protected if you are sure.")
                ),
            );
        }
        Refusal::NoContainer { target } => {
            anstream::eprintln!(
                "\n  {} Refusing to kill Docker ({}, PID {}) on {}",
                paint(theme.danger, "✗"),
                paint(theme.process, printable(&target.process)),
                paint(theme.pid, target.pid),
                paint(theme.port, format!(":{}", target.port)),
            );
            anstream::eprintln!(
                "    {}\n",
                paint(
                    theme.muted,
                    "Docker forwards this port, but `docker ps` named no container for it, \
                     and killport won't kill Docker's own process. \
                     Stop the container with `docker stop` instead."
                ),
            );
        }
    }
}

/// Carries out `action` and reports the result. Returns whether it succeeded.
pub fn perform(action: &Action<'_>, force: bool, can_prompt: bool, theme: &Theme) -> bool {
    match action {
        Action::Signal(target) => perform_kill(target, force, can_prompt, theme),
        Action::StopContainer { target, container } => {
            stop_container(target, container, force, theme)
        }
    }
}

/// Runs `docker stop`, or `docker kill` when `force`, and reports the result. Docker
/// waits for the container to exit before it answers.
fn stop_container(target: &PortEntry, container: &Container, force: bool, theme: &Theme) -> bool {
    let name = printable(&container.name);
    let (verb, done) = if force {
        ("kill", "Killed")
    } else {
        ("stop", "Stopped")
    };
    let spinner = start_spinner(format!("Running docker {verb} {name}..."));
    let result = docker::stop(container, force);
    spinner.finish_and_clear();

    match result {
        Ok(()) => {
            anstream::println!(
                "\n  {} {done} container {} on port {}\n",
                paint(theme.accent, "✓"),
                paint(theme.process, &name),
                paint(theme.port, format!(":{}", target.port)),
            );
            true
        }
        Err(reason) => {
            anstream::eprintln!(
                "\n  {} Failed to {verb} container {} on port {}",
                paint(theme.danger, "✗"),
                paint(theme.process, &name),
                paint(theme.port, format!(":{}", target.port)),
            );
            anstream::eprintln!("    {}\n", paint(theme.muted, printable(&reason)));
            false
        }
    }
}

/// Sends SIGTERM, or SIGKILL when `force`, waits up to [`EXIT_TIMEOUT`] for the process
/// to exit, and reports the result. If the process survives SIGTERM and `can_prompt`,
/// asks whether to send SIGKILL. Returns whether the process exited.
///
/// Reached only through [`perform`], so a Docker-owned PID is never signalled.
fn perform_kill(target: &PortEntry, force: bool, can_prompt: bool, theme: &Theme) -> bool {
    let (signal, signal_name) = if force {
        (Signal::KILL, "SIGKILL")
    } else {
        (Signal::TERM, "SIGTERM")
    };
    let spinner = start_spinner(format!("Sending {signal_name} to PID {}...", target.pid));

    if let Err(err) = send_signal(target.pid, signal) {
        spinner.finish_and_clear();
        print_kill_error(target, &err.message(), theme);
        return false;
    }
    let exited = wait_for_exit(target.pid, EXIT_TIMEOUT);
    spinner.finish_and_clear();

    if exited {
        print_kill_success(target, theme);
        return true;
    }

    anstream::eprintln!("{} Process is still running...", paint(theme.warn, "⚠"));
    if force {
        print_kill_error(target, "Process is still running.", theme);
        return false;
    }
    if !can_prompt {
        print_kill_error(
            target,
            "Process is still running. Re-run with --force to send SIGKILL.",
            theme,
        );
        return false;
    }
    if confirm_force_kill(theme) {
        // It may have finished shutting down while the prompt was open: the port is
        // free, so that counts as success rather than a "No such process" failure.
        if !is_running(target.pid) {
            print_kill_success(target, theme);
            return true;
        }
        return perform_kill(target, true, can_prompt, theme);
    }
    anstream::println!("\n  {}\n", paint(theme.muted, "Left process running."));
    false
}

/// Checks every [`EXIT_POLL`] until the process is gone or `timeout` passes.
/// Returns whether it exited.
fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        thread::sleep(EXIT_POLL);
        if !is_running(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
    }
}

fn print_kill_success(target: &PortEntry, theme: &Theme) {
    anstream::println!(
        "\n  {} Killed {} (PID {}){} on port {}\n",
        paint(theme.accent, "✓"),
        paint(theme.process, printable(&target.process)),
        paint(theme.pid, target.pid),
        paint(theme.folder, in_folder(&target.cwd, FULL_FOLDER)),
        paint(theme.port, format!(":{}", target.port)),
    );
}

/// Asks `Process didn't exit. Force kill (SIGKILL)?`, defaulting to no.
fn confirm_force_kill(theme: &Theme) -> bool {
    let message = format!(
        "{}  Process didn't exit. Force kill (SIGKILL)?",
        paint_prompt(theme.warn, "⚠")
    );
    // Esc, Ctrl-C or a failed prompt count as no: the process is left running.
    inquire::Confirm::new(&message)
        .with_default(false)
        .prompt()
        .unwrap_or(false)
}

fn print_kill_error(target: &PortEntry, reason: &str, theme: &Theme) {
    anstream::eprintln!(
        "\n  {} Failed to kill {} (PID {}){} on port {}",
        paint(theme.danger, "✗"),
        paint(theme.process, printable(&target.process)),
        paint(theme.pid, target.pid),
        paint(theme.folder, in_folder(&target.cwd, FULL_FOLDER)),
        paint(theme.port, format!(":{}", target.port)),
    );
    anstream::eprintln!("    {}\n", paint(theme.muted, reason));
}

/// Why a signal could not be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KillError {
    /// The scanned PID is not one `kill` can safely be given.
    InvalidPid(u32),
    Os(Errno),
}

impl KillError {
    fn message(self) -> String {
        match self {
            Self::InvalidPid(pid) => format!("{pid} is not a valid PID."),
            Self::Os(errno) if errno == Errno::PERM => {
                "Permission denied. Try running with sudo.".to_owned()
            }
            Self::Os(errno) if errno == Errno::SRCH => {
                "No such process. It may have exited already.".to_owned()
            }
            Self::Os(errno) => std::io::Error::from(errno).to_string(),
        }
    }
}

/// Converts a scanned PID into one `kill` accepts, or `None`.
///
/// `kill` treats 0 and negative PIDs as whole process groups (-1 means every process
/// the user may signal), so they are refused. That includes PIDs above `i32::MAX`,
/// which would turn negative.
fn to_pid(pid: u32) -> Option<Pid> {
    i32::try_from(pid)
        .ok()
        .filter(|&raw| raw > 0)
        .and_then(Pid::from_raw)
}

fn send_signal(pid: u32, signal: Signal) -> Result<(), KillError> {
    let pid = to_pid(pid).ok_or(KillError::InvalidPid(pid))?;
    rustix::process::kill_process(pid, signal).map_err(KillError::Os)
}

/// Whether the process exists. A permission error means it exists but belongs to
/// another user.
fn is_running(pid: u32) -> bool {
    to_pid(pid).is_some_and(|pid| match rustix::process::test_kill_process(pid) {
        Ok(()) => true,
        Err(errno) => errno == Errno::PERM,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{Protocol, State, UNKNOWN};

    fn entry(port: u16, pid: u32, process: &str) -> PortEntry {
        PortEntry {
            protocol: Protocol::Tcp,
            local_address: "0.0.0.0".to_owned(),
            port,
            pid,
            process: process.to_owned(),
            user: "dev".to_owned(),
            state: State::Listen,
            command: UNKNOWN.to_owned(),
            cwd: UNKNOWN.to_owned(),
            container: None,
        }
    }

    fn docker_entry(port: u16, process: &str, container: Option<&str>) -> PortEntry {
        PortEntry {
            container: container.map(|name| Container {
                id: "4f2a9c1b7e3d".to_owned(),
                name: name.to_owned(),
            }),
            ..entry(port, 11684, process)
        }
    }

    #[test]
    fn target_is_the_first_entry_on_the_port() {
        let ports = vec![
            entry(3000, 10, "node"),
            entry(3000, 20, "node"),
            entry(8080, 5, "java"),
        ];

        assert_eq!(
            choose_target(&ports, 3000, false),
            Ok(Action::Signal(&ports[0]))
        );
        assert_eq!(
            choose_target(&ports, 8080, false),
            Ok(Action::Signal(&ports[2]))
        );
    }

    #[test]
    fn nothing_on_the_port_is_refused() {
        let ports = vec![entry(3000, 10, "node")];
        assert_eq!(choose_target(&ports, 4000, false), Err(Refusal::NotFound));
        assert_eq!(choose_target(&[], 3000, true), Err(Refusal::NotFound));
    }

    #[test]
    fn protected_entries_need_allow_protected() {
        let ports = vec![entry(80, 1, "nginx"), entry(5000, 916, "ControlCe")];

        assert_eq!(
            choose_target(&ports, 80, false),
            Err(Refusal::Protected {
                target: &ports[0],
                label: Label::Priv
            })
        );
        assert_eq!(
            choose_target(&ports, 5000, false),
            Err(Refusal::Protected {
                target: &ports[1],
                label: Label::System
            })
        );
        assert_eq!(
            choose_target(&ports, 80, true),
            Ok(Action::Signal(&ports[0]))
        );
        assert_eq!(
            choose_target(&ports, 5000, true),
            Ok(Action::Signal(&ports[1]))
        );
    }

    #[test]
    fn vm_ports_need_allow_protected() {
        // Port 22 too: a VM forwarding a privileged port is refused as a VM, not as priv.
        for (port, process) in [
            (2222, "qemu-syst"),
            (22, "qemu-syst"),
            (8080, "QEMULaunc"),
            (3000, "limactl"),
            (5432, "OrbStack\\"),
        ] {
            let ports = vec![entry(port, 4242, process)];
            assert_eq!(
                choose_target(&ports, port, false),
                Err(Refusal::Protected {
                    target: &ports[0],
                    label: Label::Vm
                }),
                "{process} on {port}"
            );
            assert_eq!(
                choose_target(&ports, port, true),
                Ok(Action::Signal(&ports[0])),
                "{process} on {port}"
            );
        }
    }

    #[test]
    fn caution_entries_are_not_refused() {
        let ports = vec![entry(6379, 42, "redis-server"), entry(9222, 43, "Google")];
        assert_eq!(
            choose_target(&ports, 6379, false),
            Ok(Action::Signal(&ports[0]))
        );
        assert_eq!(
            choose_target(&ports, 9222, false),
            Ok(Action::Signal(&ports[1]))
        );
    }

    #[test]
    fn docker_ports_stop_their_container() {
        // Port 80 too: a container publishing a privileged port is still a container.
        for (port, process) in [
            (5432, "com.docke"),
            (80, "com.docke"),
            (8080, "com.docker.backend"),
        ] {
            let ports = vec![docker_entry(port, process, Some("web-postgres-1"))];
            let container = ports[0].container.as_ref().expect("has a container");

            for allow_protected in [false, true] {
                assert_eq!(
                    choose_target(&ports, port, allow_protected),
                    Ok(Action::StopContainer {
                        target: &ports[0],
                        container
                    }),
                    "{process} on {port}"
                );
            }
        }
    }

    #[test]
    fn docker_ports_without_a_container_are_always_refused() {
        for (port, process) in [(5432, "com.docke"), (80, "com.docker.backend")] {
            let ports = vec![docker_entry(port, process, None)];

            for allow_protected in [false, true] {
                assert_eq!(
                    choose_target(&ports, port, allow_protected),
                    Err(Refusal::NoContainer { target: &ports[0] }),
                    "{process} on {port}"
                );
                assert_eq!(
                    action_for(&ports[0], allow_protected),
                    Err(Refusal::NoContainer { target: &ports[0] })
                );
            }
        }
    }

    #[test]
    fn pids_that_would_signal_a_process_group_are_refused() {
        assert_eq!(to_pid(0), None);
        assert_eq!(to_pid(u32::MAX), None);
        assert_eq!(to_pid(i32::MAX as u32 + 1), None);
        assert_eq!(to_pid(1), Pid::from_raw(1));
        assert_eq!(to_pid(i32::MAX as u32), Pid::from_raw(i32::MAX));
        assert!(!is_running(0));
    }

    #[test]
    fn own_process_is_running() {
        assert!(is_running(std::process::id()));
    }

    #[test]
    fn waiting_gives_up_after_the_timeout() {
        let started = Instant::now();
        assert!(!wait_for_exit(
            std::process::id(),
            Duration::from_millis(250)
        ));
        assert!(started.elapsed() >= Duration::from_millis(250));
    }

    #[test]
    fn waiting_returns_after_one_poll_when_already_gone() {
        let started = Instant::now();
        // PID 0 is never treated as running, and no signal is sent for it.
        assert!(wait_for_exit(0, EXIT_TIMEOUT));
        assert!(started.elapsed() < EXIT_TIMEOUT);
    }

    #[test]
    fn error_messages_match_v1_where_v1_had_one() {
        assert_eq!(
            KillError::Os(Errno::PERM).message(),
            "Permission denied. Try running with sudo."
        );
        assert_eq!(
            KillError::Os(Errno::SRCH).message(),
            "No such process. It may have exited already."
        );
        assert_eq!(KillError::InvalidPid(0).message(), "0 is not a valid PID.");
    }
}
