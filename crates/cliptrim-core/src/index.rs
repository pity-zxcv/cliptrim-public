//! 元動画のパケット索引（C# `ClipTrim.Core.PacketIndex`）。
//! 安全境界（映像の独立復号開始点）を含む。

use crate::error::ClipTrimError;
use crate::identity::SourceIdentity;
use crate::packets::PacketTrack;
use crate::time::{MediaTime, TimeBase};

/// 元動画のパケット索引。安全境界（映像の独立復号開始点）を含む。
#[derive(Debug, Clone)]
pub struct PacketIndex {
    source: SourceIdentity,
    tracks: Vec<PacketTrack>,
    /// 映像の安全境界 PTS（昇順、映像 time_base）。
    safe_boundary_pts: Vec<i64>,
    /// 出力の共通 timescale。映像・音声の両方を正確に表現できる値を候補にする（technical-spec §6）。
    movie_time_base: TimeBase,
    version: i32,
    video_index: usize,
}

impl PacketIndex {
    pub fn recording_key(&self) -> String {
        self.source.key_of()
    }
    pub fn source_path(&self) -> &str {
        &self.source.canonical_path
    }
    pub fn iter_tracks(&self) -> impl ExactSizeIterator<Item = &PacketTrack> {
        self.tracks.iter()
    }

    /// 索引フォーマットの現行版（C# `PacketIndex.CurrentVersion`）。
    pub const CURRENT_VERSION: i32 = 1;

    /// 映像トラックを含まない索引は作れない。
    pub fn new(
        source: SourceIdentity,
        tracks: Vec<PacketTrack>,
        safe_boundary_pts: Vec<i64>,
        movie_time_base: TimeBase,
    ) -> Result<Self, ClipTrimError> {
        Self::with_version(
            source,
            tracks,
            safe_boundary_pts,
            movie_time_base,
            Self::CURRENT_VERSION,
        )
    }

    pub fn with_version(
        source: SourceIdentity,
        tracks: Vec<PacketTrack>,
        safe_boundary_pts: Vec<i64>,
        movie_time_base: TimeBase,
        version: i32,
    ) -> Result<Self, ClipTrimError> {
        let video_index = tracks
            .iter()
            .position(|t| t.descriptor().is_video())
            .ok_or(ClipTrimError::MissingVideoTrack)?;
        Ok(Self {
            source,
            tracks,
            safe_boundary_pts,
            movie_time_base,
            version,
            video_index,
        })
    }

    pub fn source(&self) -> &SourceIdentity {
        &self.source
    }

    pub fn version(&self) -> i32 {
        self.version
    }

    pub fn tracks(&self) -> &[PacketTrack] {
        &self.tracks
    }

    pub fn video(&self) -> &PacketTrack {
        &self.tracks[self.video_index]
    }

    pub fn audio_tracks(&self) -> impl Iterator<Item = &PacketTrack> {
        self.tracks.iter().filter(|t| t.descriptor().is_audio())
    }

    /// 映像の安全境界 PTS（昇順、映像 time_base）。
    pub fn safe_boundary_pts(&self) -> &[i64] {
        &self.safe_boundary_pts
    }

    pub fn movie_time_base(&self) -> TimeBase {
        self.movie_time_base
    }

    /// 映像の提示終端（最後のフレームの PTS + duration、排他）。
    pub fn video_end(&self) -> MediaTime {
        self.video().end_time()
    }

    /// 全音声トラックの提示終端のうち最も遅いもの。音声が無ければ映像の終端。
    pub fn audio_end(&self) -> MediaTime {
        self.audio_tracks()
            .map(PacketTrack::end_time)
            .max()
            .unwrap_or_else(|| self.video().end_time())
    }

    /// 映像の平均フレーム間隔（tick）。1フレームの大きさを索引から求める。
    pub fn nominal_frame_duration(&self) -> i64 {
        let video = self.video();
        if video.count() >= 2 {
            let delta = video.packets()[1].pts - video.packets()[0].pts;
            if delta > 0 {
                return delta;
            }
        }
        1
    }

    pub fn estimated_total_bytes(&self) -> i64 {
        self.tracks.iter().map(PacketTrack::total_bytes).sum()
    }
}
