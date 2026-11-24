//! mpv の操作（R5 の `cliptrim_media::playback::MpvPlaybackController` を使う）。
//!
//! コントローラの口は同期（シークは位置が目標に届くまで待つ）なので、画面のスレッドを
//! 止めないよう専用スレッド 1 本で呼ぶ。ドラッグ中は毎フレームシークが来るので、溜まった
//! シークは最後の 1 つだけを送る。位置は mpv の `observe_property` のイベント
//! （`on_position_changed`）で受け取り、ポーリングしない（待機中 CPU 0%）。
//!
//! 音量・消音はプレビューだけに効く（保存するクリップの音声は再符号化しない）。

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cliptrim_core::{PlaybackState, TimeBase};
use cliptrim_media::CancelToken;
use cliptrim_media::playback::{MpvLaunchOptions, MpvPlaybackController};
use cliptrim_media::tools::MediaToolLocator;
use serde_json::Value;

/// 秒をこの time_base の tick にしてシークする（素材の time_base に依らず 1µs で足りる）。
const SEEK_TB_DEN: i64 = 1_000_000;

#[derive(Clone, Debug, Default)]
pub struct PlayerState {
    pub loaded: bool,
    pub first_frame_at: Option<Instant>,
    pub time_pos: f64,
    pub paused: bool,
    pub error: Option<String>,
    /// 済んだシークの番号（`Cmd::Seek` の 2 つ目）。送った番号に届くまでの位置は古い
    /// （シークの前の位置）ので、画面は読まない。まとめて捨てたシークも、後のシークが済めば済み。
    pub seek_done: u64,
}

#[derive(Debug, Clone)]
pub enum Cmd {
    Load(PathBuf, f64),
    SetPause(bool),
    /// 位置と番号（番号は送る側が 1 ずつ増やす）。
    Seek(f64, u64),
    Speed(f64),
    Volume(u8),
    Mute(bool),
    Unload,
    Quit,
}

pub struct Mpv {
    tx: Sender<Cmd>,
    pub state: Arc<Mutex<PlayerState>>,
}

