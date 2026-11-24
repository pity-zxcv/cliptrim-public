//! 枠の外の盛り上がり（片付け画面の「枠の外に盛り上がり N か所」。ui-spec v4 §3.9）。
//!
//! C# `DiscardReviewCoordinator`（auto-cut-learning-plan §6.4）の移植。残した範囲の外を
//! 安全境界の区間に分け、「残す」確率（学習のモデル）が高い区間、モデルが無い時期は
//! 残した範囲のどこよりも音が大きい区間を候補にする。1 件でも「不要」にしていなければ
//! 削除を止める（削除の追加ゲート。強検証・receipt のゲートはそのまま）。
//!
//! 何も計算できないときは候補 0 件（削除の可否は強検証が決める）。

/// 候補の最大件数（C# `MaxCandidates`）。
pub const MAX_CANDIDATES: usize = 5;
/// モデルの「残す」確率でこれ以上を盛り上がりとみなす。C# の 0.2 は提案前の見逃しを
/// 広く拾うための値で、片付けの「確かめないと消せない」ゲートには多すぎるので上げた。
pub const MODEL_THRESHOLD: f32 = 0.5;
/// 候補の最短（秒）。
pub const MIN_SECONDS: f64 = 1.0;

/// 候補 1 件（時刻は秒）。
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub start: f64,
    pub end: f64,
    pub score: f32,
    pub label: String,
}

/// 盛り上がりを探す。
///
/// - `boundaries`: 安全境界（秒、昇順）。区間の分け方
/// - `duration`: 録画の長さ（秒）
/// - `kept`: 残した範囲（秒）
/// - `segment_scores`: 区間ごとの「残す」確率（提案のもの。無ければ空）
/// - `peaks`: 波形のピーク（0..1、録画全体を等分）。モデルが無い時期の代用
pub fn find(
    boundaries: &[f64],
    duration: f64,
    kept: &[(f64, f64)],
    segment_scores: &[f32],
    peaks: &[f32],
) -> Vec<Candidate> {
    if duration <= 0.0 {
        return Vec::new();
    }
    // 区間 = 隣り合う境界（先頭 0・末尾 duration を足す）。
    let mut edges: Vec<f64> = std::iter::once(0.0)
        .chain(
            boundaries
                .iter()
                .copied()
                .filter(|b| *b > 0.0 && *b < duration),
        )
        .chain(std::iter::once(duration))
        .collect();
    edges.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    let n = edges.len().saturating_sub(1);
    if n == 0 {
        return Vec::new();
    }
    let seg = |i: usize| (edges[i], edges[i + 1]);
    let in_kept = |s: f64, e: f64| kept.iter().any(|(ks, ke)| s < *ke && e > *ks);
    let peak_at = |s: f64, e: f64| -> f32 {
        if peaks.is_empty() {
            return 0.0;
        }
        let n = peaks.len();
        let a = ((s / duration) * n as f64).floor().max(0.0) as usize;
        let b = (((e / duration) * n as f64).ceil() as usize).clamp(a + 1, n);
        peaks[a.min(n - 1)..b].iter().copied().fold(0.0, f32::max)
    };

    let use_model = segment_scores.len() == n;
    let (scores, threshold, label): (Vec<f32>, f32, &str) = if use_model {
        (
            segment_scores.to_vec(),
            MODEL_THRESHOLD,
            "残す可能性が高い場面",
        )
    } else if !peaks.is_empty() {
        let scores: Vec<f32> = (0..n).map(|i| peak_at(seg(i).0, seg(i).1)).collect();
        // 残した範囲で最も大きい音より大きい場面だけ（何も残していなければ候補にしない）。
        let kept_max = (0..n)
            .filter(|&i| in_kept(seg(i).0, seg(i).1))
            .map(|i| scores[i])
            .fold(f32::NAN, f32::max);
        if kept_max.is_nan() {
            return Vec::new();
        }
        (scores, kept_max + 1e-6, "音が大きい場面")
    } else {
        return Vec::new();
    };

    let mut out: Vec<Candidate> = Vec::new();
    let mut i = 0;
    while i < n {
        let (s, e) = seg(i);
        if in_kept(s, e) || scores[i] < threshold {
            i += 1;
            continue;
        }
        let first = i;
        let mut best = scores[i];
        while i < n {
            let (s2, e2) = seg(i);
            if in_kept(s2, e2) || scores[i] < threshold {
                break;
            }
            best = best.max(scores[i]);
            i += 1;
        }
        let (start, end) = (edges[first], edges[i]);
        if end - start >= MIN_SECONDS {
            out.push(Candidate {
                start,
                end,
                score: best,
                label: label.to_string(),
            });
        }
    }
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out.truncate(MAX_CANDIDATES);
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> Vec<f64> {
        (1..60).map(|s| s as f64).collect()
    }

    #[test]
    fn model_scores_outside_kept_ranges() {
        let mut scores = vec![0.1f32; 60];
        for s in scores.iter_mut().take(25).skip(20) {
            *s = 0.8; // 20..25 秒
        }
        for s in scores.iter_mut().skip(50) {
            *s = 0.9; // 残した範囲の中
        }
        let c = find(&grid(), 60.0, &[(45.0, 60.0)], &scores, &[]);
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].start, c[0].end), (20.0, 25.0));
    }

    #[test]
    fn waveform_fallback_needs_louder_than_kept() {
        let mut peaks = vec![0.3f32; 600];
        for p in peaks.iter_mut().skip(500) {
            *p = 0.7; // 50 秒から（残した範囲）
        }
        for p in peaks.iter_mut().take(105).skip(100) {
            *p = 0.6; // 10.0〜10.5 秒（残した範囲ほど大きくない）
        }
        for p in peaks.iter_mut().take(320).skip(300) {
            *p = 0.95; // 30〜32 秒
        }
        let c = find(&grid(), 60.0, &[(50.0, 60.0)], &[], &peaks);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!((c[0].start, c[0].end), (30.0, 32.0));
        // 何も無い・計算できないときは 0 件。
        assert!(find(&grid(), 60.0, &[(50.0, 60.0)], &[], &[]).is_empty());
        assert!(find(&[], 0.0, &[], &[], &peaks).is_empty());
    }
}
