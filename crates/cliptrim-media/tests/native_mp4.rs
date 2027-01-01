//! `Mp4ContainerReaderTests` の移植 + ネイティブ経路（shiguredo_mp4）と
//! ffprobe 経路の一致確認（差分試験の内部版）。

mod common;

use cliptrim_media::index::ffprobe_indexer::FfprobePacketIndexer;
use cliptrim_media::native::mp4::{
    elst_shift, expand_samples, first_sample_entry, handler_type, read_header,
};
use cliptrim_media::native::{NativePacketIndexer, NativeProbe};
use cliptrim_media::probe::ffprobe::FfprobeProbe;
use cliptrim_media::tools::MediaToolLocator;
use shiguredo_mp4::boxes::SampleEntry;

#[test]
fn codec_configのhandler種別が伝わる() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(fixture) = common::media_fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };

    let header = read_header(fixture).expect("read_header");
    assert_eq!(2, header.moov.trak_boxes.len());

    let video = &header.moov.trak_boxes[0];
    let audio = &header.moov.trak_boxes[1];
    assert_eq!(b"vide", &handler_type(video));
    assert_eq!(b"soun", &handler_type(audio));

    // 実バイトを取り出せていること（取出せないと照合が空 vs 空で通ってしまう）。
    match first_sample_entry(video) {
        Some(SampleEntry::Hev1(entry)) => {
            assert!(!entry.hvcc_box.nalu_arrays.is_empty(), "hvcC を読み取れた");
        }
        other => panic!("hev1 ではありません: {other:?}"),
    }
    match first_sample_entry(audio) {
        Some(SampleEntry::Mp4a(entry)) => {
            let config = &entry.esds_box.es.dec_config_descr.dec_specific_info;
            assert!(
                config
                    .as_ref()
                    .map(|c| !c.payload.is_empty())
                    .unwrap_or(false),
                "esds から AudioSpecificConfig を読み取れた"
            );
        }
        other => panic!("mp4a ではありません: {other:?}"),
    }
}

#[test]
fn sample_tableの壊れたサンプル数はfail_closed() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(fixture) = common::media_fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };

    let corrupted = std::env::temp_dir().join(format!("cliptrim-stsz-{}.mp4", common::uuid_like()));
    std::fs::copy(fixture, &corrupted).expect("copy");
    let cleanup = scopeguard(&corrupted);

    assert!(
        patch_sample_count(&corrupted, 50_000_000),
        "stsz を探して書き換えられた"
    );

    // 巨大な配列を作らず失敗する（moov decode 失敗 or stsz ガード）。
    let result = read_header(&corrupted).and_then(|header| {
        let movie_timescale = u64::from(header.moov.mvhd_box.timescale.get());
        header.moov.trak_boxes.iter().try_for_each(|trak| {
            expand_samples(trak, header.file_size, movie_timescale).map(|_| ())
        })
    });
    assert!(result.is_err(), "壊れた stsz を受け入れてしまいました");
    drop(cleanup);
}

#[test]
fn 巨大なボックスサイズのヘッダーは確保せず拒否する() {
    let dir = common::TempDir::new("huge-box");
    let path = dir.combine("huge.mp4");
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0xFFFF_FFF0u32.to_be_bytes());
    bytes.extend_from_slice(b"ftyp");
    bytes.extend_from_slice(&[0u8; 16]);
    std::fs::write(&path, &bytes).expect("write");
    let error = read_header(&path)
        .err()
        .expect("ファイル末尾を超える ftyp は拒否する");
    assert!(
        error.to_string().contains("ファイル末尾"),
        "unexpected error: {error}"
    );
}

#[test]
fn stscの欠落と先頭チャンクの不一致を拒否する() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(fixture) = common::media_fixture() else {
        return;
    };
    let mut header = read_header(fixture).unwrap();
    let scale = u64::from(header.moov.mvhd_box.timescale.get());
    let track = &mut header.moov.trak_boxes[0];
    expand_samples(track, header.file_size, scale).unwrap();
    track.mdia_box.minf_box.stbl_box.stsc_box.entries[0].first_chunk =
        std::num::NonZeroU32::new(2).unwrap();
    assert!(expand_samples(track, header.file_size, scale).is_err());
    track.mdia_box.minf_box.stbl_box.stsc_box.entries.clear();
    assert!(expand_samples(track, header.file_size, scale).is_err());
}

