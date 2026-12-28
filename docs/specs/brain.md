# brain

## Purpose

What the `brain` command line, its database and this repository's checks do, and how brain is released. brain is a task tracker that works with puck, a Claude Code plugin: puck's setup runs `brain init`, and puck's hooks read brain's exit statuses, so both are contracts.

Requirement ids (`R-N`) and acceptance rows (`AIS-N`) are cited from code and tests. An id is never renumbered or reused, and the numbering has gaps.

**Terms.** Base schema: the statements in `migrations/base-schema.sql`. Ledger: the table `schema_migrations`, one row per schema version. Current: R-9. "No write" and "unchanged" cover a file's bytes, those of its `-wal`, `-shm` and `-journal` siblings where present, and the parent directory's list of entry names. A known gap is a limitation that was weighed and accepted. Release: a numbered version of brain and its files on this repository's GitHub releases page; once published, the files never change, and a fix gets a new number.

## Requirements

### Group A: `brain init` command line and output

The exit statuses and codes below are normative here and summarised in `## API Contract`.

- **R-1** `brain init` SHALL be invoked as `brain [--db <PATH>] [--json] init`. The global flags `--db` and `--json` SHALL be accepted before or after `init`. `init` SHALL take no positional argument and no flag of its own other than `--help`; any other argument SHALL be a usage error, exit 2, with nothing created.
  - Acceptance: `brain init --db <p>` and `brain --db <p> init` each create `<p>` from a missing path and exit 0; `brain init extra` exits 2 and creates nothing.
- **R-2** `init` SHALL resolve its database path exactly as every other command does: `--db`, then `BRAIN_DB_PATH`, then `[database].path` in `~/.config/puck/brain.toml` (`libs/brain-core/db.rs`, `Database::resolve_path`). An empty resolved path SHALL exit 1 with code `CONFIG_ERROR` and create nothing. The resolved string `:memory:` SHALL be treated as the file `./:memory:`. The caller's string SHALL never be decoded as a SQLite URI. When the path would come from `brain.toml` and that file is missing, unreadable or malformed, `init` SHALL exit 1 with `CONFIG_ERROR` on stderr (every other command puts it on stdout, R-20).
  - Acceptance: an empty `--db` exits 1 with `CONFIG_ERROR` on stderr and creates nothing. `init --db :memory:` in an empty directory exits 0 and creates exactly one entry, named `:memory:`. `init --db 'file:x%41.db?mode=rwc#y'` in an empty directory exits 0 and creates exactly one entry, with that name, and a second run exits 0 with `outcome` `current` and adds no entry. With no `--db`, no `BRAIN_DB_PATH` and no `brain.toml`, `init` exits 1 with `CONFIG_ERROR` on stderr and stdout is empty, while `brain task list` under the same conditions puts `CONFIG_ERROR` on stdout.
- **R-3** On success `init` SHALL exit 0, write its result to stdout only, and write nothing to stderr. The result carries exactly three fields:
  - `outcome`: `created` or `current`.
  - `path`: the resolved path joined to the working directory the operating system reports for the process when relative, with `.` segments removed, `..` segments kept and symlinks not resolved (`:memory:` reports as `<working directory>/:memory:`).
  - `stale_temp`: the absolute paths of every entry in the target's directory whose name matches `.<target file name>.brain-init-*`, other than this run's own temporary file, read after the outcome is decided, sorted bytewise ascending. A concurrently running `init`'s temporary file MAY appear.
  - With `--json`, stdout SHALL be one JSON object with those three keys, `stale_temp` a JSON array of strings (empty when none). Without `--json`, stdout SHALL be compact record lines in the order `outcome: …`, `path: …`, then, when `stale_temp` is empty, the one line `stale_temp: 0 item(s)`, and otherwise one line `stale_temp: <path>` per entry in the same order, each path passed through the compact renderer's sanitizer (`cmd/brain/compact.rs`). That sanitizer is shared by every command's compact output, and SHALL replace each C0 control character (U+0000 to U+001F), DEL (U+007F) and each C1 control character (U+0080 to U+009F) with a space.
  - Acceptance: after a run ended by the `abort-before-link` seam (R-15), a re-run with `--json` prints `stale_temp` holding that run's temporary path, and a compact re-run prints a line `stale_temp: <that path>`; a clean `init --json` prints an empty `stale_temp` array and a clean compact `init` prints `stale_temp: 0 item(s)`; with two leftovers, both forms list them in bytewise order; a leftover whose name contains a newline prints on one compact line; a leftover whose name holds ESC (U+001B) and a C1 character (U+009B) prints with each of the two replaced by a space; stderr is empty in every success case; with the working directory a symlinked temporary directory, `path` begins with the directory the process's getcwd reports.
- **R-4** On any refusal or failure `init` SHALL exit 1, write nothing to stdout, and write to stderr the error every brain error uses: with `--json`, the JSON object with keys `error`, `code` and `detail`; without it, the compact error line (`cmd/brain/compact.rs`, `render_error`, prefix `!ERROR: `). `code` SHALL be exactly one of three values: `INIT_BEHIND` for a recognised brain database that is not current, whose `detail` reads ``<path>: behind: the database is older than this brain supports (it needs schema version 31), and brain cannot upgrade it; nothing was changed. To start a new database, run `brain --db <new path> init` ``. When `<path>-wal`, beside the file the path reaches, exists and is not empty (or that cannot be told), the last sentence SHALL instead read ``Recent changes may not be readable yet: close other brain processes, run `brain --db <this path> project list` once, then run this again``, where `<this path>` is the database path, quoted as one POSIX shell word when it holds a character the shell would read otherwise; `CONFIG_ERROR` for an empty path or any configuration error; `INIT_REFUSED` for every other refusal or failure, a failed build included. `detail` SHALL name the path and the class or step that refused.
  - Acceptance: every refusal criterion in Groups A and B observes the code on stderr in both the compact and the `--json` form, with stdout empty; an in-crate test enumerates the error variants `init` can return and shows each maps to one of the three codes.
- **R-5** `init` SHALL never exit 3. A missing parent directory SHALL exit 1 with `INIT_REFUSED`, its `detail` naming the missing directory, and `init` SHALL create no directory. A parent that is a regular file (the `lstat` error is not `NotFound`) SHALL refuse with `INIT_REFUSED`.
  - Acceptance: with the parent directory absent, `init` exits 1 with `INIT_REFUSED`, names the directory and creates none; `init --db <regular file>/x.db` exits 1 with `INIT_REFUSED`; no `init` case in the test suite exits 3.
- **R-6** `init` SHALL be listed in `brain --help`'s command list, and `brain init --help` SHALL exit 0.
  - Acceptance: R-24's command-list criterion; `brain init --help` exits 0.

### Group B: `init` classification and creation (trust boundary)

`init`'s authority is creation. It never replaces, alters or deletes a file it did not create in the same run, and an error while classifying refuses.

