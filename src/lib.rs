//! killport: see every process listening on a TCP port, and kill one.
//!
//! `main.rs` parses arguments with [`cli::parse`] and passes them to [`run`].

pub mod cli;
mod command;
pub mod context;
pub mod display;
pub mod docker;
pub mod interactive;
pub mod kill;
pub mod ports;
pub mod safety;

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use crate::cli::Cli;
use crate::display::{Theme, paint, start_spinner};
use crate::interactive::Outcome;

/// Runs killport with parsed arguments and returns the exit code: 0 on success, 1 on failure.
///
/// The interactive menu always ends with exit code 0, whatever the kill's result, as in
/// v1.0.0. Exit codes report failures only for `--kill`, `--json` and scanning.
pub fn run(cli: &Cli) -> ExitCode {
    let theme = Theme::detect();

    loop {
        let spinner = (!cli.json).then(|| start_spinner("Scanning ports...".to_owned()));
        let scanned = ports::listening_ports().map(|ports| {
            // `--port` filters first, so containers, command lines and folders are looked
            // up only for its processes. `--process` matches those too, so it filters last.
            let mut ports = ports::filter_by_port(ports, cli.port);
            docker::attach_containers(&mut ports);
            context::add_context(&mut ports);
            ports::filter_by_process(ports, cli.process.as_deref())
        });
        if let Some(spinner) = &spinner {
            spinner.finish_and_clear();
        }

        let mut ports = match scanned {
            Ok(ports) => ports,
            Err(err) if cli.json => {
                anstream::eprintln!("{err:#}");
                return ExitCode::FAILURE;
            }
            Err(err) => {
                anstream::eprintln!("{} {err:#}", paint(theme.danger, "✖"));
                return ExitCode::FAILURE;
            }
        };

        if let Some(port) = cli.kill {
            return kill::direct_kill(&ports, port, cli.force, cli.allow_protected, &theme);
        }

        let output = if cli.json {
            display::render_json(&ports)
        } else {
            // The menu below picks from the same list, so its row numbers match the table.
            display::sort_by_section(&mut ports);
            let mut text = display::render_banner(&theme);
            text.push_str(&display::render_ports(
                &ports,
                display::stdout_columns(),
                display::home_dir().as_deref(),
                std::env::var("USER").ok().as_deref(),
                &theme,
            ));
            text
        };

        match write_stdout(&output) {
            Ok(()) => {}
            // The reader closed the pipe early, as in `killport | head`; nothing is lost.
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => return ExitCode::SUCCESS,
            Err(err) => {
                anstream::eprintln!("{} could not write output: {err}", paint(theme.danger, "✖"));
                return ExitCode::FAILURE;
            }
        }

        if cli.json || ports.is_empty() || !io::stdin().is_terminal() {
            return ExitCode::SUCCESS;
        }
        match interactive::run_menu(&ports, &theme) {
            Outcome::Rescan => clear_screen(),
            Outcome::Exit => return ExitCode::SUCCESS,
        }
    }
}

fn write_stdout(text: &str) -> io::Result<()> {
    let mut stdout = anstream::stdout().lock();
    stdout.write_all(text.as_bytes())?;
    stdout.flush()
}

/// Clears the terminal before a rescan. Does nothing when stdout is not a terminal.
fn clear_screen() {
    let mut stdout = io::stdout();
    if stdout.is_terminal() {
        // Move to the top-left corner, then clear the screen and its scrollback.
        // Best effort: a terminal that ignores this just keeps the old output above.
        let _ = stdout.write_all(b"\x1b[H\x1b[2J\x1b[3J");
        let _ = stdout.flush();
    }
}
