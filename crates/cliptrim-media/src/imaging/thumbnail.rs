//! ffmpeg で 1 フレームだけ復号して BGRA の縮小画像を作る
//! （C# `ClipTrim.Media.Imaging.FfmpegThumbnailService`）。
//!
//! 再生用 mpv のシークで代用しない（technical-spec §3）。低優先度（BelowNormal）で実行し、
//! 結果は %LOCALAPPDATA%\ClipTrim\cache\thumb にキャッシュする。生成は同時 1 本に制限する。
//!
//! 時刻指定の正確さについて: 入力オプションとしての `-ss` は、ffmpeg が直前の
//! ランダムアクセスポイントへシークしたうえで目標時刻まで復号して捨てる
//! （-accurate_seek が既定）。したがって結果は「要求時刻以降で最初に提示されるフレーム」
//! になり、要求位置が安全境界と一致していればそのフレームそのものになる。
//! `get_detailed` は ffmpeg の showinfo から実際の pts_time を読み取り、
//! 要求した PTS と実際の PTS の両方を返す。
//!
//! まとめて生成する入口は [`FfmpegThumbnailService::batch`]。安全境界のサムネイル帯の
//! ように数十〜数百枚必要な場面では、キーフレームだけを復号する ffmpeg を 1 回起動して
//! まとめて取り出す。キーフレームと一致しない要求は 1 枚経路へ戻す。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cliptrim_core::time::TimeBase;
use cliptrim_core::{
    ThumbnailBatchItem, ThumbnailBatchProgress, ThumbnailRequest, ThumbnailResult,
};
use sha2::{Digest, Sha256};

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::probe::fingerprint::hex_lower;
use crate::process;
use crate::tools::{MediaTool, MediaToolKind, MediaToolLocator};

use super::decode::ThumbnailDecodeMode;

const CACHE_MAGIC: &[u8; 4] = b"CTTH";
const CACHE_VERSION: i32 = 1;
const CACHE_HEADER_BYTES: usize = 4 + 4 + 4 + 4 + 8 + 8 + 8;
const MINIMUM_WIDTH: i32 = 8;

/// 一括生成で範囲指定に足す余白（秒）。-t の切れ目で境界フレームを落とさないため。
const BATCH_WINDOW_MARGIN_SECONDS: f64 = 2.0;
/// バッチ復号の取りこぼしがこの件数以下なら、範囲全体をもう一度走査するより
/// 1 枚経路の方が速い。
const BATCH_DIRECT_FALLBACK_MAX: usize = 4;

/// サムネイル 1 枚分の詳細。要求した PTS と実際に復号されたフレームの PTS を併記する。
#[derive(Debug, Clone)]
pub struct ThumbnailDetails {
    pub result: ThumbnailResult,
    pub actual_video_pts: i64,
    pub actual_seconds: f64,
    pub from_cache: bool,
    pub elapsed: Duration,
}

/// showinfo が出力した復号フレームの情報（` pts:` と ` s:WxH`）。
#[derive(Debug, Clone, Copy)]
pub struct ShowInfoFrame {
    pub pts: i64,
    pub width: i32,
    pub height: i32,
}

/// 進捗の通知先。バッチ呼び出しごとに任意で渡す。
pub type ProgressSink<'a> = Option<&'a dyn Fn(ThumbnailBatchProgress)>;

/// `FfmpegThumbnailService`。
pub struct FfmpegThumbnailService {
    locator: Arc<MediaToolLocator>,
    cache_directory: PathBuf,
    timeout: Duration,
    /// 生成は同時 1 本に制限する（C# の SemaphoreSlim(1,1)）。
    concurrency: Mutex<()>,
    /// ハードウェア復号が使えないと分かったら以降はソフトウェアで回す。
    hardware_decode_unavailable: Mutex<bool>,
    decode_mode: Mutex<ThumbnailDecodeMode>,
}

impl Default for FfmpegThumbnailService {
    fn default() -> Self {
        Self::new()
    }
}

