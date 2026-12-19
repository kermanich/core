//! Times of a schedule: minute, hour, day, month, weekday.
//!
//! Compared with Kubernetes 1218fe6f, pkg/controller/cronjob/utils.go:100 (mostRecentScheduleTime):
//! only the latest missed start counts, as there. It is found by going backwards day by day instead
//! of estimating how many were missed. A time that the clock skips runs right after the gap, and
//! one that it repeats runs once.
use jiff::{Timestamp, civil::Date, tz::TimeZone};

#[derive(Clone, Debug)]
pub struct Cron {
    minutes: Vec<i8>,
    hours: Vec<i8>,
    days: Vec<i8>,
    months: Vec<i8>,
    weekdays: Vec<i8>,
    /// When both the day and the weekday are limited, either of them is enough.
    either: bool,
    /// With a `*` or a step in the hour field the schedule follows elapsed time.
    elapsed: bool,
    zone: TimeZone,
}
fn part(text: &str, low: i8, high: i8, names: &[&str]) -> Option<Vec<i8>> {
    let number = |s: &str| {
        let by_name = names.iter().position(|n| n.eq_ignore_ascii_case(s)).map(|i| i as i8 + low);
        by_name.or_else(|| s.parse().ok()).filter(|n| (low..=high).contains(n))
    };
    let mut out = Vec::new();
    for item in text.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((r, s)) => (r, s.parse::<usize>().ok().filter(|s| *s > 0)?),
            None => (item, 1),
        };
        let (from, to) = match range.split_once('-') {
            _ if range == "*" => (low, high),
            Some((a, b)) => (number(a)?, number(b)?),
            None if item.contains('/') => (number(range)?, high),
            None => (number(range)?, number(range)?),
        };
        if from > to {
            return None;
        }
        out.extend((from..=to).step_by(step));
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}
const MONTHS: [&str; 12] =
    ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

