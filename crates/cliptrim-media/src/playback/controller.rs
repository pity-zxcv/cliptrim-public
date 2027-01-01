//! 別プロセス mpv を JSON IPC で操作するコントローラ
//! （C# `ClipTrim.Media.Playback.MpvPlaybackController`。technical-spec §2、design §6）。
//!
//! アプリ側が操作の正本であり、mpv の OSD・標準キーバインド・端末入力は無効にする。
//! 要求の応答期限は既定 2 秒で、期限を超えた要求は `MediaError::Tool` として失敗させる。
//!
//! スレッド: `on_position_changed` と `on_state_changed` は IPC の読み取りスレッドから
//! 発火する。UI の購読側は必ずディスパッチャーへ切り替えること。
//!
//! 位置通知は `observe_property` のイベント駆動（ポーリングではない）。
//! HWND の作成と配置は app 側の責務。ここは「wid を受け取って mpv を操作する」口まで。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use cliptrim_core::time::TimeBase;
use cliptrim_core::{PlaybackDiagnostics, PlaybackPosition, PlaybackState};
use serde_json::Value;

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::process;
use crate::tools::{MediaToolKind, MediaToolLocator};

use super::ipc::{MpvEvent, MpvIpcClient};
use super::options::MpvLaunchOptions;

/// CPU デコードへ切り替えるときの --hwdec の値。
const CPU_HWDEC_MODE: &str = "no";

const OBSERVE_TIME_POSITION: i64 = 1;
const OBSERVE_PAUSE: i64 = 2;
const OBSERVE_EOF_REACHED: i64 = 3;

/// フレーム間隔が分からないときの seek 許容差。
const DEFAULT_SEEK_TOLERANCE_SECONDS: f64 = 0.02;

const TOOL_OUTPUT_TAIL_CHARACTERS: usize = 8000;

/// コマ送りの反映を待つ上限。
const STEP_FRAME_TIMEOUT: Duration = Duration::from_millis(700);
const STEP_FRAME_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// シークが目標位置へ反映されるのを待つ上限。
const SEEK_VERIFY_TIMEOUT: Duration = Duration::from_millis(1000);
const SEEK_VERIFY_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// 自動再接続を試す間隔の下限。この期間に 1 回だけ試す（再起動ループの防止）。
const AUTO_RECONNECT_COOLDOWN: Duration = Duration::from_secs(10);

/// 連続して自動再接続を試す上限。超えたら諦めて Failed を通知する。
const MAXIMUM_CONSECUTIVE_AUTO_RECONNECTS: i32 = 2;

/// 軽量復旧で接続を試みる上限。動いている mpv なら数ミリ秒で繋がる。
const CLIENT_RECONNECT_TIMEOUT: Duration = Duration::from_millis(400);

/// IPC の切断から自動復旧した方法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackRecoveryKind {
    /// まだ自動復旧していない。
    None = 0,
    /// mpv プロセスはそのままで、IPC クライアントだけを作り直した（軽量復旧）。
    ClientReconnect = 1,
    /// mpv プロセスごと作り直した（重量復旧）。
    ProcessRestart = 2,
}

impl From<i32> for PlaybackRecoveryKind {
    fn from(value: i32) -> Self {
        match value {
            1 => Self::ClientReconnect,
            2 => Self::ProcessRestart,
            _ => Self::None,
        }
    }
}

/// 位置通知の購読。読み取りスレッドから呼ばれる。
pub type PositionHandler = Arc<dyn Fn(PlaybackPosition) + Send + Sync>;
/// 状態通知の購読。読み取りスレッドから呼ばれる。
pub type StateHandler = Arc<dyn Fn(PlaybackState) + Send + Sync>;

#[derive(Debug, Clone)]
struct LoadRequest {
    path: String,
    start_pts: i64,
}

/// `_sync` で守る可変状態（C# の `lock (_sync)` と同じまとまり）。
#[derive(Default)]
struct SyncState {
    pending_seek_target: Option<f64>,
    last_media_seconds: f64,
    last_load_request: Option<LoadRequest>,
    file_loaded: Option<Sender<MediaResult<()>>>,
}

struct Inner {
    options: MpvLaunchOptions,
    /// 実際の起動引数の元。`restart_without_hardware_decode` で差し替える。
    launch_options: RwLock<MpvLaunchOptions>,
    locator: Arc<MediaToolLocator>,

    video_time_base: RwLock<TimeBase>,
    frame_duration_ticks: AtomicI64,
    video_host_handle: AtomicIsize,

    sync: Mutex<SyncState>,
    state: Mutex<PlaybackState>,
    paused: AtomicBool,
    eof_reached: AtomicBool,
    disposed: AtomicBool,
    shutting_down: AtomicBool,
    recovering: AtomicBool,

    seek_generation: AtomicI64,
    process: Mutex<Option<Child>>,
    client: Mutex<Option<Arc<MpvIpcClient>>>,
    pipe_path: Mutex<Option<String>>,
    /// mpv の標準出力・標準エラーの末尾 8000 文字。読み取りスレッドと共有するため Arc。
    tool_output_tail: Arc<Mutex<VecDeque<char>>>,
    last_failure_message: Mutex<Option<String>>,

    position_handlers: Mutex<Vec<PositionHandler>>,
    state_handlers: Mutex<Vec<StateHandler>>,

    /// 自動再接続を直列化する。複数の呼び出しが同時に壊れた接続を見ても作り直しは 1 回にする。
    reconnect_gate: Mutex<()>,
    last_auto_reconnect_at: Mutex<Option<Instant>>,
    consecutive_auto_reconnects: AtomicU32,
    auto_reconnect_count: AtomicU32,
    last_recovery_kind: AtomicU32,
    auto_recovery_enabled: AtomicBool,
}

/// `MpvPlaybackController`。
pub struct MpvPlaybackController {
    inner: Arc<Inner>,
}

impl Default for MpvPlaybackController {
    fn default() -> Self {
        Self::new()
    }
}

impl MpvPlaybackController {
    /// 既定のオプションで作る。
    pub fn new() -> Self {
        Self::with(MpvLaunchOptions::default(), TimeBase::SECONDS, None)
    }

