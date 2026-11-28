//! 再生。実ファイルがあれば mpv を子 HWND に埋め込んで映し、無ければ模擬の再生（[`SimPlayer`]）が
//! 同じ命令に従って位置を進める（画面側が合成のプレースホルダーを描く。FakeBackend の録画は
//! 実ファイルが無い）。どちらでも Model は報告された位置で確認再生を進める。
//!
//! mpv の操作は R5 の `MpvPlaybackController`（`mpv.rs` が専用スレッドで呼ぶ）。
//! ツールの場所は cliptrim-media の `MediaToolLocator`（CLIPTRIM_TOOLS_DIR → アプリの tools →
//! %LOCALAPPDATA%\ClipTrim\tools → PATH → 既定の場所）。

pub mod alhazen;
pub mod mpv;
pub mod video_host;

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
    /// 合成の映像を使う（`--no-mpv`）。
    disabled: bool,
    /// 実ファイルが無いときの模擬の再生と、最後に進めた時刻。
    sim: SimPlayer,
    sim_at: Instant,
    /// 送ったシークの番号（mpv の `seek_done` がここに届くまでの位置は古い）。
    seek_sent: u64,
}

impl Player {
    pub fn new(parent: isize, disabled: bool) -> Self {
        Self {
            parent,
            host: None,
            mpv: None,
            alhazen: Alhazen::new(),
            use_alhazen: !matches!(std::env::var("CLIPTRIM_PLAYER").as_deref(), Ok("mpv"))
                && !disabled,
            active: false,
            volume: (40, false),
            error: None,
            disabled,
            sim: SimPlayer::default(),
            sim_at: Instant::now(),
            seek_sent: 0,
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

    /// 実ファイルを映している（画面はプレースホルダーを描かない）。
    pub fn is_active(&self) -> bool {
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

    pub fn handle(&mut self, cmd: PlayerCmd) {
        self.advance_sim();
        self.sim.on_cmd(&cmd);
        if self.use_alhazen {
            match cmd {
                PlayerCmd::Load(path) => {
                    if path.is_file() {
                        self.alhazen.load(&path);
                        self.active = self.alhazen.loaded();
                    } else {
                        self.active = false;
                    }
                }
                PlayerCmd::Seek(t) => self.alhazen.seek(t),
                PlayerCmd::Play(p) => self.alhazen.play(p),
                PlayerCmd::Speed(v) => self.alhazen.set_speed(v),
                PlayerCmd::Volume { percent, muted } => self.alhazen.set_volume(percent, muted),
                PlayerCmd::Unload => {
                    self.alhazen.unload();
                    self.active = false;
                }
            }
            return;
        }
        match cmd {
            PlayerCmd::Load(path) => {
                self.active = path.is_file() && self.ensure();
                if self.active
                    && let Some(m) = &self.mpv
                {
                    m.send(Cmd::Load(path, 0.0));
                } else if let Some(m) = &self.mpv {
                    m.send(Cmd::SetPause(true));
                }
                if !self.active
                    && let Some(h) = self.host.as_mut()
                {
                    h.set_visible(false);
                }
            }
            PlayerCmd::Seek(t) => {
                if self.active
                    && let Some(m) = &self.mpv
                {
                    self.seek_sent += 1;
                    m.send(Cmd::Seek(t, self.seek_sent));
                }
            }
            PlayerCmd::Play(p) => {
                if self.active
                    && let Some(m) = &self.mpv
                {
                    m.send(Cmd::SetPause(!p));
                }
            }
            PlayerCmd::Speed(v) => {
                if self.active
                    && let Some(m) = &self.mpv
                {
                    m.send(Cmd::Speed(v));
                }
            }
            PlayerCmd::Volume { percent, muted } => {
                self.volume = (percent, muted);
                if let Some(m) = &self.mpv {
                    m.send(Cmd::Volume(percent));
                    m.send(Cmd::Mute(muted));
                }
            }
            PlayerCmd::Unload => {
                if let Some(m) = &self.mpv {
                    m.send(Cmd::Unload);
                }
                self.active = false;
                if let Some(h) = self.host.as_mut() {
                    h.set_visible(false);
                }
            }
        }
    }

    /// 再生位置。mpv が映していればその報告（`time-pos` の通知）。読み込み中と、送ったシークが
    /// まだ済んでいない間は None（その間の位置はシークの前のもので、確認再生の判定を誤らせる）。
    /// 実ファイルが無ければ模擬の再生の位置。
    pub fn time(&mut self) -> Option<f64> {
        if self.use_alhazen {
            return self.alhazen.time();
        }
        if self.active
            && let Some(m) = self.mpv.as_ref()
        {
            let s = m.snapshot();
            return (s.loaded && s.seek_done >= self.seek_sent).then_some(s.time_pos);
        }
        self.advance_sim();
        Some(self.sim.t)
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
    pub fn alhazen_playing(&self) -> bool {
        self.use_alhazen && self.alhazen.playing()
    }

    /// alhazen の最新フレーム（画面の描画用）。
    pub fn frame(&self) -> Option<alhazen::Frame> {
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
