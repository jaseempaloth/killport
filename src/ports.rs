//! Finding listening TCP ports by running `lsof`, `netstat` or `ss` and parsing their output.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::Serialize;

use crate::command;
use crate::docker::Container;

/// How long `lsof`, `netstat` or `ss` may run before it is stopped.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Shown for a value that could not be read: the user of a socket found by `netstat` or
/// `ss`, or the command or folder of a process that exited or belongs to another user.
pub const UNKNOWN: &str = "-";

/// One process listening on one TCP port. Serializes to the JSON shape of `--json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortEntry {
    pub protocol: Protocol,
    pub local_address: String,
    pub port: u16,
    pub pid: u32,
    pub process: String,
    pub user: String,
    pub state: State,
    /// The full command line, which `lsof` cuts to 9 characters in `process`. Filled in
    /// by [`crate::context::add_context`]; `-` until then or when it can't be read.
    pub command: String,
    /// The working directory: usually the project folder of a dev server. Filled in by
    /// [`crate::context::add_context`]; `-` until then or when it can't be read.
    pub cwd: String,
    /// The Docker container that publishes the port, when Docker owns it. Filled in by
    /// [`crate::docker::attach_containers`]; `null` in JSON otherwise.
    pub container: Option<Container>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Protocol {
    #[serde(rename = "TCP")]
    Tcp,
    #[serde(rename = "TCP6")]
    Tcp6,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "TCP",
            Self::Tcp6 => "TCP6",
        }
    }
}

/// Socket state. Only listening sockets are scanned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum State {
    #[serde(rename = "LISTEN")]
    Listen,
}

/// Lists every process listening on a TCP port, sorted by port and then PID.
///
/// # Errors
///
/// Fails on an unsupported OS, or when no scanning tool could be run.
pub fn listening_ports() -> Result<Vec<PortEntry>> {
    match std::env::consts::OS {
        "macos" => scan_lsof().map_err(|err| anyhow!("Failed to scan ports with lsof: {err:#}")),
        "linux" => match scan_lsof() {
            Ok(ports) if !ports.is_empty() => Ok(ports),
            // lsof is missing, failed, or saw nothing (it often lacks permission to see
            // other users' sockets): ask netstat or ss instead.
            _ => scan_netstat_or_ss(),
        },
        os => bail!("Unsupported platform: {os}. killport supports macOS and Linux."),
    }
}

/// Keeps the entries on `port`, or all of them when `port` is `None`.
pub fn filter_by_port(ports: Vec<PortEntry>, port: Option<u16>) -> Vec<PortEntry> {
    ports
        .into_iter()
        .filter(|entry| port.is_none_or(|port| entry.port == port))
        .collect()
}

/// Keeps the entries whose process name, full command line, working directory or Docker
/// container name contains `text`, ignoring case, or all of them when `text` is `None`.
///
/// Run it after [`crate::context::add_context`]: until then `command` and `cwd` are `-`
/// and only the name can match. A `-` that stands for an unread value never matches.
pub fn filter_by_process(ports: Vec<PortEntry>, text: Option<&str>) -> Vec<PortEntry> {
    let Some(needle) = text.map(str::to_lowercase) else {
        return ports;
    };
    ports
        .into_iter()
        .filter(|entry| matches_process(entry, &needle))
        .collect()
}

/// Whether the name, command, folder or container name of `entry` contains `needle`,
/// which is lowercase.
fn matches_process(entry: &PortEntry, needle: &str) -> bool {
    let contains = |value: &str| value.to_lowercase().contains(needle);
    contains(&entry.process)
        || [&entry.command, &entry.cwd]
            .into_iter()
            .any(|value| value != UNKNOWN && contains(value))
        || entry
            .container
            .as_ref()
            .is_some_and(|container| contains(&container.name))
}

fn scan_lsof() -> Result<Vec<PortEntry>> {
    // -iTCP -sTCP:LISTEN: listening TCP sockets only. -P -n: don't resolve port or host names.
    let output = command::run(
        "lsof",
        &["-iTCP", "-sTCP:LISTEN", "-P", "-n"],
        COMMAND_TIMEOUT,
    )?;
    match output.status.code() {
        Some(0) => Ok(parse_lsof_output(&output.stdout)),
        // lsof exits 1 when no socket matches.
        Some(1) => Ok(Vec::new()),
        _ => bail!("lsof exited with {}", output.status),
    }
}

