//! 再生。実録画は alhazen（既定）または mpv が映し、合成の映像（[`SimPlayer`]）は
//! `--no-mpv` のデモ・試験だけに使う。実録画でエンジンを起動できない・開けない・
//! 位置を取れないときは模擬時計へ退避せず、位置を None として確認再生へ返す。
//!
//! mpv の操作は R5 の `MpvPlaybackController`（`mpv.rs` が専用スレッドで呼ぶ）。
//! ツールの場所は cliptrim-media の `MediaToolLocator`（CLIPTRIM_TOOLS_DIR → アプリの tools →
//! %LOCALAPPDATA%\ClipTrim\tools → PATH → 既定の場所）。

pub mod alhazen;
pub mod mpv;
pub mod video_host;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use cliptrim_media::CancelToken;
use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};

use crate::controller::PlayerCmd;
use crate::review::SimPlayer;
use alhazen::Alhazen;
use mpv::{Cmd, Mpv};
pub use video_host::{PhysRect, Placement, VideoHost};

pub struct Player {
    parent: isize,
    host: Option<VideoHost>,
    mpv: Option<Mpv>,
    /// alhazen が既定の再生エンジン。CLIPTRIM_PLAYER=mpv で旧 mpv 経路に戻せる。
    alhazen: Alhazen,
    use_alhazen: bool,
    /// 実ファイルを映している。
    active: bool,
    volume: (u8, bool),
    pub error: Option<String>,
    /// 合成の映像を使う（`--no-mpv`。デモ・試験専用）。
    disabled: bool,
    /// デモ・試験の模擬の再生と、最後に進めた時刻。
    sim: SimPlayer,
    sim_at: Instant,
    /// 実録画として最後に要求されたファイル（再生失敗からの再試行で開き直す）。
    source: Option<PathBuf>,
    /// 送ったシークの番号（mpv の `seek_done` がここに届くまでの位置は古い）。
    seek_sent: u64,
    #[cfg(test)]
    load_attempts: usize,
}

impl Player {
    /// 実録画の映像を画面が直接描く（子ウィンドウを使わない）設定か。
    pub fn draws_in_view() -> bool {
        !matches!(std::env::var("CLIPTRIM_PLAYER").as_deref(), Ok("mpv"))
    }

    pub fn new(parent: isize, disabled: bool) -> Self {
        Self {
            parent,
            host: None,
            mpv: None,
            alhazen: Alhazen::new(),
            use_alhazen: Self::draws_in_view() && !disabled,
            active: false,
            volume: (40, false),
            error: None,
            disabled,
            sim: SimPlayer::default(),
            sim_at: Instant::now(),
            source: None,
            seek_sent: 0,
            #[cfg(test)]
            load_attempts: 0,
        }
    }

    /// 模擬の再生を今の時刻まで進める。
    fn advance_sim(&mut self) {
        let now = Instant::now();
        self.sim
            .advance(now.duration_since(self.sim_at).as_secs_f64());
        self.sim_at = now;
    }

    /// 映像を実際に描く物理画素に合わせて変換後サイズの上限を変える。
    /// mpv 経路ではウィンドウ側が描画時に縮小するため何もしない。
    pub fn set_output_size(&mut self, width: u32, height: u32) {
        if self.use_alhazen {
            self.alhazen.set_max_output_size(width, height);
        }
    }

    /// デモ・試験の模擬プレーヤーか（合成の映像を描いてよいのはこのときだけ）。
    pub fn is_demo(&self) -> bool {
        self.disabled
    }

    /// 実ファイルを映している（画面はプレースホルダーを描かない）。
    pub fn is_active(&self) -> bool {
        if self.disabled {
            return false;
        }
        if self.use_alhazen {
            return self.active && self.alhazen.loaded();
        }
        self.active && self.mpv.is_some()
    }

