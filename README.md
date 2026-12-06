<p align="center">
  <br/>
  <code>⚓ killport</code>
  <br/>
  <strong>See every port in use. Kill what you don't need. One command.</strong>
  <br/><br/>
  <a href="#install"><img src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux-8B5CF6?style=flat-square" alt="Platform"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/rust-1.100%2B-34D399?style=flat-square" alt="Rust"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-60A5FA?style=flat-square" alt="License"></a>
  <br/><br/>
</p>

---

Every developer hits this: _"What's on port 3000?"_ → search → `lsof -iTCP -sTCP:LISTEN -P -n | grep 3000` → copy the PID → `kill -9` → hope.

**killport** replaces all of that with one command. It scans your machine, shows every listening port in a colour-coded table, and lets you kill a process from a menu or from a script.

```
  ╔════════════════════════════════════════╗
  ║  ⚓ killport  — port manager for devs  ║
  ╚════════════════════════════════════════╝

┌──────┬──────────┬──────────┬──────────────────────┬──────────────┬────────────────────┬────────┬──────────┐
│ #    │ PORT     │ PID      │ PROCESS              │ USER         │ ADDRESS            │ PROTO  │ TYPE     │
├──────┼──────────┼──────────┼──────────────────────┼──────────────┼────────────────────┼────────┼──────────┤
│ 1    │ :3000    │ 42019    │ node                 │ dev          │ 127.0.0.1          │ TCP    │ dev      │
├──────┼──────────┼──────────┼──────────────────────┼──────────────┼────────────────────┼────────┼──────────┤
│ 2    │ :5000    │ 604      │ ControlCe            │ dev          │ 0.0.0.0            │ TCP    │ system   │
├──────┼──────────┼──────────┼──────────────────────┼──────────────┼────────────────────┼────────┼──────────┤
│ 3    │ :5432    │ 789      │ postgres             │ postgres     │ 0.0.0.0            │ TCP    │ check    │
├──────┼──────────┼──────────┼──────────────────────┼──────────────┼────────────────────┼────────┼──────────┤
│ 4    │ :8080    │ 12911    │ java                 │ dev          │ 0.0.0.0            │ TCP    │ dev      │
└──────┴──────────┴──────────┴──────────────────────┴──────────────┴────────────────────┴────────┴──────────┘

  ℹ system/priv are protected · app/check means review before killing · 4 ports listening

? Choose an action
  Kill a port
  Rescan
> Exit
```

## Features

- **Every listening TCP port in one table:** port, PID, process, user, address, protocol and a safety label. Narrow terminals get a compact view.
- **Safety labels:** each process is marked `dev`, `app`, `check`, `system` or `priv`, so a dev server is easy to tell apart from a system service.
- **Interactive menu:** pick a row, confirm, and killport stops it. Anything that isn't a known dev server asks a second time.
- **Scriptable:** `--kill <port>` kills without a menu, `--json` prints machine-readable output, and exit codes tell scripts what happened.
- **Gentle by default:** sends SIGTERM and waits up to 3 seconds for a clean shutdown before suggesting SIGKILL.
- **Filters:** narrow the list with `--port` or `--process`.
- **A single binary:** no runtime to install, no config files and no network access.

## Install

### macOS on Apple Silicon

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/jaseempaloth/killport/releases/latest/download/killport-installer.sh | sh
```

The script downloads the prebuilt binary from the latest GitHub release and puts it in `~/.cargo/bin`.

### Other Macs and Linux

Build it with Rust 1.100 or newer ([rustup.rs](https://rustup.rs)):

```bash
cargo install --git https://github.com/jaseempaloth/killport
```

### From source

```bash
git clone https://github.com/jaseempaloth/killport.git
cd killport
cargo install --path .
```

### Requirements

- macOS or Linux
- `lsof` (built into macOS). On Linux, `ss` or `netstat` is used when `lsof` is missing or sees nothing.

## Quick start

```bash
# See all listening ports and kill one from the menu
killport

# What's on port 3000?
killport --port 3000

# Show only Node.js listeners
killport --process node

# Kill whatever is on port 3000, no menu
killport --kill 3000

