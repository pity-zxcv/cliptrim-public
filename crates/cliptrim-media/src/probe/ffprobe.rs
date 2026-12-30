//! ffprobe による基本解析（C# `ClipTrim.Media.Probe.FfprobeProbe`）。
//!
//! 引数はプロセスへ1要素ずつ渡し、シェル文字列連結をしない（design §8）。
//! 出力は `-print_format json` の構造化データだけを正本とし、stderr の文章では
//! 成否を判定しない（technical-spec §3）。

use std::sync::Mutex;
use std::time::Duration;

use cliptrim_core::{
    AudioStreamInfo, ProbeResult, SourceIdentity, StreamDescriptor, StreamKind, TimeBase,
    VideoStreamInfo, gcd, lcm,
};
use sha2::{Digest, Sha256};

use crate::cache::{MediaIndexCache, MediaToolIdentity};
use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::probe::document::{FfprobeDocument, FfprobeStreamInfo};
use crate::probe::eligibility;
use crate::probe::fingerprint;
use crate::probe::{ProbeOutcome, new_probe_outcome};
use crate::process::{self, ProcessPriority};
use crate::tools::{MediaToolKind, MediaToolLocator, full_path};
use crate::win32;

/// キャッシュのヒット・ミスを記録するログ関数。
pub type CacheLogFn = Box<dyn Fn(&str) + Send>;

/// ffprobe による基本解析（`MediaProbe` の実装）。
pub struct FfprobeProbe {
    locator: MediaToolLocator,
    timeout: Duration,
    /// 解析結果のディスクキャッシュを使うか。既定は有効。
    pub enable_disk_cache: bool,
    /// ディスクキャッシュの置き場所。None なら既定。
    pub disk_cache_directory: Option<String>,
    /// キャッシュのヒット・ミスを記録する先（ログ用）。
    pub cache_log: Mutex<Option<CacheLogFn>>,
}

impl FfprobeProbe {
    pub(crate) fn resolve_ffprobe(&self) -> MediaResult<crate::tools::MediaTool> {
        self.locator
            .resolve(MediaToolKind::Ffprobe, CancelToken::none())
    }
    pub(crate) fn tool_identity(&self) -> Option<MediaToolIdentity> {
        MediaToolIdentity::try_read(self.locator.find_executable(MediaToolKind::Ffprobe))
    }

