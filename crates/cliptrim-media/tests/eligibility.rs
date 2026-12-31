//! `EligibilityValidatorTests` の移植。

mod common;

use cliptrim_core::{EligibilityIssue, EligibilityResult, EligibilitySeverity};
use cliptrim_media::probe::document::FfprobeDocument;
use cliptrim_media::probe::eligibility::{self, codes};

fn validate(json: &str) -> EligibilityResult {
    eligibility::validate(&FfprobeDocument::parse(json).expect("parse"))
}

#[test]
fn 実素材相当の構成は受け入れる() {
    let result = validate(&common::probe_json());
    assert!(result.is_supported);
    assert_eq!(0, result.blocking().count());
    assert!(
        result
            .issues
            .iter()
            .any(|i| i.code == codes::VIDEO_RANDOM_ACCESS_UNVERIFIED
                && i.severity == EligibilitySeverity::Info)
    );
}

#[test]
fn 未対応コンテナーはblocking() {
    let result = validate(
        &common::ProbeJsonSpec {
            format_name: "matroska,webm".to_string(),
            ..Default::default()
        }
        .build(),
    );
    assert!(!result.is_supported);
    assert!(
        result
            .blocking()
            .any(|i| i.code == codes::CONTAINER_UNSUPPORTED)
    );
}

#[test]
fn 未対応コンテナーの理由メッセージは日本語で具体的() {
    let result = validate(
        &common::ProbeJsonSpec {
            format_name: "matroska,webm".to_string(),
            ..Default::default()
        }
        .build(),
    );
    let issue = result
        .blocking()
        .find(|i| i.code == codes::CONTAINER_UNSUPPORTED)
        .expect("container.unsupported");
    assert!(issue.message.contains("matroska"), "{}", issue.message);
    assert!(issue.message.contains("MP4"), "{}", issue.message);
}

#[test]
fn 未対応の映像コーデックはblocking() {
    for codec in ["vp9", "av1"] {
        let result = validate(
            &common::ProbeJsonSpec {
                video_codec: codec.to_string(),
                ..Default::default()
            }
            .build(),
        );
        assert!(!result.is_supported, "codec={codec}");
        assert!(
            result
                .blocking()
                .any(|i| i.code == codes::VIDEO_CODEC_UNSUPPORTED)
        );
    }
}

#[test]
fn avcには対応するタグとプロファイルが必要() {
    for (tag, profile, expected) in [
        ("avc1", "Main", true),
        ("avc1", "High", true),
        ("avc1", "High 10", false),
        ("hev1", "Main", false),
    ] {
        let spec = common::ProbeJsonSpec {
            video_codec: "h264".into(),
            video_codec_tag: tag.into(),
            video_profile: profile.into(),
            ..Default::default()
        };
        assert_eq!(validate(&spec.build()).is_supported, expected);
    }
}

#[test]
fn hevc_main10はblocking() {
    let result = validate(
        &common::ProbeJsonSpec {
            video_profile: "Main 10".to_string(),
            pixel_format: "yuv420p10le".to_string(),
            ..Default::default()
        }
        .build(),
    );
    assert!(!result.is_supported);
    assert!(
        result
            .blocking()
            .any(|i| i.code == codes::VIDEO_PROFILE_UNSUPPORTED)
    );
    assert!(
        result
            .blocking()
            .any(|i| i.code == codes::VIDEO_PIXEL_FORMAT_UNSUPPORTED)
    );
}

#[test]
fn bフレームがある素材はblocking() {
    let result = validate(
        &common::ProbeJsonSpec {
            has_b_frames: 2,
            ..Default::default()
        }
        .build(),
    );
    assert!(!result.is_supported);
    assert!(
        result
            .blocking()
            .any(|i| i.code == codes::VIDEO_B_FRAMES_UNSUPPORTED)
    );
}

#[test]
fn hdrの伝達特性はblocking() {
    let result = validate(
        &common::ProbeJsonSpec {
            color_transfer: "smpte2084".to_string(),
            ..Default::default()
        }
        .build(),
    );
    assert!(!result.is_supported);
    assert!(
        result
            .blocking()
            .any(|i| i.code == codes::VIDEO_HDR_UNSUPPORTED)
    );
}

