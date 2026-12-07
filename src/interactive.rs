//! The interactive menu shown after the table when stdin is a terminal.

use inquire::validator::Validation;
use inquire::{Confirm, Select, Text};

use crate::display::{Theme, in_folder, paint, paint_prompt, printable};
use crate::kill::{self, Action};
use crate::ports::PortEntry;
use crate::safety::{self, Level};

/// What `run` should do after the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Clear the screen, scan again and show the menu again.
    Rescan,
    /// Leave killport.
    Exit,
}

const KILL: &str = "Kill a port";
const RESCAN: &str = "Rescan";
const EXIT: &str = "Exit";

/// The longest folder shown in a question. Longer ones are cut from the start, so the
/// question stays on one line in most terminals.
const PROMPT_FOLDER_WIDTH: usize = 40;

/// Shows `Kill a port` / `Rescan` / `Exit` (the default) and carries out the choice.
/// Esc or Ctrl-C at the menu counts as Exit.
pub fn run_menu(ports: &[PortEntry], theme: &Theme) -> Outcome {
    let message = paint_prompt(theme.brand, "Choose an action");
    let choice = Select::new(&message, vec![KILL, RESCAN, EXIT])
        .with_starting_cursor(2)
        .without_filtering()
        .prompt()
        .unwrap_or(EXIT);

    match choice {
        KILL => {
            kill_from_menu(ports, theme);
            Outcome::Exit
        }
        RESCAN => Outcome::Rescan,
        _ => {
            anstream::println!("\n  {}\n", paint(theme.muted, "👋 Bye!"));
            Outcome::Exit
        }
    }
}

/// Asks for a row, confirms, asks again for anything not labelled `dev`, then kills the
/// process, or stops the container for a Docker port.
fn kill_from_menu(ports: &[PortEntry], theme: &Theme) {
    let count = ports.len();
    let message = paint_prompt(theme.brand, "Enter row number to kill:");
    let row = Text::new(&message)
        .with_validator(move |input: &str| {
            Ok(match parse_row(input, count) {
                Ok(_) => Validation::Valid,
                Err(message) => Validation::Invalid(message.into()),
            })
        })
        .prompt();
    // Esc or Ctrl-C while typing the row number cancels.
    let Some(index) = row.ok().and_then(|row| parse_row(&row, count).ok()) else {
        anstream::println!("\n  {}\n", paint(theme.muted, "Cancelled."));
        return;
    };
    let target = &ports[index];

    // The menu asks before protected processes rather than refusing them, so only a
    // Docker port with no container is refused, before any question.
    let action = match kill::action_for(target, true) {
        Ok(action) => action,
        Err(refusal) => {
            kill::print_refusal(&refusal, target.port, theme);
            return;
        }
    };

    let question = match &action {
        Action::Signal(target) => format!(
            "Kill {} (PID {}){} on port {}?",
            paint_prompt(theme.process, printable(&target.process)),
            paint_prompt(theme.pid, target.pid),
            paint_prompt(theme.folder, in_folder(&target.cwd, PROMPT_FOLDER_WIDTH)),
            paint_prompt(theme.port, format!(":{}", target.port)),
        ),
        Action::StopContainer { target, container } => format!(
            "Stop Docker container {} on port {}?",
            paint_prompt(theme.process, printable(&container.name)),
            paint_prompt(theme.port, format!(":{}", target.port)),
        ),
    };
    if !confirm(&question) {
        anstream::println!("\n  {}\n", paint(theme.muted, "Cancelled."));
        return;
    }

    let label = safety::classify(target.port, &target.process);
    if label.level() != Level::Normal {
        let reason = printable(&label.reason(&target.process));
        if !confirm(&format!("{reason} Continue anyway?")) {
            anstream::println!("\n  {}\n", paint(theme.muted, "Left process running."));
            return;
        }
    }

    kill::perform(&action, false, true, theme);
}

/// A yes/no question defaulting to no. Esc, Ctrl-C or a failed prompt count as no.
fn confirm(question: &str) -> bool {
    Confirm::new(question)
        .with_default(false)
        .prompt()
        .unwrap_or(false)
}

/// Turns the typed row number (1 to `count`) into an index into the port list, or the
/// message to show under the prompt.
pub fn parse_row(input: &str, count: usize) -> Result<usize, String> {
    let input = input.trim();
    if input.is_empty() || !input.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("Enter a row number from 1 to {count}."));
    }
    // Leading zeros (`01`) and numbers too big to parse count as rows that don't exist.
    match input.parse::<usize>() {
        Ok(row) if (1..=count).contains(&row) && row.to_string() == input => Ok(row - 1),
        _ => Err(format!("No row {input}. Enter a number from 1 to {count}.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_numbers_are_one_based() {
        assert_eq!(parse_row("1", 2), Ok(0));
        assert_eq!(parse_row("2", 2), Ok(1));
        assert_eq!(parse_row(" 2 ", 2), Ok(1));
    }

    #[test]
    fn non_numbers_ask_for_a_row_number() {
        for input in ["", "  ", "wat", "1abc", "-1", "1.5"] {
            assert_eq!(
                parse_row(input, 2),
                Err("Enter a row number from 1 to 2.".to_owned()),
                "{input:?}"
            );
        }
    }

    #[test]
    fn rows_that_do_not_exist_are_named() {
        assert_eq!(
            parse_row("99", 2),
            Err("No row 99. Enter a number from 1 to 2.".to_owned())
        );
        assert_eq!(
            parse_row("0", 2),
            Err("No row 0. Enter a number from 1 to 2.".to_owned())
        );
        assert_eq!(
            parse_row("01", 2),
            Err("No row 01. Enter a number from 1 to 2.".to_owned())
        );
        assert_eq!(
            parse_row("99999999999999999999999", 2),
            Err("No row 99999999999999999999999. Enter a number from 1 to 2.".to_owned())
        );
    }
}
