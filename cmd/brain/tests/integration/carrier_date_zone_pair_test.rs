//! A zone pair that straddles the date line for one instant (R-31):
//! the carrier date must follow the zone the process was given.
//!
//! Why a pair and not a recorded date per zone: a `TZ` name the date library
//! cannot look up falls back to the host's own zone, so a single zone's
//! assertion passes on any host whose zone happens to share that date (the
//! seam test's Toronto line does on a host whose own zone shares that date).
//! Only two zones whose dates DIFFER cannot both be satisfied by one fallback zone, so this
//! fails on every host if the zone is ignored. No literal is recorded per
//! zone.
//!
//! Limit: the pair catches the zone being ignored for every lookup (both
//! children would print one date). It cannot catch a single zone's lookup
//! failing on a host whose date equals that zone's correct date, and it does
//! not pin direction on its own; the seam test's Toronto literal pins
//! direction.
//!
//! Same re-execution pattern as `carrier_date_seam_test.rs`: each zone is set
//! on a child process's environment, never in this process (the
//! process-globals check forbids it), the child reports the `TZ` it saw next
//! to the date, and a process is a child only when the marker equals its own
//! parent's PID.

use brain_core::carrier_file::carrier_date_string;
use std::process::Command;

/// 2026-07-15T00:30:00Z: the 14th in Toronto (EDT, UTC-4), the 15th in Tokyo
/// (JST, UTC+9).
const INSTANT: i64 = 1_784_075_400;
const CHILD_MARKER: &str = "BRAIN_CARRIER_DATE_ZONE_PAIR_CHILD";
const REPORT_PREFIX: &str = "CARRIER-DATE-ZONE-PAIR";
const TEST_PATH: &str =
    "carrier_date_zone_pair_test::two_zones_a_date_apart_report_different_dates";

/// Re-execute this test binary for this one test with `TZ` set to `tz`.
/// Returns the date the child reported, `Err` unless the child ran and saw
/// exactly the zone it was given. (A helper outside `#[test]` may not panic
/// or index, so it returns a `Result`.)
fn child_date(tz: &str) -> Result<String, String> {
    let mut cmd = Command::new(std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?);
    cmd.args(["--exact", TEST_PATH, "--nocapture", "--test-threads=1"])
        .env(CHILD_MARKER, std::process::id().to_string())
        .env("TZ", tz);
    let out = cmd.output().map_err(|e| format!("spawn child: {e}"))?;
    if !out.status.success() {
        return Err(format!("child under TZ={tz:?} failed: {out:?}"));
    }
    let stdout = String::from_utf8(out.stdout).map_err(|e| format!("child stdout: {e}"))?;
    let reports: Vec<&str> = stdout
        .lines()
        .filter_map(|l| l.split_once(REPORT_PREFIX))
        .map(|(_, rest)| rest)
        .collect();
    let prefix = format!(" tz={tz} date=");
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
fn two_zones_a_date_apart_report_different_dates() {
    if is_child() {
        let tz = std::env::var("TZ").unwrap_or_else(|_| "<unset>".to_owned());
        let date = carrier_date_string(INSTANT).unwrap_or_else(|| "<none>".to_owned());
        println!("{REPORT_PREFIX} tz={tz} date={date}");
        return;
    }

    // Given the instant 00:30 UTC on the 15th, When the seam runs in a child
    // under Toronto and another under Tokyo, Then each child reports its own
    // zone, each date is the 14th or the 15th, and the two dates differ.
    let toronto = child_date("America/Toronto").expect("Toronto child ran");
    let tokyo = child_date("Asia/Tokyo").expect("Tokyo child ran");
    for date in [&toronto, &tokyo] {
        assert!(
            ["2026-07-14", "2026-07-15"].contains(&date.as_str()),
            "reported {date:?}, not one of the two possible dates"
        );
    }
    // Limit: see the module doc. This fails only if the zone is ignored for
    // every lookup; direction is pinned by the seam test's Toronto literal.
    assert_ne!(toronto, tokyo);
}