- **R-8** Before writing anything, `init` SHALL classify the resolved path, writing nothing while it does, by these steps in order, the first that applies deciding:
  1. Read the entry with `lstat`. `NotFound` is missing; any other error refuses.
  2. A symlink is resolved with one `stat` call, which follows the whole link chain. Any error from that call refuses and never counts as missing, a dangling link and a loop's `ELOOP` included; a chain that resolves has the steps below applied to the file it reaches.
  3. Anything not a regular file (directory, FIFO, socket, device) refuses without being opened.
  4. A zero-length regular file is empty. Otherwise the first 16 bytes are read through a descriptor opened non-blocking and confirmed by `fstat` on that descriptor to be a regular file (a mismatch refuses); bytes that are not the SQLite header string make the class not SQLite; any error refuses.
  5. A SQLite file is opened once, read-only, through a URI `init` builds itself from the path step 3 verified (`file:`, the absolute path percent-encoded outside the unreserved set and `/`, then `?mode=ro&immutable=1`), with URI handling enabled for that open only, never through `Database::open` or `Database::configure` (`libs/brain-core/db.rs`), which set WAL mode and so write; no statement that writes runs. `immutable=1` is what keeps the open from creating or changing `-wal` and `-shm` siblings. After the open, `stat` of the path (following symlinks, as step 2 allows) SHALL return the device and inode step 4's `fstat` returned, or `init` refuses with `INIT_REFUSED`. The check compares the path after the open, so a swap and swap-back around the open is outside its range. Step 5 SHALL receive step 4's device and inode as an input, so an in-crate test can supply a pair that differs from the path's. Any error opening or reading in this step refuses with `INIT_REFUSED` and never yields a class.
  - Classes: **empty** is a zero-length file or a SQLite file with no user table. **Recognised** means `tasks`, `projects` and `activity_log` are all present with every column the base schema names for them, except `tasks.repo_id`, so that a brain database older than that column reads as behind and not as foreign. **Foreign** is a SQLite file with user tables that is not recognised. **Current** is recognised and meets R-9. **Behind** is recognised and not current, a recognised file with no `schema_migrations` table included.
  - Results: missing creates; empty, not SQLite and foreign refuse with `INIT_REFUSED`; behind refuses with `INIT_BEHIND`; current exits 0 with `outcome` `current` and no write.
  - **Known gap.** Step 5's immutable-mode read ignores WAL frames and hot journals, so `init`, and `migrate`, which classifies the same way (R-17), can report `current` for a database that an un-checkpointed manual schema edit has left behind. Nothing is written, so the impact is a wrong report only. The reverse also happens: a current database whose ledger row 31, or a table, is still only in the write-ahead log reads as behind. The refusal then says to close other brain processes, run `project list` on that database and run again, not to start a new database (R-4). A log left by a killed process is not merged by `init` or `migrate`; the printed command clears it.
  - Acceptance, with everything unchanged in each case:
    - a foreign SQLite file in WAL mode with its `-wal` and `-shm` siblings present and no other connection open refuses `INIT_REFUSED`;
    - a recognised database without ledger row 31, one without the `repos` table, one without `schema_migrations`, and one without `tasks.repo_id` each refuse `INIT_BEHIND`;
    - a SQLite file whose only table was created and dropped, and a file holding a valid 16-byte header followed by truncated pages, each refuse `INIT_REFUSED`;
    - a current database in WAL mode that a second, idle connection holds open, so that its siblings exist, exits 0 with `outcome` `current`;
    - a current database switched to WAL mode and closed, so that it has no siblings, exits 0 with `outcome` `current` and gains none; as the positive control, a read-only open of the same file without `immutable=1`, through the same bundled SQLite, leaves `-wal` and `-shm` in the directory;
    - through a live symlink to a current database, `init` exits 0 with `outcome` `current`;
    - in-crate, step 5 given a device and inode that differ from the path's refuses `INIT_REFUSED`, and given the path's own pair proceeds.
- **R-9** A database SHALL be current when every table and column the base schema names exists under that name and the ledger holds a row for version 31. Nothing else SHALL change the answer: indexes, tables and columns the base schema does not name, other ledger rows and `sqlite_sequence` are ignored. An extra column on a base-schema table does not change the class. `init` (R-8) and `migrate` (R-17) mean the same thing by current.
  - Acceptance: a database `init` created is current; with ledger row 31 deleted, or with `repos` dropped, it is not; with an extra table and extra ledger rows added, it still is.
- **R-10** A missing path SHALL be created only by this sequence, with no fallback: create a temporary sibling in the target's directory named `.<target file name>.brain-init-<16 hex digits>`, opened create-exclusive and no-follow with mode `0600`; build the complete database there in rollback-journal mode and close it; publish by a hard link from the temporary path to the target, then unlink the temporary path. Every failure after the temporary file exists SHALL unlink it. Rollback-journal mode matters because the link carries only the main file, and a WAL build would leave siblings named after the temporary file.
  - **Known gap.** `init` fails on a filesystem without hard links, and killing it can leave its temporary file behind. It fails closed and names the path, no existing data is touched, and the next successful `init` lists the leftover (R-3).
  - Acceptance: the created file has mode `0600`; two `init` processes started together on one missing path, 50 times over, each time leave exactly one database file, which passes `PRAGMA integrity_check`; with the `link-eperm` seam and, separately, the `build-fail` seam, `init` exits 1 with `INIT_REFUSED` and neither the target nor the temporary file exists afterwards; after a successful `init`, no `.brain-init-` entry from that run remains.
- **R-11** When the link fails because the target exists, `init` SHALL unlink its temporary file and classify exactly once more, acting on that class (`current` exits 0; a refusal class refuses; `missing` again refuses with `INIT_REFUSED`). There SHALL be no third classification. Any other link error SHALL unlink the temporary file and refuse, naming the path.
  - Acceptance: in R-10's concurrent runs both processes exit 0, one `created` and one `current`; with the `link-eexist` seam on a missing path, `init` exits 1 with `INIT_REFUSED` within 5 seconds, the target is absent and the temporary file is unlinked.
- **R-12** `init` SHALL NOT delete, rename or write any file it did not create in the same run, temporary siblings left by an earlier run included. It SHALL NOT bring a behind database current.
  - Acceptance: after a run ended by `abort-before-link`, a second `init` exits 0 with `outcome` `created` and the first run's temporary file still exists; R-8's `INIT_BEHIND` cases leave the file's SHA-256 unchanged.
- **R-13** A database `init` creates SHALL meet R-16, have mode `0600`, and become WAL-mode on its first open by another command.
  - Acceptance: after `init`, `brain --db <it> task list` exits 0, and the file then reads `journal_mode` `wal` and `integrity_check` `ok`.
- **R-14** `init` SHALL refuse each of these with `INIT_REFUSED`, its `detail` containing the path, in both the compact and the `--json` form, with everything unchanged: a zero-length file, a SQLite file with one unrelated table, a SQLite file with `tasks` but no `projects`, a 100-byte text file, a directory, a FIFO (within 5 seconds) and a dangling symlink.
  - Acceptance: one test case per entry of that list.
- **R-15** `init` SHALL have its failure paths driven by one environment variable, `BRAIN_INIT_TEST_SEAM`, read by `init` only, with a closed value set:
  - `abort-before-link`: after the temporary file is built and closed, the process ends by `SIGABRT`, with no cleanup and no link;
  - `link-eperm`: the link step fails as with `EPERM`;
  - `link-eexist`: the link step fails as with `EEXIST` while the target stays absent;
  - `build-fail`: the build fails after the temporary file is created.

  Unset or empty means no seam. Seam handling SHALL be compiled only into builds with debug assertions; a release build SHALL NOT read the variable. The seam-bearing binary is `target/debug/brain`, built by `cargo build --locked`, which the integration tests also run; the release binary is the one `just release-files` builds (R-73). In a build that honours seams, any other value SHALL make `init` refuse with `INIT_REFUSED`, naming the variable, before creating anything. No value SHALL change a classification, the bytes published, or a success outcome.
  - **Known gap.** The `abort-before-link` seam ends `init` by `SIGABRT`, so on macOS each run of it writes a crash report to the user's `~/Library/Logs/DiagnosticReports`, which can push out real ones.
  - Acceptance: in the test build, each seam value drives the criterion that names it (for `abort-before-link`, the process ends by `SIGABRT`, the target is absent and the temporary file exists); `BRAIN_INIT_TEST_SEAM=other` on a missing path exits 1 with `INIT_REFUSED` and leaves the directory's entry list unchanged; every other command ignores the variable. `just release-files` runs the release binary it built once for each of the four values and one value outside the set, each in a fresh temporary directory on a missing path, and refuses unless every run exits 0 with `outcome` `created`. It tests the binary because `RUSTFLAGS` and user cargo configuration can turn debug assertions on without touching a tracked file.

### Group C: Schema, ledger and `migrate`

- **R-16** `migrations/base-schema.sql` SHALL be the whole starting schema, at version 31. `init` SHALL apply it and, in the same transaction, write exactly one ledger row, for version 31. The version SHALL be declared once in code.
  - Acceptance: the `sqlite_master` entries with non-NULL `sql` of a database `init` created equal the statements in `migrations/base-schema.sql`, text for text, the only extra entry allowed being SQLite's own `sqlite_sequence`; its ledger holds exactly one row, version 31; `brain migrate` on it exits 0 and changes nothing.
