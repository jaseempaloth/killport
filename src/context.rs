//! The full name, command line and working directory of each listening process. `lsof`
//! cuts process names to 9 characters (`Code\x20H` for `Code Helper (Plugin)`), and many
//! dev servers run as plain `node` or `python3`, so the command line and folder are what
//! tell them apart.
//!
//! It asks `ps` and `lsof` once each for every PID. Anything that can't be read
//! (another user's process, one that has exited, a tool that fails or times out) stays
//! `-`, and is never an error.

use std::collections::HashMap;
use std::process::Command;
use std::thread;
use std::time::Duration;

use crate::command::run_command;
use crate::ports::PortEntry;

/// How long `ps` or `lsof` may take. The command line and folder are extras: if they are
/// slow, the ports are shown without them.
const CONTEXT_TIMEOUT: Duration = Duration::from_secs(2);

/// What `ps` and `lsof` found, by PID.
#[derive(Debug, Default, PartialEq, Eq)]
struct Context {
    commands: HashMap<u32, String>,
    files: Files,
}

/// The working directory and executable of each process, from `lsof -d cwd,txt`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Files {
    pub cwds: HashMap<u32, String>,
    pub executables: HashMap<u32, String>,
}

/// Fills in `command` and `cwd` for every entry it can, and replaces the cut `process`
/// name with the executable's full file name. The rest keep what they had.
pub fn add_context(entries: &mut [PortEntry]) {
    if entries.is_empty() {
        return;
    }
    let mut pids: Vec<u32> = entries.iter().map(|entry| entry.pid).collect();
    pids.sort_unstable();
    pids.dedup();

    let context = match std::env::consts::OS {
        "macos" => read_with_ps_and_lsof(&pids),
        _ => Context::default(),
    };
    for entry in entries {
        if let Some(command) = context.commands.get(&entry.pid) {
            entry.command.clone_from(command);
        }
        if let Some(cwd) = context.files.cwds.get(&entry.pid) {
            entry.cwd.clone_from(cwd);
        }
        if let Some(name) = context
            .files
            .executables
            .get(&entry.pid)
            .and_then(|path| full_name(path, &entry.process))
        {
            entry.process = name;
        }
    }
}

/// The file name of `executable` when it starts with `short`, the name lsof showed. The
/// executable is the program the process runs, not a title it chose for itself, so a
/// `node` server that renames itself stays `node`. A name that doesn't start with
/// `short` belongs to another process (the PID was reused), and is not used.
pub fn full_name(executable: &str, short: &str) -> Option<String> {
    let name = executable.rsplit('/').next()?;
    (!name.is_empty() && !short.is_empty() && name.starts_with(short)).then(|| name.to_owned())
}

/// Runs `ps` and `lsof` at the same time, once each for all `pids`.
fn read_with_ps_and_lsof(pids: &[u32]) -> Context {
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");

    thread::scope(|scope| {
        let commands = scope.spawn(|| {
            let mut ps = Command::new("ps");
            // -ww: never cut lines to the terminal width. A UTF-8 locale keeps non-ASCII
            // arguments readable; ps still writes control characters as octal escapes.
            ps.args(["-ww", "-o", "pid=", "-o", "command=", "-p", &list])
                .env("LC_ALL", "en_US.UTF-8");
            stdout_of(ps)
                .map(|output| parse_ps_output(&output))
                .unwrap_or_default()
        });
        let files = scope.spawn(|| {
            let mut lsof = Command::new("lsof");
            // -a: only the cwd and txt (program and library) entries of these PIDs.
            // -F p f n: one field per line.
            lsof.args(["-a", "-d", "cwd,txt", "-Fpfn", "-p", &list]);
            stdout_of(lsof)
                .map(|output| parse_lsof_files_output(&output))
                .unwrap_or_default()
        });
        Context {
            commands: commands.join().unwrap_or_default(),
            files: files.join().unwrap_or_default(),
        }
    })
}

/// The output of `command`, whatever its exit status: `ps` and `lsof` exit 1 when one of
/// the PIDs has exited or can't be read, and still print the others. `None` when it
/// could not be run or timed out.
fn stdout_of(command: Command) -> Option<String> {
    run_command(command, CONTEXT_TIMEOUT)
        .ok()
        .map(|output| output.stdout)
}

/// Parses `ps -o pid= -o command=` output: a PID, a space and the command line on each
/// line. `ps` writes control characters in arguments as octal escapes such as `\012`, so
/// an argument can't start a line of its own and pass for another PID.
pub fn parse_ps_output(output: &str) -> HashMap<u32, String> {
    let mut commands = HashMap::new();
    for line in output.lines() {
        let Some((pid, command)) = line.trim_start().split_once(' ') else {
            continue;
        };
        let (Ok(pid), command) = (pid.parse(), command.trim()) else {
            continue;
        };
        if !command.is_empty() {
            commands.entry(pid).or_insert_with(|| command.to_owned());
        }
    }
    commands
}

