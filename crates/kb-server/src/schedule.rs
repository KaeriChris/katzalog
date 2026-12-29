//! Termine von Erinnerungen: Wiederholung, Zeitzone und Sommerzeit.
//!
//! Gerechnet wird mit Tag und Uhrzeit in der eingestellten Zeitzone, erst am Ende
//! wird daraus ein Zeitpunkt. „Täglich um 9:00“ bleibt deshalb auch nach der
//! Zeitumstellung 9:00. Fehlt die Uhrzeit an einem Tag (im März um 2:30), gilt
//! eine Stunde später, gibt es sie doppelt, gilt die erste. Die Zeitzonen liegen
//! dem Programm bei.

use jiff::{
    Timestamp, ToSpan as _,
    civil::{Date, Time, Weekday},
    tz::TimeZone,
};
use rusqlite::Connection;

use crate::db::{self, DbError};

/// Zeitzone, solange niemand eine andere wählt.
pub const DEFAULT_ZONE: &str = "Europe/Berlin";
const ZONE_KEY: &str = "timezone";

/// Kürzel der Wochentage ab Montag.
pub const WEEKDAYS: [&str; 7] = ["Mo", "Di", "Mi", "Do", "Fr", "Sa", "So"];

/// Größte Zahl bei „alle N“.
pub const MAX_EVERY: i32 = 99;

/// Name der eingestellten Zeitzone.
pub fn zone_name(c: &Connection) -> Result<String, DbError> {
    Ok(db::meta_get(c, ZONE_KEY)?.unwrap_or_else(|| DEFAULT_ZONE.into()))
}

/// Eingestellte Zeitzone.
pub fn zone(c: &Connection) -> Result<TimeZone, DbError> {
    let name = zone_name(c)?;
    Ok(find_zone(&name).unwrap_or_else(|| {
        // Eine neuere Fassung der Zeitzonen könnte einen Namen nicht mehr kennen.
        tracing::error!(zone = %name, "Zeitzone unbekannt, es gilt UTC");
        TimeZone::UTC
    }))
}

/// Speichert die Zeitzone. Vorhandene Termine rechnet `reminders::set_zone` um.
pub fn store_zone(c: &Connection, name: &str) -> Result<(), DbError> {
    db::meta_set(c, ZONE_KEY, Some(name))
}

/// Zeitzone zu einem Namen aus der mitgelieferten Liste.
pub fn find_zone(name: &str) -> Option<TimeZone> {
    // Nur Namen aus der Liste: `get` nähme auch andere Schreibweisen.
    zone_names()
        .iter()
        .any(|n| n == name)
        .then(|| jiff::tz::db().get(name).ok())
        .flatten()
}

/// Zeitzonen zur Auswahl, etwa „Europe/Berlin“.
pub fn zone_names() -> Vec<String> {
    let mut all: Vec<String> = jiff::tz::db()
        .available()
        .map(|n| n.as_str().to_owned())
        .filter(|n| n == "UTC" || (n.contains('/') && !n.starts_with("Etc/")))
        .collect();
    all.sort_unstable();
    all
}

/// Zeitpunkt für die Anzeige, etwa „Mo, 28.12.2026, 09:00“.
pub fn format(ts: i64, zone: &TimeZone) -> String {
    let Ok(t) = Timestamp::from_second(ts) else {
        return "unbekannt".into();
    };
    let t = t.to_zoned_datetime(zone.clone());
    let day = usize::try_from(t.weekday().to_monday_zero_offset()).unwrap_or(0);
    format!(
        "{}, {:02}.{:02}.{}, {:02}:{:02}",
        WEEKDAYS.get(day).copied().unwrap_or_default(),
        t.day(),
        t.month(),
        t.year(),
        t.hour(),
        t.minute()
    )
}

/// Heute in dieser Zeitzone.
pub fn today(now: i64, zone: &TimeZone) -> Option<Date> {
    Some(
        Timestamp::from_second(now)
            .ok()?
            .to_zoned_datetime(zone.clone())
            .date(),
    )
}

