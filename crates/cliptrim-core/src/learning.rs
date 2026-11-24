//! 学習・提案の共有型（C# `ClipTrim.Core.Abstractions.LearningAbstractions` の型部分）。
//! 特徴抽出・学習・提案のアルゴリズムは R1 の仕事。ここには型だけを置く。
//!
//! 学習は fail-open: 特徴抽出・学習・提案の失敗で編集・保存を止めない（不変条件 I5）。

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::identity::{SourceIdentity, Timestamp};

/// 自動化レベル（docs/auto-cut-learning-plan.md §5.7）。学習例の件数と評価成績で昇降格する。
/// どのレベルでも保存の開始と元動画の削除は人の明示操作（不変条件 I3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AutomationLevel {
    /// 0 収集中。記録のみで提案は出さない。
    Collecting = 0,
    /// 1 提案。タイムラインに提案を表示し、採用は1件ずつ。
    Suggest = 1,
    /// 2 下書き。開いた時点で提案を未確認クリップとして配置し、確認モードを開始する。
    Draft = 2,
    /// 3 連続確認。未処理の録画の提案を先回り計算し、確認 → 保存 → 次へを連続で進める。
    Queue = 3,
}

/// 提案された 1 つの範囲。端点は必ず安全境界の上にある（auto-cut-learning-plan §5.4）。
#[derive(Debug, Clone, PartialEq)]
pub struct SuggestedRange {
    /// 提案 ID。`CutRange::suggestion_id` と保存記録の対応付けに使う。
    pub suggestion_id: Uuid,
    /// 開始 PTS（映像 time_base）。
    pub start_pts: i64,
    /// 終了 PTS（映像 time_base、排他）。
    pub end_pts: i64,
    /// 信頼度（範囲内の平均確率と両端の落差から求める）。
    pub confidence: f64,
    /// 提案の理由（人に説明できる文）。
    pub reasons: Vec<String>,
}

/// 録画 1 本分の提案一式（auto-cut-learning-plan §3）。
#[derive(Debug, Clone)]
pub struct SuggestionSet {
    /// 対象の元動画。
    pub source: SourceIdentity,
    /// 提案を作ったモデルの ID。モデル無し（層Aのみ）なら空文字。
    pub model_id: String,
    /// 提案を出したときの自動化レベル。
    pub level: AutomationLevel,
    /// 提案する保存範囲。
    pub ranges: Vec<SuggestedRange>,
    /// 安全境界間セグメントごとの「残す」確率（スコア帯の表示と学習記録に使う）。
    pub segment_scores: Vec<f32>,
    /// 提案の作成時刻（`Timestamp::utc_ticks`）。世代管理に使う。
    pub created_at_utc_ticks: i64,
}

/// 学習の現在の状態（ヘッダーのチップと学習パネルの表示に使う。auto-cut-learning-plan §7.3）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearningStatus {
    /// 現在の自動化レベル。
    pub level: AutomationLevel,
    /// 学習例（録画）の数。
    pub example_count: i32,
    /// 次のレベルに必要な学習例の数。
    pub required_example_count: i32,
    /// 現在使っているモデルの ID。無ければ None。
    pub model_id: Option<String>,
    /// 最後に評価した時刻（`Timestamp::utc_ticks`）。無ければ None。
    pub last_evaluated_at_utc_ticks: Option<i64>,
    /// 人に読ませる 1 行の要約（「学習 12 本・提案」など）。
    pub summary: String,
}

// ---------------------------------------------------------------------------
// 基礎信号（C# `ClipTrim.Core.Learning.SegmentGrid` / `BaseSignals` 系）。
// media の BaseSignalExtractor が作り、storage の FeatureStore と学習側
// （FeatureBuilder / Trainer）が読む共有データ形。セグメント数の一致など
// 契約違反は C# の ArgumentException と同じく panic にする。
// ---------------------------------------------------------------------------

/// 安全境界で区切られた区間（セグメント）の列。学習の単位
/// （C# `SegmentGrid`）。
///
/// このアプリで切れる位置は安全境界（映像の独立復号開始点）だけなので、
/// 「隣り合う境界に挟まれた区間ごとに残す／捨てるの 2 値」を当てれば保存範囲を
/// 決められる（docs/auto-cut-learning-plan.md §1）。
///
/// 点列は「映像先頭 → 各安全境界 → 映像終端」の昇順・重複なし。セグメント i は
/// `[点 i, 点 i+1)` で、`count()` は `点数 - 1`。
/// 負の PTS（B フレームの composition offset など）もそのまま扱う。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentGrid {
    points: Vec<i64>,
}

