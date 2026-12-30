# p2cli (powered by P2F)

Download files from a [peer-to-file](https://github.com/murilopereirame/peer-to-file)
server straight to the machine you are logged in to.

```
$ p2cli get "Show Name"
Show Name · 4 files · 382.5 MiB → /srv/media
  ✓ Show Name/Season 01/ep 01.mkv  1.0 MiB
  ⠼ Show Name/Season 01/ep 02.mkv
    ━━━━━╸──────────────  26%  99.6 MiB / 381.5 MiB  129.0 MiB/s  3s left
  Total  1 of 4 files
    ━━━━╸───────────────  25%  94.3 MiB / 382.5 MiB
```

It is a Rust program around [p2f-lib](https://github.com/murilopereirame/p2f-lib),
the C library the other apps use, so downloads work the same way: they
continue where they stopped, are decrypted as they arrive, are checked against
the server's SHA-256, and only the damaged pieces of a bad file are fetched again.

## Install

Releases have a binary for Linux (`x86_64`, `aarch64`; static, so any
distribution works) and macOS (`aarch64`, `x86_64`):

```sh
curl -L https://github.com/murilopereirame/p2cli/releases/latest/download/p2cli-linux-x86_64.tar.gz | tar xz
sudo install p2cli-linux-x86_64/p2cli /usr/local/bin/
```

Or build it (needs Rust 1.88+, a C compiler and git):

```sh
git clone https://github.com/murilopereirame/p2cli.git && cd p2cli
scripts/fetch_deps.sh          # p2f-lib, mbedTLS, cJSON
cargo build --release          # target/release/p2cli
```

## Use

Make a token on the peer-to-file server with
`node src/server/cli.ts add-token <user> <name>`, then:

```sh
p2cli init                          # asks for the address and token, checks and saves them
p2cli ls                            # the shared root
p2cli ls "Show Name"
p2cli get "Show Name"               # a whole folder
p2cli get a.iso b.iso -d /srv/isos  # several files, into another folder
```

Ctrl-C stops. Run the same command again to continue. A failed file is retried
by itself and does not stop the others.

When the output is not a terminal (cron, systemd, a log file) p2cli prints
plain lines instead of bars. To leave a download running after you log out:

```sh
nohup p2cli get "Show Name" > p2cli.log 2>&1 &
```

## Settings

Each setting can be a flag, an environment variable or a line in the config
file. A flag wins over the environment, which wins over the file.
`p2cli config` shows the result and where each value came from.

| Config file | Flag | Environment | Meaning |
|---|---|---|---|
| `url` | `-u`, `--url` | `P2F_URL` | Server address, `http://` or `https://`. An IPv6 address goes in brackets: `http://[2001:db8::1]:8000`. |
| `token` | `-t`, `--token` | `P2F_TOKEN` | API token. Other users of the machine can see flags, so prefer the other two. |
| `dest` | `-d`, `--dest` | `P2F_DEST` | Folder to save into. Default: the current folder. |
| `ca` | `--ca` | `P2F_CA` | PEM file to trust instead of the built-in CA list (private CA, self-signed). |
| `dns` | `--dns` | `P2F_DNS` | DNS server to use instead of the system's. |
| `retries` | `--retries` | `P2F_RETRIES` | Failed retries before a file is given up. Default 8. |
| `retry_expire` | `--retry-expire` | `P2F_RETRY_EXPIRE` | Seconds until a failure stops counting; 0 for never. Default 600. |
| `connections` | `--connections` | `P2F_CONNECTIONS` | Connections that fetch one file at the same time, 1 to 16. Default 4. More can be faster on a long path. |

```toml
# ~/.config/p2cli/config.toml
url = "https://files.example.com"
token = "p2f_..."
dest = "/srv/media"
```

The config file is the first of: `--config FILE`, `P2F_CONFIG`,
`~/.config/p2cli/config.toml` (or under `XDG_CONFIG_HOME`),
`/etc/p2cli/config.toml`. The keys are those of P2PS and P5F, but this file is
TOML, so text needs quotes.

`p2cli get --help` lists the other options (`--quiet`, `--no-verify`,
`--no-repair`, `--idle-timeout`).

Exit status: 0 everything downloaded, 1 something failed, 2 wrong usage or
settings, 130 stopped.

## Limits

- A path is in the default mount of the server. For another one put its name in
  front: `mount://Movies/2024`.
- Downloads only, no uploads.

## Development

```sh
cargo test          # unit tests
cargo build && tests/e2e.sh   # the program against p2f-lib's mock server (Node 20+)
```

p2f-lib is a git submodule pinned to one commit. `build.rs` compiles it into
the binary.

To release: run **Bump version** in the Actions tab, then publish a release
from the new tag. The Release workflow builds the binaries and attaches them.

## Licenses

MIT. Third-party code: see `THIRD_PARTY.md`.
