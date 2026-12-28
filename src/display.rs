//! Terminal output: colours, banner, port table, compact view, JSON and the spinner.
//!
//! Rendering functions return strings with colour codes. They are written through
//! `anstream`, which removes the codes when stdout is not a terminal or `NO_COLOR` is set.

use std::collections::HashMap;
use std::fmt::Display;
use std::time::Duration;

use anstyle::{Ansi256Color, Color, RgbColor, Style};
use indicatif::{ProgressBar, ProgressStyle};

use crate::ports::{CpuPercent, PortEntry, UNKNOWN};
use crate::safety::{self, Label};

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

/// Width used when stdout is not a terminal: enough for every column.
const DEFAULT_COLUMNS: usize = 120;
/// Below this width the compact view replaces the table.
const COMPACT_BELOW: usize = 70;
/// From this width the table has an ADDRESS column.
const ADDRESS_FROM: usize = 120;
/// From this width process names get more room.
const LONG_NAMES_FROM: usize = 130;

/// Spaces before a table row and between its columns.
const TABLE_INDENT: usize = 4;
const TABLE_GAP: usize = 2;
/// The fewest characters worth giving the FOLDER column. With less room, folders go on
/// their own line under each row.
const MIN_FOLDER_WIDTH: usize = 20;
/// Leaves room for a three-digit row number and the longest USER column at 70 columns.
const MIN_PROCESS_WIDTH: usize = 9;

