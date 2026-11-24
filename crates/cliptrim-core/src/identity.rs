//! 元ファイルの識別情報（C# `ClipTrim.Core.SourceIdentity`）。
//! パス・サイズ・更新時刻だけで同一内容と判定しない（design §8）。
//!
//! 録画の実体キーは `LearningSignalCache.KeyOf` と同じ式:
//! `パス（大文字）|サイズ|更新時刻の UtcTicks`。SHA-256 は保存時点で未確定の
//! ことがあるため、保存前に効く仕組み（学習の記録対象外など）に SHA は使わない
//! （不変条件、AGENTS.md）。

/// UTC の時刻。内部表現は .NET と同じ「0001-01-01 からの 100ns tick」に統一し、
/// `SourceIdentity::key_of` が C# 版と同じ文字列を作れるようにする。
///
/// 永続化（セッション JSON の "O" 形式文字列、CLI の `lastWriteTime` など）への
/// 変換は storage/cli 側の DTO が担う。ここでは数値（tick）として保持する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp {
    /// 0001-01-01T00:00:00Z からの 100ns tick（.NET `DateTimeOffset.UtcTicks` と同じ）。
    utc_ticks: i64,
}

impl Timestamp {
    /// .NET epoch（0001-01-01T00:00:00Z）からの 100ns tick。
    pub const fn from_utc_ticks(utc_ticks: i64) -> Self {
        Self { utc_ticks }
    }

    /// .NET `DateTimeOffset.UtcTicks` に相当する値。
    pub const fn utc_ticks(self) -> i64 {
        self.utc_ticks
    }

    /// .NET epoch → Unix epoch（1970-01-01）の差。100ns tick では 621355968000000000。
    pub const UNIX_EPOCH_TICKS: i64 = 621_355_968_000_000_000;
    /// .NET epoch → Win32 FILETIME epoch（1601-01-01）の差。504911232000000000。
    pub const FILETIME_EPOCH_TICKS: i64 = 504_911_232_000_000_000;

    /// 現在時刻（C# `DateTimeOffset.Now` に対応。UTC tick）。
    pub fn now() -> Self {
        Self::from_system_time(std::time::SystemTime::now())
    }

    /// `SystemTime` から変換（unix epoch 基準）。epoch 前は saturating で 0。
    pub fn from_system_time(time: std::time::SystemTime) -> Self {
        let ticks = match time.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => Self::UNIX_EPOCH_TICKS + (d.as_nanos() / 100) as i64,
            Err(e) => Self::UNIX_EPOCH_TICKS - (e.duration().as_nanos() / 100) as i64,
        };
        Self { utc_ticks: ticks }
    }

    /// Win32 FILETIME（1601-01-01 からの 100ns tick）から変換。
    pub const fn from_filetime(filetime: u64) -> Self {
        Self {
            utc_ticks: filetime as i64 + Self::FILETIME_EPOCH_TICKS,
        }
    }

    /// Win32 FILETIME へ戻す。負になる値は 0 へ飽和。
    pub fn to_filetime(self) -> u64 {
        self.utc_ticks
            .saturating_sub(Self::FILETIME_EPOCH_TICKS)
            .max(0) as u64
    }
}

/// 元ファイルの識別情報。
///
/// `sha256` は開いた直後は未計算（空文字列）であり得る。
/// 永続化の wire 形式は storage の DTO が持つ（C# 版も SourceIdentity を直接
/// シリアライズせず `SessionSourceFile` などへ写している）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIdentity {
    pub canonical_path: String,
    pub volume_serial: String,
    pub file_id: String,
    pub size: i64,
    /// `Timestamp::utc_ticks`（.NET `DateTimeOffset.UtcTicks` と同じ値）。
    pub last_write_utc_ticks: i64,
    pub captured_at_utc_ticks: i64,
    pub sha256: String,
}

