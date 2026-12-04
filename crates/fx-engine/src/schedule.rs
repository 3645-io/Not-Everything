//! When a network folder is rescanned (runs 6.1 and 6.2).
//!
//! The Mac isn't told about changes other devices make on a share, so each
//! network folder is rescanned on a [`Schedule`], Everything's model: every
//! N hours, every day at a set time, or only when the user asks (Rescan
//! Now). The default is every day at 04:00 ([`Schedule::DEFAULT`]).
//!
//! [`decide`] says what to do about one folder now, from its schedule,
//! its last scan and the conditions ([`Conditions`]):
//!
//! * A rescan is due once the schedule's next time after the last
//!   finished scan ([`Schedule::next_due`]) has come. Only one is ever
//!   owed, however many times were missed.
//! * Missed while the Mac slept: the time has passed by the time the Mac
//!   wakes, so the rescan runs then.
//! * Missed while the share was away: it runs when the share is next
//!   mounted ([`Decision::WhenMounted`]). A share that comes back when no
//!   rescan is due is not rescanned.
//! * On a network macOS marks as expensive (such as a phone's hotspot) a
//!   scheduled rescan waits for another network
//!   ([`Decision::WhenNotExpensive`]); Rescan Now still runs.
//! * After a rescan that failed (the share stopped answering, or went away
//!   mid-walk), the next try waits [`RETRY_AFTER_FAILURE`], unless the user
//!   asks.
//!
//! Time is wall-clock time, read from a [`Clock`] each time, never a
//! monotonic timer: a timer set before the Mac sleeps doesn't count the
//! sleep, so whoever waits on [`Decision::At`] should look again at least
//! every [`MAX_WAIT`] and when the Mac wakes. Tests use [`FakeClock`].

use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};

/// Seconds since the Unix epoch, UTC.
pub type UnixTime = i64;

/// How long to wait before trying again after a rescan that failed.
pub const RETRY_AFTER_FAILURE: i64 = 30 * 60;

/// The longest a caller waiting on [`Decision::At`] should sleep before
/// looking again: a monotonic timer doesn't count the time the Mac sleeps.
pub const MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Common intervals, in hours, for [`Schedule::Every`]. Settings offers 1,
/// 2, 6 and 12 (`fx-ui-macos`'s `network_folder::EVERY_HOURS`).
pub const EVERY_HOURS_CHOICES: [u32; 6] = [1, 2, 4, 6, 12, 24];

/// The longest interval [`Schedule::every`] accepts: a week.
pub const MAX_EVERY_HOURS: u32 = 7 * 24;

/// When a network folder is rescanned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Schedule {
    /// Every `hours` hours, counted from the last finished scan.
    Every {
        /// The interval, 1 to [`MAX_EVERY_HOURS`].
        hours: u32,
    },
    /// Every day at a local time.
    Daily {
        /// 0 to 23.
        hour: u8,
        /// 0 to 59.
        minute: u8,
    },
    /// Only when the user asks (Rescan Now).
    Manual,
}

impl Default for Schedule {
    fn default() -> Schedule {
        Schedule::DEFAULT
    }
}

impl Schedule {
    /// A new folder's schedule: every day at 04:00.
    pub const DEFAULT: Schedule = Schedule::Daily { hour: 4, minute: 0 };

    /// Every `hours` hours, clamped to 1 to [`MAX_EVERY_HOURS`].
    #[must_use]
    pub fn every(hours: u32) -> Schedule {
        Schedule::Every {
            hours: hours.clamp(1, MAX_EVERY_HOURS),
        }
    }

    /// Every day at `hour:minute` local time, clamped to 23:59.
    #[must_use]
    pub fn daily(hour: u8, minute: u8) -> Schedule {
        Schedule::Daily {
            hour: hour.min(23),
            minute: minute.min(59),
        }
    }

