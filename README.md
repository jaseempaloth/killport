<p align="center">
  <br/>
  <code>⚓ killport</code>
  <br/>
  <strong>See every port in use. Kill what you don't need. One command.</strong>
  <br/><br/>
  <a href="#install"><img src="https://img.shields.io/badge/platform-macOS-8B5CF6?style=flat-square" alt="Platform"></a>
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

    #  PORT   PID    PROCESS           USER      FOLDER                  ADDRESS      CPU     RAM  TYPE
  YOUR SERVERS  3 ports · at least 1.6 GB RAM
    1  :3000  42019  node              dev       ~/Developer/shop-web    127.0.0.1  11.7%  207 MB  dev
    2  :5432  789    postgres          postgres  -                       0.0.0.0     0.1%       -  db
    3  :8080  12911  java              dev       ~/Developer/orders-api  0.0.0.0     2.4%  1.4 GB  dev

  SYSTEM · protected  1 port · 17 MB RAM
    4  :5000  604    AirPlay Receiver  dev                               0.0.0.0     0.0%   17 MB  system

  ℹ system/priv protected · check unknown, look first · 4 ports

? Choose an action
  Kill a port
  Rescan
> Exit
```

## Features

- **Every listening TCP port in one table:** port, PID, process, user, address, CPU, RAM and a safety label. Process names are the program's full name (`Code Helper (Plugin)`, not `lsof`'s `Code\x20H`). The USER column shows only when some port belongs to another user. The table fits itself to your terminal: see [The table](#the-table).
- **Your servers first:** ports are grouped into your servers, apps and protected system services, each with its port count and memory.
- **Which project is it?** Each row shows the folder the process runs in, so two `node` servers are easy to tell apart. Rows where it would say nothing leave it empty: system services and app helpers running in `/`, and Docker container rows. `--json` adds the full command line.
- **CPU and RAM:** see which server is busy or using too much memory before you decide what to stop. RAM is the figure Activity Monitor shows. See [CPU and RAM](#cpu-and-ram).
- **Safety labels:** each process is marked `dev`, `app`, `db`, `check`, `docker`, `system` or `priv`, so a dev server is easy to tell apart from a database or a system service.
- **Docker-aware:** a port a container publishes shows the container's name, and killing it stops that container with `docker stop`, not Docker itself.
- **Interactive menu:** pick a row, confirm, and killport stops it. Anything that isn't a known dev server asks a second time.
- **Several ports at once:** `--kill 3000 8080` stops both, and `--kill 3000-3010` stops whatever is in that range, after listing it and asking once.
- **Asks before killing the unknown:** in a terminal, `--kill` on a process killport doesn't recognise shows its command line and asks first.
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

### Intel Macs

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

- macOS
- `lsof` and `ps` (built into macOS).
- To build from source: Apple's command line tools (`xcode-select --install`).
- Optional: the `docker` command, to name and stop the containers behind Docker ports.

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

# Kill what is on port 3000, no menu
killport --kill 3000

# Kill what is on several ports, or on a range of them
killport --kill 3000 8080
killport --kill 3000-3010

# Stop the Docker container that publishes port 5432
killport --kill 5432

# Pipe port data into another tool
killport --json | jq '.[].port'
```

## Usage

### Interactive mode

Run `killport` in a terminal. After the table comes a menu:

1. **Kill a port:** type the row number, then confirm. The question names the process, its folder and the port, such as `Kill node (PID 42019) in ~/Developer/shop-web on port :3000?`. Processes not labelled `dev` ask for a second confirmation with the reason. A `docker` row asks once, to stop its container instead.
2. **Rescan:** clears the screen and scans again.
3. **Exit:** the default. Esc and Ctrl-C also leave the menu.

When stdin is not a terminal (in a pipe or a script), killport prints the table and exits without a menu.

### The table

Ports are grouped into sections, each in port order:

1. **YOUR SERVERS:** `dev`, `db`, `docker` and `check` ports. An unknown process (`check`) is listed here, in yellow, so you see it.
2. **APPS:** `app` ports.
3. **SYSTEM · protected:** `system` and `priv` ports.

A section's heading adds up the memory of its processes, counting a process on several ports once. `+ containers` means the section also has Docker containers, whose memory killport can't read. `at least` means some other process's memory couldn't be read.

CPU from 50% and RAM from 1 GB are shown in yellow.

What fits depends on the width of your terminal:

| Columns | What you see |
|---------|--------------|
| 120 or more | Everything, one line per port |
| 70 to 119 | No ADDRESS column. Folders go under their rows when there isn't room beside them |
| Under 70 | The compact view: no ADDRESS, CPU or RAM columns, and folders under their rows |

`--json` always has every value, in port order. Output sent to a pipe or a file is laid out for 120 columns.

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

### Unknown processes

When killport doesn't recognise the process on a port (label `check`), it shows the command line and asks first. That line often says what the process is, such as an SSH tunnel and the server it leads to:

```
  Unknown process:
    :8080 ssh (PID 4312) in ~ check
      ssh -N -L 8080:localhost:80 my-server

? Stop it? (y/N)
```

With several ports it asks once for all of them, and "no" kills nothing. `--yes` skips the question; `--force` doesn't.

killport asks only when a person can see the question and answer it. When its input or error output isn't a terminal, as in a scheduled job or with `2>/dev/null`, it kills the process without asking and doesn't print the command line. A script you start in a terminal is still asked, and one run in the background with `&` stops to wait for you, so give those `--yes`.

### Several ports and ranges

```bash
killport --kill 3000 8080 4000-4010
```

Give `--kill` as many ports and ranges as you like. A range means every process on its ports; a port on its own means one process, the one with the lowest PID if several listen on it. Free ports inside a range are ignored; a port you name yourself that nothing listens on is an error, and so is a range with nothing in it. The other ports are still killed.

A range can match more than you meant, so killport first lists what it found and asks once:

```
  In use:
    :3000 node (PID 42019) in ~/Developer/shop-web dev
    :3001 node (PID 42044) in ~/Developer/orders-api dev

? Stop all 2? (y/N)
```

`--yes` skips that question. When killport can't ask, in a scheduled job or with `2>/dev/null` for example, a range without `--yes` kills nothing and exits with code 1. `--yes` doesn't answer the SIGKILL question; use `--force` for that.

Safety labels apply to every port: a protected process is refused and the rest are still killed. One that is refused on one port, such as 80, is not killed through another port in the same command. Add `--process` to kill only matching processes in a range:

```bash
killport --kill 3000-3999 --process shop-web
```

### Protected processes

Ports below 1024 and known macOS system services are protected. `--kill` refuses them unless you pass `--allow-protected`:

```bash
killport --kill 5000 --allow-protected
```

### Docker containers

When a container publishes a port, the process listening on your Mac is Docker Desktop's port forwarder, `com.docker.backend` (shown by `lsof` as `com.docke`), not the container. Killing it stops Docker Desktop and every container.

killport labels these ports `docker` and runs `docker ps` once per scan, only when such a port is found, to name the container behind each one. The table, the compact view and the menu show the container's name in the PROCESS column, and `--json` adds it as `container`. `--process` matches container names too.

```bash
killport --kill 5432          # docker stop <container>
killport --kill 5432 --force  # docker kill <container>
```

`docker stop` lets the container shut down cleanly; Docker sends SIGKILL itself if it hasn't exited after its stop timeout (10 seconds unless the container sets another). killport waits up to 60 seconds for the answer.

If `docker ps` names no container for a Docker port (the `docker` command is missing, the daemon is stopped, or the current Docker context points at another engine), killport refuses to kill it, even with `--allow-protected` or `--force`. Stop the container with `docker stop` yourself.

### CPU and RAM

- **CPU** is the process's recent average from `ps`, as a percentage of one core, so a process busy on several cores can pass 100%.
- **RAM** is the process's memory footprint, the figure Activity Monitor shows. It includes compressed memory, so it is often higher than the size `ps` shows.

Both belong to the process, not the port: a process listening on two ports shows the same figures on both rows, so don't add rows up (the section headings count it once). Child processes, such as a server's workers, aren't included.