- **R-17** `brain migrate` SHALL classify the database as `init` does (R-8, R-9), SHALL never open it for writing, and SHALL write nothing. On a current database it SHALL exit 0 and report exactly three keys: `outcome` `current`, `schema_version` (the highest version in the ledger; `31` on a database `init` created) and `applied` `false`. On an older one it SHALL exit 1 with `INIT_BEHIND` and R-4's `detail`. On a file that is not a brain database, a directory or a file that cannot be read, it SHALL exit 1 with `INIT_REFUSED`; every `INIT_BEHIND` and `INIT_REFUSED` `detail` SHALL say that nothing was changed. A missing path is status 3 (R-19). Its errors go to stdout. brain has no step that brings a database up to version 31. The next migration is version 32.
  - Acceptance, with everything unchanged in each case: on a current database, and on one that also holds an extra table and extra ledger rows, `--json migrate` prints `{"outcome":"current","schema_version":31,"applied":false}` and exits 0; on a ledger that also holds version 32 it prints `schema_version` `32`; on a brain database without ledger row 31, one without a table the base schema names, and one without `schema_migrations`, it exits 1 with `INIT_BEHIND`; on a zero-length file, a text file and a SQLite file with one unrelated table, it exits 1 with `INIT_REFUSED`.

### Group D: Only `init` creates: status 3 (trust boundary)

- **R-18** Every command other than `init` SHALL open the database read-write without the create flag and SHALL never decode the resolved path as a URI. The resolved path is always a filesystem path; `:memory:` SHALL be opened as `./:memory:`. The bundled SQLite is compiled with `SQLITE_USE_URI`, so a name starting `file:` is parsed as a URI whatever the per-open flags; clearing `SQLITE_OPEN_URI` does not by itself meet this requirement.
  - Acceptance: `--db 'file:missing.db?mode=rwc'` in an empty directory exits 3 and the directory stays empty; `--db :memory:` in a directory with no such entry exits 3; no command but `init` creates a file at a missing path. In a directory holding a brain database in rollback-journal mode, stored under the literal relative name `file:x.db?nolock=1` and holding a task with a marker title, and a byte-identical copy of it named `twin.db`, `brain --db 'file:x.db?nolock=1' task list` and then `brain --db twin.db task list` each exit 0 and print the marker. After both runs the literal file is byte-equal to `twin.db`, and the directory holds exactly those two files.
- **R-19** Immediately after path resolution and before any other precondition (the session id, `[file].root`, the docs root, or any argument-dependent check), the command SHALL read the path with `symlink_metadata`, so that a caller sees a missing database whatever the session state. Only `NotFound` SHALL produce exit status 3 with code `DATABASE_NOT_FOUND`; a missing parent directory is `NotFound` and exits 3. Every other case SHALL exit 1 with code `CONNECTION_FAILED`, its `detail` naming the path and the operating-system error: any other `symlink_metadata` error (permission denied, a parent that is a regular file), a dangling symlink, a directory at the path, a file that cannot be opened (for `migrate`, the last three are `INIT_REFUSED`, R-17). An empty resolved path SHALL exit 1 with `CONFIG_ERROR` before `symlink_metadata` runs, its `detail` naming the source that supplied it. A help or version request (`--help`, `help`, `--version`) resolves no database path and SHALL exit 0 whatever the database state.
  - Acceptance: a dangling symlink, a directory at the path, a path inside a directory of mode `000` (as a non-root user; the case reports skipped under euid 0) and `--db <regular file>/x.db` each exit 1 with `CONNECTION_FAILED`, and the dangling symlink's target is not created; a path in a directory that does not exist exits 3. With `--db` naming a missing path, `brain --help`, `brain help task`, `brain task list --help` and `brain --version` each exit 0 with stderr empty and create nothing.
- **R-20** For every command other than `init`, a missing, unreadable or malformed `brain.toml` SHALL give `CONFIG_ERROR`, exit 1, on stdout, naming the configuration path, when the database path would come from it. Status 3 is only for a resolved database path with no directory entry.
  - Acceptance (`cmd/brain/tests/integration/db_path_resolution_test.rs` holds the path cases): with no `--db`, no `BRAIN_DB_PATH` and no `brain.toml`, `brain task list` exits 1 with `CONFIG_ERROR`, names `$HOME/.config/puck/brain.toml` on stdout, and creates no database in the working directory; with `brain.toml` naming a database, it exits 0; with no `brain.toml`, it exits 0 when `--db` names a database, and when `BRAIN_DB_PATH` does.
- **R-21** The status-3 error SHALL go to stdout, like every other error of a command other than `init`, with stderr empty, as the same error object in compact or `--json` form: `code` `DATABASE_NOT_FOUND`, `detail` naming the path and the string `brain init`; for a missing parent directory, `detail` names that directory as the one to create before `brain init`. Usage errors SHALL exit 2 whatever the database state.
  - Acceptance: with a missing path, stdout contains the path and `brain init` and stderr is empty; with `--json`, stdout is one JSON object whose `code` is `DATABASE_NOT_FOUND`; with a missing parent directory, stdout names that directory.
- **R-22** Exit status 3 SHALL be documented in `brain --help`'s after-help text, which lists statuses 0, 1, 2 and 3 with their meanings and names `DATABASE_NOT_FOUND`; in README.md's exit-status section; and in `## API Contract`.
  - Acceptance: `brain --help` prints one line for each of statuses 0 to 3, the line for 3 naming `DATABASE_NOT_FOUND`; README.md has a line for each of the four.
- **R-23** For each argv in the table below, run with `--db` naming a missing path in an existing directory, the command SHALL exit 3, print the path and `brain init` on stdout, leave stderr empty, and leave the directory's entry list unchanged, both with every other precondition met (HOME holds a `brain.toml` whose `[file].root` names an existing git repository; `CLAUDE_CODE_SESSION_ID` holds a value the session-id rule accepts) and with `CLAUDE_CODE_SESSION_ID` unset and no `[file].root`. The same SHALL hold with the path from `BRAIN_DB_PATH` and from `brain.toml`, and with `--json` the stdout object's `code` SHALL be `DATABASE_NOT_FOUND`. Only `DATABASE_NOT_FOUND` SHALL map to exit status 3.

| Top-level command | Argv (no fixture state) |
|---|---|
| `task` | `task list` |
| `activity` | `activity list` |
| `project` | `project list` |
| `repo` | `repo list` |
| `carrier` | `carrier root list` |
| `search` | `search x` |
| `file` | `file begin --message m` |
| `migrate` | `migrate` |

  - Acceptance: every row of the table, under both precondition states and all three path sources; an in-crate test enumerates the error-variant-to-exit-status mapping.

### Group E: Command surface

- **R-24** The top-level command names `brain --help` lists SHALL equal exactly `task`, `activity`, `project`, `repo`, `carrier`, `search`, `file`, `migrate` and `init`. The names are read by this rule: the first whitespace-delimited token of each line indented by exactly two spaces under the `Commands:` heading, up to the next heading, with deeper-indented and blank lines skipped and the `help` entry excluded. Every command SHALL have exactly the leaf verbs and flags the help snapshot (R-60) lists.
  - Acceptance: the listed names equal that set; a test walks the built binary's help tree for each command other than `init`, by R-60's rule, and its leaf-verb and flag sets equal the snapshot.
- **R-25** `task list --group <name or id>` SHALL list only the tasks that are members of that group, and `task get` SHALL print a task's groups. brain has no verb that writes `groups` or `task_groups`; the tables are part of the base schema.
  - Acceptance: a test seeds `groups` and `task_groups` by SQL and asserts: `task list --group <name>` lists only member tasks; `task list --group <id>` lists the same; a group with no members lists nothing and exits 0; an unresolvable group exits 1 with code `NOT_FOUND`; `--group` with `--tree` is a usage error, exit 2; `task get <member>` prints the group.
- **R-26** Every row of `## Acceptance invocation set`, run in order against a database `init` just created, with its fixture state applied, SHALL return its expected result: its exit status and the observable its row names.
  - Acceptance: an integration test (`cmd/brain/tests/integration/ais_test.rs`) runs the set in order and every row returns its expected result.
- **R-27** Each command's compact and `--json` output SHALL be treated as a contract its callers read. `--json` SHALL print the command's result unchanged; compact output is the same result as record lines or a tab-separated list, passed through R-3's sanitizer. The compact `migrate` record SHALL render exactly the keys `--json migrate` emits.
  - Acceptance: a task title holding control characters comes back unchanged from `--json task get`, and with each one replaced by a space from `task get`; a test compares the compact `migrate` record's keys with the `--json` object's.
