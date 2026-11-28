//! `IndexContractTests` の移植。索引の取得経路（CSV / JSON / 時間範囲の並行取得）
//! が同じ索引を作ることを固定する。
//!
//! C# 側のキャンセル試験（`Index_キャンセルすると例外になり次の構築は成功する`）は
//! Rust 版がキャンセルトークンを持たないため対象外（R3 では移植しない）。

mod common;

use std::sync::{Arc, Mutex};

use cliptrim_core::{IndexProgress, PacketFlags, PacketIndex};
use cliptrim_media::index::csv_reader::PacketCsvStreamReader;
use cliptrim_media::index::ffprobe_indexer::FfprobePacketIndexer;
use cliptrim_media::index::packet::PacketIndexFormat;
use cliptrim_media::probe::ffprobe::FfprobeProbe;
use cliptrim_media::tools::MediaToolLocator;

fn new_indexer(
    format: PacketIndexFormat,
    partitions: i32,
    cache_directory: Option<String>,
) -> FfprobePacketIndexer {
    let mut probe = FfprobeProbe::new(Some(MediaToolLocator::create_default()));
    probe.disk_cache_directory = cache_directory.clone();
    probe.enable_disk_cache = cache_directory.is_some();
    let mut indexer = FfprobePacketIndexer::new(Some(probe), None);
    indexer.output_format = format;
    indexer.parallel_partitions = partitions;
    // 試験では小さい素材でも並行経路を通す。
    indexer.parallel_minimum_bytes = 0;
    indexer.parallel_minimum_seconds = 0.0;
    indexer.enable_in_memory_reuse = false;
    indexer.enable_disk_cache = cache_directory.is_some();
    indexer.disk_cache_directory = cache_directory;
    indexer
}

fn set_cache_log(indexer: &FfprobePacketIndexer, log: Arc<Mutex<Vec<String>>>) {
    *indexer.cache_log.lock().expect("cache log") = Some(Box::new(move |message: &str| {
        log.lock().expect("log").push(message.to_string());
    }));
}

fn assert_indexes_equal(expected: &PacketIndex, actual: &PacketIndex) {
    assert_eq!(expected.movie_time_base(), actual.movie_time_base());
    assert_eq!(expected.safe_boundary_pts(), actual.safe_boundary_pts());
    assert_eq!(expected.tracks().len(), actual.tracks().len());
    for (left, right) in expected.tracks().iter().zip(actual.tracks().iter()) {
        assert_eq!(left.descriptor().index, right.descriptor().index);
        assert_eq!(left.descriptor().codec_name, right.descriptor().codec_name);
        assert_eq!(left.descriptor().time_base, right.descriptor().time_base);
        assert_eq!(left.count(), right.count());
        for (lp, rp) in left.packets().iter().zip(right.packets().iter()) {
            assert_eq!(lp, rp);
        }
    }
}

#[test]
fn index_csvとjsonと並行取得が同じ索引になる() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(path) = common::media_fixture().map(|p| p.to_string_lossy().into_owned()) else {
        eprintln!("SKIP: 合成素材を作れません（ffmpeg / libx265）");
        return;
    };

    let json = new_indexer(PacketIndexFormat::Json, 1, None)
        .build_detailed(&path, None)
        .expect("json build");
    let csv = new_indexer(PacketIndexFormat::Csv, 1, None)
        .build_detailed(&path, None)
        .expect("csv build");
    let parallel2 = new_indexer(PacketIndexFormat::Csv, 2, None)
        .build_detailed(&path, None)
        .expect("parallel2 build");
    let parallel4 = new_indexer(PacketIndexFormat::Csv, 4, None)
        .build_detailed(&path, None)
        .expect("parallel4 build");

    assert_indexes_equal(&json.index, &csv.index);
    assert_indexes_equal(&json.index, &parallel2.index);
    assert_indexes_equal(&json.index, &parallel4.index);

    assert_eq!(json.packets_read, csv.packets_read);
    assert_eq!(json.packet_payload_bytes, csv.packet_payload_bytes);
    assert_eq!(json.diagnostics.len(), csv.diagnostics.len());
    assert_eq!(
        json.eligibility().is_supported,
        csv.eligibility().is_supported
    );
    assert_eq!(json.index.video().count(), parallel4.index.video().count());
    assert!(
        json.index.safe_boundary_pts().len() > 1,
        "キーフレームが 2 個以上の素材で確認する必要があります。"
    );

    // AAC priming の先頭パケットは負の PTS を持つ（本 fixture では -1024）。分割取得でも欠けないこと。
    if let Some(audio) = json.index.audio_tracks().next()
        && audio.count() > 0
        && audio.packets()[0].pts < 0
    {
        let csv_audio = csv.index.audio_tracks().next().expect("csv audio");
        let p2_audio = parallel2.index.audio_tracks().next().expect("p2 audio");
        let p4_audio = parallel4.index.audio_tracks().next().expect("p4 audio");
        assert_eq!(audio.packets()[0], csv_audio.packets()[0]);
        assert_eq!(audio.packets()[0], p2_audio.packets()[0]);
        assert_eq!(audio.packets()[0], p4_audio.packets()[0]);
        assert_eq!(audio.count(), p4_audio.count());
    }
}