    /// オプション・映像 time_base・ロケーターを指定して作る。
    pub fn with(
        options: MpvLaunchOptions,
        video_time_base: TimeBase,
        locator: Option<Arc<MediaToolLocator>>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                video_host_handle: AtomicIsize::new(options.video_window_handle),
                launch_options: RwLock::new(options.clone()),
                options,
                locator: locator.unwrap_or_else(|| Arc::new(MediaToolLocator::create_default())),
                video_time_base: RwLock::new(video_time_base),
                frame_duration_ticks: AtomicI64::new(0),
                sync: Mutex::new(SyncState::default()),
                state: Mutex::new(PlaybackState::Idle),
                paused: AtomicBool::new(true),
                eof_reached: AtomicBool::new(false),
                disposed: AtomicBool::new(false),
                shutting_down: AtomicBool::new(false),
                recovering: AtomicBool::new(false),
                seek_generation: AtomicI64::new(0),
                process: Mutex::new(None),
                client: Mutex::new(None),
                pipe_path: Mutex::new(None),
                tool_output_tail: Arc::new(Mutex::new(VecDeque::new())),
                last_failure_message: Mutex::new(None),
                position_handlers: Mutex::new(Vec::new()),
                state_handlers: Mutex::new(Vec::new()),
                reconnect_gate: Mutex::new(()),
                last_auto_reconnect_at: Mutex::new(None),
                consecutive_auto_reconnects: AtomicU32::new(0),
                auto_reconnect_count: AtomicU32::new(0),
                last_recovery_kind: AtomicU32::new(0),
                auto_recovery_enabled: AtomicBool::new(true),
            }),
        }
    }

    /// 現在の再生状態。
    pub fn state(&self) -> PlaybackState {
        *self.inner.state.lock().unwrap()
    }

    /// 映像 PTS の time_base。Desktop は ProbeResult の映像ストリームの time_base
    /// （本素材では 1/15360）を `configure` で設定してから使う。
    /// 未設定のままだと PTS を秒として扱う。
    pub fn video_time_base(&self) -> TimeBase {
        *self.inner.video_time_base.read().unwrap()
    }

    /// 映像の 1 フレーム分の tick。0 以外にすると、観測した秒から求めた PTS を
    /// この間隔の格子へ丸める。
    pub fn frame_duration_ticks(&self) -> i64 {
        self.inner.frame_duration_ticks.load(Ordering::SeqCst)
    }

    /// 動画の描画先 HWND。0 はヘッドレス。
    pub fn video_host_handle(&self) -> isize {
        self.inner.video_host_handle.load(Ordering::SeqCst)
    }

    /// 起動した mpv のプロセス ID。未起動なら None。
    pub fn process_id(&self) -> Option<u32> {
        let guard = self.inner.process.lock().unwrap();
        guard.as_ref().map(|p| p.id())
    }

    /// この起動専用の IPC パイプのパス。
    pub fn pipe_path(&self) -> Option<String> {
        self.inner.pipe_path.lock().unwrap().clone()
    }

    /// 直近の失敗理由（日本語）。state が Failed のときの説明に使う。
    pub fn last_failure_message(&self) -> Option<String> {
        self.inner.last_failure_message.lock().unwrap().clone()
    }

    /// IPC の自動再接続を実行した回数（診断・試験用）。
    pub fn auto_reconnect_count(&self) -> u32 {
        self.inner.auto_reconnect_count.load(Ordering::SeqCst)
    }

    /// 直近の自動復旧の種類（診断・試験用）。
    pub fn last_recovery_kind(&self) -> PlaybackRecoveryKind {
        PlaybackRecoveryKind::from(self.inner.last_recovery_kind.load(Ordering::SeqCst) as i32)
    }

    /// 接続が壊れた状態を試験から再現する（診断・試験用）。
    /// 実際に行うのは現在の IPC 接続に「使用不可」の印を付けるだけ。
    #[doc(hidden)]
    pub fn simulate_connection_broken(&self, reason: &str) -> bool {
        let guard = self.inner.client.lock().unwrap();
        match guard.as_ref() {
            Some(client) => {
                client.mark_broken(reason);
                true
            }
            None => false,
        }
    }

    /// 自動復旧を有効にするか（既定 true。診断・試験用）。
    #[doc(hidden)]
    pub fn set_auto_recovery_enabled(&self, enabled: bool) {
        self.inner
            .auto_recovery_enabled
            .store(enabled, Ordering::SeqCst);
    }

    /// mpv の標準出力・標準エラーの末尾（起動失敗の原因調査用、最大 8000 文字）。
    pub fn tool_output_tail(&self) -> String {
        self.inner.tool_output_tail.lock().unwrap().iter().collect()
    }

    /// 位置通知の購読。IPC の読み取りスレッドから呼ばれる。
    pub fn on_position_changed(&self, handler: PositionHandler) {
        self.inner.position_handlers.lock().unwrap().push(handler);
    }

    /// 状態通知の購読。IPC の読み取りスレッドから呼ばれる。
    pub fn on_state_changed(&self, handler: StateHandler) {
        self.inner.state_handlers.lock().unwrap().push(handler);
    }

    /// probe と索引の結果から、PTS の time_base とフレーム間隔を設定する。
    /// 索引完成後に Desktop が呼ぶ。
    pub fn configure(&self, video_time_base: TimeBase, frame_duration_ticks: i64) {
        *self.inner.video_time_base.write().unwrap() = video_time_base;
        self.inner
            .frame_duration_ticks
            .store(frame_duration_ticks, Ordering::SeqCst);
    }

    /// mpv の描画先を設定する。0 を渡すとヘッドレス（IPC 検証用）に切り替わる。
    /// 起動済みの場合は --wid を変えられないため、次の `restart` で反映する。
    pub fn attach_video_host(&self, video_host_handle: isize) {
        self.throw_if_disposed();
        self.inner
            .video_host_handle
            .store(video_host_handle, Ordering::SeqCst);
    }

    /// ファイルを読み込む。
    pub fn load(
        &self,
        path: &str,
        start_pts: i64,
        paused: bool,
        cancel: &CancelToken,
    ) -> MediaResult<()> {
        self.throw_if_disposed();
        if path.trim().is_empty() {
            return Err(MediaError::input("パスが空です"));
        }
        let full_path = resolve_full_path(path)?;
        if !Path::new(&full_path).is_file() {
            return Err(MediaError::input(format!(
                "ファイルが見つかりません: {full_path}"
            )));
        }

        self.inner.sync.lock().unwrap().last_load_request = Some(LoadRequest {
            path: full_path.clone(),
            start_pts,
        });
        self.inner.eof_reached.store(false, Ordering::SeqCst);
        self.set_state(PlaybackState::Loading);

        let (tx, rx) = channel::<MediaResult<()>>();
        self.inner.sync.lock().unwrap().file_loaded = Some(tx);

        if let Err(error) = self.ensure_started(cancel) {
            self.fail(&format!("mpv を起動できませんでした。{error}"));
            return Err(error);
        }

        // loadfile を送り、file-loaded イベント（または end-file の失敗）を待つ。
        let send_result = self.client().map(|client| {
            client.send_command(
                &[
                    Value::from("loadfile"),
                    Value::from(full_path.clone()),
                    Value::from("replace"),
                ],
                cancel,
            )
        });
        match send_result {
            Some(Ok(_)) => {}
            Some(Err(error)) => {
                if error.is_mpv_command() {
                    let detail = error.mpv_error().unwrap_or_default().to_string();
                    self.fail(&format!("mpv がファイルを受け付けませんでした: {detail}"));
                    return Err(MediaError::tool(format!(
                        "mpv がファイルを読み込めませんでした: {full_path}"
                    )));
                }
                self.fail(&format!("mpv がファイルを受け付けませんでした: {error}"));
                return Err(error);
            }
            None => {
                let error = MediaError::tool("mpv が起動していません。");
                self.fail(&format!("mpv がファイルを受け付けませんでした: {error}"));
                return Err(error);
            }
        }

        match wait_for_signal(&rx, self.inner.options.startup_timeout, cancel) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                self.fail("mpv がファイルを再生できませんでした。");
                return Err(error);
            }
            Err(error) => {
                if error.is_cancelled() {
                    return Err(error);
                }
                self.fail("mpv がファイルの読み込みを完了しませんでした。");
                return Err(MediaError::tool(format!(
                    "mpv が {} 秒以内に '{full_path}' を読み込めませんでした。",
                    crate::fmt::format_0_1(self.inner.options.startup_timeout.as_secs_f64())
                )));
            }
        }

        self.set_pause(paused, cancel)?;
        if start_pts != 0 {
            self.seek(start_pts, cancel)?;
        } else if let Some(position) = self.try_get_double("time-pos", cancel)? {
            self.emit_position(position, !self.inner.paused.load(Ordering::SeqCst));
        }

        self.set_state(if paused {
            PlaybackState::Paused
        } else {
            PlaybackState::Playing
        });
        Ok(())
    }

    /// 再生する。
    pub fn play(&self, cancel: &CancelToken) -> MediaResult<()> {
        self.ensure_ready()?;
        self.set_pause(false, cancel)?;
        self.set_state(PlaybackState::Playing);
        Ok(())
    }

    /// 一時停止する。
    pub fn pause(&self, cancel: &CancelToken) -> MediaResult<()> {
        self.ensure_ready()?;
        self.set_pause(true, cancel)?;
        self.set_state(PlaybackState::Paused);
        Ok(())
    }

    /// 再生・一時停止を切り替える。
    pub fn toggle_pause(&self, cancel: &CancelToken) -> MediaResult<()> {
        self.ensure_ready()?;
        let current = self.try_get_property("pause", cancel)?;
        let is_paused = read_boolean(current.as_deref()).unwrap_or(true);
        self.set_pause(!is_paused, cancel)?;
        self.set_state(if is_paused {
            PlaybackState::Playing
        } else {
            PlaybackState::Paused
        });
        Ok(())
    }

    /// 映像 PTS（`video_time_base` の tick）へ正確に移動する。
    /// 内部で秒へ換算し、mpv の `absolute+exact` シークを使う。世代番号が古い応答は捨てる。
    pub fn seek(&self, video_pts: i64, cancel: &CancelToken) -> MediaResult<()> {
        self.ensure_ready()?;
        let seconds = self.video_time_base().to_seconds(video_pts);

        let generation = self.inner.seek_generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.inner.sync.lock().unwrap().pending_seek_target = Some(seconds);

        let send_result = self.send_command_with_recovery(
            &[
                Value::from("seek"),
                Value::from(seconds),
                Value::from("absolute+exact"),
            ],
            false,
            cancel,
        );
        if let Err(error) = send_result {
            let mut sync = self.inner.sync.lock().unwrap();
            if self.inner.seek_generation.load(Ordering::SeqCst) == generation {
                sync.pending_seek_target = None;
            }
            return Err(error);
        }

        // 最後の要求を正確に適用する: mpv の seek は要求を積むだけで、反映は再生ループ側で進む。
        // time-pos が目標へ届くまで待ち、届いた位置だけを通知する（古い位置で表示を巻き戻さない）。
        let actual = self.wait_for_seek_position(seconds, cancel)?;
        let mut is_latest = false;
        {
            let mut sync = self.inner.sync.lock().unwrap();
            if self.inner.seek_generation.load(Ordering::SeqCst) == generation {
                sync.pending_seek_target = None;
                if let Some(actual) = actual {
                    sync.last_media_seconds = actual;
                }
                is_latest = true;
            }
        }
        if is_latest && let Some(actual) = actual {
            self.emit_position(actual, !self.inner.paused.load(Ordering::SeqCst));
        }
        Ok(())
    }

    /// フレーム単位のコマ送り。正で前進、負で後退。先に一時停止する。
    /// 1 フレームのときは mpv の frame-step / frame-back-step を使い、time-pos が
    /// 期待どおり動いたかを必ず確認する。2 フレーム以上は絶対シークで移動する。
    pub fn step_frames(&self, frames: i32, cancel: &CancelToken) -> MediaResult<()> {
        self.ensure_ready()?;
        if frames == 0 {
            return Ok(());
        }

        self.set_pause(true, cancel)?;
        self.set_state(PlaybackState::Paused);

        let frame_seconds = self.try_get_frame_duration_seconds(cancel)?;
        let mut before = None;
        if (frames == 1 || frames == -1) && frame_seconds.is_some_and(|s| s > 0.0) {
            before = self.try_get_double("time-pos", cancel)?;
            let command = if frames > 0 {
                "frame-step"
            } else {
                "frame-back-step"
            };
            self.send_command_with_recovery(&[Value::from(command)], false, cancel)?;

            let after = self.wait_for_time_position_change(before, cancel)?;
            let expected_shift = frame_seconds.unwrap() * f64::from(frames);
            if let (Some(before), Some(after)) = (before, after)
                && (after - before - expected_shift).abs() <= frame_seconds.unwrap() * 0.5
            {
                self.emit_position(after, false);
                return Ok(());
            }
        }

        self.step_by_exact_seek(frames, frame_seconds, before, cancel)
    }

    /// 再生速度を設定する。正の有限値だけ。
    pub fn set_speed(&self, speed: f64, cancel: &CancelToken) -> MediaResult<()> {
        self.ensure_ready()?;
        assert!(
            speed > 0.0 && speed.is_finite(),
            "再生速度は正の有限値で指定してください"
        );
        self.set_property("speed", &crate::fmt::format_0_8(speed), cancel)
    }

    /// プレビューの音量（0〜100）。mpv の `volume` プロパティへ渡す。
    /// **出力ファイルには影響しない**（ui-spec §4。再生中の試聴音量のみ）。
    pub fn set_volume(&self, volume_percent: f64, cancel: &CancelToken) -> MediaResult<()> {
        self.ensure_ready()?;
        assert!(
            (0.0..=100.0).contains(&volume_percent) && volume_percent.is_finite(),
            "音量は 0〜100 で指定してください"
        );
        self.set_property("volume", &crate::fmt::format_0_1(volume_percent), cancel)
    }

    /// 現在のプレビュー音量（0〜100）。
    pub fn get_volume(&self, cancel: &CancelToken) -> MediaResult<Option<f64>> {
        self.ensure_ready()?;
        self.try_get_double("volume", cancel)
    }

    /// プレビューの消音。mpv の `mute` プロパティへ渡す。出力ファイルには影響しない。
    pub fn set_mute(&self, muted: bool, cancel: &CancelToken) -> MediaResult<()> {
        self.ensure_ready()?;
        self.set_property("mute", if muted { "yes" } else { "no" }, cancel)
    }

    /// 現在の消音状態。
    pub fn get_muted(&self, cancel: &CancelToken) -> MediaResult<Option<bool>> {
        self.ensure_ready()?;
        Ok(read_boolean(
            self.try_get_property("mute", cancel)?.as_deref(),
        ))
    }

    /// クリップ範囲のループ。mpv の ab-loop-a / ab-loop-b は A 地点で再生を始め、
    /// B 地点に達したら A へ戻るため、[in_pts, out_pts_exclusive) の意味になる。
    pub fn set_loop(
        &self,
        enabled: bool,
        in_pts: i64,
        out_pts_exclusive: i64,
        cancel: &CancelToken,
    ) -> MediaResult<()> {
        self.ensure_ready()?;
        if !enabled {
            self.set_property("ab-loop-a", "no", cancel)?;
            self.set_property("ab-loop-b", "no", cancel)?;
            return Ok(());
        }
        assert!(
            out_pts_exclusive > in_pts,
            "ループ終了は開始より後である必要があります"
        );
        let video_time_base = self.video_time_base();
        self.set_property(
            "ab-loop-a",
            &crate::fmt::format_0_6(video_time_base.to_seconds(in_pts)),
            cancel,
        )?;
        self.set_property(
            "ab-loop-b",
            &crate::fmt::format_0_6(video_time_base.to_seconds(out_pts_exclusive)),
            cancel,
        )
    }

    /// 試聴する音声トラックを切り替える。引数は ffprobe のストリーム番号だが、
    /// mpv の track id とは別物なので track-list の ff-index で対応付ける。
    /// None で既定（auto）、見つからなければ no。
    pub fn set_audio_track(
        &self,
        audio_stream_index: Option<i32>,
        cancel: &CancelToken,
    ) -> MediaResult<()> {
        self.ensure_ready()?;
        let Some(stream_index) = audio_stream_index else {
            return self.set_property("aid", "auto", cancel);
        };

        if let Some(track_list) = self.try_get_property("track-list", cancel)?
            && let Ok(Value::Array(tracks)) = serde_json::from_str::<Value>(&track_list)
        {
            for track in tracks {
                if track.get("type").and_then(Value::as_str) != Some("audio") {
                    continue;
                }
                if track.get("ff-index").and_then(Value::as_i64) != Some(i64::from(stream_index)) {
                    continue;
                }
                if let Some(id) = track.get("id").and_then(Value::as_i64) {
                    return self.set_property("aid", &id.to_string(), cancel);
                }
            }
        }
        self.set_property("aid", "no", cancel)
    }

    /// 現在の映像幅（ピクセル）。
    pub fn get_video_width(&self, cancel: &CancelToken) -> MediaResult<i32> {
        self.ensure_ready()?;
        Ok(self.try_get_int("width", cancel)?.unwrap_or(0))
    }

    /// 現在の映像高（ピクセル）。
    pub fn get_video_height(&self, cancel: &CancelToken) -> MediaResult<i32> {
        self.ensure_ready()?;
        Ok(self.try_get_int("height", cancel)?.unwrap_or(0))
    }

    /// 実際に使われているデコード方式などの診断情報。
    pub fn get_diagnostics(&self, cancel: &CancelToken) -> MediaResult<PlaybackDiagnostics> {
        self.ensure_ready()?;
        let hwdec = self.try_get_string("hwdec-current", cancel)?;
        let gpu_context = match self.try_get_string("current-gpu-context", cancel)? {
            Some(value) => Some(value),
            None => self.try_get_string("gpu-context", cancel)?,
        };
        let video_output = self.try_get_string("current-vo", cancel)?;
        let audio_device = self.try_get_string("audio-device", cancel)?;
        let mpv_version = self.try_get_string("mpv-version", cancel)?;
        Ok(PlaybackDiagnostics {
            hwdec_current: hwdec,
            gpu_context,
            video_output,
            audio_device,
            mpv_version,
        })
    }

    /// 現在の再生位置（秒）。シーク直後の実位置確認や表示に使う。
    pub fn get_time_position_seconds(&self, cancel: &CancelToken) -> MediaResult<Option<f64>> {
        self.ensure_ready()?;
        self.try_get_double("time-pos", cancel)
    }

    /// 現在の再生速度。
    pub fn get_speed(&self, cancel: &CancelToken) -> MediaResult<Option<f64>> {
        self.ensure_ready()?;
        self.try_get_double("speed", cancel)
    }

    /// 一時停止中かどうか。
    pub fn get_paused(&self, cancel: &CancelToken) -> MediaResult<Option<bool>> {
        self.ensure_ready()?;
        Ok(read_boolean(
            self.try_get_property("pause", cancel)?.as_deref(),
        ))
    }

    /// 現在の音声トラック指定（aid）。"no" または mpv の track id の文字列で返る。
    pub fn get_aid(&self, cancel: &CancelToken) -> MediaResult<Option<String>> {
        self.ensure_ready()?;
        match self.send_command_with_recovery(
            &[Value::from("get_property_string"), Value::from("aid")],
            false,
            cancel,
        ) {
            Ok(text) => Ok(Some(
                read_string(text.as_deref()).unwrap_or_else(|| "no".to_string()),
            )),
            Err(error)
                if error
                    .mpv_error()
                    .is_some_and(|e| e.to_ascii_lowercase().contains("unavailable")) =>
            {
                // 音声トラックが無効なときは property unavailable が返る。aid=no と同義。
                Ok(Some("no".to_string()))
            }
            Err(error) => Err(error),
        }
    }

    /// A-B ループの A / B 地点（秒）。未設定なら (None, None)。
    pub fn get_loop_points(&self, cancel: &CancelToken) -> MediaResult<(Option<f64>, Option<f64>)> {
        self.ensure_ready()?;
        let start = self.try_get_double("ab-loop-a", cancel)?;
        let end = self.try_get_double("ab-loop-b", cancel)?;
        Ok((start, end))
    }

    /// mpv の track-list をそのまま返す（JSON の生テキスト）。
    pub fn get_track_list(&self, cancel: &CancelToken) -> MediaResult<Option<String>> {
        self.ensure_ready()?;
        self.try_get_property("track-list", cancel)
    }

    /// 生の IPC コマンドを送る（診断・検証用）。正式な操作は各メソッドを使うこと。
    pub fn raw_command(
        &self,
        arguments: &[Value],
        cancel: &CancelToken,
    ) -> MediaResult<Option<String>> {
        self.ensure_ready()?;
        self.send_command_with_recovery(arguments, false, cancel)
    }

    /// IPC が応答するか。hang の検出に使う。
    pub fn is_responsive(&self, timeout: Duration, cancel: &CancelToken) -> bool {
        let Some(client) = self.client() else {
            return false;
        };
        match client.send_command_with_timeout(
            &[Value::from("get_property"), Value::from("time-pos")],
            timeout,
            cancel,
        ) {
            Ok(_) => true,
            Err(error) if error.is_mpv_command() => true,
            Err(_) => false,
        }
    }

    /// 起動引数の元。CPU デコードへ切り替えた後は `hwdec_mode` が "no" になる。
    pub fn launch_options(&self) -> MpvLaunchOptions {
        self.inner.launch_options.read().unwrap().clone()
    }

    /// 現在ハードウェアデコードを使う設定か。
    pub fn uses_hardware_decode(&self) -> bool {
        !self
            .inner
            .launch_options
            .read()
            .unwrap()
            .hwdec_mode
            .eq_ignore_ascii_case(CPU_HWDEC_MODE)
    }

    /// mpv の異常終了・hang から復旧する。自分が起動したプロセスだけを終了して
    /// 起動し直し、直前の読み込み位置へ戻す（design §8）。
    pub fn restart(&self, cancel: &CancelToken) -> MediaResult<()> {
        self.throw_if_disposed();
        let (request, resume_seconds) = {
            let sync = self.inner.sync.lock().unwrap();
            (sync.last_load_request.clone(), sync.last_media_seconds)
        };

        self.shutdown_process(cancel);
        *self.inner.last_failure_message.lock().unwrap() = None;
        self.set_state(PlaybackState::Idle);

        let Some(request) = request else {
            return Ok(());
        };
        self.load(&request.path, request.start_pts, true, cancel)?;
        if resume_seconds > 0.0 {
            self.seek(self.video_time_base().from_seconds(resume_seconds), cancel)?;
        }
        Ok(())
    }

    /// ハードウェアデコードを使わずに起動し直す（ui-spec §9「GPU再生に失敗 → CPUで再生」）。
    /// 既に CPU 設定のときは false。
    pub fn restart_without_hardware_decode(&self, cancel: &CancelToken) -> MediaResult<bool> {
        self.throw_if_disposed();
        if self
            .inner
            .launch_options
            .read()
            .unwrap()
            .hwdec_mode
            .eq_ignore_ascii_case(CPU_HWDEC_MODE)
        {
            return Ok(false);
        }

        let previous = self.inner.launch_options.read().unwrap().clone();
        self.inner.launch_options.write().unwrap().hwdec_mode = CPU_HWDEC_MODE.to_string();
        match self.restart(cancel) {
            Ok(()) => Ok(true),
            Err(error) => {
                *self.inner.launch_options.write().unwrap() = previous;
                Err(error)
            }
        }
    }

    // ---- 内部実装 ----

    fn client(&self) -> Option<Arc<MpvIpcClient>> {
        self.inner.client.lock().unwrap().clone()
    }

    fn throw_if_disposed(&self) {
        assert!(
            !self.inner.disposed.load(Ordering::SeqCst),
            "MpvPlaybackController は破棄済みです"
        );
    }

    fn ensure_ready(&self) -> MediaResult<()> {
        self.throw_if_disposed();
        if self.client().is_none() {
            return Err(MediaError::tool(
                "mpv が起動していません。先に load を呼んでください。",
            ));
        }
        match self.state() {
            PlaybackState::Failed | PlaybackState::Disposed => Err(MediaError::tool(format!(
                "mpv が動作していません。{}",
                self.last_failure_message()
                    .unwrap_or_else(|| "restart で復旧できます。".to_string())
            ))),
            _ => Ok(()),
        }
    }

    fn ensure_started(&self, cancel: &CancelToken) -> MediaResult<()> {
        {
            let client_ok = self.client().is_some_and(|client| !client.is_broken());
            let process_alive = self
                .inner
                .process
                .lock()
                .unwrap()
                .as_mut()
                .is_some_and(|p| p.try_wait().ok().flatten().is_none());
            if client_ok && process_alive && !self.inner.shutting_down.load(Ordering::SeqCst) {
                return Ok(());
            }
        }

        self.shutdown_process(&CancelToken::new());
        self.inner.shutting_down.store(false, Ordering::SeqCst);

        let executable_path = self.resolve_executable(cancel)?;
        let pipe_name = new_pipe_name();
        let pipe_path = format!(r"\\.\pipe\{pipe_name}");
        let arguments = MpvLaunchOptions::build_arguments(
            &self.inner.launch_options.read().unwrap(),
            &pipe_path,
            self.inner.video_host_handle.load(Ordering::SeqCst),
        );

        self.inner.tool_output_tail.lock().unwrap().clear();

        let mut command = process::create_command(&executable_path, &arguments)?;
        let mut child = process::start_process(&mut command)
            .map_err(|e| MediaError::tool(format!("mpv を起動できませんでした。{e}")))?;
        process::attach_kill_on_close_job(&child);
        self.start_tool_output_capture(&mut child);

        *self.inner.process.lock().unwrap() = Some(child);
        *self.inner.pipe_path.lock().unwrap() = Some(pipe_path.clone());

        let client = match MpvIpcClient::connect(
            &pipe_path,
            self.inner.options.startup_timeout,
            self.inner.options.request_timeout,
            cancel,
        ) {
            Ok(client) => Arc::new(client),
            Err(error) => {
                if let Some(process) = self.inner.process.lock().unwrap().as_mut() {
                    process::kill(process);
                }
                return Err(error);
            }
        };
        self.wire_client(&client);
        *self.inner.client.lock().unwrap() = Some(client.clone());

        if let Err(error) = self.register_observers(&client, cancel) {
            self.fail("mpv の IPC を初期化できませんでした。");
            return Err(error);
        }
        Ok(())
    }

    /// イベント・切断ハンドラをクライアントへ接続する（接続を作り直したときも呼ぶ）。
    fn wire_client(&self, client: &Arc<MpvIpcClient>) {
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        client.set_event_handler(Some(Arc::new(move |event| {
            if let Some(inner) = weak.upgrade() {
                on_mpv_event(&inner, event);
            }
        })));
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        client.set_closed_handler(Some(Arc::new(move |failure| {
            if let Some(inner) = weak.upgrade() {
                on_mpv_closed(&inner, failure);
            }
        })));
    }

    /// time-pos / pause / eof-reached の監視を登録する。接続を作り直したときは必ず呼び直す
    /// （observe_property は接続ごとの登録であり、新しい接続では無効になる）。
    fn register_observers(&self, client: &MpvIpcClient, cancel: &CancelToken) -> MediaResult<()> {
        client.send_command(
            &[
                Value::from("observe_property"),
                Value::from(OBSERVE_TIME_POSITION),
                Value::from("time-pos"),
            ],
            cancel,
        )?;
        client.send_command(
            &[
                Value::from("observe_property"),
                Value::from(OBSERVE_PAUSE),
                Value::from("pause"),
            ],
            cancel,
        )?;
        client.send_command(
            &[
                Value::from("observe_property"),
                Value::from(OBSERVE_EOF_REACHED),
                Value::from("eof-reached"),
            ],
            cancel,
        )?;
        Ok(())
    }

    fn resolve_executable(&self, cancel: &CancelToken) -> MediaResult<String> {
        if let Some(path) = &self.inner.options.executable_path
            && !path.trim().is_empty()
        {
            if !Path::new(path).is_file() {
                return Err(MediaError::tool(format!("mpv が見つかりません: {path}")));
            }
            return Ok(path.clone());
        }

        if let Some(path) = self.inner.locator.find_executable(MediaToolKind::Mpv) {
            return Ok(path.to_string_lossy().into_owned());
        }
        Ok(self
            .inner
            .locator
            .resolve(MediaToolKind::Mpv, cancel)?
            .executable_path)
    }

    /// IPC 経由の操作を送る。接続が使用不可になっていたら作り直して 1 回だけ再試行する。
    /// 応答待ちの期限切れでは再接続しない（`is_broken` が偽のため）。
    fn send_command_with_recovery(
        &self,
        arguments: &[Value],
        tolerate_command_error: bool,
        cancel: &CancelToken,
    ) -> MediaResult<Option<String>> {
        let Some(mut client) = self.client() else {
            if tolerate_command_error {
                return Ok(None);
            }
            return Err(MediaError::tool(
                "mpv が起動していません。先に load を呼んでください。",
            ));
        };

        let mut attempt = 0;
        loop {
            match client.send_command(arguments, cancel) {
                Ok(result) => {
                    if attempt > 0 {
                        self.inner
                            .consecutive_auto_reconnects
                            .store(0, Ordering::SeqCst);
                    }
                    return Ok(result);
                }
                Err(error) if error.is_mpv_command() => {
                    if tolerate_command_error {
                        return Ok(None);
                    }
                    return Err(error);
                }
                Err(error)
                    if error.is_tool()
                        && client.is_broken()
                        && attempt == 0
                        && !self.inner.recovering.load(Ordering::SeqCst)
                        && self.inner.auto_recovery_enabled.load(Ordering::SeqCst) =>
                {
                    let reason = client
                        .broken_reason()
                        .unwrap_or_else(|| "接続が切断されました".to_string());
                    // Weak を保持してアドレス再利用（ABA）による誤認を防ぐ。
                    let failed_weak = Arc::downgrade(&client);
                    // ここで手元の Arc を落とさないと、旧パイプのハンドルが残って
                    // 新しいクライアントが mpv の単一クライアント枠に接続できない。
                    drop(client);
                    if !self.try_auto_reconnect(&failed_weak, &reason, cancel)? {
                        if tolerate_command_error {
                            return Ok(None);
                        }
                        return Err(error);
                    }
                    match self.client() {
                        Some(recovered) => client = recovered,
                        None => {
                            if tolerate_command_error {
                                return Ok(None);
                            }
                            return Err(error);
                        }
                    }
                    attempt += 1;
                }
                Err(error) => {
                    // 再接続を試みない（応答待ちの期限切れ・再試行後・自動再接続中）場合。
                    if tolerate_command_error {
                        return Ok(None);
                    }
                    return Err(error);
                }
            }
        }
    }

    /// 壊れた接続を作り直す。同時に呼ばれても再起動は 1 回にし、他の呼び出しは
    /// 新しい接続で再試行する。短期間の繰り返し切断では再起動を控え、Fail で通知する。
    fn try_auto_reconnect(
        &self,
        failed_client: &std::sync::Weak<MpvIpcClient>,
        reason: &str,
        cancel: &CancelToken,
    ) -> MediaResult<bool> {
        // _reconnectGate（待機に中止を効かせるため try_lock で回す）。
        let _gate = loop {
            if let Ok(guard) = self.inner.reconnect_gate.try_lock() {
                break guard;
            }
            cancel.check()?;
            std::thread::sleep(Duration::from_millis(5));
        };

        // 別の呼び出しが先に作り直した場合は、その接続で再試行すればよい。
        if !self.client().is_some_and(|current| {
            std::sync::Weak::ptr_eq(&Arc::downgrade(&current), failed_client)
        }) {
            self.inner
                .consecutive_auto_reconnects
                .store(0, Ordering::SeqCst);
            return Ok(true);
        }

        if self
            .inner
            .consecutive_auto_reconnects
            .load(Ordering::SeqCst)
            >= MAXIMUM_CONSECUTIVE_AUTO_RECONNECTS as u32
        {
            self.fail(&format!(
                "mpv の IPC が繰り返し切断されました（{reason}）。自動再接続を中止しました。"
            ));
            return Ok(false);
        }

        {
            let mut last = self.inner.last_auto_reconnect_at.lock().unwrap();
            if let Some(at) = *last
                && at.elapsed() < AUTO_RECONNECT_COOLDOWN
            {
                self.fail(&format!(
                    "mpv の IPC が短時間に繰り返し切断されました（{reason}）。自動再接続を控えました。\
                     再試行するか、CPU で再生をやり直してください。"
                ));
                return Ok(false);
            }
            *last = Some(Instant::now());
        }
        self.inner
            .consecutive_auto_reconnects
            .fetch_add(1, Ordering::SeqCst);
        self.inner
            .auto_reconnect_count
            .fetch_add(1, Ordering::SeqCst);

        self.inner.recovering.store(true, Ordering::SeqCst);
        let result = self.auto_reconnect_inner(reason, cancel);
        self.inner.recovering.store(false, Ordering::SeqCst);
        result
    }

    fn auto_reconnect_inner(&self, reason: &str, cancel: &CancelToken) -> MediaResult<bool> {
        // 1) 軽量復旧: mpv プロセスはそのままで、IPC クライアントだけを作り直す。
        //    成功すれば再生位置も読み込み状態も失わない（数ミリ秒で戻る）。
        match self.try_reconnect_client(cancel) {
            Ok(true) => {
                self.inner.last_recovery_kind.store(
                    PlaybackRecoveryKind::ClientReconnect as u32,
                    Ordering::SeqCst,
                );
                return Ok(true);
            }
            Ok(false) => {}
            Err(_) => {}
        }

        // 2) 重量復旧: プロセスを作り直し、直前のファイルと位置へ復帰する。
        match self.restart(cancel) {
            Ok(()) => {
                self.inner.last_recovery_kind.store(
                    PlaybackRecoveryKind::ProcessRestart as u32,
                    Ordering::SeqCst,
                );
                Ok(true)
            }
            Err(error) => {
                self.fail(&format!(
                    "mpv の IPC が切断されたため再接続しましたが失敗しました（{reason}）。{error}"
                ));
                Ok(false)
            }
        }
    }

    /// 軽量復旧。mpv プロセスはそのままに、壊れた IPC クライアントを破棄して
    /// 同じパイプへ接続し直す。接続し直したら observe_property を登録し直し、
    /// pause と time-pos を読み直して状態を同期する（シークはしない）。
    fn try_reconnect_client(&self, cancel: &CancelToken) -> MediaResult<bool> {
        let previous = self.client();
        let pipe_path = self.inner.pipe_path.lock().unwrap().clone();
        let (Some(previous), Some(pipe_path)) = (previous, pipe_path) else {
            return Ok(false);
        };

        // プロセスが終わっていれば軽量復旧は無意味。すぐ重量復旧へ回す。
        let process_alive = self
            .inner
            .process
            .lock()
            .unwrap()
            .as_mut()
            .is_some_and(|p| p.try_wait().ok().flatten().is_none());
        if !process_alive {
            return Ok(false);
        }

        previous.set_event_handler(None);
        previous.set_closed_handler(None);
        self.inner.sync.lock().unwrap().pending_seek_target = None;

        // mpv は同時に 1 クライアントしか扱わないため、先に古いパイプを閉じる。
        *self.inner.client.lock().unwrap() = None;
        drop(previous);

        match MpvIpcClient::reconnect(
            &pipe_path,
            CLIENT_RECONNECT_TIMEOUT,
            self.inner.options.request_timeout,
            cancel,
        ) {
            Ok(reconnect) => {
                let reconnect = Arc::new(reconnect);
                self.wire_client(&reconnect);
                *self.inner.client.lock().unwrap() = Some(reconnect.clone());
                if let Err(error) = self.register_observers(&reconnect, cancel) {
                    *self.inner.client.lock().unwrap() = None;
                    return Err(error);
                }
                self.resync_state_after_reconnect(cancel)?;
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }

    /// 接続を作り直したあと、mpv 側の状態を読み直してアプリ側と合わせる。
    /// 位置は動かさない（シークしない）ので、編集中の再生位置はそのまま残る。
    fn resync_state_after_reconnect(&self, cancel: &CancelToken) -> MediaResult<()> {
        if let Some(is_paused) = read_boolean(self.try_get_property("pause", cancel)?.as_deref()) {
            self.inner.paused.store(is_paused, Ordering::SeqCst);
            if matches!(self.state(), PlaybackState::Playing | PlaybackState::Paused) {
                self.set_state(if is_paused {
                    PlaybackState::Paused
                } else {
                    PlaybackState::Playing
                });
            }
        }
        if let Some(seconds) = self.try_get_double("time-pos", cancel)? {
            self.emit_position(seconds, !self.inner.paused.load(Ordering::SeqCst));
        }
        Ok(())
    }

    fn set_pause(&self, paused: bool, cancel: &CancelToken) -> MediaResult<()> {
        self.inner.paused.store(paused, Ordering::SeqCst);
        self.set_property("pause", if paused { "yes" } else { "no" }, cancel)
    }

    /// プロパティを文字列で設定する。
    /// mpv の IPC は `set <name> <value>` の value を文字列として解釈する。
    /// JSON の数値や真偽値を渡すと "invalid parameter" を返す（実測）ため、
    /// 値は必ず不変カルチャーの文字列にして渡す。
    fn set_property(&self, name: &str, value: &str, cancel: &CancelToken) -> MediaResult<()> {
        self.send_command_with_recovery(
            &[Value::from("set"), Value::from(name), Value::from(value)],
            false,
            cancel,
        )?;
        Ok(())
    }

    fn try_get_property(&self, name: &str, cancel: &CancelToken) -> MediaResult<Option<String>> {
        // 存在しないプロパティの取得は失敗してよい。接続が壊れていれば作り直して 1 回だけ再試行する。
        self.send_command_with_recovery(
            &[Value::from("get_property"), Value::from(name)],
            true,
            cancel,
        )
    }

    fn try_get_double(&self, name: &str, cancel: &CancelToken) -> MediaResult<Option<f64>> {
        Ok(read_double(self.try_get_property(name, cancel)?.as_deref()))
    }

    fn try_get_int(&self, name: &str, cancel: &CancelToken) -> MediaResult<Option<i32>> {
        Ok(read_int(self.try_get_property(name, cancel)?.as_deref()))
    }

    fn try_get_string(&self, name: &str, cancel: &CancelToken) -> MediaResult<Option<String>> {
        Ok(read_string(self.try_get_property(name, cancel)?.as_deref()))
    }

    /// 1 フレームの秒数。frame_duration_ticks が未設定なら mpv の container-fps から求める。
    fn try_get_frame_duration_seconds(&self, cancel: &CancelToken) -> MediaResult<Option<f64>> {
        let frame_ticks = self.inner.frame_duration_ticks.load(Ordering::SeqCst);
        if frame_ticks > 0 {
            let video_time_base = self.video_time_base();
            let ticks_per_second =
                video_time_base.denominator() as f64 / video_time_base.numerator() as f64;
            return Ok(Some(frame_ticks as f64 / ticks_per_second));
        }
        let fps = self
            .try_get_double("container-fps", cancel)?
            .or(self.try_get_double("estimated-vf-fps", cancel)?);
        Ok(fps.filter(|f| *f > 0.0).map(|f| 1.0 / f))
    }

    fn wait_for_time_position_change(
        &self,
        before: Option<f64>,
        cancel: &CancelToken,
    ) -> MediaResult<Option<f64>> {
        let deadline = Instant::now() + STEP_FRAME_TIMEOUT;
        loop {
            let current = self.try_get_double("time-pos", cancel)?;
            if let Some(current) = current
                && (before.is_none() || (current - before.unwrap()).abs() > 1e-6)
            {
                return Ok(Some(current));
            }
            if Instant::now() >= deadline {
                return Ok(current);
            }
            cancel.sleep(STEP_FRAME_POLL_INTERVAL)?;
        }
    }

    fn step_by_exact_seek(
        &self,
        frames: i32,
        frame_seconds: Option<f64>,
        operation_start_seconds: Option<f64>,
        cancel: &CancelToken,
    ) -> MediaResult<()> {
        let video_time_base = self.video_time_base();
        let frame_ticks = self.inner.frame_duration_ticks.load(Ordering::SeqCst);
        let frame_duration =
            frame_seconds.unwrap_or(if frame_ticks > 0 { 0.0 } else { 1.0 / 60.0 });
        let frame_ticks = if frame_ticks > 0 {
            frame_ticks
        } else {
            video_time_base.from_seconds(frame_duration).max(1)
        };

        let current_seconds = match operation_start_seconds {
            Some(value) => Some(value),
            None => self.try_get_double("time-pos", cancel)?,
        }
        .unwrap_or_else(|| self.inner.sync.lock().unwrap().last_media_seconds);
        let current_pts = video_time_base.from_seconds(current_seconds);
        let aligned_pts = (current_pts as f64 / frame_ticks as f64).round() as i64 * frame_ticks;
        let target_pts = (aligned_pts + i64::from(frames) * frame_ticks).max(0);
        self.seek(target_pts, cancel)
    }

    fn wait_for_seek_position(
        &self,
        target_seconds: f64,
        cancel: &CancelToken,
    ) -> MediaResult<Option<f64>> {
        let deadline = Instant::now() + SEEK_VERIFY_TIMEOUT;
        let mut last: Option<f64>;
        loop {
            last = self.try_get_double("time-pos", cancel)?;
            if let Some(value) = last
                && (value - target_seconds).abs() <= self.seek_tolerance_seconds()
            {
                return Ok(Some(value));
            }
            if Instant::now() >= deadline {
                return Ok(last);
            }
            cancel.sleep(SEEK_VERIFY_POLL_INTERVAL)?;
        }
    }

    fn seek_tolerance_seconds(&self) -> f64 {
        let frame_ticks = self.inner.frame_duration_ticks.load(Ordering::SeqCst);
        if frame_ticks <= 0 {
            return DEFAULT_SEEK_TOLERANCE_SECONDS;
        }
        let frame_seconds = self.video_time_base().to_seconds(frame_ticks);
        if frame_seconds > 0.0 {
            DEFAULT_SEEK_TOLERANCE_SECONDS.min(frame_seconds * 0.5)
        } else {
            DEFAULT_SEEK_TOLERANCE_SECONDS
        }
    }

    fn emit_position(&self, seconds: f64, is_playing: bool) {
        emit_position_inner(&self.inner, seconds, is_playing);
    }

    fn set_state(&self, state: PlaybackState) {
        set_state_inner(&self.inner, state);
    }

    fn fail(&self, message: &str) {
        fail_inner(&self.inner, message);
    }

    /// プロセスと IPC 接続を閉じる。quit → 期限 → kill の順で孤児を残さない。
    fn shutdown_process(&self, cancel: &CancelToken) {
        let client = self.inner.client.lock().unwrap().take();
        let mut process = self.inner.process.lock().unwrap().take();
        *self.inner.pipe_path.lock().unwrap() = None;

        // 接続が既に壊れている場合、quit は届かないので正常終了を待つ意味がない。
        let connection_broken = client.as_ref().is_none_or(|c| c.is_broken());

        if let Some(client) = &client {
            client.set_event_handler(None);
            client.set_closed_handler(None);
            if !connection_broken {
                let _ = client.send_command_with_timeout(
                    &[Value::from("quit")],
                    self.inner.options.shutdown_timeout,
                    cancel,
                );
            }
        }

        if let Some(child) = process.as_mut() {
            if connection_broken {
                process::kill(child);
            }
            if !process::wait_exit_bounded(child, self.inner.options.shutdown_timeout) {
                // 期限内に終了しない場合は強制終了する（孤児を残さない）。
                process::kill(child);
                let _ = process::wait_exit_bounded(child, process::KILL_GRACE_PERIOD);
            }
        }
        drop(client);
    }

    /// mpv の stdout/stderr を末尾 8000 文字だけ覚える（起動失敗の原因調査用）。
    fn start_tool_output_capture(&self, child: &mut Child) {
        if let Some(stream) = child.stdout.take() {
            self.spawn_output_reader(stream);
        }
        if let Some(stream) = child.stderr.take() {
            self.spawn_output_reader(stream);
        }
    }

    fn spawn_output_reader(&self, stream: impl std::io::Read + Send + 'static) {
        {
            let tail = self.inner.tool_output_tail.clone();
            std::thread::Builder::new()
                .name("mpv-output".into())
                .spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let mut tail = tail.lock().unwrap();
                                tail.extend(line.chars());
                                while tail.len() > TOOL_OUTPUT_TAIL_CHARACTERS {
                                    tail.pop_front();
                                }
                            }
                        }
                    }
                })
                .ok();
        }
    }
}