impl FfmpegThumbnailService {
    pub fn new() -> Self {
        Self::with(None, None, None)
    }

    /// ロケーター・キャッシュ先・期限を差し替える（試験用）。
    pub fn with(
        locator: Option<Arc<MediaToolLocator>>,
        cache_directory: Option<PathBuf>,
        timeout: Option<Duration>,
    ) -> Self {
        Self {
            locator: locator.unwrap_or_else(|| Arc::new(MediaToolLocator::create_default())),
            cache_directory: cache_directory.unwrap_or_else(default_cache_directory),
            timeout: timeout.unwrap_or(Duration::from_secs(30)),
            concurrency: Mutex::new(()),
            hardware_decode_unavailable: Mutex::new(false),
            decode_mode: Mutex::new(ThumbnailDecodeMode::Auto),
        }
    }

    /// 一括生成で使う復号方式。既定は `ThumbnailDecodeMode::Auto`。
    pub fn decode_mode(&self) -> ThumbnailDecodeMode {
        *self.decode_mode.lock().unwrap()
    }

    pub fn set_decode_mode(&self, mode: ThumbnailDecodeMode) {
        *self.decode_mode.lock().unwrap() = mode;
    }

    /// サムネイルを 1 枚作る（画素だけ必要な場面）。
    pub fn get(
        &self,
        request: &ThumbnailRequest,
        cancel: &CancelToken,
    ) -> MediaResult<ThumbnailResult> {
        Ok(self.get_detailed(request, cancel)?.result)
    }

    /// サムネイルを 1 枚作り、実際に復号したフレームの PTS も返す。
    pub fn get_detailed(
        &self,
        request: &ThumbnailRequest,
        cancel: &CancelToken,
    ) -> MediaResult<ThumbnailDetails> {
        if request.path.trim().is_empty() {
            return Err(MediaError::input("パスが空です"));
        }

        let stopwatch = Instant::now();
        let full_path = resolve_path(&request.path)?;
        let max_width = request.max_width.max(MINIMUM_WIDTH);
        let seconds = request
            .video_time_base
            .to_seconds(request.video_pts)
            .max(0.0);

        let cache_path = self.build_cache_path(
            &full_path,
            request.video_pts,
            request.video_time_base,
            max_width,
        );
        if let Some(cached) = try_read_cache(&cache_path) {
            return Ok(ThumbnailDetails {
                result: cached,
                actual_video_pts: request.video_pts,
                actual_seconds: seconds,
                from_cache: true,
                elapsed: stopwatch.elapsed(),
            });
        }

        let _guard = self.concurrency.lock().unwrap();
        // 待っている間に他が埋めた分を拾う。
        if let Some(cached) = try_read_cache(&cache_path) {
            return Ok(ThumbnailDetails {
                result: cached,
                actual_video_pts: request.video_pts,
                actual_seconds: seconds,
                from_cache: true,
                elapsed: stopwatch.elapsed(),
            });
        }

        let mut generated = self.generate(
            &full_path,
            seconds,
            max_width,
            request.video_time_base,
            cancel,
        )?;
        if !generated.result.is_empty() {
            try_write_cache(
                &cache_path,
                &generated.result,
                generated.actual_video_pts,
                request.video_time_base,
            );
        }
        generated.elapsed = stopwatch.elapsed();
        Ok(generated)
    }

