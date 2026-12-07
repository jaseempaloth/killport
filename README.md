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
│      │ FOLDER                                                                                             │
├──────┼──────────┬──────────┬──────────────────────┬──────────────┬────────────────────┬────────┬──────────┤
│ 1    │ :3000    │ 42019    │ node                 │ dev          │ 127.0.0.1          │ TCP    │ dev      │
│      │ ~/Developer/shop-web                                                                               │
├──────┼──────────┬──────────┬──────────────────────┬──────────────┬────────────────────┬────────┬──────────┤
│ 2    │ :5000    │ 604      │ ControlCe            │ dev          │ 0.0.0.0            │ TCP    │ system   │
│      │ /                                                                                                  │
├──────┼──────────┬──────────┬──────────────────────┬──────────────┬────────────────────┬────────┬──────────┤
│ 3    │ :5432    │ 789      │ postgres             │ postgres     │ 0.0.0.0            │ TCP    │ check    │
│      │ -                                                                                                  │
├──────┼──────────┬──────────┬──────────────────────┬──────────────┬────────────────────┬────────┬──────────┤
│ 4    │ :8080    │ 12911    │ java                 │ dev          │ 0.0.0.0            │ TCP    │ dev      │
│      │ ~/Developer/orders-api                                                                             │
└──────┴────────────────────────────────────────────────────────────────────────────────────────────────────┘

  ℹ system/priv are protected · app/check means review before killing · 4 ports listening

? Choose an action
  Kill a port
  Rescan
> Exit
```

## Features

- **Every listening TCP port in one table:** port, PID, process, user, address, protocol and a safety label. Narrow terminals get a compact view.
- **Which project is it?** Under each row is the folder the process runs in, so two `node` servers are easy to tell apart. `--json` adds the full command line.
- **Safety labels:** each process is marked `dev`, `app`, `check`, `system` or `priv`, so a dev server is easy to tell apart from a system service.
- **Interactive menu:** pick a row, confirm, and killport stops it. Anything that isn't a known dev server asks a second time.
- **Scriptable:** `--kill <port>` kills without a menu, `--json` prints machine-readable output, and exit codes tell scripts what happened.
- **Gentle by default:** sends SIGTERM and waits up to 3 seconds for a clean shutdown before suggesting SIGKILL.
- **Filters:** narrow the list with `--port`, or with `--process`, which also searches the full command line and folder: `--process next` finds a `node` that is really Next.js.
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
- `lsof` and `ps` (built into macOS). On Linux, `ss` or `netstat` is used when `lsof` is missing or sees nothing, and command lines and folders are read from `/proc`.

## Quick start

```bash
# See all listening ports and kill one from the menu
killport

# What's on port 3000?
killport --port 3000

# Show listeners whose name, command line or folder mentions node
killport --process node

# Find a project's server by its folder or command line
killport --process shop-web

# Kill whatever is on port 3000, no menu
killport --kill 3000

# Pipe port data into another tool
killport --json | jq '.[].port'
```

## Usage

### Interactive mode

Run `killport` in a terminal. After the table comes a menu:

1. **Kill a port:** type the row number, then confirm. The question names the process, its folder and the port, such as `Kill node (PID 42019) in ~/Developer/shop-web on port :3000?`. Processes not labelled `dev` ask for a second confirmation with the reason.
2. **Rescan:** clears the screen and scans again.
3. **Exit:** the default. Esc and Ctrl-C also leave the menu.

When stdin is not a terminal (in a pipe or a script), killport prints the table and exits without a menu.

### Direct kill

```bash
killport --kill 3000
```

killport sends SIGTERM to the process listening on port 3000. It then checks every 100 ms, for up to 3 seconds, whether the process has exited. If it is still running, killport asks whether to send SIGKILL; outside a terminal it tells you to re-run with `--force`.

```
  ✓ Killed node (PID 42019) in ~/Developer/shop-web on port :3000
```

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
    "state": "LISTEN",
    "command": "next-server (v16.4.2)",
    "cwd": "/Users/dev/Developer/shop-web"
  }
]
```

`command` is the full command line, which `process` cuts to 9 characters, and `cwd` is the folder the process runs in, as a full path. Either one is `-` when killport can't read it: the process belongs to another user (try `sudo`) or exited during the scan. The first seven keys are the same as in v1.0.0.

`--port` and `--process` filter the JSON too. `--json` can't be combined with `--kill`.

## CLI reference

```
killport [options]
```

| Option | Short | Argument | Description |
|--------|-------|----------|-------------|
| `--port` | `-p` | `<1-65535>` | Show only this port |
| `--process` | | `<text>` | Show only processes whose name, full command line or folder contains the text, ignoring case. Alias: `--proc` |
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

Then it reads the full command line and working directory of the processes it found. On macOS it runs these two at the same time, each once for all the PIDs:

```
ps -ww -o pid= -o command= -p <pid,pid,...>
lsof -a -d cwd -Fpn -p <pid,pid,...>
```

On Linux it reads `/proc/<pid>/cmdline` and `/proc/<pid>/cwd` instead. A value it can't read shows as `-`; it never stops the scan.

`--port` filters before this step, so only that port's processes are asked about. `--process` filters after it, because it also matches the command line and folder.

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
| Read command lines and folders | `ps` and `lsof` with fixed arguments and the scanned PIDs, without a shell (`/proc` on Linux) | Read-only |
| Kill a process | the `kill` system call with SIGTERM or SIGKILL | Only after confirmation in the menu, or when you pass `--kill` |
| Check if a process is alive | the `kill` system call with signal 0 | Read-only |

**What killport does not do:**
- **No network:** no telemetry, no analytics, no update checks.
- **No files:** no config files, logs or temp files.
- **Nothing left running:** it runs, shows results and exits.
- **No secrets:** it reads no credentials. The environment variables it looks at are terminal and colour settings, such as `NO_COLOR`, `CLICOLOR`, `COLORTERM` and `TERM`, and `HOME` to show folders as `~`. Command lines can hold secrets passed as arguments (`--token=...`), as anyone running `ps` can see; killport prints them only in `--json`, never in the table.
- **Never a process group:** it only signals single positive PIDs, never 0 or a negative number, which `kill` would apply to whole process groups.
- **Names can't take over your terminal:** process, user, address, command and folder names come from other programs, so control characters in them are shown as `?`.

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

`lsof` shortens command names to about 9 characters (`language_` instead of `language_server`, `python3.1` instead of `python3.14`), and many dev servers run as plain `node` or `python3`. The folder under each row shows which project a process belongs to, and `killport --json` has the full command line in `command`: a `node` on port 3000 may turn out to be `next-server (v16.4.2)`. `--process` searches both, so `killport --process next` finds it.

### The folder shows `-`

killport can't read the working directory of another user's process, or of one that exited during the scan. Run `sudo killport` to see other users' folders.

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

Which project is using port 3000?

```bash
killport --json --port 3000 | jq -r '.[].cwd'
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