impl SegmentGrid {
    /// `boundary_pts`: 安全境界の PTS（映像 time_base）。順不同・重複可。
    /// 端点（先頭・終端）は含めない。映像の外に出る境界は捨てる。
    pub fn new(
        boundary_pts: impl IntoIterator<Item = i64>,
        video_start_pts: i64,
        video_end_pts: i64,
    ) -> Self {
        let mut interior: Vec<i64> = boundary_pts
            .into_iter()
            .filter(|pts| *pts > video_start_pts && *pts < video_end_pts)
            .collect();
        interior.sort_unstable();
        interior.dedup();

        if video_end_pts <= video_start_pts {
            // 空の映像。セグメント 0 個として扱う。
            return Self {
                points: vec![video_start_pts],
            };
        }

        let mut points = Vec::with_capacity(interior.len() + 2);
        points.push(video_start_pts);
        points.extend(interior);
        points.push(video_end_pts);
        Self { points }
    }

    /// 区切りの点（昇順）。点数は `count() + 1`。
    pub fn points(&self) -> &[i64] {
        &self.points
    }

    /// セグメント数。
    pub fn count(&self) -> usize {
        self.points.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// セグメント `index` の開始 PTS（包含）。範囲外は panic（C# と同じ契約）。
    pub fn start_pts(&self, index: usize) -> i64 {
        assert!(index < self.count(), "セグメントの範囲外です");
        self.points[index]
    }

    /// セグメント `index` の終了 PTS（排他）。
    pub fn end_pts_exclusive(&self, index: usize) -> i64 {
        assert!(index < self.count(), "セグメントの範囲外です");
        self.points[index + 1]
    }

    /// 点 `pts` を含むセグメントの番号。`pts` が映像終端以上なら `count()`。
    pub fn index_containing(&self, pts: i64) -> usize {
        if self.count() == 0 {
            return 0;
        }
        if pts <= self.points[0] {
            return 0;
        }
        if pts >= self.points[self.points.len() - 1] {
            return self.count();
        }

        // max{i | 点 i <= pts}
        match self.points.binary_search(&pts) {
            Ok(i) => i,
            Err(i) => i - 1,
        }
    }

    /// 範囲の端 `pts` に対応する「区切りの番号」（0〜`count()`）。
    /// 一致する区切りが無ければ -1（安全境界の上に無い）。
    pub fn point_index(&self, pts: i64) -> i64 {
        let index = self.index_containing(pts);
        if index < self.points.len() && self.points[index] == pts {
            index as i64
        } else {
            -1
        }
    }

    /// 保存に成功した範囲（和集合）からセグメントごとの「残す」ラベルを作る。
    /// 範囲は安全境界の上にある前提。境界上に無い端は最も近い内側の区切りへ丸める。
    pub fn build_keep_mask(&self, kept_ranges: impl IntoIterator<Item = (i64, i64)>) -> Vec<bool> {
        let mut mask = vec![false; self.count()];
        for (start_pts, end_pts_exclusive) in kept_ranges {
            if end_pts_exclusive <= start_pts {
                continue;
            }
            let first = self.index_containing(start_pts);
            let last = self.index_containing(end_pts_exclusive).min(self.count());
            for slot in &mut mask[first..last] {
                *slot = true;
            }
        }
        mask
    }

    /// 「残す」が連続する区間を保存範囲 `(start_pts, end_pts_exclusive)` へ戻す。
    /// マスクの長さがセグメント数と違う場合は panic（C# の ArgumentException 相当）。
    pub fn runs_of(&self, mask: &[bool]) -> Vec<(i64, i64)> {
        assert!(
            mask.len() == self.count(),
            "マスクの長さがセグメント数と一致しません"
        );
        let mut runs = Vec::new();
        let mut index = 0;
        while index < mask.len() {
            if !mask[index] {
                index += 1;
                continue;
            }
            let start = index;
            while index < mask.len() && mask[index] {
                index += 1;
            }
            runs.push((self.start_pts(start), self.end_pts_exclusive(index - 1)));
        }
        runs
    }

    /// セグメント `index` の長さ（tick）。
    pub fn length_ticks(&self, index: usize) -> i64 {
        self.end_pts_exclusive(index) - self.start_pts(index)
    }

    /// 点列の張り（tick）。最後の点 − 最初の点。
    pub fn span_ticks(&self) -> i64 {
        self.points[self.points.len() - 1] - self.points[0]
    }
}

/// 録画 1 本分の基礎信号（docs/auto-cut-learning-plan.md §4.2）。
/// 保存形式と 1:1 に対応する（C# `BaseSignals`）。
///
/// 配列の添字はすべて `SegmentGrid` のセグメント番号に揃える。セグメント数が
/// `segment_count()` と一致しない配列は壊れた記録として扱い、読み込み時に捨てる。
#[derive(Debug, Clone)]
pub struct BaseSignals {
    pub grid: SegmentGrid,
    pub header: BaseSignalHeader,
    pub video: BaseSignalVideo,
    /// 音声トラックごとの信号（最大 `MAXIMUM_AUDIO_TRACKS` 本。音声なしなら空）。
    pub audio: Vec<BaseSignalAudio>,
}

impl BaseSignals {
    /// この記録の形式（`FEATURE_SCHEMA_VERSION` とは別。保存形式と特徴量定義の版）。
    pub const SCHEMA_VERSION: i32 = 1;