    /// 複数の要求をまとめて生成する。返り値は要求と同じ順序・同じ件数。
    /// キャッシュにあるものは復号しない。
    pub fn batch(
        &self,
        requests: &[ThumbnailRequest],
        progress: ProgressSink<'_>,
        cancel: &CancelToken,
    ) -> MediaResult<Vec<ThumbnailBatchItem>> {
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        let mut items: Vec<Option<ThumbnailBatchItem>> = requests.iter().map(|_| None).collect();
        let mut completed = 0i32;

        // 同じ入力・同じ出力幅の要求は 1 回の ffmpeg 起動でまとめる。
        let mut groups: HashMap<(String, i32), Vec<usize>> = HashMap::new();
        let mut normalized = Vec::with_capacity(requests.len());
        for (index, request) in requests.iter().enumerate() {
            if request.path.trim().is_empty() {
                return Err(MediaError::input("パスが空です"));
            }
            let full_path = resolve_path(&request.path)?;
            let max_width = request.max_width.max(MINIMUM_WIDTH);
            normalized.push((full_path.clone(), max_width));
            groups
                .entry((full_path.to_uppercase(), max_width))
                .or_default()
                .push(index);
        }

        let total = requests.len() as i32;
        for indexes in groups.values() {
            cancel.check()?;
            let (full_path, max_width) = normalized[indexes[0]].clone();

            // 1) キャッシュにあるものを先に拾う。
            let mut pending: Vec<usize> = Vec::new();
            for &index in indexes {
                let request = &requests[index];
                let cache_path = self.build_cache_path(
                    &full_path,
                    request.video_pts,
                    request.video_time_base,
                    max_width,
                );
                if let Some(cached) = try_read_cache(&cache_path) {
                    items[index] = Some(ThumbnailBatchItem {
                        request: request.clone(),
                        result: cached,
                        actual_video_pts: request.video_pts,
                        from_cache: true,
                        elapsed: Duration::ZERO,
                    });
                    completed += 1;
                } else {
                    pending.push(index);
                }
            }
            if let Some(report) = progress {
                report(ThumbnailBatchProgress { completed, total });
            }
            if pending.is_empty() {
                continue;
            }

            // 2) 残りをキーフレーム限定の 1 回の復号でまとめて取り出す。
            let mut frames: HashMap<i64, ThumbnailResult> = HashMap::new();
            let mut decode_elapsed = Duration::ZERO;
            {
                let _guard = self.concurrency.lock().unwrap();
                // 待っている間に他が埋めた分も拾っておく。
                let mut still_pending = Vec::with_capacity(pending.len());
                for &index in &pending {
                    let request = &requests[index];
                    let cache_path = self.build_cache_path(
                        &full_path,
                        request.video_pts,
                        request.video_time_base,
                        max_width,
                    );
                    if let Some(cached) = try_read_cache(&cache_path) {
                        items[index] = Some(ThumbnailBatchItem {
                            request: request.clone(),
                            result: cached,
                            actual_video_pts: request.video_pts,
                            from_cache: true,
                            elapsed: Duration::ZERO,
                        });
                        completed += 1;
                    } else {
                        still_pending.push(index);
                    }
                }
                pending = still_pending;

                if pending.len() > BATCH_DIRECT_FALLBACK_MAX {
                    let batch_stopwatch = Instant::now();
                    if let Some(decoded) =
                        self.generate_keyframes(&full_path, max_width, &pending, requests, cancel)?
                    {
                        frames = decoded;
                    }
                    decode_elapsed = batch_stopwatch.elapsed();
                }
            }

            // 3) 復号できたものを要求へ割り当てる。
            // キーフレーム限定の復号は範囲内の境界をすべて返す。要求に無かった
            // 境界も同じ画素列として確定しているので cache に残し、続く吹き出し用
            // バッチで同じ範囲をもう一度復号しないようにする（結果の画素は変えない）。
            let uniform_time_base = pending
                .first()
                .map(|&first| requests[first].video_time_base)
                .filter(|time_base| {
                    pending
                        .iter()
                        .all(|&index| requests[index].video_time_base == *time_base)
                });
            let cached_decoded_frames = uniform_time_base.is_some();
            if let Some(time_base) = uniform_time_base {
                for (&pts, result) in &frames {
                    if result.is_empty() {
                        continue;
                    }
                    let cache_path = self.build_cache_path(&full_path, pts, time_base, max_width);
                    try_write_cache(&cache_path, result, pts, time_base);
                }
            }

            let mut remaining: Vec<usize> = Vec::new();
            for &index in &pending {
                let request = &requests[index];
                match frames.get(&request.video_pts) {
                    Some(result) if !result.is_empty() => {
                        let cache_path = self.build_cache_path(
                            &full_path,
                            request.video_pts,
                            request.video_time_base,
                            max_width,
                        );
                        if !cached_decoded_frames {
                            try_write_cache(
                                &cache_path,
                                result,
                                request.video_pts,
                                request.video_time_base,
                            );
                        }
                        items[index] = Some(ThumbnailBatchItem {
                            request: request.clone(),
                            result: result.clone(),
                            actual_video_pts: request.video_pts,
                            from_cache: false,
                            elapsed: decode_elapsed,
                        });
                        completed += 1;
                    }
                    _ => remaining.push(index),
                }
            }
            if let Some(report) = progress {
                report(ThumbnailBatchProgress { completed, total });
            }

            // 4) キーフレームでない要求だけ、従来の 1 枚経路（要求以降で最初のフレーム）へ戻す。
            for index in remaining {
                cancel.check()?;
                let request = &requests[index];
                let details = self.get_detailed(request, cancel)?;
                items[index] = Some(ThumbnailBatchItem {
                    request: request.clone(),
                    result: details.result,
                    actual_video_pts: details.actual_video_pts,
                    from_cache: details.from_cache,
                    elapsed: details.elapsed,
                });
                completed += 1;
                if let Some(report) = progress {
                    report(ThumbnailBatchProgress { completed, total });
                }
            }
        }

        Ok(items
            .into_iter()
            .map(|item| item.expect("すべての要求へ結果を割り当てる"))
            .collect())
    }