/// From these values CPU and RAM are shown in the warning colour.
const BUSY_CPU_PERCENT: f64 = 50.0;
/// 999.5 MB, where [`format_memory`] starts to say `1.0 GB`.
const LARGE_MEMORY_BYTES: u64 = 1_048_051_712;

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
    pub value: Style,
    pub header: Style,
    pub container: Style,
    pub database: Style,
    pub banner_name: Style,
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
            value: Style::new(),
            header: rgb(0xA78BFA).bold(),
            container: rgb(0x67E8F9),
            database: rgb(0xC084FC),
            banner_name: rgb(0xC084FC).bold(),
        }
    }

    /// The colour of a TYPE label. Only `check`, an unknown process, has the warning colour.
    pub fn label(&self, label: Label) -> Style {
        match label {
            Label::Dev => self.accent,
            Label::Docker => self.container,
            Label::Db => self.database,
            Label::Check => self.warn,
            Label::App => self.muted,
            Label::System | Label::Priv => self.danger,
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

/// The width of stdout, or 120 when stdout is not a terminal.
pub fn stdout_columns() -> usize {
    terminal_size::terminal_size_of(std::io::stdout())
        .map(|(width, _)| usize::from(width.0))
        .filter(|&width| width > 0)
        .unwrap_or(DEFAULT_COLUMNS)
}

/// The groups of the port list, in the order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Section {
    /// Dev servers, databases, containers and anything unknown.
    Servers,
    Apps,
    /// What killport protects: system services and ports below 1024.
    System,
}

impl Section {
    fn of(entry: &PortEntry) -> Self {
        match safety::classify(entry.port, &entry.process) {
            Label::Dev | Label::Docker | Label::Db | Label::Check => Self::Servers,
            Label::App => Self::Apps,
            Label::System | Label::Priv => Self::System,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Servers => "YOUR SERVERS",
            Self::Apps => "APPS",
            Self::System => "SYSTEM · protected",
        }
    }
}

/// Puts `ports` in the order [`render_ports`] shows them: section by section, keeping
/// their order within each. The menu's row numbers are positions in the same list, so
/// sort it once, before both.
pub fn sort_by_section(ports: &mut [PortEntry]) {
    ports.sort_by_key(Section::of);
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
/// `ports` must be in [`sort_by_section`] order; each row is numbered by its position.
/// Folders under `home` are shown with `~`. When every process belongs to `me`, the user
/// running killport, the USER column is left out.
pub fn render_ports(
    ports: &[PortEntry],
    columns: usize,
    home: Option<&str>,
    me: Option<&str>,
    theme: &Theme,
) -> String {
    if ports.is_empty() {
        return format!(
            "  {} {} Your machine is quiet.\n\n",
            paint(theme.accent, "✓"),
            paint(theme.bold, "No listening ports found."),
        );
    }
    let show_user = !me.is_some_and(|me| ports.iter().all(|entry| entry.user == me));
    // The compact view has no room for the total; its headings count each section.
    let (mut text, total) = if columns < COMPACT_BELOW {
        (render_compact(ports, home, show_user, theme), String::new())
    } else {
        let total = paint(theme.muted, port_count(ports.len()));
        (
            render_table(ports, columns, home, show_user, theme),
            format!(" · {total}"),
        )
    };
    text.push_str(&format!(
        "\n\n  {} {} protected · {} unknown, look first{total}\n\n",
        paint(theme.muted, "ℹ"),
        paint(theme.danger, "system/priv"),
        paint(theme.warn, "check"),
    ));
    text
}

/// `--json` output: the entries with 2-space indentation and a final newline.
pub fn render_json(ports: &[PortEntry]) -> String {
    let mut json = serde_json::to_string_pretty(ports)
        .expect("port entries hold only strings and numbers, which always serialize");
    json.push('\n');
    json
}

/// A table column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Number,
    Port,
    Pid,
    Process,
    User,
    Folder,
    Address,
    Cpu,
    Ram,
    Type,
}

impl Column {
    fn header(self) -> &'static str {
        match self {
            Self::Number => "#",
            Self::Port => "PORT",
            Self::Pid => "PID",
            Self::Process => "PROCESS",
            Self::User => "USER",
            Self::Folder => "FOLDER",
            Self::Address => "ADDRESS",
            Self::Cpu => "CPU",
            Self::Ram => "RAM",
            Self::Type => "TYPE",
        }
    }

    /// The most characters the column takes in a terminal `columns` wide.
    fn max_width(self, columns: usize) -> usize {
        match self {
            Self::Process if columns < LONG_NAMES_FROM => 20,
            Self::Process => 26,
            Self::User => 12,
            // Any IPv4 address.
            Self::Address => 15,
            _ => usize::MAX,
        }
    }

    /// The text and style for the port at `index` in the list.
    fn cell(
        self,
        index: usize,
        entry: &PortEntry,
        home: Option<&str>,
        theme: &Theme,
    ) -> (String, Style) {
        match self {
            Self::Number => ((index + 1).to_string(), theme.muted),
            Self::Port => (format!(":{}", entry.port), theme.port),
            Self::Pid => (entry.pid.to_string(), theme.muted),
            Self::Process => (printable(shown_name(entry)), theme.process),
            Self::User => (printable(&entry.user), theme.user),
            Self::Folder => (shown_folder(entry, home).unwrap_or_default(), theme.folder),
            Self::Address => (printable(&entry.local_address), theme.muted),
            Self::Cpu => (cpu_text(entry), cpu_style(entry, theme)),
            Self::Ram => (memory_text(entry), memory_style(entry, theme)),
            Self::Type => {
                let label = safety::classify(entry.port, &entry.process);
                (label.as_str().to_owned(), theme.label(label))
            }
        }
    }

    /// `text` cut to fit `width` and padded to it. Numbers line up on the right.
    fn fit(self, text: &str, width: usize, style: Style) -> String {
        let text = match self {
            Self::Folder => truncate_start(text, width),
            _ => truncate(text, width),
        };
        let padding = " ".repeat(width.saturating_sub(text.chars().count()));
        match self {
            Self::Number | Self::Cpu | Self::Ram => format!("{padding}{}", paint(style, text)),
            // The last column needs no padding.
            Self::Type => paint(style, text),
            _ => format!("{}{padding}", paint(style, text)),
        }
    }
}

