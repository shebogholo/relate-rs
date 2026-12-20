use std::fmt;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Interval {
    pub months: i32,
    pub days: i32,
    pub nanoseconds: i64,
}

impl Interval {
    pub const fn new(months: i32, days: i32, nanoseconds: i64) -> Self {
        Self {
            months,
            days,
            nanoseconds,
        }
    }
}

impl fmt::Display for Interval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.nanoseconds < 0 { "-" } else { "" };
        let total = self.nanoseconds.unsigned_abs();
        let seconds = total / 1_000_000_000;
        let fraction = total % 1_000_000_000;
        write!(
            f,
            "{} mons {} days {sign}{:02}:{:02}:{:02}.{fraction:09}",
            self.months,
            self.days,
            seconds / 3600,
            (seconds / 60) % 60,
            seconds % 60
        )
    }
}
