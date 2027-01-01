//! 保存計画のファイル（C# `PlanFile` と同じ JSON。PascalCase キー、64bit 整数は文字列、
//! "O" 形式の時刻）。cli `export --plan/--plan-out` と画面の Backend（U2: 保存済みの録画を
//! 次回の起動でも片付けられるよう、計画を控えておく）が同じものを使う。

use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use cliptrim_core::{ExportPlan, SourceIdentity, TimeBase, Timestamp};
use cliptrim_media::datetime::format_round_trip_utc;

// C# `PlanFile` と同じ JSON（PascalCase キー、64bit 整数は文字列、"O" 形式の時刻）。

const PLAN_SCHEMA_VERSION: i32 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PlanDto {
    schema_version: i32,
    plan_id: String,
    source: SourceDto,
    index_version: i32,
    edit_revision: i32,
    movie_time_base: String,
    output_directory: String,
    created_at: String,
    clips: Vec<ClipDto>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SourceDto {
    canonical_path: String,
    volume_serial: String,
    file_id: String,
    size: String,
    last_write_time: String,
    captured_at: String,
    sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ClipDto {
    range_id: String,
    output_file_name: String,
    display_name: String,
    ordinal_in_list: i32,
    video_in_pts: String,
    video_out_pts_exclusive: String,
    video_frame_count: i32,
    video: VideoSelectionDto,
    audio: Vec<AudioSelectionDto>,
    sample_bytes: String,
    estimated_bytes: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct VideoSelectionDto {
    stream_index: i32,
    first_ordinal: i32,
    count: i32,
    first_pts: String,
    last_end_pts: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AudioSelectionDto {
    stream_index: i32,
    first_ordinal: i32,
    count: i32,
    priming_ordinal: i32,
    priming_pts: String,
    first_pts: String,
    last_end_pts: String,
    priming_is_presented: bool,
}

fn format_time_base(time_base: TimeBase) -> String {
    format!("{}/{}", time_base.numerator(), time_base.denominator())
}

fn parse_time_base(text: &str) -> Result<TimeBase, String> {
    let parts: Vec<&str> = text.split('/').collect();
    if parts.len() != 2 {
        return Err(format!("time_base の形式が不正です: {text}"));
    }
    let numerator = parts[0]
        .parse::<i64>()
        .map_err(|_| format!("time_base の形式が不正です: {text}"))?;
    let denominator = parts[1]
        .parse::<i64>()
        .map_err(|_| format!("time_base の形式が不正です: {text}"))?;
    TimeBase::new(numerator, denominator).map_err(|_| format!("time_base の形式が不正です: {text}"))
}

fn parse_i64_field(text: &str, field: &str) -> Result<i64, String> {
    text.parse::<i64>()
        .map_err(|_| format!("plan の {field} が 64bit 整数の文字列ではありません: {text}"))
}

fn parse_timestamp_field(text: &str, field: &str) -> Result<Timestamp, String> {
    // "O" 形式（末尾 Z / ±HH:MM）。DateTimeOffset.TryParse RoundtripKind 相当。
    let ticks = parse_round_trip_utc(text)
        .ok_or_else(|| format!("plan の {field} が日時として読めません: {text}"))?;
    Ok(Timestamp::from_utc_ticks(ticks))
}

/// `format_round_trip_utc` の逆。"O" 形式 `yyyy-MM-ddTHH:mm:ss.fffffffK` を
/// .NET epoch からの 100ns tick に直す。オフセットは UTC に換算する。
fn parse_round_trip_utc(text: &str) -> Option<i64> {
    let body = text.trim();
    if body.len() < 19 || !body.is_ascii() {
        return None;
    }
    let (main, offset_minutes) = if body.ends_with('Z') || body.ends_with('z') {
        (&body[..body.len() - 1], 0i64)
    } else if body.len() >= 6
        && (body.as_bytes()[body.len() - 6] == b'+' || body.as_bytes()[body.len() - 6] == b'-')
    {
        let sign = if body.as_bytes()[body.len() - 6] == b'+' {
            1
        } else {
            -1
        };
        let hours: i64 = body[body.len() - 5..body.len() - 3].parse().ok()?;
        let minutes: i64 = body[body.len() - 2..].parse().ok()?;
        (&body[..body.len() - 6], sign * (hours * 60 + minutes))
    } else {
        // オフセットなしはローカル時刻扱いになるが、plan は常に "O" で書くので拒否。
        return None;
    };
    if main.len() < 19 {
        return None;
    }

    let year: i64 = main[0..4].parse().ok()?;
    let month: i64 = main[5..7].parse().ok()?;
    let day: i64 = main[8..10].parse().ok()?;
    let hour: i64 = main[11..13].parse().ok()?;
    let minute: i64 = main[14..16].parse().ok()?;
    let second: i64 = main[17..19].parse().ok()?;
    let mut fraction_ticks = 0i64;
    if main.len() > 19 {
        if main.as_bytes()[19] != b'.' {
            return None;
        }
        let frac = &main[20..];
        if frac.is_empty() || frac.len() > 7 || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        fraction_ticks = frac.parse::<i64>().ok()? * 10i64.pow(7 - frac.len() as u32);
    }

    // days-from-civil（0001-01-01 が day 0 になるよう 1 日引く）。
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days_since_unix = era * 146_097 + doe - 719_468;
    const DAYS_UNIX_TO_DOTNET: i64 = 719_162; // 0001-01-01 → 1970-01-01
    let days = days_since_unix + DAYS_UNIX_TO_DOTNET;
    let utc_ticks = ((days * 24 + hour) * 60 + minute - offset_minutes) * 60 * 10_000_000
        + second * 10_000_000
        + fraction_ticks;
    Some(utc_ticks)
}

/// C# `PlanFile.Save`。
pub fn save(path: &str, plan: &ExportPlan) -> Result<(), String> {
    cliptrim_storage::atomic_json::write_bytes(Path::new(path), serialize_plan(plan)?.as_bytes())
        .map_err(|e| e.to_string())
}

/// CLI の計画出力は既存ファイルを置換しない。
pub fn save_new(path: &str, plan: &ExportPlan) -> Result<(), String> {
    cliptrim_storage::atomic_json::create_bytes(Path::new(path), serialize_plan(plan)?.as_bytes())
        .map_err(|e| e.to_string())
}

fn serialize_plan(plan: &ExportPlan) -> Result<String, String> {
    let dto = PlanDto {
        schema_version: PLAN_SCHEMA_VERSION,
        plan_id: plan.plan_id.clone(),
        source: SourceDto {
            canonical_path: plan.source.canonical_path.clone(),
            volume_serial: plan.source.volume_serial.clone(),
            file_id: plan.source.file_id.clone(),
            size: plan.source.size.to_string(),
            last_write_time: format_round_trip_utc(plan.source.last_write_utc_ticks),
            captured_at: format_round_trip_utc(plan.source.captured_at_utc_ticks),
            sha256: plan.source.sha256.clone(),
        },
        index_version: plan.index_version,
        edit_revision: plan.edit_revision,
        movie_time_base: format_time_base(plan.movie_time_base),
        output_directory: plan.output_directory.clone(),
        created_at: format_round_trip_utc(plan.created_at.utc_ticks()),
        clips: plan
            .clips
            .iter()
            .map(|clip| ClipDto {
                range_id: clip.range_id.to_string(),
                output_file_name: clip.output_file_name.clone(),
                display_name: clip.display_name.clone(),
                ordinal_in_list: clip.ordinal_in_list,
                video_in_pts: clip.video_in_pts.to_string(),
                video_out_pts_exclusive: clip.video_out_pts_exclusive.to_string(),
                video_frame_count: clip.video_frame_count,
                video: VideoSelectionDto {
                    stream_index: clip.video.stream_index,
                    first_ordinal: clip.video.first_ordinal,
                    count: clip.video.count,
                    first_pts: clip.video.first_pts.to_string(),
                    last_end_pts: clip.video.last_end_pts.to_string(),
                },
                audio: clip
                    .audio
                    .iter()
                    .map(|audio| AudioSelectionDto {
                        stream_index: audio.stream_index,
                        first_ordinal: audio.first_ordinal,
                        count: audio.count,
                        priming_ordinal: audio.priming_ordinal,
                        priming_pts: audio.priming_pts.to_string(),
                        first_pts: audio.first_pts.to_string(),
                        last_end_pts: audio.last_end_pts.to_string(),
                        priming_is_presented: audio.priming_is_presented,
                    })
                    .collect(),
                sample_bytes: clip.sample_bytes.to_string(),
                estimated_bytes: clip.estimated_bytes.to_string(),
            })
            .collect(),
    };
    serde_json::to_string_pretty(&dto).map_err(|e| e.to_string())
}

/// C# `PlanFile.Load`。
pub fn load(path: &str) -> Result<ExportPlan, String> {
    if !Path::new(path).is_file() {
        return Err(format!("plan ファイルが見つかりません: {path}"));
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    // C# の File.ReadAllText 相当: UTF-8 BOM 付きでも読む（書き込みは BOM なし）。
    let dto: PlanDto = serde_json::from_str(cliptrim_core::serde_util::strip_utf8_bom(&text))
        .map_err(|e| format!("plan ファイルを JSON として読めません: {path} / {e}"))?;
    if dto.schema_version != PLAN_SCHEMA_VERSION {
        return Err(format!(
            "plan の schemaVersion が未対応です: {}",
            dto.schema_version
        ));
    }
    if dto.clips.is_empty() {
        return Err("plan にクリップがありません。".to_string());
    }
    Uuid::parse_str(&dto.plan_id).map_err(|_| "plan の planId が不正です".to_string())?;

    let source = SourceIdentity::new(
        dto.source.canonical_path,
        dto.source.volume_serial,
        dto.source.file_id,
        parse_i64_field(&dto.source.size, "source.size")?,
        parse_timestamp_field(&dto.source.last_write_time, "source.lastWriteTime")?,
        parse_timestamp_field(&dto.source.captured_at, "source.capturedAt")?,
        dto.source.sha256,
    );

    let mut ids = std::collections::HashSet::new();
    let clips = dto
        .clips
        .iter()
        .map(|clip| {
            let range_id = Uuid::parse_str(&clip.range_id)
                .map_err(|e| format!("plan の rangeId が不正です: {e}"))?;
            if !ids.insert(range_id) {
                return Err(format!("plan の rangeId が重複しています: {range_id}"));
            }
            Ok(cliptrim_core::ExportClip {
                range_id,
                output_file_name: clip.output_file_name.clone(),
                display_name: clip.display_name.clone(),
                ordinal_in_list: clip.ordinal_in_list,
                video_in_pts: parse_i64_field(&clip.video_in_pts, "clips.videoInPts")?,
                video_out_pts_exclusive: parse_i64_field(
                    &clip.video_out_pts_exclusive,
                    "clips.videoOutPtsExclusive",
                )?,
                video_frame_count: clip.video_frame_count,
                video: cliptrim_core::VideoSelection {
                    stream_index: clip.video.stream_index,
                    first_ordinal: clip.video.first_ordinal,
                    count: clip.video.count,
                    first_pts: parse_i64_field(&clip.video.first_pts, "clips.video.firstPts")?,
                    last_end_pts: parse_i64_field(
                        &clip.video.last_end_pts,
                        "clips.video.lastEndPts",
                    )?,
                },
                audio: clip
                    .audio
                    .iter()
                    .map(|audio| {
                        Ok(cliptrim_core::AudioTrackSelection {
                            stream_index: audio.stream_index,
                            first_ordinal: audio.first_ordinal,
                            count: audio.count,
                            priming_ordinal: audio.priming_ordinal,
                            priming_pts: parse_i64_field(
                                &audio.priming_pts,
                                "clips.audio.primingPts",
                            )?,
                            first_pts: parse_i64_field(&audio.first_pts, "clips.audio.firstPts")?,
                            last_end_pts: parse_i64_field(
                                &audio.last_end_pts,
                                "clips.audio.lastEndPts",
                            )?,
                            priming_is_presented: audio.priming_is_presented,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?,
                sample_bytes: parse_i64_field(&clip.sample_bytes, "clips.sampleBytes")?,
                estimated_bytes: parse_i64_field(&clip.estimated_bytes, "clips.estimatedBytes")?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;

    validate_selections(&clips)?;

    Ok(ExportPlan {
        plan_id: dto.plan_id,
        source,
        index_version: dto.index_version,
        edit_revision: dto.edit_revision,
        movie_time_base: parse_time_base(&dto.movie_time_base)?,
        output_directory: dto.output_directory,
        clips,
        created_at: parse_timestamp_field(&dto.created_at, "createdAt")?,
    })
}

fn validate_selections(clips: &[cliptrim_core::ExportClip]) -> Result<(), String> {
    fn valid_span(start: i64, end: i64) -> bool {
        end.checked_sub(start).is_some_and(|duration| duration > 0)
    }
    fn valid_packets(first: i32, count: i32) -> bool {
        first >= 0 && count > 0 && first.checked_add(count).is_some()
    }
    let (mut samples, mut estimate) = (0_i64, 0_i64);
    for clip in clips {
        let video = &clip.video;
        if video.stream_index < 0
            || video.count != clip.video_frame_count
            || !valid_packets(video.first_ordinal, video.count)
            || !valid_span(video.first_pts, video.last_end_pts)
            || !valid_span(clip.video_in_pts, clip.video_out_pts_exclusive)
        {
            return Err("plan の映像区間またはパケット番号が不正です".into());
        }
        for audio in &clip.audio {
            if audio.stream_index < 0
                || !valid_packets(audio.first_ordinal, audio.count)
                || !valid_span(audio.first_pts, audio.last_end_pts)
                || (audio.priming_ordinal != -1 && audio.priming_ordinal != audio.first_ordinal - 1)
                || (audio.priming_ordinal >= 0
                    && !valid_span(audio.priming_pts, audio.last_end_pts))
            {
                return Err("plan の音声区間またはパケット番号が不正です".into());
            }
        }
        if clip.sample_bytes < 0 || clip.estimated_bytes < clip.sample_bytes {
            return Err("plan の容量が不正です".into());
        }
        samples = samples
            .checked_add(clip.sample_bytes)
            .ok_or("plan の合計サイズが大きすぎます")?;
        estimate = estimate
            .checked_add(clip.estimated_bytes)
            .ok_or("plan の合計見積もりが大きすぎます")?;
    }
    Ok(())
}