/// mpv イベントの振り分け（読み取りスレッドから呼ばれる）。
fn on_mpv_event(inner: &Arc<Inner>, event: &MpvEvent) {
    match event.name.as_str() {
        "file-loaded" => {
            let pending = inner.sync.lock().unwrap().file_loaded.take();
            if let Some(pending) = pending {
                let _ = pending.send(Ok(()));
            }
        }
        "end-file" => handle_end_file(inner, event),
        "property-change" => handle_property_change(inner, event),
        "shutdown" if !inner.shutting_down.load(Ordering::SeqCst) => {
            fail_inner(inner, "mpv が終了しました。");
        }
        _ => {}
    }
}

fn handle_end_file(inner: &Arc<Inner>, event: &MpvEvent) {
    let reason = event
        .data
        .as_ref()
        .and_then(|data| data.get("reason"))
        .and_then(Value::as_str);

    if reason.is_some_and(|r| r.eq_ignore_ascii_case("error")) {
        let detail = event
            .data
            .as_ref()
            .and_then(|data| data.get("file_error"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        fail_inner(
            inner,
            &format!("mpv がファイルを再生できませんでした。{detail}"),
        );
        let pending = inner.sync.lock().unwrap().file_loaded.take();
        if let Some(pending) = pending {
            let _ = pending.send(Err(MediaError::tool(
                "mpv がファイルを読み込めませんでした。",
            )));
        }
        return;
    }

    if reason.is_some_and(|r| r.eq_ignore_ascii_case("eof")) {
        inner.eof_reached.store(true, Ordering::SeqCst);
        let state = *inner.state.lock().unwrap();
        if matches!(state, PlaybackState::Playing | PlaybackState::Paused) {
            set_state_inner(inner, PlaybackState::Paused);
        }
    }
}

fn handle_property_change(inner: &Arc<Inner>, event: &MpvEvent) {
    match event.observe_id {
        Some(OBSERVE_TIME_POSITION) => {
            if let Some(seconds) = event.data.as_ref().and_then(Value::as_f64) {
                handle_observed_time_position(inner, seconds);
            }
        }
        Some(OBSERVE_PAUSE) => {
            if let Some(paused) = event.data.as_ref().and_then(Value::as_bool) {
                inner.paused.store(paused, Ordering::SeqCst);
                let state = *inner.state.lock().unwrap();
                if matches!(state, PlaybackState::Playing | PlaybackState::Paused) {
                    set_state_inner(
                        inner,
                        if paused {
                            PlaybackState::Paused
                        } else {
                            PlaybackState::Playing
                        },
                    );
                }
            }
        }
        Some(OBSERVE_EOF_REACHED) => {
            let eof = event
                .data
                .as_ref()
                .and_then(Value::as_bool)
                .unwrap_or(false);
            inner.eof_reached.store(eof, Ordering::SeqCst);
            if eof && *inner.state.lock().unwrap() == PlaybackState::Playing {
                set_state_inner(inner, PlaybackState::Paused);
            }
        }
        _ => {}
    }
}

fn handle_observed_time_position(inner: &Arc<Inner>, seconds: f64) {
    let pending = inner.sync.lock().unwrap().pending_seek_target;
    if let Some(pending) = pending {
        // シーク中に届いた、シーク前の位置を表す値は捨てる（古い応答で表示を巻き戻さない）。
        let tolerance = {
            let frame_ticks = inner.frame_duration_ticks.load(Ordering::SeqCst);
            if frame_ticks <= 0 {
                DEFAULT_SEEK_TOLERANCE_SECONDS
            } else {
                let frame_seconds = inner
                    .video_time_base
                    .read()
                    .unwrap()
                    .to_seconds(frame_ticks);
                if frame_seconds > 0.0 {
                    DEFAULT_SEEK_TOLERANCE_SECONDS.min(frame_seconds * 0.5)
                } else {
                    DEFAULT_SEEK_TOLERANCE_SECONDS
                }
            }
        };
        if (seconds - pending).abs() > tolerance {
            return;
        }
        let mut sync = inner.sync.lock().unwrap();
        if sync.pending_seek_target == Some(pending) {
            sync.pending_seek_target = None;
        }
    }
    emit_position_inner(inner, seconds, !inner.paused.load(Ordering::SeqCst));
}

fn on_mpv_closed(inner: &Arc<Inner>, _failure: Option<MediaError>) {
    if inner.shutting_down.load(Ordering::SeqCst) || inner.disposed.load(Ordering::SeqCst) {
        return;
    }
    // ここで state を Failed にしない。接続が切れただけなら、次の IPC 操作で
    // 自動再接続して元のコマンドを 1 回だけ再試行する（design §8）。
    // 自動再接続にも失敗したときだけ Fail で通知する。
    inner.sync.lock().unwrap().pending_seek_target = None;
}

fn set_state_inner(inner: &Arc<Inner>, state: PlaybackState) {
    {
        let mut current = inner.state.lock().unwrap();
        if *current == state {
            return;
        }
        *current = state;
    }
    let handlers = inner.state_handlers.lock().unwrap().clone();
    for handler in handlers {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(state)));
    }
}