    /// When the next rescan is due after a scan that started at
    /// `last_scan`: `last_scan` plus the interval, or the first time of
    /// day strictly after it (in local time, from `clock`). A folder never
    /// scanned is due at once ([`UnixTime::MIN`]); `None` for
    /// [`Schedule::Manual`].
    #[must_use]
    pub fn next_due(&self, last_scan: Option<UnixTime>, clock: &dyn Clock) -> Option<UnixTime> {
        let last = match (self, last_scan) {
            (Schedule::Manual, _) => return None,
            (_, None) => return Some(UnixTime::MIN),
            (_, Some(last)) => last,
        };
        Some(match *self {
            Schedule::Every { hours } => {
                let hours = i64::from(hours.clamp(1, MAX_EVERY_HOURS));
                last.saturating_add(hours * 3600)
            }
            Schedule::Daily { hour, minute } => {
                let time_of_day = i64::from(hour.min(23)) * 3600 + i64::from(minute.min(59)) * 60;
                next_time_of_day(last, time_of_day, clock)
            }
            Schedule::Manual => return None,
        })
    }
}

/// The first instant strictly after `after` whose local time of day is
/// `time_of_day` seconds past midnight. Each candidate day's local time is
/// turned into UTC with the offset at that time, so a daylight-saving
/// change between `after` and the candidate is followed.
fn next_time_of_day(after: UnixTime, time_of_day: i64, clock: &dyn Clock) -> UnixTime {
    const DAY: i64 = 24 * 3600;
    let local_day = (after + i64::from(clock.utc_offset(after))).div_euclid(DAY);
    // Today's time may have passed; tomorrow's can't have. A day more
    // covers a time skipped by a daylight-saving change.
    for day in local_day..local_day + 3 {
        let local = day * DAY + time_of_day;
        let guess = local - i64::from(clock.utc_offset(local));
        let utc = local - i64::from(clock.utc_offset(guess));
        if utc > after {
            return utc;
        }
    }
    after + DAY
}

/// What [`decide`] needs to know about one folder's scans.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanTimes {
    /// When its last finished scan started; `None` if it never finished
    /// one.
    pub last_scan: Option<UnixTime>,
    /// When its last failed scan ended (not answering, or the share went
    /// away mid-walk), if one failed since the last finished one.
    pub last_failure: Option<UnixTime>,
    /// The user asked for a rescan (Rescan Now, Rescan All Now, the menu)
    /// that hasn't run yet.
    pub requested: bool,
}

/// The conditions a rescan runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Conditions {
    /// The time now.
    pub now: UnixTime,
    /// The folder's share is mounted.
    pub mounted: bool,
    /// macOS marks the network the Mac uses now as expensive.
    pub expensive: bool,
}

/// What to do about one folder now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Rescan it now.
    RunNow,
    /// Nothing until this time.
    At(UnixTime),
    /// A rescan is owed, to run when the share is mounted.
    WhenMounted,
    /// A scheduled rescan is owed, to run on a network that isn't
    /// expensive.
    WhenNotExpensive,
    /// Nothing until the user asks ([`Schedule::Manual`]).
    Never,
}

/// What to do about a folder on `schedule` with `times`, in `now`'s
/// conditions. See the module docs.
#[must_use]
pub fn decide(
    schedule: &Schedule,
    times: &ScanTimes,
    now: &Conditions,
    clock: &dyn Clock,
) -> Decision {
    let next = schedule.next_due(times.last_scan, clock);
    let due = next.is_some_and(|t| t <= now.now);
    if !now.mounted {
        return if times.requested || due {
            Decision::WhenMounted
        } else {
            next.map_or(Decision::Never, Decision::At)
        };
    }
    if times.requested {
        return Decision::RunNow;
    }
    let Some(next) = next else {
        return Decision::Never;
    };
    if !due {
        return Decision::At(next);
    }
    // A try that failed since: wait before the next one.
    if let Some(failed) = times.last_failure {
        let retry = failed.saturating_add(RETRY_AFTER_FAILURE);
        if retry > now.now {
            return Decision::At(retry);
        }
    }
    if now.expensive {
        return Decision::WhenNotExpensive;
    }
    Decision::RunNow
}

/// Wall-clock time and the local time zone.
pub trait Clock: Send + Sync {
    /// The time now.
    fn now(&self) -> UnixTime;
    /// The local time zone's offset east of UTC at `at`, in seconds.
    fn utc_offset(&self, at: UnixTime) -> i32;
}

/// The system's clock and time zone.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> UnixTime {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
    }

    fn utc_offset(&self, at: UnixTime) -> i32 {
        crate::query::local_utc_offset(at)
    }
}

