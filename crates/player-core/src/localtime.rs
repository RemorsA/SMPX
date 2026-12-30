//! Местное время без крейтов дат: `localtime_r` из libc, нет её ответа - UTC.

use std::time::SystemTime;

/// Дата и время по часам системы.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl LocalTime {
    /// `ГГГГ-ММ-ДДTчч:мм:сс`.
    pub fn iso(&self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

}

/// Местное время момента `time`.
pub fn local(time: SystemTime) -> LocalTime {
    let seconds = time.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let Ok(stamp) = libc::time_t::try_from(seconds) else {
        return utc(seconds);
    };
    // SAFETY: tm - обычная структура из чисел, нули в ней допустимы; localtime_r пишет только в неё.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: оба указателя на живые переменные этой функции.
    if unsafe { libc::localtime_r(&stamp, &mut tm) }.is_null() {
        return utc(seconds);
    }
    let part = |value: libc::c_int| u32::try_from(value).unwrap_or(0);
    LocalTime {
        year: i64::from(tm.tm_year) + 1900,
        month: part(tm.tm_mon) + 1,
        day: part(tm.tm_mday),
        hour: part(tm.tm_hour),
        minute: part(tm.tm_min),
        second: part(tm.tm_sec),
    }
}

/// Время по UTC: секунды от начала 1970 года.
pub fn utc(seconds: u64) -> LocalTime {
    let days = i64::try_from(seconds / 86_400).unwrap_or(0);
    let rest = seconds % 86_400;
    // Дни от 1970-01-01 в дату (алгоритм civil_from_days Говарда Хиннанта).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let small = |value: i64| u32::try_from(value).unwrap_or(0);
    let clock = |value: u64| u32::try_from(value).unwrap_or(0);
    LocalTime {
        year,
        month: small(month),
        day: small(day),
        hour: clock(rest / 3600),
        minute: clock(rest / 60 % 60),
        second: clock(rest % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_dates() {
        assert_eq!(utc(0).iso(), "1970-01-01T00:00:00");
        assert_eq!(utc(1_798_243_199).iso(), "2026-12-25T23:59:59");
        assert_eq!(utc(951_782_400).iso(), "2000-02-29T00:00:00");
    }
}