/// The columns to show and their widths, for a terminal `columns` wide. Each is as wide
/// as its longest text, up to a limit, and FOLDER gets the room that is left. FOLDER is
/// missing when no row has a folder, or when they need their own lines.
fn table_columns(
    ports: &[PortEntry],
    columns: usize,
    home: Option<&str>,
    show_user: bool,
    theme: &Theme,
) -> Vec<(Column, usize)> {
    let longest = |column: Column| {
        ports
            .iter()
            .enumerate()
            .map(|(index, entry)| column.cell(index, entry, home, theme).0.chars().count())
            .max()
            .unwrap_or(0)
    };
    let mut table: Vec<(Column, usize)> = [
        Column::Number,
        Column::Port,
        Column::Pid,
        Column::Process,
        Column::User,
        Column::Address,
        Column::Cpu,
        Column::Ram,
        Column::Type,
    ]
    .into_iter()
    .filter(|&column| match column {
        Column::User => show_user,
        Column::Address => columns >= ADDRESS_FROM,
        _ => true,
    })
    .map(|column| {
        let width = longest(column)
            .max(column.header().len())
            .min(column.max_width(columns));
        (column, width)
    })
    .collect();

    let used = TABLE_INDENT
        + table.iter().map(|(_, width)| width).sum::<usize>()
        + TABLE_GAP * (table.len() - 1);
    let folder = longest(Column::Folder).max(Column::Folder.header().len());
    let room = columns.saturating_sub(used + TABLE_GAP);
    if longest(Column::Folder) > 0 && room >= folder.min(MIN_FOLDER_WIDTH) {
        let before = table
            .iter()
            .position(|(column, _)| matches!(column, Column::Address | Column::Cpu))
            .expect("the table always has a CPU column");
        table.insert(before, (Column::Folder, folder.min(room)));
    } else if let Some((_, width)) = table
        .iter_mut()
        .find(|(column, _)| *column == Column::Process)
    {
        *width = width
            .saturating_sub(used.saturating_sub(columns))
            .max(MIN_PROCESS_WIDTH.min(*width));
    }
    table
}

/// The table: a line of column names, then each section's heading and one line per port.
/// Where the terminal has no room for a FOLDER column, folders go under their rows.
fn render_table(
    ports: &[PortEntry],
    columns: usize,
    home: Option<&str>,
    show_user: bool,
    theme: &Theme,
) -> String {
    let table = table_columns(ports, columns, home, show_user, theme);
    let folder_column = table.iter().any(|(column, _)| *column == Column::Folder);
    let line = |cells: Vec<String>| {
        format!(
            "{}{}",
            " ".repeat(TABLE_INDENT),
            cells.join(&" ".repeat(TABLE_GAP))
        )
    };
    // Folder lines start under PORT.
    let folder_indent = TABLE_INDENT + table[0].1 + TABLE_GAP;

    let header = line(
        table
            .iter()
            .map(|(column, width)| column.fit(column.header(), *width, theme.muted))
            .collect(),
    );
    let sections = render_sections(ports, "  ", theme, |index, entry| {
        let row = line(
            table
                .iter()
                .map(|(column, width)| {
                    let (text, style) = column.cell(index, entry, home, theme);
                    column.fit(&text, *width, style)
                })
                .collect(),
        );
        match shown_folder(entry, home) {
            Some(shown) if !folder_column => format!(
                "{row}\n{}{}",
                " ".repeat(folder_indent),
                paint(
                    theme.folder,
                    truncate_start(&shown, columns.saturating_sub(folder_indent))
                )
            ),
            _ => row,
        }
    });
    format!("{header}\n{sections}")
}