#[test]
fn sttsの巨大なサンプル数で確保や無限ループをしない() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(fixture) = common::media_fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };
    let dir = common::TempDir::new("huge-stts");
    let path = dir.combine("huge-stts.mp4");
    std::fs::copy(fixture, &path).expect("copy");
    let mut data = std::fs::read(&path).expect("read");
    let marker = data
        .windows(4)
        .position(|window| window == b"stts")
        .expect("stts ボックス");
    // stts: type(4) + version/flags(4) + entry_count(4) + sample_count(4) + delta(4)。
    data[marker + 12..marker + 16].copy_from_slice(&u32::MAX.to_be_bytes());
    std::fs::write(&path, &data).expect("write");

    let header = read_header(&path).expect("read_header");
    let movie_timescale = u64::from(header.moov.mvhd_box.timescale.get());
    let error = header
        .moov
        .trak_boxes
        .iter()
        .find_map(|trak| expand_samples(trak, header.file_size, movie_timescale).err())
        .expect("stts の巨大なサンプル数は拒否する");
    assert!(
        error.to_string().contains("stts"),
        "unexpected error: {error}"
    );
}

#[test]
fn sample_tableの正常なファイルは読める() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(fixture) = common::media_fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };

    let header = read_header(fixture).expect("read_header");
    let movie_timescale = u64::from(header.moov.mvhd_box.timescale.get());
    let mut video_samples = 0usize;
    let mut audio_samples = 0usize;
    for trak in &header.moov.trak_boxes {
        let samples = expand_samples(trak, header.file_size, movie_timescale).expect("expand");
        match &handler_type(trak) {
            b"vide" => video_samples = samples.len(),
            b"soun" => audio_samples = samples.len(),
            _ => {}
        }
    }
    assert!(video_samples > 0);
    assert!(audio_samples > 0);
}

#[test]
fn 先頭キーが非irapのhevcは先頭キーとして扱わず保存を許可しない() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(fixture) = common::media_fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };
    let dir = common::TempDir::new("non-irap");
    let path = dir.combine("non-irap.mp4");
    std::fs::copy(fixture, &path).expect("copy");

    let header = read_header(&path).expect("read_header");
    let movie_timescale = u64::from(header.moov.mvhd_box.timescale.get());
    let trak = header
        .moov
        .trak_boxes
        .iter()
        .find(|trak| handler_type(trak) == *b"vide")
        .expect("video trak");
    let length_size = match first_sample_entry(trak) {
        Some(SampleEntry::Hev1(entry)) => {
            usize::from(entry.hvcc_box.length_size_minus_one.get()) + 1
        }
        Some(SampleEntry::Hvc1(entry)) => {
            usize::from(entry.hvcc_box.length_size_minus_one.get()) + 1
        }
        other => panic!("unexpected video sample entry: {other:?}"),
    };
    let samples = expand_samples(trak, header.file_size, movie_timescale).expect("expand");
    let first = samples[0];
    assert!(first.is_key, "fixture's first sample is a keyframe");
    let mut data = std::fs::read(&path).expect("read");
    let start = first.offset as usize;
    let end = start + first.size as usize;
    let mut position = start;
    let mut changed = false;
    while position + length_size <= end {
        let mut length_bytes = [0u8; 4];
        length_bytes[4 - length_size..].copy_from_slice(&data[position..position + length_size]);
        let nal_length = u32::from_be_bytes(length_bytes) as usize;
        let header_position = position + length_size;
        if nal_length == 0 || header_position + nal_length > end {
            break;
        }
        let nal_type = (data[header_position] >> 1) & 0x3f;
        if nal_type < 32 {
            assert!(
                (16..=23).contains(&nal_type),
                "fixture's first VCL NAL is an IRAP ({nal_type})"
            );
            // TRAIL_R（1）に変えて、stss はキーでも実体が IRAP でない状態にする。
            data[header_position] = (data[header_position] & 0x81) | (1 << 1);
            changed = true;
            break;
        }
        position = header_position + nal_length;
    }
    assert!(changed, "first VCL NAL not found");
    std::fs::write(&path, &data).expect("write");

    let path_text = path.to_string_lossy().into_owned();
    let native = NativePacketIndexer::new()
        .build_detailed(&path_text, None)
        .expect("native index");
    assert!(!native.first_video_packet_is_key);
    assert!(
        !native.eligibility().is_supported,
        "{:?}",
        native.eligibility()
    );

    let mut ffprobe = FfprobePacketIndexer::create_default();
    ffprobe.enable_disk_cache = false;
    ffprobe.enable_in_memory_reuse = false;
    let ffprobe = ffprobe
        .build_detailed(&path_text, None)
        .expect("ffprobe index");
    assert!(!ffprobe.first_video_packet_is_key);
    assert!(
        !ffprobe.eligibility().is_supported,
        "{:?}",
        ffprobe.eligibility()
    );
}

