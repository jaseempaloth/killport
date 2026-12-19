//! Terminal output: colours, banner, port table, compact view, JSON and the spinner.
//!
//! Rendering functions return strings with colour codes. They are written through
//! `anstream`, which removes the codes when stdout is not a terminal or `NO_COLOR` is set.

use std::fmt::Display;
use std::time::Duration;

use anstyle::{Ansi256Color, AnsiColor, Color, RgbColor, Style};
use indicatif::{ProgressBar, ProgressStyle};

use crate::ports::{PortEntry, UNKNOWN};
use crate::safety::{self, Label, Level};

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
/// The compact view's folder line: 4 spaces of indent, then up to 52 characters, as wide
/// as the line above it.
const COMPACT_FOLDER_INDENT: usize = 4;
const COMPACT_FOLDER_WIDTH: usize = 52;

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
    pub folder: Style,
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
            folder: Style::new(),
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

/// `$HOME`, for showing folders under it with `~`.
pub fn home_dir() -> Option<String> {
    std::env::var("HOME").ok()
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
/// Folders under `home` are shown with `~`.
pub fn render_ports(
    ports: &[PortEntry],
    columns: usize,
    home: Option<&str>,
    theme: &Theme,
) -> String {
    if ports.is_empty() {
        return format!(
            "  {} {} Your machine is quiet.\n\n",
            paint(theme.accent, "✓"),
            paint(theme.bold, "No listening ports found."),
        );
    }
    match layout_for(columns) {
        Layout::Compact => render_compact(ports, home, theme),
        Layout::Table(widths) => render_table(ports, &widths, home, theme),
    }
}

/// `--json` output: the entries with 2-space indentation and a final newline.
pub fn render_json(ports: &[PortEntry]) -> String {
    let mut json = serde_json::to_string_pretty(ports)
        .expect("port entries hold only strings and numbers, which always serialize");
    json.push('\n');
    json
}

/// The table. Under each row, a line spanning every column but `#` shows the folder;
/// the header has a `FOLDER` line to match. The table stays as wide as without it.
fn render_table(
    ports: &[PortEntry],
    widths: &[usize; 8],
    home: Option<&str>,
    theme: &Theme,
) -> String {
    // A horizontal line, with `first` where it meets the bar after `#` and `rest` where
    // it meets the other bars. Folder lines have no bars after the first.
    let rule = |left: &str, first: &str, rest: &str, right: &str| {
        let mut line = left.to_owned();
        for (index, &width) in widths.iter().enumerate() {
            match index {
                0 => {}
                1 => line.push_str(first),
                _ => line.push_str(rest),
            }
            line.push_str(&"─".repeat(width));
        }
        line.push_str(right);
        paint(theme.border, line)
    };
    let bar = paint(theme.border, "│");
    let row = |cells: [(String, Style); 8]| {
        let cells: Vec<String> = cells
            .iter()
            .zip(widths)
            .map(|((text, style), &width)| cell(text, width, *style))
            .collect();
        format!("{bar}{}{bar}", cells.join(&bar))
    };
    // The folder spans the columns after `#` and the bars between them.
    let folder_width = widths[1..].iter().sum::<usize>() + widths.len() - 2;
    let folder_line = |text: &str, style: Style| {
        let text = truncate_start(text, folder_width.saturating_sub(2));
        format!(
            "{bar}{}{bar}{}{bar}",
            cell("", widths[0], theme.muted),
            cell(&text, folder_width, style),
        )
    };

    let mut lines = vec![
        rule("┌", "┬", "┬", "┐"),
        row(HEADERS.map(|header| (header.to_owned(), theme.header))),
        folder_line("FOLDER", theme.header),
    ];
    for (index, entry) in ports.iter().enumerate() {
        let label = safety::classify(entry.port, &entry.process);
        lines.push(rule("├", "┼", "┬", "┤"));
        lines.push(row([
            ((index + 1).to_string(), theme.muted),
            (format!(":{}", entry.port), theme.port_for(entry.port)),
            (entry.pid.to_string(), theme.pid),
            (printable(shown_name(entry)), theme.process),
            (printable(&entry.user), theme.user),
            (printable(&entry.local_address), theme.dim),
            (entry.protocol.as_str().to_owned(), theme.muted),
            (label.as_str().to_owned(), theme.level(label.level())),
        ]));
        lines.push(folder_line(&folder(&entry.cwd, home), theme.folder));
    }
    lines.push(rule("└", "┴", "─", "┘"));

    format!(
        "{}\n\n  {} {} are protected · {} means review before killing · {}\n\n",
        lines.join("\n"),
        paint(theme.muted, "ℹ"),
        paint(theme.danger, protected_labels(ports)),
        paint(theme.warn, caution_labels(ports)),
        paint(theme.muted, ports_listening(ports.len())),
    )
}

/// One line per port, then an indented line with its folder.
fn render_compact(ports: &[PortEntry], home: Option<&str>, theme: &Theme) -> String {
    let lines: Vec<String> = ports
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let label = safety::classify(entry.port, &entry.process);
            let line = [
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
                        truncate(&printable(shown_name(entry)), COMPACT_PROCESS_WIDTH)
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
            .join("  ");
            let shown = truncate_start(&folder(&entry.cwd, home), COMPACT_FOLDER_WIDTH);
            format!(
                "{line}\n{}{}",
                " ".repeat(COMPACT_FOLDER_INDENT),
                paint(theme.folder, shown)
            )
        })
        .collect();

    format!(
        "{}\n\n  {} Compact view · {} protected · {} review first · {}\n\n",
        lines.join("\n"),
        paint(theme.muted, "ℹ"),
        paint(theme.danger, protected_labels(ports)),
        paint(theme.warn, caution_labels(ports)),
        paint(theme.muted, ports_listening(ports.len())),
    )
}

