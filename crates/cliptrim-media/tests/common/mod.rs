//! Media.Tests の試験インフラ（`MediaFixtures` / `MediaTestEnvironment` /
//! `ProbeJson` / `TemporaryOutputDirectory`）の移植。
//!
//! 各試験バイナリは必要な物だけ使うため dead_code を許可する。
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use cliptrim_media::tools::{MediaToolKind, MediaToolLocator};

/// `MediaTestEnvironment.EnableVariable`。
pub const ENABLE_VARIABLE: &str = "CLIPTRIM_MEDIA_TESTS";

/// `MediaTestEnvironment.SamplePathVariable`。
pub const SAMPLE_PATH_VARIABLE: &str = "CLIPTRIM_MEDIA_SAMPLE";

/// `MediaTestEnvironment.DefaultSamplePath`。
pub const DEFAULT_SAMPLE_PATH: &str = r"D:\obs\Replay 2026-11-07 15-13-25.mp4";

pub fn media_tests_enabled() -> bool {
    std::env::var(ENABLE_VARIABLE).as_deref() == Ok("1")
}

pub fn sample_path() -> String {
    std::env::var(SAMPLE_PATH_VARIABLE)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_SAMPLE_PATH.to_string())
}

/// `CanRunSample` 相当。実素材試験の実行可否と理由。
pub fn can_run_sample() -> Result<(), String> {
    if !media_tests_enabled() {
        return Err(format!(
            "環境変数 {ENABLE_VARIABLE}=1 が設定されていないためスキップしました。"
        ));
    }
    let path = sample_path();
    if !Path::new(&path).is_file() {
        return Err(format!("実素材が見つかりません: {path}"));
    }
    Ok(())
}

// ============================== MediaFixtures ==============================

const KEY_FRAME_INTERVAL: i32 = 250;

static SHARED_FIXTURE: OnceLock<Option<PathBuf>> = OnceLock::new();

/// 共有の fixture（HEVC Main 8bit 4:2:0 + AAC-LC、240fps、time_base 1/15360）。
/// 生成できない環境では None を返し、呼び出し側は試験をスキップする。
pub fn media_fixture() -> Option<&'static Path> {
    SHARED_FIXTURE.get_or_init(create_fixture).as_deref()
}

/// fixture の複製を作る（更新時刻の試験に使う）。
pub fn create_fixture_copy(destination: &Path) -> Option<PathBuf> {
    let source = media_fixture()?;
    std::fs::copy(source, destination).ok()?;
    Some(destination.to_path_buf())
}

fn create_fixture() -> Option<PathBuf> {
    let locator = MediaToolLocator::create_default();
    let ffmpeg = locator.resolve(MediaToolKind::Ffmpeg).ok()?;
    let directory =
        std::env::temp_dir().join(format!("cliptrim-media-fixtures-{}", std::process::id()));
    std::fs::create_dir_all(&directory).ok()?;
    let path = directory.join("fixture.mp4");
    if path.is_file()
        && std::fs::metadata(&path)
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    {
        return Some(path);
    }

    let status = std::process::Command::new(&ffmpeg.executable_path)
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=240:duration=6",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            &format!(
                "keyint={KEY_FRAME_INTERVAL}:min-keyint={KEY_FRAME_INTERVAL}:scenecut=0:bframes=0"
            ),
            "-pix_fmt",
            "yuv420p",
            "-tag:v",
            "hev1",
            "-video_track_timescale",
            "15360",
            "-fps_mode",
            "cfr",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-ac",
            "2",
            "-shortest",
        ])
        .arg(&path)
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;

    if !status.success() || !path.is_file() {
        return None;
    }
    Some(path)
}

// ============================== ProbeJson ==============================

/// `ProbeJson.Build` の引数。実素材と同じ形（pos/size/nb_frames が文字列）を再現する。
#[derive(Debug, Clone)]
pub struct ProbeJsonSpec {
    pub format_name: String,
    pub video_codec: String,
    pub video_profile: String,
    pub pixel_format: String,
    pub video_codec_tag: String,
    pub has_b_frames: i32,
    pub color_transfer: String,
    pub r_frame_rate: String,
    pub average_frame_rate: String,
    pub video_stream_count: i32,
    pub audio_stream_count: i32,
    pub audio_codec: String,
    pub audio_profile: String,
    pub video_width: i32,
    pub video_height: i32,
    pub extradata_size: i32,
    pub level: i32,
}

impl Default for ProbeJsonSpec {
    fn default() -> Self {
        Self {
            format_name: "mov,mp4,m4a,3gp,3g2,mj2".to_string(),
            video_codec: "hevc".to_string(),
            video_profile: "Main".to_string(),
            pixel_format: "yuv420p".to_string(),
            video_codec_tag: "hev1".to_string(),
            has_b_frames: 0,
            color_transfer: "bt709".to_string(),
            r_frame_rate: "240/1".to_string(),
            average_frame_rate: "240/1".to_string(),
            video_stream_count: 1,
            audio_stream_count: 1,
            audio_codec: "aac".to_string(),
            audio_profile: "LC".to_string(),
            video_width: 2560,
            video_height: 1440,
            extradata_size: 119,
            level: 156,
        }
    }
}

