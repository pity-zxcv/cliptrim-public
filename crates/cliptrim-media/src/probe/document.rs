//! ffprobe の JSON 出力（`-show_format -show_streams`）を読み取った結果
//! （C# `ClipTrim.Media.Probe.FfprobeDocument` / `FfprobeStreamInfo` / `FfprobeFormatInfo`）。
//!
//! ネイティブ解析（`crate::native`）もこの形を作る。CLI・適格性判定・索引構築は
//! ここから先は経路を区別しないため、同じ値を同じ形で供給することが一致の条件。

use cliptrim_core::TimeBase;

use crate::error::{MediaError, MediaResult};

/// ffprobe の format セクション（C# `FfprobeFormatInfo`）。
#[derive(Debug, Clone, Default)]
pub struct FfprobeFormatInfo {
    pub format_name: String,
    pub format_long_name: String,
    pub duration: Option<String>,
    pub start_time: Option<String>,
    pub size: Option<i64>,
    pub bit_rate: Option<i64>,
    pub major_brand: Option<String>,
    pub compatible_brands: Option<String>,
    pub encoder: Option<String>,
}

/// ffprobe の stream セクション1件分（C# `FfprobeStreamInfo`）。
#[derive(Debug, Clone)]
pub struct FfprobeStreamInfo {
    pub index: i32,
    pub codec_type: String,
    pub codec_name: String,
    pub codec_long_name: String,
    pub profile: String,
    /// 例: "hev1" / "hvc1" / "mp4a"。codec config の同一性判断の一部に使う。
    pub codec_tag_string: String,
    pub codec_tag: String,
    pub width: i32,
    pub height: i32,
    pub coded_width: i32,
    pub coded_height: i32,
    pub has_b_frames: i32,
    pub pixel_format: String,
    pub level: Option<i32>,
    pub color_range: String,
    pub color_space: String,
    pub color_transfer: String,
    pub color_primaries: String,
    pub sample_aspect_ratio: String,
    pub display_aspect_ratio: String,
    pub r_frame_rate: String,
    pub average_frame_rate: String,
    /// stream の time_base。映像は本素材で 1/15360。
    pub time_base: TimeBase,
    pub time_base_text: String,
    pub start_pts: Option<i64>,
    pub duration_ticks: Option<i64>,
    pub bit_rate: Option<i64>,
    pub frame_count: Option<i64>,
    pub extradata_size: i32,
    pub sample_rate: i32,
    pub channels: i32,
    pub channel_layout: String,
    pub initial_padding: Option<i32>,
    pub language: Option<String>,
    pub handler_name: Option<String>,
    pub track_name: Option<String>,
    pub is_default: bool,
}

impl FfprobeStreamInfo {
    pub fn is_video(&self) -> bool {
        self.codec_type.eq_ignore_ascii_case("video")
    }

    pub fn is_audio(&self) -> bool {
        self.codec_type.eq_ignore_ascii_case("audio")
    }

    /// ffprobe の duration / nb_frames が無い場合に備えた近似フレームレート。
    pub fn frame_rate_value(&self) -> Option<f64> {
        parse_rational(&self.r_frame_rate).or_else(|| parse_rational(&self.average_frame_rate))
    }
}

/// `"240/1"` 形式を数値にする。0 や "0/0" は None（C# `ParseRational`）。
pub fn parse_rational(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    match text.split_once('/') {
        None => {
            let single: f64 = text.parse().ok()?;
            if single > 0.0 { Some(single) } else { None }
        }
        Some((num, den)) => {
            let numerator: i64 = num.parse().ok()?;
            let denominator: i64 = den.parse().ok()?;
            if denominator == 0 || numerator <= 0 {
                return None;
            }
            Some(numerator as f64 / denominator as f64)
        }
    }
}

/// `"1/15360"` を `TimeBase` にする。読めない場合は例外（C# `ParseTimeBase`）。
pub fn parse_time_base(text: &str) -> MediaResult<TimeBase> {
    let text = text.trim();
    if text.is_empty() {
        return Err(MediaError::input("time_base が出力に含まれていません。"));
    }
    let Some((num, den)) = text.split_once('/') else {
        return Err(MediaError::input(format!(
            "time_base の形式が想定外です: {text}"
        )));
    };
    let numerator: i64 = num
        .parse()
        .map_err(|_| MediaError::input(format!("time_base の分子を読めません: {text}")))?;
    let denominator: i64 = den
        .parse()
        .map_err(|_| MediaError::input(format!("time_base の分母を読めません: {text}")))?;
    if numerator <= 0 || denominator <= 0 {
        return Err(MediaError::input(format!(
            "time_base が正の有理数ではありません: {text}"
        )));
    }
    Ok(TimeBase::new_unchecked(numerator, denominator))
}

/// ffprobe の JSON 文書（C# `FfprobeDocument`）。
#[derive(Debug, Clone)]
pub struct FfprobeDocument {
    pub format: FfprobeFormatInfo,
    pub streams: Vec<FfprobeStreamInfo>,
}

impl FfprobeDocument {
    pub fn video_streams(&self) -> Vec<&FfprobeStreamInfo> {
        self.streams.iter().filter(|s| s.is_video()).collect()
    }

    pub fn audio_streams(&self) -> Vec<&FfprobeStreamInfo> {
        self.streams.iter().filter(|s| s.is_audio()).collect()
    }

    pub fn primary_video(&self) -> Option<&FfprobeStreamInfo> {
        self.streams.iter().find(|s| s.is_video())
    }