/// Each section's heading, after `indent`, and its ports as drawn by `row`, which gets
/// each port and its position in the whole list. A blank line separates sections.
fn render_sections(
    ports: &[PortEntry],
    indent: &str,
    theme: &Theme,
    row: impl Fn(usize, &PortEntry) -> String,
) -> String {
    let mut index = 0;
    let mut sections = Vec::new();
    for group in ports.chunk_by(|a, b| Section::of(a) == Section::of(b)) {
        let mut lines = vec![format!(
            "{indent}{}  {}",
            paint(theme.header, Section::of(&group[0]).title()),
            paint(theme.muted, section_summary(group)),
        )];
        for entry in group {
            lines.push(row(index, entry));
            index += 1;
        }
        sections.push(lines.join("\n"));
    }
    sections.join("\n\n")
}

/// A section's port count and memory, such as `4 ports · 1.5 GB RAM + containers`. A
/// process on several ports counts once. Containers' memory can't be read, so it is named
/// rather than counted, and `at least` stands for any other process that can't be read.
fn section_summary(group: &[PortEntry]) -> String {
    let count = port_count(group.len());
    let memory: HashMap<u32, Option<u64>> = group
        .iter()
        .filter(|entry| entry.container.is_none())
        .map(|entry| (entry.pid, entry.memory_bytes))
        .collect();
    if memory.values().all(Option::is_none) {
        return count;
    }
    let at_least = if memory.values().any(Option::is_none) {
        "at least "
    } else {
        ""
    };
    let containers = if group.iter().any(|entry| entry.container.is_some()) {
        " + containers"
    } else {
        ""
    };
    let total = format_memory(memory.values().flatten().sum());
    format!("{count} · {at_least}{total} RAM{containers}")
}

/// The folder to show for a row, or `None` when it would say nothing: `/`, where
/// system services and app helpers run, or a container row, whose process is Docker's
/// forwarder running in Docker's own data folder. A folder that couldn't be read shows
/// as `-`, so a missing folder still tells you `sudo` may show it.
fn shown_folder(entry: &PortEntry, home: Option<&str>) -> Option<String> {
    (entry.cwd != "/" && entry.container.is_none()).then(|| folder(&entry.cwd, home))
}

/// The sections with one line per port, then an indented line with its folder when there
/// is one worth showing. Without the USER column, PROCESS takes its width.
fn render_compact(
    ports: &[PortEntry],
    home: Option<&str>,
    show_user: bool,
    theme: &Theme,
) -> String {
    // The USER column and the two spaces after it.
    let process_width = if show_user {
        COMPACT_PROCESS_WIDTH
    } else {
        COMPACT_PROCESS_WIDTH + COMPACT_USER_WIDTH + 2
    };
    render_sections(ports, "", theme, |index, entry| {
        let label = safety::classify(entry.port, &entry.process);
        let mut line = vec![
            paint(theme.muted, format!("{:>2}", index + 1)),
            paint(theme.port, format!("{:<7}", format!(":{}", entry.port))),
            paint(theme.muted, format!("{:<7}", entry.pid)),
            paint(
                theme.process,
                format!(
                    "{:<process_width$}",
                    truncate(&printable(shown_name(entry)), process_width)
                ),
            ),
        ];
        if show_user {
            line.push(paint(
                theme.user,
                format!(
                    "{:<COMPACT_USER_WIDTH$}",
                    truncate(&printable(&entry.user), COMPACT_USER_WIDTH)
                ),
            ));
        }
        line.push(paint(theme.label(label), label.as_str()));
        let line = line.join("  ");
        match shown_folder(entry, home) {
            Some(shown) => format!(
                "{line}\n{}{}",
                " ".repeat(COMPACT_FOLDER_INDENT),
                paint(theme.folder, truncate_start(&shown, COMPACT_FOLDER_WIDTH))
            ),
            None => line,
        }
    })
}

/// The name in the PROCESS column: the container for a Docker port whose container is
/// known (the TYPE column then says `docker`), otherwise the process.
fn shown_name(entry: &PortEntry) -> &str {
    entry
        .container
        .as_ref()
        .map_or(&entry.process, |container| &container.name)
}