impl Mpv {
    /// mpv をまだ起動しない（最初の `Load` で起動する）。`wid` は映像の子 HWND。
    pub fn spawn(wid: isize, locator: Arc<MediaToolLocator>) -> anyhow::Result<Self> {
        let options = MpvLaunchOptions {
            video_window_handle: wid,
            // 画面側の決まり（prototypes/gpui と同じ）。controller の既定の引数に足す。
            additional_arguments: [
                "--keep-open=yes",
                "--hr-seek=yes",
                "--force-window=yes",
                "--background=color",
                "--background-color=#000000",
                "--cursor-autohide=no",
                "--input-cursor=no",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            ..MpvLaunchOptions::default()
        };
        let controller = MpvPlaybackController::with(
            options,
            TimeBase::new(1, SEEK_TB_DEN).expect("time_base"),
            Some(locator),
        );
        controller.attach_video_host(wid);
        let state = Arc::new(Mutex::new(PlayerState {
            paused: true,
            ..Default::default()
        }));
        let st = state.clone();
        controller.on_position_changed(Arc::new(move |pos| {
            let mut s = st.lock().unwrap();
            s.time_pos = pos.media_seconds;
            if s.loaded && s.first_frame_at.is_none() {
                s.first_frame_at = Some(Instant::now());
            }
        }));
        let st = state.clone();
        controller.on_state_changed(Arc::new(move |ps| {
            let mut s = st.lock().unwrap();
            s.paused = ps != PlaybackState::Playing;
        }));
        let (tx, rx) = channel();
        let worker_state = state.clone();
        std::thread::Builder::new()
            .name("mpv-control".into())
            .spawn(move || worker(controller, rx, worker_state))?;
        Ok(Self { tx, state })
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn snapshot(&self) -> PlayerState {
        self.state.lock().unwrap().clone()
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Quit);
    }
}

/// 溜まった命令を、意味を変えずに詰める（読み込みをまたがないシークは最後の 1 つだけ）。
pub fn coalesce(batch: Vec<Cmd>) -> Vec<Cmd> {
    let mut out: Vec<Cmd> = Vec::with_capacity(batch.len());
    for (i, c) in batch.iter().enumerate() {
        if let Cmd::Seek(..) = c {
            let later_seek = batch[i + 1..]
                .iter()
                .take_while(|n| !matches!(n, Cmd::Load(..) | Cmd::Unload))
                .any(|n| matches!(n, Cmd::Seek(..)));
            if later_seek {
                continue;
            }
        }
        out.push(c.clone());
    }
    out
}

fn worker(controller: MpvPlaybackController, rx: Receiver<Cmd>, state: Arc<Mutex<PlayerState>>) {
    let cancel = CancelToken::none();
    let pts = |t: f64| (t.max(0.0) * SEEK_TB_DEN as f64).round() as i64;
    let mut volume: (u8, bool) = (40, false);
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        for cmd in coalesce(batch) {
            let r = match cmd {
                Cmd::Quit => return,
                Cmd::Load(path, start) => {
                    {
                        let mut s = state.lock().unwrap();
                        s.loaded = false;
                        s.first_frame_at = None;
                        s.error = None;
                    }
                    let r = controller.load(&path.to_string_lossy(), pts(start), true, cancel);
                    if r.is_ok() {
                        let _ = controller.set_volume(volume.0 as f64, cancel);
                        let _ = controller.set_mute(volume.1, cancel);
                        let mut s = state.lock().unwrap();
                        s.loaded = true;
                        s.time_pos = start;
                    }
                    r
                }
                Cmd::SetPause(p) => {
                    if !state.lock().unwrap().loaded {
                        continue;
                    }
                    if p {
                        controller.pause(cancel)
                    } else {
                        controller.play(cancel)
                    }
                }
                Cmd::Seek(t, id) => {
                    if !state.lock().unwrap().loaded {
                        state.lock().unwrap().seek_done = id;
                        continue;
                    }
                    let r = controller.seek(pts(t), cancel);
                    // 失敗しても「済み」にする（古い位置を読まない間が終わらなくなるので）。
                    state.lock().unwrap().seek_done = id;
                    r
                }
                Cmd::Speed(v) => {
                    if !state.lock().unwrap().loaded {
                        continue;
                    }
                    controller.set_speed(v, cancel)
                }
                Cmd::Volume(v) => {
                    volume.0 = v;
                    controller.set_volume(v as f64, cancel)
                }
                Cmd::Mute(m) => {
                    volume.1 = m;
                    controller.set_mute(m, cancel)
                }
                Cmd::Unload => {
                    let was = std::mem::replace(&mut state.lock().unwrap().loaded, false);
                    if was {
                        controller
                            .raw_command(&[Value::from("stop")], cancel)
                            .map(|_| ())
                    } else {
                        Ok(())
                    }
                }
            };
            if let Err(e) = r {
                state.lock().unwrap().error = Some(e.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeks_coalesce_but_not_across_load() {
        let p = PathBuf::from("a.mp4");
        let out = coalesce(vec![
            Cmd::Seek(1.0, 1),
            Cmd::Seek(2.0, 2),
            Cmd::SetPause(true),
            Cmd::Seek(3.0, 3),
            Cmd::Load(p.clone(), 0.0),
            Cmd::Seek(4.0, 4),
        ]);
        let seeks: Vec<(f64, u64)> = out
            .iter()
            .filter_map(|c| match c {
                Cmd::Seek(t, id) => Some((*t, *id)),
                _ => None,
            })
            .collect();
        // 残るのは番号のいちばん大きいシーク（済めば捨てた分も済み）。
        assert_eq!(seeks, vec![(3.0, 3), (4.0, 4)]);
        assert!(matches!(out[0], Cmd::SetPause(true)));
    }
}
