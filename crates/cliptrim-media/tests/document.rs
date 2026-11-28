//! `FfprobeDocumentTests` の移植。

mod common;

use cliptrim_core::{StreamKind, TimeBase};
use cliptrim_media::probe::ProbeOutcome;
use cliptrim_media::probe::document::{FfprobeDocument, parse_rational, parse_time_base};
use cliptrim_media::probe::ffprobe::{self, FfprobeProbe};
use cliptrim_media::tools::MediaToolLocator;

#[test]
fn parse_実素材と同じ形を読める() {
    let document = FfprobeDocument::parse(&common::probe_json()).expect("parse");

    assert_eq!("mov,mp4,m4a,3gp,3g2,mj2", document.format.format_name);
    assert_eq!(Some(2378388311), document.format.size);
    assert_eq!(2, document.streams.len());

    let video = document.primary_video().expect("video");
    assert_eq!(0, video.index);
    assert_eq!("hevc", video.codec_name);
    assert_eq!("hev1", video.codec_tag_string);
    assert_eq!("Main", video.profile);
    assert_eq!(2560, video.width);
    assert_eq!(1440, video.height);
    assert_eq!("yuv420p", video.pixel_format);
    assert_eq!(0, video.has_b_frames);
    assert_eq!(Some(156), video.level);
    assert_eq!(119, video.extradata_size);
    assert_eq!(TimeBase::new_unchecked(1, 15360), video.time_base);
    assert_eq!(Some(42976), video.frame_count);
    assert!(video.is_default);
    assert_eq!(Some("und".to_string()), video.language);
    assert_eq!(Some("VideoHandler".to_string()), video.handler_name);

    let audio = document.audio_streams()[0];
    assert_eq!(1, audio.index);
    assert_eq!("aac", audio.codec_name);
    assert_eq!("LC", audio.profile);
    assert_eq!(48000, audio.sample_rate);
    assert_eq!(2, audio.channels);
    assert_eq!("stereo", audio.channel_layout);
    assert_eq!(TimeBase::new_unchecked(1, 48000), audio.time_base);
}

#[test]
fn parse_time_base_不正な値は例外() {
    assert_eq!(
        TimeBase::new_unchecked(1, 15360),
        parse_time_base("1/15360").expect("1/15360")
    );
    assert!(parse_time_base("0/0").is_err());
    assert!(parse_time_base("abc").is_err());
    assert!(parse_time_base("").is_err());
}

#[test]
fn parse_rational_フレームレート表記を数値にする() {
    assert_eq!(Some(240.0), parse_rational("240/1"));
    let value = parse_rational("30000/1001").expect("30000/1001");
    assert!((value - 29.97).abs() < 0.005, "value={value}");
    assert_eq!(None, parse_rational("0/0"));
    assert_eq!(None, parse_rational(""));
}

#[test]
fn compute_movie_time_base_映像と音声の最小公倍数を採る() {
    let document = FfprobeDocument::parse(&common::probe_json()).expect("parse");
    let movie_time_base = ffprobe::compute_movie_time_base(&document.streams);
    assert_eq!(384000, movie_time_base.denominator());
    assert_eq!(1, movie_time_base.numerator());
}

#[test]
fn compute_codec_config_hash_同じ入力から同じ値を返す() {
    let document = FfprobeDocument::parse(&common::probe_json()).expect("parse");
    let first = ffprobe::compute_codec_config_hash(document.primary_video().expect("video"));
    let second = ffprobe::compute_codec_config_hash(document.primary_video().expect("video"));
    assert_eq!(first, second);
    assert_eq!(64, first.len());

    let other = FfprobeDocument::parse(
        &common::ProbeJsonSpec {
            extradata_size: 120,
            ..Default::default()
        }
        .build(),
    )
    .expect("parse other");
    assert_ne!(
        first,
        ffprobe::compute_codec_config_hash(other.primary_video().expect("video"))
    );
}

#[test]
fn map_stream_映像と音声をcoreの型へ移す() {
    let document = FfprobeDocument::parse(&common::probe_json()).expect("parse");
    let video = ffprobe::map_stream(document.primary_video().expect("video"));
    assert!(video.is_video());
    assert_eq!(StreamKind::Video, video.kind);
    let video_info = video.video.expect("video info");
    assert_eq!(2560, video_info.width);
    assert!(video.audio.is_none());

    let audio = ffprobe::map_stream(document.audio_streams()[0]);
    assert!(audio.is_audio());
    let audio_info = audio.audio.expect("audio info");
    assert_eq!(48000, audio_info.sample_rate);
}

#[test]
fn probe_実素材でdocumentが読める() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    if common::can_run_sample().is_err() && common::media_fixture().is_none() {
        return; // 素材が無い環境ではスキップ
    }
    let path = match common::media_fixture() {
        Some(path) => path.to_string_lossy().into_owned(),
        None => common::sample_path(),
    };
    let probe = FfprobeProbe::new(Some(MediaToolLocator::create_default()));
    let ProbeOutcome { result, .. } = probe.probe_document(&path).expect("probe");
    let video = result.video().expect("video");
    assert!(video.duration_ticks.unwrap_or(0) > 0);
}
