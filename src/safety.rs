//! Safety labels: how careful to be before killing the process on a port.

use crate::docker;

/// macOS system services, matched against the whole lowercased process name.
const SYSTEM_PROCESSES: [&str; 14] = [
    "airplayxpchelper",
    "apsd",
    "bluetoothd",
    "configd",
    "controlce",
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
const APP_SUPPORT_PATTERNS: [&str; 7] = [
    "antigravi",
    "code helper",
    "electron",
    "firefox",
    "google",
    "language_",
    "safari",
];

/// Starts of development server process names, matched against the start of the
/// lowercased name only, so `mongod` does not count as `go`.
const DEV_PROCESS_PREFIXES: [&str; 11] = [
    "bun", "cargo", "deno", "go", "java", "node", "php", "python", "rails", "ruby", "vite",
];

/// Starts of the program names of processes that run a whole virtual machine and listen
/// on its forwarded ports, matched against the start of the lowercased name after the last
/// `/`. Each is at most 9 characters, so lsof's cut of the name matches too.
///
/// - `qemu-syst`: `qemu-system-*`, whose user networking (`hostfwd`) listens inside the
///   VM process. Not `qemu`, so `qemu-nbd` and `qemu-img` do not count.
/// - `qemulaunc`: UTM's `QEMULauncher`, which runs QEMU for each VM.
/// - `limactl`: Lima's host agent (`limactl hostagent`), also used by Colima.
/// - `orbstack`: `OrbStack Helper`, which manages OrbStack's VM and listens on its
///   forwarded ports. Killing it takes down OrbStack with every container and machine.
const VM_PROCESS_PREFIXES: [&str; 4] = ["qemu-syst", "qemulaunc", "limactl", "orbstack"];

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
    /// A process that runs a whole virtual machine and forwards this port from it. Killing
    /// it stops the VM, not only the service on the port.
    Vm,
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
            Self::Vm => "vm",
            Self::Priv => "priv",
            Self::System => "system",
            Self::App => "app",
            Self::Dev => "dev",
            Self::Check => "check",
        }
    }

    pub fn level(self) -> Level {
        match self {
            Self::Vm | Self::Priv | Self::System => Level::Protected,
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
            Self::Vm => format!(
                "{process} runs a virtual machine and forwards this port from it. Killing it \
                 stops the whole VM, not only the service on this port."
            ),
            Self::Priv => "Privileged ports usually belong to system services.".to_owned(),
            Self::System => format!("{process} looks like a macOS system service."),
            Self::App => format!("{process} looks like an app support process, not a dev server."),
            Self::Dev => "Common development server process.".to_owned(),
            Self::Check => "Unknown process. Check the PID before killing it.".to_owned(),
        }
    }
}

/// Labels the process on a port. The first matching rule wins.
///
/// Docker comes first: a container publishing port 80 is still a container, and the
/// `priv` rule must not lead to killing Docker itself. A VM comes next, so a VM forwarding
/// port 80 says that killing it stops the VM.
pub fn classify(port: u16, process: &str) -> Label {
    let name = process.to_lowercase();

    if docker::is_docker_owner(process) {
        Label::Docker
    } else if is_vm_owner(process) {
        Label::Vm
    } else if port < 1024 {
        Label::Priv
    } else if SYSTEM_PROCESSES.contains(&name.as_str()) {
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

/// Whether `process` runs a whole virtual machine: see [`VM_PROCESS_PREFIXES`]. Takes the
/// part after the last `/`, so a full program path matches too.
fn is_vm_owner(process: &str) -> bool {
    let name = process.rsplit('/').next().unwrap_or(process).to_lowercase();
    VM_PROCESS_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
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
        assert_eq!(classify(5000, "ControlCe"), Label::System);
        assert_eq!(classify(64314, "rapportd"), Label::System);
        assert_eq!(Label::System.level(), Level::Protected);
    }

    #[test]
    fn app_support_processes_need_caution() {
        assert_eq!(classify(9222, "Google"), Label::App);
        assert_eq!(classify(54764, "language_server_macos_arm"), Label::App);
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
    fn vm_processes_are_protected_on_any_port() {
        for process in [
            // lsof's 9-character cut, as the scan reports it.
            "qemu-syst",
            "QEMULaunc",
            "limactl",
            "OrbStack\\",
            // Full names and paths.
            "qemu-system-aarch64",
            "qemu-system-x86_64",
            "QEMULauncher",
            "OrbStack Helper",
            "/opt/homebrew/bin/limactl",
            "/Applications/UTM.app/Contents/XPCServices/QEMUHelper.xpc/Contents/MacOS/\
             QEMULauncher.app/Contents/MacOS/QEMULauncher",
        ] {
            assert_eq!(classify(2222, process), Label::Vm, "{process}");
            assert_eq!(classify(80, process), Label::Vm, "{process}");
        }
        assert_eq!(Label::Vm.level(), Level::Protected);
    }

    #[test]
    fn qemu_tools_and_tunnels_are_not_vms() {
        // qemu-nbd serves a disk image over TCP; killing it stops no VM. An ssh -L tunnel
        // (also Colima's default port forwarder) only drops its forwards when killed.
        for process in ["qemu-nbd", "qemu-img", "ssh", "lima", "orb", "colima"] {
            assert_eq!(classify(10809, process), Label::Check, "{process}");
        }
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
            Label::Vm.reason("qemu-syst"),
            "qemu-syst runs a virtual machine and forwards this port from it. Killing it \
             stops the whole VM, not only the service on this port."
        );
        assert_eq!(
            Label::Docker.reason("com.docke"),
            "Docker publishes this port for a container. killport stops the container, not Docker."
        );
    }
}