    /// ffprobe の JSON 文字列を読み取る（C# `FfprobeDocument.Parse`）。
    pub fn parse(json: &str) -> MediaResult<Self> {
        if json.trim().is_empty() {
            return Err(MediaError::input("ffprobe の出力が空でした。"));
        }
        let root: serde_json::Value = serde_json::from_str(json).map_err(|e| {
            MediaError::input(format!(
                "ffprobe の出力を JSON として読み取れませんでした。{e}"
            ))
        })?;

        let format = root.get("format").map(parse_format).unwrap_or_default();

        let mut streams = Vec::new();
        if let Some(serde_json::Value::Array(list)) = root.get("streams") {
            for element in list {
                streams.push(parse_stream(element)?);
            }
        }

        Ok(Self { format, streams })
    }
}

fn parse_format(element: &serde_json::Value) -> FfprobeFormatInfo {
    let tags = element.get("tags");
    FfprobeFormatInfo {
        format_name: read_string(element, "format_name").unwrap_or_default(),
        format_long_name: read_string(element, "format_long_name").unwrap_or_default(),
        duration: read_string(element, "duration"),
        start_time: read_string(element, "start_time"),
        size: read_i64(element, "size"),
        bit_rate: read_i64(element, "bit_rate"),
        major_brand: tags.and_then(|t| read_string(t, "major_brand")),
        compatible_brands: tags.and_then(|t| read_string(t, "compatible_brands")),
        encoder: tags.and_then(|t| read_string(t, "encoder")),
    }
}

fn parse_stream(element: &serde_json::Value) -> MediaResult<FfprobeStreamInfo> {
    let time_base_text = read_string(element, "time_base").unwrap_or_else(|| "1/1000".to_string());
    let tags = element.get("tags");
    let disposition = element.get("disposition");

    Ok(FfprobeStreamInfo {
        index: read_i64(element, "index").unwrap_or(0) as i32,
        codec_type: read_string(element, "codec_type").unwrap_or_default(),
        codec_name: read_string(element, "codec_name").unwrap_or_default(),
        codec_long_name: read_string(element, "codec_long_name").unwrap_or_default(),
        profile: read_string(element, "profile").unwrap_or_default(),
        codec_tag_string: read_string(element, "codec_tag_string").unwrap_or_default(),
        codec_tag: read_string(element, "codec_tag").unwrap_or_default(),
        width: read_i64(element, "width").unwrap_or(0) as i32,
        height: read_i64(element, "height").unwrap_or(0) as i32,
        coded_width: read_i64(element, "coded_width").unwrap_or(0) as i32,
        coded_height: read_i64(element, "coded_height").unwrap_or(0) as i32,
        has_b_frames: read_i64(element, "has_b_frames").unwrap_or(0) as i32,
        pixel_format: read_string(element, "pix_fmt").unwrap_or_default(),
        level: read_i64(element, "level").map(|v| v as i32),
        color_range: read_string(element, "color_range").unwrap_or_default(),
        color_space: read_string(element, "color_space").unwrap_or_default(),
        color_transfer: read_string(element, "color_transfer").unwrap_or_default(),
        color_primaries: read_string(element, "color_primaries").unwrap_or_default(),
        sample_aspect_ratio: read_string(element, "sample_aspect_ratio").unwrap_or_default(),
        display_aspect_ratio: read_string(element, "display_aspect_ratio").unwrap_or_default(),
        r_frame_rate: read_string(element, "r_frame_rate").unwrap_or_default(),
        average_frame_rate: read_string(element, "avg_frame_rate").unwrap_or_default(),
        time_base: parse_time_base(&time_base_text)?,
        time_base_text,
        start_pts: read_i64(element, "start_pts"),
        duration_ticks: read_i64(element, "duration_ts"),
        bit_rate: read_i64(element, "bit_rate"),
        frame_count: read_i64(element, "nb_frames"),
        extradata_size: read_i64(element, "extradata_size").unwrap_or(0) as i32,
        sample_rate: read_i64(element, "sample_rate").unwrap_or(0) as i32,
        channels: read_i64(element, "channels").unwrap_or(0) as i32,
        channel_layout: read_string(element, "channel_layout").unwrap_or_default(),
        initial_padding: read_i64(element, "initial_padding").map(|v| v as i32),
        language: tags.and_then(|t| read_string(t, "language")),
        handler_name: tags.and_then(|t| read_string(t, "handler_name")),
        track_name: tags.and_then(|t| read_string(t, "name")),
        is_default: disposition
            .and_then(|d| read_i64(d, "default"))
            .unwrap_or(0)
            != 0,
    })
}

/// 文字列または数値を文字列として読む（C# `ReadString`）。
pub fn read_string(element: &serde_json::Value, name: &str) -> Option<String> {
    match element.get(name) {
        Some(serde_json::Value::String(text)) => Some(text.clone()),
        Some(serde_json::Value::Number(number)) => Some(number.to_string()),
        _ => None,
    }
}

/// ffprobe は pos / size / nb_frames などを数値の文字列として出すため、両対応で読む
/// （C# `ReadInt64`）。
pub fn read_i64(element: &serde_json::Value, name: &str) -> Option<i64> {
    match element.get(name) {
        Some(serde_json::Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|v| v as i64)),
        Some(serde_json::Value::String(text)) => {
            if text.trim().is_empty() {
                None
            } else {
                text.trim().parse::<i64>().ok()
            }
        }
        _ => None,
    }
}