    fn ensure(&mut self) -> bool {
        if self.mpv.is_some() {
            return true;
        }
        if self.disabled || self.parent == 0 {
            return false;
        }
        let locator = Arc::new(MediaToolLocator::create_default());
        // try_resolve は既定の場所（Program Files\MPV Player など）を見ないので resolve を使う。
        if locator
            .resolve(MediaToolKind::Mpv, CancelToken::none())
            .is_err()
        {
            self.error = Some("再生に使うツールが見つかりません".into());
            return false;
        }
        let host = match VideoHost::create(self.parent) {
            Ok(h) => h,
            Err(e) => {
                self.error = Some(e.to_string());
                return false;
            }
        };
        match Mpv::spawn(host.hwnd_value(), locator) {
            Ok(m) => {
                m.send(Cmd::Volume(self.volume.0));
                m.send(Cmd::Mute(self.volume.1));
                self.mpv = Some(m);
                self.host = Some(host);
                true
            }
            Err(e) => {
                self.error = Some(format!("再生を始められません: {e}"));
                false
            }
        }
    }

    fn unload_real(&mut self) {
        if self.use_alhazen {
            self.alhazen.unload();
        } else if let Some(m) = &self.mpv {
            m.send(Cmd::Unload);
        }
        self.active = false;
        if let Some(h) = self.host.as_mut() {
            h.set_visible(false);
        }
    }

    fn load_real(&mut self, path: PathBuf) {
        #[cfg(test)]
        {
            self.load_attempts += 1;
        }
        self.source = Some(path.clone());
        self.error = None;
        if !path.is_file() {
            self.unload_real();
            self.error = Some("録画ファイルが見つかりません".into());
            return;
        }
        if self.use_alhazen {
            self.alhazen.load(&path);
            // alhazen はローダーワーカーで非同期に開く。ここで loaded() を見ても
            // まだ false なので、active は要求が通ったことを示すだけにする。
            // 開けなかった場合は backend の probe が先に捕まえて画面に出す
            //（probe を通ってデコードだけ失敗する稀な場合は映像が来ないままになる。
            //  alhazen.open_failed() で分かるので、必要ならここで error に写す）。
            self.active = true;
            return;
        }
        self.active = self.ensure();
        if self.active
            && let Some(m) = &self.mpv
        {
            m.send(Cmd::Load(path, 0.0));
        } else if let Some(m) = &self.mpv {
            m.send(Cmd::SetPause(true));
        }
        if !self.active {
            if self.error.is_none() {
                self.error = Some("再生を始められません".into());
            }
            if let Some(h) = self.host.as_mut() {
                h.set_visible(false);
            }
        }
    }

    fn reload_real(&mut self) {
        if let Some(path) = self.source.clone() {
            self.load_real(path);
        }
    }

    pub fn handle(&mut self, cmd: PlayerCmd) {
        if self.disabled {
            self.advance_sim();
            self.sim.on_cmd(&cmd);
            return;
        }
        match cmd {
            PlayerCmd::Load(path) => self.load_real(path),
            PlayerCmd::Reload => self.reload_real(),
            PlayerCmd::Seek(t) => {
                if self.use_alhazen {
                    self.alhazen.seek(t);
                } else if self.active
                    && let Some(m) = &self.mpv
                {
                    self.seek_sent += 1;
                    m.send(Cmd::Seek(t, self.seek_sent));
                }
            }
            PlayerCmd::Play(p) => {
                if self.use_alhazen {
                    self.alhazen.play(p);
                } else if self.active
                    && let Some(m) = &self.mpv
                {
                    m.send(Cmd::SetPause(!p));
                }
            }
            PlayerCmd::Volume { percent, muted } => {
                self.volume = (percent, muted);
                if self.use_alhazen {
                    self.alhazen.set_volume(percent, muted);
                } else if let Some(m) = &self.mpv {
                    m.send(Cmd::Volume(percent));
                    m.send(Cmd::Mute(muted));
                }
            }
            PlayerCmd::Unload => {
                self.unload_real();
                self.source = None;
            }
        }
    }

    /// 再生位置。実録画ではエンジンが報告した位置だけを返し、取れない間は None。
    /// 模擬時計は `disabled` のデモ・試験に限る。
    pub fn time(&mut self) -> Option<f64> {
        if self.disabled {
            self.advance_sim();
            return Some(self.sim.t);
        }
        if self.use_alhazen {
            return self.alhazen.time();
        }
        if self.active
            && let Some(m) = self.mpv.as_ref()
        {
            let s = m.snapshot();
            return (s.loaded && s.seek_done >= self.seek_sent).then_some(s.time_pos);
        }
        None
    }