- **R-60** The help snapshot, a fixture under `cmd/brain/tests/fixtures/`, SHALL list the leaf verbs of every command other than `init` (whose surface is R-1 to R-6) and each leaf's flags. A person edits it in the same change that alters a command. The built binary's help is compared with it by this rule: leaf verbs by R-24's rule applied to `<command> --help`, recursively; flags as the token starting `--` on each line under each leaf's `Options:` heading whose first non-blank character is `-`, so a line such as `-j, --json` yields `--json`.
  - Acceptance: `cmd/brain/tests/integration/help_tree_pin_test.rs` fails when a leaf verb or a flag is in the built binary's help and not in the snapshot, or the reverse.
- **R-54** brain SHALL NOT resolve its database path from any source other than `--db`, `BRAIN_DB_PATH` and `~/.config/puck/brain.toml`, and SHALL NOT add a fallback location. A fallback would let a command write to a database nobody meant.
  - Acceptance: with no `--db`, no `BRAIN_DB_PATH`, nothing at `$HOME/.config/puck/brain.toml`, and a valid `brain.toml` at `$HOME/.puck/brain.toml` and at `$XDG_CONFIG_HOME/puck/brain.toml` (with `XDG_CONFIG_HOME` set to a directory other than `$HOME/.config`), `brain task list` and `brain init` each exit 1 with `CONFIG_ERROR`.
- **R-56** No command other than `init` and `migrate` SHALL refuse an existing file for not being a brain database: it fails with whatever error its own query meets.
  - **Known gap.** A command pointed at another application's SQLite file opens it and can switch it to WAL mode. That takes a path naming the other application's database.
  - Acceptance: on a SQLite file holding one unrelated table, `brain --db <it> task list` exits 1 with code `DATABASE_ERROR`, and not with `DATABASE_NOT_FOUND`, `INIT_BEHIND` or `INIT_REFUSED`.

### Group F: Tests never reach a real database

- **R-30** No test SHALL read or write the database, docs root or configuration of the person running it.
  - **Scrub.** Every brain process a test under `cmd/brain/tests/` spawns SHALL go through one shared spawn helper, `cmd/brain/tests/integration/common/mod.rs`, which sets the child's HOME to a temporary directory and removes `BRAIN_DB_PATH` and `BRAIN_DOCS_ROOT` from the child's environment unless the test sets them to a temporary path. The scrub acts on the child's environment, never the test process's own (which `scripts/check-test-process-globals.py` forbids). One exception, by path: `cmd/brain/tests/integration/db_path_resolution_test.rs`, which sets HOME and sets or removes `BRAIN_DB_PATH` at each of its spawns.
  - **Spawn guard.** `scripts/check-spawn-guard.py` SHALL fail when any other file under `cmd/brain/tests/` names a way to find the brain binary, spawns a program outside its allowlist, or runs git in a way that can launch another program.
  - **Black-box suite.** The hand-run black-box suite is the test target `cmd/brain/tests/blackbox/main.rs`, every test `#[ignore]`, spawning only through the shared helper, and run only by `python3 scripts/check-test-sentinels.py --black-box`, never by a bare `cargo test`.
  - **Sentinel check.** `just check`'s test step SHALL run through `scripts/check-test-sentinels.py`. The script first runs the spawn guard's own test and the spawn guard. It then builds `target/debug/brain`; creates, in a fresh temporary directory, two sentinel databases with that binary's `brain init` and a sentinel directory; and runs `cargo test --workspace --locked` with `BRAIN_DB_PATH` naming the first database, `BRAIN_DOCS_ROOT` naming the directory, and HOME holding a `brain.toml` that names the second database, with `CARGO_HOME` and `RUSTUP_HOME` naming the existing toolchain install. It records the SHA-256 of each sentinel file and of its `-wal`, `-shm` and `-journal` siblings, and the sentinel directory's entry list, before the run, and fails, naming the sentinel, when any changed afterwards. Its black-box mode runs the black-box tests under the same sentinels and check.
  - **Positive controls.** Before the suite, under fresh sentinels, the script runs two `#[ignore]` tests by name that bypass the scrub on purpose, one reaching the first database through `BRAIN_DB_PATH` and one reaching the second through HOME's `brain.toml`. It requires its check to report each changed sentinel, and fails if it does not. Each refuses to spawn anything when the variables only the script sets are missing or disagree.
  - **Known gap.** The spawn guard is a pattern match over source text. It misses rare Rust spellings of a reference to the binary (a turbofish, `<Command>::new`, whitespace around `::`, a function pointer, an alias declared in another file, `#[path]` or `include!`); git launching brain through a git configuration or a script under `hooks/` that a test writes, or through a git command returned from a helper function; and arguments passed through a variable. The sentinel check, which does not read source, is the backstop for all of them.
  - Acceptance:
    - the spawn guard fails on a seeded file under `cmd/brain/tests/integration/` that calls `Command::cargo_bin("brain")`, and on one under `cmd/brain/tests/blackbox/` that uses `CARGO_BIN_EXE_brain`, and passes without them;
    - a test reads the shared helper's command environment without spawning and finds HOME a temporary directory and `BRAIN_DB_PATH` and `BRAIN_DOCS_ROOT` removed;
    - with the helper's scrub removed and a test that writes through the helper with no `--db`, the sentinel step fails naming the first sentinel; with the scrub in place, the same test leaves every sentinel unchanged;
    - with a positive control's write removed, the step fails; a control run with `BRAIN_SENTINEL_DB` unset fails, and a decoy database named by `BRAIN_DB_PATH` is unchanged.

### Group G: Carrier dates

- **R-31** The date in a carrier file's name SHALL be the local calendar date in the system time zone, computed by one function from an instant to the date string (`libs/brain-core/carrier_file.rs`, `carrier_date_string`). `TZ` names the zone when it is set and resolves; a `TZ` that does not resolve falls back to the host's own zone, not to UTC.
  - **Known gap.** The time-zone library, `jiff`, builds its zoneinfo database from `TZDIR` on first use and walks it, reading directory entries only. A large tree under `TZDIR` can make a carrier command slow or grow its memory, and a FIFO, or a symlink to an endless device, at the resolved zone name can hang it or exhaust its memory, because the zone read is uncapped. `TZ` naming a path reaches the same read.
  - Acceptance: a test calls the function for one fixed instant 30 minutes after UTC midnight under `TZ=UTC`, `TZ=America/Toronto` and `TZ=Not/AZone`; another calls it for one instant under two zones whose dates differ and gets two dates. Each zone is set in a child process's environment.

### Group H: Gates and repository rules

- **R-32** `just check` SHALL be the gate anyone can run and SHALL NOT run `puck`; `just ci` SHALL be the gate run before landing, except for a documentation-only change, which runs the checks CLAUDE.md's Merge posture names.
  - **`just check`** runs, in order: 1. the format check; 2. `cargo clippy` over the whole workspace under `-D warnings`; 3. the tests, under R-30's sentinel check; 4. `cargo deny check`; 5. the process-globals check over `cmd/brain/tests`, with a floor on the number of files it finds; 6. that check's own test; 7. `scripts/test-ci-wiring.py`; 8. the hook test suites, without their install check; 9. `cargo build`; 10. `verify-smoke`; 11. `disclosure-check` (R-69). Every `cargo clippy`, `cargo test`, `cargo build` and `cargo run` it runs takes `--locked`. It has one parameter, empty by default, which it passes to step 11.
  - **`just ci`** runs, in order: `scripts/test-ci-wiring.py`; `just check` with `--require-terms` as that parameter; `puck floor check`; the hook-installation check (`scripts/check-hooks-installed.sh`); and the `dist/` publish, which puts the files `just release-files` makes (R-73) in `dist/` for the puck plugin to package, and only on a clean `main` in the primary checkout.
  - **`verify-smoke`** asserts the status-3 refusal on a missing database first, then builds its database with `brain init` and runs `migrate`, `task create` and `task get` on it.
  - **The hook-installation check** passes only when `git config --get core.hooksPath` exits 0 and prints `.githooks` or the primary checkout's absolute `.githooks`, and `pre-commit` and `commit-msg` are executable there. An unset value and any git error fail it.
  - Acceptance: `just check` exits 0 in a fresh clone on macOS on Apple silicon with an empty HOME, `RUSTUP_HOME` and `CARGO_HOME` naming a toolchain install, only README.md's prerequisites and the system directories on `PATH`, `DISCLOSURE_TERMS` unset and no `puck`; `scripts/test-ci-wiring.py` pins the bodies of `check`, `ci`, `verify-smoke` and `release-files` and fails on any change to them; with HEAD holding a file `disclosure-check` reports, `just ci` exits non-zero and names it; with `core.hooksPath` unset, or with the git configuration unparseable, `just ci` exits non-zero and names the hook-installation check.
