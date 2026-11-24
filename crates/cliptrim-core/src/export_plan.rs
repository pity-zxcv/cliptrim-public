//! 保存トランザクションが固定する不変の計画（C# `ExportPlan` / `ExportPlanBuilder`、
//! technical-spec §6/§7/§8.1）。UI の revision と source identity に結び付く。
//!
//! 契約:
//! - 映像: `video_in_pts <= PTS < video_out_pts_exclusive` の提示フレームを、索引上の
//!   連続 ordinal (`VideoSelection::first_ordinal`, `count`) で表す。
//! - 音声: `AudioTrackSelection::first_ordinal` は「映像区間と重なる最初の access unit」。
//!   `count` はその access unit からの連続個数で、priming を含まない。物理保存する
//!   音声パケット列は `priming_ordinal (>= 0 のとき) + [first .. first + count - 1]`。
//! - `priming_is_presented` は常に false。priming を物理保存する場合（既定）は
//!   MP4 の編集情報（media_time / skip_samples）で提示から除外し、復号器の立ち上がり
//!   だけに使う（technical-spec §7-3）。
//! - 提示時刻の原点は全トラック共通で映像の `video_in_pts`。
//! - 保存名は `ClipNaming` で一意化する。番号は一覧の並び順（`ClipSet::ordinal_of`）で、
//!   未完成クリップも番号を消費する。
//! - `sample_bytes` は物理保存する映像・音声パケットの payload 合計（priming を
//!   物理保存する指定のときだけ priming 1パケット分を含む）。`estimated_bytes` は
//!   `CapacityEstimator::estimate_bytes` の sample bytes + max(2%, 4 MiB)。
//! - 開始・終了が未設定、空・逆転、映像フレーム0件のクリップは計画に含めない。
//!   安全境界の上にない範囲と、完全に重複した範囲も計画に含めない（fail-closed）。
//!   さらに未確認の提案クリップ（`ReviewState::Pending`）は計画に含めない（不変条件 I2）。
//!   除外の判定は `ExportableClipSelector` に集約し、保存前検査と同じ規則を使う。
//! - `video_in_pts` / `video_out_pts_exclusive` は宣言された希望範囲ではなく、
//!   実際に保存するパケット列の端点（`VideoSelection::first_pts` / `last_end_pts`）
//!   になる。画面に表示した範囲＝保存される範囲を計画の段階で保証する。

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::capacity::CapacityEstimator;
use crate::editing::{ClipSet, CutRange};
use crate::identity::{SourceIdentity, Timestamp};
use crate::index::PacketIndex;
use crate::naming::ClipNaming;
use crate::planning::{CutPlanner, packet_selection};
use crate::selector;
use crate::time::TimeBase;

/// 映像の選択。PTS 昇順で連続した ordinal 区間。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoSelection {
    pub stream_index: i32,
    pub first_ordinal: i32,
    pub count: i32,
    pub first_pts: i64,
    pub last_end_pts: i64,
}

/// 音声の選択。映像区間と重なる完全な access unit に、復号準備用の先行1パケットを
/// 加える（technical-spec §7）。先行パケットは MP4 の編集情報で非提示にする。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrackSelection {
    pub stream_index: i32,
    pub first_ordinal: i32,
    pub count: i32,
    /// 先行パケット。保持しない場合は -1（C# のセンチネルと同じ）。
    pub priming_ordinal: i32,
    /// 先行パケットの PTS。保持しない場合は 0。
    pub priming_pts: i64,
    pub first_pts: i64,
    pub last_end_pts: i64,
    pub priming_is_presented: bool,
}

/// 1クリップ分の保存計画。連続 ordinal 区間で表現するため、全パケットを列挙
/// しなくても照合できる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportClip {
    pub range_id: Uuid,
    pub output_file_name: String,
    pub display_name: String,
    pub ordinal_in_list: i32,
    /// 実際に保存する映像の先頭 PTS（映像 time_base）。出力の提示時刻の原点。
    /// `video` の選択結果そのものなので、宣言値と実体が食い違わない。
    pub video_in_pts: i64,
    /// 実際に保存する映像の終端 PTS（排他）。`video_in_pts` との差が保存される長さ。
    pub video_out_pts_exclusive: i64,
    pub video_frame_count: i32,
    pub video: VideoSelection,
    pub audio: Vec<AudioTrackSelection>,
    pub sample_bytes: i64,
    pub estimated_bytes: i64,
}

impl ExportClip {
    pub fn length_seconds(&self, tb: TimeBase) -> f64 {
        tb.to_seconds(self.video_out_pts_exclusive - self.video_in_pts)
    }
}

/// 保存トランザクションが固定する不変の計画。
#[derive(Debug, Clone)]
pub struct ExportPlan {
    pub plan_id: String,
    pub source: SourceIdentity,
    pub index_version: i32,
    pub edit_revision: i32,
    pub movie_time_base: TimeBase,
    pub output_directory: String,
    pub clips: Vec<ExportClip>,
    pub created_at: Timestamp,
}

