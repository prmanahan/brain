# brain

brain is meant to work with puck, a Claude Code plugin, and isn't a standalone task tracker.

It's a command-line tool that keeps tasks, projects, repositories and an activity log in a SQLite
database. It also stores session notes and writes files into a git repository of your choice.

## Prerequisites

- The Rust toolchain that `rust-toolchain.toml` pins, installed through rustup
- `just 1.59.0`
- `cargo-deny 0.19.0`
- `python3`
- `git`
- A C compiler (on macOS, the Xcode Command Line Tools), because SQLite is built from source
- On x86-64 Linux and Intel macOS, `lld`, the linker `.cargo/config.toml` sets; on x86-64 Linux, `clang` too
- Network access to crates.io and the RustSec advisory database

## Getting started

Clone this repository, then run these blocks in one shell from its root.

Build brain and put it on your `PATH`:

```sh
cargo build --release --locked -p brain
export PATH="$PWD/target/release:$PATH"
```

Create the git repository that brain writes files into, with a first commit on `main`:

```sh
mkdir -p "$HOME/brain-data/files"
git init -b main "$HOME/brain-data/files"
git -C "$HOME/brain-data/files" config user.name "brain"
git -C "$HOME/brain-data/files" config user.email "brain@example.com"
git -C "$HOME/brain-data/files" commit --allow-empty -m "Initial commit"
```

Write the config file and create the database. This replaces any `brain.toml` you already have.

```sh
mkdir -p "$HOME/.config/puck"
cat > "$HOME/.config/puck/brain.toml" <<EOF
[database]
path = "$HOME/brain-data/brain.db"

[file]
root = "$HOME/brain-data/files"
EOF
brain init
```

`brain --help` lists the commands.

The `brain file` commands need `CLAUDE_CODE_SESSION_ID`, which Claude Code sets. Outside Claude
Code, set it to any value without spaces, `/` or `..`.

## Exit status

- `0`: success
- `1`: any failure or refusal. The error is printed on stdout, except that `brain init` prints it
  on stderr.
- `2`: usage error
- `3`: `DATABASE_NOT_FOUND`. There's nothing at the database path; run `brain init`.

## Running the checks

```sh
just check
```

## License

MIT. See [LICENSE](LICENSE).