`-` means the figure isn't known. For RAM that is usually a process of another user; `sudo killport` shows it. Rows for a Docker container also show `-`, because the process there is Docker's port forwarder, not the container: use `docker stats` for those.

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
    "cwd": "/Users/dev/Developer/shop-web",
    "container": null,
    "cpuPercent": 11.7,
    "memoryBytes": 217055232
  },
  {
    "protocol": "TCP",
    "localAddress": "127.0.0.1",
    "port": 5432,
    "pid": 11684,
    "process": "com.docker.backend",
    "user": "dev",
    "state": "LISTEN",
    "command": "/Applications/Docker.app/Contents/MacOS/com.docker.backend services",
    "cwd": "/Users/dev/Library/Containers/com.docker.docker/Data",
    "container": "web-postgres-1",
    "cpuPercent": 3.8,
    "memoryBytes": 163577856
  }
]
```

`process` is the program's file name, `command` is the full command line, and `cwd` is the folder the process runs in, as a full path. Either one is `-` when killport can't read it: the process belongs to another user (try `sudo`) or exited during the scan. The first seven keys are the same as in v1.0.0, except that `process` now holds the full program name instead of `lsof`'s 9-character cut.

`container` is the name of the Docker container that publishes the port, or `null` when the port isn't Docker's or no container was found. `pid`, `process`, `cpuPercent` and `memoryBytes` stay those of the listening process, Docker's port forwarder.

`cpuPercent` and `memoryBytes` are numbers, or `null` when killport can't read them. See [CPU and RAM](#cpu-and-ram) for what they count.

`--port` and `--process` filter the JSON too. `--json` can't be combined with `--kill`.

## CLI reference

```
killport [options]
```

| Option | Short | Argument | Description |
|--------|-------|----------|-------------|
| `--port` | `-p` | `<1-65535>` | Show only this port |
| `--process` | | `<text>` | Show only processes whose name, full command line, folder or Docker container name contains the text, ignoring case. Alias: `--proc` |
| `--kill` | `-k` | `<port or range>...` | Kill the process listening on each port, or stop the Docker container that publishes it, without the menu. Takes several ports and ranges such as `3000-3010` |
| `--force` | `-f` | | Send SIGKILL instead of SIGTERM (`docker kill` instead of `docker stop`). Needs `--kill` |
| `--yes` | `-y` | | Kill a range or an unknown process without asking first. Needs `--kill` |
| `--allow-protected` | | | Allow `--kill` on a protected process |
| `--json` | | | Print the port list as JSON |
| `--help` | `-h` | | Show help |
| `--version` | `-v` | | Print the version |

### Exit codes

| Code | Meaning |
|------|---------|
| `0` | Success |
| `1` | For any `--kill` port: no process on it, killport refused it (protected, or a Docker port with no container), or the kill or `docker stop` failed. Also when you answered no, a range couldn't be confirmed, the scan failed, or the OS isn't supported |
| `2` | Invalid flags or values |

### Safety labels

| Label | Meaning | `--kill` without `--allow-protected` |
|-------|---------|-------------------------------------|
| `dev` | Name starts with a common dev server (`node`, `python`, `java`, `ruby`, `php`, `deno`, `bun`, `cargo`, `go`, `rails`, `vite`) | Kills |
| `app` | An app or app helper (browsers, Electron, editor helpers, Claude Code, T3 Code) | Kills |
| `db` | A database server: `postgres`, `mysqld`, `mariadbd`, `redis-server`, `valkey-server`, `mongod`, `mongos`, `memcached`, `clickhouse`, `cockroach` | Kills |
| `check` | Unknown process | Asks first in a terminal, otherwise kills |
| `docker` | Docker Desktop's port forwarder (`com.docker.backend`), on any port | Stops the container; refuses if no container was found, even with `--allow-protected` |
| `system` | A known macOS system service, such as AirPlay Receiver on ports 5000 and 7000 | Refuses |
| `priv` | Port below 1024 | Refuses |

In the menu, everything except `dev` asks for a second confirmation.

`docker` is not protected because killport never signals Docker's process: the worst it does is stop one container, after the same checks as any other port. It is checked first, so a container publishing port 80 is labelled `docker`, not `priv`.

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

The output is parsed, de-duplicated (a process listening on both IPv4 and IPv6 shows once), and sorted by port, then PID.

If any port belongs to Docker's port forwarder, killport then runs, once:

```
docker ps --no-trunc --format '{{.ID}}\t{{.Names}}\t{{.Ports}}'
```

and matches each Docker port to the container that publishes it, by port number and address (`*`, `::` and `0.0.0.0` all count as every address). A port it can't match to exactly one container gets no container, so a process that only looks like Docker can't make killport stop one.

Then it reads the CPU use, full command line, working directory and program of the processes it found. It runs these two at the same time, each once for all the PIDs:

```
ps -ww -o pid= -o %cpu= -o command= -p <pid,pid,...>
lsof -a -d cwd,txt -Fpfn -p <pid,pid,...>
```

Memory comes from macOS itself, with one `proc_pid_rusage` call per process.

The program's file name (the first `txt` file `lsof` lists) replaces the 9-character name from the scan, but only when it starts with that name. It is the program the process runs, not a title the process gave itself, so a `node` server that renames itself still shows as `node` and keeps its `dev` label.

A value it can't read shows as `-`; it never stops the scan.

`--port` filters before these steps, so only that port's processes are asked about. `--process` filters after them, because it also matches the container name, command line and folder.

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
| Scan ports | `lsof` with fixed arguments, without a shell | Read-only |
| Read command lines, folders and CPU use | `ps` and `lsof` with fixed arguments and the scanned PIDs, without a shell | Read-only |
| Read memory use | the `proc_pid_rusage` system call | Read-only |
| Find containers | `docker ps` with fixed arguments, without a shell, only when Docker owns a listening port | Read-only |
| Kill a process | the `kill` system call with SIGTERM or SIGKILL | Only after confirmation in the menu, or when you pass `--kill` |
| Stop a container | `docker stop <id>` (or `docker kill <id>` with `--force`), without a shell | Only after confirmation in the menu, or when you pass `--kill` |
| Check if a process is alive | the `kill` system call with signal 0 | Read-only |

**What killport does not do:**
- **No network:** no telemetry, no analytics, no update checks. The `docker` command it runs talks to your Docker daemon, usually over a local socket.
- **No files:** no config files, logs or temp files.
- **Nothing left running:** it runs, shows results and exits.
- **No secrets:** it reads no credentials. The environment variables it looks at are terminal and colour settings, such as `NO_COLOR`, `CLICOLOR`, `COLORTERM` and `TERM`, and `HOME` to show folders as `~`. Command lines can hold secrets passed as arguments (`--token=...`), as anyone running `ps` can see; killport prints them only in `--json` and when it asks about an unknown process, never in the table.
- **Never a process group:** it only signals single positive PIDs, never 0 or a negative number, which `kill` would apply to whole process groups.
- **Never Docker itself:** a port owned by Docker's port forwarder is never signalled; killport stops the container or refuses.
- **Names can't take over your terminal:** process, user, address, command, folder and container names, and Docker's error messages, come from other programs, so control characters in them are shown as `?`.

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

### Ports 5000 and 7000 show `AirPlay Receiver`

That's macOS **AirPlay Receiver** (Control Center on older macOS versions). killport labels it `system` and won't kill it without `--allow-protected`; macOS would start it again anyway. To free the ports, turn it off in **System Settings → General → AirDrop & Handoff → AirPlay Receiver**.

### A port shows `com.docker.backend`

That's Docker forwarding a port to a container. With the `docker` command installed and the daemon running, killport shows the container's name instead. See [Docker containers](#docker-containers).

### Several processes are just `node`

Many dev servers run as plain `node` or `python3`. The folder on each row shows which project a process belongs to, and `killport --json` has the full command line in `command`: a `node` on port 3000 may turn out to be `next-server (v16.4.2)`. `--process` searches both, so `killport --process next` finds it.

A name is cut to `lsof`'s 9 characters only when killport can't read the program, for example another user's process without `sudo`.

### The folder shows `-`

killport can't read the working directory of another user's process, or of one that exited during the scan. Run `sudo killport` to see other users' folders.

### Linux and Windows

killport supports **macOS** only. On Linux, try `ss -tlnp`; on Windows, try `netstat -ano` or [TCPView](https://learn.microsoft.com/en-us/sysinternals/downloads/tcpview).

## Recipes

Free port 3000 in a script, whatever is on it:

```bash
killport --kill 3000 --force --yes 2>/dev/null || true
```

Free a range of dev ports in a script:

```bash
killport --kill 3000-3010 --yes
```

List the Node.js processes that hold ports:

```bash
killport --json | jq '.[] | select(.process == "node")'
```

Check whether a port is free before starting a server:

```bash
if [ "$(killport --json --port 3000 | jq length)" -gt 0 ]; then
  echo "Port 3000 is taken"
  killport --kill 3000 --yes
fi
```

Which project is using port 3000?

```bash
killport --json --port 3000 | jq -r '.[].cwd'
```

Which processes holding ports use the most memory?

```bash
killport --json | jq -r 'unique_by(.pid) | sort_by(-(.memoryBytes // 0))[] | "\((.memoryBytes // 0) / 1048576 | floor) MB  \(.process) :\(.port)"'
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
git tag v2.0.1
git push origin v2.0.1
```

## License

MIT © Jaseem Paloth