impl ExportPlan {
    pub fn total_estimated_bytes(&self) -> i64 {
        self.clips.iter().map(|c| c.estimated_bytes).sum()
    }

    pub fn total_sample_bytes(&self) -> i64 {
        self.clips.iter().map(|c| c.sample_bytes).sum()
    }
}

/// 保存計画を作るときの任意指定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportPlanOptions {
    /// 音声の復号準備用に直前1パケットを物理保存するか
    /// （technical-spec §7-2「可能なら保持する」）。既定は true。
    ///
    /// `false` のとき `AudioTrackSelection::priming_ordinal` は -1 になり、期待する
    /// 物理音声列は `first_ordinal .. first_ordinal + count - 1` だけになる。
    /// この場合 `sample_bytes` / `estimated_bytes` に priming 分は加算しない。
    ///
    /// 物理的に含めないとは、音声を切らないという意味ではない。先頭 access unit の
    /// 提示開始は共通原点より手前（本素材では 464 サンプル = 9.666ms）になるため、
    /// その分を MP4 の編集情報（elst の media_time）で先頭サンプルとして非提示にする。
    /// 保存経路が priming を持てない場合は、保存側が単一入力経路へ自動で戻し、
    /// その事実を `ExportClipResult::audio_priming_mode` に残す。
    pub include_audio_priming: bool,
}

impl Default for ExportPlanOptions {
    fn default() -> Self {
        Self {
            include_audio_priming: true,
        }
    }
}

/// `PacketIndex` と `ClipSet` から `ExportPlan` を作る（technical-spec §6/§7/§8.1）。
#[derive(Debug)]
pub struct ExportPlanBuilder {
    index: PacketIndex,
    planner: CutPlanner,
}

impl ExportPlanBuilder {
    pub fn new(index: PacketIndex) -> Self {
        let planner = CutPlanner::new(index.clone());
        Self { index, planner }
    }

    pub fn index(&self) -> &PacketIndex {
        &self.index
    }

    pub fn planner(&self) -> &CutPlanner {
        &self.planner
    }

    /// 保存計画を固定する（窓口。C# の静的 `Build`）。
    /// `created_at` が None なら現在時刻。`options` が None なら
    /// `ExportPlanOptions::default()`。
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        index: PacketIndex,
        clips: &ClipSet,
        source_file_name: &str,
        output_directory: &str,
        existing_file_names: &[String],
        created_at: Option<Timestamp>,
        options: Option<ExportPlanOptions>,
    ) -> ExportPlan {
        Self::new(index).plan(
            clips,
            output_directory,
            source_file_name,
            existing_file_names,
            created_at.unwrap_or_else(Timestamp::now),
            options,
        )
    }

    /// 保存計画を固定する（索引を保持したインスタンス版。C# のインスタンス `Build`）。
    pub fn plan(
        &self,
        clips: &ClipSet,
        output_directory: &str,
        source_file_name: &str,
        existing_file_names: &[String],
        created_at: Timestamp,
        options: Option<ExportPlanOptions>,
    ) -> ExportPlan {
        assert!(
            !output_directory.trim().is_empty(),
            "outputDirectory must not be empty"
        );
        assert!(
            !source_file_name.trim().is_empty(),
            "sourceFileName must not be empty"
        );
        let settings = options.unwrap_or_default();

        let video_time_base = self.index.video().time_base();
        let mut used_names: Vec<String> = existing_file_names.to_vec();
        let mut planned: Vec<ExportClip> = Vec::new();

        // 保存できるクリップだけを対象にする（安全境界の外・空・逆転・完全重複は除外）。
        // 判定は UI の保存前検査と同じ規則を使う（ExportableClipSelector）。
        let exportable = selector::select(&self.planner, clips);
        let exportable_ids: std::collections::HashSet<Uuid> =
            exportable.iter().map(|c| c.id).collect();

        for clip in clips.ordered_clips() {
            if !exportable_ids.contains(&clip.id) {
                continue;
            }
            let (Some(start), Some(end)) = (clip.start_pts, clip.end_pts) else {
                continue;
            };
            if end <= start {
                continue;
            }

            let Some((video_first, video_count)) =
                packet_selection::video_range(self.index.video(), start, end)
            else {
                continue;
            };

            let ordinal = clips.ordinal_of(clip.id) as i32;
            let candidate_name =
                ClipNaming::build_file_name(source_file_name, ordinal, clip.name.as_deref());
            let output_file_name = ClipNaming::make_unique(&candidate_name, &used_names);
            used_names.push(output_file_name.clone());

            let video_packets = self.index.video().packets();
            let first_packet = video_packets[video_first];
            let last_packet = video_packets[video_first + video_count - 1];
            let selection = VideoSelection {
                stream_index: self.index.video().descriptor().index,
                first_ordinal: video_first as i32,
                count: video_count as i32,
                first_pts: first_packet.pts,
                last_end_pts: last_packet.end_pts(),
            };

            let mut sample_bytes =
                packet_selection::sum_bytes(self.index.video(), video_first, video_count);
            let mut audio_selections = Vec::new();
            for audio in self.index.audio_tracks() {
                let Some((audio_first, audio_count)) =
                    packet_selection::audio_range(audio, start, end, video_time_base)
                else {
                    continue;
                };

                let priming_ordinal = if settings.include_audio_priming {
                    packet_selection::priming_ordinal(audio_first)
                        .map(|o| o as i32)
                        .unwrap_or(-1)
                } else {
                    -1
                };
                let priming_pts = if priming_ordinal >= 0 {
                    audio.packets()[priming_ordinal as usize].pts
                } else {
                    0
                };
                if priming_ordinal >= 0 {
                    sample_bytes = sample_bytes
                        .checked_add(audio.packets()[priming_ordinal as usize].size as i64)
                        .expect("checked(sampleBytes + priming size) overflowed");
                }
                sample_bytes = sample_bytes
                    .checked_add(packet_selection::sum_bytes(audio, audio_first, audio_count))
                    .expect("checked(sampleBytes + audio bytes) overflowed");

                audio_selections.push(AudioTrackSelection {
                    stream_index: audio.descriptor().index,
                    first_ordinal: audio_first as i32,
                    count: audio_count as i32,
                    priming_ordinal,
                    priming_pts,
                    first_pts: audio.packets()[audio_first].pts,
                    last_end_pts: audio.packets()[audio_first + audio_count - 1].end_pts(),
                    priming_is_presented: false,
                });
            }

            planned.push(ExportClip {
                range_id: clip.id,
                output_file_name,
                display_name: display_name_of(clip, ordinal),
                ordinal_in_list: ordinal,
                // 宣言値ではなく実際に保存するパケット列の端点を使う（表示範囲＝保存範囲）。
                video_in_pts: selection.first_pts,
                video_out_pts_exclusive: selection.last_end_pts,
                video_frame_count: video_count as i32,
                video: selection,
                audio: audio_selections,
                sample_bytes,
                estimated_bytes: CapacityEstimator::estimate_bytes(sample_bytes),
            });
        }

        let plan_id = compute_plan_id(
            self.index.source(),
            clips.revision,
            output_directory,
            &planned,
        );
        ExportPlan {
            plan_id,
            source: self.index.source().clone(),
            index_version: self.index.version(),
            edit_revision: clips.revision,
            movie_time_base: self.index.movie_time_base(),
            output_directory: output_directory.to_string(),
            clips: planned,
            created_at,
        }
    }
}

