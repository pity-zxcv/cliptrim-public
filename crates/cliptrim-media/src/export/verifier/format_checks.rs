use super::*;
pub(super) fn build_codec_config_check(
    clip: &ExportClip,
    source_probe: &FfprobeDocument,
    output_probe: &FfprobeDocument,
    source_path: &str,
    output_path: &str,
) -> VerificationCheck {
    let mut mismatches = 0i64;
    let mut details: Vec<String> = Vec::new();
    let source_video = source_probe.primary_video();
    let output_video = output_probe.primary_video();
    let (Some(source_video), Some(output_video)) = (source_video, output_video) else {
        return check(
            VerificationCheckCode::CodecConfig,
            false,
            "映像ストリームが見つかりません",
            1,
        );
    };

    let compare_text = |mismatches: &mut i64,
                        details: &mut Vec<String>,
                        name: &str,
                        expected: &str,
                        actual: &str| {
        if expected != actual {
            *mismatches += 1;
            details.push(format!("{name}: 元={expected} 出力={actual}"));
        }
    };

    compare_text(
        &mut mismatches,
        &mut details,
        "video codec",
        &source_video.codec_name,
        &output_video.codec_name,
    );
    compare_text(
        &mut mismatches,
        &mut details,
        "video codec_tag",
        &source_video.codec_tag_string,
        &output_video.codec_tag_string,
    );
    compare_text(
        &mut mismatches,
        &mut details,
        "video profile",
        &source_video.profile,
        &output_video.profile,
    );
    compare_text(
        &mut mismatches,
        &mut details,
        "video level",
        &source_video
            .level
            .map(|l| l.to_string())
            .unwrap_or_default(),
        &output_video
            .level
            .map(|l| l.to_string())
            .unwrap_or_default(),
    );
    compare_text(
        &mut mismatches,
        &mut details,
        "video extradata_size",
        &source_video.extradata_size.to_string(),
        &output_video.extradata_size.to_string(),
    );

    let output_audio = output_probe.audio_streams();
    for (index, selection) in clip.audio.iter().enumerate() {
        if index >= output_audio.len() {
            break;
        }
        let Some(source_audio) = source_probe
            .streams
            .iter()
            .find(|stream| stream.index == selection.stream_index)
        else {
            mismatches += 1;
            details.push(format!(
                "音声 stream {} が元動画にありません",
                selection.stream_index
            ));
            continue;
        };

        compare_text(
            &mut mismatches,
            &mut details,
            &format!("audio{} codec", selection.stream_index),
            &source_audio.codec_name,
            &output_audio[index].codec_name,
        );
        compare_text(
            &mut mismatches,
            &mut details,
            &format!("audio{} codec_tag", selection.stream_index),
            &source_audio.codec_tag_string,
            &output_audio[index].codec_tag_string,
        );
        compare_text(
            &mut mismatches,
            &mut details,
            &format!("audio{} profile", selection.stream_index),
            &source_audio.profile,
            &output_audio[index].profile,
        );
        compare_text(
            &mut mismatches,
            &mut details,
            &format!("audio{} extradata_size", selection.stream_index),
            &source_audio.extradata_size.to_string(),
            &output_audio[index].extradata_size.to_string(),
        );
    }

    // ffprobe では extradata のバイト列を取得できないため、MP4 の stsd から直接読んで比較する
    // （technical-spec §6「codec config を維持」の最終確認）。
    let source_config = codec_config::try_read(source_path);
    let output_config = codec_config::try_read(output_path);
    match (source_config, output_config) {
        (None, _) | (_, None) => {
            mismatches += 1;
            details.push("MP4 の codec config ボックスを読めません".to_string());
        }
        (Some(source_config), Some(output_config)) => {
            let before = mismatches;
            compare_config(
                &mut mismatches,
                &mut details,
                "video",
                source_config.videos.first(),
                output_config.videos.first(),
            );
            for (index, selection) in clip.audio.iter().enumerate() {
                // 元動画の音声は「stream index から逆算した音声トラック番号」で突き合わせる。
                let source_ordinal = audio_ordinal_of(source_probe, selection.stream_index);
                compare_config(
                    &mut mismatches,
                    &mut details,
                    &format!("audio{}", selection.stream_index),
                    (source_ordinal >= 0 && (source_ordinal as usize) < source_config.audios.len())
                        .then(|| &source_config.audios[source_ordinal as usize]),
                    output_config.audios.get(index),
                );
            }
            if mismatches == before {
                let video_bytes = source_config
                    .videos
                    .first()
                    .map(|c| c.config_size)
                    .unwrap_or(0);
                let audio_bytes = source_config
                    .audios
                    .first()
                    .map(|c| c.config_size)
                    .unwrap_or(0);
                details.push(format!(
                    "codec config ボックス一致（映像 {video_bytes} bytes / AudioSpecificConfig {audio_bytes} bytes）"
                ));
            }
        }
    }

    if mismatches == 0 {
        check(
            VerificationCheckCode::CodecConfig,
            true,
            "codec・codec_tag・profile・extradata、および映像設定 / AAC AudioSpecificConfig の実バイト列を維持",
            0,
        )
    } else {
        check(
            VerificationCheckCode::CodecConfig,
            false,
            truncate(&details.join(" / ")),
            mismatches,
        )
    }
}

