//! Docker-published ports.
//!
//! When a container publishes a port, the process listening on the host is Docker's port
//! forwarder, not the container: `com.docker.backend` with Docker Desktop (shown by lsof
//! as `com.docke`), or `docker-proxy` on Linux (`docker-pr`). Killing that process does
//! not stop the container: with Docker Desktop it stops Docker and every container, and
//! on Linux it only cuts the port off. So killport finds the container with `docker ps`
//! and stops it with `docker stop` instead.

use std::time::Duration;

use anyhow::{Result, bail};
use serde::{Serialize, Serializer};

use crate::command;
use crate::ports::{PortEntry, normalize_address};

/// How long `docker ps` may run. A slow answer is treated like no answer: no containers.
const PS_TIMEOUT: Duration = Duration::from_secs(5);
/// How long `docker stop` may run. Docker waits 10 seconds by default (or the container's
/// own stop timeout) before it sends SIGKILL, so this leaves room for that.
const STOP_TIMEOUT: Duration = Duration::from_secs(60);

/// Starts of the lowercased names of Docker's port forwarders. lsof cuts names to 9
/// characters, so `com.docker.backend` arrives as `com.docke` and `docker-proxy` as
/// `docker-pr`.
const OWNER_PREFIXES: [&str; 2] = ["com.docke", "docker-pr"];

/// A running container, as `docker ps` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    /// The full container ID, used to stop it.
    pub id: String,
    /// The container's name, used for display and in JSON.
    pub name: String,
}

/// In JSON a container is its name.
impl Serialize for Container {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.name)
    }
}

/// Whether `process` is Docker's port forwarder. Accepts lsof's shortened names, the full
/// names, and a full path.
pub fn is_docker_owner(process: &str) -> bool {
    let name = process.rsplit('/').next().unwrap_or(process).to_lowercase();
    OWNER_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// Fills in `container` for each entry owned by Docker's port forwarder.
///
/// Runs `docker ps` once, and only when such an entry is present. A missing `docker`
/// command, a stopped daemon or a slow answer is not an error: the entries keep no
/// container, and killport then refuses to kill them.
pub fn attach_containers(ports: &mut [PortEntry]) {
    if !ports.iter().any(|entry| is_docker_owner(&entry.process)) {
        return;
    }
    let Ok(published) = list_published() else {
        return;
    };
    for entry in ports
        .iter_mut()
        .filter(|entry| is_docker_owner(&entry.process))
    {
        entry.container = container_for(&published, entry.port, &entry.local_address).cloned();
    }
}

/// Stops `container` with `docker stop`, or with `docker kill` (SIGKILL) when `force`.
///
/// # Errors
///
/// Returns why it failed: Docker's own error message when there is one.
pub fn stop(container: &Container, force: bool) -> Result<(), String> {
    let verb = if force { "kill" } else { "stop" };
    let output = command::run("docker", &[verb, &container.id], STOP_TIMEOUT)
        .map_err(|err| format!("{err:#}"))?;
    if output.status.success() {
        return Ok(());
    }
    let message = output.stderr.trim();
    Err(if message.is_empty() {
        format!("docker {verb} exited with {}", output.status)
    } else {
        message.to_owned()
    })
}

/// One host port range a container publishes over TCP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub container: Container,
    /// The host address, normalised like scanned addresses (`0.0.0.0` for any address).
    pub address: String,
    pub first_port: u16,
    pub last_port: u16,
}

impl Published {
    fn covers(&self, port: u16) -> bool {
        (self.first_port..=self.last_port).contains(&port)
    }
}

fn list_published() -> Result<Vec<Published>> {
    let output = command::run(
        "docker",
        &[
            "ps",
            "--no-trunc",
            "--format",
            "{{.ID}}\t{{.Names}}\t{{.Ports}}",
        ],
        PS_TIMEOUT,
    )?;
    if !output.status.success() {
        bail!("docker ps exited with {}", output.status);
    }
    Ok(parse_ps_output(&output.stdout))
}