- **R-33** README.md's prerequisites list SHALL carry the exact versions of `just` and `cargo-deny`, each once, as a line consisting of `- ` followed by a backticked string equal to the first line the tool prints for `just --version` or `cargo deny --version`.
  - Acceptance: with the listed versions installed, each tool's printed first line equals exactly one README.md list line's backticked string.
- **R-49** README.md SHALL say in its first 20 lines that brain is meant to work with puck and isn't a standalone tracker. Its section headed "Getting started", whose name other tools point at, SHALL hold shell blocks that build brain, create the git repository `[file].root` names, with a commit on `main` made under a repository-local git identity, write both `[database].path` and `[file].root` into `brain.toml`, and run `brain init`. README.md SHALL say that the `brain file` commands need `CLAUDE_CODE_SESSION_ID`.
  - Acceptance: the blocks, run in order in one shell from the root of a fresh clone with an empty HOME, each exit 0; afterwards the `brain.toml` they wrote names a `[file].root` for which `git -C <it> rev-parse --verify refs/heads/main` succeeds.
- **R-51** CLAUDE.md SHALL state the same `--min-files` value the justfile passes to the process-globals check, and SHALL record this repository's departures from Rust, each with its reason.
  - Acceptance: `scripts/test-ci-wiring.py` fails when the two values differ; CLAUDE.md names `.githooks/`, `scripts/check-hooks-installed.sh`, `scripts/check-release-tag.sh`, `scripts/check-test-sentinels.py` and `scripts/check-spawn-guard.py` as departures.
- **R-62** CLAUDE.md SHALL hold, as a whole line, `Dispatched agents never push, add a remote, or open or merge a pull request. Once the gate is green, the lead pushes the branch, opens the pull request and merges it (the puck:merge skill, GitHub case); no force-push and no direct push to main.`.
  - Acceptance: `scripts/test-ci-wiring.py` fails when the line is missing or is only part of a longer line.
- **R-70** `.github/workflows/ci.yml` SHALL run `just check`, and not `just ci`, on pull requests, on pushes to `main` and on a weekly schedule, on Linux and macOS, with `contents: read` permission and no secrets. It SHALL install `just` and `cargo-deny` at the versions README.md lists, each verified by checksum, and SHALL pin every action by full commit SHA.
  - Acceptance: a pull request shows `check (ubuntu-latest)` and `check (macos-latest)`, and each is red when `just check` exits non-zero.

### Group I: Secret hooks and the disclosure check

- **R-35** `.githooks/` SHALL hold a regex secret check: the pattern table (`.githooks/secret-patterns.sh`), a pre-commit check over the added lines of the staged diff, a commit-msg check over the message, a guard on the hooks' file modes (git silently skips a hook that is not executable), a check of `core.hooksPath`, and their test suites. The only exemption SHALL be AWS's documentation example key. A refusal SHALL name the pattern and SHALL NOT print the matched text. An error in either hook's own work SHALL exit non-zero: the table absent, unreadable, or refused (empty, or holding a line that is not a name, one TAB and a pattern, such as a comment, a blank line or stray whitespace); the staged-diff or message-file read failing; a pattern failing to compile (an engine error status is a failure, never "no match").
  - **Known gap.** The hooks are a best-effort local layer: `--no-verify`, a conflict-free merge, a rebase or an unset `core.hooksPath` skips them. SECURITY.md lists the cases and the credential classes the table does not cover.
  - Acceptance: a staged added line, and a commit message, matching any table pattern makes `git commit` exit non-zero, naming the pattern and not printing the match; a hook tracked at mode 100644 fails the mode guard; the test suites pass without the install check. Seeded cases each exit non-zero: for the pre-commit hook, the table removed, a comments-only table, an unreadable table, one malformed pattern, and a failing staged-diff read; for the commit-msg hook, the table removed, one malformed pattern, and an unreadable message file.
- **R-36** `just install-hooks` SHALL set `core.hooksPath` to `.githooks` and read the value back. Nothing under `.githooks/` SHALL name another private project or a path on anyone's machine.
  - Acceptance: after `just install-hooks` in a fresh clone, `git config --get core.hooksPath` prints `.githooks`.
- **R-69** `disclosure-check` (`cmd/disclosure-check/main.rs`) SHALL report private text in HEAD's committed tree. It SHALL be a workspace member left out of the root `Cargo.toml`'s `default-members`, so a plain `cargo build` and an install of `brain` compile neither it nor its `regex` dependency.
  - **Input.** With no path arguments it reads the blob of every file in HEAD's committed tree of the repository it runs in, a symlink's blob (mode 120000, the target string) included, and every path name `git ls-tree -r -z --full-tree --name-only HEAD` lists, so a run from a subdirectory still reads the whole tree; with path arguments it reads those files' bytes, and the argument strings as path names. It matches each against two forms held in its source, F-1, the macOS home root, and F-2, its dash-encoded form, and against every class of the terms file `DISCLOSURE_TERMS` names. The forms and their seeds are written from fragments, so the source holds no instance.
  - **The terms file.** Private, kept outside every repository and never committed. Its lines have the form `class<TAB>regex<TAB>seed[<TAB>seed …]`; lines starting `#` and blank lines are skipped.
  - **Matching.** The unit is a file's whole text, `^` and `$` match at each line boundary, and a hit is reported at the line where the match starts. Terms classes match case-insensitively and Unicode-aware; the two forms match case-sensitively. A file that is not valid UTF-8, binary included, is decoded with each invalid sequence replaced by U+FFFD, matched and counted, never skipped. The engine is the `regex` crate, which has no look-around and does not backtrack.
  - **Controls.** Before matching, each form SHALL match its seed, and each terms class SHALL match each of its seeds and each seed's upper-case and title-case form (as Python's `str.upper()` and `str.title()` give them).
  - **Counts.** Every run that does not refuse SHALL print one line on stderr, `classes: <N>, files: <M>, non-utf8: <K>`: the terms classes loaded, the files read and the files decoded lossily. It never prints a term.
  - **Exit statuses and output.** 0: no hit. 1: one or more hits, each printed on stdout as `<path>:<line> form F-<n>` or `<path>:<line> terms <terms-file line number>`, and a hit in a path name as `<path>:path form F-<n>` or `<path>:path terms <n>`. Every printed path SHALL have each match of every class replaced by `[#]`, so no output line holds a matched text or a term. 2: a refusal, for any of: a control that fails; `DISCLOSURE_TERMS` naming a file that is absent, unreadable, malformed or not valid UTF-8; a terms file from which zero classes load; a class whose regex does not compile; a terms line repeating an earlier line's class name; zero files read; a path argument that does not exist or cannot be read; a git error.
  - **Refusal messages.** A refusal message SHALL NOT hold any text of a terms-file line, comment lines included, or any matched text in a path name. A refusal about one terms-file line (a class whose control fails, a regex that does not compile, a malformed line, a repeated class name) holds `terms line <n>`, the line's 1-based number; a refusal about a form holds `form <id>`; the others name neither.
  - **Without the terms file.** With `DISCLOSURE_TERMS` unset and no `--require-terms`, it runs the forms only, prints `terms: SKIPPED, DISCLOSURE_TERMS unset` on stderr, and exits on the forms' result, so `just check` works for someone who has no terms file. With `--require-terms` and `DISCLOSURE_TERMS` unset, it exits 2.
  - Acceptance, as `cargo test` tests on fixture repositories built in temporary directories, every instance built from fragments:
    - hits: one per form and per class, with the matched text in no output line; an upper-case instance of a lower-case class, and a non-ASCII letter's other case; a match across a line break, reported at its first line; a file that is not valid UTF-8, with `non-utf8: 1`; a path name, with the instance masked; a committed symlink's target string, the path it names absent; and files whose names hold a non-ASCII letter and `"`, both counted in `files:`;
    - run from a subdirectory with instances only outside it, the check exits 1 and prints the same lines, compared sorted, as a run from the root;
    - an instance present only in the working tree produces no hit; committed, it does;
    - each refusal listed above exits 2, with nothing from the terms file or the matched path in stdout or stderr and with stderr not empty; the four about a terms-file line hold `terms line 3` when line 3 is the broken one;
    - a clean fixture of three files and a terms file of two classes prints `classes: 2, files: 3, non-utf8: 0`; with `DISCLOSURE_TERMS` unset it exits 0 and prints `terms: SKIPPED`, and with `--require-terms` it exits 2;
    - `cargo tree --locked -p brain --prefix none` prints no line starting `regex v`, and the same command with `-p disclosure-check` prints one.