impl Cron {
    pub fn parse(text: &str, zone: &str) -> Result<Cron, String> {
        let p: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = p[..] else {
            return Err("needs five parts: minute, hour, day, month, weekday".into());
        };
        let bad = |what: &str| format!("the {what} is not valid");
        let zone = match zone {
            "UTC" | "Etc/UTC" => TimeZone::UTC,
            z => TimeZone::get(z).map_err(|_| format!("the time zone {z} is not known"))?,
        };
        let mut weekdays = part(weekday, 0, 7, &DAYS).ok_or_else(|| bad("weekday"))?;
        if weekdays.contains(&7) {
            weekdays.insert(0, 0);
        }
        let c = Cron {
            minutes: part(minute, 0, 59, &[]).ok_or_else(|| bad("minute"))?,
            hours: part(hour, 0, 23, &[]).ok_or_else(|| bad("hour"))?,
            days: part(day, 1, 31, &[]).ok_or_else(|| bad("day"))?,
            months: part(month, 1, 12, &MONTHS).ok_or_else(|| bad("month"))?,
            weekdays,
            either: !day.starts_with('*') && !weekday.starts_with('*'),
            elapsed: hour.contains(['*', '/']),
            zone,
        };
        // 1 January 2024: a leap year follows at once, so every date that exists is found.
        c.next(1_704_067_200_000).map(|_| c).ok_or_else(|| "this date never comes".into())
    }
    fn on(&self, d: Date) -> bool {
        let day = self.days.contains(&d.day());
        let week = self.weekdays.contains(&d.weekday().to_sunday_zero_offset());
        self.months.contains(&d.month()) && if self.either { day || week } else { day && week }
    }
    /// All starts on one local day, in order.
    fn starts(&self, d: Date) -> Vec<u64> {
        if !self.on(d) {
            return vec![];
        }
        let ms = |t: Timestamp| t.as_millisecond() as u64;
        let mut out = Vec::new();
        if self.elapsed {
            let (Ok(a), Ok(b)) =
                (d.to_zoned(self.zone.clone()), d.tomorrow().and_then(|t| t.to_zoned(self.zone.clone())))
            else {
                return vec![];
            };
            let mut t = ms(a.timestamp());
            while t < ms(b.timestamp()) {
                let Ok(at) = Timestamp::from_millisecond(t as i64) else { break };
                let z = at.to_zoned(self.zone.clone());
                if self.hours.contains(&z.hour()) && self.minutes.contains(&z.minute()) {
                    out.push(t);
                }
                t += 60_000;
            }
            return out;
        }
        for h in &self.hours {
            for m in &self.minutes {
                // In a gap this is the time right after it, in a repeated hour the first one.
                if let Ok(z) = d.at(*h, *m, 0, 0).to_zoned(self.zone.clone()) {
                    out.push(ms(z.timestamp()));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
    fn day(&self, at: u64) -> Option<Date> {
        Some(Timestamp::from_millisecond(at as i64).ok()?.to_zoned(self.zone.clone()).date())
    }
    /// The first start after `at`.
    pub fn next(&self, at: u64) -> Option<u64> {
        let mut d = self.day(at)?;
        for _ in 0..366 * 8 + 2 {
            if let Some(t) = self.starts(d).into_iter().find(|t| *t > at) {
                return Some(t);
            }
            d = d.tomorrow().ok()?;
        }
        None
    }
    /// The last start in `(after, until]`.
    pub fn latest(&self, after: u64, until: u64) -> Option<u64> {
        let (mut d, first) = (self.day(until)?, self.day(after)?);
        while d >= first {
            if let Some(t) = self.starts(d).into_iter().rev().find(|t| *t <= until) {
                return Some(t).filter(|t| *t > after);
            }
            d = d.yesterday().ok()?;
        }
        None
    }
}
pub fn rfc3339(ms: u64) -> String {
    Timestamp::from_millisecond(ms as i64).map_or_else(|_| String::new(), |t| t.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(s: &str) -> u64 {
        s.parse::<Timestamp>().unwrap().as_millisecond() as u64
    }
    fn next(c: &str, zone: &str, from: &str) -> String {
        rfc3339(Cron::parse(c, zone).unwrap().next(at(from)).unwrap())
    }
    #[test]
    fn next_times() {
        for (c, from, want) in [
            ("*/15 * * * *", "2026-12-19T10:15:00Z", "2026-12-19T10:30:00Z"),
            ("0 3 * * *", "2026-12-19T03:00:00Z", "2026-12-20T03:00:00Z"),
            ("0 0 29 2 *", "2026-01-01T00:00:00Z", "2028-02-29T00:00:00Z"),
            ("30 6-16/4 * * mon-fri", "2026-12-18T15:00:00Z", "2026-12-21T06:30:00Z"),
            ("0 12 13 * 5", "2026-12-13T13:00:00Z", "2026-12-18T12:00:00Z"),
            ("0 0 * * 7", "2026-12-19T10:00:00Z", "2026-12-20T00:00:00Z"),
        ] {
            assert_eq!(next(c, "UTC", from), want, "{c}");
        }
        for bad in ["* * * *", "60 * * * *", "0 0 30 2 *", "5-1 * * * *", "*/0 * * * *", "x * * * *"] {
            assert!(Cron::parse(bad, "UTC").is_err(), "{bad}");
        }
        assert!(Cron::parse("* * * * *", "Mars/Base").is_err());
    }
    #[test]
    fn clock_changes() {
        let z = "Europe/Berlin";
        // 02:30 does not exist on 29 March 2026: it runs right after the gap, once.
        assert_eq!(next("30 2 * * *", z, "2026-03-28T12:00:00Z"), "2026-03-29T01:30:00Z");
        // 02:30 comes twice on 25 October 2026: the first one counts.
        assert_eq!(next("30 2 * * *", z, "2026-10-24T12:00:00Z"), "2026-10-25T00:30:00Z");
        assert_eq!(next("30 2 * * *", z, "2026-10-25T00:30:00Z"), "2026-10-26T01:30:00Z");
        // Every hour means every hour, also when the clock repeats one.
        assert_eq!(next("0 * * * *", z, "2026-10-25T00:00:00Z"), "2026-10-25T01:00:00Z");
    }
    #[test]
    fn only_the_latest_missed_start() {
        let c = Cron::parse("0 * * * *", "UTC").unwrap();
        let (a, b) = (at("2026-01-01T00:30:00Z"), at("2026-12-19T10:59:00Z"));
        assert_eq!(c.latest(a, b), Some(at("2026-12-19T10:00:00Z")));
        assert_eq!(c.latest(at("2026-12-19T10:00:00Z"), b), None);
    }
}
