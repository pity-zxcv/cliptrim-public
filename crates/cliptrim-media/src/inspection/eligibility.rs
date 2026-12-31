//! 入力適格性の判定（C# `ClipTrim.Media.Probe.EligibilityValidator`）。
//! technical-spec §5、design §4。
//!
//! MP4 / HEVC・AVC 8bit 4:2:0 / AAC-LC を対象とする。
//! それ以外（CRA・open GOP・VFR・10bit・HDR・MKV など）は「未検証」として
//! Blocking を返す。文言は C# と同じ日本語（差分試験でキー単位の一致を見る）。

use cliptrim_core::{EligibilityIssue, EligibilityResult, EligibilitySeverity, PacketIndex};

use crate::probe::document::{FfprobeDocument, parse_rational};
use crate::tools::full_path;

/// 適格性の理由コード（C# `EligibilityCodes`）。
pub mod codes {
    pub const CONTAINER_UNSUPPORTED: &str = "container.unsupported";
    pub const CONTAINER_EXTENSION_MISMATCH: &str = "container.extension_mismatch";
    pub const VIDEO_MISSING: &str = "video.missing";
    pub const VIDEO_MULTIPLE: &str = "video.multiple";
    pub const VIDEO_CODEC_UNSUPPORTED: &str = "video.codec.unsupported";
    pub const VIDEO_PROFILE_UNSUPPORTED: &str = "video.profile.unsupported";
    pub const VIDEO_PIXEL_FORMAT_UNSUPPORTED: &str = "video.pixel_format.unsupported";
    pub const VIDEO_CODEC_TAG_UNSUPPORTED: &str = "video.codec_tag.unsupported";
    pub const VIDEO_B_FRAMES_UNSUPPORTED: &str = "video.b_frames.unsupported";
    pub const VIDEO_HDR_UNSUPPORTED: &str = "video.hdr.unsupported";
    pub const VIDEO_VARIABLE_FRAME_RATE: &str = "video.variable_frame_rate.unsupported";
    pub const VIDEO_RANDOM_ACCESS_UNVERIFIED: &str = "video.random_access.unverified";
    pub const AUDIO_MISSING: &str = "audio.missing";
    pub const AUDIO_MULTIPLE: &str = "audio.multiple";
    pub const AUDIO_CODEC_UNSUPPORTED: &str = "audio.codec.unsupported";
    pub const AUDIO_PROFILE_UNSUPPORTED: &str = "audio.profile.unsupported";
    pub const INDEX_FIRST_FRAME_NOT_KEY: &str = "index.first_frame.not_key";
    pub const INDEX_NO_SAFE_BOUNDARY: &str = "index.safe_boundary.none";
    pub const INDEX_FRAME_DURATION_IRREGULAR: &str = "index.frame_duration.irregular";
    pub const INDEX_DTS_NOT_MONOTONIC: &str = "index.dts.not_monotonic";
    pub const TOOL_VERSION_MISMATCH: &str = "tool.version_mismatch";
}

/// 初版で受け入れるコンテナーの ffprobe format_name 要素。
const ACCEPTED_CONTAINER_TOKENS: &[&str] = &["mov", "mp4", "m4a", "3gp", "3g2", "mj2"];
const ACCEPTED_CODEC_TAGS: &[&str] = &["hev1", "hvc1"];
const ACCEPTED_PIXEL_FORMATS: &[&str] = &["yuv420p"];
const HDR_TRANSFER_FUNCTIONS: &[&str] = &["smpte2084", "arib-std-b67"];
const ACCEPTED_EXTENSIONS: &[&str] = &[".mp4", ".mov", ".m4v"];