impl ProbeJsonSpec {
    pub fn build(&self) -> String {
        let mut builder = String::from("{\"streams\":[");
        let mut stream_index = 0;

        for _ in 0..self.video_stream_count {
            if stream_index > 0 {
                builder.push(',');
            }
            builder.push_str(&format!(
                "{{\"index\":{stream_index},\"codec_name\":\"{vc}\",\"codec_long_name\":\"H.265 / HEVC\",\"profile\":\"{vp}\",\"codec_type\":\"video\",\"codec_tag_string\":\"{vct}\",\"codec_tag\":\"0x31766568\",\"width\":{vw},\"height\":{vh},\"coded_width\":{vw},\"coded_height\":{vh},\"has_b_frames\":{hbf},\"sample_aspect_ratio\":\"1:1\",\"display_aspect_ratio\":\"16:9\",\"pix_fmt\":\"{pf}\",\"level\":{level},\"color_range\":\"tv\",\"color_space\":\"bt709\",\"color_transfer\":\"{ct}\",\"color_primaries\":\"bt709\",\"r_frame_rate\":\"{rfr}\",\"avg_frame_rate\":\"{afr}\",\"time_base\":\"1/15360\",\"start_pts\":0,\"duration_ts\":2750464,\"duration\":\"179.066667\",\"bit_rate\":\"106079806\",\"nb_frames\":\"42976\",\"extradata_size\":{eds},\"disposition\":{{\"default\":1}},\"tags\":{{\"language\":\"und\",\"handler_name\":\"VideoHandler\"}}}}",
                stream_index = stream_index,
                vc = self.video_codec,
                vp = self.video_profile,
                vct = self.video_codec_tag,
                vw = self.video_width,
                vh = self.video_height,
                hbf = self.has_b_frames,
                pf = self.pixel_format,
                level = self.level,
                ct = self.color_transfer,
                rfr = self.r_frame_rate,
                afr = self.average_frame_rate,
                eds = self.extradata_size,
            ));
            stream_index += 1;
        }

        for _ in 0..self.audio_stream_count {
            if stream_index > 0 {
                builder.push(',');
            }
            builder.push_str(&format!(
                "{{\"index\":{stream_index},\"codec_name\":\"{ac}\",\"codec_long_name\":\"AAC\",\"profile\":\"{ap}\",\"codec_type\":\"audio\",\"codec_tag_string\":\"mp4a\",\"codec_tag\":\"0x6134706d\",\"sample_fmt\":\"fltp\",\"sample_rate\":\"48000\",\"channels\":2,\"channel_layout\":\"stereo\",\"initial_padding\":0,\"time_base\":\"1/48000\",\"start_pts\":0,\"duration_ts\":8594432,\"duration\":\"179.050667\",\"bit_rate\":\"163925\",\"nb_frames\":\"8393\",\"extradata_size\":5,\"disposition\":{{\"default\":1}},\"tags\":{{\"language\":\"und\",\"handler_name\":\"SoundHandler\",\"name\":\"Track1\"}}}}",
                stream_index = stream_index,
                ac = self.audio_codec,
                ap = self.audio_profile,
            ));
            stream_index += 1;
        }

        builder.push_str("],\"format\":");
        builder.push_str(&format!(
            "{{\"filename\":\"D:\\\\obs\\\\sample.mp4\",\"nb_streams\":{stream_index},\"format_name\":\"{fn_}\",\"format_long_name\":\"QuickTime / MOV\",\"start_time\":\"0.000000\",\"duration\":\"179.066667\",\"size\":\"2378388311\",\"bit_rate\":\"106257109\",\"probe_score\":100,\"tags\":{{\"major_brand\":\"isom\",\"minor_version\":\"512\",\"compatible_brands\":\"isomiso2mp41\",\"encoder\":\"Lavf61.1.100\"}}}}",
            stream_index = stream_index,
            fn_ = self.format_name,
        ));
        builder.push('}');
        builder
    }
}

pub fn probe_json() -> String {
    ProbeJsonSpec::default().build()
}

// ============================== TemporaryOutputDirectory ==============================

/// `TemporaryOutputDirectory` 相当。Drop で再帰削除する。
pub struct TempDir {
    pub root: PathBuf,
}

impl TempDir {
    pub fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("cliptrim-{name}-{}", uuid_like()));
        std::fs::create_dir_all(&root).expect("create temp dir");
        Self { root }
    }

    pub fn combine(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// GUID 風の一意な接尾辞（外部依存を増やさない簡易版）。
pub fn uuid_like() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{nanos:x}{:04x}{:x}", std::process::id() as u64, counter)
}

// ============================== 時刻 ==============================

/// .NET UTC ticks を SystemTime にしてファイルの更新時刻へ書く
/// （`File.SetLastWriteTimeUtc` 相当）。
pub fn set_last_write_utc_ticks(path: &Path, utc_ticks: i64) {
    let nanos = (utc_ticks - cliptrim_core::Timestamp::UNIX_EPOCH_TICKS) * 100;
    let time = if nanos >= 0 {
        std::time::UNIX_EPOCH + std::time::Duration::from_nanos(nanos as u64)
    } else {
        std::time::UNIX_EPOCH - std::time::Duration::from_nanos((-nanos) as u64)
    };
    let file = std::fs::File::options()
        .write(true)
        .open(path)
        .expect("open for set_modified");
    file.set_modified(time).expect("set_modified");
}