/// stsz ボックスの sampleCount を書き換える。
/// stsz は [size][type][version+flags][sampleSize][sampleCount]。
fn patch_sample_count(path: &std::path::Path, sample_count: u32) -> bool {
    let mut data = std::fs::read(path).expect("read");
    let marker = b"stsz";
    for index in 0..data.len().saturating_sub(16) {
        if &data[index..index + 4] != marker {
            continue;
        }
        // sampleCount の位置 = "stsz" の位置 + 4（version/flags）+ 4（sampleSize）
        data[index + 8..index + 12].copy_from_slice(&sample_count.to_be_bytes());
        std::fs::write(path, &data).expect("write");
        return true;
    }
    false
}

/// Drop でファイルを消す簡易ガード。
fn scopeguard(path: &std::path::Path) -> impl Drop {
    struct Guard(std::path::PathBuf);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let owned = path.to_path_buf();
    Guard(owned)
}

// ============================== ネイティブ ⇔ ffprobe 一致 ==============================

#[test]
fn native_probeはffprobeと同じ構造の結果を返す() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(fixture) = common::media_fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };
    let path = fixture.to_string_lossy().into_owned();

    let native = NativeProbe::new()
        .probe_document(&path)
        .expect("native probe");
    let ffprobe = FfprobeProbe::new(Some(MediaToolLocator::create_default()))
        .probe_document(&path)
        .expect("ffprobe probe");

    // 適格性は同じ判定になる（tool 名は経路で違ってよい）。
    assert_eq!(
        ffprobe.result.eligibility.is_supported,
        native.result.eligibility.is_supported
    );
    let ffprobe_codes: Vec<_> = ffprobe
        .result
        .eligibility
        .issues
        .iter()
        .map(|i| (i.severity, i.code.as_str()))
        .collect();
    let native_codes: Vec<_> = native
        .result
        .eligibility
        .issues
        .iter()
        .map(|i| (i.severity, i.code.as_str()))
        .collect();
    assert_eq!(ffprobe_codes, native_codes);

    // ストリームの骨格（種別・コーデック・time_base・サイズ）は一致する。
    assert_eq!(
        ffprobe.document.streams.len(),
        native.document.streams.len()
    );
    for (left, right) in ffprobe
        .document
        .streams
        .iter()
        .zip(native.document.streams.iter())
    {
        assert_eq!(left.codec_type, right.codec_type);
        assert_eq!(left.codec_name, right.codec_name);
        assert_eq!(left.codec_tag_string, right.codec_tag_string);
        assert_eq!(left.time_base, right.time_base);
        assert_eq!(left.width, right.width, "width");
        assert_eq!(left.height, right.height, "height");
        assert_eq!(left.profile, right.profile, "profile");
        assert_eq!(left.pixel_format, right.pixel_format, "pix_fmt");
        assert_eq!(left.sample_rate, right.sample_rate, "sample_rate");
        assert_eq!(left.channels, right.channels, "channels");
        assert_eq!(left.frame_count, right.frame_count, "frame_count");
    }
}

#[test]
fn avcの可変間隔と先頭の音声遅延を保持する() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Ok(ffmpeg) = MediaToolLocator::create_default().resolve(
        cliptrim_media::tools::MediaToolKind::Ffmpeg,
        cliptrim_media::CancelToken::none(),
    ) else {
        return;
    };
    let dir = common::TempDir::new("avc");
    let path = dir.combine("variable.mp4");
    let run = std::process::Command::new(ffmpeg.executable_path)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=30:duration=3",
            "-itsoffset",
            "0.030",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=48000:cl=stereo:d=3",
            "-vf",
            r"select=not(eq(n\,10))",
            "-fps_mode",
            "vfr",
            "-c:v",
            "libx264",
            "-bf",
            "0",
            "-g",
            "30",
            "-c:a",
            "aac",
        ])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let actual = NativePacketIndexer::new()
        .build_detailed(&path.to_string_lossy(), None)
        .unwrap();
    assert!(
        actual.eligibility().is_supported,
        "{:?}",
        actual.eligibility().issues
    );
    let video = actual.index.tracks()[0].packets();
    assert_eq!(video.len(), 89);
    assert_eq!(video[9].duration, 2 * video[0].duration);
    assert!(actual.index.tracks()[1].packets()[0].pts > 0);
    assert_eq!(actual.index.safe_boundary_pts().len(), 3);
}