/// ffprobe 相当の文書からコンテナー・ストリーム水準の適格性を判定する
/// （C# `EligibilityValidator.Validate`）。
pub fn validate(document: &FfprobeDocument) -> EligibilityResult {
    let mut issues = Vec::new();

    validate_container(document, &mut issues);
    let video = validate_video_streams(document, &mut issues);
    validate_audio_streams(document, &mut issues);

    if video.is_some() {
        // has_b_frames=0 だけで制限を満たすと判定しない（technical-spec §5）。
        issues.push(EligibilityIssue::new(
            codes::VIDEO_RANDOM_ACCESS_UNVERIFIED,
            EligibilitySeverity::Info,
            "ランダムアクセス構造（CRA・open GOP の有無）は NAL 解析で別途確認します。",
        ));
    }

    create(issues)
}

/// 索引から分かる事実で適格性を追加判定する（C# `ValidateIndex`）。
pub fn validate_index(index: &PacketIndex, first_video_frame_is_key: bool) -> EligibilityResult {
    let mut issues = Vec::new();
    let video = index.video();

    if !first_video_frame_is_key {
        issues.push(EligibilityIssue::new(
            codes::INDEX_FIRST_FRAME_NOT_KEY,
            EligibilitySeverity::Blocking,
            "先頭の映像パケットにキーフレームの印がありません。先頭からの独立復号を確認できないため保存できません。",
        ));
    }

    if index.safe_boundary_pts().is_empty() {
        issues.push(EligibilityIssue::new(
            codes::INDEX_NO_SAFE_BOUNDARY,
            EligibilitySeverity::Blocking,
            "安全境界が1つも見つかりません。区間を切り出す位置を決められません。",
        ));
    }

    if video.count() >= 2 {
        let packets = video.packets();
        let mut irregular = 0;
        let mut first_irregular = -1i64;
        for i in 1..packets.len() {
            let prev = &packets[i - 1];
            let delta = packets[i].pts.checked_sub(prev.pts);
            if prev.duration > 0
                && packets[i].duration > 0
                && delta == Some(prev.duration)
                && packets[i].dts.checked_sub(prev.dts) == delta
            {
                continue;
            }
            irregular += 1;
            if first_irregular < 0 {
                first_irregular = i as i64;
            }
        }

        if irregular > 0 {
            issues.push(EligibilityIssue::new(
                codes::INDEX_FRAME_DURATION_IRREGULAR,
                EligibilitySeverity::Blocking,
                format!(
                    "映像の時刻とフレーム長が一致しません（不一致 {irregular} 件、最初の例は通し番号 {first_irregular}）。"
                ),
            ));
        }
    }

    let mut regressions = 0;
    let packets = video.packets();
    for i in 1..packets.len() {
        if packets[i].dts < packets[i - 1].dts {
            regressions += 1;
        }
    }

    if regressions > 0 {
        issues.push(EligibilityIssue::new(
            codes::INDEX_DTS_NOT_MONOTONIC,
            EligibilitySeverity::Blocking,
            format!("映像パケットの DTS が単調増加ではありません（逆行 {regressions} 件）。未検証のため保存できません。"),
        ));
    }

    create(issues)
}

/// 複数の判定結果を1つにまとめる（C# `Combine`）。
pub fn combine(results: &[EligibilityResult]) -> EligibilityResult {
    let mut issues = Vec::new();
    let mut supported = true;
    for result in results {
        issues.extend(result.issues.iter().cloned());
        supported &= result.is_supported;
    }
    EligibilityResult::new(supported, issues)
}

fn validate_container(document: &FfprobeDocument, issues: &mut Vec<EligibilityIssue>) {
    let format_name = &document.format.format_name;
    let accepted = format_name
        .split(',')
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .any(|token| {
            ACCEPTED_CONTAINER_TOKENS
                .iter()
                .any(|accepted| token.eq_ignore_ascii_case(accepted))
        });
    if !accepted {
        issues.push(EligibilityIssue::new(
            codes::CONTAINER_UNSUPPORTED,
            EligibilitySeverity::Blocking,
            format!("コンテナー '{format_name}' は未検証です。初版は MP4（mov,mp4,m4a,3gp,3g2,mj2）だけを扱います。"),
        ));
    }
}