/// The CPU column, at most 5 characters: `11.7%`, or `312%` from 100 up. `-` when unknown,
/// and for a container row, whose process is Docker's forwarder rather than the container.
fn cpu_text(entry: &PortEntry) -> String {
    match entry.cpu_percent.map(CpuPercent::as_f64) {
        Some(percent) if entry.container.is_none() => {
            if percent < 100.0 {
                format!("{percent:.1}%")
            } else {
                format!("{percent:.0}%")
            }
        }
        _ => UNKNOWN.to_owned(),
    }
}

/// Highlights a busy process and fades one that is idle or unknown.
fn cpu_style(entry: &PortEntry, theme: &Theme) -> Style {
    match entry.cpu_percent.map(CpuPercent::as_f64) {
        Some(percent) if entry.container.is_none() && percent > 0.0 => {
            if percent >= BUSY_CPU_PERCENT {
                theme.warn
            } else {
                theme.value
            }
        }
        _ => theme.muted,
    }
}

/// The RAM column: [`format_memory`], or `-` in the same cases as [`cpu_text`].
fn memory_text(entry: &PortEntry) -> String {
    entry
        .memory_bytes
        .filter(|_| entry.container.is_none())
        .map_or_else(|| UNKNOWN.to_owned(), format_memory)
}

/// Highlights a process using a lot of memory and fades an unknown value.
fn memory_style(entry: &PortEntry, theme: &Theme) -> Style {
    match entry.memory_bytes {
        Some(bytes) if entry.container.is_none() => {
            if bytes >= LARGE_MEMORY_BYTES {
                theme.warn
            } else {
                theme.value
            }
        }
        _ => theme.muted,
    }
}