# Pipe port data into another tool
killport --json | jq '.[].port'
```

## Usage

### Interactive mode

Run `killport` in a terminal. After the table comes a menu:

1. **Kill a port:** type the row number, then confirm. Processes not labelled `dev` ask for a second confirmation with the reason.
2. **Rescan:** clears the screen and scans again.
3. **Exit:** the default. Esc and Ctrl-C also leave the menu.

When stdin is not a terminal (in a pipe or a script), killport prints the table and exits without a menu.

### Direct kill

```bash
killport --kill 3000
```

killport sends SIGTERM to the process listening on port 3000. It then checks every 100 ms, for up to 3 seconds, whether the process has exited. If it is still running, killport asks whether to send SIGKILL; outside a terminal it tells you to re-run with `--force`.

```bash
killport --kill 3000 --force
```

`--force` sends SIGKILL straight away.

### Protected processes

Ports below 1024 and known macOS system services are protected. `--kill` refuses them unless you pass `--allow-protected`:

```bash
killport --kill 5000 --allow-protected
```

### JSON output

```bash
killport --json
```

```json
[
  {
    "protocol": "TCP",
    "localAddress": "127.0.0.1",
    "port": 3000,
    "pid": 42019,
    "process": "node",
    "user": "dev",
    "state": "LISTEN"
  }
]
```

`--port` and `--process` filter the JSON too. `--json` can't be combined with `--kill`.

## CLI reference

```
killport [options]
```

| Option | Short | Argument | Description |
|--------|-------|----------|-------------|
| `--port` | `-p` | `<1-65535>` | Show only this port |
| `--process` | | `<text>` | Show only processes whose name contains the text, ignoring case. Alias: `--proc` |
| `--kill` | `-k` | `<1-65535>` | Kill the process listening on this port, without the menu |
| `--force` | `-f` | | Send SIGKILL instead of SIGTERM. Needs `--kill` |
| `--allow-protected` | | | Allow `--kill` on a protected process |
| `--json` | | | Print the port list as JSON |
| `--help` | `-h` | | Show help |
| `--version` | `-v` | | Print the version |

### Exit codes

| Code | Meaning |
|------|---------|
| `0` | Success |
| `1` | No process on the `--kill` port, the kill failed, the scan failed, or the OS isn't supported |
| `2` | Invalid flags or values |

### Safety labels

| Label | Meaning | `--kill` without `--allow-protected` |
|-------|---------|-------------------------------------|
| `dev` | Name starts with a common dev server (`node`, `python`, `java`, `ruby`, `php`, `deno`, `bun`, `cargo`, `go`, `rails`, `vite`) | Kills |
| `app` | An app helper (browsers, Electron, editor helpers) | Kills |
| `check` | Unknown process | Kills |
| `system` | A known macOS system service | Refuses |
| `priv` | Port below 1024 | Refuses |

In the menu, everything except `dev` asks for a second confirmation.

## How it works

killport runs `lsof` with fixed arguments:

```
lsof -iTCP -sTCP:LISTEN -P -n
```

| Flag | What it does |
|------|-------------|
| `-iTCP` | Only TCP sockets |
| `-sTCP:LISTEN` | Only sockets in the LISTEN state |
| `-P` | Don't turn port numbers into service names |
| `-n` | Don't turn IP addresses into host names |

The output is parsed, de-duplicated (a process listening on both IPv4 and IPv6 shows once), and sorted by port, then PID. On Linux, if `lsof` is missing or finds nothing, killport runs `netstat -tlnp`, then `ss -Htlnp`.

### Kill flow

```
SIGTERM → check every 100 ms for up to 3 s → still running? → offer SIGKILL (or suggest --force)
```

- **SIGTERM** asks the process to shut down cleanly.
- **SIGKILL** stops it immediately, with no chance to clean up.

## Security and trust

killport is a local, read-then-act tool.

| Action | What runs | Scope |
|--------|-----------|-------|
| Scan ports | `lsof` (or `netstat`/`ss` on Linux) with fixed arguments, without a shell | Read-only |
| Kill a process | the `kill` system call with SIGTERM or SIGKILL | Only after confirmation in the menu, or when you pass `--kill` |
| Check if a process is alive | the `kill` system call with signal 0 | Read-only |

**What killport does not do:**
- **No network:** no telemetry, no analytics, no update checks.
- **No files:** no config files, logs or temp files.
- **Nothing left running:** it runs, shows results and exits.
- **No secrets:** it reads no credentials. The environment variables it looks at are terminal and colour settings, such as `NO_COLOR`, `CLICOLOR`, `COLORTERM` and `TERM`.
- **Never a process group:** it only signals single positive PIDs, never 0 or a negative number, which `kill` would apply to whole process groups.
- **Names can't take over your terminal:** process, user and address names come from other programs, so control characters in them are shown as `?`.

killport's own code contains no `unsafe` Rust. It can only kill processes your user may signal; anything else needs `sudo`.

## Troubleshooting

### "No listening ports found" but ports are in use

`lsof` may not show ports owned by other users unless you run it with elevated privileges:

```bash
sudo killport
```

### "Permission denied" when killing a process

The process belongs to another user or to the system:

```bash
sudo killport --kill 80
```

### Ports show `ControlCe` as the process name

That's macOS **Control Center**, which uses ports 5000 and 7000 for AirPlay Receiver. You can turn it off in **System Settings → General → AirDrop & Handoff → AirPlay Receiver**.

### Process names are cut short

`lsof` shortens command names to about 9 characters (`language_` instead of `language_server`). The PID is always exact; `ps -p <PID> -o comm=` shows the full name.

### Windows

killport relies on Unix tools and supports **macOS** and **Linux** only. On Windows, try `netstat -ano` or [TCPView](https://learn.microsoft.com/en-us/sysinternals/downloads/tcpview).

## Recipes

Free port 3000 in a script, whatever is on it:

```bash
killport --kill 3000 --force 2>/dev/null || true
```

List the Node.js processes that hold ports:

```bash
killport --json | jq '.[] | select(.process == "node")'
```

Check whether a port is free before starting a server:

```bash
if [ "$(killport --json --port 3000 | jq length)" -gt 0 ]; then
  echo "Port 3000 is taken"
  killport --kill 3000
fi
```

Count listening ports:

```bash
killport --json | jq length
```

## Development

```bash
git clone https://github.com/jaseempaloth/killport.git
cd killport
cargo run              # run locally
cargo test             # unit and integration tests
cargo fmt --check      # formatting
cargo clippy --all-targets -- -D warnings
```

Some integration tests start their own short-lived TCP listener and kill it, to exercise `--kill` for real.

### Releasing

Push a version tag that matches `version` in `Cargo.toml`. The release workflow, generated by [dist](https://github.com/axodotdev/cargo-dist), builds the Apple Silicon binary and the install script and attaches them to a GitHub release:

```bash
git tag v2.0.0
git push origin v2.0.0
```

## License

MIT © Jaseem Paloth
