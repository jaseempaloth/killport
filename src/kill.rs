//! Killing the processes on ports: `--kill`, `--force`, `--yes` and `--allow-protected`.
//!
//! [`action_for`] decides what killing an entry means; [`perform`] carries it out. A
//! port owned by Docker's port forwarder stops its container and never signals Docker.

use std::fmt::{self, Write as _};
use std::io::IsTerminal;
use std::process::ExitCode;
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

use rustix::io::Errno;
use rustix::process::{Pid, Signal};

use crate::cli::Cli;
use crate::display::{Theme, in_folder, paint, paint_prompt, printable, start_spinner, truncate};
use crate::docker::{self, Container};
use crate::ports::{PortEntry, UNKNOWN};
use crate::safety::{self, Label, Level};

/// How long to wait after a signal for the process to exit. Servers often take a moment
/// to close connections or write files after SIGTERM.
const EXIT_TIMEOUT: Duration = Duration::from_secs(3);
/// How often to check whether the process has exited while waiting.
const EXIT_POLL: Duration = Duration::from_millis(100);
/// Folders in messages are shown whole, however long.
const FULL_FOLDER: usize = usize::MAX;
/// The longest command line shown in a question, in characters. Some run to thousands.
const COMMAND_WIDTH: usize = 300;

/// One value given to `--kill`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillTarget {
    Port(u16),
    /// Every port from the first to the last, both included.
    Range(u16, u16),
}

impl FromStr for KillTarget {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let port = |text: &str| {
            text.parse::<u16>()
                .ok()
                .filter(|&port| port > 0)
                .ok_or_else(|| {
                    "expected a port from 1 to 65535, or a range such as 3000-3010".to_owned()
                })
        };
        let Some((first, last)) = text.split_once('-') else {
            return port(text).map(Self::Port);
        };
        let (first, last) = (port(first)?, port(last)?);
        if first > last {
            return Err(format!(
                "a range goes from low to high: did you mean {last}-{first}?"
            ));
        }
        Ok(Self::Range(first, last))
    }
}

impl fmt::Display for KillTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Port(port) => write!(f, ":{port}"),
            Self::Range(first, last) => write!(f, ":{first}-{last}"),
        }
    }
}

/// Why killport will not act on a port.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal<'a> {
    /// Nothing is listening on the port (after the `--port`/`--process` filters).
    NotFound,
    /// The process is protected and `--allow-protected` was not given.
    Protected { target: &'a PortEntry, label: Label },
    /// The process was refused as protected on another of the given ports.
    ProtectedOnOtherPort {
        target: &'a PortEntry,
        protected_port: u16,
    },
    /// Docker's port forwarder owns the port, but `docker ps` named no container for it.
    /// The only process left to kill is Docker itself, so nothing allows this.
    NoContainer { target: &'a PortEntry },
}

/// What killing an entry means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action<'a> {
    /// Signal the process.
    Signal(&'a PortEntry),
    /// Stop the Docker container that publishes the port.
    StopContainer {
        target: &'a PortEntry,
        container: &'a Container,
    },
}

impl<'a> Action<'a> {
    fn target(&self) -> &'a PortEntry {
        match self {
            Self::Signal(target) | Self::StopContainer { target, .. } => target,
        }
    }

    /// Whether this signals a process killport doesn't recognise. On a port that is
    /// protected for another reason, `--allow-protected` has already answered for it.
    fn is_unknown(&self) -> bool {
        match self {
            Self::Signal(target) => safety::classify(target.port, &target.process) == Label::Check,
            Self::StopContainer { .. } => false,
        }
    }

    /// Whether both actions stop the same process or the same container, which happens
    /// when it listens on several of the given ports.
    fn stops_the_same(&self, other: &Action<'_>) -> bool {
        match (self, other) {
            (Self::Signal(a), Action::Signal(b)) => a.pid == b.pid,
            (
                Self::StopContainer { container: a, .. },
                Action::StopContainer { container: b, .. },
            ) => a.id == b.id,
            _ => false,
        }
    }
}

/// What `--kill` will do, decided for every port before anything is killed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan<'a> {
    pub actions: Vec<Action<'a>>,
    pub refusals: Vec<(KillTarget, Refusal<'a>)>,
}

