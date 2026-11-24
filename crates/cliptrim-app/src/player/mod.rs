//! 再生。実ファイルがあれば mpv を子 HWND に埋め込んで映し、無ければ何もしない
//! （画面側が合成のプレースホルダーを描く。FakeBackend の録画は実ファイルが無い）。
//!
//! mpv の操作は R5 の `MpvPlaybackController`（`mpv.rs` が専用スレッドで呼ぶ）。
//! ツールの場所は cliptrim-media の `MediaToolLocator`（CLIPTRIM_TOOLS_DIR → アプリの tools →
//! %LOCALAPPDATA%\ClipTrim\tools → PATH → 既定の場所）。

pub mod mpv;
pub mod video_host;

use std::sync::Arc;

use cliptrim_media::CancelToken;
use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};

use crate::controller::PlayerCmd;
use mpv::{Cmd, Mpv};
pub use video_host::{PhysRect, Placement, VideoHost};

pub struct Player {
    parent: isize,
    host: Option<VideoHost>,
    mpv: Option<Mpv>,
    /// 実ファイルを映している。
    active: bool,
    volume: (u8, bool),
    pub error: Option<String>,
    /// 合成の映像を使う（`--no-mpv`）。
    disabled: bool,
}

impl Player {
    pub fn new(parent: isize, disabled: bool) -> Self {
        Self {
            parent,
            host: None,
            mpv: None,
            active: false,
            volume: (40, false),
            error: None,
            disabled,
        }
    }

    /// 実ファイルを映している（画面はプレースホルダーを描かない）。
    pub fn is_active(&self) -> bool {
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
                    m.send(Cmd::Seek(t));
                }
            }
            PlayerCmd::Play(p) => {
                if self.active
                    && let Some(m) = &self.mpv
                {
                    m.send(Cmd::SetPause(!p));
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

    /// 再生中の位置（mpv が報告したもの）。
    pub fn time(&self) -> Option<f64> {
        let m = self.mpv.as_ref()?;
        if !self.active {
            return None;
        }
        let s = m.snapshot();
        s.loaded.then_some(s.time_pos)
    }

    /// 最初のフレームが出た時刻（起動の計測用）。
    pub fn first_frame_at(&self) -> Option<std::time::Instant> {
        self.mpv.as_ref()?.snapshot().first_frame_at
    }

    /// 映像の置き場所を合わせる。`show` が偽なら隠す（録画以外の画面）。
    pub fn place(&mut self, placement: Option<Placement>) {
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