/// The name in the PROCESS column: the container for a Docker port whose container is
/// known (the TYPE column then says `docker`), otherwise the process.
fn shown_name(entry: &PortEntry) -> &str {
    entry
        .container
        .as_ref()
        .map_or(&entry.process, |container| &container.name)
}

/// The labels the footer lists as protected. `vm` is named only when a VM port is shown,
/// so the footer for other lists stays as it was.
fn protected_labels(ports: &[PortEntry]) -> &'static str {
    let any_vm = ports
        .iter()
        .any(|entry| safety::classify(entry.port, &entry.process) == Label::Vm);
    if any_vm {
        "system/priv/vm"
    } else {
        "system/priv"
    }
}

/// The labels the footer lists as "review first". `docker` is named only when a Docker
/// port is shown, so the footer for other lists stays as it was.
fn caution_labels(ports: &[PortEntry]) -> &'static str {
    let any_docker = ports
        .iter()
        .any(|entry| safety::classify(entry.port, &entry.process) == Label::Docker);
    if any_docker {
        "app/check/docker"
    } else {
        "app/check"
    }
}

/// One table cell: the text cut to fit, padded to the column width with one space each side.
fn cell(text: &str, width: usize, style: Style) -> String {
    let inner = width.saturating_sub(2);
    let text = truncate(text, inner);
    let padding = inner.saturating_sub(text.chars().count());
    format!(" {}{} ", paint(style, &text), " ".repeat(padding))
}

/// A process's working directory ready to print: under `home` it starts with `~`, and
/// control characters are shown as `?`. `-` when unknown.
pub fn folder(cwd: &str, home: Option<&str>) -> String {
    printable(&shorten_home(cwd, home))
}

/// The folder for a sentence about a process, such as ` in ~/Developer/app`, cut from
/// the start to at most `max` characters. Empty when the folder is unknown.
pub fn in_folder(cwd: &str, max: usize) -> String {
    if cwd == UNKNOWN {
        return String::new();
    }
    format!(
        " in {}",
        truncate_start(&folder(cwd, home_dir().as_deref()), max)
    )
}

/// Shows `path` under the home folder `home` as `~/...`. Only whole folder names match,
/// so `/Users/devops` is not shortened for the home `/Users/dev`. A home of `/` or an
/// empty one shortens nothing.
pub fn shorten_home(path: &str, home: Option<&str>) -> String {
    let Some(home) = home
        .map(|home| home.trim_end_matches('/'))
        .filter(|home| !home.is_empty())
    else {
        return path.to_owned();
    };
    if path == home {
        return "~".to_owned();
    }
    match path
        .strip_prefix(home)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        Some(rest) => format!("~/{rest}"),
        None => path.to_owned(),
    }
}

/// Shows control characters as `?`. Process, user, address, command and folder names
/// come from other processes, and a name holding an escape sequence could otherwise
/// change the terminal (its title, colours or contents). Use it wherever a scanned name
/// is printed.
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