### Group J: Releases

- **R-71** A release SHALL be one version `X.Y.Z`, the version in `Cargo.toml`, published on GitHub under the tag `vX.Y.Z` with exactly these files, besides the source archives GitHub adds to every release:
  - `brain-aarch64-apple-darwin`: the program, for Macs with Apple silicon. It is a bare file, not an archive, so the file that is checksummed is the file that runs. A download has no execute bit; whoever installs it sets one.
  - `brain_bin.cdx.json`: the program's software bill of materials (SBOM), in CycloneDX form.
  - `SHA256SUMS`: one line for each of the other two, in the form `shasum -a 256 -c` reads. It catches a damaged download. It does not prove where the files came from, since anyone able to replace the program could replace it too.
  - Acceptance: the release lists exactly those three names; with them downloaded to an empty directory, `shasum -a 256 -c SHA256SUMS` exits 0 and reports two files `OK`; `file` calls the program a Mach-O arm64 executable; after `chmod +x`, its `--version` prints `brain X.Y.Z (<sha>)`, where `<sha>` begins the id of the commit the tag names.
- **R-72** Pushing a tag whose name starts with `v` SHALL start `.github/workflows/release.yml`, the only workflow that publishes. Before anything is built, `scripts/check-release-tag.sh` SHALL refuse the tag, saying why, unless all of these hold: the tag has the form `vX.Y.Z`; `X.Y.Z` is the version in `Cargo.toml`; the commit is on `main`; and `.github/workflows/ci.yml` succeeded on that commit. For the last it SHALL confirm on the run GitHub returns that the workflow, the commit id, the event (`push`), the branch (`main`) and the conclusion (`success`) are the ones asked for. It reads the run's overall conclusion, not a list of job names, so a job added there later counts too. Any error SHALL be a refusal. The tag name SHALL reach scripts through the environment, never as part of the script's text.
  - **Known gap.** GitHub runs the workflow as it stands in the tagged commit, or in the branch started by hand (R-77). These checks, and the pin in R-74, stop a mistake, not someone who can push and edits the workflow there.
  - Acceptance: `scripts/test-ci-wiring.py` runs the script in scratch repositories with a stand-in `gh`. It exits 0 when all four hold, and non-zero, naming the reason, for each one that does not; for a `ci.yml` run that is missing, unfinished, cancelled or failed; for a green run of another workflow, another branch or another commit, or one started by a pull request or the schedule; and for a `git` or `gh` that fails.
- **R-73** `just release-files <directory>` SHALL build the release binary and its SBOM from HEAD into a directory that does not exist yet, and SHALL refuse a working tree with uncommitted changes. The binary is built with `--locked`; the SBOM step runs after that build, since `cargo-cyclonedx` has no such flag, and the recipe SHALL refuse if `Cargo.lock` or any tracked file has changed by the end. It SHALL exit non-zero unless the binary in that directory ignores the test seam (R-15), names HEAD's commit in `--version` and passes `verify-smoke` (R-32), and the SBOM is a CycloneDX document for `brain`. The release workflow and `just ci`'s `dist/` publish SHALL both call it, so one recipe says what a good release binary is.
  - The `dist/` publish is temporary. It stays while puck packages brain from `dist/`; once puck packages a release instead, the publish is removed and this recipe stays.
  - Acceptance: in a fresh clone on Apple silicon it exits 0 and the directory holds exactly `brain` and `brain_bin.cdx.json`; it exits non-zero, building nothing, when the directory exists and when a tracked file is changed; with debug assertions turned on through `RUSTFLAGS` it exits non-zero and names the seam variable.
- **R-74** The release workflow SHALL have two jobs, so that no code from this repository or from a dependency ever runs with permission to publish.
  - **`build`** has `contents: read` and `actions: read`, and runs on an Apple silicon runner whose label names a macOS version. It checks the tag, runs `cargo deny check`, since the result in `ci.yml` may be old, and `just release-files`, gives the program its release name, writes `SHA256SUMS` and hands the three files over. Only the checkout and the tag check receive the run's token, and the checkout does not keep it.
  - **`publish`** needs `build`, runs only when the event is a push and the ref is a tag, and has `contents: write` and `actions: read`. It checks out nothing, runs no action and no file from this repository or the handover, and uses only tools already on the runner.
  - The workflow SHALL use no secret other than the run's token, and SHALL restore no cache. Its only actions are `actions/checkout` and `actions/upload-artifact`, which passes files from one job to the next, each pinned by full commit SHA. Every tool it downloads itself SHALL be checked against a checksum in the workflow; the Rust toolchain comes through `rustup`, which does its own checking.
  - Acceptance: `scripts/test-ci-wiring.py` pins the whole text of `release.yml` and of `ci.yml` (R-70), and fails on any change to either and on any other file in `.github/workflows/`. This is proved on copies with a third workflow file added, and with, in `release.yml`, the tag check removed, `publish`'s `needs` removed, its event condition removed, and a write permission added to `build`.
- **R-75** `publish` SHALL take the tag and commit from GitHub's run context, not from `build`, and any error SHALL stop it. In order, it refuses unless the handover holds exactly R-71's three files, `SHA256SUMS` names exactly the other two and both match; refuses unless the tag still names the commit; refuses unless a successful listing of releases, drafts included, shows none for the tag; creates a draft with every file, passing no target commit; publishes the draft in a separate call; and reads back that the release is immutable and the tag still names the commit.
  - These refusals are written in the workflow itself, because `publish` runs no repository file. R-74's pin keeps their text; they are checked by reading it, and no test runs them.
  - GitHub's release immutability, a repository setting, is what keeps the files unchanged. It covers only releases published while it is on: their files cannot be changed or deleted, their tag cannot be moved or deleted, and the tag name cannot be used again even if the release is deleted. A draft has no such protection.
  - A published release SHALL NOT be deleted; a bad one is followed by a higher number. The one exception is a release that reads back as not immutable: it is deleted. In every case a published number SHALL NOT be used again.
  - Acceptance: for a published release, `gh release view vX.Y.Z --json isImmutable` reports `true`, and `gh release verify-asset vX.Y.Z brain-aarch64-apple-darwin` exits 0 on the downloaded program.
