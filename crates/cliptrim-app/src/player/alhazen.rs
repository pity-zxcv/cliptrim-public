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

/// 1 ファイルの再生。開き直しで Load/Unload を処理する（alhazen にファイルの
/// 開き直しは無く、プレイヤーごと作り直すのが正しい使い方）。
pub struct Alhazen {
    player: Option<AzPlayer>,
    volume: (u8, bool),
    speed: f64,
}

/// 復号済みの最新フレーム（画面が描画に使う）。
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: std::sync::Arc<[u8]>,
    pub pts: f64,
}

impl Alhazen {
    pub fn new() -> Self {
        Self { player: None, volume: (40, false), speed: 1.0 }
    }

    fn config() -> PlayerConfig {
        let mut c = PlayerConfig::default();
        // ビューサイズに縮小してから変換する（変換の帯域を大幅に減らす）。
        // 映像領域はレイアウト上せいぜい 1280 幅なので 2 倍の余裕を見る。
        c.max_output_size = Some((1920, 1080));
        c
    }

    fn apply_state(&self, p: &AzPlayer) {
        p.set_volume(self.volume.0 as f32 / 100.0);
        p.set_muted(self.volume.1);
        p.set_speed(self.speed);
    }

    pub fn load(&mut self, path: &std::path::Path) {
        self.player = None; // 前のを閉じる（スレッドは Drop で終わる）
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

    pub fn seek(&self, t: f64) {
        if let Some(p) = &self.player {
            p.seek(Duration::from_secs_f64(t.max(0.0)));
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

    /// 再生位置（秒）。alhazen のクロックは音声駆動で、シークは即時に反映される。
    pub fn time(&self) -> Option<f64> {
        self.player.as_ref().map(|p| p.position().as_secs_f64())
    }

    /// 最新の復号済みフレーム（画面の描画用）。まだ無ければ None。
    pub fn frame(&self) -> Option<Frame> {
        match self.player.as_ref()?.current_frame()? {
            VideoFrame::Bgra { width, height, bgra, pts } => {
                Some(Frame { width, height, bgra, pts: pts.as_secs_f64() })
            }
            // frame_formats は既定（Bgra のみ）なので来ない。
            _ => None,
        }
    }
}