/// 一覧に出す名前。名前が無ければ `clipNN`。
fn display_name_of(clip: &CutRange, ordinal: i32) -> String {
    match &clip.name {
        Some(name) if !name.trim().is_empty() => name.trim().to_string(),
        _ => format!("clip{ordinal:02}"),
    }
}

/// 計画ID（Guid 文字列）。保存・検証・receipt を結び付ける（technical-spec §8.2）。
/// 元動画の同一性・revision・出力先・選択区間・保存名を入力にした決定的な値で、
/// 同じ内容の計画を組み直しても同じIDになる。
fn compute_plan_id(
    source: &SourceIdentity,
    revision: i32,
    output_directory: &str,
    clips: &[ExportClip],
) -> String {
    let mut builder = String::with_capacity(256);
    builder.push_str(&source.canonical_path);
    builder.push('|');
    builder.push_str(&source.sha256);
    builder.push('|');
    builder.push_str(&source.size.to_string());
    builder.push('|');
    builder.push_str(&revision.to_string());
    builder.push('|');
    builder.push_str(output_directory);
    for clip in clips {
        builder.push('|');
        builder.push_str(&clip.range_id.simple().to_string());
        builder.push('@');
        builder.push_str(&clip.video_in_pts.to_string());
        builder.push('-');
        builder.push_str(&clip.video_out_pts_exclusive.to_string());
        builder.push(':');
        builder.push_str(&clip.output_file_name);
        for audio in &clip.audio {
            builder.push(':');
            builder.push_str(&audio.stream_index.to_string());
            builder.push(',');
            builder.push_str(&audio.priming_ordinal.to_string());
            builder.push(',');
            builder.push_str(&audio.first_ordinal.to_string());
            builder.push(',');
            builder.push_str(&audio.count.to_string());
        }
    }

    let hash = Sha256::digest(builder.as_bytes());
    // 同じ入力からは同じ PlanId になる（再実行しても receipt と計画が対応する）。
    // C# `new Guid(hash.AsSpan(0, 16)).ToString("D")` — Guid の最初の3フィールドは
    // little-endian 解釈なので `Uuid::from_bytes_le` で一致させる。
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    Uuid::from_bytes_le(bytes).hyphenated().to_string()
}