/// Parses `docker ps --no-trunc --format '{{.ID}}\t{{.Names}}\t{{.Ports}}'` output into
/// the TCP ports published on the host.
///
/// A ports column looks like `127.0.0.1:5432->5432/tcp, :::8080->80/tcp, 9000/tcp`.
/// Ports that are only exposed (no `->`) and UDP ports are skipped.
pub fn parse_ps_output(output: &str) -> Vec<Published> {
    let mut published = Vec::new();

    for line in output.lines() {
        let mut fields = line.splitn(3, '\t');
        let (Some(id), Some(names), Some(ports)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        // IDs are hexadecimal. Anything else is not docker's output and is not trusted
        // as an argument to `docker stop`.
        if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        // Containers linked the legacy way list several names; the first is their own.
        // Docker allows only letters, digits and `_.-` in names, so a control character
        // means this is not Docker's output. `--json` would print it unchanged.
        let Some(name) = names
            .split(',')
            .next()
            .filter(|name| !name.is_empty() && !name.chars().any(char::is_control))
        else {
            continue;
        };
        let container = Container {
            id: id.to_owned(),
            name: name.to_owned(),
        };

        for mapping in ports.split(',').map(str::trim) {
            if let Some((address, first_port, last_port)) = parse_mapping(mapping) {
                published.push(Published {
                    container: container.clone(),
                    address,
                    first_port,
                    last_port,
                });
            }
        }
    }

    published
}

/// Reads `host:port->container/tcp` or `host:first-last->first-last/tcp` and returns the
/// host address and port range.
fn parse_mapping(mapping: &str) -> Option<(String, u16, u16)> {
    let (host, target) = mapping.split_once("->")?;
    if !target.ends_with("/tcp") {
        return None;
    }
    let (address, ports) = host.rsplit_once(':')?;
    let (first, last) = ports.split_once('-').unwrap_or((ports, ports));
    let (first, last) = (first.parse().ok()?, last.parse().ok()?);
    (first <= last).then(|| (normalize_address(address), first, last))
}

/// The container publishing `port` on `address`, or `None` when no container does or when
/// it is unclear which one does.
///
/// Both the port and the address must match. Matching on the port alone would let any
/// process with a Docker-like name, listening on the same port at another address, stand
/// in for the container, and `--kill` would then stop that container. Addresses are
/// compared after [`normalize_address`], so `*`, `::` and `0.0.0.0` all count as the
/// wildcard address.
pub fn container_for<'a>(
    published: &'a [Published],
    port: u16,
    address: &str,
) -> Option<&'a Container> {
    let matching: Vec<&Published> = published
        .iter()
        .filter(|p| p.covers(port) && p.address == address)
        .collect();
    single_container(&matching)
}