/// Decides what to do for everything in `targets`, each process on a port once.
///
/// A port given by itself means the lowest PID listening on it, and is refused when it is
/// free. A range means every process on its ports; free ports in it are ignored, unless
/// the whole range is free. A process refused on a protected port is refused on its other
/// ports too, so it can't be killed through one of those.
pub fn plan<'a>(ports: &'a [PortEntry], targets: &[KillTarget], allow_protected: bool) -> Plan<'a> {
    let mut plan = Plan::default();
    let mut seen: Vec<(u16, u32)> = Vec::new();
    for &requested in targets {
        let wanted: Vec<&PortEntry> = match requested {
            KillTarget::Port(port) => ports
                .iter()
                .find(|entry| entry.port == port)
                .into_iter()
                .collect(),
            KillTarget::Range(first, last) => ports
                .iter()
                .filter(|entry| (first..=last).contains(&entry.port))
                .collect(),
        };
        if wanted.is_empty() {
            plan.refusals.push((requested, Refusal::NotFound));
        }
        for target in wanted {
            if seen.contains(&(target.port, target.pid)) {
                continue;
            }
            seen.push((target.port, target.pid));
            match action_for(target, allow_protected) {
                Ok(action) => plan.actions.push(action),
                Err(refusal) => plan.refusals.push((KillTarget::Port(target.port), refusal)),
            }
        }
    }

    let protected: Vec<&PortEntry> = plan
        .refusals
        .iter()
        .filter_map(|(_, refusal)| match refusal {
            Refusal::Protected { target, .. } => Some(*target),
            _ => None,
        })
        .collect();
    plan.actions.retain(|action| {
        let Action::Signal(target) = *action else {
            return true;
        };
        let Some(other) = protected.iter().find(|other| other.pid == target.pid) else {
            return true;
        };
        plan.refusals.push((
            KillTarget::Port(target.port),
            Refusal::ProtectedOnOtherPort {
                target,
                protected_port: other.port,
            },
        ));
        false
    });
    plan
}

/// Picks the entry to kill on `port`, the one with the lowest PID, and decides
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