    /// 要求時刻以降で最初のフレームを復号する。`-copyts` を付けて showinfo の
    /// pts_time を絶対時刻にする。
    fn generate(
        &self,
        path: &str,
        seconds: f64,
        max_width: i32,
        video_time_base: TimeBase,
        cancel: &CancelToken,
    ) -> MediaResult<ThumbnailDetails> {
        let tool = self.locator.resolve(MediaToolKind::Ffmpeg, cancel)?;

        let arguments = vec![
            "-hide_banner".to_string(),
            "-v".to_string(),
            "info".to_string(),
            "-nostdin".to_string(),
            "-copyts".to_string(),
            "-ss".to_string(),
            crate::fmt::format_0_6(seconds),
            "-i".to_string(),
            path.to_string(),
            "-frames:v".to_string(),
            "1".to_string(),
            "-an".to_string(),
            "-sn".to_string(),
            "-dn".to_string(),
            "-vf".to_string(),
            format!("{},showinfo", scale_expression(max_width)),
            "-f".to_string(),
            "rawvideo".to_string(),
            "-pix_fmt".to_string(),
            "bgra".to_string(),
            "-".to_string(),
        ];

        let stopwatch = Instant::now();
        let mut command = process::create_command(&tool.executable_path, &arguments)?;
        let mut spawned =
            process::spawn_process(&mut command, Some(process::ProcessPriority::BelowNormal))?;
        process::wait_or_kill(
            &mut spawned.child,
            &tool.executable_path,
            self.timeout,
            cancel,
        )?;
        let (pixels, stderr_bytes) = spawned.finish();
        let standard_error = String::from_utf8_lossy(&stderr_bytes).into_owned();
        let elapsed = stopwatch.elapsed();

        let exit_code = process::exit_code(&mut spawned.child).unwrap_or(-1);
        if exit_code != 0 {
            return Err(MediaError::tool_with_stderr(
                format!(
                    "サムネイルを作れませんでした（終了コード {exit_code}、{} 秒、{path}）",
                    crate::fmt::format_0_3(seconds)
                ),
                standard_error,
            ));
        }
        if pixels.is_empty() {
            return Ok(ThumbnailDetails {
                result: ThumbnailResult::empty(),
                actual_video_pts: 0,
                actual_seconds: 0.0,
                from_cache: false,
                elapsed,
            });
        }

        let parsed = parse_show_info(&standard_error);
        let (width, height) = resolve_dimensions(
            parsed.map(|f| f.width).unwrap_or(0),
            parsed.map(|f| f.height).unwrap_or(0),
            pixels.len(),
            max_width,
        );
        if width <= 0 || height <= 0 || width as usize * height as usize * 4 != pixels.len() {
            return Err(MediaError::tool(format!(
                "復号したフレームの寸法を確定できませんでした（{} バイト、{}x{}）。",
                pixels.len(),
                parsed.map(|f| f.width).unwrap_or(0),
                parsed.map(|f| f.height).unwrap_or(0)
            )));
        }

        let actual_seconds = parsed.and_then(|f| f.seconds).unwrap_or(seconds);
        let actual_pts = video_time_base.from_seconds(actual_seconds);
        Ok(ThumbnailDetails {
            result: ThumbnailResult {
                bgra_pixels: pixels,
                width,
                height,
            },
            actual_video_pts: actual_pts,
            actual_seconds,
            from_cache: false,
            elapsed,
        })
    }