#[test]
fn native_indexerはffprobeと同じ索引を作る() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(fixture) = common::media_fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };
    let path = fixture.to_string_lossy().into_owned();

    let mut ffprobe_indexer = FfprobePacketIndexer::create_default();
    ffprobe_indexer.enable_disk_cache = false;
    ffprobe_indexer.enable_in_memory_reuse = false;
    let expected = ffprobe_indexer
        .build_detailed(&path, None)
        .expect("ffprobe index");

    let actual = NativePacketIndexer::new()
        .build_detailed(&path, None)
        .expect("native index");

    assert_eq!(
        expected.index.movie_time_base(),
        actual.index.movie_time_base()
    );
    assert_eq!(
        expected.index.safe_boundary_pts(),
        actual.index.safe_boundary_pts(),
        "safe boundaries"
    );
    assert_eq!(expected.index.tracks().len(), actual.index.tracks().len());
    for (left, right) in expected
        .index
        .tracks()
        .iter()
        .zip(actual.index.tracks().iter())
    {
        assert_eq!(left.descriptor().index, right.descriptor().index);
        assert_eq!(left.descriptor().codec_name, right.descriptor().codec_name);
        assert_eq!(left.descriptor().time_base, right.descriptor().time_base);
        assert_eq!(left.count(), right.count(), "packet count");
        for (lp, rp) in left.packets().iter().zip(right.packets().iter()) {
            assert_eq!(lp, rp);
        }
    }
    assert_eq!(
        expected.eligibility().is_supported,
        actual.eligibility().is_supported
    );
}

#[test]
fn native_probeは実素材でもffprobeと同じ適格性になる() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    if let Err(reason) = common::can_run_sample() {
        eprintln!("SKIP: {reason}");
        return;
    }
    let path = common::sample_path();

    let native = NativeProbe::new()
        .probe_document(&path)
        .expect("native probe");
    let ffprobe = FfprobeProbe::new(Some(MediaToolLocator::create_default()))
        .probe_document(&path)
        .expect("ffprobe probe");
    assert_eq!(
        ffprobe.result.eligibility.is_supported,
        native.result.eligibility.is_supported
    );

    let mut ffprobe_indexer = FfprobePacketIndexer::create_default();
    ffprobe_indexer.enable_in_memory_reuse = false;
    let expected = ffprobe_indexer
        .build_detailed(&path, None)
        .expect("ffprobe index");
    let actual = NativePacketIndexer::new()
        .build_detailed(&path, None)
        .expect("native index");
    assert_eq!(
        expected.index.safe_boundary_pts(),
        actual.index.safe_boundary_pts(),
        "safe boundaries on real material"
    );
    for (left, right) in expected
        .index
        .tracks()
        .iter()
        .zip(actual.index.tracks().iter())
    {
        assert_eq!(left.count(), right.count());
        for (lp, rp) in left.packets().iter().zip(right.packets().iter()) {
            assert_eq!(lp, rp);
        }
    }
}

/// elst: 受理できる形（1 件・rate=1.0・media_time>=0・全範囲カバー）は
/// シフト量として返る。fixture の音声は AAC priming スキップ（media_time=1024）で、
/// ffprobe の先頭パケット pts=-1024 と同じ扱いになる。それ以外の形は fail-closed。
#[test]
fn elstは受理できる形だけシフトとして返す() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(fixture) = common::media_fixture() else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };
    let header = read_header(fixture).expect("read_header");
    let movie_timescale = u64::from(header.moov.mvhd_box.timescale.get());
    let mut shifts = Vec::new();
    for trak in &header.moov.trak_boxes {
        let samples = expand_samples(trak, header.file_size, movie_timescale).expect("expand");
        let last_dts = samples.last().map(|s| s.dts).unwrap_or(0);
        let shift = elst_shift(trak, movie_timescale, last_dts).expect("elst");
        shifts.push((handler_type(trak), shift));
    }
    // 映像は no-op（0）、音声は priming 分の +1024（pts/dts を -1024 シフトする）。
    assert_eq!(shifts[0], (*b"vide", 0));
    assert_eq!(shifts[1], (*b"soun", 1024));

    // 先頭の空編集と通常編集の組み合わせで音声だけを遅延させる。
    let mut audio = header.moov.trak_boxes.into_iter().nth(1).unwrap();
    let edits = &mut audio
        .edts_box
        .as_mut()
        .unwrap()
        .elst_box
        .as_mut()
        .unwrap()
        .entries;
    edits[0].media_time = 0;
    let mut gap = edits[0].clone();
    gap.media_time = -1;
    gap.edit_duration = 6;
    edits.insert(0, gap);
    assert_eq!(elst_shift(&audio, 1000, 0).unwrap(), -288);
    assert!(elst_shift(&audio, 1000, 1_000_000_000).is_err());
    audio
        .edts_box
        .as_mut()
        .unwrap()
        .elst_box
        .as_mut()
        .unwrap()
        .entries[1]
        .media_time = 5;
    assert!(elst_shift(&audio, 1000, 0).is_err());
}
