//! Safety labels: how careful to be before killing the process on a port.

use crate::docker;

/// How many characters lsof keeps of a process name. A name of this length may be lsof's
/// cut, used when the full name could not be read.
const LSOF_NAME_LENGTH: usize = 9;

/// macOS system services, by their full lowercased program name. AirPlay Receiver holds
/// ports 5000 and 7000; on older macOS versions ControlCenter did.
const SYSTEM_PROCESSES: [&str; 15] = [
    "airplay receiver",
    "airplayxpchelper",
    "apsd",
    "bluetoothd",
    "configd",
    "controlcenter",
    "coreaudiod",
    "distnoted",
    "identityservicesd",
    "launchd",
    "mdnsresponder",
    "rapportd",
    "sharingd",
    "syslogd",
    "usereventagent",
];

/// Parts of app helper process names, matched anywhere in the lowercased name.
const APP_SUPPORT_PATTERNS: [&str; 9] = [
    "antigravi",
    "claude",
    "code helper",
    "electron",
    "firefox",
    "google",
    "language_",
    "safari",
    "t3 code",
];

/// Starts of development server process names, matched against the start of the
/// lowercased name only, so `mongod` does not count as `go`.
const DEV_PROCESS_PREFIXES: [&str; 11] = [
    "bun", "cargo", "deno", "go", "java", "node", "php", "python", "rails", "ruby", "vite",
];

/// How careful to be before killing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// A common development server.
    Normal,
    /// Ask again before killing.
    Caution,
    /// Refuse a direct kill unless the user allows it.
    Protected,
}

/// The label shown in the TYPE column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    /// Docker's port forwarder, for a port a container publishes. Killing it would not
    /// stop the container, so killport stops the container instead.
    Docker,
    /// A port below 1024.
    Priv,
    /// A known macOS system service.
    System,
    /// An app helper process, not a dev server.
    App,
    /// A common development server.
    Dev,
    /// Anything else.
    Check,
}

impl Label {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Priv => "priv",
            Self::System => "system",
            Self::App => "app",
            Self::Dev => "dev",
            Self::Check => "check",
        }
    }

    pub fn level(self) -> Level {
        match self {
            Self::Priv | Self::System => Level::Protected,
            // Not protected: killport never signals Docker itself, only stops one container.
            Self::Docker | Self::App | Self::Check => Level::Caution,
            Self::Dev => Level::Normal,
        }
    }

    /// Why the label applies, for confirmation prompts and refusals.
    pub fn reason(self, process: &str) -> String {
        match self {
            Self::Docker => {
                "Docker publishes this port for a container. killport stops the container, \
                 not Docker."
                    .to_owned()
            }
            Self::Priv => "Privileged ports usually belong to system services.".to_owned(),
            Self::System => format!("{process} looks like a macOS system service."),
            Self::App => format!("{process} looks like an app support process, not a dev server."),
            Self::Dev => "Common development server process.".to_owned(),
            Self::Check => "Unknown process. Check the PID before killing it.".to_owned(),
        }
    }
}

/// Whether `name` is the system service `system`: the whole name, or lsof's 9-character
/// cut of it (`controlce` for `controlcenter`, `airplay r` for `airplay receiver`).
fn is_system_name(name: &str, system: &str) -> bool {
    name == system || (name.chars().count() == LSOF_NAME_LENGTH && system.starts_with(name))
}

/// Labels the process on a port. The first matching rule wins.
///
/// Docker comes first: a container publishing port 80 is still a container, and the
/// `priv` rule must not lead to killing Docker itself.
pub fn classify(port: u16, process: &str) -> Label {
    let name = process.to_lowercase();

    if docker::is_docker_owner(process) {
        Label::Docker
    } else if port < 1024 {
        Label::Priv
    } else if SYSTEM_PROCESSES
        .iter()
        .any(|system| is_system_name(&name, system))
    {
        Label::System
    } else if APP_SUPPORT_PATTERNS
        .iter()
        .any(|pattern| name.contains(pattern))
    {
        Label::App
    } else if DEV_PROCESS_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        Label::Dev
    } else {
        Label::Check
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privileged_ports_are_protected_whatever_the_process() {
        assert_eq!(classify(80, "node"), Label::Priv);
        assert_eq!(classify(1023, "node"), Label::Priv);
        assert_eq!(Label::Priv.level(), Level::Protected);
    }

    #[test]
    fn known_macos_services_are_protected() {
        for process in [
            "AirPlay Receiver",
            "AirPlay R",
            "ControlCenter",
            "ControlCe",
            "rapportd",
        ] {
            assert_eq!(classify(5000, process), Label::System, "{process}");
        }
        // A short name is lsof's cut only at exactly 9 characters.
        for process in ["AirPlay", "Control", "rapport", "ControlCenterX"] {
            assert_ne!(classify(5000, process), Label::System, "{process}");
        }
        assert_eq!(Label::System.level(), Level::Protected);
    }

    #[test]
    fn app_support_processes_need_caution() {
        assert_eq!(classify(9222, "Google"), Label::App);
        assert_eq!(classify(54764, "language_server_macos_arm"), Label::App);
        assert_eq!(classify(56920, "Code Helper (Plugin)"), Label::App);
        assert_eq!(classify(53947, "claude"), Label::App);
        assert_eq!(classify(3773, "T3 Code (Beta)"), Label::App);
        assert_eq!(Label::App.level(), Level::Caution);
    }

    #[test]
    fn common_dev_servers_are_normal() {
        for process in [
            "node", "nodemon", "python3", "Python", "cargo", "java", "php-fpm", "gopls",
        ] {
            assert_eq!(classify(3000, process), Label::Dev, "{process}");
        }
        assert_eq!(Label::Dev.level(), Level::Normal);
    }

    #[test]
    fn dev_names_must_start_the_process_name() {
        for process in [
            "mongod",
            "mongos",
            "hugo",
            "django",
            "argocd",
            "algolia",
            "ubuntu-advantage",
        ] {
            assert_eq!(classify(27017, process), Label::Check, "{process}");
        }
    }

    #[test]
    fn docker_port_forwarders_are_docker_on_any_port() {
        for process in ["com.docke", "com.docker.backend"] {
            assert_eq!(classify(5432, process), Label::Docker, "{process}");
            assert_eq!(classify(80, process), Label::Docker, "{process}");
        }
        assert_eq!(classify(2375, "dockerd"), Label::Check);
        assert_eq!(Label::Docker.level(), Level::Caution);
    }

    #[test]
    fn unknown_processes_need_checking() {
        assert_eq!(classify(6379, "redis-server"), Label::Check);
        assert_eq!(Label::Check.level(), Level::Caution);
    }

    #[test]
    fn reasons_match_v1() {
        assert_eq!(
            Label::System.reason("ControlCe"),
            "ControlCe looks like a macOS system service."
        );
        assert_eq!(
            Label::App.reason("Google"),
            "Google looks like an app support process, not a dev server."
        );
        assert_eq!(
            Label::Priv.reason("nginx"),
            "Privileged ports usually belong to system services."
        );
        assert_eq!(
            Label::Dev.reason("node"),
            "Common development server process."
        );
        assert_eq!(
            Label::Check.reason("x"),
            "Unknown process. Check the PID before killing it."
        );
        assert_eq!(
            Label::Docker.reason("com.docke"),
            "Docker publishes this port for a container. killport stops the container, not Docker."
        );
    }
}
