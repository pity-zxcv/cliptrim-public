//! alhazen による再生（mpv 代替の移行スパイク）。
//!
//! mpv との違い: 子 HWND に映すのではなく、復号済みフレームを `current_frame` で受け取り
//! GPUI が直接描く（ちらつきの根源である子 HWND 合成が不要）。alhazen の Player は内部に
//! スレッドを持ちハンドルはスレッド安全なので、mpv.rs のような専用スレッドは要らない。
//!
//! 残っている統合（スパイク未完）:
//! - 画面側で `current_frame` を RenderImage にして映像領域に描く経路（paint.rs の
//!   サムネイルと同じ仕組み。描画が無い間は映像は見えないが再生・計測は動く）
//! - シーク完了の正確な追跡（alhazen は seek がクロックを即時に進める。mpv の seek_done
//!   に相当する厳密な「映像が追いついた」は PlayerEvent か current_frame の pts で見る）

use std::time::Duration;

use alhazen_core::{Player as AzPlayer, PlayerConfig, Source, VideoFrame};

#[derive(Debug, Clone, Copy, PartialEq)]
struct PendingSeek {
    target: f64,
    /// シークを出す前に表示されていたフレーム。alhazen はシーク代を清めるが
    /// `current_frame` は新しいフレームが来るまで直前の映像を返すので、
    /// この PTS のまま変わらないものは新しい映像ではない。
    before: f64,
}

impl PendingSeek {
    fn arrived(self, pts: f64) -> bool {
        // 1 フレームの中へ小さく動くシークでは、正しい新フレームがシーク前と同じ
        // ことがある。その距離までは同じ PTS を完了とみなす（8fps までカバーする）。
        // それより離れているときは、表示フレームの PTS が変わったときだけ完了にする。
        const SAME_PTS_EPS: f64 = 0.0005;
        const TARGET_FRAME_SLACK: f64 = 0.120;
        (pts - self.before).abs() > SAME_PTS_EPS || (pts - self.target).abs() <= TARGET_FRAME_SLACK
    }
}

fn position_from_frame(
    pending: Option<PendingSeek>,
    pts: f64,
) -> (Option<PendingSeek>, Option<f64>) {
    if let Some(p) = pending
        && !p.arrived(pts)
    {
        return (Some(p), None);
    }
    (None, Some(pts))
}

/// 1 ファイルの再生。開き直しで Load/Unload を処理する（alhazen にファイルの
/// 開き直しは無く、プレイヤーごと作り直すのが正しい使い方）。
pub struct Alhazen {
    player: Option<AzPlayer>,
    volume: (u8, bool),
    speed: f64,
    /// まだ映像が追いついていないシーク。mpv の seek_done 相当:
    /// current_frame の pts が目標へ届くまで time() は None にして、確認再生の
    /// 判定がシーク前の古い位置で誤動作しないようにする。
    pending_seek: Option<PendingSeek>,
}

/// 復号済みの最新フレーム（画面が描画に使う）。
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: std::sync::Arc<[u8]>,
    pub pts: f64,
}

impl Default for Alhazen {
    fn default() -> Self {
        Self {
            player: None,
            volume: (40, false),
            speed: 1.0,
            pending_seek: None,
        }
    }
}

impl Alhazen {
    pub fn new() -> Self {
        Self::default()
    }

    fn config() -> PlayerConfig {
        // ビューサイズに縮小してから変換する（変換の帯域を大幅に減らす）。
        // 映像領域はレイアウト上せいぜい 1280 幅なので 2 倍の余裕を見る。
        PlayerConfig {
            max_output_size: Some((1920, 1080)),
            ..Default::default()
        }
    }

    fn apply_state(&self, p: &AzPlayer) {
        p.set_volume(self.volume.0 as f32 / 100.0);
        p.set_muted(self.volume.1);
        p.set_speed(self.speed);
    }