/// Cuts `text` to at most `max` characters by dropping its start, beginning with `…`
/// when it was cut. For folders, whose last part names the project.
pub fn truncate_start(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let mut cut = "…".to_owned();
    cut.extend(text.chars().skip(count - max.saturating_sub(1)));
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
    use crate::docker::Container;
    use crate::ports::{Protocol, State};

    /// The home folder the sample folders are under.
    const HOME: Option<&str> = Some("/Users/dev");

    /// The fixtures keep the columns, widths and text of killport v1.0.0 (the JavaScript
    /// version), and add a folder line under each row. The folders cover a system
    /// service's `/`, a project under the home folder, one that can't be read, and one
    /// too long for any layout.
    fn sample_ports() -> Vec<PortEntry> {
        let entry =
            |port, pid, process: &str, user: &str, address: &str, protocol, cwd: &str| PortEntry {
                protocol,
                local_address: address.to_owned(),
                port,
                pid,
                process: process.to_owned(),
                user: user.to_owned(),
                state: State::Listen,
                command: format!("{process} --serve"),
                cwd: cwd.to_owned(),
                container: None,
            };
        vec![
            entry(80, 1, "nginx", "root", "0.0.0.0", Protocol::Tcp, "/"),
            entry(
                3000,
                12345,
                "node",
                "dev",
                "127.0.0.1",
                Protocol::Tcp,
                "/Users/dev/Developer/app",
            ),
            entry(
                5000,
                916,
                "ControlCe",
                "jaseempaloth",
                "0.0.0.0",
                Protocol::Tcp6,
                UNKNOWN,
            ),
            entry(
                54764,
                36373,
                "language_server_with_a_long_name",
                "a_very_long_user_name",
                "fe80::1234:5678:9abc:def0",
                Protocol::Tcp6,
                "/Users/dev/Library/Application Support/Code/User/workspaceStorage/0123456789abcdef0123456789abcdef/language-server",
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
    fn compact_view_matches_fixture() {
        let output = render_ports(&sample_ports(), 60, HOME, &Theme::new(true));
        assert_eq!(
            plain(&output),
            include_str!("../tests/fixtures/ports-60.txt")
        );
    }

    #[test]
    fn medium_table_matches_fixture() {
        let output = render_ports(&sample_ports(), 96, HOME, &Theme::new(true));
        assert_eq!(
            plain(&output),
            include_str!("../tests/fixtures/ports-96.txt")
        );
    }

    #[test]
    fn full_table_matches_fixture() {
        let output = render_ports(&sample_ports(), 120, HOME, &Theme::new(true));
        assert_eq!(
            plain(&output),
            include_str!("../tests/fixtures/ports-120.txt")
        );
    }

    #[test]
    fn empty_list_matches_v1() {
        let output = render_ports(&[], 96, HOME, &Theme::new(true));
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
        let output = render_ports(&sample_ports(), 96, HOME, &Theme::new(true));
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
        ports[2].cwd = "/tmp/\u{1b}]0;folder\u{7}".to_owned();

        for columns in [60, 96, 120] {
            let output = render_ports(&ports, columns, HOME, &Theme::new(true));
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
            assert!(
                plain(&output).contains("/tmp/?]0;folder?"),
                "{columns} columns"
            );
        }
    }

    #[test]
    fn json_keeps_the_v1_format_and_key_order_then_adds_command_cwd_and_container() {
        let ports = &sample_ports()[1..2];
        assert_eq!(
            render_json(ports),
            "[\n  {\n    \"protocol\": \"TCP\",\n    \"localAddress\": \"127.0.0.1\",\n    \"port\": 3000,\n    \"pid\": 12345,\n    \"process\": \"node\",\n    \"user\": \"dev\",\n    \"state\": \"LISTEN\",\n    \"command\": \"node --serve\",\n    \"cwd\": \"/Users/dev/Developer/app\",\n    \"container\": null\n  }\n]\n"
        );
        assert_eq!(render_json(&[]), "[]\n");
    }

    #[test]
    fn folders_under_home_start_with_a_tilde() {
        assert_eq!(shorten_home("/Users/dev", HOME), "~");
        assert_eq!(shorten_home("/Users/dev/app", HOME), "~/app");
        assert_eq!(shorten_home("/Users/dev/app", Some("/Users/dev/")), "~/app");
        assert_eq!(shorten_home("/Users/devops/app", HOME), "/Users/devops/app");
        assert_eq!(shorten_home("/srv/app", HOME), "/srv/app");
        assert_eq!(shorten_home("/srv/app", None), "/srv/app");
        assert_eq!(shorten_home("/srv/app", Some("/")), "/srv/app");
        assert_eq!(shorten_home("/srv/app", Some("")), "/srv/app");
        assert_eq!(shorten_home("-", HOME), "-");
    }

    #[test]
    fn truncate_start_keeps_the_end() {
        assert_eq!(truncate_start("~/app", 10), "~/app");
        assert_eq!(truncate_start("~/Developer/app", 10), "…loper/app");
        assert_eq!(truncate_start("abcdef", 6), "abcdef");
        assert_eq!(truncate_start("abcdefg", 6), "…cdefg");
        assert_eq!(truncate_start("~/app", usize::MAX), "~/app");
    }

    #[test]
    fn sentences_name_the_folder_only_when_known() {
        assert_eq!(in_folder(UNKNOWN, 40), "");
        assert_eq!(in_folder("/srv/app", 40), " in /srv/app");
        assert_eq!(in_folder("/srv/a/very/long/path", 10), " in …long/path");
        assert_eq!(in_folder("/srv/\u{1b}[2J", 40), " in /srv/?[2J");
    }

    fn docker_ports() -> Vec<PortEntry> {
        let mut ports = sample_ports();
        let docker = |port, container: Option<&str>| PortEntry {
            protocol: Protocol::Tcp,
            local_address: "127.0.0.1".to_owned(),
            port,
            pid: 11684,
            process: "com.docke".to_owned(),
            user: "dev".to_owned(),
            state: State::Listen,
            command: "/Applications/Docker.app/Contents/MacOS/com.docker.backend".to_owned(),
            cwd: "/".to_owned(),
            container: container.map(|name| Container {
                id: "4f2a9c1b7e3d".to_owned(),
                name: name.to_owned(),
            }),
        };
        ports.push(docker(5432, Some("web-postgres-1")));
        ports.push(docker(6379, None));
        ports
    }

    #[test]
    fn docker_rows_show_the_container_and_the_docker_label() {
        for columns in [60, 96, 120] {
            let output = plain(&render_ports(
                &docker_ports(),
                columns,
                HOME,
                &Theme::new(true),
            ));
            let row = |port: &str| {
                output
                    .lines()
                    .find(|line| line.contains(port))
                    .unwrap_or_else(|| panic!("{columns} columns: no row for {port}"))
                    .to_owned()
            };

            let with_container = row(":5432");
            assert!(with_container.contains("web-postg"), "{with_container}");
            assert!(!with_container.contains("com.docke"), "{with_container}");
            assert!(with_container.contains("docker"), "{with_container}");

            // No container found: the process name is shown, still labelled docker.
            let without = row(":6379");
            assert!(without.contains("com.docke"), "{without}");
            assert!(
                without.trim_end_matches(['│', ' ']).ends_with("docker"),
                "{without}"
            );

            assert!(output.contains("app/check/docker"), "{columns} columns");
        }
    }

    #[test]
    fn the_footer_names_vm_as_protected_only_when_a_vm_port_is_shown() {
        let mut ports = sample_ports();
        for columns in [60, 96, 120] {
            let output = plain(&render_ports(&ports, columns, HOME, &Theme::new(true)));
            assert!(output.contains("system/priv "), "{columns} columns");
            assert!(!output.contains("/vm"), "{columns} columns");
        }

        ports.push(PortEntry {
            port: 2222,
            process: "qemu-syst".to_owned(),
            ..ports[0].clone()
        });
        for columns in [60, 96, 120] {
            let output = plain(&render_ports(&ports, columns, HOME, &Theme::new(true)));
            assert!(output.contains("system/priv/vm"), "{columns} columns");
            let row = output
                .lines()
                .find(|line| line.contains(":2222"))
                .unwrap_or_else(|| panic!("{columns} columns: no VM row"));
            assert!(row.trim_end_matches(['│', ' ']).ends_with("vm"), "{row}");
        }
    }

    #[test]
    fn container_names_are_made_printable() {
        let mut ports = docker_ports();
        ports[4].container.as_mut().expect("has a container").name = "w\u{1b}]0;x\u{7}".to_owned();

        for columns in [60, 96, 120] {
            let output = render_ports(&ports, columns, HOME, &Theme::new(true));
            assert!(!output.contains('\u{7}'), "{columns} columns");
            assert!(plain(&output).contains("w?]0;x?"), "{columns} columns");
        }
    }

    #[test]
    fn json_shows_the_container_name() {
        let ports = &docker_ports()[4..];
        let json: serde_json::Value =
            serde_json::from_str(&render_json(ports)).expect("valid JSON");

        assert_eq!(json[0]["process"], "com.docke");
        assert_eq!(json[0]["container"], "web-postgres-1");
        assert_eq!(json[1]["container"], serde_json::Value::Null);
    }
}