- **R-76** A run that stops before the draft is published SHALL leave no published release; a draft can remain. The run's files can still be downloaded from the run by signed-in GitHub users, and are kept at least 30 days so that `publish` can be re-run. Recovery depends on the fault:
  - **Outside the commit** (no Mac runner free, a GitHub error, or a cancelled or red `ci.yml` run whose log shows the fault was GitHub's): clear it, delete any draft, and re-run the failed job.
  - **In the commit or the tag** (the workflow, a script, the recipe, a red `ci.yml` run with a cause in the code, the wrong commit): fix it on `main`, delete any draft and the unpublished tag, and tag the right commit with the same number. The maintainer's go is given again, because it names the commit.
  - **Only the read-back failed, after publishing:** the lead repeats it by hand: the two commands in R-75's acceptance, and the commit the tag on GitHub resolves to (an annotated tag followed to its commit) compared with the commit the go named. The job is not re-run.
  - Outside R-75's exception, only a release GitHub reports as a draft SHALL be deleted, and never with an option that also deletes the tag.
  - Acceptance: the draft exercise in `## First real run` is seen to do what it says.
- **R-77** The release workflow SHALL also start by hand, on any branch, as a rehearsal that runs `build` and never `publish`. On `main` it runs the tag check too, on `v` followed by the version in `Cargo.toml` and on HEAD; on another branch, and only there, the tag check is skipped. A manual start on a tag is refused. A rehearsal does not prove `publish` or immutability.
  - Acceptance: a rehearsal on `main` ends green with the tag check run and `publish` skipped; its artifact holds the three files, which pass R-71's checksum and `--version` checks; and the repository has no new release, draft or tag.
- **R-78** Three documents SHALL cover releases:
  - README.md, outside "Getting started" (R-49): how to download a release, check it and run it, and which Macs it is for. Its prerequisites name the exact version of `cargo-cyclonedx`, the SBOM generator, as needed only for `just release-files`; the workflow uses the same version.
  - SECURITY.md: only the newest release and `main` are supported, and a fix comes as a new release.
  - CLAUDE.md, a short section headed "Releasing", in this order: the maintainer's go, naming the version and the commit; the lead confirms that `gh api repos/{owner}/{repo}/immutable-releases` reports immutability on; the lead pushes the tag; the lead confirms that a run started.
  - Acceptance: README.md's commands, run in order in an empty directory on an Apple silicon Mac, end with `brain --version` printing the release's version; SECURITY.md no longer says there are no released versions; CLAUDE.md's section holds the four steps in order.

## Acceptance invocation set

**Fixture state FX-1.** HOME is an empty temporary directory holding `.config/puck/brain.toml` with `[database].path` naming a file in an existing directory and `[file].root` naming a git repository D with one commit on `main` and a repository-local `user.name` and `user.email` (brain commits there, and HOME holds no git identity); `BRAIN_DB_PATH` and `BRAIN_DOCS_ROOT` are unset; `CLAUDE_CODE_SESSION_ID` holds a value the session-id rule accepts (non-empty, no `/`, no `..`, no whitespace); a separate git repository G with one commit exists under HOME and is the working directory for every row; `brain init` has exited 0 with `outcome` `created`. Rows run in order; "after" names the rows whose effects a row needs. `<P>`, `<T1>` and `<T2>` are the ids the named rows printed (the `project_id` and `task_id` lines of their compact output). "Contains" means the row's stdout contains the string.

| Row | Argv | Needs | Expected result |
|---|---|---|---|
| AIS-1 | `project create --name ais-proj --path G` | FX-1 | exit 0; prints a `project_id` |
| AIS-2 | `repo add --name ais-repo --path G --project <P>` | after AIS-1 | exit 0; prints a `repo_id` |
| AIS-3 | `--json project resolve --cwd G` | after AIS-2 | exit 0; contains `ais-proj` |
| AIS-4 | `--json repo list` | after AIS-2 | exit 0; contains `ais-repo` |
| AIS-5 | `task create --title ais-task-1` | FX-1 | exit 0; prints a `task_id` |
| AIS-6 | `task create --title ais-task-2 --project-id <P> --priority high --repo ais-repo` | after AIS-2 | exit 0; prints a `task_id` |
| AIS-7 | `task get <T1>` | after AIS-5 | exit 0; contains `ais-task-1` |
| AIS-8 | `--json task list --status open --project-id <P> --priority high` | after AIS-6 | exit 0; contains `ais-task-2`, not `ais-task-1` |
| AIS-9 | `task update <T2> --status in_progress` | after AIS-6 | exit 0 |
| AIS-10 | `--json task list --status in_progress --repo ais-repo` | after AIS-9 | exit 0; contains `ais-task-2` |
| AIS-11 | `--json activity log --actor A --action retro-run --target-type task --target-id <T1> --summary ais-sum-1` | after AIS-5 | exit 0 |
| AIS-12 | `activity log --actor A --action note --task-id <T1> --summary ais-sum-2` | after AIS-5 | exit 0 |
| AIS-13 | `--json activity list --actor A --target-type task --limit 5` | after AIS-11 | exit 0; contains `retro-run` |
| AIS-14 | `activity list --task-id <T1>` | after AIS-12 | exit 0; contains `ais-sum-2` |
| AIS-15 | `search ais-task-1 --tasks-only` | after AIS-5 | exit 0; contains `ais-task-1` |
| AIS-16 | `search ais-task-1 --docs-only` | FX-1 | exit 0 |
| AIS-17 | `search ais-task-1` | after AIS-5 | exit 0; contains `ais-task-1` |
| AIS-18 | `file begin --message m1` | FX-1 | exit 0 |
| AIS-19 | `file add a.md --file <a file holding text ais-x1>` | after AIS-18 | exit 0 |
| AIS-20 | `file add b.md --file <a file holding text ais-x2>` | after AIS-19 | exit 0 |
| AIS-21 | `file end` | after AIS-20 | exit 0; D's `main` then holds `a.md` and `b.md` |
| AIS-22 | `file begin --message m2` | after AIS-21 | exit 0 |
| AIS-23 | `file update a.md --file <a file holding text ais-x3>` | after AIS-22 | exit 0 |
| AIS-24 | `file delete b.md` | after AIS-23 | exit 0 |
| AIS-25 | `file end` | after AIS-24 | exit 0; D's `main` then holds `a.md` with `ais-x3` and no `b.md` |
| AIS-26 | `--json carrier root register --cwd G --session-id <CLAUDE_CODE_SESSION_ID>` | after AIS-2 | exit 0 |
| AIS-27 | `--json carrier root show` | after AIS-2 | exit 0; contains `ais-repo` |
| AIS-28 | `carrier write --file <a file holding text ais-c1>` | after AIS-26, AIS-25 | exit 0 |
| AIS-29 | `--json carrier get` | after AIS-28 | exit 0; contains `ais-c1` |
| AIS-30 | `--json carrier list` | after AIS-28 | exit 0; lists one carrier |
| AIS-31 | `--json migrate` | FX-1 | exit 0; prints `{"outcome":"current","schema_version":31,"applied":false}` |

These leaves are part of the surface (R-24) and are left out of this set: `project list`, `project update`, `repo show`, `repo update`, `repo remove`, `carrier root list`, `file abort`, `task list --tree`, `task list --group` (R-25) and `search --docs-root`.

## Out of Scope

- **Upgrading a database from before version 31.** `migrate` refuses it (R-17).
- **Refusing foreign databases** in commands other than `init` and `migrate` (R-56, known gap).
- **Use without puck.** Callers other than puck get no compatibility promise.
- **Release files for anything but Macs with Apple silicon.** Elsewhere brain is built from source. The program's file name carries the platform, so another one can be added beside it.
- **Homebrew, crates.io and automatic updates.**
- **Apple signing and notarization, and GitHub build provenance** (`## Release threat model`, known gaps).
- **Platforms other than macOS on Apple silicon and x86-64 Linux**, for `just check`.
- **A reliability target.** None is stated, because nothing collects the exit statuses callers see.

## Scenarios

### Scenario: fresh install
**Given** an empty HOME with `brain.toml` naming a database path in an existing directory and no file at that path
**When** `brain --json init` runs
**Then** it exits 0, stdout is one JSON object with `outcome` `created`, `path` the absolute database path and `stale_temp` an empty array, stderr is empty, and the file has mode `0600`

### Scenario: second init
**Given** the database the previous scenario created
**When** `brain init` runs again
**Then** it exits 0 with `outcome` `current`, and every table's schema and row count, the file's SHA-256 and the directory's entry list are unchanged

### Scenario: declined setup
**Given** no `brain.toml` and no `--db` or `BRAIN_DB_PATH`
**When** a hook runs `brain --json task list`
**Then** it exits 1 with `code` `CONFIG_ERROR` on stdout, not status 3

### Scenario: configured but missing database
**Given** `brain.toml` names a database path with no directory entry and has no `[file]` section, and `CLAUDE_CODE_SESSION_ID` is unset
**When** a hook runs `brain --json carrier get`
**Then** it exits 3, stdout holds `code` `DATABASE_NOT_FOUND` with the path and `brain init` in `detail`, stderr is empty, and no file is created

### Scenario: behind database
**Given** a brain database whose `schema_migrations` lacks version 31
**When** `brain init` runs
**Then** it exits 1, stderr holds `code` `INIT_BEHIND` and says that the database is older than this brain supports and to run `brain --db <new path> init`, stdout is empty, and the file and its siblings are unchanged

### Scenario: migrate on a current database
**Given** a database `brain init` created
**When** `brain --json migrate` runs
**Then** it exits 0, prints `outcome` `current`, `schema_version` `31` and `applied` `false`, and writes nothing

### Scenario: migrate on an older database
**Given** a brain database whose `schema_migrations` lacks version 31
**When** `brain --json migrate` runs
**Then** it exits 1, stdout holds `code` `INIT_BEHIND`, and nothing is written

### Scenario: foreign file
**Given** another application's SQLite file in WAL mode at the path, with `-wal` and `-shm` present
**When** `brain init` runs
**Then** it exits 1 with `INIT_REFUSED`, and the SHA-256 of all three files and the directory's entry list are unchanged

### Scenario: killed init
**Given** the test build, `BRAIN_INIT_TEST_SEAM=abort-before-link`, and a missing path
**When** `init` runs, and then runs again without the seam
**Then** the first run ends by `SIGABRT`, the target does not exist and its temporary sibling does; the second run exits 0 with `outcome` `created`, run with `--json`, lists the sibling in `stale_temp`, and the sibling still exists

### Scenario: concurrent init
**Given** a missing path
**When** two `init` processes start together
**Then** both exit 0, one reports `created` and the other `current`, and the one file passes `PRAGMA integrity_check`

### Scenario: the disclosure check refuses in `just ci` without its terms file
**Given** a clone of this repository with `DISCLOSURE_TERMS` unset
**When** `just ci` runs
**Then** `just check`'s disclosure step exits 2, `just ci` exits non-zero and its output names `disclosure-check`; and `just check` run alone in the same clone runs the forms, prints `terms: SKIPPED` on stderr, and does not fail on that step

### Scenario: credential in the staged diff
**Given** `core.hooksPath` set to `.githooks` and a staged added line matching a table pattern
**When** `git commit` runs
**Then** it exits non-zero, names the pattern, and does not print the matched text

## Data Model

**Entity: base schema**: `migrations/base-schema.sql`, version 31. It is the column-level definition; this spec does not restate it. Its tables: `tasks`, `projects`, `repos`, `groups`, `task_groups`, `activity_log`, `carrier_roots`, `carrier_session_bindings`, `brain_file_transactions`, `schema_migrations`.

**Entity: ledger**: `schema_migrations`, one row per schema version. `init` writes one row, version 31. Another ledger row or table in an existing database is ignored and left alone (R-9, R-17). The next migration is version 32.

**Files `init` creates.** The database at the target path (mode `0600`) and, transiently, one temporary sibling `.<target file name>.brain-init-<16 hex digits>` (mode `0600`) that is unlinked before `init` exits, except after an abnormal termination.

## API Contract

brain has no network endpoints; its contract is the command line. The normative text is R-1 to R-6 and R-18 to R-23 for brain, and R-69 for the disclosure check; this table summarises brain's.

| Exit status | Meaning | Stream | Codes |
|---|---|---|---|
| 0 | success | stdout | none |
| 1 | any failure or refusal | stdout for every command except `init`; stderr for `init` | the error's own code, `CONNECTION_FAILED` for the non-`NotFound` cases of R-19, `INIT_BEHIND` and `INIT_REFUSED` for `migrate` (R-17); for `init` exactly `INIT_BEHIND`, `INIT_REFUSED`, `CONFIG_ERROR` |
| 2 | usage error | the argument parser's default | none |
| 3 | resolved database path has no directory entry, decided before any other precondition (never `init`) | stdout | `DATABASE_NOT_FOUND` |

On a database with no `carrier_session_bindings` table, `carrier write`, and `carrier root register` with `--session-id`, exit 1 with code `CARRIER_BINDINGS_TABLE_MISSING` and the `detail` ``the database is older than this brain supports: it has no carrier_session_bindings table; nothing was written. To start a new database, run `brain --db <new path> init` ``.

## Constraints

- **WAL fixtures.** A normal close removes `-wal` and `-shm`, so a fixture that needs a WAL file with both siblings and no open connection copies the three files while a second connection holds the database open.

## Release threat model

A released program runs with all the rights of the person who runs puck. The boundary runs from this repository, through GitHub's build machine and releases page, to the download. GitHub itself is trusted: it runs the build, stores the files and enforces immutability.

| Actor | What they could do | What stops or limits it |
|---|---|---|
| The maintainer's own slip, and a mis-driven agent (write) | Release the wrong commit or an untested one; change a published file | The tag check (R-72), the checks on the built program (R-73) and immutability (R-75). A green commit on `main` with the right version passes even if it is not the one meant, which is why the go names the commit (R-78) |
| Publishers of the crates and tools brain is built from, the two GitHub actions included (RISK-0008) | Run code during the build that publishes something; put harmful code in the program | The build cannot publish (R-74). For harmful code, the committed `Cargo.lock`, `cargo deny` and checksums on tools catch only a changed file or a known advisory |
| Passive readers and harvesters (read) | Read private paths or secrets out of the released files | The files are built on GitHub's machine and carry its paths, not a person's; the build is given no secret but a read-only token |
| An outsider who gets the maintainer's GitHub account, or any credential with write access to this repository (RISK-0007) | Publish a release of their own; put code on `main` that ships in the next genuine one | The account's own sign-in protection, which nothing here can check, limits only a takeover of the account, not a stolen token or key. The files of a published release cannot change (R-75). puck takes only the version and checksum its own repository names, within the limits below |

**Known gaps.** The maintainer accepted these on 2026-12-28. A RISK id names an entry in `docs/src/adrs/RISK-REGISTER.md`.

- **The maintainer's go is a rule, not a control.** Agents here can act with the maintainer's login, so GitHub cannot tell the two apart. A tag ruleset was rejected for that reason, and because immutability already locks a published tag.
- **Anyone who can push here can publish a release by hand**, or through an edited workflow, without any of these checks.
- **puck's pin has limits.** It helps only if the stolen credential cannot also write puck's repository. Whoever sets the pin takes the checksum from the release itself, so a release that was bad from the start is pinned as it is. Someone who follows README.md has no pin.
- **Harmful code in a dependency or tool that has no advisory yet is not detected**, and would ship in a genuine release.
- **Bad code on `main` that nobody notices ships too**, whether an intruder or a slip put it there. The release is genuine, so it passes every check here and puck's pin.
- **Nothing proves how the program was built.** GitHub's automatic record of an immutable release covers its files, tag and commit, not the build. Build provenance is left out because nobody would verify it yet, and it needs another action and more permissions. Parked: it is raised at the review of RISK-0007, the outsider above.
- **The title and notes of a published release can still be edited**, and no check reads them.
- **The program is not signed by Apple.** macOS blocks a copy downloaded with a web browser until its user allows it.
- **It is tested on one macOS version**, the one `build` runs on.
- **Deleting a whole release is forbidden (R-75), not prevented.** puck's download would then fail, so the loss would be noticed.
- **An old release keeps its flaws.** A fix reaches a puck user only through a new release and a new pin in puck.

## First real run

First a rehearsal on `main` (R-77), once the workflow has landed there, since GitHub offers the manual start only then. Then release 0.1.0, attended, with the maintainer's go and immutability confirmed on (R-78). Before its tag is pushed, an empty draft release is made under `v0.1.0`; `publish` is seen to fail, naming the draft and leaving it as it was; the draft is deleted and the job re-run, and the release then appears with all its files (R-76). The channel has done its job when puck builds and passes its own gate with brain taken from that release, on a machine with no copy of this repository. The `dist/` publish stays on until then.

## Decision levels

For the release work (Group J). Level 3: recommend and wait for the maintainer's approval. Level 4: act and tell the maintainer at once. Level 5: act and report with the finished work.

| Decision | Level | Answer or default |
|---|---|---|
| Publishing any release | 3 | Each needs the maintainer's go, naming the version and the commit |
| Turning on release immutability | 3 | On, before 0.1.0 |
| The fourth actor and the known gaps in `## Release threat model` | 3 | Both signed as written |
| The next version number | 4 | Raise the last part; raise the middle part when a command, flag, exit status or the schema version changes |
| Deleting an unpublished tag, or a release that reads back as not immutable | 4 | As R-75 and R-76 say |
| Removing the `dist/` publish | 4 | Once puck packages a release (R-73) |
| Deleting a draft and re-running a job | 5 | As R-76 says |
| Release notes wording, time limits, artifact retention above 30 days | 5 | Builder's choice |
