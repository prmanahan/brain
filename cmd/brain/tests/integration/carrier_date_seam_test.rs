//! Characterization of the carrier-date seam (R-31): the date string
//! for one fixed instant, 30 minutes after UTC midnight, under three zones
//! and with no `TZ` at all.
//!
//! The literal strings below are recorded from the implementation, not
//! predicted, and this file names no date-library type (the instant is
//! seconds since the Unix epoch), so a change of date library runs it
//! unchanged.
//!
//! Each zone is set on a child process's environment (`Command::env` /
//! `env_remove`), never in this process, which `scripts/check-test-process-globals.py`
//! forbids for this merged binary. The same test binary is re-executed for
//! this one test with `CHILD_MARKER` set to the parent's PID; the child
//! reports the `TZ` it saw next to the date, and the parent asserts that
//! whole line, so a child that never ran, or ran under another zone, fails.
//! A process is a child only when the marker equals its own parent's PID, so
//! a marker inherited from an outer environment cannot turn the parent into
//! a child that asserts nothing.

use brain_core::carrier_file::carrier_date_string;
use std::process::Command;

/// 2026-07-15T00:30:00Z. Toronto is on EDT (UTC-4) then, so its local
/// calendar date is still the 14th.
const INSTANT: i64 = 1_784_075_400;
const CHILD_MARKER: &str = "BRAIN_CARRIER_DATE_SEAM_CHILD";
const REPORT_PREFIX: &str = "CARRIER-DATE-SEAM";
const TEST_PATH: &str =
    "carrier_date_seam_test::carrier_date_for_an_instant_just_after_utc_midnight_per_zone";

/// Re-execute this test binary for this one test, with `TZ` set to `tz`, or
/// removed when `None`. Returns the date the child reported, `Err` unless
/// the child ran and saw exactly the zone it was given. (Returns a `Result`
/// because a helper outside `#[test]` may not panic or index; the test
/// unwraps it.)
fn child_date(tz: Option<&str>) -> Result<String, String> {
    let mut cmd = Command::new(std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?);
    cmd.args(["--exact", TEST_PATH, "--nocapture", "--test-threads=1"])
        .env(CHILD_MARKER, std::process::id().to_string());
    match tz {
        Some(tz) => cmd.env("TZ", tz),
        None => cmd.env_remove("TZ"),
    };
    let out = cmd.output().map_err(|e| format!("spawn child: {e}"))?;
    if !out.status.success() {
        return Err(format!("child under TZ={tz:?} failed: {out:?}"));
    }
    let stdout = String::from_utf8(out.stdout).map_err(|e| format!("child stdout: {e}"))?;
    // The harness prints "test <name> ... " before the child's own line.
    let reports: Vec<&str> = stdout
        .lines()
        .filter_map(|l| l.split_once(REPORT_PREFIX))
        .map(|(_, rest)| rest)
        .collect();
    let prefix = format!(" tz={} date=", tz.unwrap_or("<unset>"));
    match reports.as_slice() {
        [one] => one
            .strip_prefix(&prefix)
            .map(str::to_owned)
            .ok_or_else(|| format!("child under TZ={tz:?} reported {one:?}")),
        _ => Err(format!("child under TZ={tz:?}; stdout: {stdout}")),
    }
}

/// True only in a process the parent half of this test spawned: the marker
/// parses as a PID and equals this process's actual parent.
fn is_child() -> bool {
    std::env::var(CHILD_MARKER)
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .is_some_and(|pid| pid == std::os::unix::process::parent_id())
}

#[test]
fn carrier_date_for_an_instant_just_after_utc_midnight_per_zone() {
    if is_child() {
        let tz = std::env::var("TZ").unwrap_or_else(|_| "<unset>".to_owned());
        let date = carrier_date_string(INSTANT).unwrap_or_else(|| "<none>".to_owned());
        println!("{REPORT_PREFIX} tz={tz} date={date}");
        return;
    }

    // Given the instant 00:30 UTC, When the seam runs in a child under each
    // zone, Then it reports that zone and that zone's local calendar date.
    assert_eq!(child_date(Some("UTC")), Ok("2026-07-15".to_owned()));
    assert_eq!(
        child_date(Some("America/Toronto")),
        Ok("2026-07-14".to_owned())
    );

    // An unresolvable zone behaves like no zone at all. Measured on a host
    // west of UTC: the TZ-removed child and the
    // `Not/AZone` child both printed 2026-07-14. The string is NOT pinned,
    // because it depends on the host's own zone (reasoned, not measured: a
    // host at or east of UTC would read 2026-07-15); the characterized
    // behaviour is the equality.
    //
    // Limit of the equality: it separates "falls back to UTC" from "falls back
    // to the system zone" only on hosts west of UTC-00:30, where the system
    // zone's date at this instant (07-14) differs from UTC's (07-15). The
    // recording host is one. The range check below keeps a child that printed
    // `<none>` (or any non-date) from satisfying the equality with itself.
    let unset = child_date(None).expect("TZ-removed child ran");
    assert!(
        ["2026-07-14", "2026-07-15"].contains(&unset.as_str()),
        "TZ-removed child reported {unset:?}, not one of the two possible dates"
    );
    assert_eq!(child_date(Some("Not/AZone")), Ok(unset));
}
