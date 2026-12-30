//! .NET `DateTimeOffset` 相当の時刻（"O" 往復形式の読み書き）。
//!
//! C# の保存形式では時刻は `ToString("O")`（`2026-11-07T15:15:43.0000000+09:00`）で
//! 書かれる。読み取りは `DateTimeOffset.TryParse(..., RoundtripKind)` 相当に寛容にする。
//! 内部表現は .NET と同じ「0001-01-01 からの 100ns tick」＋オフセット（分）。

use cliptrim_core::Timestamp;

/// .NET `DateTimeOffset` 相当。`utc_ticks` は UTC の瞬間、`offset_minutes` は表示用の
/// ローカルオフセット（等値比較は .NET と同じく UTC の瞬間だけで行う）。
#[derive(Debug, Clone, Copy)]
pub struct DateTimeOffset {
    utc_ticks: i64,
    offset_minutes: i32,
}

impl DateTimeOffset {
    pub const MIN: DateTimeOffset = DateTimeOffset {
        utc_ticks: 0,
        offset_minutes: 0,
    };

    /// UTC の瞬間とオフセット（分）から作る。
    pub const fn new(utc_ticks: i64, offset_minutes: i32) -> Self {
        Self {
            utc_ticks,
            offset_minutes,
        }
    }

    /// 現在の UTC 時刻。
    pub fn utc_now() -> Self {
        Self::new(
            Timestamp::from_system_time(std::time::SystemTime::now()).utc_ticks(),
            0,
        )
    }

    /// 現在のローカル時刻（オフセットはシステムのもの）。
    pub fn now() -> Self {
        let utc = Timestamp::from_system_time(std::time::SystemTime::now()).utc_ticks();
        Self::new(utc, local_offset_minutes())
    }

    /// 日数（tick ではなく暦日）からの簡易生成。試験用（`UtcNow ± days` 相当）。
    pub fn from_unix_ms_utc(unix_ms: i64) -> Self {
        Self::new(Timestamp::UNIX_EPOCH_TICKS + unix_ms * 10_000, 0)
    }

    /// .NET `DateTimeOffset.UtcTicks` 相当。
    pub const fn utc_ticks(self) -> i64 {
        self.utc_ticks
    }

    /// オフセット（分）。
    pub const fn offset_minutes(self) -> i32 {
        self.offset_minutes
    }

    /// ローカル時計の tick（utc_ticks + offset）。`.Ticks` 相当。
    pub const fn ticks(self) -> i64 {
        self.utc_ticks + (self.offset_minutes as i64) * 600_000_000
    }

    /// `TimeSpan` 相当の加算（ミリ秒）。
    pub fn add_ms(self, ms: i64) -> Self {
        Self::new(self.utc_ticks + ms * 10_000, self.offset_minutes)
    }

    /// 日数の加算。
    pub fn add_days(self, days: i64) -> Self {
        self.add_ms(days * 86_400_000)
    }

    /// "O"（往復）形式で書き出す。`2026-11-07T15:15:43.0000000+09:00` の形。
    pub fn to_o_string(self) -> String {
        let ticks = self.ticks();
        let days = ticks.div_euclid(864_000_000_000);
        let day_ticks = ticks.rem_euclid(864_000_000_000);
        let (year, month, day) = civil_from_days(days);
        let hour = day_ticks / 36_000_000_000;
        let minute = (day_ticks % 36_000_000_000) / 600_000_000;
        let second = (day_ticks % 600_000_000) / 10_000_000;
        let fraction = day_ticks % 10_000_000;
        let sign = if self.offset_minutes < 0 { '-' } else { '+' };
        let abs = self.offset_minutes.abs();
        format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{fraction:07}{sign}{:02}:{:02}",
            abs / 60,
            abs % 60
        )
    }

    /// `yyyy-MM-dd HH:mm:ss.fff` 形式（ログ行の先頭）。ローカル時計で出す。
    pub fn to_log_stamp(self) -> String {
        let ticks = self.ticks();
        let days = ticks.div_euclid(864_000_000_000);
        let day_ticks = ticks.rem_euclid(864_000_000_000);
        let (year, month, day) = civil_from_days(days);
        let hour = day_ticks / 36_000_000_000;
        let minute = (day_ticks % 36_000_000_000) / 600_000_000;
        let second = (day_ticks % 600_000_000) / 10_000_000;
        let millis = (day_ticks % 10_000_000) / 10_000;
        format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{millis:03}")
    }
}

impl PartialEq for DateTimeOffset {
    fn eq(&self, other: &Self) -> bool {
        // .NET と同じく UTC の瞬間だけで比較する。
        self.utc_ticks == other.utc_ticks
    }
}
impl Eq for DateTimeOffset {}
impl PartialOrd for DateTimeOffset {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for DateTimeOffset {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.utc_ticks.cmp(&other.utc_ticks)
    }
}

/// Howard Hinnant の civil_from_days（days since 1970-01-01 ではなく days since 0001-01-01 版）。
/// Hinnant のアルゴリズムは 0000-03-01 を 0 とする日数を受け取る。
/// 0000-03-01 → 0001-01-01 は 306 日なので、.NET エポック日数に 306 を足せばよい。
fn civil_from_days(days_since_dotnet_epoch: i64) -> (i64, u32, u32) {
    // days since 0001-01-01 → days since 0000-03-01
    let z = days_since_dotnet_epoch + 306;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (year + if month <= 2 { 1 } else { 0 }, month, day)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    // days since 0000-03-01 → days since 0001-01-01
    era * 146_097 + doe - 306
}

