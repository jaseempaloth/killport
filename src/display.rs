//! Terminal output: colours, banner, port table, compact view, JSON and the spinner.
//!
//! Rendering functions return strings with colour codes. They are written through
//! `anstream`, which removes the codes when stdout is not a terminal or `NO_COLOR` is set.

use std::fmt::Display;
use std::time::Duration;

use anstyle::{Ansi256Color, AnsiColor, Color, RgbColor, Style};
use indicatif::{ProgressBar, ProgressStyle};

use crate::ports::PortEntry;
use crate::safety::{self, Level};

/// A spinner with `message` on stderr until `finish_and_clear` is called.
/// It draws nothing when stderr is not a terminal.
pub fn start_spinner(message: String) -> ProgressBar {
    let spinner = ProgressBar::new_spinner();
    spinner.set_style(
        ProgressStyle::with_template("{spinner:.magenta} {msg}")
            .expect("the spinner template is a valid constant"),
    );
    spinner.set_message(message);
    spinner.enable_steady_tick(Duration::from_millis(80));
    spinner
}

/// Width used when stdout is not a terminal.
const DEFAULT_COLUMNS: usize = 100;
/// Below this width the compact view replaces the table.
const COMPACT_BELOW: usize = 70;
/// From this width the full table layout is used.
const FULL_FROM: usize = 110;

/// Column widths, including one space of padding on each side, for
/// `# PORT PID PROCESS USER ADDRESS PROTO TYPE`.
const MEDIUM_WIDTHS: [usize; 8] = [5, 9, 9, 18, 13, 16, 7, 9];
const FULL_WIDTHS: [usize; 8] = [6, 10, 10, 22, 14, 20, 8, 10];
const HEADERS: [&str; 8] = [
    "#", "PORT", "PID", "PROCESS", "USER", "ADDRESS", "PROTO", "TYPE",
];

const COMPACT_PROCESS_WIDTH: usize = 14;
const COMPACT_USER_WIDTH: usize = 10;

/// The styles used for each part of the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub brand: Style,
    pub accent: Style,
    pub warn: Style,
    pub danger: Style,
    pub muted: Style,
    pub dim: Style,
    pub bold: Style,
    pub port: Style,
    pub pid: Style,
    pub process: Style,
    pub user: Style,
    pub header: Style,
    pub banner_name: Style,
    pub border: Style,
}

impl Theme {
    /// Picks full colour when the terminal advertises it in `COLORTERM`, otherwise 256 colours.
    pub fn detect() -> Self {
        let truecolor = matches!(
            std::env::var("COLORTERM").as_deref(),
            Ok("truecolor" | "24bit")
        );
        Self::new(truecolor)
    }

    pub fn new(truecolor: bool) -> Self {
        let rgb = |hex: u32| Style::new().fg_color(Some(color_from_hex(hex, truecolor)));
        Self {
            brand: rgb(0xA78BFA),
            accent: rgb(0x34D399),
            warn: rgb(0xFBBF24),
            danger: rgb(0xF87171),
            muted: rgb(0x6B7280),
            dim: Style::new().dimmed(),
            bold: Style::new().bold(),
            port: rgb(0x60A5FA).bold(),
            pid: rgb(0xC084FC),
            process: rgb(0xF9A8D4),
            user: rgb(0x67E8F9),
            header: rgb(0xA78BFA).bold().underline(),
            banner_name: rgb(0xC084FC).bold(),
            border: Style::new().fg_color(Some(Color::Ansi(AnsiColor::BrightBlack))),
        }
    }

    fn port_for(&self, port: u16) -> Style {
        if port < 1024 { self.warn } else { self.port }
    }

    fn level(&self, level: Level) -> Style {
        match level {
            Level::Protected => self.danger,
            Level::Caution => self.warn,
            Level::Normal => self.accent,
        }
    }
}

fn color_from_hex(hex: u32, truecolor: bool) -> Color {
    let [_, red, green, blue] = hex.to_be_bytes();
    if truecolor {
        Color::Rgb(RgbColor(red, green, blue))
    } else {
        Color::Ansi256(Ansi256Color(rgb_to_ansi256(red, green, blue)))
    }
}

/// Nearest xterm 256-colour index, using the same formula as the chalk library.
fn rgb_to_ansi256(red: u8, green: u8, blue: u8) -> u8 {
    // Every result is in 16..=255, so the `as u8` casts never truncate.
    if red == green && green == blue {
        return match red {
            0..8 => 16,
            249.. => 231,
            _ => ((f64::from(red) - 8.0) / 247.0 * 24.0).round() as u8 + 232,
        };
    }
    let level = |channel: u8| (f64::from(channel) / 255.0 * 5.0).round() as u8;
    16 + 36 * level(red) + 6 * level(green) + level(blue)
}