    /// 要求をキーフレーム限定でまとめて復号する。復号できなければ None（呼び出し側が
    /// 1 枚経路へ戻す）。範囲は要求の最小〜最大 + 余白。1 回の起動で済ませるため、
    /// 範囲内のキーフレームはすべて復号される。
    fn generate_keyframes(
        &self,
        full_path: &str,
        max_width: i32,
        pending: &[usize],
        requests: &[ThumbnailRequest],
        cancel: &CancelToken,
    ) -> MediaResult<Option<HashMap<i64, ThumbnailResult>>> {
        let time_base = requests[pending[0]].video_time_base;
        let mut min_pts = i64::MAX;
        let mut max_pts = i64::MIN;
        for &index in pending {
            let pts = requests[index].video_pts;
            min_pts = min_pts.min(pts);
            max_pts = max_pts.max(pts);
        }
        let start_seconds = time_base.to_seconds(min_pts).max(0.0);
        let end_seconds = time_base.to_seconds(max_pts).max(start_seconds);
        let span_seconds = (end_seconds - start_seconds) + BATCH_WINDOW_MARGIN_SECONDS;

        // まずネイティブ（Media Foundation）で試す。前提が合わなければ ffmpeg へ
        // （docs/implementation-notes.md N4。HEVC デコーダの無い環境・非対応入力は None）。
        // 要求のキーだけを疎に渡す — 5 点の間にある全キーまで読まない（監査 perf#8）。
        #[cfg(windows)]
        {
            let targets: Vec<f64> = pending
                .iter()
                .map(|&index| time_base.to_seconds(requests[index].video_pts))
                .collect();
            if let Some(frames) = crate::imaging::mf_thumbnail::decode_sparse_keys_native(
                full_path, max_width, &targets, cancel,
            ) && !frames.is_empty()
            {
                return Ok(Some(frames));
            }
        }

        // ffmpeg は MF で取れなかったときだけ解決する（起動コスト・未インストール環境）。
        let tool = self.locator.resolve(MediaToolKind::Ffmpeg, cancel)?;

        let decode_mode = self.decode_mode();
        let use_hardware = match decode_mode {
            ThumbnailDecodeMode::Hardware => true,
            ThumbnailDecodeMode::Auto => !*self.hardware_decode_unavailable.lock().unwrap(),
            ThumbnailDecodeMode::Software => false,
        };

        if use_hardware {
            if let Some(frames) = self.decode_keyframes(
                &tool,
                full_path,
                max_width,
                start_seconds,
                span_seconds,
                true,
                cancel,
            )? && !frames.is_empty()
            {
                *self.hardware_decode_unavailable.lock().unwrap() = false;
                return Ok(Some(frames));
            }
            if decode_mode == ThumbnailDecodeMode::Auto {
                *self.hardware_decode_unavailable.lock().unwrap() = true;
            }
            if decode_mode == ThumbnailDecodeMode::Hardware {
                return Ok(None);
            }
        }

        self.decode_keyframes(
            &tool,
            full_path,
            max_width,
            start_seconds,
            span_seconds,
            false,
            cancel,
        )
    }