#[test]
fn index_進捗は単調に増え最後は総量へ近づく() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(path) = common::media_fixture().map(|p| p.to_string_lossy().into_owned()) else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };

    let reports = Arc::new(Mutex::new(Vec::<IndexProgress>::new()));
    let sink = reports.clone();
    let progress = move |value: IndexProgress| {
        sink.lock().expect("reports").push(value);
    };
    new_indexer(PacketIndexFormat::Csv, 2, None)
        .build_detailed(&path, Some(&progress))
        .expect("build");

    let reports = reports.lock().expect("reports");
    assert!(!reports.is_empty());
    let mut previous = -1i64;
    for report in reports.iter() {
        assert!(
            report.bytes_read >= previous,
            "進捗の BytesRead が減りました（{previous} → {}）。",
            report.bytes_read
        );
        assert!((0.0..=1.0).contains(&report.fraction()));
        previous = report.bytes_read;
    }

    let last = reports.last().expect("last");
    assert!(last.packets_read > 0);
    assert!(
        last.fraction() > 0.9,
        "最終的な進捗が {:.3} しかありません。",
        last.fraction()
    );
}

#[test]
fn index_ディスクキャッシュは同一内容で再利用し更新されたら作り直す() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(path) = common::media_fixture().map(|p| p.to_string_lossy().into_owned()) else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };

    let cache_directory = common::TempDir::new("index-cache");
    let cache_path = cache_directory
        .combine("index")
        .to_string_lossy()
        .into_owned();
    let log = Arc::new(Mutex::new(Vec::<String>::new()));

    let first = new_indexer(PacketIndexFormat::Csv, 2, Some(cache_path.clone()));
    set_cache_log(&first, log.clone());
    let cold = first.build_detailed(&path, None).expect("cold build");
    assert!(!cold.from_cache);
    assert!(!cold.from_disk_cache);
    assert!(log.lock().expect("log").iter().any(|m| m.contains("ミス")));

    let cache_files: Vec<_> = std::fs::read_dir(&cache_path)
        .expect("cache dir")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(cache_files.iter().any(|n| n.ends_with(".index.json")));
    assert!(cache_files.iter().any(|n| n.ends_with(".probe.json")));

    // 別インスタンス（再起動相当）でも同じ索引を返す。
    let second_log = Arc::new(Mutex::new(Vec::<String>::new()));
    let second = new_indexer(PacketIndexFormat::Csv, 2, Some(cache_path.clone()));
    set_cache_log(&second, second_log.clone());
    let warm = second.build_detailed(&path, None).expect("warm build");
    assert!(
        warm.from_disk_cache,
        "ディスクキャッシュが使われていません: {:?}",
        second_log.lock().expect("log").as_slice()
    );
    assert!(
        second_log
            .lock()
            .expect("log")
            .iter()
            .any(|m| m.contains("ヒット"))
    );
    assert_indexes_equal(&cold.index, &warm.index);
    assert_eq!(cold.packets_read, warm.packets_read);
    assert_eq!(
        cold.eligibility().is_supported,
        warm.eligibility().is_supported
    );

    // 壊れたキャッシュは例外にせず作り直す。
    for file in cache_files.iter().filter(|n| n.ends_with(".index.json")) {
        std::fs::write(
            cache_directory.combine("index").join(file),
            "{ this is not valid json",
        )
        .expect("corrupt cache");
    }

    let third = new_indexer(PacketIndexFormat::Csv, 2, Some(cache_path.clone()));
    let rebuilt = third.build_detailed(&path, None).expect("rebuild");
    assert!(!rebuilt.from_disk_cache);
    assert_indexes_equal(&cold.index, &rebuilt.index);

    // 同じ内容のコピーは別ファイル（別 ID）なので、キャッシュは共有されない。
    let copy_path =
        std::env::temp_dir().join(format!("cliptrim-index-copy-{}.mp4", common::uuid_like()));
    if common::create_fixture_copy(&copy_path).is_some() {
        let copy = new_indexer(PacketIndexFormat::Csv, 2, Some(cache_path.clone()))
            .build_detailed(&copy_path.to_string_lossy(), None)
            .expect("copy build");
        assert!(!copy.from_disk_cache);
        assert_indexes_equal(&cold.index, &copy.index);
        let _ = std::fs::remove_file(&copy_path);
    }

    // 更新時刻が変わったら（内容が同じでも）別の索引として作り直す。
    let original_ticks = cliptrim_media::win32::read(&path)
        .expect("identity")
        .last_write_utc_ticks;
    common::set_last_write_utc_ticks(std::path::Path::new(&path), original_ticks + 20_000_000);
    let fourth = new_indexer(PacketIndexFormat::Csv, 2, Some(cache_path.clone()));
    let after_touch = fourth.build_detailed(&path, None).expect("after touch");
    assert!(
        !after_touch.from_disk_cache,
        "更新時刻が変わったのに古いキャッシュを使いました。"
    );
    common::set_last_write_utc_ticks(std::path::Path::new(&path), original_ticks);
}