/// Wraps `text` in the codes for `style`.
pub fn paint(style: Style, text: impl Display) -> String {
    format!("{style}{text}{style:#}")
}

/// Like [`paint`], for text inside a prompt. Prompts are drawn on stderr outside
/// `anstream`, so this colours only when `anstream` would colour stderr (a terminal,
/// and no `NO_COLOR`).
pub fn paint_prompt(style: Style, text: impl Display) -> String {
    if anstream::AutoStream::choice(&std::io::stderr()) == anstream::ColorChoice::Never {
        text.to_string()
    } else {
        paint(style, text)
    }
}

/// The width of stdout, or 100 when stdout is not a terminal.
pub fn stdout_columns() -> usize {
    terminal_size::terminal_size_of(std::io::stdout())
        .map(|(width, _)| usize::from(width.0))
        .filter(|&width| width > 0)
        .unwrap_or(DEFAULT_COLUMNS)
}

/// How the port list is laid out for a terminal width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Compact,
    Table([usize; 8]),
}

pub fn layout_for(columns: usize) -> Layout {
    if columns < COMPACT_BELOW {
        Layout::Compact
    } else if columns < FULL_FROM {
        Layout::Table(MEDIUM_WIDTHS)
    } else {
        Layout::Table(FULL_WIDTHS)
    }
}

/// The boxed banner, with a blank line before and after.
pub fn render_banner(theme: &Theme) -> String {
    const CONTENT: &str = "  ⚓ killport  — port manager for devs  ";
    let border = "═".repeat(display_width(CONTENT));
    format!(
        "\n  {}\n  {}  {}  {}  {}\n  {}\n\n",
        paint(theme.brand, format!("╔{border}╗")),
        paint(theme.brand, "║"),
        paint(theme.banner_name, "⚓ killport"),
        paint(theme.muted, "— port manager for devs"),
        paint(theme.brand, "║"),
        paint(theme.brand, format!("╚{border}╝")),
    )
}

/// The port table, the compact view for narrow terminals, or the "no ports" line.
pub fn render_ports(ports: &[PortEntry], columns: usize, theme: &Theme) -> String {
    if ports.is_empty() {
        return format!(
            "  {} {} Your machine is quiet.\n\n",
            paint(theme.accent, "✓"),
            paint(theme.bold, "No listening ports found."),
        );
    }
    match layout_for(columns) {
        Layout::Compact => render_compact(ports, theme),
        Layout::Table(widths) => render_table(ports, &widths, theme),
    }
}

/// `--json` output: the entries with 2-space indentation and a final newline.
pub fn render_json(ports: &[PortEntry]) -> String {
    let mut json = serde_json::to_string_pretty(ports)
        .expect("port entries hold only strings and numbers, which always serialize");
    json.push('\n');
    json
}

fn render_table(ports: &[PortEntry], widths: &[usize; 8], theme: &Theme) -> String {
    let rule = |left: &str, middle: &str, right: &str| {
        let segments: Vec<String> = widths.iter().map(|&width| "─".repeat(width)).collect();
        paint(
            theme.border,
            format!("{left}{}{right}", segments.join(middle)),
        )
    };
    let row = |cells: [(String, Style); 8]| {
        let bar = paint(theme.border, "│");
        let cells: Vec<String> = cells
            .iter()
            .zip(widths)
            .map(|((text, style), &width)| cell(text, width, *style))
            .collect();
        format!("{bar}{}{bar}", cells.join(&bar))
    };

    let mut lines = vec![
        rule("┌", "┬", "┐"),
        row(HEADERS.map(|header| (header.to_owned(), theme.header))),
    ];
    for (index, entry) in ports.iter().enumerate() {
        let label = safety::classify(entry.port, &entry.process);
        lines.push(rule("├", "┼", "┤"));
        lines.push(row([
            ((index + 1).to_string(), theme.muted),
            (format!(":{}", entry.port), theme.port_for(entry.port)),
            (entry.pid.to_string(), theme.pid),
            (printable(&entry.process), theme.process),
            (printable(&entry.user), theme.user),
            (printable(&entry.local_address), theme.dim),
            (entry.protocol.as_str().to_owned(), theme.muted),
            (label.as_str().to_owned(), theme.level(label.level())),
        ]));
    }
    lines.push(rule("└", "┴", "┘"));

    format!(
        "{}\n\n  {} {} are protected · {} means review before killing · {}\n\n",
        lines.join("\n"),
        paint(theme.muted, "ℹ"),
        paint(theme.danger, "system/priv"),
        paint(theme.warn, "app/check"),
        paint(theme.muted, ports_listening(ports.len())),
    )
}