fn scan_netstat_or_ss() -> Result<Vec<PortEntry>> {
    // A netstat failure is not reported: ss is the fallback, and its error is the one shown.
    if let Ok(stdout) = run_successfully("netstat", &["-tlnp"]) {
        return Ok(parse_netstat_output(&stdout));
    }
    Ok(parse_ss_output(&run_successfully("ss", &["-Htlnp"])?))
}

fn run_successfully(program: &str, args: &[&str]) -> Result<String> {
    let output = command::run(program, args, COMMAND_TIMEOUT)?;
    if !output.status.success() {
        bail!("{program} exited with {}", output.status);
    }
    Ok(output.stdout)
}

/// Parses `lsof -iTCP -sTCP:LISTEN -P -n` output.
pub fn parse_lsof_output(output: &str) -> Vec<PortEntry> {
    let mut entries = Vec::new();

    // Columns: COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME [(LISTEN)]
    for line in output.trim().lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 9 {
            continue;
        }
        let Ok(pid) = parts[1].parse() else {
            continue;
        };
        let last = parts[parts.len() - 1];
        let name = if last.starts_with('(') {
            parts[parts.len() - 2]
        } else {
            last
        };
        let Some((local_address, port)) = parse_endpoint(name) else {
            continue;
        };

        entries.push(PortEntry {
            protocol: if parts[4] == "IPv6" {
                Protocol::Tcp6
            } else {
                Protocol::Tcp
            },
            local_address,
            port,
            pid,
            process: parts[0].to_owned(),
            user: parts[2].to_owned(),
            state: State::Listen,
            command: UNKNOWN.to_owned(),
            cwd: UNKNOWN.to_owned(),
            container: None,
        });
    }

    dedupe_and_sort(entries)
}

/// Parses Linux `netstat -tlnp` output.
pub fn parse_netstat_output(output: &str) -> Vec<PortEntry> {
    let mut entries = Vec::new();

    // Proto Recv-Q Send-Q Local-Address Foreign-Address State PID/Program
    for line in output.trim().lines() {
        if !line.starts_with("tcp") {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        let [proto, recv_q, send_q, local, _foreign, state, program, ..] = parts.as_slice() else {
            continue;
        };
        if !matches!(*proto, "tcp" | "tcp6")
            || !is_digits(recv_q)
            || !is_digits(send_q)
            || *state != "LISTEN"
        {
            continue;
        }
        let Some((pid, process)) = program.split_once('/') else {
            continue;
        };
        if !is_digits(pid) || process.is_empty() {
            continue;
        }
        let (Ok(pid), Some((local_address, port))) = (pid.parse(), parse_endpoint(local)) else {
            continue;
        };

        entries.push(PortEntry {
            protocol: if *proto == "tcp6" {
                Protocol::Tcp6
            } else {
                Protocol::Tcp
            },
            local_address,
            port,
            pid,
            process: process.to_owned(),
            user: UNKNOWN.to_owned(),
            state: State::Listen,
            command: UNKNOWN.to_owned(),
            cwd: UNKNOWN.to_owned(),
            container: None,
        });
    }

    dedupe_and_sort(entries)
}

/// Parses Linux `ss -Htlnp` output.
pub fn parse_ss_output(output: &str) -> Vec<PortEntry> {
    let mut entries = Vec::new();

    // State Recv-Q Send-Q Local-Address Peer-Address Process
    for line in output.trim().lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.first() != Some(&"LISTEN") || parts.len() < 4 {
            continue;
        }
        let Some((local_address, port)) = parse_endpoint(parts[3]) else {
            continue;
        };
        let process_info = parts.get(5..).unwrap_or_default().join(" ");
        let Some((process, pid)) = find_ss_process(&process_info) else {
            continue;
        };

        entries.push(PortEntry {
            protocol: if parts[3].contains('[') || parts[3].contains("::") {
                Protocol::Tcp6
            } else {
                Protocol::Tcp
            },
            local_address,
            port,
            pid,
            process,
            user: UNKNOWN.to_owned(),
            state: State::Listen,
            command: UNKNOWN.to_owned(),
            cwd: UNKNOWN.to_owned(),
            container: None,
        });
    }

    dedupe_and_sort(entries)
}