/// Tag und Uhrzeit jetzt in dieser Zeitzone, als `JJJJ-MM-TT` und `HH:MM`.
pub fn now(now: i64, zone: &TimeZone) -> Option<(String, String)> {
    let t = Timestamp::from_second(now)
        .ok()?
        .to_zoned_datetime(zone.clone());
    let time = format!("{:02}:{:02}", t.hour(), t.minute());
    Some((t.date().to_string(), time))
}

/// Der Zeitpunkt von Tag und Uhrzeit in dieser Zeitzone.
pub fn instant(day: Date, time: Time, zone: &TimeZone) -> Option<i64> {
    let t = day.to_datetime(time).to_zoned_datetime(zone.clone()).ok()?;
    Some(t.timestamp().as_second())
}

/// Liest `HH:MM`.
pub fn parse_time(raw: &str) -> Option<Time> {
    let (h, m) = raw.trim().split_once(':')?;
    let number = |s: &str| -> Option<i8> {
        (s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    Time::new(number(h)?, number(m)?, 0, 0).ok()
}

/// Liest `JJJJ-MM-TT` von 2000 bis 9998. Den letzten Tag von 9999 gibt es nicht
/// mehr in jeder Zeitzone als Zeitpunkt.
pub fn parse_date(raw: &str) -> Option<Date> {
    let day: Date = crate::folders::parse_date(raw).ok()??.parse().ok()?;
    (2000..=9998).contains(&day.year()).then_some(day)
}

/// Wie oft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeat {
    Once,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

impl Repeat {
    /// Alle, in der Reihenfolge der Auswahl.
    pub const ALL: [Self; 5] = [
        Self::Once,
        Self::Daily,
        Self::Weekly,
        Self::Monthly,
        Self::Yearly,
    ];

    /// Wert in Formularen und in der DB.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
            Self::Yearly => "yearly",
        }
    }

    /// Liest einen Wert aus Formular oder DB.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }

    /// Anzeigename.
    pub fn label(self) -> &'static str {
        match self {
            Self::Once => "einmal",
            Self::Daily => "täglich",
            Self::Weekly => "wöchentlich",
            Self::Monthly => "monatlich",
            Self::Yearly => "jährlich",
        }
    }
}

/// Wann erinnert wird.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// Erster Tag.
    pub start: Date,
    /// Uhrzeit.
    pub time: Time,
    /// Wie oft.
    pub repeat: Repeat,
    /// „alle N“, 1 bis [`MAX_EVERY`].
    pub every: i32,
    /// Wochentage als Bits, Montag = 1; nur bei [`Repeat::Weekly`].
    pub weekdays: u8,
    /// Letzter möglicher Tag.
    pub until: Option<Date>,
}

/// Montag der Woche.
fn monday(d: Date) -> Option<Date> {
    d.checked_sub(i64::from(d.weekday().to_monday_zero_offset()).days())
        .ok()
}

fn days_between(from: Date, to: Date) -> i64 {
    to.duration_since(from).as_hours() / 24
}

/// Bit eines Wochentags.
pub fn weekday_bit(d: Weekday) -> u8 {
    1 << d.to_monday_zero_offset()
}

impl Rule {
    /// Erster Termin an oder nach `from`.
    fn first_from(&self, from: Date) -> Option<Date> {
        let from = from.max(self.start);
        let every = i64::from(self.every.max(1));
        let day = match self.repeat {
            Repeat::Once => (from == self.start).then_some(from)?,
            Repeat::Daily => {
                let gone = days_between(self.start, from);
                let steps = (gone + every - 1) / every;
                self.start.checked_add((steps * every).days()).ok()?
            }
            Repeat::Weekly => {
                let first = monday(self.start)?;
                let mut day = from;
                // Spätestens nach „alle N“ Wochen kommt jeder Wochentag wieder.
                let mut left = 7 * (every + 1);
                loop {
                    let week = days_between(first, day) / 7;
                    if week % every == 0 && self.weekdays & weekday_bit(day.weekday()) != 0 {
                        break day;
                    }
                    left -= 1;
                    if left < 0 {
                        return None;
                    }
                    day = day.tomorrow().ok()?;
                }
            }
            Repeat::Monthly | Repeat::Yearly => {
                let step = if self.repeat == Repeat::Yearly {
                    12 * every
                } else {
                    every
                };
                let months = i64::from(from.year() - self.start.year()) * 12
                    + i64::from(from.month() - self.start.month());
                // Immer vom ersten Tag aus: Der 31. wird im Februar zum 28., im
                // März aber wieder zum 31.
                let at = |n: i64| self.start.checked_add((n * step).months()).ok();
                let n = months / step;
                let day = at(n)?;
                if day >= from { day } else { at(n + 1)? }
            }
        };
        self.until.is_none_or(|u| day <= u).then_some(day)
    }