fn fail_inner(inner: &Arc<Inner>, message: &str) {
    *inner.last_failure_message.lock().unwrap() = Some(message.to_string());
    {
        *inner.state.lock().unwrap() = PlaybackState::Failed;
    }
    let pending = inner.sync.lock().unwrap().file_loaded.take();
    if let Some(pending) = pending {
        let _ = pending.send(Err(MediaError::tool(message)));
    }
    let handlers = inner.state_handlers.lock().unwrap().clone();
    for handler in handlers {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handler(PlaybackState::Failed)
        }));
    }
}

fn emit_position_inner(inner: &Arc<Inner>, seconds: f64, is_playing: bool) {
    inner.sync.lock().unwrap().last_media_seconds = seconds;
    let video_time_base = *inner.video_time_base.read().unwrap();
    let mut pts = video_time_base.from_seconds(seconds);
    let frame_ticks = inner.frame_duration_ticks.load(Ordering::SeqCst);
    if frame_ticks > 1 {
        let frame = (pts as f64 / frame_ticks as f64).round() as i64;
        pts = frame * frame_ticks;
    }
    let position = PlaybackPosition {
        video_pts: pts,
        video_time_base,
        media_seconds: seconds,
        is_playing,
    };
    let handlers = inner.position_handlers.lock().unwrap().clone();
    for handler in handlers {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(position)));
    }
}