/// 元動画の音声トラック番号（0 始まり）。stream index から逆算する。
fn audio_ordinal_of(probe: &FfprobeDocument, stream_index: i32) -> i32 {
    for (ordinal, stream) in probe.audio_streams().iter().enumerate() {
        if stream.index == stream_index {
            return ordinal as i32;
        }
    }
    -1
}

fn compare_config(
    mismatches: &mut i64,
    details: &mut Vec<String>,
    name: &str,
    expected: Option<&Mp4CodecConfig>,
    actual: Option<&Mp4CodecConfig>,
) {
    let (Some(expected), Some(actual)) = (expected, actual) else {
        *mismatches += 1;
        details.push(format!(
            "{name} codec config がありません（元={} 出力={}）",
            expected.map(|c| c.format.as_str()).unwrap_or("なし"),
            actual.map(|c| c.format.as_str()).unwrap_or("なし")
        ));
        return;
    };

    // 実バイトを取り出せなかった場合は「一致」とは扱わない（空 vs 空で通してしまわない）。
    if !expected.parsed || !actual.parsed {
        *mismatches += 1;
        details.push(format!(
            "{name} codec config を読み取れません（元={} 出力={}）",
            describe_config(expected),
            describe_config(actual)
        ));
        return;
    }

    if expected.format != actual.format {
        *mismatches += 1;
        details.push(format!(
            "{name} 形式: 元={} 出力={}",
            expected.format, actual.format
        ));
    }

    if expected.config_bytes != actual.config_bytes {
        *mismatches += 1;
        details.push(format!(
            "{name} config バイト不一致 元={} bytes 出力={} bytes",
            expected.config_size, actual.config_size
        ));
    }
}

/// 比較対象の実バイトの説明（hvcC / AudioSpecificConfig）。
fn describe_config(config: &Mp4CodecConfig) -> String {
    format!(
        "{}/{}/{}bytes",
        config.format,
        if config.format == "mp4a" {
            "AudioSpecificConfig"
        } else if config.format == "avc1" {
            "avcC"
        } else {
            "hvcC"
        },
        config.config_size
    )
}

