//! セグメントごとの学習重み（docs/auto-cut-learning-plan.md §5.3）。
//! C# `ClipTrim.Core.Learning.SegmentWeighting`。

/// セグメントごとの学習重みを作る方針。
#[derive(Debug, Clone, Copy)]
pub struct SegmentWeighting {
    /// 録画 1 本あたりの合計重み。
    pub recording_weight_total: f64,
    /// 新しさの半減期（本）。
    pub newness_half_life_recordings: f64,
    /// 「残す」側に割く重みの目標割合。
    pub class_balance_target: f64,
}

impl Default for SegmentWeighting {
    /// 既定: 録画 1 本の合計重み 1・新しさの半減期 30 本・クラス重みで多数派と釣り合わせる。
    fn default() -> Self {
        Self {
            recording_weight_total: 1.0,
            newness_half_life_recordings: 30.0,
            class_balance_target: 0.5,
        }
    }
}

impl SegmentWeighting {
    /// 録画ごとのセグメント重みを作る。
    ///
    /// - `labels`: 録画ごとのセグメントラベル。
    /// - `recording_index`: 新しい順の並び（古い録画を含む）での、その録画の新しい順位（0 が最新）。
    /// - `total_recordings`: 学習に使う録画の総数。
    ///
    /// 重み = (1 / その録画のセグメント数) × 新しさ × クラス重み。
    /// ① 録画 1 本の合計が常に 1 なので、長い録画が短い録画を支配しない。
    /// ② 新しさは半減期 `newness_half_life_recordings` 本。
    /// ③ クラス重みは「残す／捨てる」が釣り合うように掛ける（残す側が少数派でも学習が潰れない）。
    pub fn build(
        &self,
        labels: &[Vec<bool>],
        recording_index: usize,
        total_recordings: usize,
    ) -> Vec<f64> {
        self.build_recording(&labels[recording_index], recording_index, total_recordings)
    }

    pub(crate) fn build_recording(
        &self,
        recording_labels: &[bool],
        recording_index: usize,
        total_recordings: usize,
    ) -> Vec<f64> {
        let count = recording_labels.len();
        let mut result = vec![0.0; count];
        if count == 0 {
            return result;
        }

        let mut positives = 0usize;
        let mut negatives = 0usize;
        for &label in recording_labels {
            if label {
                positives += 1;
            } else {
                negatives += 1;
            }
        }

        let positive_share = if positives + negatives > 0 {
            positives as f64 / (positives + negatives) as f64
        } else {
            0.5
        };

        // クラス重み: 残す側の合計が target / 捨てる側が 1 - target になるようにする。
        // 片側クラスのみの録画では重み合計が半減しないよう 1.0 を維持する。
        // また極端な不均衡（例: 1000 中 1 正例）で 1 セグメントへ過大重みが集中しないよう
        // クラス重みに上限（20.0）を設ける。
        const MAXIMUM_CLASS_WEIGHT: f64 = 20.0;
        let target = if self.class_balance_target.is_finite() {
            self.class_balance_target.clamp(0.01, 0.99)
        } else {
            0.5
        };
        let (positive_class_weight, negative_class_weight) = if positives == 0 || negatives == 0 {
            (1.0, 1.0)
        } else {
            let pos = (target / positive_share).min(MAXIMUM_CLASS_WEIGHT);
            let neg = ((1.0 - target) / (1.0 - positive_share)).min(MAXIMUM_CLASS_WEIGHT);
            // 上限でキャップした場合も録画合計重みが 1 になるよう正規化する。
            let raw_total = (positives as f64 * pos) + (negatives as f64 * neg);
            let scale = if raw_total > 0.0 {
                count as f64 / raw_total
            } else {
                1.0
            };
            (pos * scale, neg * scale)
        };

        let newness = self.newness_weight(recording_index, total_recordings);
        let normalizer = (self.recording_weight_total / count as f64) * newness;

        for (i, weight) in result.iter_mut().enumerate() {
            *weight = normalizer
                * if recording_labels[i] {
                    positive_class_weight
                } else {
                    negative_class_weight
                };
        }

        result
    }

    /// 新しさの重み（半減期 `newness_half_life_recordings` 本）。
    pub fn newness_weight(&self, recording_index: usize, total_recordings: usize) -> f64 {
        if !(self.newness_half_life_recordings > 0.0) || total_recordings <= 1 {
            return 1.0;
        }
        // recording_index は「新しい順の順位（0 = 最新）」を受ける。古いほど小さくする。
        let age_in_recordings = recording_index as f64;
        0.5f64.powf(age_in_recordings / self.newness_half_life_recordings)
    }
}