/// `DateTimeOffset.TryParse(text, InvariantCulture, RoundtripKind)` 相当の寛容な読み取り。
/// 受理する形: `yyyy-MM-ddTHH:mm:ss[.f{1,7}][Z|+HH:MM|-HH:MM]` および ISO 区切りの空白。
/// オフセットが無いときは UTC（オフセット 0）として扱う。
pub fn parse_o(text: Option<&str>) -> Option<DateTimeOffset> {
    let text = text?.trim();
    if text.len() < 19 {
        return None;
    }
    let bytes = text.as_bytes();
    let year = take_int(bytes, 0, 4)?;
    if bytes[4] != b'-' {
        return None;
    }
    let month = take_int(bytes, 5, 2)?;
    if bytes[7] != b'-' {
        return None;
    }
    let day = take_int(bytes, 8, 2)?;
    if bytes[10] != b'T' && bytes[10] != b' ' {
        return None;
    }
    let hour = take_int(bytes, 11, 2)?;
    if bytes[13] != b':' {
        return None;
    }
    let minute = take_int(bytes, 14, 2)?;
    if bytes[16] != b':' {
        return None;
    }
    let second = take_int(bytes, 17, 2)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let mut index = 19;
    let mut fraction_ticks = 0i64;
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        let digits = index - start;
        if digits == 0 || digits > 9 {
            return None;
        }
        let frac_text = &text[start..index];
        let frac_value: i64 = frac_text.parse().ok()?;
        // 100ns tick へ（7 桁未満は右側を 0 埋め、超過は切り捨て）。
        fraction_ticks = if digits <= 7 {
            frac_value * 10i64.pow(7 - digits as u32)
        } else {
            frac_value / 10i64.pow(digits as u32 - 7)
        };
    }

    let mut offset_minutes = 0i32;
    if index < bytes.len() {
        match bytes[index] {
            b'Z' | b'z' => index += 1,
            b'+' | b'-' => {
                let sign: i32 = if bytes[index] == b'-' { -1 } else { 1 };
                if index + 6 > bytes.len() || bytes[index + 3] != b':' {
                    return None;
                }
                let oh = take_int(bytes, index + 1, 2)?;
                let om = take_int(bytes, index + 4, 2)?;
                if oh > 14 || om > 59 {
                    return None;
                }
                offset_minutes = sign * (oh as i32 * 60 + om as i32);
                index += 6;
            }
            _ => return None,
        }
    }
    if index != bytes.len() {
        return None;
    }

    let days = days_from_civil(year, month as u32, day as u32);
    let local_ticks = days * 864_000_000_000
        + hour * 36_000_000_000
        + minute * 600_000_000
        + second * 10_000_000
        + fraction_ticks;
    Some(DateTimeOffset::new(
        local_ticks - (offset_minutes as i64) * 600_000_000,
        offset_minutes,
    ))
}

fn take_int(bytes: &[u8], start: usize, len: usize) -> Option<i64> {
    if start + len > bytes.len() {
        return None;
    }
    let mut value: i64 = 0;
    for &b in &bytes[start..start + len] {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value * 10 + (b - b'0') as i64;
    }
    Some(value)
}

/// システムのローカルオフセット（分）。取得できない環境では 0（UTC）。
#[cfg(windows)]
pub fn local_offset_minutes() -> i32 {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    unsafe {
        let mut info: TIME_ZONE_INFORMATION = std::mem::zeroed();
        let kind = GetTimeZoneInformation(&mut info);
        let bias = info.Bias
            + if kind == 2 {
                info.DaylightBias
            } else {
                info.StandardBias
            };
        // Bias は「UTC = local + bias（分）」の符号なので反転する。
        -bias
    }
}

#[cfg(not(windows))]
pub fn local_offset_minutes() -> i32 {
    0
}

/// ログのローカル時刻スタンプ（`DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss.fff")` 相当）。
#[cfg(windows)]
pub fn now_log_stamp() -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut t: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut t);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
        )
    }
}

#[cfg(not(windows))]
pub fn now_log_stamp() -> String {
    DateTimeOffset::utc_now().to_log_stamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn o_format_roundtrip() {
        // 2026-11-07T15:15:43.0000000+09:00 = UTC 06:15:43
        let ticks = days_from_civil(2026, 11, 7) * 864_000_000_000
            + 6 * 36_000_000_000
            + 15 * 600_000_000
            + 43 * 10_000_000;
        let dto = DateTimeOffset::new(ticks, 540);
        let text = dto.to_o_string();
        assert_eq!(text, "2026-11-07T15:15:43.0000000+09:00");
        let parsed = parse_o(Some(&text)).unwrap();
        assert_eq!(parsed.utc_ticks(), dto.utc_ticks());
        assert_eq!(parsed.offset_minutes(), 540);
    }

    #[test]
    fn parse_accepts_z_and_no_offset() {
        let a = parse_o(Some("2026-11-07T06:15:43.0000000Z")).unwrap();
        let b = parse_o(Some("2026-11-07T15:15:43+09:00")).unwrap();
        assert_eq!(a, b);
        let c = parse_o(Some("2026-11-07T06:15:43")).unwrap();
        assert_eq!(a, c);
        assert!(parse_o(Some("not a date")).is_none());
        assert!(parse_o(None).is_none());
        assert!(parse_o(Some("null")).is_none());
    }

    #[test]
    fn min_value() {
        assert_eq!(DateTimeOffset::MIN.utc_ticks(), 0);
        assert_eq!(
            DateTimeOffset::MIN.to_o_string(),
            "0001-01-01T00:00:00.0000000+00:00"
        );
    }
}