pub(super) fn build_geometry_and_color_check(
    clip: &ExportClip,
    source_probe: &FfprobeDocument,
    output_probe: &FfprobeDocument,
) -> VerificationCheck {
    let source_video = source_probe.primary_video();
    let output_video = output_probe.primary_video();
    let (Some(source_video), Some(output_video)) = (source_video, output_video) else {
        return check(
            VerificationCheckCode::GeometryAndColor,
            false,
            "映像ストリームが見つかりません",
            1,
        );
    };

    let mut mismatches = 0i64;
    let mut details: Vec<String> = Vec::new();
    let mut compare_text = |name: &str, expected: &str, actual: &str| {
        if expected != actual {
            mismatches += 1;
            details.push(format!("{name}: 元={expected} 出力={actual}"));
        }
    };
    compare_text(
        "width",
        &source_video.width.to_string(),
        &output_video.width.to_string(),
    );
    compare_text(
        "height",
        &source_video.height.to_string(),
        &output_video.height.to_string(),
    );
    compare_text(
        "coded_width",
        &source_video.coded_width.to_string(),
        &output_video.coded_width.to_string(),
    );
    compare_text(
        "coded_height",
        &source_video.coded_height.to_string(),
        &output_video.coded_height.to_string(),
    );
    compare_text(
        "pix_fmt",
        &source_video.pixel_format,
        &output_video.pixel_format,
    );
    compare_text(
        "color_range",
        &source_video.color_range,
        &output_video.color_range,
    );
    compare_text(
        "color_space",
        &source_video.color_space,
        &output_video.color_space,
    );
    compare_text(
        "color_transfer",
        &source_video.color_transfer,
        &output_video.color_transfer,
    );
    compare_text(
        "color_primaries",
        &source_video.color_primaries,
        &output_video.color_primaries,
    );
    compare_text(
        "sar",
        &source_video.sample_aspect_ratio,
        &output_video.sample_aspect_ratio,
    );
    compare_text(
        "dar",
        &source_video.display_aspect_ratio,
        &output_video.display_aspect_ratio,
    );
    if !source_video.average_frame_rate.is_empty() {
        // 可変間隔の映像では、選択した区間のフレーム数と長さで平均を求める。
        let base = source_video.time_base;
        let num = i64::from(clip.video_frame_count).checked_mul(base.denominator());
        let den = (clip.video_out_pts_exclusive - clip.video_in_pts).checked_mul(base.numerator());
        let expected = match (num, den) {
            (Some(n), Some(d)) if n > 0 && d > 0 => {
                let gcd = cliptrim_core::gcd(n, d);
                format!("{}/{}", n / gcd, d / gcd)
            }
            _ => {
                return check(
                    VerificationCheckCode::GeometryAndColor,
                    false,
                    "区間の平均フレームレートを算出できません",
                    1,
                );
            }
        };
        compare_text(
            "avg_frame_rate",
            &expected,
            &output_video.average_frame_rate,
        );
    }

    if mismatches == 0 {
        check(
            VerificationCheckCode::GeometryAndColor,
            true,
            format!(
                "{}x{} {} {}/{}/{} sar={} を維持",
                output_video.width,
                output_video.height,
                output_video.pixel_format,
                output_video.color_space,
                output_video.color_primaries,
                output_video.color_range,
                output_video.sample_aspect_ratio
            ),
            0,
        )
    } else {
        check(
            VerificationCheckCode::GeometryAndColor,
            false,
            truncate(&details.join(" / ")),
            mismatches,
        )
    }
}

pub(super) fn build_audio_format_check(
    clip: &ExportClip,
    source_probe: &FfprobeDocument,
    output_probe: &FfprobeDocument,
) -> VerificationCheck {
    if clip.audio.is_empty() {
        return check(
            VerificationCheckCode::AudioFormat,
            true,
            "音声トラックは保存対象に含まれていません",
            0,
        );
    }

    let output_audio = output_probe.audio_streams();
    let mut mismatches = 0i64;
    let mut details: Vec<String> = Vec::new();
    for (index, selection) in clip.audio.iter().enumerate() {
        let source_audio = source_probe
            .streams
            .iter()
            .find(|stream| stream.index == selection.stream_index);
        if source_audio.is_none() || index >= output_audio.len() {
            mismatches += 1;
            details.push(format!(
                "音声 stream {} の対応が取れません",
                selection.stream_index
            ));
            continue;
        }
        let source_audio = source_audio.unwrap();
        if source_audio.sample_rate != output_audio[index].sample_rate {
            mismatches += 1;
            details.push(format!(
                "sample_rate: 元={} 出力={}",
                source_audio.sample_rate, output_audio[index].sample_rate
            ));
        }
        if source_audio.channels != output_audio[index].channels {
            mismatches += 1;
            details.push(format!(
                "channels: 元={} 出力={}",
                source_audio.channels, output_audio[index].channels
            ));
        }
        if source_audio.channel_layout != output_audio[index].channel_layout {
            mismatches += 1;
            details.push(format!(
                "channel_layout: 元={} 出力={}",
                source_audio.channel_layout, output_audio[index].channel_layout
            ));
        }
    }

    if mismatches == 0 {
        check(
            VerificationCheckCode::AudioFormat,
            true,
            "音声の sample_rate・channels・channel_layout を維持",
            0,
        )
    } else {
        check(
            VerificationCheckCode::AudioFormat,
            false,
            truncate(&details.join(" / ")),
            mismatches,
        )
    }
}