    /// 1 回の ffmpeg 起動で範囲内のキーフレームを復号し、PTS ごとの BGRA を返す。
    #[allow(clippy::too_many_arguments)]
    fn decode_keyframes(
        &self,
        tool: &MediaTool,
        path: &str,
        max_width: i32,
        start_seconds: f64,
        span_seconds: f64,
        hardware: bool,
        cancel: &CancelToken,
    ) -> MediaResult<Option<HashMap<i64, ThumbnailResult>>> {
        let filter = if hardware {
            format!(
                "hwdownload,format=nv12,{},showinfo",
                scale_expression(max_width)
            )
        } else {
            format!("{},showinfo", scale_expression(max_width))
        };

        let mut arguments = vec![
            "-hide_banner".to_string(),
            "-v".to_string(),
            "info".to_string(),
            "-nostdin".to_string(),
            "-copyts".to_string(),
        ];
        if hardware {
            // キーフレームだけを GPU で復号する。GPU が無い/非対応ならこの起動は失敗し、
            // 呼び出し側がソフトウェア経路へ切り替える。
            arguments.push("-hwaccel".to_string());
            arguments.push("d3d11va".to_string());
            arguments.push("-hwaccel_output_format".to_string());
            arguments.push("d3d11".to_string());
        }
        // 全フレームを復号せず Key フレームだけを復号する。-fps_mode passthrough で重複生成を防ぐ。
        arguments.push("-skip_frame".to_string());
        arguments.push("nokey".to_string());
        arguments.push("-ss".to_string());
        arguments.push(crate::fmt::format_0_6(start_seconds));
        arguments.push("-t".to_string());
        arguments.push(crate::fmt::format_0_6(span_seconds));
        arguments.push("-i".to_string());
        arguments.push(path.to_string());
        arguments.push("-an".to_string());
        arguments.push("-sn".to_string());
        arguments.push("-dn".to_string());
        arguments.push("-vf".to_string());
        arguments.push(filter);
        arguments.push("-fps_mode".to_string());
        arguments.push("passthrough".to_string());
        arguments.push("-f".to_string());
        arguments.push("rawvideo".to_string());
        arguments.push("-pix_fmt".to_string());
        arguments.push("bgra".to_string());
        arguments.push("-".to_string());

        let mut command = process::create_command(&tool.executable_path, &arguments)?;
        let mut spawned =
            process::spawn_process(&mut command, Some(process::ProcessPriority::BelowNormal))?;
        process::wait_or_kill(
            &mut spawned.child,
            &tool.executable_path,
            self.timeout * 4,
            cancel,
        )?;
        let (pixels, stderr_bytes) = spawned.finish();

        if process::exit_code(&mut spawned.child).unwrap_or(-1) != 0 {
            return Ok(None);
        }
        let standard_error = String::from_utf8_lossy(&stderr_bytes);
        let parsed = parse_show_info_frames(&standard_error);
        if parsed.is_empty() {
            return Ok(None);
        }

        let width = parsed[0].width;
        let height = parsed[0].height;
        if width <= 0 || height <= 0 {
            return Ok(None);
        }
        let frame_bytes = width as usize * height as usize * 4;
        if pixels.len() != parsed.len() * frame_bytes {
            return Ok(None);
        }

        let mut frames = HashMap::with_capacity(parsed.len());
        for (i, frame) in parsed.iter().enumerate() {
            if frame.width != width || frame.height != height {
                return Ok(None);
            }
            if frames.contains_key(&frame.pts) {
                continue;
            }
            let start = i * frame_bytes;
            frames.insert(
                frame.pts,
                ThumbnailResult {
                    bgra_pixels: pixels[start..start + frame_bytes].to_vec(),
                    width,
                    height,
                },
            );
        }
        Ok(Some(frames))
    }

