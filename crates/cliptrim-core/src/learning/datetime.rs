//! .NET `DateTimeOffset` 相当の時刻（学習モデル JSON の "O" 形式・モデル ID の
//! `model-yyyyMMddHHmmss` を C# と同じ文字列で作るために置く）。
//!
//! 内部表現は `identity::Timestamp` と同じ「0001-01-01 からの 100ns tick」＋オフセット分。
//! 比較は UTC 瞬間（`utc_ticks`）で行う（`DateTimeOffset.CompareTo` と同じ）。

/// 1 秒あたりの tick。
pub const TICKS_PER_SECOND: i64 = 10_000_000;
/// 1 分あたりの tick。
const TICKS_PER_MINUTE: i64 = 60 * TICKS_PER_SECOND;
/// 1 日あたりの tick。
const TICKS_PER_DAY: i64 = 86_400 * TICKS_PER_SECOND;
/// 0001-01-01 → Unix epoch の日数差。
const UNIX_EPOCH_DAYS: i64 = 719_162;

/// オフセット付きの時刻。`offset_minutes` は UTC からのずれ（JST なら +540）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTimeOffset {
    utc_ticks: i64,
    offset_minutes: i32,
}

impl DateTimeOffset {
    /// .NET `DateTimeOffset.MinValue`（0001-01-01T00:00:00+00:00）。読み取れない記録の既定値。
    pub const MIN: Self = Self::from_utc_ticks(0);

    /// UTC tick から作る（オフセット +00:00）。
    pub const fn from_utc_ticks(utc_ticks: i64) -> Self {
        Self {
            utc_ticks,
            offset_minutes: 0,
        }
    }

    /// UTC tick とオフセット分から作る。
    pub const fn with_offset(utc_ticks: i64, offset_minutes: i32) -> Self {
        Self {
            utc_ticks,
            offset_minutes,
        }
    }

    /// 暦の年月日・時分秒（ローカル時）とオフセット分から作る。
    pub fn from_local(
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
        offset_minutes: i32,
    ) -> Self {
        let days = days_from_civil(year, month, day);
        let local_ticks =
            (days + UNIX_EPOCH_DAYS) * TICKS_PER_DAY + ticks_of_day(hour, minute, second, 0);
        Self {
            utc_ticks: local_ticks - i64::from(offset_minutes) * TICKS_PER_MINUTE,
            offset_minutes,
        }
    }

    /// 現在時刻（C# `DateTimeOffset.UtcNow`。オフセット +00:00）。
    pub fn utc_now() -> Self {
        Self::from_system_time(std::time::SystemTime::now())
    }

    /// Unix epoch からのミリ秒（UTC、オフセット +00:00）から作る。
    pub const fn from_unix_ms_utc(unix_ms: i64) -> Self {
        Self::from_utc_ticks(crate::identity::Timestamp::UNIX_EPOCH_TICKS + unix_ms * 10_000)
    }