/// 拡張子とコンテナーの食い違いは警告にとどめる（C# `ValidateExtension`）。
pub fn validate_extension(path: &str, document: &FfprobeDocument) -> EligibilityResult {
    let extension = file_extension(path);
    if extension.is_empty() {
        return EligibilityResult::new(true, Vec::new());
    }
    if ACCEPTED_EXTENSIONS
        .iter()
        .any(|accepted| extension.eq_ignore_ascii_case(accepted))
    {
        return EligibilityResult::new(true, Vec::new());
    }

    EligibilityResult::new(
        true,
        vec![EligibilityIssue::new(
            codes::CONTAINER_EXTENSION_MISMATCH,
            EligibilitySeverity::Warning,
            format!(
                "拡張子 '{extension}' は初版の確認対象外です。コンテナー判定（{}）の結果に従います。",
                document.format.format_name
            ),
        )],
    )
}

/// `Path.GetExtension` 相当（最後の '.' 以降。無ければ空）。
fn file_extension(path: &str) -> &str {
    let name = std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.rfind('.') {
        Some(index) if index > 0 => &path[path.len() - (name.len() - index)..],
        _ => "",
    }
}

fn validate_video_streams<'a>(
    document: &'a FfprobeDocument,
    issues: &mut Vec<EligibilityIssue>,
) -> Option<&'a crate::probe::document::FfprobeStreamInfo> {
    let video_streams = document.video_streams();
    if video_streams.is_empty() {
        issues.push(EligibilityIssue::new(
            codes::VIDEO_MISSING,
            EligibilitySeverity::Blocking,
            "映像ストリームがありません。",
        ));
        return None;
    }

    let video = video_streams[0];
    if video_streams.len() > 1 {
        issues.push(EligibilityIssue::new(
            codes::VIDEO_MULTIPLE,
            EligibilitySeverity::Blocking,
            format!(
                "映像ストリームが {} 本あります。複数映像は未検証です。",
                video_streams.len()
            ),
        ));
    }

    let avc = video.codec_name.eq_ignore_ascii_case("h264");
    if !avc && !video.codec_name.eq_ignore_ascii_case("hevc") {
        issues.push(EligibilityIssue::new(
            codes::VIDEO_CODEC_UNSUPPORTED,
            EligibilitySeverity::Blocking,
            format!(
                "映像コーデック '{}' は未検証です。HEVC（H.265）か H.264 を使用してください。",
                video.codec_name
            ),
        ));
    }

    if !(video.profile.eq_ignore_ascii_case("Main")
        || avc
            && ["Baseline", "Constrained Baseline", "High"]
                .iter()
                .any(|p| video.profile.eq_ignore_ascii_case(p)))
    {
        issues.push(EligibilityIssue::new(
            codes::VIDEO_PROFILE_UNSUPPORTED,
            EligibilitySeverity::Blocking,
            format!("映像プロファイル '{}' は未検証です。", video.profile),
        ));
    }

    if !ACCEPTED_PIXEL_FORMATS
        .iter()
        .any(|accepted| video.pixel_format.eq_ignore_ascii_case(accepted))
    {
        issues.push(EligibilityIssue::new(
            codes::VIDEO_PIXEL_FORMAT_UNSUPPORTED,
            EligibilitySeverity::Blocking,
            format!(
                "画素形式 '{}' は未検証です。初版は 4:2:0 8bit（yuv420p）だけを扱います。",
                video.pixel_format
            ),
        ));
    }

    let tags = if avc {
        &["avc1"][..]
    } else {
        ACCEPTED_CODEC_TAGS
    };
    if !tags
        .iter()
        .any(|accepted| video.codec_tag_string.eq_ignore_ascii_case(accepted))
    {
        issues.push(EligibilityIssue::new(
            codes::VIDEO_CODEC_TAG_UNSUPPORTED,
            EligibilitySeverity::Blocking,
            format!(
                "codec tag '{}' はこのコーデックでは未検証です。",
                video.codec_tag_string
            ),
        ));
    }

    if video.has_b_frames != 0 {
        issues.push(EligibilityIssue::new(
            codes::VIDEO_B_FRAMES_UNSUPPORTED,
            EligibilitySeverity::Blocking,
            format!(
                "has_b_frames={} です。B フレームを含む映像は未検証です。",
                video.has_b_frames
            ),
        ));
    }

    if HDR_TRANSFER_FUNCTIONS
        .iter()
        .any(|hdr| video.color_transfer.eq_ignore_ascii_case(hdr))
    {
        issues.push(EligibilityIssue::new(
            codes::VIDEO_HDR_UNSUPPORTED,
            EligibilitySeverity::Blocking,
            format!(
                "伝達特性 '{}' は HDR です。HDR は未検証です。",
                video.color_transfer
            ),
        ));
    }

    if let (Some(r_frame_rate), Some(average_frame_rate)) = (
        parse_rational(&video.r_frame_rate),
        parse_rational(&video.average_frame_rate),
    ) {
        let difference = (r_frame_rate - average_frame_rate).abs();
        if difference > 0.001 * r_frame_rate.max(1.0) {
            issues.push(EligibilityIssue::new(
                codes::VIDEO_VARIABLE_FRAME_RATE,
                EligibilitySeverity::Blocking,
                format!(
                    "r_frame_rate={} と avg_frame_rate={} が一致しません。この解析方法ではフレーム間隔の変化を確認できません。",
                    video.r_frame_rate, video.average_frame_rate
                ),
            ));
        }
    }

    Some(video)
}