    /// キャッシュキー: `path|size|lastWriteTicks|pts|tbNum|tbDen|maxWidth` の SHA-256 先頭 32 桁。
    fn build_cache_path(
        &self,
        path: &str,
        video_pts: i64,
        video_time_base: TimeBase,
        max_width: i32,
    ) -> PathBuf {
        let metadata = fs::metadata(path).ok();
        let length = metadata.as_ref().map(|m| m.len()).unwrap_or(0);
        let write_ticks = metadata.as_ref().map(last_write_ticks).unwrap_or(0);
        let material = format!(
            "{path}|{length}|{write_ticks}|{video_pts}|{}|{}|{max_width}",
            video_time_base.numerator(),
            video_time_base.denominator()
        );
        let hash = Sha256::digest(material.as_bytes());
        let hex = hex_lower(&hash);
        self.cache_directory.join(format!("{}.thumb", &hex[..32]))
    }
}

fn default_cache_directory() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("ClipTrim").join("cache").join("thumb")
}

fn resolve_path(path: &str) -> MediaResult<String> {
    let candidate = Path::new(path);
    let full = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(candidate))
            .map_err(|e| MediaError::input(format!("パスを解決できませんでした: {path}（{e}）")))?
    };
    if !full.is_file() {
        return Err(MediaError::input(format!(
            "ファイルが見つかりません: {}",
            full.to_string_lossy()
        )));
    }
    Ok(full.to_string_lossy().into_owned())
}

/// キャッシュキー用の `FileInfo.LastWriteTimeUtc.Ticks` 相当値
/// （FILETIME + 0001〜1601 年のオフセット = .NET ticks）。
#[cfg(windows)]
fn last_write_ticks(metadata: &fs::Metadata) -> u64 {
    use std::os::windows::fs::MetadataExt;
    metadata
        .last_write_time()
        .saturating_add(504_911_232_000_000_000)
}

#[cfg(not(windows))]
fn last_write_ticks(metadata: &fs::Metadata) -> u64 {
    use std::time::UNIX_EPOCH;
    metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| {
            d.as_secs() * 10_000_000
                + d.subsec_nanos() as u64 / 100
                + 116_444_736_000_000_000
                + 504_911_232_000_000_000
        })
        .unwrap_or(0)
}

/// showinfo の 1 行目（実際に復号された先頭フレーム）から pts と出力寸法を読む。
/// 戻り値: (pts_time 秒, 幅, 高さ)。読めなければ None。
#[derive(Debug, Clone, Copy)]
pub struct ShowInfoFirst {
    pub seconds: Option<f64>,
    pub width: i32,
    pub height: i32,
}

pub fn parse_show_info(standard_error: &str) -> Option<ShowInfoFirst> {
    for line in standard_error.lines() {
        if line.trim().is_empty() || !line.contains("Parsed_showinfo") {
            continue;
        }

        let seconds = line.find("pts_time:").and_then(|index| {
            let rest = line[index + "pts_time:".len()..].trim_start();
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            rest[..end].parse::<f64>().ok()
        });

        if let Some(size_index) = line.find(" s:") {
            let rest = &line[size_index + 3..];
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let size_text = &rest[..end];
            if let Some(x) = size_text.find('x')
                && x > 0
                && let (Ok(width), Ok(height)) = (
                    size_text[..x].parse::<i32>(),
                    size_text[x + 1..].parse::<i32>(),
                )
            {
                return Some(ShowInfoFirst {
                    seconds,
                    width,
                    height,
                });
            }
        }
        if let Some(seconds) = seconds {
            return Some(ShowInfoFirst {
                seconds: Some(seconds),
                width: 0,
                height: 0,
            });
        }
    }
    None
}

