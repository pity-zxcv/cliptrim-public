//! 再生。実ファイルがあれば mpv を子 HWND に埋め込んで映し、無ければ何もしない
//! （画面側が合成のプレースホルダーを描く）。FakeBackend の録画は実ファイルが無いことが多い。

pub mod mpv;
pub mod video_host;

use std::path::PathBuf;

use crate::controller::PlayerCmd;
use mpv::{Cmd, Mpv};
pub use video_host::{PhysRect, Placement, VideoHost};

/// 同梱ツールの場所（C# `MediaToolLocator` と同じ優先順:
/// %LOCALAPPDATA%\Programs\ClipTrim\tools → PATH）。
/// U2 で cliptrim-media のツール解決へ置き換える。
pub fn find_mpv() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CLIPTRIM_MPV").map(PathBuf::from)
        && p.is_file()
    {
        return Some(p);
    }
    let bundled = std::env::var_os("LOCALAPPDATA").map(|d| {
        PathBuf::from(d)
            .join("Programs")
            .join("ClipTrim")
            .join("tools")
            .join("mpv")
            .join("mpv.exe")
    });
    if let Some(p) = bundled
        && p.is_file()
    {
        return Some(p);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join("mpv.exe"))
        .find(|c| c.is_file())
}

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
        let Some(exe) = find_mpv() else {
            self.error = Some("mpv が見つかりません".into());
            return false;
        };
        let host = match VideoHost::create(self.parent) {
            Ok(h) => h,
            Err(e) => {
                self.error = Some(e.to_string());
                return false;
            }
        };
        match Mpv::spawn(&exe, host.hwnd_value()) {
            Ok(m) => {
                m.send(Cmd::Volume(self.volume.0));
                m.send(Cmd::Mute(self.volume.1));
                self.mpv = Some(m);
                self.host = Some(host);
                true
            }
            Err(e) => {
                self.error = Some(format!("mpv を起動できません: {e}"));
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
                    m.send(Cmd::Load(path));
                    m.send(Cmd::SetPause(true));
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