fn render_compact(ports: &[PortEntry], theme: &Theme) -> String {
    let lines: Vec<String> = ports
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let label = safety::classify(entry.port, &entry.process);
            [
                paint(theme.muted, format!("{:>2}", index + 1)),
                paint(
                    theme.port_for(entry.port),
                    format!("{:<7}", format!(":{}", entry.port)),
                ),
                paint(theme.pid, format!("{:<7}", entry.pid)),
                paint(
                    theme.process,
                    format!(
                        "{:<COMPACT_PROCESS_WIDTH$}",
                        truncate(&printable(&entry.process), COMPACT_PROCESS_WIDTH)
                    ),
                ),
                paint(
                    theme.user,
                    format!(
                        "{:<COMPACT_USER_WIDTH$}",
                        truncate(&printable(&entry.user), COMPACT_USER_WIDTH)
                    ),
                ),
                paint(theme.level(label.level()), label.as_str()),
            ]
            .join("  ")
        })
        .collect();

    format!(
        "{}\n\n  {} Compact view · {} protected · {} review first · {}\n\n",
        lines.join("\n"),
        paint(theme.muted, "ℹ"),
        paint(theme.danger, "system/priv"),
        paint(theme.warn, "app/check"),
        paint(theme.muted, ports_listening(ports.len())),
    )
}

/// One table cell: the text cut to fit, padded to the column width with one space each side.
fn cell(text: &str, width: usize, style: Style) -> String {
    let inner = width.saturating_sub(2);
    let text = truncate(text, inner);
    let padding = inner.saturating_sub(text.chars().count());
    format!(" {}{} ", paint(style, &text), " ".repeat(padding))
}

/// Shows control characters as `?`. Process, user and address names come from other
/// processes, and a name holding an escape sequence could otherwise change the terminal
/// (its title, colours or contents). Use it wherever a scanned name is printed.
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// Cuts `text` to at most `max` characters, ending with `…` when it was cut.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

fn ports_listening(count: usize) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} port{plural} listening")
}

/// Terminal columns taken by `text`, counting `⚓` and emoji as 2.
fn display_width(text: &str) -> usize {
    text.chars().map(|c| if is_wide(c) { 2 } else { 1 }).sum()
}