/// showinfo が出力した復号フレームを順に読む。1 フレームにつき
/// 「n: ... pts: ... s:WxH」の行が 1 本出る。同じフレームに対する色情報などの
/// 継続行（n: を含まない）は読み飛ばす。
pub fn parse_show_info_frames(standard_error: &str) -> Vec<ShowInfoFrame> {
    let mut frames = Vec::new();
    for line in standard_error.lines() {
        if line.trim().is_empty() || !line.contains("Parsed_showinfo") || !line.contains(" n:") {
            continue;
        }

        let Some(pts_index) = line.find(" pts:") else {
            continue;
        };
        let pts_rest = line[pts_index + " pts:".len()..].trim_start();
        let pts_end = pts_rest.find(char::is_whitespace).unwrap_or(pts_rest.len());
        let Ok(pts) = pts_rest[..pts_end].parse::<i64>() else {
            continue;
        };

        let mut width = 0;
        let mut height = 0;
        if let Some(size_index) = line.find(" s:") {
            let rest = &line[size_index + 3..];
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let size_text = &rest[..end];
            if let Some(x) = size_text.find('x')
                && x > 0
            {
                width = size_text[..x].parse().unwrap_or(0);
                height = size_text[x + 1..].parse().unwrap_or(0);
            }
        }
        frames.push(ShowInfoFrame { pts, width, height });
    }
    frames
}

fn resolve_dimensions(
    parsed_width: i32,
    parsed_height: i32,
    byte_count: usize,
    requested_width: i32,
) -> (i32, i32) {
    if parsed_width > 0
        && parsed_height > 0
        && parsed_width as usize * parsed_height as usize * 4 == byte_count
    {
        return (parsed_width, parsed_height);
    }
    // showinfo を読めなかった場合は、要求幅とバイト数から高さを求める。
    let row = requested_width.max(1) as usize * 4;
    if byte_count.is_multiple_of(row) {
        let height = byte_count / row;
        if height > 0 {
            return (requested_width, height as i32);
        }
    }
    (0, 0)
}

fn scale_expression(max_width: i32) -> String {
    format!("scale=w='if(gt(iw,{max_width}),{max_width},iw)':h=-2")
}

fn try_read_cache(cache_path: &Path) -> Option<ThumbnailResult> {
    let bytes = fs::read(cache_path).ok()?;
    if bytes.len() <= CACHE_HEADER_BYTES {
        return None;
    }
    if bytes[0..4] != *CACHE_MAGIC {
        return None;
    }
    if i32::from_le_bytes(bytes[4..8].try_into().unwrap()) != CACHE_VERSION {
        return None;
    }
    let width = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let height = i32::from_le_bytes(bytes[12..16].try_into().unwrap());
    if width <= 0 || height <= 0 {
        return None;
    }
    let expected = width as usize * height as usize * 4;
    if bytes.len() - CACHE_HEADER_BYTES != expected {
        return None;
    }
    Some(ThumbnailResult {
        bgra_pixels: bytes[CACHE_HEADER_BYTES..].to_vec(),
        width,
        height,
    })
}

fn try_write_cache(
    cache_path: &Path,
    result: &ThumbnailResult,
    actual_video_pts: i64,
    video_time_base: TimeBase,
) {
    let write = || -> std::io::Result<()> {
        if let Some(parent) = cache_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut bytes = Vec::with_capacity(CACHE_HEADER_BYTES + result.bgra_pixels.len());
        bytes.extend_from_slice(CACHE_MAGIC);
        bytes.extend_from_slice(&CACHE_VERSION.to_le_bytes());
        bytes.extend_from_slice(&result.width.to_le_bytes());
        bytes.extend_from_slice(&result.height.to_le_bytes());
        bytes.extend_from_slice(&actual_video_pts.to_le_bytes());
        bytes.extend_from_slice(&video_time_base.numerator().to_le_bytes());
        bytes.extend_from_slice(&video_time_base.denominator().to_le_bytes());
        bytes.extend_from_slice(&result.bgra_pixels);
        fs::write(cache_path, bytes)
    };
    // キャッシュ書き込みの失敗は無視する（I5: 学習・表示補助の失敗で編集を止めない）。
    let _ = write();
}