    /// Nächster Termin nach `now`: Tag und Zeitpunkt.
    pub fn next_after(&self, now: i64, zone: &TimeZone) -> Option<(Date, i64)> {
        let mut from = today(now, zone)?;
        // Heute kann die Uhrzeit schon vorbei sein.
        for _ in 0..2 {
            let day = self.first_from(from)?;
            let at = instant(day, self.time, zone)?;
            if at > now {
                return Some((day, at));
            }
            from = day.tomorrow().ok()?;
        }
        None
    }

    /// Beschreibung, etwa „alle 2 Wochen am Mo, Mi um 09:00, bis 31.12.2027“.
    pub fn describe(&self) -> String {
        let german = |d: Date| format!("{:02}.{:02}.{}", d.day(), d.month(), d.year());
        let often = |one: &str, many: &str| match self.every {
            1 => one.to_owned(),
            n => format!("alle {n} {many}"),
        };
        let mut s = match self.repeat {
            Repeat::Once => format!("einmal am {}", german(self.start)),
            Repeat::Daily => often("jeden Tag", "Tage"),
            Repeat::Weekly => {
                let days: Vec<&str> = (0..)
                    .zip(WEEKDAYS)
                    .filter(|(i, _)| self.weekdays & (1 << i) != 0)
                    .map(|(_, d)| d)
                    .collect();
                format!("{} am {}", often("jede Woche", "Wochen"), days.join(", "))
            }
            Repeat::Monthly => format!(
                "{} am {}.",
                often("jeden Monat", "Monate"),
                self.start.day()
            ),
            Repeat::Yearly => format!(
                "{} am {:02}.{:02}.",
                often("jedes Jahr", "Jahre"),
                self.start.day(),
                self.start.month()
            ),
        };
        s.push_str(&format!(
            " um {:02}:{:02}",
            self.time.hour(),
            self.time.minute()
        ));
        if let Some(u) = self.until {
            s.push_str(&format!(", bis {}", german(u)));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn berlin() -> TimeZone {
        find_zone(DEFAULT_ZONE).unwrap()
    }

    fn at(s: &str) -> i64 {
        let t: jiff::civil::DateTime = s.parse().unwrap();
        t.to_zoned_datetime(berlin())
            .unwrap()
            .timestamp()
            .as_second()
    }

    fn rule(start: &str, time: &str, repeat: Repeat, every: i32) -> Rule {
        Rule {
            start: parse_date(start).unwrap(),
            time: parse_time(time).unwrap(),
            repeat,
            every,
            weekdays: 0,
            until: None,
        }
    }

    /// Die nächsten Termine nach `now`.
    fn next(r: &Rule, now: &str, n: usize) -> Vec<String> {
        let mut now = at(now);
        let mut out = Vec::new();
        while let Some((day, ts)) = r.next_after(now, &berlin()).filter(|_| out.len() < n) {
            assert!(ts > now);
            out.push(day.to_string());
            now = ts;
        }
        out
    }

    #[test]
    fn once_and_daily() {
        let once = rule("2027-01-05", "09:00", Repeat::Once, 1);
        assert_eq!(next(&once, "2027-01-05T08:59", 3), ["2027-01-05"]);
        assert!(next(&once, "2027-01-05T09:00", 3).is_empty());
        let mut daily = rule("2027-01-05", "09:00", Repeat::Daily, 3);
        assert_eq!(
            next(&daily, "2026-12-01T00:00", 2),
            ["2027-01-05", "2027-01-08"]
        );
        // Nach langer Pause kommt nur der nächste, nicht jeder verpasste.
        assert_eq!(next(&daily, "2027-01-11T09:00", 1), ["2027-01-14"]);
        daily.until = parse_date("2027-01-08");
        assert!(next(&daily, "2027-01-08T10:00", 1).is_empty());
    }

    #[test]
    fn weekly_on_chosen_days() {
        // Dienstag; Montag und Mittwoch, alle zwei Wochen.
        let mut r = rule("2027-01-05", "18:30", Repeat::Weekly, 2);
        r.weekdays = 0b101;
        assert_eq!(
            next(&r, "2027-01-01T00:00", 4),
            ["2027-01-06", "2027-01-18", "2027-01-20", "2027-02-01"]
        );
        r.every = MAX_EVERY;
        r.weekdays = 1;
        assert_eq!(next(&r, "2027-01-05T00:00", 1), ["2028-11-27"]);
    }

    #[test]
    fn months_keep_their_day() {
        let r = rule("2027-01-31", "08:00", Repeat::Monthly, 1);
        assert_eq!(
            next(&r, "2027-01-01T00:00", 4),
            ["2027-01-31", "2027-02-28", "2027-03-31", "2027-04-30"]
        );
        let r = rule("2027-11-30", "08:00", Repeat::Monthly, 3);
        assert_eq!(
            next(&r, "2027-12-01T00:00", 2),
            ["2028-02-29", "2028-05-30"]
        );
        let leap = rule("2028-02-29", "08:00", Repeat::Yearly, 1);
        assert_eq!(
            next(&leap, "2028-03-01T00:00", 4),
            ["2029-02-28", "2030-02-28", "2031-02-28", "2032-02-29"]
        );
    }

    #[test]
    fn summer_time_keeps_the_clock() {
        let r = rule("2027-03-27", "09:00", Repeat::Daily, 1);
        let z = berlin();
        let (_, a) = r.next_after(at("2027-03-27T00:00"), &z).unwrap();
        let (_, b) = r.next_after(a, &z).unwrap();
        assert_eq!(b - a, 23 * 3600);
        assert_eq!(format(b, &z), "So, 28.03.2027, 09:00");
        // 2:30 gibt es in dieser Nacht nicht.
        let gap = rule("2027-03-28", "02:30", Repeat::Once, 1);
        let (_, t) = gap.next_after(at("2027-03-27T00:00"), &z).unwrap();
        assert_eq!(format(t, &z), "So, 28.03.2027, 03:30");
        // Im Herbst kommt 2:30 zweimal, erinnert wird einmal.
        let twice = rule("2027-10-31", "02:30", Repeat::Daily, 1);
        assert_eq!(
            next(&twice, "2027-10-30T12:00", 2),
            ["2027-10-31", "2027-11-01"]
        );
    }

    #[test]
    fn input_and_text() {
        for bad in ["", "9:00", "24:00", "09:60", "+9:00", "09:00:00", "0900"] {
            assert!(parse_time(bad).is_none(), "{bad}");
        }
        for bad in ["", "1999-12-31", "9999-12-31", "2027-02-29", "27-01-01"] {
            assert!(parse_date(bad).is_none(), "{bad}");
        }
        assert!(find_zone("Europe/Atlantis").is_none());
        assert!(find_zone("../../etc/passwd").is_none());
        assert!(find_zone("UTC").is_some());
        let mut r = rule("2027-01-05", "09:05", Repeat::Weekly, 2);
        r.weekdays = 0b101;
        r.until = parse_date("2027-12-31");
        assert_eq!(
            r.describe(),
            "alle 2 Wochen am Mo, Mi um 09:05, bis 31.12.2027"
        );
        // Ganz am Ende des Kalenders gibt es keinen nächsten Termin mehr.
        let last = rule("9998-12-31", "23:59", Repeat::Daily, 99);
        assert!(last.next_after(i64::MAX, &berlin()).is_none());
        assert!(last.next_after(at("2027-01-01T00:00"), &berlin()).is_some());
    }
}