/// A clock for tests: it says the time it is set to, in a time zone with a
/// fixed offset, or one that changes its offset at a given time (daylight
/// saving).
#[derive(Debug, Default)]
pub struct FakeClock {
    now: AtomicI64,
    offset: AtomicI32,
    /// `(at, offset)`: from `at` on, the offset is this one.
    change: std::sync::Mutex<Option<(UnixTime, i32)>>,
}

impl FakeClock {
    /// A clock at `now` in a zone `offset` seconds east of UTC.
    #[must_use]
    pub fn new(now: UnixTime, offset: i32) -> FakeClock {
        FakeClock {
            now: AtomicI64::new(now),
            offset: AtomicI32::new(offset),
            change: std::sync::Mutex::new(None),
        }
    }

    /// Sets the time.
    pub fn set(&self, now: UnixTime) {
        self.now.store(now, Ordering::Relaxed);
    }

    /// Moves the time on by `secs`.
    pub fn advance(&self, secs: i64) {
        self.now.fetch_add(secs, Ordering::Relaxed);
    }

    /// From `at` on, the zone's offset is `offset` (a daylight-saving
    /// change).
    pub fn change_offset_at(&self, at: UnixTime, offset: i32) {
        if let Ok(mut change) = self.change.lock() {
            *change = Some((at, offset));
        }
    }
}

impl Clock for FakeClock {
    fn now(&self) -> UnixTime {
        self.now.load(Ordering::Relaxed)
    }