    /// 特徴量の定義の版。FeatureBuilder が作り方を変えたら上げる。
    /// 2: キーフレーム比・最大フレーム比・無音率・帯域比・音声レートも録画内正規化へ。
    pub const FEATURE_SCHEMA_VERSION: i32 = 2;

    /// 音声トラックの上限（計画書 §4.2 の「最大 4」）。
    pub const MAXIMUM_AUDIO_TRACKS: usize = 4;

    /// セグメント数の一致を確認して作る。ずれている場合は panic
    /// （C# の ArgumentException と同じ、プログラム上の契約違反）。
    pub fn new(
        grid: SegmentGrid,
        header: BaseSignalHeader,
        video: BaseSignalVideo,
        audio: Vec<BaseSignalAudio>,
    ) -> Self {
        assert_eq!(
            video.segment_count,
            grid.count(),
            "映像信号のセグメント数 {} が区間数 {} と一致しません",
            video.segment_count,
            grid.count()
        );
        for track in &audio {
            assert_eq!(
                track.segment_count,
                grid.count(),
                "音声信号のセグメント数 {} が区間数 {} と一致しません",
                track.segment_count,
                grid.count()
            );
        }
        Self {
            grid,
            header,
            video,
            audio,
        }
    }

    /// セグメント数。
    pub fn segment_count(&self) -> usize {
        self.grid.count()
    }

    /// 音声が 1 本も無い録画か。特徴量では全ゼロとして扱う。
    pub fn has_audio(&self) -> bool {
        !self.audio.is_empty()
    }
}

/// 録画レベルの情報（計画書 §4.2 の「境界」「メタ」）。
#[derive(Debug, Clone, PartialEq)]
pub struct BaseSignalHeader {
    /// 映像 time_base の分子。
    pub video_time_base_numerator: i32,
    /// 映像 time_base の分母。
    pub video_time_base_denominator: i32,
    /// 映像終端の PTS（排他）。
    pub video_end_pts: i64,
    /// 元動画のファイル名（プロファイル判定に使う）。
    pub file_name: String,
    /// 元動画のフォルダ（プロファイル判定に使う）。
    pub directory: String,
    /// 映像の幅。不明なら 0。
    pub width: i32,
    /// 映像の高さ。不明なら 0。
    pub height: i32,
    /// fps の分子。不明なら 0。
    pub frame_rate_numerator: i32,
    /// fps の分母。不明なら 0。
    pub frame_rate_denominator: i32,
    /// この信号を取った時刻。
    pub captured_at: Timestamp,
}

/// セグメントごとの映像パケット統計（`PacketIndex::video` から追加コスト 0 で作れる）。
#[derive(Debug, Clone, PartialEq)]
pub struct BaseSignalVideo {
    /// セグメント数。
    pub segment_count: usize,
    /// セグメント内の合計バイト。
    pub total_bytes: Vec<i64>,
    /// セグメント内のキーフレームのバイト合計。
    pub key_frame_bytes: Vec<i64>,
    /// セグメント内の最大フレームバイト。
    pub max_frame_bytes: Vec<i32>,
    /// セグメント内のフレーム数。
    pub frame_count: Vec<i32>,
}

/// セグメントごとの音声パケット統計と、50 ms フレームの音声特徴（計画書 §4.2）。
#[derive(Debug, Clone, PartialEq)]
pub struct BaseSignalAudio {
    /// セグメント数。
    pub segment_count: usize,
    /// セグメント内の合計バイト。
    pub packet_bytes: Vec<i64>,
    /// 音声フレームの開始 PTS（映像 time_base へ換算済み）。
    pub frame_start_pts: Vec<i64>,
    /// 音声フレーム 1 個の長さ（映像 time_base）。
    pub frame_length_pts: i64,
    /// フレームごとの RMS（dBFS、-100〜0）。
    pub rms_db: Vec<f32>,
    /// フレームごとのピーク（0〜1）。
    pub peak: Vec<f32>,
    /// フレームごとのゼロ交差率（0〜1）。
    pub zero_crossing_rate: Vec<f32>,
    /// 帯域エネルギー（dBFS）。フレームごとに 6 本
    /// （150 / 400 / 1000 / 2500 / 6000 Hz の区切り）。長さは `frame_count * 6`。
    pub band_energy_db: Vec<f32>,
    /// フレームごとのスペクトルフラックス（0〜1 目安）。
    pub spectral_flux: Vec<f32>,
}

impl BaseSignalAudio {
    /// 1 フレームあたりの帯域数（`band_energy_db` の係数）。
    pub const BAND_COUNT: usize = 6;

    /// フレーム数。
    pub fn frame_count(&self) -> usize {
        self.frame_start_pts.len()
    }
}
