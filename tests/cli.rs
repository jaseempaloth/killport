//! End-to-end checks of the `killport` binary. Tests that scan run the real `lsof`
//! (or `netstat`/`ss` on Linux).

use assert_cmd::Command;
use predicates::prelude::*;

fn killport() -> Command {
    Command::cargo_bin("killport").expect("the killport binary is built for tests")
}

#[test]
fn help_lists_flags_and_examples() {
    killport()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::starts_with(
            "See every port in use. Kill what you don't need.\n",
        ))
        .stdout(predicate::str::contains("Usage: killport"))
        .stdout(predicate::str::contains("--proc"))
        .stdout(predicate::str::contains("-v, --version"))
        .stdout(predicate::str::contains("killport --kill 3000"));
}

#[test]
fn version_prints_name_and_v_prefixed_version() {
    for flag in ["-v", "--version"] {
        killport()
            .arg(flag)
            .assert()
            .success()
            .stdout("killport v2.0.0\n");
    }
}

#[test]
fn usage_errors_exit_2() {
    for args in [
        &["--bogus"][..],
        &["--port", "0"],
        &["--kill", "not-a-port"],
        &["--force"],
        &["--json", "--kill", "3000"],
        &["--port", "3000", "--kill", "8080"],
    ] {
        killport()
            .args(args)
            .assert()
            .code(2)
            .stdout("")
            .stderr(predicate::str::contains("error:"));
    }
}

#[test]
fn json_mode_writes_a_parseable_array_without_spinner_text() {
    let output = killport()
        .arg("--json")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(output).expect("JSON is UTF-8");

    assert!(!text.contains("Scanning ports"));
    let value: serde_json::Value = serde_json::from_str(&text).expect("stdout is JSON");
    assert!(value.is_array());
}

#[test]
fn json_filter_with_no_match_prints_an_empty_array() {
    killport()
        .args([
            "--json",
            "--process",
            "no-such-process-name-for-killport-tests",
        ])
        .assert()
        .success()
        .stdout("[]\n");
}

#[test]
fn process_filter_matches_the_full_command_line() {
    // This test process listens on a port. Its file name, such as `cli-0a1b2c3d4e5f6a7b`,
    // is longer than the name lsof shows, so only the full command line can match it.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a free port");
    let port = listener.local_addr().expect("local address").port();
    let exe = std::env::current_exe().expect("test binary path");
    let name = exe.file_name().expect("file name").to_string_lossy();

    let output = killport()
        .args(["--json", "--port", &port.to_string(), "--process", &name])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let value: serde_json::Value = serde_json::from_slice(&output).expect("stdout is JSON");

    assert_eq!(value[0]["pid"], std::process::id(), "{value}");
    assert_eq!(value.as_array().map(Vec::len), Some(1), "{value}");
}

#[test]
fn table_mode_prints_without_prompting_when_stdin_is_not_a_terminal() {
    killport()
        .args(["--process", "no-such-process-name-for-killport-tests"])
        .assert()
        .success()
        .stdout(predicate::str::contains("⚓ killport"))
        .stdout(predicate::str::contains("No listening ports found."));
}

#[test]
fn piped_output_has_no_colour_codes() {
    killport()
        .assert()
        .success()
        .stdout(predicate::str::contains("\u{1b}[").not());
}
