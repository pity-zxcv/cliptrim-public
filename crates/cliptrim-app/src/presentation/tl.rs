use super::state::Hit;
use crate::recording::Rec;

/// `.tl { height: 104px }`
pub const HEIGHT: f32 = 104.0;
/// 左右の余白（`.tl { margin: 0 12px }`）。端のつまみがはみ出す分。
pub const MARGIN_X: f32 = 12.0;
/// サムネイル帯（`ty = 16, th = 56`）。
pub const STRIP_Y: f32 = 16.0;
pub const STRIP_H: f32 = 56.0;
/// 波形（`wy = ty + th + 8, wh = 24`）。
pub const WAVE_Y: f32 = 80.0;
pub const WAVE_H: f32 = 24.0;
/// 波形の列（3px ごとに幅 2）。
pub const WAVE_STEP: f32 = 3.0;
/// 黄色の枠の上下の太さ・端のつまみの幅。
pub const TRIM_BORDER: f32 = 3.0;
pub const HANDLE_W: f32 = 12.0;
/// 目盛りの間隔（秒）。
pub const LABEL_EVERY: f64 = 30.0;
/// ホバーのサムネイル（176×99 + 余白 4 + 時刻 20）。
pub const TIP_W: f32 = 184.0;
pub const TIP_H: f32 = 127.0;

/// 帯の上の当たり判定（選んでいる範囲の端 → 枠本体 → 空き）。
pub(crate) fn hit(rec: &Rec, x: f32, y: f32, width: f32) -> Hit {
    if !(STRIP_Y..=STRIP_Y + STRIP_H).contains(&y) || rec.dur <= 0.0 {
        return Hit::Empty;
    }
    let at = |t: f64| (t / rec.dur) as f32 * width;
    if rec.status.is_todo()
        && let Some(x0) = rec.selected()
    {
        let (xs, xe) = (at(x0.s), at(x0.e));
        if (xs - HANDLE_W..xs).contains(&x) {
            return Hit::Handle { left: true };
        }
        if (xe..=xe + HANDLE_W).contains(&x) {
            return Hit::Handle { left: false };
        }
    }
    // 選んでいる範囲を優先（細い範囲が重なって見えるとき）。
    std::iter::once(rec.sel)
        .chain((0..rec.ranges.len()).filter(|&j| j != rec.sel))
        .find(|&j| {
            rec.ranges
                .get(j)
                .is_some_and(|r| (at(r.s)..=at(r.e)).contains(&x))
        })
        .map_or(Hit::Empty, Hit::Body)
}
