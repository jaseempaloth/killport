//! Command-line flags and the usage checks clap cannot express on its own.

use std::ffi::OsString;

use clap::builder::NonEmptyStringValueParser;
use clap::error::ErrorKind;
use clap::{Arg, ArgAction, Command, CommandFactory, FromArgMatches, Parser};

use crate::kill::KillTarget;

const EXAMPLES: &str = "\
Examples:
  killport                 Interactive mode
  killport --port 3000     Filter by port
  killport --process next  Filter by name, command line or folder
  killport --kill 3000     Kill port directly
  killport --kill 3000 8080
                           Kill several ports
  killport --kill 3000-3010
                           Kill a range, after asking once
  killport --json          Machine-readable output";

/// Parsed command-line flags.
#[derive(Parser, Debug, Clone, PartialEq, Eq)]
#[command(
    name = "killport",
    // Set here rather than as a doc comment, which clap would strip of its final full stop.
    about = "See every port in use. Kill what you don't need.",
    version = concat!("v", env!("CARGO_PKG_VERSION")),
    // `-v` prints the version (clap's default is `-V`); the flag is added in `command()`.
    disable_version_flag = true,
    // A repeated flag keeps its last value instead of being an error. `--kill` adds up.
    args_override_self = true,
    after_help = EXAMPLES,
)]
pub struct Cli {
    /// Filter results to a specific port
    #[arg(short, long, value_name = "NUM", value_parser = clap::value_parser!(u16).range(1..))]
    pub port: Option<u16>,

    /// Filter by name, command line or folder
    #[arg(
        long,
        visible_alias = "proc",
        value_name = "TEXT",
        allow_hyphen_values = true,
        value_parser = NonEmptyStringValueParser::new(),
    )]
    pub process: Option<String>,

    /// Kill the process on each port or range (3000-3010), without the menu
    #[arg(
        short,
        long,
        value_name = "PORT",
        num_args = 1..,
        action = ArgAction::Append,
        conflicts_with = "json",
    )]
    pub kill: Vec<KillTarget>,

    /// Force kill (SIGKILL), use with --kill
    #[arg(short, long, requires = "kill")]
    pub force: bool,

    /// Kill a range or an unknown process without asking first, use with --kill
    #[arg(short, long, requires = "kill")]
    pub yes: bool,

    /// Permit direct kill for protected system/privileged ports
    #[arg(long)]
    pub allow_protected: bool,

    /// Output as JSON
    #[arg(long)]
    pub json: bool,
}

/// The full clap command, including the `-v, --version` flag.
pub fn command() -> Command {
    Cli::command().arg(
        Arg::new("version")
            .short('v')
            .long("version")
            .action(ArgAction::Version)
            .help("Print version"),
    )
}

/// Parses arguments (the first item is the program name) and applies every usage check.
///
/// # Errors
///
/// Returns clap's error for a usage error, and for `--help` or `--version`, which clap
/// reports as errors that print to stdout and exit 0.
pub fn try_parse_from<I, T>(args: I) -> Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let mut cmd = command();
    let matches = cmd.try_get_matches_from_mut(args)?;
    let cli = Cli::from_arg_matches(&matches).map_err(|err| err.format(&mut cmd))?;

    if let Some(port) = cli.port
        && cli.kill.iter().any(|kill| *kill != KillTarget::Port(port))
    {
        return Err(cmd.error(
            ErrorKind::ArgumentConflict,
            "--port and --kill must refer to the same port when used together",
        ));
    }

    Ok(cli)
}