    /// `SystemTime` から作る（オフセット +00:00）。
    pub fn from_system_time(time: std::time::SystemTime) -> Self {
        let ticks = match time.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => crate::identity::Timestamp::UNIX_EPOCH_TICKS + (d.as_nanos() / 100) as i64,
            Err(e) => {
                crate::identity::Timestamp::UNIX_EPOCH_TICKS
                    - (e.duration().as_nanos() / 100) as i64
            }
        };
        Self::from_utc_ticks(ticks)
    }

    /// .NET `DateTimeOffset.UtcTicks` 相当。
    pub const fn utc_ticks(self) -> i64 {
        self.utc_ticks
    }

    /// UTC からのオフセット分。
    pub const fn offset_minutes(self) -> i32 {
        self.offset_minutes
    }

    /// tick を足す（オフセットはそのまま）。
    pub const fn add_ticks(self, ticks: i64) -> Self {
        Self {
            utc_ticks: self.utc_ticks + ticks,
            offset_minutes: self.offset_minutes,
        }
    }

    /// 分を足す（C# `AddMinutes`）。
    pub fn add_minutes(self, minutes: i64) -> Self {
        self.add_ticks(minutes * TICKS_PER_MINUTE)
    }

    /// ローカル時の暦要素（年・月・日・時・分・秒・tick 端数）。
    fn civil_local(self) -> (i32, u32, u32, u32, u32, u32, i64) {
        let local = self.utc_ticks + i64::from(self.offset_minutes) * TICKS_PER_MINUTE;
        let days = local.div_euclid(TICKS_PER_DAY) - UNIX_EPOCH_DAYS;
        let tod = local.rem_euclid(TICKS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        let hour = (tod / (3_600 * TICKS_PER_SECOND)) as u32;
        let minute = (tod / TICKS_PER_MINUTE % 60) as u32;
        let second = (tod / TICKS_PER_SECOND % 60) as u32;
        let frac = tod % TICKS_PER_SECOND;
        (year, month, day, hour, minute, second, frac)
    }

    /// `yyyyMMddHHmmss`（ローカル時。モデル ID の `model-` 後続に使う）。
    pub fn format_compact_local(self) -> String {
        let (y, mo, d, h, mi, s, _) = self.civil_local();
        format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}")
    }

    /// .NET の "O"（round-trip）形式: `yyyy-MM-ddTHH:mm:ss.fffffff+hh:mm`。
    /// `DateTimeOffset` の "O" はオフセットを常に符号付きで出す（+00:00 も "Z" ではない）。
    pub fn to_roundtrip_string(self) -> String {
        let (y, mo, d, h, mi, s, frac) = self.civil_local();
        let offset = self.offset_minutes;
        let sign = if offset < 0 { '-' } else { '+' };
        let abs = offset.abs();
        format!(
            "{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{frac:07}{sign}{:02}:{:02}",
            abs / 60,
            abs % 60
        )
    }

    /// "O" / `yyyy-MM-ddTHH:mm:ss[.fraction][Z|+hh:mm]` を読む。失敗したら None。
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
            return None;
        }
        let year: i32 = text.get(0..4)?.parse().ok()?;
        let month: u32 = text.get(5..7)?.parse().ok()?;
        let day: u32 = text.get(8..10)?.parse().ok()?;
        if bytes[13] != b':' || bytes[16] != b':' {
            return None;
        }
        let hour: u32 = text.get(11..13)?.parse().ok()?;
        let minute: u32 = text.get(14..16)?.parse().ok()?;
        let second: u32 = text.get(17..19)?.parse().ok()?;

        let mut index = 19;
        let mut frac_ticks: i64 = 0;
        if bytes.get(index) == Some(&b'.') {
            index += 1;
            let start = index;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }
            let digits = &text[start..index];
            if digits.is_empty() || digits.len() > 7 {
                return None;
            }
            // 7 桁未満は右を 0 埋め（"O" は常に 7 桁、.NET のパースも同じ解釈）。
            let mut scale = 1i64;
            for _ in digits.len()..7 {
                scale *= 10;
            }
            frac_ticks = digits.parse::<i64>().ok()? * scale;
        }

        let offset_minutes: i32 = match bytes.get(index) {
            Some(&b'Z') | None => 0,
            Some(sign @ (&b'+' | &b'-')) => {
                let tail = text.get(index + 1..)?;
                let (h, m) = tail.split_once(':')?;
                let oh: i32 = h.parse().ok()?;
                let om: i32 = m.parse().ok()?;
                let total = oh * 60 + om;
                if *sign == b'-' { -total } else { total }
            }
            _ => return None,
        };

        let days = days_from_civil(year, month, day);
        let local_ticks = (days + UNIX_EPOCH_DAYS) * TICKS_PER_DAY
            + ticks_of_day(hour, minute, second, 0)
            + frac_ticks;
        Some(Self {
            utc_ticks: local_ticks - i64::from(offset_minutes) * TICKS_PER_MINUTE,
            offset_minutes,
        })
    }
}

impl PartialOrd for DateTimeOffset {
    /// `DateTimeOffset.CompareTo` と同じく UTC 瞬間で比べる。
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DateTimeOffset {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.utc_ticks.cmp(&other.utc_ticks)
    }
}

fn ticks_of_day(hour: u32, minute: u32, second: u32, frac: i64) -> i64 {
    (i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)) * TICKS_PER_SECOND + frac
}

/// 暦日（年月日）→ Unix epoch からの日数（Howard Hinnant の式）。
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year } as i64;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (i64::from(month) + 9).rem_euclid(12);
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Unix epoch からの日数 → 暦日（年月日）。
fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((y + i64::from(m <= 2)) as i32, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_o_format() {
        // "O": yyyy-MM-ddTHH:mm:ss.fffffff+hh:mm
        let t = DateTimeOffset::from_local(2026, 11, 13, 9, 0, 0, 9 * 60);
        assert_eq!(t.to_roundtrip_string(), "2026-11-13T09:00:00.0000000+09:00");
        assert_eq!(DateTimeOffset::parse(&t.to_roundtrip_string()), Some(t));
        assert_eq!(t.format_compact_local(), "20261113090000");
    }

    #[test]
    fn parse_z_and_fraction() {
        let t = DateTimeOffset::parse("2026-11-07T06:15:43.5Z").unwrap();
        assert_eq!(t.offset_minutes(), 0);
        assert_eq!(t.to_roundtrip_string(), "2026-11-07T06:15:43.5000000+00:00");
    }

    #[test]
    fn dotnet_epoch() {
        // 0001-01-01T00:00:00Z は tick 0。
        let epoch = DateTimeOffset::from_local(1, 1, 1, 0, 0, 0, 0);
        assert_eq!(epoch.utc_ticks(), 0);
        // Unix epoch は .NET tick 621355968000000000。
        let unix = DateTimeOffset::from_system_time(std::time::UNIX_EPOCH);
        assert_eq!(unix.utc_ticks(), 621_355_968_000_000_000);
    }
}