#[test]
fn indexer_既定はcsvでjson経路と並行分割を切り替えられる() {
    let mut indexer = FfprobePacketIndexer::create_default();
    assert!(matches!(indexer.output_format, PacketIndexFormat::Csv));
    assert!(
        indexer.enable_disk_cache,
        "ディスクキャッシュは既定で有効です。"
    );
    assert!(
        indexer.parallel_partitions > 1,
        "並行取得は既定で有効です。"
    );

    indexer.output_format = PacketIndexFormat::Json;
    assert!(matches!(indexer.output_format, PacketIndexFormat::Json));
    indexer.parallel_partitions = 1;
    assert_eq!(1, indexer.parallel_partitions);
}

fn feed(reader: &mut PacketCsvStreamReader, payload: &[u8]) {
    let memory = reader.get_write_memory(payload.len());
    memory[..payload.len()].copy_from_slice(payload);
    reader.advance(payload.len());
}

#[test]
fn csv_reader_列数が想定と違えば例外にする() {
    let mut reader = PacketCsvStreamReader::new();
    feed(&mut reader, b"0,0,0,64,100,44,K__\n0,64\n");

    let mut drafts = Vec::new();
    let error = reader
        .parse(true, &mut |d| drafts.push(d))
        .expect_err("列数不足はエラー");
    assert_eq!(1, drafts.len());
    let _ = error;
}

#[test]
fn csv_reader_正しい行をパケットへ変換する() {
    let mut reader = PacketCsvStreamReader::new();
    feed(
        &mut reader,
        b"1,1024,1024,1024,444,471592,KD_\n0,,5,64,10,40,\r\n",
    );

    let mut drafts = Vec::new();
    reader.parse(true, &mut |d| drafts.push(d)).expect("parse");

    assert_eq!(2, drafts.len());
    assert_eq!(1, drafts[0].stream_index);
    assert!(drafts[0].has_stream_index);
    assert_eq!(Some(1024), drafts[0].pts);
    assert_eq!(Some(1024), drafts[0].dts);
    assert_eq!(Some(1024), drafts[0].duration);
    assert_eq!(Some(444), drafts[0].size);
    assert_eq!(Some(471592), drafts[0].position);
    assert_eq!(PacketFlags::KEY | PacketFlags::DISCARD, drafts[0].flags);

    assert_eq!(0, drafts[1].stream_index);
    assert_eq!(None, drafts[1].pts);
    assert_eq!(Some(5), drafts[1].dts);
    assert_eq!(Some(64), drafts[1].duration);
    assert_eq!(Some(10), drafts[1].size);
    assert_eq!(Some(40), drafts[1].position);
    assert_eq!(PacketFlags::empty(), drafts[1].flags);
}

#[test]
fn csv_reader_side_dataの追加列を読み飛ばす() {
    // 実測した ffprobe の出力そのまま（AAC priming の side data が 5 列追加される）。
    let mut reader = PacketCsvStreamReader::new();
    feed(
        &mut reader,
        b"1,-1024,-1024,1024,288,44,KD_,Skip Samples,1024,0,0,0\n0,0,0,64,2976,332,K__\n",
    );

    let mut drafts = Vec::new();
    reader.parse(true, &mut |d| drafts.push(d)).expect("parse");

    assert_eq!(2, drafts.len());
    assert_eq!(1, drafts[0].stream_index);
    assert_eq!(Some(-1024), drafts[0].pts);
    assert_eq!(Some(-1024), drafts[0].dts);
    assert_eq!(Some(1024), drafts[0].duration);
    assert_eq!(Some(288), drafts[0].size);
    assert_eq!(Some(44), drafts[0].position);
    assert_eq!(PacketFlags::KEY | PacketFlags::DISCARD, drafts[0].flags);
    assert_eq!(0, drafts[1].stream_index);
    assert_eq!(Some(2976), drafts[1].size);
    assert_eq!(PacketFlags::KEY, drafts[1].flags);
}