/// file-loaded / end-file の完了通知を待つ。
fn wait_for_signal(
    rx: &std::sync::mpsc::Receiver<MediaResult<()>>,
    timeout: Duration,
    cancel: &CancelToken,
) -> MediaResult<MediaResult<()>> {
    let deadline = Instant::now() + timeout;
    loop {
        cancel.check()?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(MediaError::tool("mpv が応答しませんでした"));
        }
        match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(result) => return Ok(result),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(MediaError::tool("mpv の IPC が切断されました。"));
            }
        }
    }
}

fn resolve_full_path(path: &str) -> MediaResult<String> {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        Ok(candidate.to_string_lossy().into_owned())
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(candidate).to_string_lossy().into_owned())
            .map_err(|e| MediaError::input(format!("パスを解決できませんでした: {path}（{e}）")))
    }
}

fn new_pipe_name() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "cliptrim-{}-{:016x}{:08x}",
        std::process::id(),
        nanos,
        COUNTER.fetch_add(1, Ordering::SeqCst)
    )
}

/// JSON の生テキストから真偽を読む。
fn read_boolean(raw_json: Option<&str>) -> Option<bool> {
    raw_json?.trim().parse::<bool>().ok()
}

/// JSON の生テキストから数値を読む。
fn read_double(raw_json: Option<&str>) -> Option<f64> {
    raw_json?.trim().parse::<f64>().ok()
}

/// JSON の生テキストから整数を読む。
fn read_int(raw_json: Option<&str>) -> Option<i32> {
    raw_json?.trim().parse::<i32>().ok()
}

/// JSON の生テキストから文字列を読む（文字列なら内容、数字ならその文字）。
fn read_string(raw_json: Option<&str>) -> Option<String> {
    let text = raw_json?.trim().to_string();
    if text.is_empty() {
        return None;
    }
    match serde_json::from_str::<String>(&text) {
        Ok(value) => Some(value),
        Err(_) => {
            // 数値ならそのままの文字を返す（track id など）。
            if text.starts_with('"') {
                None
            } else {
                Some(text)
            }
        }
    }
}

impl Drop for MpvPlaybackController {
    fn drop(&mut self) {
        if self.inner.disposed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.inner.shutting_down.store(true, Ordering::SeqCst);
        {
            *self.inner.state.lock().unwrap() = PlaybackState::Disposed;
        }
        self.shutdown_process(CancelToken::none());
    }
}