    fn utc_offset(&self, at: UnixTime) -> i32 {
        let change = self.change.lock().ok().and_then(|c| *c);
        match change {
            Some((from, offset)) if at >= from => offset,
            _ => self.offset.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3600;
    const DAY: i64 = 24 * HOUR;
    /// Dubai, 4 hours east of UTC, no daylight saving.
    const DUBAI: i32 = 4 * 3600;
    /// 2026-12-02 00:00 in Dubai (2026-12-01 20:00 UTC).
    const DEC_2: UnixTime = 1_796_169_600 - 4 * HOUR;

    fn at(day: i64, hour: i64, minute: i64) -> UnixTime {
        DEC_2 + day * DAY + hour * HOUR + minute * 60
    }

    fn mounted(now: UnixTime) -> Conditions {
        Conditions {
            now,
            mounted: true,
            expensive: false,
        }
    }

    fn scanned(at: UnixTime) -> ScanTimes {
        ScanTimes {
            last_scan: Some(at),
            ..ScanTimes::default()
        }
    }

    #[test]
    fn the_fixed_day_is_midnight_in_dubai() {
        let clock = FakeClock::new(DEC_2, DUBAI);
        assert_eq!((DEC_2 + i64::from(clock.utc_offset(DEC_2))) % DAY, 0);
    }

    #[test]
    fn the_default_is_daily_at_four() {
        assert_eq!(Schedule::default(), Schedule::Daily { hour: 4, minute: 0 });
        assert_eq!(Schedule::DEFAULT, Schedule::daily(4, 0));
    }

    #[test]
    fn values_are_clamped() {
        assert_eq!(Schedule::every(0), Schedule::Every { hours: 1 });
        assert_eq!(
            Schedule::every(10_000),
            Schedule::Every {
                hours: MAX_EVERY_HOURS
            }
        );
        assert_eq!(
            Schedule::daily(31, 99),
            Schedule::Daily {
                hour: 23,
                minute: 59
            }
        );
    }

    #[test]
    fn an_interval_counts_from_the_last_scan() {
        let clock = FakeClock::new(at(0, 10, 0), DUBAI);
        for hours in EVERY_HOURS_CHOICES {
            let s = Schedule::every(hours);
            assert_eq!(
                s.next_due(Some(at(0, 10, 0)), &clock),
                Some(at(0, 10, 0) + i64::from(hours) * HOUR)
            );
        }
        let six = Schedule::every(6);
        let times = scanned(at(0, 10, 0));
        assert_eq!(
            decide(&six, &times, &mounted(at(0, 15, 59)), &clock),
            Decision::At(at(0, 16, 0))
        );
        assert_eq!(
            decide(&six, &times, &mounted(at(0, 16, 0)), &clock),
            Decision::RunNow
        );
    }

    #[test]
    fn daily_runs_at_the_first_time_of_day_after_the_last_scan() {
        let clock = FakeClock::new(at(0, 0, 0), DUBAI);
        let four = Schedule::DEFAULT;
        // Scanned at 05:00: tomorrow 04:00. At 03:00: today 04:00.
        assert_eq!(four.next_due(Some(at(0, 5, 0)), &clock), Some(at(1, 4, 0)));
        assert_eq!(four.next_due(Some(at(0, 3, 0)), &clock), Some(at(0, 4, 0)));
        // A scan at exactly 04:00 is today's.
        assert_eq!(four.next_due(Some(at(0, 4, 0)), &clock), Some(at(1, 4, 0)));
        let late = Schedule::daily(23, 30);
        assert_eq!(
            late.next_due(Some(at(0, 23, 45)), &clock),
            Some(at(1, 23, 30))
        );
    }

    #[test]
    fn daily_follows_the_local_time_zone() {
        // A zone 5 hours west of UTC: 04:00 there is 09:00 UTC.
        let new_york = -5 * 3600;
        let clock = FakeClock::new(0, new_york);
        let next = Schedule::DEFAULT
            .next_due(Some(1_796_000_000), &clock)
            .expect("a time");
        assert_eq!((next + i64::from(new_york)).rem_euclid(DAY), 4 * HOUR);
        assert!(next > 1_796_000_000 && next - 1_796_000_000 <= DAY);
    }

    #[test]
    fn daily_keeps_its_local_time_across_a_daylight_saving_change() {
        // The offset goes from +1 h to +2 h at 01:00 UTC on day 1.
        let clock = FakeClock::new(0, 3600);
        let day1 = 1_798_761_600; // a midnight UTC
        clock.change_offset_at(day1 + HOUR, 2 * 3600);
        let next = Schedule::DEFAULT
            .next_due(Some(day1 - 2 * HOUR), &clock)
            .expect("a time");
        // 04:00 at +2 h is 02:00 UTC.
        assert_eq!(next, day1 + 2 * HOUR);
    }

    #[test]
    fn a_folder_never_scanned_is_due_at_once() {
        let clock = FakeClock::new(at(0, 12, 0), DUBAI);
        assert_eq!(
            Schedule::DEFAULT.next_due(None, &clock),
            Some(UnixTime::MIN)
        );
        assert_eq!(
            decide(
                &Schedule::DEFAULT,
                &ScanTimes::default(),
                &mounted(at(0, 12, 0)),
                &clock
            ),
            Decision::RunNow
        );
    }

    #[test]
    fn missed_while_asleep_runs_once_on_waking() {
        let clock = FakeClock::new(at(0, 4, 0), DUBAI);
        let times = scanned(at(0, 4, 0));
        // Asleep from day 0 23:00 to day 3 09:00: three 04:00s missed.
        assert_eq!(
            decide(&Schedule::DEFAULT, &times, &mounted(at(0, 23, 0)), &clock),
            Decision::At(at(1, 4, 0))
        );
        clock.set(at(3, 9, 0));
        assert_eq!(
            decide(&Schedule::DEFAULT, &times, &mounted(at(3, 9, 0)), &clock),
            Decision::RunNow
        );
        // One rescan is owed, not three: after it, the next is tomorrow.
        let after = scanned(at(3, 9, 0));
        assert_eq!(
            decide(&Schedule::DEFAULT, &after, &mounted(at(3, 9, 5)), &clock),
            Decision::At(at(4, 4, 0))
        );
    }

    #[test]
    fn missed_while_the_share_was_away_runs_when_it_returns() {
        let clock = FakeClock::new(at(1, 4, 0), DUBAI);
        let times = scanned(at(0, 4, 0));
        let away = Conditions {
            now: at(1, 4, 0),
            mounted: false,
            expensive: false,
        };
        assert_eq!(
            decide(&Schedule::DEFAULT, &times, &away, &clock),
            Decision::WhenMounted
        );
        // Back at 10:00: the catch-up rescan runs.
        assert_eq!(
            decide(&Schedule::DEFAULT, &times, &mounted(at(1, 10, 0)), &clock),
            Decision::RunNow
        );
        // A daily schedule keeps its time of day after a catch-up.
        assert_eq!(
            Schedule::DEFAULT.next_due(Some(at(1, 10, 0)), &clock),
            Some(at(2, 4, 0))
        );
    }

    #[test]
    fn a_share_that_returns_with_nothing_due_is_not_rescanned() {
        let clock = FakeClock::new(at(0, 10, 0), DUBAI);
        let times = scanned(at(0, 4, 0));
        let away = Conditions {
            now: at(0, 9, 0),
            mounted: false,
            expensive: false,
        };
        assert_eq!(
            decide(&Schedule::DEFAULT, &times, &away, &clock),
            Decision::At(at(1, 4, 0))
        );
        assert_eq!(
            decide(&Schedule::DEFAULT, &times, &mounted(at(0, 10, 0)), &clock),
            Decision::At(at(1, 4, 0))
        );
    }

    #[test]
    fn an_expensive_network_holds_a_scheduled_rescan_but_not_rescan_now() {
        let clock = FakeClock::new(at(1, 5, 0), DUBAI);
        let hotspot = Conditions {
            now: at(1, 5, 0),
            mounted: true,
            expensive: true,
        };
        let times = scanned(at(0, 4, 0));
        assert_eq!(
            decide(&Schedule::DEFAULT, &times, &hotspot, &clock),
            Decision::WhenNotExpensive
        );
        // Back on the home network: it runs.
        assert_eq!(
            decide(&Schedule::DEFAULT, &times, &mounted(at(1, 7, 0)), &clock),
            Decision::RunNow
        );
        // Rescan Now runs on the hotspot.
        let asked = ScanTimes {
            requested: true,
            ..times
        };
        assert_eq!(
            decide(&Schedule::DEFAULT, &asked, &hotspot, &clock),
            Decision::RunNow
        );
        // Nothing due: the hotspot changes nothing.
        let fresh = scanned(at(1, 4, 30));
        assert_eq!(
            decide(&Schedule::DEFAULT, &fresh, &hotspot, &clock),
            Decision::At(at(2, 4, 0))
        );
    }

    #[test]
    fn manual_runs_only_when_asked() {
        let clock = FakeClock::new(at(9, 0, 0), DUBAI);
        let times = scanned(at(0, 4, 0));
        assert_eq!(Schedule::Manual.next_due(times.last_scan, &clock), None);
        assert_eq!(
            decide(&Schedule::Manual, &times, &mounted(at(9, 0, 0)), &clock),
            Decision::Never
        );
        let asked = ScanTimes {
            requested: true,
            ..times
        };
        assert_eq!(
            decide(&Schedule::Manual, &asked, &mounted(at(9, 0, 0)), &clock),
            Decision::RunNow
        );
        // Asked while the share is away: when it is back.
        let away = Conditions {
            now: at(9, 0, 0),
            mounted: false,
            expensive: false,
        };
        assert_eq!(
            decide(&Schedule::Manual, &asked, &away, &clock),
            Decision::WhenMounted
        );
    }

    #[test]
    fn a_failed_rescan_waits_before_trying_again() {
        let clock = FakeClock::new(at(1, 4, 0), DUBAI);
        let failed = ScanTimes {
            last_scan: Some(at(0, 4, 0)),
            last_failure: Some(at(1, 4, 1)),
            requested: false,
        };
        assert_eq!(
            decide(&Schedule::DEFAULT, &failed, &mounted(at(1, 4, 2)), &clock),
            Decision::At(at(1, 4, 1) + RETRY_AFTER_FAILURE)
        );
        assert_eq!(
            decide(
                &Schedule::DEFAULT,
                &failed,
                &mounted(at(1, 4, 1) + RETRY_AFTER_FAILURE),
                &clock
            ),
            Decision::RunNow
        );
        // The user can ask at once.
        let asked = ScanTimes {
            requested: true,
            ..failed
        };
        assert_eq!(
            decide(&Schedule::DEFAULT, &asked, &mounted(at(1, 4, 2)), &clock),
            Decision::RunNow
        );
    }

    #[test]
    fn the_system_clock_reads_the_time() {
        let now = SystemClock.now();
        assert!(now > 1_790_000_000, "{now}");
        assert!(SystemClock.utc_offset(now).abs() <= 26 * 3600);
    }
}