/// Parses `lsof -a -d cwd,txt -Fpfn` output: a `p<PID>` line starts each process, an
/// `f<descriptor>` line starts each file, and its `n<path>` line holds the path. The
/// `cwd` file is the working directory, and the first `txt` file is the program itself
/// (the libraries it loads follow it). Processes lsof can't read are missing.
pub fn parse_lsof_files_output(output: &str) -> Files {
    let mut files = Files::default();
    let mut pid = None;
    let mut descriptor = "";
    for line in output.lines() {
        if let Some(value) = line.strip_prefix('p') {
            pid = value.parse::<u32>().ok();
            descriptor = "";
        } else if let Some(value) = line.strip_prefix('f') {
            descriptor = value;
        } else if let (Some(path), Some(pid)) = (line.strip_prefix('n'), pid) {
            // lsof can write a note, such as `(readlink: Permission denied)`, instead of
            // a path. Only absolute paths are kept.
            if !path.starts_with('/') {
                continue;
            }
            let paths = match descriptor {
                "cwd" => &mut files.cwds,
                "txt" => &mut files.executables,
                _ => continue,
            };
            paths
                .entry(pid)
                .or_insert_with(|| decode_lsof_escapes(path));
        }
    }
    files
}

/// Undoes lsof's escaping of names in one pass: `\\` is a backslash, `\xNN` is a byte
/// (lsof writes every non-ASCII byte this way, so `café` arrives as `caf\xc3\xa9`), and
/// `\b`, `\f`, `\n`, `\r` and `\t` are control characters. lsof's `^X` form for other
/// control characters is kept as it is, because a name can contain a real `^`.
pub(crate) fn decode_lsof_escapes(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let (byte, length) = if bytes[index] == b'\\' {
            match bytes.get(index + 1) {
                Some(b'\\') => (b'\\', 2),
                Some(b'b') => (0x08, 2),
                Some(b'f') => (0x0c, 2),
                Some(b'n') => (b'\n', 2),
                Some(b'r') => (b'\r', 2),
                Some(b't') => (b'\t', 2),
                Some(b'x') => {
                    let high = bytes.get(index + 2).copied().and_then(hex_value);
                    let low = bytes.get(index + 3).copied().and_then(hex_value);
                    match (high, low) {
                        (Some(high), Some(low)) => (high * 16 + low, 4),
                        _ => (b'\\', 1),
                    }
                }
                _ => (b'\\', 1),
            }
        } else {
            (bytes[index], 1)
        };
        decoded.push(byte);
        index += length;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex_value(digit: u8) -> Option<u8> {
    char::from(digit)
        .to_digit(16)
        .and_then(|value| u8::try_from(value).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ps_output_by_pid() {
        // Captured on macOS: right-aligned PIDs, and a trailing space after a title the
        // process set itself.
        let output =
            "  646 /System/Library/CoreServices/ControlCenter.app/Contents/MacOS/ControlCenter
91416 next-server (v16.4.2)
 3975 /Applications/My App.app/Contents/MacOS/My App --port 3000
";

        let commands = parse_ps_output(output);

        assert_eq!(commands.len(), 3);
        assert_eq!(
            commands[&646],
            "/System/Library/CoreServices/ControlCenter.app/Contents/MacOS/ControlCenter"
        );
        assert_eq!(commands[&91416], "next-server (v16.4.2)");
        assert_eq!(
            commands[&3975],
            "/Applications/My App.app/Contents/MacOS/My App --port 3000"
        );
    }

    #[test]
    fn ps_lines_without_a_pid_or_command_are_skipped() {
        let output = "garbage line\n  42\n  43 \n\nps: process id too large: 999999\n 44 ok\n";
        assert_eq!(
            parse_ps_output(output),
            HashMap::from([(44, "ok".to_owned())])
        );
        assert!(parse_ps_output("").is_empty());
    }

    #[test]
    fn ps_octal_escapes_are_kept_as_text() {
        // A process whose argument holds a newline and a fake ps line, as ps prints it.
        let output = "68367 python3 -c pass a\\012  1 fake-cmd\n";
        assert_eq!(
            parse_ps_output(output),
            HashMap::from([(68367, "python3 -c pass a\\012  1 fake-cmd".to_owned())])
        );
    }

    #[test]
    fn parses_lsof_cwd_and_program_by_pid() {
        // Captured on macOS. lsof leaves out processes it can't read, such as PID 1, and
        // lists the program before the libraries it loads.
        let output = "p646\nfcwd\nn/\nftxt\nn/System/Library/CoreServices/AirPlay Receiver.app/Contents/MacOS/AirPlay Receiver\nftxt\nn/usr/lib/dyld\np3975\nfcwd\nn/Users/dev/Developer/app\nftxt\nn/opt/homebrew/Cellar/node/26.0.0/bin/node\n";

        let files = parse_lsof_files_output(output);

        assert_eq!(
            files.cwds,
            HashMap::from([
                (646, "/".to_owned()),
                (3975, "/Users/dev/Developer/app".to_owned()),
            ])
        );
        assert_eq!(
            files.executables,
            HashMap::from([
                (
                    646,
                    "/System/Library/CoreServices/AirPlay Receiver.app/Contents/MacOS/AirPlay Receiver"
                        .to_owned()
                ),
                (3975, "/opt/homebrew/Cellar/node/26.0.0/bin/node".to_owned()),
            ])
        );
    }

    #[test]
    fn the_full_name_must_start_with_the_name_lsof_showed() {
        let helper = "/Applications/Visual Studio Code.app/Contents/Frameworks/Code Helper (Plugin).app/Contents/MacOS/Code Helper (Plugin)";
        assert_eq!(
            full_name(helper, "Code H").as_deref(),
            Some("Code Helper (Plugin)")
        );
        assert_eq!(
            full_name("/opt/homebrew/bin/node", "node").as_deref(),
            Some("node")
        );
        // Another program: the PID was reused between the two lsof runs.
        assert_eq!(full_name("/usr/bin/ssh", "node"), None);
        assert_eq!(full_name("/usr/bin/", "node"), None);
        assert_eq!(full_name("/usr/bin/node", ""), None);
    }

    #[test]
    fn lsof_notes_and_names_without_a_process_are_skipped() {
        let output = "n/before/any/process\np12\nfcwd\nn (readlink: Permission denied)\npnot-a-pid\nfcwd\nn/after/a/bad/pid\np13\nn/no/descriptor\nfmem\nn/a/library\nfcwd\nn/ok\n";
        let files = parse_lsof_files_output(output);
        assert_eq!(files.cwds, HashMap::from([(13, "/ok".to_owned())]));
        assert!(files.executables.is_empty());
        assert_eq!(parse_lsof_files_output(""), Files::default());
    }

    #[test]
    fn lsof_escapes_are_decoded() {
        // Captured on macOS for folders named `café ⚓ dir`, `back\x41slash` and one
        // holding newlines.
        let output = "p1\nfcwd\nn/tmp/caf\\xc3\\xa9 \\xe2\\x9a\\x93 dir\np2\nfcwd\nn/tmp/back\\\\x41slash\np3\nfcwd\nn/tmp/evil\\np1\\nn/fake\n";
        let cwds = parse_lsof_files_output(output).cwds;

        assert_eq!(cwds[&1], "/tmp/café ⚓ dir");
        assert_eq!(cwds[&2], "/tmp/back\\x41slash");
        assert_eq!(cwds[&3], "/tmp/evil\np1\nn/fake");
    }

    #[test]
    fn incomplete_or_unknown_lsof_escapes_are_kept() {
        assert_eq!(decode_lsof_escapes("/a\\xZZ"), "/a\\xZZ");
        assert_eq!(decode_lsof_escapes("/a\\x4"), "/a\\x4");
        assert_eq!(decode_lsof_escapes("/a\\q"), "/a\\q");
        assert_eq!(decode_lsof_escapes("/a\\"), "/a\\");
        assert_eq!(decode_lsof_escapes("/a^Gb"), "/a^Gb");
        assert_eq!(decode_lsof_escapes("/t\\tb\\r\\b\\f"), "/t\tb\r\u{8}\u{c}");
        // Bytes that aren't valid UTF-8 become U+FFFD.
        assert_eq!(decode_lsof_escapes("/a\\xff"), "/a\u{fffd}");
    }

    #[test]
    fn own_process_context_is_read() {
        use crate::ports::{Protocol, State, UNKNOWN};

        let mut entries = [PortEntry {
            protocol: Protocol::Tcp,
            local_address: "127.0.0.1".to_owned(),
            port: 1,
            pid: std::process::id(),
            process: "kill".to_owned(),
            user: UNKNOWN.to_owned(),
            state: State::Listen,
            command: UNKNOWN.to_owned(),
            cwd: UNKNOWN.to_owned(),
            container: None,
        }];
        add_context(&mut entries);

        let exe = std::env::current_exe().expect("test binary path");
        let name = exe.file_name().expect("file name").to_string_lossy();
        assert!(
            entries[0].command.contains(&*name),
            "{}",
            entries[0].command
        );
        let cwd = std::env::current_dir()
            .and_then(std::fs::canonicalize)
            .expect("current directory");
        assert_eq!(entries[0].cwd, cwd.to_string_lossy());
        assert_eq!(entries[0].process, name);
    }
}