/// Parses the process arguments. On a usage error, prints it and exits with code 2.
pub fn parse() -> Cli {
    try_parse_from(std::env::args_os()).unwrap_or_else(|err| err.exit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(args: &[&str]) -> Result<Cli, clap::Error> {
        try_parse_from(std::iter::once("killport").chain(args.iter().copied()))
    }

    fn error_kind(args: &[&str]) -> ErrorKind {
        parse_args(args)
            .expect_err("arguments should be rejected")
            .kind()
    }

    #[test]
    fn command_definition_is_valid() {
        command().debug_assert();
    }

    #[test]
    fn accepts_port_process_json_and_allow_protected() {
        let cli = parse_args(&[
            "--port",
            "3000",
            "--process",
            "node",
            "--json",
            "--allow-protected",
        ])
        .expect("valid arguments");

        assert_eq!(cli.port, Some(3000));
        assert_eq!(cli.process.as_deref(), Some("node"));
        assert!(cli.json);
        assert!(cli.allow_protected);
        assert_eq!(cli.kill, []);
    }

    #[test]
    fn short_flags_match_v1() {
        let cli = parse_args(&["-p", "3000", "-k", "3000", "-f"]).expect("valid arguments");

        assert_eq!(cli.port, Some(3000));
        assert_eq!(cli.kill, [KillTarget::Port(3000)]);
        assert!(cli.force);
        assert_eq!(error_kind(&["-v"]), ErrorKind::DisplayVersion);
        assert_eq!(error_kind(&["-h"]), ErrorKind::DisplayHelp);
    }

    #[test]
    fn proc_is_an_alias_for_process() {
        let cli = parse_args(&["--proc", "node"]).expect("valid arguments");
        assert_eq!(cli.process.as_deref(), Some("node"));
    }

    #[test]
    fn process_value_may_start_with_a_hyphen() {
        let cli = parse_args(&["--process", "-x"]).expect("valid arguments");
        assert_eq!(cli.process.as_deref(), Some("-x"));
    }

    #[test]
    fn repeated_flag_keeps_the_last_value() {
        let cli = parse_args(&["--port", "3000", "--port", "4000"]).expect("valid arguments");
        assert_eq!(cli.port, Some(4000));
    }

    #[test]
    fn kill_takes_several_ports_and_ranges() {
        let expected = [
            KillTarget::Port(3000),
            KillTarget::Range(4000, 4010),
            KillTarget::Port(8080),
        ];
        for args in [
            &["--kill", "3000", "4000-4010", "8080", "--force"][..],
            // Repeating the flag adds to the list rather than dropping earlier ports.
            &["--kill", "3000", "-k", "4000-4010", "8080", "--force"],
        ] {
            let cli = parse_args(args).expect("valid arguments");
            assert_eq!(cli.kill, expected, "{args:?}");
            assert!(cli.force);
        }
    }

    #[test]
    fn rejects_bad_ranges() {
        for range in [
            "3010-3000",
            "3000-",
            "-3000",
            "0-10",
            "3000-65536",
            "3000-3005-3010",
            "3000-abc",
        ] {
            assert_usage_error(&["--kill", range]);
            assert_usage_error(&["--kill", "3000", range]);
        }
        let err = parse_args(&["--kill", "3010-3000"]).expect_err("backwards range");
        assert!(err.to_string().contains("3000-3010"), "{err}");
    }

    /// Usage errors exit with code 2.
    fn assert_usage_error(args: &[&str]) {
        let err = parse_args(args).expect_err("arguments should be rejected");
        assert_eq!(err.exit_code(), 2, "{args:?} gave: {err}");
    }

    #[test]
    fn rejects_ports_outside_1_to_65535() {
        for port in ["not-a-port", "0", "65536", "-1", "3000abc", ""] {
            assert_usage_error(&["--port", port]);
            assert_usage_error(&["--kill", port]);
        }
    }

    #[test]
    fn rejects_missing_values() {
        assert_usage_error(&["--port"]);
        assert_usage_error(&["--kill"]);
        assert_usage_error(&["--process"]);
        assert_usage_error(&["--process", ""]);
    }

    #[test]
    fn force_requires_kill() {
        assert_eq!(error_kind(&["--force"]), ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn yes_requires_kill() {
        assert_eq!(error_kind(&["--yes"]), ErrorKind::MissingRequiredArgument);
        let cli = parse_args(&["--kill", "3000-3010", "-y"]).expect("valid arguments");
        assert!(cli.yes);
    }

    #[test]
    fn port_and_kill_must_match() {
        let err = parse_args(&["--port", "3000", "--kill", "8080"]).expect_err("ports differ");

        assert_eq!(err.kind(), ErrorKind::ArgumentConflict);
        assert!(
            err.to_string()
                .contains("--port and --kill must refer to the same port")
        );
        assert!(parse_args(&["--port", "3000", "--kill", "3000"]).is_ok());
        for kill in [&["3000", "3001"][..], &["3000-3010"]] {
            let args = [&["--port", "3000", "--kill"][..], kill].concat();
            assert_eq!(error_kind(&args), ErrorKind::ArgumentConflict, "{args:?}");
        }
    }

    #[test]
    fn json_cannot_be_combined_with_kill() {
        assert_eq!(
            error_kind(&["--json", "--kill", "3000"]),
            ErrorKind::ArgumentConflict
        );
    }

    #[test]
    fn rejects_unknown_flags_and_positional_arguments() {
        assert_eq!(error_kind(&["--bogus"]), ErrorKind::UnknownArgument);
        assert_eq!(error_kind(&["3000"]), ErrorKind::UnknownArgument);
    }
}
