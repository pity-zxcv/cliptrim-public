//! 学習済みモデルの型（C# `TrainedModel` / `TreeSplit` / `DecoderParameters` /
//! `EvaluationMetrics` / `PositionAnchor` / `TrainedModelKind`）。

use serde::{Deserialize, Serialize};

use crate::dotnet_time::DateTimeOffset;

/// 特徴量定義の版（`cliptrim_core::learning::BaseSignals::FEATURE_SCHEMA_VERSION` と常に一致させる）。
pub const FEATURE_SET_VERSION: i32 = cliptrim_core::learning::BaseSignals::FEATURE_SCHEMA_VERSION;

/// 1 セグメントあたりの特徴量の次元（C# `FeatureBuilder.FeatureCount` = `FeatureNames.Count`）。
/// 位置 8 ＋ 映像 4 ＋ 音声 4 トラック × 8 ＋ 文脈 6 信号 × 9。
pub const FEATURE_COUNT: usize = 98;

/// モデルの種類（保存形式の判別子）（C# `TrainedModelKind`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrainedModelKind {
    /// 層 A のみ（位置の癖）。学習例が少ないとき。
    PositionPrior = 0,
    /// 層 A ＋ロジスティック回帰（層 B-1）。
    Logistic = 1,
    /// 層 A ＋勾配ブースティング木（層 B-2。CV で上回ったときだけ）。
    BoostedTrees = 2,
}

impl TrainedModelKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::PositionPrior => "PositionPrior",
            Self::Logistic => "Logistic",
            Self::BoostedTrees => "BoostedTrees",
        }
    }

    /// `Enum.TryParse(ignoreCase)` 相当。解釈できない値は None。
    pub fn parse(text: Option<&str>) -> Option<Self> {
        match text {
            Some(t) if t.eq_ignore_ascii_case("PositionPrior") => Some(Self::PositionPrior),
            Some(t) if t.eq_ignore_ascii_case("Logistic") => Some(Self::Logistic),
            Some(t) if t.eq_ignore_ascii_case("BoostedTrees") => Some(Self::BoostedTrees),
            _ => None,
        }
    }
}

/// 木 1 本の中のノード。葉は `feature` が -1（C# `TreeSplit`）。
/// JSON はモデルファイルへそのまま展開される（`JsonStringEnumConverter` 無しの数値フィールドのみ）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct TreeSplit {
    /// 分割に使う特徴。葉なら -1。
    pub feature: i32,
    /// しきい値（標準化後の値）。
    pub threshold: f64,
    /// しきい値以下の子。
    pub left: i32,
    /// しきい値より大きい子。
    pub right: i32,
    /// 葉の出力。
    pub value: f64,
}

/// 層 A（位置の癖）の基準にする端（C# `PositionAnchor`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionAnchor {
    /// 録画の末尾から測る（リプレイバッファーの典型。既定）。
    FromEnd = 0,
    /// 録画の先頭から測る。
    FromStart = 1,
}

impl PositionAnchor {
    pub fn name(self) -> &'static str {
        match self {
            Self::FromEnd => "FromEnd",
            Self::FromStart => "FromStart",
        }
    }

    pub fn parse(text: Option<&str>) -> Option<Self> {
        match text {
            Some(t) if t.eq_ignore_ascii_case("FromStart") => Some(Self::FromStart),
            Some(t) if t.eq_ignore_ascii_case("FromEnd") => Some(Self::FromEnd),
            _ => None,
        }
    }
}

/// 復号のパラメーター（C# `DecoderParameters`）。交差検証の格子探索で選び、モデルと一緒に保存する。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DecoderParameters {
    /// 捨てる→残す の切り替え罰則 λ_on。
    pub on_penalty: f64,
    /// 残す→捨てる の切り替え罰則 λ_off。
    pub off_penalty: f64,
    /// 「残すべきものを捨てる」側のコストに掛ける係数 w_keep。
    pub keep_weight: f64,
    /// 残す確率のしきい値（これ未満は残さない）。
    pub keep_threshold: f64,
    /// 最短長（秒）。過去クリップ長の 5 パーセンタイル。
    pub minimum_length_seconds: f64,
    /// 本数の上限。0 なら無制限。
    pub maximum_clip_count: i32,
    /// この長さ以下の隙間は結合する（秒）。
    pub merge_gap_seconds: f64,
}

