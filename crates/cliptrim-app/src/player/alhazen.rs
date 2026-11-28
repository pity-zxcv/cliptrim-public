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
    /// まだ映像が追いついていないシークの目標（秒）。mpv の seek_done 相当:
    /// current_frame の pts が目標に届くまで time() は None にして、確認再生の
    /// 判定がシーク前の古い位置で誤動作しないようにする。
    pending_seek: Option<(f64, std::time::Instant)>,
    max_output_size: (u32, u32),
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
            // 既定は画面の映像領域より少し広い程度に抑え、実際の物理サイズは
            // レイアウト後に set_max_output_size で合わせる。
            max_output_size: (1280, 720),
        }
    }
}

impl Alhazen {
    pub fn new() -> Self {
        Self::default()
    }

    fn config(&self) -> PlayerConfig {
        // ビューの物理サイズに縮小してから BGRA 化する。デコード自体は入力解像度だが、
        // 変換・readback・アプリ側のフレーム保持はこの上限に比例する。
        PlayerConfig {
            max_output_size: Some(self.max_output_size),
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
        let src = match Source::parse(&path.to_string_lossy()) {
            Ok(s) => s,
            Err(_) => return,
        };
        if let Ok(p) = AzPlayer::open(src, self.config()) {
            self.apply_state(&p);
            self.player = Some(p);
            self.pending_seek = Some((0.0, std::time::Instant::now())); // 最初のフレームが出るまで
        }
    }

    pub fn unload(&mut self) {
        self.player = None;
    }

    /// 画面に実際に並べる物理画素の上限。拡大縮小のたびに読み込み直さず、
    /// alhazen 側の動的な変換先変更に渡す。
    pub fn set_max_output_size(&mut self, width: u32, height: u32) {
        // 動画プロセッサーは奇数幅・高さを拒む環境があるため、表示より最大 1px だけ
        // 小さい偶数へ丸める。
        let size = (width.max(2) & !1, height.max(2) & !1);
        if self.max_output_size == size {
            return;
        }
        self.max_output_size = size;
        // 変換器の作り直しがシーク中の最初の映像を遅らせることがあるため、
        // シーク完了までは新しい上限だけを覚えておく。
        if self.pending_seek.is_none()
            && let Some(p) = &self.player
        {
            p.set_max_output_size(Some(size));
        }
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
            p.seek(Duration::from_secs_f64(t));
            self.pending_seek = Some((t, std::time::Instant::now()));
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

    /// 再生位置（秒）。シークが未完（映像が目標に追いついていない）の間は None。
    pub fn time(&mut self) -> Option<f64> {
        let p = self.player.as_ref()?;
        if let Some((target, at)) = self.pending_seek {
            // 近傍判定（前後どちらのシークでも正しい）: 240fps の 2 フレーム強。
            // 末尾へのシークなど届かない場合に備えて 1 秒で打ち切る。
            let arrived = self.frame().is_some_and(|f| (f.pts - target).abs() < 0.010);
            if !arrived && at.elapsed() < std::time::Duration::from_secs(1) {
                return None;
            }
            self.pending_seek = None;
            p.set_max_output_size(Some(self.max_output_size));
        }
        Some(p.position().as_secs_f64())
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
