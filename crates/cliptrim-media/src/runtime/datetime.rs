//! .NET `DateTimeOffset.ToString("O")` 相当の UTC 日時文字列。
//!
//! ClipTrim の JSON 規約（technical-spec §4）では 64bit 整数を文字列で持つが、
//! キャッシュの `capturedAtUtc` や CLI のタイムスタンプは "O"（round-trip）形式で
//! `2026-11-07T15:13:25.1234567+00:00` のように書く。ここでは UTC ticks
//! （0001-01-01 からの 100ns）から同じ文字列を作る。ライブラリ依存を増やさないため
//! Howard Hinnant の civil-from-days アルゴリズムで実装する。

/// UTC ticks（0001-01-01T00:00:00Z からの 100ns 単位）を "O" 形式へ。
/// 例: `2026-11-07T15:13:25.1234567+00:00`。
pub fn format_round_trip_utc(utc_ticks: i64) -> String {
    const TICKS_PER_SECOND: i64 = 10_000_000;
    const TICKS_PER_DAY: i64 = TICKS_PER_SECOND * 86_400;

    let days = utc_ticks.div_euclid(TICKS_PER_DAY);
    let ticks_of_day = utc_ticks.rem_euclid(TICKS_PER_DAY);
    let seconds = ticks_of_day / TICKS_PER_SECOND;
    let fraction = ticks_of_day % TICKS_PER_SECOND;

    let (year, month, day) = civil_from_days(days);
    let hour = seconds / 3600;
    let minute = seconds % 3600 / 60;
    let second = seconds % 60;

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{fraction:07}+00:00")
}

/// 1970-01-01 を 0 とする日数から (年, 月, 日) を求める（civil_from_days）。
/// ここで受け取る `days` は 0001-01-01 起点なので epoch 差を引く。
fn civil_from_days(days_since_year_one: i64) -> (i64, u32, u32) {
    // 0001-01-01 から 1970-01-01 までは 719162 日。
    let z = days_since_year_one - 719_162 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch() {
        // 1970-01-01T00:00:00Z = 621355968000000000 ticks
        assert_eq!(
            format_round_trip_utc(621_355_968_000_000_000),
            "1970-01-01T00:00:00.0000000+00:00"
        );
    }

    #[test]
    fn known_date() {
        // 2026-11-07T15:13:25.1234567Z
        let ticks = 621_355_968_000_000_000
            + (days_between(2026, 11, 7) * 86_400 + 15 * 3600 + 13 * 60 + 25) * 10_000_000
            + 1_234_567;
        let text = format_round_trip_utc(ticks);
        assert_eq!(text, "2026-11-07T15:13:25.1234567+00:00");
    }

    fn days_between(year_start: i64, month: i64, day: i64) -> i64 {
        // 1970-01-01 から year_start-01-01 までの日数 + 年内日数。
        let mut days = 0i64;
        for y in year_start..year_start + 1 {
            let _ = y;
        }
        let y = year_start;
        let mut d = (y - 1970) * 365 + (y - 1969) / 4 - (y - 1901) / 100 + (y - 1601) / 400;
        let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
        let mut month_lengths = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        if leap {
            month_lengths[1] = 29;
        }
        for m in 1..month {
            d += i64::from(month_lengths[(m - 1) as usize]);
        }
        days += d + (day - 1);
        days
    }
}