#[test]
fn csv_reader_引用符の中のカンマと改行で列が壊れない() {
    // 8 列目以降は side data。引用符の中にカンマや改行があっても先頭 7 列はそのまま読める。
    let mut reader = PacketCsvStreamReader::new();
    feed(
        &mut reader,
        b"0,0,0,64,100,44,K__,\"a,b\n c\"\n0,64,64,64,200,144,___\n",
    );

    let mut drafts = Vec::new();
    reader.parse(true, &mut |d| drafts.push(d)).expect("parse");

    assert_eq!(2, drafts.len());
    assert_eq!(0, drafts[0].stream_index);
    assert_eq!(Some(100), drafts[0].size);
    assert_eq!(0, drafts[1].stream_index);
    assert_eq!(Some(200), drafts[1].size);
}

#[test]
fn probe_ディスクキャッシュから同じ解析結果と適格性になる() {
    if common::skip_ci("ffmpeg/ffprobe") {
        return;
    }
    let Some(path) = common::media_fixture().map(|p| p.to_string_lossy().into_owned()) else {
        eprintln!("SKIP: 合成素材を作れません");
        return;
    };

    let cache_directory = common::TempDir::new("probe-cache");
    let cache_path = cache_directory
        .combine("index")
        .to_string_lossy()
        .into_owned();

    let live_log = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut live = FfprobeProbe::new(Some(MediaToolLocator::create_default()));
    live.disk_cache_directory = Some(cache_path.clone());
    {
        let live_log = live_log.clone();
        *live.cache_log.lock().expect("log") = Some(Box::new(move |m: &str| {
            live_log.lock().expect("log").push(m.to_string());
        }));
    }
    let live_outcome = live.probe_document(&path).expect("live probe");
    assert!(
        live_log
            .lock()
            .expect("log")
            .iter()
            .any(|m| m.contains("ミス"))
    );

    let cached_log = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut cached = FfprobeProbe::new(Some(MediaToolLocator::create_default()));
    cached.disk_cache_directory = Some(cache_path);
    {
        let cached_log = cached_log.clone();
        *cached.cache_log.lock().expect("log") = Some(Box::new(move |m: &str| {
            cached_log.lock().expect("log").push(m.to_string());
        }));
    }
    let cached_outcome = cached.probe_document(&path).expect("cached probe");
    assert!(
        cached_log
            .lock()
            .expect("log")
            .iter()
            .any(|m| m.contains("ヒット"))
    );

    let live_streams = &live_outcome.result.streams;
    let cached_streams = &cached_outcome.result.streams;
    assert_eq!(live_streams.len(), cached_streams.len());
    for (left, right) in live_streams.iter().zip(cached_streams.iter()) {
        assert_eq!(left.index, right.index);
        assert_eq!(left.kind, right.kind);
        assert_eq!(left.codec_name, right.codec_name);
        assert_eq!(left.time_base, right.time_base);
        assert_eq!(left.codec_config_hash, right.codec_config_hash);
        assert_eq!(
            left.video.as_ref().map(|v| v.width),
            right.video.as_ref().map(|v| v.width)
        );
        assert_eq!(
            left.video.as_ref().map(|v| v.has_b_frames),
            right.video.as_ref().map(|v| v.has_b_frames)
        );
        assert_eq!(
            left.audio.as_ref().map(|a| a.sample_rate),
            right.audio.as_ref().map(|a| a.sample_rate)
        );
    }

    assert_eq!(
        live_outcome.result.movie_time_base,
        cached_outcome.result.movie_time_base
    );
    assert_eq!(
        live_outcome.result.eligibility.is_supported,
        cached_outcome.result.eligibility.is_supported
    );
    let live_codes: Vec<_> = live_outcome
        .result
        .eligibility
        .issues
        .iter()
        .map(|i| (i.severity, i.code.as_str()))
        .collect();
    let cached_codes: Vec<_> = cached_outcome
        .result
        .eligibility
        .issues
        .iter()
        .map(|i| (i.severity, i.code.as_str()))
        .collect();
    assert_eq!(live_codes, cached_codes);
    assert_eq!(
        live_outcome.result.tool_name,
        cached_outcome.result.tool_name
    );
    assert_eq!(
        live_outcome.result.tool_version,
        cached_outcome.result.tool_version
    );
    assert_eq!(
        live_outcome.document.streams.len(),
        cached_outcome.document.streams.len()
    );
}