impl Default for DecoderParameters {
    /// 既定値（計画書 §5.4 の提案値）。
    fn default() -> Self {
        Self {
            on_penalty: 2.0,
            off_penalty: 1.0,
            keep_weight: 2.0,
            keep_threshold: 0.5,
            minimum_length_seconds: 0.0,
            maximum_clip_count: 0,
            merge_gap_seconds: 0.0,
        }
    }
}

/// 評価の指標（C# `EvaluationMetrics`）。すべて録画単位で計算する。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EvaluationMetrics {
    /// クリップ再現率（最重要）。
    pub clip_recall: f64,
    /// クリップ適合率。
    pub clip_precision: f64,
    /// 秒の被覆率。
    pub second_coverage: f64,
    /// 対応したクリップの開始・終了のずれ（セグメント数）の中央値。
    pub boundary_error_median_segments: f64,
    /// 無修正率。
    pub unchanged_rate: f64,
    /// 評価に使った録画の数。
    pub recording_count: i32,
    /// IoU ≥ 0.5 で対応した正解クリップの数。
    pub true_positive: i32,
    /// 対応する提案が無かった正解クリップの数。
    pub false_negative: i32,
    /// 対応する正解が無かった提案の数。
    pub false_positive: i32,
    /// クリップ単位の F2（再現率重視。β=2）。
    pub f2: f64,
}

impl Default for EvaluationMetrics {
    /// 提案も正解も無いときの値（C# `EvaluationMetrics.Empty`）。
    fn default() -> Self {
        Self {
            clip_recall: 0.0,
            clip_precision: 0.0,
            second_coverage: 0.0,
            boundary_error_median_segments: 0.0,
            unchanged_rate: 0.0,
            recording_count: 0,
            true_positive: 0,
            false_negative: 0,
            false_positive: 0,
            f2: 0.0,
        }
    }
}

impl EvaluationMetrics {
    pub fn empty() -> Self {
        Self::default()
    }

    /// 正解クリップの数。
    pub fn actual_count(&self) -> i32 {
        self.true_positive + self.false_negative
    }

    /// 提案の数。
    pub fn predicted_count(&self) -> i32 {
        self.true_positive + self.false_positive
    }

    /// クリップ単位の F（β=2）。再現率を 4 倍重く見る（C# `F2Score`）。
    pub fn f2_score(precision: f64, recall: f64) -> f64 {
        if precision <= 0.0 || recall <= 0.0 {
            return 0.0;
        }
        const BETA_SQUARED: f64 = 4.0;
        (1.0 + BETA_SQUARED) * precision * recall / (BETA_SQUARED * precision + recall)
    }
}

/// 学習済みモデルの保存形式（C# `TrainedModel`）。
///
/// 保存する値は標準化前の係数・しきい値ではなく `mean` / `scale` と
/// 絡めた標準化後の値。復号パラメーターも一緒に保存する。
#[derive(Debug, Clone, PartialEq)]
pub struct TrainedModel {
    /// モデル ID（`model-yyyyMMddHHmmss`）。
    pub model_id: String,
    /// 作成時刻。
    pub created_at: DateTimeOffset,
    /// モデルの種類。
    pub kind: TrainedModelKind,
    /// 特徴量の版。合わないモデルは使わない。
    pub feature_schema_version: i32,
    /// 列数（特徴量数 ＋ 層 A の対数オッズ 1）。
    pub column_count: i32,
    /// 層 A の基準（末尾/先頭）。
    pub anchor: PositionAnchor,
    /// 学習に使った録画の数。
    pub example_count: i32,
    /// 学習に使った録画の SHA-256。
    pub source_sha256: Vec<String>,
    /// 標準化の平均。
    pub mean: Vec<f64>,
    /// 標準化のスケール。
    pub scale: Vec<f64>,
    /// 係数（末尾がバイアス）。層 A のみなら空。
    pub weights: Vec<f64>,
    /// ブースティングの初期値（ロジット）。層 A・ロジスティックなら 0。
    pub initial_logit: f64,
    /// 学習率。層 A・ロジスティックなら 0。
    pub learning_rate: f64,
    /// 木のノード（全木を平坦に並べる）。`tree_roots` で根を指す。
    pub nodes: Vec<TreeSplit>,
    /// 木ごとの根のノード番号。
    pub tree_roots: Vec<i32>,
    /// 木ごとの重み（学習率 × 木）。
    pub tree_weights: Vec<f64>,
    /// Platt スケーリングの傾き（既定 1.0）。
    pub calibration_a: f64,
    /// Platt スケーリングの切片（既定 0.0）。
    pub calibration_b: f64,
    /// 復号パラメーター（CV で選んだ値）。
    pub decoder: DecoderParameters,
    /// 学習時の交差検証の成績。
    pub metrics: EvaluationMetrics,
    /// 素朴な基準（層 A のみ＋末尾オフセットの予測）の成績。
    pub baseline_metrics: EvaluationMetrics,
    /// 学習時の層 A の説明（「いつもの位置: …」）。
    pub reasons: Vec<String>,
}