    /// 最初のフレームが出た時刻（起動の計測用）。
    pub fn first_frame_at(&self) -> Option<std::time::Instant> {
        self.mpv.as_ref()?.snapshot().first_frame_at
    }

    /// alhazen モードか（画面は frame() を描く。mpv の子 HWND は無い）。
    pub fn use_alhazen(&self) -> bool {
        self.use_alhazen
    }

    /// alhazen が再生中か（描画を駆動するかの判断）。
    pub fn alhazen_playing(&mut self) -> bool {
        self.use_alhazen && self.alhazen.playing()
    }

    /// alhazen の最新フレーム（画面の描画用）。
    pub fn frame(&mut self) -> Option<alhazen::Frame> {
        if self.use_alhazen && self.active {
            self.alhazen.frame()
        } else {
            None
        }
    }

    /// 映像の置き場所を合わせる。`show` が偽なら隠す（録画以外の画面）。
    pub fn place(&mut self, placement: Option<Placement>) {
        if self.use_alhazen {
            return; // 子 HWND は無い（画面が直接描く。スパイクでは描画は未配線）
        }
        let active = self.is_active();
        let Some(host) = self.host.as_mut() else {
            return;
        };
        match placement {
            Some(p) if active => {
                host.place(p);
                host.set_visible(true);
            }
            _ => host.set_visible(false),
        }
    }

    pub fn host_rect(&self) -> Option<PhysRect> {
        self.host
            .as_ref()
            .filter(|h| h.is_visible())
            .map(|h| h.current())
    }

    pub fn host_moves(&self) -> u64 {
        self.host.as_ref().map(|h| h.moves).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_invalid_video(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("cliptrim-player-{name}-{}.mp4", std::process::id()));
        std::fs::write(&path, b"not a movie").unwrap();
        path
    }

    #[test]
    fn mpv_start_failure_does_not_fall_back_to_sim_and_reload_retries() {
        let path = temp_invalid_video("start-failure");
        let mut p = Player::new(0, false);
        p.use_alhazen = false;
        p.handle(PlayerCmd::Load(path.clone()));
        p.handle(PlayerCmd::Seek(10.0));
        p.handle(PlayerCmd::Play(true));
        assert!(!p.is_active());
        assert_eq!(p.time(), None, "起動できない実録画に模擬時計を使わない");
        assert_eq!(p.sim.t, 0.0);
        assert!(!p.sim.playing);
        assert_eq!(p.load_attempts, 1);
        p.handle(PlayerCmd::Reload);
        assert_eq!(p.load_attempts, 2, "再試行は同じ実録画を開き直す");
        assert_eq!(p.time(), None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn alhazen_open_failure_does_not_fall_back_to_sim_and_reload_retries() {
        let path = temp_invalid_video("open-failure");
        let mut p = Player::new(1, false);
        p.use_alhazen = true;
        p.handle(PlayerCmd::Load(path.clone()));
        p.handle(PlayerCmd::Seek(10.0));
        p.handle(PlayerCmd::Play(true));
        assert_eq!(p.time(), None, "open できない実録画に模擬時計を使わない");
        assert_eq!(p.sim.t, 0.0);
        assert!(!p.sim.playing);
        assert_eq!(p.load_attempts, 1);
        p.handle(PlayerCmd::Reload);
        assert_eq!(p.load_attempts, 2);
        assert_eq!(p.time(), None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn missing_real_file_is_not_simulated() {
        let mut p = Player::new(0, false);
        p.use_alhazen = false;
        p.handle(PlayerCmd::Load(PathBuf::from(
            r"C:\cliptrim-test\no-such-recording.mp4",
        )));
        p.handle(PlayerCmd::Play(true));
        assert_eq!(p.time(), None);
        assert!(!p.sim.playing);
    }

    #[test]
    fn explicit_demo_mode_uses_sim() {
        let mut p = Player::new(0, true);
        p.handle(PlayerCmd::Load(PathBuf::from(
            r"C:\cliptrim-test\synthetic.mp4",
        )));
        p.handle(PlayerCmd::Seek(10.0));
        p.handle(PlayerCmd::Play(true));
        let t = p.time().expect("デモ・試験の模擬位置");
        assert!(t >= 10.0, "{t}");
        assert!(p.sim.playing);
    }
}
