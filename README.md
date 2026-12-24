# brain

brain is meant to work with puck, a Claude Code plugin, and isn't a standalone task tracker.

It's a command-line tool that keeps tasks, projects, repositories and an activity log in a SQLite
database. It also stores session notes and writes files into a git repository of your choice.

## Prerequisites

- The Rust toolchain that `rust-toolchain.toml` pins, installed through rustup
- `just 1.59.0`
- `cargo-deny 0.19.0`
- `cargo-cyclonedx` 0.5.9, only for `just release-files`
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

## Downloading a release

Releases are for Macs with Apple silicon. On anything else, build brain from source as above.

Run these in an empty directory:

```sh
base=https://github.com/prmanahan/brain/releases/latest/download
curl --proto '=https' --tlsv1.2 -fsSLO "$base/brain-aarch64-apple-darwin"
curl --proto '=https' --tlsv1.2 -fsSLO "$base/brain_bin.cdx.json"
curl --proto '=https' --tlsv1.2 -fsSLO "$base/SHA256SUMS"
shasum -a 256 -c SHA256SUMS && chmod +x brain-aarch64-apple-darwin && mv brain-aarch64-apple-darwin brain
./brain --version
```

`shasum` must report both files `OK`. That shows they arrived undamaged, not who made them.
`brain_bin.cdx.json` lists what the program is built from. Move `brain` to a directory on your
`PATH`.

The program isn't signed by Apple. If you download it with a web browser, macOS blocks it until
you allow it in System Settings, under Privacy & Security.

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