/// Reads the name and PID of the last process in ss's process column, such as
/// `users:(("node",pid=12345,fd=22))`.
///
/// The PID is read from the end of the column. A process chooses its own name, and a name
/// such as `a",pid=1,fd=3)` would otherwise be read as PID 1. Everything after the last
/// name is written by ss, so the last `",pid=` is always ss's own.
fn find_ss_process(info: &str) -> Option<(String, u32)> {
    const PID_FIELD: &str = "\",pid=";

    let pid_at = info.rfind(PID_FIELD)?;
    let after = &info[pid_at + PID_FIELD.len()..];
    let digits_end = after
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(after.len());
    let pid = after[..digits_end].parse().ok()?;

    // The name starts after the `("` that opens its group. A name that itself contains
    // `("` is shown cut short; the PID is unaffected.
    let before = &info[..pid_at];
    let name = &before[before.rfind("(\"")? + 2..];
    (!name.is_empty()).then(|| (name.to_owned(), pid))
}

/// Splits `address:port`, normalising the address with [`normalize_address`].
fn parse_endpoint(endpoint: &str) -> Option<(String, u16)> {
    let (address, port) = endpoint.rsplit_once(':')?;
    let port = port.parse().ok()?;
    Some((normalize_address(address), port))
}

/// Removes the brackets around IPv6 addresses and shows the wildcard addresses `*`, `::`
/// and the empty address as `0.0.0.0`.
pub(crate) fn normalize_address(address: &str) -> String {
    let address = address
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(address);
    if address.is_empty() || address == "*" || address == "::" {
        "0.0.0.0".to_owned()
    } else {
        address.to_owned()
    }
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Keeps the first entry for each PID and port, so a process listening on both IPv4 and
/// IPv6 shows once, then sorts by port and PID.
fn dedupe_and_sort(entries: Vec<PortEntry>) -> Vec<PortEntry> {
    let mut seen = HashSet::new();
    let mut unique: Vec<PortEntry> = entries
        .into_iter()
        .filter(|entry| seen.insert((entry.pid, entry.port)))
        .collect();
    unique.sort_by_key(|entry| (entry.port, entry.pid));
    unique
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        protocol: Protocol,
        address: &str,
        port: u16,
        pid: u32,
        process: &str,
        user: &str,
    ) -> PortEntry {
        PortEntry {
            protocol,
            local_address: address.to_owned(),
            port,
            pid,
            process: process.to_owned(),
            user: user.to_owned(),
            state: State::Listen,
            command: UNKNOWN.to_owned(),
            cwd: UNKNOWN.to_owned(),
            container: None,
        }
    }

    #[test]
    fn parses_and_dedupes_lsof_output() {
        let output = "
COMMAND   PID USER   FD   TYPE             DEVICE SIZE/OFF NODE NAME
node    12345 dev   22u  IPv4 0xabc123        0t0  TCP *:3000 (LISTEN)
node    12345 dev   23u  IPv6 0xabc456        0t0  TCP *:3000 (LISTEN)
postgres 999 dev    7u  IPv4 0xabc789        0t0  TCP 127.0.0.1:5432 (LISTEN)
";

        assert_eq!(
            parse_lsof_output(output),
            vec![
                entry(Protocol::Tcp, "0.0.0.0", 3000, 12345, "node", "dev"),
                entry(Protocol::Tcp, "127.0.0.1", 5432, 999, "postgres", "dev"),
            ]
        );
    }

    #[test]
    fn lsof_output_with_only_a_header_is_empty() {
        assert!(
            parse_lsof_output("COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME\n").is_empty()
        );
        assert!(parse_lsof_output("").is_empty());
    }

    #[test]
    fn lsof_ipv6_listener_is_tcp6_and_sorted_by_port_then_pid() {
        let output = "
COMMAND   PID USER   FD   TYPE  DEVICE SIZE/OFF NODE NAME
java      20 dev   5u  IPv6 0x1        0t0  TCP [::1]:8080 (LISTEN)
java      10 dev   5u  IPv6 0x2        0t0  TCP [::]:8080 (LISTEN)
ruby      30 dev   5u  IPv4 0x3        0t0  TCP 127.0.0.1:4000 (LISTEN)
";

        assert_eq!(
            parse_lsof_output(output),
            vec![
                entry(Protocol::Tcp, "127.0.0.1", 4000, 30, "ruby", "dev"),
                entry(Protocol::Tcp6, "0.0.0.0", 8080, 10, "java", "dev"),
                entry(Protocol::Tcp6, "::1", 8080, 20, "java", "dev"),
            ]
        );
    }

    #[test]
    fn parses_netstat_output() {
        let output = "
Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name
tcp        0      0 0.0.0.0:3000            0.0.0.0:*               LISTEN      12345/node
tcp6       0      0 :::8080                 :::*                    LISTEN      23456/java
tcp        0      0 0.0.0.0:22              0.0.0.0:*               LISTEN      -
";

        assert_eq!(
            parse_netstat_output(output),
            vec![
                entry(Protocol::Tcp, "0.0.0.0", 3000, 12345, "node", "-"),
                entry(Protocol::Tcp6, "0.0.0.0", 8080, 23456, "java", "-"),
            ]
        );
    }

    #[test]
    fn parses_ss_output() {
        let output = "
LISTEN 0      511      0.0.0.0:3000      0.0.0.0:*    users:((\"node\",pid=12345,fd=22))
LISTEN 0      128         [::1]:5432         [::]:*    users:((\"postgres\",pid=999,fd=7))
LISTEN 0      128       0.0.0.0:22       0.0.0.0:*
";

        assert_eq!(
            parse_ss_output(output),
            vec![
                entry(Protocol::Tcp, "0.0.0.0", 3000, 12345, "node", "-"),
                entry(Protocol::Tcp6, "::1", 5432, 999, "postgres", "-"),
            ]
        );
    }

    #[test]
    fn ss_process_is_the_last_one_listed() {
        assert_eq!(
            find_ss_process("users:((\"nginx\",pid=100,fd=6),(\"nginx\",pid=99,fd=6))"),
            Some(("nginx".to_owned(), 99))
        );
        assert_eq!(
            find_ss_process("users:((\"a\",fd=3),(\"node\",pid=42,fd=4))"),
            Some(("node".to_owned(), 42))
        );
    }

    #[test]
    fn ss_process_without_a_pid_or_name_is_skipped() {
        assert_eq!(find_ss_process("users:((\"node\",fd=4))"), None);
        assert_eq!(find_ss_process("users:((\"\",pid=42,fd=4))"), None);
        assert_eq!(find_ss_process("users:((\"node\",pid=,fd=4))"), None);
        assert_eq!(find_ss_process(""), None);
    }

    #[test]
    fn ss_process_name_cannot_fake_the_pid() {
        // Process 4242 named itself `a",pid=1,fd=3)` to look like PID 1.
        let output =
            "LISTEN 0 128 0.0.0.0:8080 0.0.0.0:* users:((\"a\",pid=1,fd=3)\",pid=4242,fd=5))";

        assert_eq!(
            parse_ss_output(output),
            vec![entry(
                Protocol::Tcp,
                "0.0.0.0",
                8080,
                4242,
                "a\",pid=1,fd=3)",
                "-"
            )]
        );
    }

    #[test]
    fn endpoint_addresses_are_normalised() {
        assert_eq!(parse_endpoint("*:3000"), Some(("0.0.0.0".to_owned(), 3000)));
        assert_eq!(
            parse_endpoint(":::8080"),
            Some(("0.0.0.0".to_owned(), 8080))
        );
        assert_eq!(
            parse_endpoint("[::]:8080"),
            Some(("0.0.0.0".to_owned(), 8080))
        );
        assert_eq!(parse_endpoint("[::1]:5432"), Some(("::1".to_owned(), 5432)));
        assert_eq!(parse_endpoint(":9000"), Some(("0.0.0.0".to_owned(), 9000)));
        assert_eq!(parse_endpoint("127.0.0.1:*"), None);
        assert_eq!(parse_endpoint("no-port"), None);
    }

    #[test]
    fn filters_by_port() {
        let ports = vec![
            entry(Protocol::Tcp, "0.0.0.0", 3000, 1, "node", "dev"),
            entry(Protocol::Tcp, "0.0.0.0", 8080, 2, "node", "dev"),
        ];

        assert_eq!(
            filter_by_port(ports.clone(), Some(3000)),
            vec![ports[0].clone()]
        );
        assert!(filter_by_port(ports.clone(), Some(5432)).is_empty());
        assert_eq!(filter_by_port(ports.clone(), None), ports);
    }

    /// A `node` that is really Next.js, a Postgres in a data folder, and a process whose
    /// command and folder could not be read.
    fn processes_with_context() -> Vec<PortEntry> {
        let mut next = entry(Protocol::Tcp, "0.0.0.0", 3000, 1, "node", "dev");
        next.command = "next-server (v16.4.2)".to_owned();
        next.cwd = "/Users/dev/Developer/Shop-Web".to_owned();
        let mut postgres = entry(Protocol::Tcp, "127.0.0.1", 5432, 2, "postgres", "dev");
        postgres.command =
            "/opt/homebrew/bin/postgres -D /opt/homebrew/var/postgresql@17".to_owned();
        postgres.cwd = "/opt/homebrew/var/postgresql@17".to_owned();
        let unread = entry(Protocol::Tcp, "0.0.0.0", 8080, 3, "nginx", "root");
        vec![next, postgres, unread]
    }

    fn pids_matching(text: &str) -> Vec<u32> {
        filter_by_process(processes_with_context(), Some(text))
            .iter()
            .map(|entry| entry.pid)
            .collect()
    }

    #[test]
    fn process_filter_matches_the_name_ignoring_case() {
        assert_eq!(pids_matching("NODE"), vec![1]);
        assert_eq!(pids_matching("gres"), vec![2]);
        assert_eq!(pids_matching("NginX"), vec![3]);
        assert_eq!(
            filter_by_process(processes_with_context(), None),
            processes_with_context()
        );
    }

    #[test]
    fn process_filter_matches_the_full_command_ignoring_case() {
        // `lsof` names it `node`; only the command line says it is Next.js.
        assert_eq!(pids_matching("next"), vec![1]);
        assert_eq!(pids_matching("Next-Server"), vec![1]);
        assert_eq!(pids_matching("homebrew/bin"), vec![2]);
    }

    #[test]
    fn process_filter_matches_the_folder_ignoring_case() {
        assert_eq!(pids_matching("shop-web"), vec![1]);
        assert_eq!(pids_matching("developer/SHOP"), vec![1]);
        assert_eq!(pids_matching("postgresql@17"), vec![2]);
    }

    #[test]
    fn unread_command_and_folder_never_match() {
        // Processes 1 and 2 have a `-` in their command. Process 3's command and folder
        // were not read and show as `-`, which must not count.
        assert_eq!(pids_matching("-"), vec![1, 2]);
        assert!(pids_matching("no-such-text").is_empty());
    }

    #[test]
    fn process_filter_matches_the_container_name_ignoring_case() {
        let mut docker = entry(Protocol::Tcp, "127.0.0.1", 5432, 7, "com.docke", "dev");
        docker.container = Some(Container {
            id: "4f2a9c1b7e3d".to_owned(),
            name: "web-Postgres-1".to_owned(),
        });
        let ports = vec![
            entry(Protocol::Tcp, "0.0.0.0", 3000, 1, "node", "dev"),
            docker,
        ];

        assert_eq!(
            filter_by_process(ports.clone(), Some("postgres")),
            vec![ports[1].clone()]
        );
        assert_eq!(
            filter_by_process(ports.clone(), Some("docke")),
            vec![ports[1].clone()]
        );
    }

    #[test]
    fn port_and_process_filters_combine() {
        let ports = filter_by_port(processes_with_context(), Some(3000));
        assert_eq!(filter_by_process(ports.clone(), Some("next")), ports);
        assert!(filter_by_process(ports, Some("postgres")).is_empty());
    }

    #[test]
    fn json_has_the_v1_keys_then_command_cwd_and_container() {
        let mut entry = entry(Protocol::Tcp6, "::1", 5432, 999, "postgres", "dev");
        entry.command = "postgres -D /usr/local/var/postgres".to_owned();
        entry.cwd = "/usr/local/var/postgres".to_owned();
        let json = serde_json::to_value(entry).expect("entry serializes");

        assert_eq!(
            json,
            serde_json::json!({
                "protocol": "TCP6",
                "localAddress": "::1",
                "port": 5432,
                "pid": 999,
                "process": "postgres",
                "user": "dev",
                "state": "LISTEN",
                "command": "postgres -D /usr/local/var/postgres",
                "cwd": "/usr/local/var/postgres",
                "container": null,
            })
        );
    }

    #[test]
    fn json_container_is_the_container_name() {
        let mut docker = entry(Protocol::Tcp, "127.0.0.1", 5432, 7, "com.docke", "dev");
        docker.container = Some(Container {
            id: "4f2a9c1b7e3d".to_owned(),
            name: "web-postgres-1".to_owned(),
        });
        let text = serde_json::to_string(&docker).expect("entry serializes");

        // `container` is the name, after the seven keys v1 had and `command` and `cwd`.
        assert!(
            text.ends_with(r#","cwd":"-","container":"web-postgres-1"}"#),
            "{text}"
        );
    }

    #[test]
    fn scanned_entries_start_without_command_or_cwd() {
        let output = "LISTEN 0 511 0.0.0.0:3000 0.0.0.0:* users:((\"node\",pid=12345,fd=22))";
        let [entry] = parse_ss_output(output).try_into().expect("one entry");
        assert_eq!((entry.command.as_str(), entry.cwd.as_str()), ("-", "-"));
    }
}