impl TrainedModel {
    /// この保存形式の版。
    pub const SCHEMA_VERSION: i32 = 1;

    /// 層 B を使っているか（層 A だけでないか）。
    pub fn uses_supervised_model(&self) -> bool {
        self.kind != TrainedModelKind::PositionPrior
    }

    /// 保存形式の妥当性を検査する（C# `IsValid`）。壊れたモデルは使わずに捨てる。
    pub fn is_valid(&self) -> bool {
        if self.model_id.trim().is_empty() {
            return false;
        }
        if self.feature_schema_version != FEATURE_SET_VERSION {
            return false;
        }
        if self.column_count as usize != FEATURE_COUNT + 1 {
            return false;
        }
        if !(self.calibration_a.is_finite()
            && self.calibration_a > 0.0
            && self.calibration_b.is_finite())
        {
            return false;
        }
        match self.kind {
            TrainedModelKind::PositionPrior => true,
            TrainedModelKind::Logistic => {
                self.weights.len() as i32 == self.column_count + 1
                    && self.mean.len() as i32 >= self.column_count
                    && self.scale.len() as i32 >= self.column_count
                    && self.weights.iter().all(|v| v.is_finite())
                    && self.mean[..self.column_count as usize]
                        .iter()
                        .all(|v| v.is_finite())
                    && self.scale[..self.column_count as usize]
                        .iter()
                        .all(|v| v.is_finite() && *v > 0.0)
            }
            TrainedModelKind::BoostedTrees => {
                if !self.initial_logit.is_finite() || !self.learning_rate.is_finite() {
                    return false;
                }
                if self.mean.len() < self.column_count as usize
                    || self.scale.len() < self.column_count as usize
                {
                    return false;
                }
                if self.mean[..self.column_count as usize]
                    .iter()
                    .any(|v| !v.is_finite())
                    || self.scale[..self.column_count as usize]
                        .iter()
                        .any(|v| !v.is_finite() || *v <= 0.0)
                {
                    return false;
                }
                if self.tree_roots.is_empty()
                    || self.tree_weights.len() != self.tree_roots.len()
                    || self.tree_weights.iter().any(|v| !v.is_finite())
                {
                    return false;
                }
                for &root in &self.tree_roots {
                    if root < 0 || root as usize >= self.nodes.len() {
                        return false;
                    }
                }
                for node in &self.nodes {
                    if !node.threshold.is_finite() || !node.value.is_finite() {
                        return false;
                    }
                    if node.feature < 0 {
                        continue;
                    }
                    if node.feature >= self.column_count {
                        return false;
                    }
                    if node.left < 0 || node.left as usize >= self.nodes.len() {
                        return false;
                    }
                    if node.right < 0 || node.right as usize >= self.nodes.len() {
                        return false;
                    }
                }
                // 循環参照チェック
                let mut state = vec![0u8; self.nodes.len()];
                let mut stack: Vec<(usize, bool)> = Vec::new();
                for &root in &self.tree_roots {
                    let start = root as usize;
                    if state[start] == 2 {
                        continue;
                    }
                    stack.push((start, false));
                    while let Some((idx, expanded)) = stack.pop() {
                        if expanded {
                            state[idx] = 2;
                            continue;
                        }
                        if state[idx] == 2 {
                            continue;
                        }
                        if state[idx] == 1 {
                            return false;
                        }
                        state[idx] = 1;
                        stack.push((idx, true));
                        let node = self.nodes[idx];
                        if node.feature >= 0 {
                            for child in [node.left as usize, node.right as usize] {
                                if state[child] == 1 {
                                    return false;
                                }
                                if state[child] == 0 {
                                    stack.push((child, false));
                                }
                            }
                        }
                    }
                }
                true
            }
        }
    }
}