    pub fn new(locator: Option<MediaToolLocator>) -> Self {
        Self {
            locator: locator.unwrap_or_else(MediaToolLocator::create_default),
            timeout: Duration::from_secs(60),
            enable_disk_cache: true,
            disk_cache_directory: None,
            cache_log: Mutex::new(None),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn locator(&self) -> &MediaToolLocator {
        &self.locator
    }

    fn log(&self, message: &str) {
        if let Some(log) = self.cache_log.lock().expect("cache log").as_ref() {
            log(message);
        }
    }

    /// 生の ffprobe 文書も返す。適格性の詳細表示や索引構築の再利用に使う。
    pub fn probe_document(&self, path: &str) -> MediaResult<ProbeOutcome> {
        let full_path = resolve_input_path(path)?;

        // 同じ内容・同じ ffprobe の実体であれば、前回の ffprobe 出力から同じ解析結果を作れる。
        let cache = self
            .enable_disk_cache
            .then(|| MediaIndexCache::create_default(self.disk_cache_directory.as_deref()))
            .flatten();
        let tool_identity = cache.as_ref().and_then(|_| {
            MediaToolIdentity::try_read(self.locator.find_executable(MediaToolKind::Ffprobe))
        });
        let file_identity = cache
            .as_ref()
            .and(tool_identity.as_ref())
            .and_then(|_| win32::try_read(&full_path));

        let cache_miss_reason: Option<String>;
        if let (Some(cache), Some(tool), Some(file)) = (&cache, &tool_identity, &file_identity) {
            let (cached, reason) = cache.try_read_probe(file, tool);
            if let Some((document_json, tool_version)) = cached {
                match FfprobeDocument::parse(&document_json) {
                    Ok(document) => {
                        self.log(&format!("probe キャッシュ: ヒット（{full_path}）"));
                        return build_outcome(
                            &full_path,
                            document,
                            MediaToolLocator::tool_name(MediaToolKind::Ffprobe).to_string(),
                            tool_version,
                            document_json,
                        );
                    }
                    Err(error) => {
                        cache_miss_reason =
                            Some(format!("保存された文書を解析できません（{error}）"));
                    }
                }
            } else {
                cache_miss_reason = reason;
            }
        } else {
            cache_miss_reason = Some("キャッシュを使えません".to_string());
        }

        self.log(&format!(
            "probe キャッシュ: ミス（{}）",
            cache_miss_reason.unwrap_or_else(|| "内容が一致しません".to_string())
        ));

        let tool = self
            .locator
            .resolve(MediaToolKind::Ffprobe, CancelToken::none())?;

        let arguments = vec![
            "-hide_banner".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-print_format".to_string(),
            "json".to_string(),
            "-show_format".to_string(),
            "-show_streams".to_string(),
            full_path.clone(),
        ];

        let mut command = process::create_command(&tool.executable_path, &arguments)?;
        let capture = process::run_to_end(
            &mut command,
            self.timeout,
            Some(ProcessPriority::BelowNormal),
            CancelToken::none(),
        )
        .map_err(|error| {
            let stderr = match &error {
                MediaError::Tool(tool) => tool.standard_error.clone(),
                _ => None,
            };
            match stderr {
                Some(stderr) => MediaError::tool_with_stderr(
                    format!("ffprobe を実行できませんでした: {full_path}"),
                    stderr,
                ),
                None => MediaError::tool(format!(
                    "ffprobe を実行できませんでした: {full_path}（{error}）"
                )),
            }
        })?;

        if capture.exit_code != 0 {
            return Err(MediaError::tool_with_stderr(
                format!(
                    "ffprobe が入力を読み取れませんでした（終了コード {}）: {full_path}",
                    capture.exit_code
                ),
                capture.standard_error,
            ));
        }

        let document = FfprobeDocument::parse(&capture.standard_output)?;
        let outcome = build_outcome(
            &full_path,
            document,
            tool.name.clone(),
            tool.version.clone(),
            capture.standard_output.clone(),
        )?;

        if let (Some(cache), Some(tool_identity), Some(file_identity)) =
            (cache.as_ref(), tool_identity, file_identity)
        {
            let guard = self.cache_log.lock().expect("cache log");
            cache.try_write_probe(
                &file_identity,
                &tool_identity,
                &capture.standard_output,
                &tool.name,
                &tool.version,
                guard.as_deref(),
            );
        }

        Ok(outcome)
    }
}

/// 文書から `ProbeOutcome` を組み立てる（C# `BuildOutcome`）。
/// 実行経路とキャッシュ経路で同じ関数を通す。
pub fn build_outcome(
    full_path: &str,
    document: FfprobeDocument,
    tool_name: String,
    tool_version: String,
    raw_json: String,
) -> MediaResult<ProbeOutcome> {
    let identity = create_identity(full_path)?;
    let movie_time_base = compute_movie_time_base(&document.streams);
    let eligibility_result = eligibility::combine(&[
        eligibility::validate(&document),
        eligibility::validate_extension(full_path, &document),
    ]);
    let streams = document.streams.iter().map(map_stream).collect();

    let result = ProbeResult {
        path: full_path.to_string(),
        identity,
        streams,
        movie_time_base,
        eligibility: eligibility_result,
        tool_name,
        tool_version,
    };

    Ok(new_probe_outcome(result, document, raw_json))
}

/// 映像と音声の time_base を正確に表現できる共通 timescale を作る
/// （C# `ComputeMovieTimeBase`、technical-spec §6）。
pub fn compute_movie_time_base(streams: &[FfprobeStreamInfo]) -> TimeBase {
    let mut unit: i64 = 1;
    for stream in streams {
        if !stream.is_video() && !stream.is_audio() {
            continue;
        }
        let time_base = stream.time_base;
        let reduced = time_base.denominator() / gcd(time_base.numerator(), time_base.denominator());
        unit = lcm(unit, reduced).unwrap_or(unit);
    }
    TimeBase::new_unchecked(1, if unit <= 0 { 1 } else { unit })
}

/// ストリーム情報を Core の `StreamDescriptor` へ移す（C# `MapStream`）。
pub fn map_stream(stream: &FfprobeStreamInfo) -> StreamDescriptor {
    let kind = if stream.is_video() {
        StreamKind::Video
    } else if stream.is_audio() {
        StreamKind::Audio
    } else {
        StreamKind::Other
    };

    let video = stream.is_video().then(|| VideoStreamInfo {
        width: stream.width,
        height: stream.height,
        coded_width: stream.coded_width,
        coded_height: stream.coded_height,
        pixel_format: stream.pixel_format.clone(),
        profile: stream.profile.clone(),
        level: stream.level,
        color_range: stream.color_range.clone(),
        color_space: stream.color_space.clone(),
        color_transfer: stream.color_transfer.clone(),
        color_primaries: stream.color_primaries.clone(),
        sample_aspect_ratio: stream.sample_aspect_ratio.clone(),
        display_aspect_ratio: stream.display_aspect_ratio.clone(),
        has_b_frames: stream.has_b_frames != 0,
        average_frame_rate: stream.average_frame_rate.clone(),
        extradata_size: stream.extradata_size,
    });

    let audio = stream.is_audio().then(|| AudioStreamInfo {
        sample_rate: stream.sample_rate,
        channels: stream.channels,
        channel_layout: stream.channel_layout.clone(),
        profile: stream.profile.clone(),
        initial_padding: stream.initial_padding,
    });

    StreamDescriptor {
        index: stream.index,
        kind,
        codec_name: stream.codec_name.clone(),
        codec_tag: stream.codec_tag_string.clone(),
        time_base: stream.time_base,
        duration_ticks: stream.duration_ticks,
        codec_config_hash: compute_codec_config_hash(stream),
        video,
        audio,
        language: stream.language.clone(),
        handler_name: stream.handler_name.clone(),
        is_default: stream.is_default,
    }
}

/// codec config の同一性を示す値（C# `ComputeCodecConfigHash`）。
/// ffprobe の stream 情報からは extradata の実バイト列を取得できないため、
/// `codec_name|codec_tag|profile|level|extradata_size` 連結の SHA-256 を代用とする
/// （C# と同じ式。ネイティブ経路も同じ代理ハッシュに揃えて経路差をなくす）。
pub fn compute_codec_config_hash(stream: &FfprobeStreamInfo) -> String {
    let material = format!(
        "{}|{}|{}|{}|{}",
        stream.codec_name,
        stream.codec_tag_string,
        stream.profile,
        stream
            .level
            .map(|level| level.to_string())
            .unwrap_or_else(|| "-".to_string()),
        stream.extradata_size
    );
    let digest = Sha256::digest(material.as_bytes());
    fingerprint::hex_lower(&digest)
}

/// パスから実体識別情報を作る（C# `CreateIdentity`）。
/// SHA-256 は probe では計算しない（全読みを避ける）。
pub fn create_identity(path: &str) -> MediaResult<SourceIdentity> {
    let full_path = full_path(path).map_err(MediaError::Io)?;
    let info = win32::read(&full_path.to_string_lossy())?;
    let last_write_time = info.last_write_time();
    let captured_at = cliptrim_core::Timestamp::from_utc_ticks(info.captured_at_utc_ticks);
    Ok(SourceIdentity::new(
        full_path.to_string_lossy().into_owned(),
        info.volume_serial,
        info.file_id,
        info.size,
        last_write_time,
        captured_at,
        fingerprint::NOT_COMPUTED,
    ))
}

/// `ResolveInputPath`。存在しなければ `MediaInputException` 相当。
pub fn resolve_input_path(path: &str) -> MediaResult<String> {
    if path.trim().is_empty() {
        return Err(MediaError::input("パスが空です"));
    }
    let full = full_path(path).map_err(MediaError::Io)?;
    if !full.is_file() {
        return Err(MediaError::input(format!(
            "ファイルが見つかりません: {}",
            full.display()
        )));
    }
    Ok(full.to_string_lossy().into_owned())
}
