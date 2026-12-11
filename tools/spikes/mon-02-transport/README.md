# MON-SPIKE-02 — desktop to agent transport (spike crates)

Record: `../MON-SPIKE-02-transport.md`. Two standalone crates, each with its own empty `[workspace]`:

- `agent/` — `mon02-agent`, Linux only, std + `libc` (for `SO_PEERCRED`). `serve <socket>` listens on a Unix socket and answers the spike protocol; `query <socket>` pipes stdin/stdout to the socket (the exec fallback).
- `client/` — `mon02-client`, Windows, `russh =0.65.2` with the app's features. Host keys are checked against a known_hosts file; there is no accept-any path. Hosts, users and credentials are read from `tools/spikes/hosts.local` at run time, never from the command line.

`out/` (built binary) and `runs/` (run logs) are ignored.

## Build

Host binary, static musl, with the toolchain MON-SPIKE-01 unpacked into `../mon-01-static/.tools/` (Git Bash; use `/d/...` paths in `PATH`, a `D:` would split it):

```bash
cd tools/spikes/mon-02-transport/agent
T=/d/LAIN-LAIN/code/senvakara/tools/spikes/mon-01-static/.tools
export CARGO_TARGET_DIR=D:/LAIN-LAIN/code/senvakara/target/mon-spikes CARGO_INCREMENTAL=0
export PATH="$T/bin:$T/zig-x86_64-windows-0.17.1:$PATH"
export ZIG_GLOBAL_CACHE_DIR=D:/LAIN-LAIN/code/senvakara/tools/spikes/mon-01-static/.tools/zig-cache
export CARGO_ZIGBUILD_CACHE_DIR=D:/LAIN-LAIN/code/senvakara/tools/spikes/mon-01-static/.tools/zb-cache
cargo zigbuild --release --locked --target x86_64-unknown-linux-musl
mkdir -p ../out && cp "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/release/mon02-agent" ../out/
python -I ../../mon-01-static/check_static.py ../out/mon02-agent
```

Client:

```bash
cd tools/spikes/mon-02-transport/client
CARGO_TARGET_DIR=D:/LAIN-LAIN/code/senvakara/target/mon-spikes CARGO_INCREMENTAL=0 cargo build --release --locked
```

## On a test host

```bash
D=$(mktemp -d /tmp/senvakara-spike02-XXXXXX); chmod 0755 "$D"
cat > "$D/mon02-agent"; chmod 0755 "$D/mon02-agent"        # binary on stdin of the ssh command
# Listener as an unprivileged user, socket 0660 in a directory that user owns:
install -d -m 0750 -o svagent -g svagent /run/senvakara-spike02
setsid -f runuser -u svagent -- "$D/mon02-agent" serve /run/senvakara-spike02/agent.sock \
  --idle 20 --lifetime 3600 > "$D/serve.log" 2>&1 < /dev/null
# Without root (login user): socket under $XDG_RUNTIME_DIR, started the same way without runuser.
```

`--lifetime` removes the socket and exits on its own; `--idle` closes a connection that sent no frame for that many seconds. Clean up with `pkill -x mon02-agent` and `rm -rf "$D" <socket dir>`.

## Client

Run from Git Bash with `MSYS_NO_PATHCONV=1`, otherwise Git Bash rewrites `/run/...` and `/tmp/...` arguments into Windows paths (the first run of this spike hit exactly that: sshd logged `connect to C:/Program Files/Git/run/... failed`).

```bash
export MSYS_NO_PATHCONV=1
C=D:/LAIN-LAIN/code/senvakara/target/mon-spikes/release/mon02-client.exe
SO="--socket /run/senvakara-spike02/agent.sock --bin /tmp/senvakara-spike02-XXXXXX/mon02-agent"
$C <host> all   $SO                 # probe + streamlocal suite + exec suite
$C <host> quick $SO                 # open + HELLO + one echo, both transports (refusal matrix)
$C <host> stream $SO --nodelay      # TCP_NODELAY on the SSH socket
$C <host> raw --mb 4                # russh exec of head -c, no spike protocol (baseline)
$C <host> idle  $SO                 # time until the agent closes an idle connection
$C <host> drop  $SO --via exec      # vanish mid-tail; check serve.log and ps on the host
$C <host> all $SO --user <test user> --key <throw-away key>   # override the hosts.local sign-in
```

`<host>` is a name from `hosts.local` (`fedora`, `ubuntu-app`, `ubuntu-empty`). Other options: `--n` round trips (200), `--mb` answer size in MiB (1), `--chunk` bytes per CHUNK frame (65536), `--known-hosts` (default `target/mon-hosts/known_hosts`), `--hosts`.