    pub fn load(&mut self, path: &std::path::Path) {
        self.player = None; // 前のを閉じる（スレッドは Drop で終わる）
        self.pending_seek = None;
        let src = match Source::parse(&path.to_string_lossy()) {
            Ok(s) => s,
            Err(_) => return,
        };
        if let Ok(p) = AzPlayer::open(src, Self::config()) {
            self.apply_state(&p);
            self.player = Some(p);
        }
    }

    pub fn unload(&mut self) {
        self.player = None;
    }

    pub fn loaded(&self) -> bool {
        self.player.is_some()
    }

    pub fn play(&self, on: bool) {
        if let Some(p) = &self.player {
            if on {
                p.play();
            } else {
                p.pause();
            }
        }
    }

    pub fn seek(&mut self, t: f64) {
        if let Some(p) = &self.player {
            let t = t.max(0.0);
            let before = self.frame().map(|f| f.pts);
            p.seek(Duration::from_secs_f64(t));
            // まだ一度もフレームが無いときは、最初に来たフレーム自体が新しい映像なので
            // 待つ必要はない。フレームがあるときだけ、その古い PTS を待ち除く。
            self.pending_seek = before.map(|before| PendingSeek { target: t, before });
        }
    }

    pub fn set_speed(&mut self, v: f64) {
        self.speed = v;
        if let Some(p) = &self.player {
            p.set_speed(v);
        }
    }

    pub fn set_volume(&mut self, percent: u8, muted: bool) {
        self.volume = (percent, muted);
        if let Some(p) = &self.player {
            p.set_volume(percent as f32 / 100.0);
            p.set_muted(muted);
        }
    }

    /// 再生中か（描画の request_animation_frame を回すかの判断に使う）。
    pub fn playing(&self) -> bool {
        self.player
            .as_ref()
            .is_some_and(|p| matches!(p.state(), alhazen_core::PlayerState::Playing))
    }

    /// 再生位置（秒）。確認に使うのは実際に復号された映像の PTS だけにし、
    /// シークが未完（映像が目標に追いついていない）の間は None。
    pub fn time(&mut self) -> Option<f64> {
        let frame = self.frame()?;
        let (pending, position) = position_from_frame(self.pending_seek, frame.pts);
        self.pending_seek = pending;
        position
    }

    /// 最新の復号済みフレーム（画面の描画用）。まだ無ければ None。
    pub fn frame(&self) -> Option<Frame> {
        match self.player.as_ref()?.current_frame()? {
            VideoFrame::Bgra {
                width,
                height,
                bgra,
                pts,
            } => Some(Frame {
                width,
                height,
                bgra,
                pts: pts.as_secs_f64(),
            }),
            // frame_formats は既定（Bgra のみ）なので来ない。
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_waits_for_a_new_frame_or_the_correct_same_frame() {
        let pending = PendingSeek {
            target: 100.0,
            before: 50.0,
        };
        assert!(!pending.arrived(50.0), "シーク前の古いフレーム");
        assert!(pending.arrived(50.02), "表示フレームが進んだ");
        assert!(pending.arrived(49.0), "後ろへのシークで表示フレームが戻った");

        // 同じフレームの中への小さなシークでは、正しいフレームが変わらない。
        let subframe = PendingSeek {
            target: 100.05,
            before: 100.0,
        };
        assert!(subframe.arrived(100.0));

        // 目標から離れた同じ PTS は、エンジンがシークできなかった frozen frame なので待つ。
        let failed = PendingSeek {
            target: 100.0,
            before: 99.0,
        };
        assert!(!failed.arrived(99.0));
    }

    #[test]
    fn frozen_frame_pts_never_becomes_a_position() {
        let pending = PendingSeek {
            target: 100.0,
            before: 50.0,
        };
        // いくら時計が進んでも、映像 PTS がシーク前のままなら位置は無い。
        for _ in 0..1000 {
            let (still_pending, position) = position_from_frame(Some(pending), 50.0);
            assert_eq!(position, None);
            assert_eq!(still_pending, Some(pending));
        }
        let (still_pending, position) = position_from_frame(Some(pending), 50.02);
        assert_eq!(still_pending, None);
        assert_eq!(position, Some(50.02));
    }
}