impl SourceIdentity {
    pub fn new(
        canonical_path: impl Into<String>,
        volume_serial: impl Into<String>,
        file_id: impl Into<String>,
        size: i64,
        last_write_time: Timestamp,
        captured_at: Timestamp,
        sha256: impl Into<String>,
    ) -> Self {
        Self {
            canonical_path: canonical_path.into(),
            volume_serial: volume_serial.into(),
            file_id: file_id.into(),
            size,
            last_write_utc_ticks: last_write_time.utc_ticks(),
            captured_at_utc_ticks: captured_at.utc_ticks(),
            sha256: sha256.into(),
        }
    }

    pub fn last_write_time(&self) -> Timestamp {
        Timestamp::from_utc_ticks(self.last_write_utc_ticks)
    }

    pub fn captured_at(&self) -> Timestamp {
        Timestamp::from_utc_ticks(self.captured_at_utc_ticks)
    }

    /// 全ファイル SHA-256 を計算済みか。開いた直後は未計算（空）であり得る。
    pub fn has_content_fingerprint(&self) -> bool {
        !self.sha256.is_empty()
    }

    /// 内容同一性の判定。指紋が未計算（空）の場合は「同一」と判定しない。
    /// 全読みは保存前・削除前だけ行い、開くたびには計算しない（technical-spec §8）。
    pub fn same_content_as(&self, other: &SourceIdentity) -> bool {
        self.has_content_fingerprint()
            && other.has_content_fingerprint()
            && self.size == other.size
            && self.sha256.eq_ignore_ascii_case(&other.sha256)
    }

    /// 指紋を後から確定したコピーを返す。
    pub fn with_fingerprint(&self, sha256: impl Into<String>) -> Self {
        let mut copy = self.clone();
        copy.sha256 = sha256.into();
        copy
    }

    /// 同じ実体ファイルか（ボリューム + ファイル ID）。
    pub fn same_file_as(&self, other: &SourceIdentity) -> bool {
        self.volume_serial
            .eq_ignore_ascii_case(&other.volume_serial)
            && self.file_id.eq_ignore_ascii_case(&other.file_id)
    }

    /// 元動画の識別から作る実体キー（C# `LearningSignalCache.KeyOf` と同じ式）。
    /// SHA-256 は未計算のことがあるので使わない。
    ///
    /// 形式: `パスを大文字化|サイズ|更新時刻の UtcTicks`
    pub fn key_of(&self) -> String {
        format!(
            "{}|{}|{}",
            self.canonical_path.to_uppercase(),
            self.size,
            self.last_write_utc_ticks
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> SourceIdentity {
        SourceIdentity::new(
            r"D:\obs\replay.mp4",
            "FAKEVOL",
            "12345",
            2_378_388_311,
            Timestamp::from_utc_ticks(639_000_000_000_000_000),
            Timestamp::from_utc_ticks(639_000_000_000_000_001),
            "",
        )
    }

    #[test]
    fn key_of_matches_csharp_expression() {
        // LearningSignalCache.KeyOf: path.ToUpperInvariant()|size|lastWrite.UtcTicks
        assert_eq!(
            identity().key_of(),
            r"D:\OBS\REPLAY.MP4|2378388311|639000000000000000"
        );
    }

    #[test]
    fn fingerprint_empty_means_not_computed() {
        let a = identity();
        let b = a.clone();
        assert!(!a.has_content_fingerprint());
        assert!(!a.same_content_as(&b)); // 指紋が無いと同一と言わない
        let a2 = a.with_fingerprint("ABC");
        let b2 = b.with_fingerprint("abc");
        assert!(a2.same_content_as(&b2));
        assert!(a.same_file_as(&b));
    }

    #[test]
    fn filetime_epoch_offsets() {
        // FILETIME 0 は 1601-01-01 = .NET tick 504911232000000000。
        assert_eq!(
            Timestamp::from_filetime(0).utc_ticks(),
            Timestamp::FILETIME_EPOCH_TICKS
        );
        // Unix epoch の FILETIME は 116444736000000000。
        assert_eq!(
            Timestamp::UNIX_EPOCH_TICKS - Timestamp::FILETIME_EPOCH_TICKS,
            116_444_736_000_000_000
        );
        let unix_epoch = Timestamp::from_system_time(std::time::UNIX_EPOCH);
        assert_eq!(unix_epoch.utc_ticks(), Timestamp::UNIX_EPOCH_TICKS);
    }
}