fn is_wide(c: char) -> bool {
    let code = u32::from(c);
    code == 0x2693 || (0x1F300..=0x1FAFF).contains(&code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{Protocol, State};

    /// Expected output in these tests was produced by killport v1.0.0 (the JavaScript version).
    fn sample_ports() -> Vec<PortEntry> {
        let entry = |port, pid, process: &str, user: &str, address: &str, protocol| PortEntry {
            protocol,
            local_address: address.to_owned(),
            port,
            pid,
            process: process.to_owned(),
            user: user.to_owned(),
            state: State::Listen,
        };
        vec![
            entry(80, 1, "nginx", "root", "0.0.0.0", Protocol::Tcp),
            entry(3000, 12345, "node", "dev", "127.0.0.1", Protocol::Tcp),
            entry(
                5000,
                916,
                "ControlCe",
                "jaseempaloth",
                "0.0.0.0",
                Protocol::Tcp6,
            ),
            entry(
                54764,
                36373,
                "language_server_with_a_long_name",
                "a_very_long_user_name",
                "fe80::1234:5678:9abc:def0",
                Protocol::Tcp6,
            ),
        ]
    }

    fn plain(text: &str) -> String {
        anstream::adapter::strip_str(text).to_string()
    }

    #[test]
    fn layout_switches_at_70_and_110_columns() {
        assert_eq!(layout_for(69), Layout::Compact);
        assert_eq!(layout_for(70), Layout::Table(MEDIUM_WIDTHS));
        assert_eq!(layout_for(96), Layout::Table([5, 9, 9, 18, 13, 16, 7, 9]));
        assert_eq!(layout_for(109), Layout::Table(MEDIUM_WIDTHS));
        assert_eq!(layout_for(110), Layout::Table(FULL_WIDTHS));
        assert_eq!(
            layout_for(120),
            Layout::Table([6, 10, 10, 22, 14, 20, 8, 10])
        );
    }

    #[test]
    fn compact_view_matches_v1() {
        let output = render_ports(&sample_ports(), 60, &Theme::new(true));
        assert_eq!(
            plain(&output),
            include_str!("../tests/fixtures/ports-60.txt")
        );
    }

    #[test]
    fn medium_table_matches_v1() {
        let output = render_ports(&sample_ports(), 96, &Theme::new(true));
        assert_eq!(
            plain(&output),
            include_str!("../tests/fixtures/ports-96.txt")
        );
    }

    #[test]
    fn full_table_matches_v1() {
        let output = render_ports(&sample_ports(), 120, &Theme::new(true));
        assert_eq!(
            plain(&output),
            include_str!("../tests/fixtures/ports-120.txt")
        );
    }

    #[test]
    fn empty_list_matches_v1() {
        let output = render_ports(&[], 96, &Theme::new(true));
        assert_eq!(
            plain(&output),
            include_str!("../tests/fixtures/ports-empty.txt")
        );
    }

    #[test]
    fn banner_matches_v1_and_is_44_columns_wide() {
        let output = plain(&render_banner(&Theme::new(true)));
        assert_eq!(output, include_str!("../tests/fixtures/banner.txt"));
        for line in output.lines().filter(|line| !line.is_empty()) {
            assert_eq!(display_width(line), 44, "{line}");
        }
    }

    #[test]
    fn truncate_cuts_with_an_ellipsis() {
        assert_eq!(truncate("node", 14), "node");
        assert_eq!(
            truncate("language_server_with_a_long_name", 14),
            "language_serv…"
        );
        assert_eq!(truncate("abcdef", 6), "abcdef");
        assert_eq!(truncate("abcdefg", 6), "abcde…");
    }

    #[test]
    fn colours_use_rgb_or_the_same_256_colour_values_as_v1() {
        let truecolor = Theme::new(true);
        assert_eq!(
            truecolor.brand.get_fg_color(),
            Some(Color::Rgb(RgbColor(0xA7, 0x8B, 0xFA)))
        );

        // Values from chalk's rgbToAnsi256 for the theme colours.
        for (hex, expected) in [
            (0xA78BFA, 147),
            (0x34D399, 79),
            (0xFBBF24, 221),
            (0xF87171, 210),
            (0x6B7280, 103),
            (0x60A5FA, 111),
            (0xC084FC, 183),
            (0xF9A8D4, 218),
            (0x67E8F9, 123),
            (0x808080, 244),
            (0x000000, 16),
            (0xFFFFFF, 231),
        ] {
            assert_eq!(
                color_from_hex(hex, false),
                Color::Ansi256(Ansi256Color(expected)),
                "{hex:06X}"
            );
        }
    }

    #[test]
    fn rendered_output_carries_colour_codes() {
        let output = render_ports(&sample_ports(), 96, &Theme::new(true));
        assert!(output.contains("\u{1b}["));
        assert_ne!(output, plain(&output));
    }

    #[test]
    fn printable_replaces_only_control_characters() {
        assert_eq!(printable("node"), "node");
        assert_eq!(printable("a\u{1b}[2Jb\u{7f}c\u{9b}"), "a?[2Jb?c?");
        assert_eq!(printable("café ⚓ …"), "café ⚓ …");
    }

    #[test]
    fn control_characters_in_names_never_reach_the_terminal() {
        let mut ports = sample_ports();
        // An escape sequence that would set the terminal title, a single-character
        // control sequence introducer, and a carriage return.
        ports[1].process = "evil\u{1b}]0;pwned\u{7}".to_owned();
        ports[1].user = "u\u{9b}2J".to_owned();
        ports[1].local_address = "127.0.0.1\r".to_owned();

        for columns in [60, 96, 120] {
            let output = render_ports(&ports, columns, &Theme::new(true));
            for control in ['\u{7}', '\u{9b}', '\r'] {
                assert!(!output.contains(control), "{columns} columns: {control:?}");
            }
            assert!(
                !output.contains("\u{1b}]"),
                "{columns} columns: title sequence"
            );
            assert!(
                plain(&output).contains("evil?]0;pwned?"),
                "{columns} columns"
            );
        }
    }

    #[test]
    fn json_matches_v1_format() {
        let ports = &sample_ports()[1..2];
        assert_eq!(
            render_json(ports),
            "[\n  {\n    \"protocol\": \"TCP\",\n    \"localAddress\": \"127.0.0.1\",\n    \"port\": 3000,\n    \"pid\": 12345,\n    \"process\": \"node\",\n    \"user\": \"dev\",\n    \"state\": \"LISTEN\"\n  }\n]\n"
        );
        assert_eq!(render_json(&[]), "[]\n");
    }
}