/// Runs `--kill` against the scanned ports and returns the exit code: success only when
/// nothing was refused and everything else was stopped.
///
/// Asks once before killing anything when [`asks_first`] says so.
pub fn direct_kill(ports: &[PortEntry], cli: &Cli, theme: &Theme) -> ExitCode {
    let plan = plan(ports, &cli.kill, cli.allow_protected);
    for (target, refusal) in &plan.refusals {
        print_refusal(refusal, *target, theme);
    }
    if plan.actions.is_empty() {
        return ExitCode::FAILURE;
    }

    // Questions are drawn on stderr, so with `2>/dev/null` nobody would see them.
    let can_prompt = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let has_range = cli
        .kill
        .iter()
        .any(|target| matches!(target, KillTarget::Range(..)));
    let asks = asks_first(&plan.actions, has_range, cli.yes, can_prompt);
    if asks && !confirm_all(&plan.actions, can_prompt, theme) {
        return ExitCode::FAILURE;
    }

    // A process may exit while the question is open or while others are being stopped,
    // and that is as good as killing it. For one named port with no question it is an error.
    let exited_is_fine = asks || has_range || plan.actions.len() > 1;
    let all_stopped = perform_all(&plan.actions, exited_is_fine, cli.force, can_prompt, theme);
    if all_stopped && plan.refusals.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Whether `--kill` needs a yes before it kills anything. `--yes` answers in advance.
///
/// A range always needs one, because a mistyped range can match far more than was meant.
/// An unknown process needs one only when killport can ask: a script that names the port
/// has already said what it wants, and refusing would break it.
fn asks_first(actions: &[Action<'_>], has_range: bool, yes: bool, can_prompt: bool) -> bool {
    !yes && (has_range || (can_prompt && actions.iter().any(Action::is_unknown)))
}

/// Lists everything that would be stopped and asks once whether to go ahead. When it
/// can't ask, says how to skip the question and returns false.
fn confirm_all(actions: &[Action<'_>], can_prompt: bool, theme: &Theme) -> bool {
    anstream::eprintln!("{}", list_actions(actions, can_prompt, theme));

    if !can_prompt {
        anstream::eprintln!(
            "  {} Nothing was killed: a range needs a yes first. Re-run with --yes to skip the \
             question.\n",
            paint(theme.danger, "✗"),
        );
        return false;
    }
    let question = match actions.len() {
        1 => "Stop it?".to_owned(),
        count => format!("Stop all {count}?"),
    };
    let confirmed = confirm(&question);
    if !confirmed {
        anstream::println!("\n  {}\n", paint(theme.muted, "Cancelled."));
    }
    confirmed
}

/// One line for each action, under a heading. With `show_commands`, an unknown process
/// also gets its command line, which often says what it is. Command lines can hold
/// secrets, so they are left out when the list isn't shown to a person.
fn list_actions(actions: &[Action<'_>], show_commands: bool, theme: &Theme) -> String {
    let heading = match actions {
        [action] if action.is_unknown() => "Unknown process:",
        _ => "In use:",
    };
    let mut text = format!("\n  {heading}\n");
    for action in actions {
        let target = action.target();
        let port = paint(theme.port, format!(":{}", target.port));
        // Writing to a String can't fail.
        let _ = match action {
            Action::Signal(_) => {
                let label = safety::classify(target.port, &target.process);
                writeln!(
                    text,
                    "    {port} {} (PID {}){} {}",
                    paint(theme.process, printable(&target.process)),
                    paint(theme.pid, target.pid),
                    paint(theme.folder, in_folder(&target.cwd, FULL_FOLDER)),
                    paint(theme.label(label), label.as_str()),
                )
            }
            Action::StopContainer { container, .. } => writeln!(
                text,
                "    {port} container {} {}",
                paint(theme.process, printable(&container.name)),
                paint(theme.label(Label::Docker), Label::Docker.as_str()),
            ),
        };
        if show_commands && action.is_unknown() && target.command != UNKNOWN {
            let command = truncate(&printable(&target.command), COMMAND_WIDTH);
            let _ = writeln!(text, "      {}", paint(theme.muted, command));
        }
    }
    text
}

/// Carries out each action in turn and returns whether all of them succeeded. A process
/// or container on several ports is stopped once and reported for each port. With
/// `exited_is_fine`, a process that is already gone counts as stopped.
fn perform_all(
    actions: &[Action<'_>],
    exited_is_fine: bool,
    force: bool,
    can_prompt: bool,
    theme: &Theme,
) -> bool {
    let mut done: Vec<(Action<'_>, bool)> = Vec::new();
    for action in actions {
        let earlier = done.iter().find(|(other, _)| action.stops_the_same(other));
        let stopped = match (earlier, action) {
            (Some(&(_, stopped)), _) => {
                if stopped {
                    print_success(action, force, theme);
                } else {
                    print_still_in_use(action, theme);
                }
                stopped
            }
            (None, Action::Signal(target)) if exited_is_fine && !is_running(target.pid) => {
                print_already_exited(target, theme);
                true
            }
            (None, _) => perform(action, force, can_prompt, theme),
        };
        done.push((*action, stopped));
    }
    done.iter().all(|&(_, stopped)| stopped)
}

/// Prints why killport won't act on `requested`, on stderr.
pub fn print_refusal(refusal: &Refusal<'_>, requested: KillTarget, theme: &Theme) {
    match refusal {
        Refusal::NotFound => {
            let ports = match requested {
                KillTarget::Port(_) => "port",
                KillTarget::Range(..) => "ports",
            };
            anstream::eprintln!(
                "\n  {} No process found listening on {ports} {}\n",
                paint(theme.danger, "✗"),
                paint(theme.port, requested),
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
        Refusal::ProtectedOnOtherPort {
            target,
            protected_port,
        } => {
            anstream::eprintln!(
                "\n  {} Refusing to kill {} (PID {}){} on {}",
                paint(theme.danger, "✗"),
                paint(theme.process, printable(&target.process)),
                paint(theme.pid, target.pid),
                paint(theme.folder, in_folder(&target.cwd, FULL_FOLDER)),
                paint(theme.port, format!(":{}", target.port)),
            );
            anstream::eprintln!(
                "    {}\n",
                paint(
                    theme.muted,
                    format!(
                        "It also holds protected port :{protected_port}. \
                         Re-run with --allow-protected if you are sure."
                    )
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
    let verb = if force { "kill" } else { "stop" };
    let spinner = start_spinner(format!("Running docker {verb} {name}..."));
    let result = docker::stop(container, force);
    spinner.finish_and_clear();

    match result {
        Ok(()) => {
            print_container_success(target, container, force, theme);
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

/// Reports that `action` succeeded.
fn print_success(action: &Action<'_>, force: bool, theme: &Theme) {
    match action {
        Action::Signal(target) => print_kill_success(target, theme),
        Action::StopContainer { target, container } => {
            print_container_success(target, container, force, theme);
        }
    }
}

fn print_container_success(target: &PortEntry, container: &Container, force: bool, theme: &Theme) {
    anstream::println!(
        "\n  {} {} container {} on port {}\n",
        paint(theme.accent, "✓"),
        if force { "Killed" } else { "Stopped" },
        paint(theme.process, printable(&container.name)),
        paint(theme.port, format!(":{}", target.port)),
    );
}

/// Reports a port whose process or container could not be stopped on an earlier port.
fn print_still_in_use(action: &Action<'_>, theme: &Theme) {
    let owner = match action {
        Action::Signal(_) => "process",
        Action::StopContainer { .. } => "container",
    };
    anstream::eprintln!(
        "\n  {} Port {} is still in use by the same {owner}\n",
        paint(theme.danger, "✗"),
        paint(theme.port, format!(":{}", action.target().port)),
    );
}

fn print_already_exited(target: &PortEntry, theme: &Theme) {
    anstream::println!(
        "\n  {} {} (PID {}) on port {} has already exited\n",
        paint(theme.accent, "✓"),
        paint(theme.process, printable(&target.process)),
        paint(theme.pid, target.pid),
        paint(theme.port, format!(":{}", target.port)),
    );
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
    confirm(&message)
}

/// A yes/no question defaulting to no. Esc, Ctrl-C or a failed prompt count as no.
pub fn confirm(question: &str) -> bool {
    inquire::Confirm::new(question)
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
            cpu_percent: None,
            memory_bytes: None,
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
    fn a_range_means_every_process_and_a_port_the_first_one() {
        let ports = vec![
            entry(3000, 10, "node"),
            entry(3000, 20, "node"),
            entry(3005, 30, "node"),
            entry(4000, 40, "node"),
        ];
        let port = KillTarget::Port(3000);
        let range = KillTarget::Range(3000, 3010);
        let actions = |targets: &[KillTarget]| {
            let plan = plan(&ports, targets, false);
            assert_eq!(plan.refusals, []);
            plan.actions
        };

        assert_eq!(actions(&[port, port]), [Action::Signal(&ports[0])]);
        let in_range = [0, 1, 2].map(|index: usize| Action::Signal(&ports[index]));
        assert_eq!(actions(&[range]), in_range);
        assert_eq!(actions(&[port, range]), in_range);
    }

    #[test]
    fn free_ports_are_refused_by_name_but_ignored_in_a_range() {
        let ports = vec![entry(3000, 10, "node")];

        let named = plan(
            &ports,
            &[KillTarget::Port(3000), KillTarget::Port(3001)],
            false,
        );
        assert_eq!(named.actions, [Action::Signal(&ports[0])]);
        assert_eq!(
            named.refusals,
            [(KillTarget::Port(3001), Refusal::NotFound)]
        );

        let range = plan(&ports, &[KillTarget::Range(2990, 3010)], false);
        assert_eq!(range.actions, [Action::Signal(&ports[0])]);
        assert_eq!(range.refusals, []);

        let empty = KillTarget::Range(4000, 4010);
        assert_eq!(
            plan(&ports, &[empty], false).refusals,
            [(empty, Refusal::NotFound)]
        );
    }

    #[test]
    fn a_range_leaves_out_protected_processes() {
        let ports = vec![entry(4999, 10, "node"), entry(5000, 916, "ControlCe")];
        let range = [KillTarget::Range(4990, 5010)];

        let refusing = plan(&ports, &range, false);
        assert_eq!(refusing.actions, [Action::Signal(&ports[0])]);
        assert_eq!(
            refusing.refusals,
            [(
                KillTarget::Port(5000),
                Refusal::Protected {
                    target: &ports[1],
                    label: Label::System
                }
            )]
        );
        assert_eq!(plan(&ports, &range, true).actions.len(), 2);
    }

    #[test]
    fn a_protected_process_is_not_killed_through_its_other_port() {
        let ports = vec![entry(80, 7, "nginx"), entry(8080, 7, "nginx")];

        for targets in [
            [KillTarget::Port(80), KillTarget::Port(8080)],
            [KillTarget::Port(8080), KillTarget::Port(80)],
        ] {
            let both = plan(&ports, &targets, false);
            assert_eq!(both.actions, []);
            assert_eq!(both.refusals.len(), 2);
            assert_eq!(
                both.refusals[1],
                (
                    KillTarget::Port(8080),
                    Refusal::ProtectedOnOtherPort {
                        target: &ports[1],
                        protected_port: 80
                    }
                )
            );
        }
        // As before, port 8080 on its own is not protected.
        let alone = plan(&ports, &[KillTarget::Port(8080)], false);
        assert_eq!(alone.actions, [Action::Signal(&ports[1])]);
    }

    #[test]
    fn only_unknown_processes_and_ranges_ask_first() {
        let known = [
            entry(3000, 1, "node"),
            entry(5432, 2, "postgres"),
            entry(9222, 3, "Google Chrome"),
            docker_entry(8080, "com.docke", Some("web")),
        ];
        let known: Vec<Action<'_>> = known
            .iter()
            .map(|entry| action_for(entry, false).expect("allowed"))
            .collect();
        let ssh = entry(8081, 5, "ssh");
        let mixed = [&known[..], &[Action::Signal(&ssh)]].concat();

        assert!(!asks_first(&known, false, false, true));
        assert!(asks_first(&mixed, false, false, true));
        // Without a terminal, an unknown process on a named port is killed as asked, but a
        // range still needs a yes.
        assert!(!asks_first(&mixed, false, false, false));
        assert!(asks_first(&known, true, false, false));
        // `--yes` answers for both.
        assert!(!asks_first(&mixed, true, true, true));
    }

    #[test]
    fn an_allowed_protected_process_does_not_ask_again() {
        let ssh = entry(80, 5, "ssh");
        let action = action_for(&ssh, true).expect("allowed");
        assert!(!asks_first(&[action], false, false, true));
    }

    #[test]
    fn the_question_shows_the_command_of_unknown_processes_only() {
        let mut ssh = entry(8080, 5, "ssh");
        ssh.command = "ssh -L 8080:localhost:80 web\u{1b}[2J".to_owned();
        let mut node = entry(3000, 1, "node");
        node.command = "node server.js --token=secret".to_owned();
        let actions = [Action::Signal(&node), Action::Signal(&ssh)];

        let text = plain(&list_actions(&actions, true, &Theme::new(true)));
        assert!(text.contains("In use:"), "{text}");
        assert!(
            text.contains("ssh (PID 5) check\n      ssh -L 8080:localhost:80 web?[2J\n"),
            "{text}"
        );
        assert!(!text.contains("secret"), "{text}");

        let text = plain(&list_actions(&actions[1..], true, &Theme::new(true)));
        assert!(text.contains("Unknown process:"), "{text}");

        // A list that can't be followed by a question may end up in a script's log.
        let text = plain(&list_actions(&actions, false, &Theme::new(true)));
        assert!(text.contains("ssh (PID 5) check"), "{text}");
        assert!(!text.contains("-L 8080"), "{text}");
    }

    #[test]
    fn a_long_command_is_cut_and_an_unreadable_one_left_out() {
        let mut long = entry(8080, 5, "tool");
        long.command = format!("tool {}", "x".repeat(5000));
        let text = plain(&list_actions(
            &[Action::Signal(&long)],
            true,
            &Theme::new(true),
        ));
        assert!(text.contains("xxx…"), "{text}");
        assert!(text.len() < 500, "{} bytes", text.len());

        let unreadable = entry(8080, 5, "tool");
        let text = plain(&list_actions(
            &[Action::Signal(&unreadable)],
            true,
            &Theme::new(true),
        ));
        assert!(text.ends_with("tool (PID 5) check\n"), "{text}");
    }

    /// `text` without its colours.
    fn plain(text: &str) -> String {
        anstream::adapter::strip_str(text).to_string()
    }

    #[test]
    fn docker_ports_share_docker_but_not_the_container() {
        let web = docker_entry(8080, "com.docke", Some("web"));
        let web_too = docker_entry(8443, "com.docke", Some("web"));
        let mut db = docker_entry(5432, "com.docke", Some("db"));
        db.container.as_mut().expect("has a container").id = "77aa".to_owned();
        let action = |entry| action_for(entry, false).expect("has a container");

        assert!(action(&web).stops_the_same(&action(&web_too)));
        assert!(!action(&web).stops_the_same(&action(&db)));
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