/// The container shared by every mapping, when there is exactly one.
fn single_container<'a>(mappings: &[&'a Published]) -> Option<&'a Container> {
    let first = &mappings.first()?.container;
    mappings
        .iter()
        .all(|mapping| mapping.container.id == first.id)
        .then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{Protocol, State, UNKNOWN};

    fn container(id: &str, name: &str) -> Container {
        Container {
            id: id.to_owned(),
            name: name.to_owned(),
        }
    }

    fn published(id: &str, name: &str, address: &str, first: u16, last: u16) -> Published {
        Published {
            container: container(id, name),
            address: address.to_owned(),
            first_port: first,
            last_port: last,
        }
    }

    fn entry(port: u16, process: &str) -> PortEntry {
        PortEntry {
            protocol: Protocol::Tcp,
            local_address: "127.0.0.1".to_owned(),
            port,
            pid: 11684,
            process: process.to_owned(),
            user: "dev".to_owned(),
            state: State::Listen,
            command: UNKNOWN.to_owned(),
            cwd: UNKNOWN.to_owned(),
            container: None,
        }
    }

    #[test]
    fn recognises_docker_port_forwarders() {
        for process in [
            "com.docke",
            "com.docker.backend",
            "/Applications/Docker.app/Contents/MacOS/com.docker.backend",
            "docker-pr",
            "docker-proxy",
            "Docker-Proxy",
        ] {
            assert!(is_docker_owner(process), "{process}");
        }
        for process in [
            "docker",
            "dockerd",
            "com.apple.x",
            "node",
            "",
            "my-docker-pr",
        ] {
            assert!(!is_docker_owner(process), "{process}");
        }
    }

    #[test]
    fn parses_published_tcp_ports() {
        let output = "\
4f2a9c1b7e3d\tweb-postgres-1\t127.0.0.1:5432->5432/tcp, :::8080->80/tcp
a1b2c3\tproxy\t0.0.0.0:8443->443/tcp, [::]:8443->443/tcp
";

        assert_eq!(
            parse_ps_output(output),
            vec![
                published("4f2a9c1b7e3d", "web-postgres-1", "127.0.0.1", 5432, 5432),
                published("4f2a9c1b7e3d", "web-postgres-1", "0.0.0.0", 8080, 8080),
                published("a1b2c3", "proxy", "0.0.0.0", 8443, 8443),
                published("a1b2c3", "proxy", "0.0.0.0", 8443, 8443),
            ]
        );
    }

    #[test]
    fn host_port_ranges_are_kept_as_ranges() {
        let output = "abc\trange\t0.0.0.0:8000-8002->8000-8002/tcp\n";

        let ports = parse_ps_output(output);
        assert_eq!(
            ports,
            vec![published("abc", "range", "0.0.0.0", 8000, 8002)]
        );
        assert!(ports[0].covers(8001));
        assert!(!ports[0].covers(8003));
    }

    #[test]
    fn skips_exposed_only_udp_and_malformed_ports() {
        let output = "\
abc\texposed\t80/tcp, 9000/tcp
abd\tdns\t0.0.0.0:53->53/udp
abe\tnone\t
abf\tbroken\t0.0.0.0:->80/tcp, 1.2.3.4:x->80/tcp, 0.0.0.0:9-8->9-8/tcp, 0.0.0.0:70000->80/tcp
ab0\tmixed\t0.0.0.0:53->53/udp, 0.0.0.0:6379->6379/tcp
";

        assert_eq!(
            parse_ps_output(output),
            vec![published("ab0", "mixed", "0.0.0.0", 6379, 6379)]
        );
    }

    #[test]
    fn skips_lines_that_are_not_docker_output() {
        let output = "\
not hex!\tevil\t0.0.0.0:1234->1/tcp
\tnoid\t0.0.0.0:1235->1/tcp
abc\t\t0.0.0.0:1236->1/tcp
abc\tevil\u{9b}2J\t0.0.0.0:1237->1/tcp
abc\tevil\u{7f}\t0.0.0.0:1238->1/tcp
just one field
abc\ttwo fields
Cannot connect to the Docker daemon at unix:///var/run/docker.sock.
";
        assert!(parse_ps_output(output).is_empty());
        assert!(parse_ps_output("").is_empty());
    }

    #[test]
    fn a_container_with_several_names_is_shown_by_its_own() {
        let output = "abc\tweb,other/web-alias\t0.0.0.0:8080->80/tcp\n";
        assert_eq!(
            parse_ps_output(output)[0].container,
            container("abc", "web")
        );
    }

    #[test]
    fn finds_the_container_by_port_and_address() {
        let published = vec![
            published("aaa", "web", "0.0.0.0", 8080, 8080),
            published("aaa", "web", "0.0.0.0", 8080, 8080),
            published("bbb", "db", "127.0.0.1", 5432, 5432),
        ];

        assert_eq!(
            container_for(&published, 8080, "0.0.0.0"),
            Some(&container("aaa", "web"))
        );
        assert_eq!(
            container_for(&published, 5432, "127.0.0.1"),
            Some(&container("bbb", "db"))
        );
        assert_eq!(container_for(&published, 3000, "0.0.0.0"), None);
    }

    #[test]
    fn a_listener_on_another_address_is_not_the_container() {
        // One container publishes each port, but the listener is somewhere else: it is a
        // different process, so it must not be taken for the container.
        let published = vec![
            published("aaa", "web", "127.0.0.1", 8080, 8080),
            published("bbb", "db", "0.0.0.0", 5432, 5432),
        ];

        assert_eq!(container_for(&published, 8080, "192.168.1.5"), None);
        assert_eq!(container_for(&published, 8080, "::1"), None);
        assert_eq!(container_for(&published, 5432, "192.168.1.5"), None);
    }

    #[test]
    fn the_wildcard_address_matches_however_it_is_written() {
        // `docker ps` writes `0.0.0.0` and `[::]`, lsof writes `*`.
        let published = parse_ps_output("abc\tweb\t0.0.0.0:8080->80/tcp, [::]:8080->80/tcp\n");
        let scanned = normalize_address("*");

        assert_eq!(
            container_for(&published, 8080, &scanned),
            Some(&container("abc", "web"))
        );
    }

    #[test]
    fn the_address_decides_between_containers_on_one_port() {
        let published = vec![
            published("aaa", "first", "127.0.0.1", 8080, 8080),
            published("bbb", "second", "192.168.1.5", 8080, 8080),
        ];

        assert_eq!(
            container_for(&published, 8080, "192.168.1.5"),
            Some(&container("bbb", "second"))
        );
        // No address matches, so there is no telling which container it is.
        assert_eq!(container_for(&published, 8080, "0.0.0.0"), None);
    }

    #[test]
    fn attaching_leaves_entries_not_owned_by_docker_alone() {
        // No Docker-owned entry: `docker ps` is not run and nothing changes.
        let mut ports = vec![entry(3000, "node"), entry(5432, "postgres")];
        let before = ports.clone();
        attach_containers(&mut ports);
        assert_eq!(ports, before);
    }

    #[test]
    fn json_shows_the_container_name() {
        assert_eq!(
            serde_json::to_string(&container("4f2a9c1b7e3d", "web-postgres-1"))
                .expect("container serializes"),
            "\"web-postgres-1\""
        );
    }
}