#[test]
fn 可変フレームレートはblocking() {
    let result = validate(
        &common::ProbeJsonSpec {
            r_frame_rate: "240/1".to_string(),
            average_frame_rate: "60/1".to_string(),
            ..Default::default()
        }
        .build(),
    );
    assert!(!result.is_supported);
    assert!(
        result
            .blocking()
            .any(|i| i.code == codes::VIDEO_VARIABLE_FRAME_RATE)
    );
}

#[test]
fn 未対応のcodec_tagはblocking() {
    let result = validate(
        &common::ProbeJsonSpec {
            video_codec_tag: "vp9".to_string(),
            ..Default::default()
        }
        .build(),
    );
    assert!(
        result
            .blocking()
            .any(|i| i.code == codes::VIDEO_CODEC_TAG_UNSUPPORTED)
    );
}

#[test]
fn hvc1は受け入れる() {
    let result = validate(
        &common::ProbeJsonSpec {
            video_codec_tag: "hvc1".to_string(),
            ..Default::default()
        }
        .build(),
    );
    assert!(result.is_supported);
}

#[test]
fn 複数映像はblocking() {
    let result = validate(
        &common::ProbeJsonSpec {
            video_stream_count: 2,
            ..Default::default()
        }
        .build(),
    );
    assert!(!result.is_supported);
    assert!(result.blocking().any(|i| i.code == codes::VIDEO_MULTIPLE));
}

#[test]
fn 映像なしはblocking() {
    let result = validate(
        &common::ProbeJsonSpec {
            video_stream_count: 0,
            ..Default::default()
        }
        .build(),
    );
    assert!(!result.is_supported);
    assert!(result.blocking().any(|i| i.code == codes::VIDEO_MISSING));
}

#[test]
fn 音声なしは警告だけ() {
    let result = validate(
        &common::ProbeJsonSpec {
            audio_stream_count: 0,
            ..Default::default()
        }
        .build(),
    );
    assert!(result.is_supported);
    assert!(result.warnings().any(|i| i.code == codes::AUDIO_MISSING));
}

#[test]
fn 複数aacは警告として残す() {
    let result = validate(
        &common::ProbeJsonSpec {
            audio_stream_count: 2,
            ..Default::default()
        }
        .build(),
    );
    assert!(result.is_supported);
    assert!(result.warnings().any(|i| i.code == codes::AUDIO_MULTIPLE));
}

#[test]
fn aac以外の音声はblocking() {
    let result = validate(
        &common::ProbeJsonSpec {
            audio_codec: "opus".to_string(),
            audio_profile: "-".to_string(),
            ..Default::default()
        }
        .build(),
    );
    assert!(!result.is_supported);
    assert!(
        result
            .blocking()
            .any(|i| i.code == codes::AUDIO_CODEC_UNSUPPORTED)
    );
}

#[test]
fn aac_heはblocking() {
    let result = validate(
        &common::ProbeJsonSpec {
            audio_profile: "HE-AAC".to_string(),
            ..Default::default()
        }
        .build(),
    );
    assert!(!result.is_supported);
    assert!(
        result
            .blocking()
            .any(|i| i.code == codes::AUDIO_PROFILE_UNSUPPORTED)
    );
}

#[test]
fn 拡張子は警告にだけ使う() {
    let document = FfprobeDocument::parse(&common::probe_json()).expect("parse");
    for (extension, expect_warning) in [(".mp4", false), (".MP4", false), (".mkv", true)] {
        let result = eligibility::validate_extension(&format!("sample{extension}"), &document);
        assert!(result.is_supported);
        let has_warning = result
            .warnings()
            .any(|i| i.code == codes::CONTAINER_EXTENSION_MISMATCH);
        assert_eq!(expect_warning, has_warning, "extension={extension}");
    }
}

#[test]
fn combine_すべて成立するときだけ受け入れ() {
    let ok = EligibilityResult::new(true, Vec::new());
    let blocked = EligibilityResult::new(
        false,
        vec![EligibilityIssue::new(
            "x",
            EligibilitySeverity::Blocking,
            "x",
        )],
    );
    assert!(eligibility::combine(&[ok.clone(), ok.clone()]).is_supported);
    assert!(!eligibility::combine(&[ok.clone(), blocked.clone()]).is_supported);
    assert_eq!(1, eligibility::combine(&[ok, blocked]).issues.len());
}