/// `207 MB`, `1.4 GB` or `12 GB`: at most 6 characters, in units of 1024 like Activity
/// Monitor.
fn format_memory(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    // Exact up to 2^53 bytes, far more memory than any Mac has.
    let mb = bytes as f64 / MB;
    let gb = mb / 1024.0;
    if mb < 1.0 {
        "<1 MB".to_owned()
    } else if mb < 999.5 {
        format!("{mb:.0} MB")
    } else if gb < 9.95 {
        format!("{gb:.1} GB")
    } else {
        format!("{gb:.0} GB")
    }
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
pub fn truncate(text: &str, max: usize) -> String {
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

fn port_count(count: usize) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} port{plural}")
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

    /// The fixtures cover each section, and a folder that is a system service's `/`, a
    /// project under the home folder, one that can't be read, and one too long for any
    /// layout. The CPU and RAM values cover another user's process, whose memory can't be
    /// read, and the widest.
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
                cpu_percent: None,
                memory_bytes: None,
            };
        let mut ports = vec![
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
        ];
        for (entry, (cpu, memory)) in ports.iter_mut().zip([
            ("0.0", None),
            ("11.7", Some(207 << 20)),
            ("0.2", Some(1 << 19)),
            ("1312.4", Some(1434 << 20)),
        ]) {
            entry.cpu_percent = CpuPercent::parse(cpu);
            entry.memory_bytes = memory;
        }
        ports
    }

    /// The list as `run` shows it: sorted into sections, then rendered.
    fn render(ports: &[PortEntry], columns: usize, me: Option<&str>) -> String {
        let mut ports = ports.to_vec();
        sort_by_section(&mut ports);
        render_ports(&ports, columns, HOME, me, &Theme::new(true))
    }

    fn plain(text: &str) -> String {
        anstream::adapter::strip_str(text).to_string()
    }

    #[test]
    fn sections_put_servers_first_and_keep_port_order_within_each() {
        let mut ports = docker_ports();
        ports[3].process = "nginx".to_owned();
        ports[1].process = "claude".to_owned();
        sort_by_section(&mut ports);
        let order: Vec<(Section, u16)> = ports
            .iter()
            .map(|entry| (Section::of(entry), entry.port))
            .collect();
        assert_eq!(
            order,
            [
                // An unknown process is listed with the servers, not hidden below.
                (Section::Servers, 54764),
                (Section::Servers, 5432),
                (Section::Servers, 6379),
                (Section::Apps, 3000),
                (Section::System, 80),
                (Section::System, 5000),
            ]
        );
    }

    #[test]
    fn row_numbers_are_positions_in_the_sorted_list() {
        let mut ports = docker_ports();
        sort_by_section(&mut ports);
        for columns in [60, 80, 96, 120] {
            let output = plain(&render(&ports, columns, None));
            let rows: Vec<Vec<&str>> = output
                .lines()
                .map(|line| line.split_whitespace().take(2).collect())
                .filter(|cells: &Vec<&str>| cells.get(1).is_some_and(|cell| cell.starts_with(':')))
                .collect();
            let expected: Vec<Vec<String>> = ports
                .iter()
                .enumerate()
                .map(|(index, entry)| vec![(index + 1).to_string(), format!(":{}", entry.port)])
                .collect();
            assert_eq!(rows, expected, "{columns}: {output}");
        }
    }

    #[test]
    fn section_headings_count_ports_and_memory() {
        let ports = docker_ports();
        // Docker's own row counts; the container's row is named instead.
        assert_eq!(
            section_summary(&ports[4..]),
            "2 ports · 156 MB RAM + containers"
        );
        assert_eq!(section_summary(&ports[4..5]), "1 port");
        // A process on two ports counts once.
        let node = ports[1].clone();
        assert_eq!(
            section_summary(&[node.clone(), node.clone()]),
            "2 ports · 207 MB RAM"
        );
        // The memory of port 80's process can't be read.
        assert_eq!(section_summary(&ports[..1]), "1 port");
        assert_eq!(
            section_summary(&[ports[0].clone(), node]),
            "2 ports · at least 207 MB RAM"
        );
    }

    #[test]
    fn tables_fit_the_terminal_at_every_width() {
        let mut ports = docker_ports();
        // The longest PID, and enough rows for a three-digit row number.
        ports[1].pid = 99999;
        let mut many = ports.clone();
        many.resize(100, ports[3].clone());
        for ports in [&ports, &many] {
            for me in [None, Some("dev")] {
                for columns in (60..=90).chain([119, 120, 129, 130, 200]) {
                    let output = plain(&render(ports, columns, me));
                    for line in output.lines() {
                        assert!(display_width(line) <= columns, "{columns}: {line}");
                    }
                }
            }
        }
    }

    #[test]
    fn narrow_tables_put_folders_under_the_rows() {
        let output = plain(&render(&sample_ports(), 80, None));
        assert!(!output.contains("FOLDER"), "{output}");
        assert!(
            output.lines().any(|line| line.trim() == "~/Developer/app"),
            "{output}"
        );
    }

    #[test]
    fn the_address_column_needs_120_columns() {
        assert!(!plain(&render(&sample_ports(), 119, None)).contains("ADDRESS"));
        assert!(plain(&render(&sample_ports(), 120, None)).contains("ADDRESS"));
    }

    #[test]
    fn only_heavy_use_and_unknown_processes_are_highlighted() {
        let theme = Theme::new(true);
        let mut entry = sample_ports().remove(1);
        for (cpu, expected) in [
            ("0.0", theme.muted),
            ("0.1", theme.value),
            ("49.9", theme.value),
            ("50.0", theme.warn),
        ] {
            entry.cpu_percent = CpuPercent::parse(cpu);
            assert_eq!(cpu_style(&entry, &theme), expected, "{cpu}");
        }
        for (bytes, expected) in [
            (None, theme.muted),
            (Some(LARGE_MEMORY_BYTES - 1), theme.value),
            (Some(LARGE_MEMORY_BYTES), theme.warn),
        ] {
            entry.memory_bytes = bytes;
            assert_eq!(memory_style(&entry, &theme), expected, "{bytes:?}");
            // Yellow exactly when the text says GB.
            assert_eq!(expected == theme.warn, memory_text(&entry).ends_with("GB"));
        }
        // A container row shows `-`, whatever Docker itself uses.
        let container = &docker_ports()[4];
        assert_eq!(cpu_style(container, &theme), theme.muted);
        assert_eq!(memory_style(container, &theme), theme.muted);

        for label in [
            Label::Dev,
            Label::Docker,
            Label::Db,
            Label::App,
            Label::System,
        ] {
            assert_ne!(theme.label(label), theme.warn, "{label:?}");
        }
        assert_eq!(theme.label(Label::Check), theme.warn);
    }

    #[test]
    fn compact_view_matches_fixture() {
        let output = render(&sample_ports(), 60, None);
        assert_eq!(
            plain(&output),
            include_str!("../tests/fixtures/ports-60.txt")
        );
    }

    #[test]
    fn medium_table_matches_fixture() {
        let output = render(&sample_ports(), 96, None);
        assert_eq!(
            plain(&output),
            include_str!("../tests/fixtures/ports-96.txt")
        );
    }

    #[test]
    fn full_table_matches_fixture() {
        let output = render(&sample_ports(), 120, None);
        assert_eq!(
            plain(&output),
            include_str!("../tests/fixtures/ports-120.txt")
        );
    }

    #[test]
    fn databases_are_labelled_db() {
        let mut ports = sample_ports();
        ports[1].process = "postgres".to_owned();
        for columns in [60, 96, 120] {
            let output = plain(&render(&ports, columns, None));
            let row = output
                .lines()
                .find(|line| line.contains("postgres"))
                .unwrap_or_else(|| panic!("{columns}: no postgres row"));
            assert!(row.ends_with("  db"), "{row}");
        }
    }

    #[test]
    fn the_user_column_is_left_out_when_every_process_is_mine() {
        let mut ports = sample_ports();
        for entry in &mut ports {
            entry.user = "dev".to_owned();
        }
        ports[0].process = "Code Helper (Plugin)".to_owned();

        for columns in [60, 96, 120] {
            let with_user = plain(&render(&ports, columns, None));
            let mine = plain(&render(&ports, columns, Some("dev")));
            assert!(with_user.contains("USER") || columns == 60, "{columns}");
            assert!(!mine.contains("USER"), "{columns}: {mine}");
        }
        let mine = plain(&render(&ports, 120, Some("dev")));
        assert!(mine.contains("Code Helper (Plugin)"), "{mine}");

        // One process of another user brings the column back.
        ports[1].user = "root".to_owned();
        let mixed = plain(&render(&ports, 120, Some("dev")));
        assert!(mixed.contains("USER") && mixed.contains("root"), "{mixed}");
    }

    #[test]
    fn lists_without_a_useful_folder_have_no_folder_column() {
        let mut ports = sample_ports();
        for entry in &mut ports {
            entry.cwd = "/".to_owned();
        }
        for columns in [80, 120] {
            let output = plain(&render(&ports, columns, None));
            assert!(!output.contains("FOLDER"), "{output}");
            assert!(!output.lines().any(|line| line.trim() == "/"), "{output}");
        }
    }

    #[test]
    fn container_rows_leave_out_dockers_own_folder() {
        let mut ports = docker_ports();
        for entry in &mut ports {
            entry.cwd = "/Users/dev/Library/Containers/com.docker.docker/Data".to_owned();
        }
        for columns in [60, 200] {
            let output = plain(&render(&ports, columns, None));
            let shown = output.matches("com.docker.docker/Data").count();
            let without_container = ports.iter().filter(|p| p.container.is_none()).count();
            assert_eq!(shown, without_container, "{columns}: {output}");
        }
    }

    #[test]
    fn empty_list_matches_v1() {
        let output = render(&[], 96, None);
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
        let output = render(&sample_ports(), 96, None);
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
            let output = render(&ports, columns, None);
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
    fn json_keeps_the_v1_format_and_key_order_then_adds_the_newer_keys() {
        let ports = &sample_ports()[1..2];
        assert_eq!(
            render_json(ports),
            "[\n  {\n    \"protocol\": \"TCP\",\n    \"localAddress\": \"127.0.0.1\",\n    \"port\": 3000,\n    \"pid\": 12345,\n    \"process\": \"node\",\n    \"user\": \"dev\",\n    \"state\": \"LISTEN\",\n    \"command\": \"node --serve\",\n    \"cwd\": \"/Users/dev/Developer/app\",\n    \"container\": null,\n    \"cpuPercent\": 11.7,\n    \"memoryBytes\": 217055232\n  }\n]\n"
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
            cpu_percent: CpuPercent::parse("87.6"),
            memory_bytes: Some(156 << 20),
        };
        ports.push(docker(5432, Some("web-postgres-1")));
        ports.push(docker(6379, None));
        ports
    }

    #[test]
    fn docker_rows_show_the_container_and_the_docker_label() {
        for columns in [60, 96, 120] {
            let output = plain(&render(&docker_ports(), columns, None));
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
            assert!(without.ends_with("docker"), "{without}");
        }
    }

    #[test]
    fn local_network_addresses_are_shown_whole() {
        let mut ports = sample_ports();
        ports[1].local_address = "192.168.220.16".to_owned();
        for columns in [120, 200] {
            let output = plain(&render(&ports, columns, None));
            assert!(output.contains(" 192.168.220.16 "), "{columns}: {output}");
        }
    }

    #[test]
    fn cpu_and_ram_fit_their_columns() {
        let mut entry = sample_ports().remove(1);
        for (cpu, expected) in [
            ("0.0", "0.0%"),
            ("99.9", "99.9%"),
            ("100.0", "100%"),
            ("2399.6", "2400%"),
        ] {
            entry.cpu_percent = CpuPercent::parse(cpu);
            assert_eq!(cpu_text(&entry), expected);
        }
        const MB: u64 = 1 << 20;
        for (bytes, expected) in [
            (0, "<1 MB"),
            (MB, "1 MB"),
            (207 * MB, "207 MB"),
            (999 * MB, "999 MB"),
            (1000 * MB, "1.0 GB"),
            (1434 * MB, "1.4 GB"),
            (10_188 * MB, "9.9 GB"),
            (10_189 * MB, "10 GB"),
            (512 * 1024 * MB, "512 GB"),
        ] {
            entry.memory_bytes = Some(bytes);
            assert_eq!(memory_text(&entry), expected, "{bytes}");
            assert!(expected.len() <= 6);
        }
        entry.cpu_percent = None;
        entry.memory_bytes = None;
        assert_eq!(
            (cpu_text(&entry), memory_text(&entry)),
            ("-".into(), "-".into())
        );
    }

    #[test]
    fn container_rows_hide_dockers_own_cpu_and_ram() {
        let ports = docker_ports();
        let cells = |entry| (cpu_text(entry), memory_text(entry));
        assert_eq!(cells(&ports[4]), ("-".to_owned(), "-".to_owned()));
        // Without a known container the row is Docker's own process, so its figures fit.
        assert_eq!(cells(&ports[5]), ("87.6%".to_owned(), "156 MB".to_owned()));
    }

    #[test]
    fn container_names_are_made_printable() {
        let mut ports = docker_ports();
        ports[4].container.as_mut().expect("has a container").name = "w\u{1b}]0;x\u{7}".to_owned();

        for columns in [60, 96, 120] {
            let output = render(&ports, columns, None);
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