fn validate_audio_streams(document: &FfprobeDocument, issues: &mut Vec<EligibilityIssue>) {
    let audio_streams = document.audio_streams();
    if audio_streams.is_empty() {
        // 無音素材は試験対象（technical-spec §5）。保存自体は可能とする。
        issues.push(EligibilityIssue::new(
            codes::AUDIO_MISSING,
            EligibilitySeverity::Warning,
            "音声ストリームがありません。映像だけを保存します。",
        ));
        return;
    }

    if audio_streams.len() > 1 {
        issues.push(EligibilityIssue::new(
            codes::AUDIO_MULTIPLE,
            EligibilitySeverity::Warning,
            format!(
                "音声ストリームが {} 本あります。複数 AAC は専用試験が済むまで注意表示にします。",
                audio_streams.len()
            ),
        ));
    }

    for audio in audio_streams {
        if !audio.codec_name.eq_ignore_ascii_case("aac") {
            issues.push(EligibilityIssue::new(
                codes::AUDIO_CODEC_UNSUPPORTED,
                EligibilitySeverity::Blocking,
                format!("音声コーデック '{}'（ストリーム {}）は未検証です。初版は AAC-LC だけを扱います。", audio.codec_name, audio.index),
            ));
            continue;
        }

        if !audio.profile.eq_ignore_ascii_case("LC") {
            issues.push(EligibilityIssue::new(
                codes::AUDIO_PROFILE_UNSUPPORTED,
                EligibilitySeverity::Blocking,
                format!("AAC プロファイル '{}'（ストリーム {}）は未検証です。初版は LC だけを扱います。", audio.profile, audio.index),
            ));
        }
    }
}

fn create(issues: Vec<EligibilityIssue>) -> EligibilityResult {
    let supported = !issues
        .iter()
        .any(|issue| issue.severity == EligibilitySeverity::Blocking);
    EligibilityResult::new(supported, issues)
}

/// C# の `Path.GetFullPath` を CLI の `ResolveInputPath` と同じく適用する小道具。
pub fn resolve_input_path(path: &str) -> std::io::Result<std::path::PathBuf> {
    full_path(path)
}
