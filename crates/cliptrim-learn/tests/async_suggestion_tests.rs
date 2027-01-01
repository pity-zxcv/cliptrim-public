//! `LearningAsyncSuggestionTests` の 1:1 移植。
//! 提案の非同期化・時間切れの伝え方・抽出の共有（計画書 §3・§4.2・§6.5、不変条件 I5・I7）。

mod common;

use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;
use std::time::Duration;

use cliptrim_core::index::PacketIndex;
use cliptrim_core::packets::{PacketEntry, PacketFlags, PacketTrack};
use cliptrim_core::streams::{StreamDescriptor, StreamKind, VideoStreamInfo};
use cliptrim_core::{
    ExportClip, ExportClipResult, ExportPlan, ExportRunResult, SourceIdentity, TimeBase, Timestamp,
    VideoSelection,
};
use cliptrim_learn::recorder::LearningRecorder;
use cliptrim_learn::shared_task::TaskFailure;
use cliptrim_learn::signal_cache::{LearningSignalCache, MAXIMUM_ENTRIES};
use cliptrim_learn::suggestion::{LearningSuggestionService, SuggestionOutcome};
use cliptrim_learn::trainer::LearningTrainer;
use cliptrim_storage::feature_store::FeatureStore;
use cliptrim_storage::learning_store::LearningExampleStore;
use cliptrim_storage::model_store::ModelStore;
use cliptrim_storage::paths::ClipTrimPaths;
use uuid::Uuid;

use common::helpers::{example, hex_sha, signals};

const LIMIT: Duration = Duration::from_secs(10);

struct Fixture {
    root: PathBuf,
    paths: ClipTrimPaths,
    examples: Arc<LearningExampleStore>,
    features: Arc<FeatureStore>,
    models: Arc<ModelStore>,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .join("ClipTrim.AsyncSuggestion")
            .join(Uuid::new_v4().simple().to_string());
        let paths = ClipTrimPaths::from_root(&root);
        paths.ensure_directories().expect("ensure directories");
        let examples = Arc::new(LearningExampleStore::new(paths.clone()).expect("examples"));
        let features = Arc::new(FeatureStore::new(paths.clone()).expect("features"));
        let models = Arc::new(ModelStore::new(paths.clone()).expect("models"));
        Self {
            root,
            paths,
            examples,
            features,
            models,
        }
    }

    /// 学習例 12 本から実際にモデルを作って採用する。
    fn train_model(&self) {
        for i in 0..12 {
            let sha = hex_sha(i);
            self.examples.save(&example(&sha, i)).expect("save");
            self.features.save(&sha, &signals(i)).expect("save");
        }

        let trainer = LearningTrainer::new(
            self.examples.clone(),
            self.features.clone(),
            self.models.clone(),
            None,
        );
        assert!(trainer.train_once(&|| false));
        assert!(self.models.current_model_id().is_some());
    }

    fn service(&self, signals_cache: Arc<LearningSignalCache>) -> Arc<LearningSuggestionService> {
        LearningSuggestionService::new(
            self.examples.clone(),
            self.features.clone(),
            self.models.clone(),
            None,
            signals_cache,
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// 開放されるまで征む抽出器（C# の `TaskCompletionSource` 相当）。
struct Gate {
    pair: Arc<(Mutex<bool>, Condvar)>,
}

impl Gate {
    fn new() -> Self {
        Self {
            pair: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    fn open(&self) {
        let (lock, cvar) = &*self.pair;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }
}

fn gated_extractor(
    gate: &Gate,
    make_signals: impl Fn() -> cliptrim_core::learning::BaseSignals + Send + Sync + 'static,
) -> cliptrim_learn::signal_cache::SignalExtractor {
    let pair = gate.pair.clone();
    Arc::new(move |_| {
        let (lock, cvar) = &*pair;
        let mut open = lock.lock().unwrap();
        while !*open {
            open = cvar.wait(open).unwrap();
        }
        Ok(make_signals())
    })
}

fn index(name: &str, size: i64) -> PacketIndex {
    let time_base = TimeBase::new(1, 15360).expect("time base");
    let packets: Vec<PacketEntry> = (0..10i32)
        .map(|i| PacketEntry {
            ordinal: i,
            pts: i as i64 * 64,
            dts: i as i64 * 64,
            duration: 64,
            file_offset: i as i64 * 1000,
            size: 1000,
            flags: if i == 0 { PacketFlags::KEY.raw() } else { 0 },
        })
        .collect();

    let descriptor = StreamDescriptor {
        index: 0,
        kind: StreamKind::Video,
        codec_name: "hevc".to_string(),
        codec_tag: "hev1".to_string(),
        time_base,
        duration_ticks: Some(640),
        codec_config_hash: "sha256:video".to_string(),
        video: Some(VideoStreamInfo {
            width: 2560,
            height: 1440,
            coded_width: 2560,
            coded_height: 1440,
            pixel_format: "yuv420p".to_string(),
            profile: "Main".to_string(),
            level: Some(153),
            color_range: "tv".to_string(),
            color_space: "bt709".to_string(),
            color_transfer: "bt709".to_string(),
            color_primaries: "bt709".to_string(),
            sample_aspect_ratio: "1:1".to_string(),
            display_aspect_ratio: "16:9".to_string(),
            has_b_frames: false,
            average_frame_rate: "240/1".to_string(),
            extradata_size: 1234,
        }),
        audio: None,
        language: None,
        handler_name: Some("VideoHandler".to_string()),
        is_default: true,
    };
    let source = SourceIdentity::new(
        Path::new(r"D:\obs")
            .join(name)
            .to_string_lossy()
            .into_owned(),
        "1A2B3C4D",
        "0123456789ABCDEF",
        size,
        Timestamp::from_utc_ticks(639_000_000_000_000_000),
        Timestamp::from_utc_ticks(639_000_000_000_000_000),
        "",
    );
    PacketIndex::new(
        source,
        vec![PacketTrack::new(descriptor, packets)],
        vec![0],
        TimeBase::new(1, 384000).expect("time base"),
    )
    .expect("index")
}

fn clip(start: i64, end: i64, name: &str) -> ExportClip {
    ExportClip {
        range_id: Uuid::new_v4(),
        output_file_name: name.to_string(),
        display_name: String::new(),
        ordinal_in_list: 1,
        video_in_pts: start,
        video_out_pts_exclusive: end,
        video_frame_count: 10,
        video: VideoSelection {
            stream_index: 0,
            first_ordinal: 0,
            count: 10,
            first_pts: start,
            last_end_pts: end,
        },
        audio: Vec::new(),
        sample_bytes: 1024,
        estimated_bytes: 2048,
    }
}

fn plan(source: &SourceIdentity, clips: Vec<ExportClip>) -> ExportPlan {
    ExportPlan {
        plan_id: "plan-1".to_string(),
        source: source.clone(),
        index_version: 1,
        edit_revision: 1,
        movie_time_base: TimeBase::new(1, 15360).expect("time base"),
        output_directory: r"D:\obs\Clips".to_string(),
        clips,
        created_at: Timestamp::from_utc_ticks(639_000_100_000_000_000),
    }
}

fn run(plan: &ExportPlan) -> ExportRunResult {
    ExportRunResult {
        plan_id: plan.plan_id.clone(),
        clips: plan
            .clips
            .iter()
            .map(|clip| ExportClipResult {
                range_id: clip.range_id,
                output_path: Path::new(&plan.output_directory)
                    .join(&clip.output_file_name)
                    .to_string_lossy()
                    .into_owned(),
                succeeded: true,
                size: 2048,
                verification: None,
                error_code: None,
                error_message: None,
                audio_priming_mode: None,
                effective_clip: None,
            })
            .collect(),
        cancelled: false,
        completed_at: Timestamp::from_utc_ticks(639_000_100_100_000_000),
    }
}

#[test]
fn suggestは呼び出しスレッドを塞がず未完了のハンドルを返す() {
    let fixture = Fixture::new();
    fixture.train_model();
    let gate = Gate::new();
    let extract_thread = Arc::new(Mutex::new(Option::<ThreadId>::None));
    let extract_thread_probe = extract_thread.clone();
    let inner = gated_extractor(&gate, || signals(0));
    // 抽出が走ったスレッドを記録する。
    let extractor: cliptrim_learn::signal_cache::SignalExtractor = Arc::new(move |packet_index| {
        *extract_thread_probe.lock().unwrap() = Some(std::thread::current().id());
        inner(packet_index)
    });
    let cache = Arc::new(LearningSignalCache::new(extractor));
    let service = fixture.service(cache);
    let caller_thread = std::thread::current().id();

    // 同期で待つ実装なら gate が開くまで戻らない。
    let pending = service.suggest(&index("Replay.mp4", 1000), Arc::new(|| false));
    assert!(!pending.is_ready(), "抽出が終わるまで提案は完了しない");

    gate.open();
    match pending.wait_timeout(LIMIT) {
        cliptrim_learn::shared_task::WaitOutcome::Done(Ok(_)) => {}
        other => panic!("suggest did not finish: {other:?}"),
    }
    assert_ne!(
        caller_thread,
        extract_thread.lock().unwrap().expect("extract ran")
    );
}

#[test]
fn 時間切れはnullではなくキャンセルとして伝える() {
    let fixture = Fixture::new();
    fixture.train_model();
    let gate = Gate::new();
    let cache = Arc::new(LearningSignalCache::new(gated_extractor(&gate, || {
        signals(0)
    })));
    let service = fixture.service(cache.clone());
    let index = index("Replay.mp4", 1000);

    // 抽出が始まった後に期限切れを通知する。
    let expired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let signal = expired.clone();
    let pending = service.suggest(
        &index,
        Arc::new(move || signal.load(std::sync::atomic::Ordering::Acquire)),
    );
    assert!(
        cliptrim_test_support::attempts(LIMIT).any(|()| cache.try_get(index.source()).is_some())
    );
    expired.store(true, std::sync::atomic::Ordering::Release);
    match pending.wait_timeout(LIMIT) {
        cliptrim_learn::shared_task::WaitOutcome::Done(Ok(SuggestionOutcome::Cancelled)) => {}
        other => panic!("expected cancelled: {other:?}"),
    }

    // 待つのをやめただけ。抽出は続いていて、終われば次回に使い回される。
    let shared = cache.try_get(index.source());
    assert!(shared.is_some());
    let shared = shared.unwrap();
    assert!(!shared.is_ready());
    gate.open();
    shared.wait_timeout(LIMIT);
}

#[test]
fn 抽出が失敗しても例外にせずnullを返す() {
    let fixture = Fixture::new();
    fixture.train_model();
    let cache = Arc::new(LearningSignalCache::new(Arc::new(|_| {
        Err(TaskFailure::new("ffmpeg が失敗"))
    })));
    let service = fixture.service(cache);

    let result = match service
        .suggest(&index("Replay.mp4", 1000), Arc::new(|| false))
        .wait_timeout(LIMIT)
    {
        cliptrim_learn::shared_task::WaitOutcome::Done(Ok(outcome)) => outcome,
        other => panic!("suggest did not finish: {other:?}"),
    };

    match result {
        SuggestionOutcome::Done(set) => assert!(set.is_none()),
        SuggestionOutcome::Cancelled => panic!("cancelled unexpectedly"),
    }
    assert!(
        service
            .log_lines()
            .iter()
            .any(|line| line.contains("suggestion failed"))
    );
}

#[test]
fn ウォームアップの結果は保存時に再利用され抽出は1回だけ() {
    let fixture = Fixture::new();
    let index = index("Replay.mp4", 1000);
    let calls = Arc::new(AtomicI32::new(0));
    let calls_in = calls.clone();
    let cache = Arc::new(LearningSignalCache::new(Arc::new(move |_| {
        calls_in.fetch_add(1, Ordering::SeqCst);
        Ok(signals(0))
    })));
    let service = fixture.service(cache.clone());
    let index_for_factory = index.clone();
    let recorder = LearningRecorder::new(
        fixture.paths.clone(),
        Some(Arc::new(move |_| Some(index_for_factory.clone()))),
        cache.clone(),
    )
    .expect("recorder");
    let sha = hex_sha(30);

    // 収集中（モデル無し）でも、開いた直後に抽出だけは始める。保存されない録画のためにディスクへは書かない。
    service.warm_up(&index);
    cache
        .try_get(index.source())
        .expect("warm-up task")
        .wait_timeout(LIMIT);
    assert_eq!(0, fixture.features.get_total_bytes());
    assert!(!fixture.features.exists(&sha));

    // 保存すると完成済みの結果をそのまま書く（再抽出しない）。
    let mut source = index.source().clone();
    source.sha256 = sha.clone();
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan));
    recorder.ensure_features_persisted(&source);

    assert_eq!(1, calls.load(Ordering::SeqCst));
    assert!(recorder.features().exists(&sha));
}

#[test]
fn 保存の前に元動画を消されてもウォームアップ済みなら特徴が残る() {
    let fixture = Fixture::new();
    // 収集中は提案を求めないので、以前は保存するまで何も抽出しなかった。
    let index = index("Replay.mp4", 1000);
    let cache = Arc::new(LearningSignalCache::new(Arc::new(|_| Ok(signals(1)))));
    let recorder =
        LearningRecorder::new(fixture.paths.clone(), None, cache.clone()).expect("recorder");
    fixture.service(cache.clone()).warm_up(&index);
    cache
        .try_get(index.source())
        .expect("warm-up task")
        .wait_timeout(LIMIT);
    let sha = hex_sha(31);
    let mut source = index.source().clone();
    source.sha256 = sha.clone();

    // 索引を作れない（元動画が無い）状況でも、メモリにある結果から書ける。
    let plan = plan(&source, vec![clip(144_000, 320_000, "clip01.mp4")]);
    recorder.record_commit(&plan, &run(&plan));
    recorder.ensure_features_persisted(&source);

    assert!(recorder.features().exists(&sha));
    assert!(recorder.is_trainable(&sha));
}

#[test]
fn 抽出中に学習データを消しても提案が終了する() {
    let fixture = Fixture::new();
    fixture.train_model();
    let gate = Gate::new();
    let cache = Arc::new(LearningSignalCache::new(gated_extractor(&gate, || {
        signals(1)
    })));
    let service = fixture.service(cache.clone());
    let index = index("Replay.mp4", 1000);
    let pending = service.suggest(&index, Arc::new(|| false));
    assert!(
        cliptrim_test_support::attempts(LIMIT).any(|()| cache.try_get(index.source()).is_some())
    );
    service.forget_all();
    gate.open();
    assert!(matches!(
        pending.wait_timeout(LIMIT),
        cliptrim_learn::shared_task::WaitOutcome::Done(Ok(SuggestionOutcome::Done(None)))
    ));
    let _ = service.current();
}

#[test]
fn 推論用モデル取得後の世代変更は提案を中止してロックを解放する() {
    use cliptrim_learn::suggestion::{AutomationLevelSettings, AutomationLevelSettingsSource};
    // 推論用モデルが決まった直後の設定取得で世代を消す。
    struct RemoveModel(Arc<ModelStore>);
    impl AutomationLevelSettingsSource for RemoveModel {
        fn current(&self) -> AutomationLevelSettings {
            self.0.forget_all();
            let mut settings = AutomationLevelSettings::default();
            settings.thresholds.suggest_examples = 1;
            settings.thresholds.suggest_recall = 0.0;
            settings
        }
    }
    let fixture = Fixture::new();
    fixture.train_model();
    let service = LearningSuggestionService::new(
        fixture.examples.clone(),
        fixture.features.clone(),
        fixture.models.clone(),
        Some(Arc::new(RemoveModel(fixture.models.clone()))),
        Arc::new(LearningSignalCache::new(Arc::new(|_| Ok(signals(1))))),
    );
    let task = service.suggest(&index("Replay.mp4", 1000), Arc::new(|| false));
    let result = task.wait_timeout(LIMIT);
    assert!(
        matches!(
            result,
            cliptrim_learn::shared_task::WaitOutcome::Done(Ok(SuggestionOutcome::Cancelled))
        ),
        "{result:?}"
    );
    let _ = service.current();
}

#[test]
fn 差し替え後に再取得した索引を保存済み録画に使わない() {
    let fixture = Fixture::new();
    let cache = Arc::new(LearningSignalCache::new(Arc::new(|_| Ok(signals(1)))));
    let recorder = LearningRecorder::new(
        fixture.paths.clone(),
        Some(Arc::new(|_| Some(index("same.mp4", 1000)))),
        cache.clone(),
    )
    .unwrap();
    let mut source = index("same.mp4", 1000).source().clone();
    source.sha256 = hex_sha(31);
    source.last_write_utc_ticks += 1;
    recorder.ensure_features_persisted(&source);
    assert!(!recorder.features().exists(&source.sha256));
    let mut resized = index("same.mp4", 2000).source().clone();
    resized.sha256 = hex_sha(32);
    recorder.ensure_features_persisted(&resized);
    assert!(!recorder.features().exists(&resized.sha256));
    assert_eq!(cache.count(), 0);
}

#[test]
fn 抽出キャッシュの件数には上限がある() {
    let cache = LearningSignalCache::new(Arc::new(|_| Ok(signals(0))));

    for i in 0..(MAXIMUM_ENTRIES + 4) {
        cache
            .get_or_start(&index(&format!("r{i}.mp4"), 1000))
            .wait_timeout(LIMIT);
    }

    assert_eq!(MAXIMUM_ENTRIES, cache.count());
}

#[test]
fn 失敗した抽出はキャッシュに残らず次の要求でやり直す() {
    let calls = Arc::new(AtomicI32::new(0));
    let calls_in = calls.clone();
    let cache = LearningSignalCache::new(Arc::new(move |_| {
        if calls_in.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(TaskFailure::new("1 回目は失敗"))
        } else {
            Ok(signals(0))
        }
    }));
    let index = index("Replay.mp4", 1000);

    assert!(cache.get_or_start(&index).wait().is_err());
    // 失敗の除去は継続で行うので、少し待つ。
    assert!(cliptrim_test_support::attempts(LIMIT).any(|()| cache.count() == 0));

    let result = cache.get_or_start(&index).wait_timeout(LIMIT);
    match result {
        cliptrim_learn::shared_task::WaitOutcome::Done(Ok(_)) => {}
        other => panic!("retry failed: {other:?}"),
    }
    assert_eq!(2, calls.load(Ordering::SeqCst));
}

#[test]
fn pending_training_includes_features_added_after_a_miss() {
    let f = Fixture::new();
    for i in 0..3 {
        let sha = hex_sha(i);
        f.examples.save(&example(&sha, i)).unwrap();
        if i != 2 {
            f.features.save(&sha, &signals(i)).unwrap();
        }
    }
    let trainer = Arc::new(LearningTrainer::new(
        f.examples.clone(),
        f.features.clone(),
        f.models.clone(),
        None,
    ));
    let weak = Arc::downgrade(&trainer);
    let features = f.features.clone();
    trainer.set_log(Box::new(move |msg| {
        if msg.contains("特徴が無いので除外") {
            features.save(&hex_sha(2), &signals(2)).unwrap();
            let running = weak.upgrade().unwrap();
            assert!(!running.train_once(&|| false));
        }
    }));
    assert!(trainer.train_once(&|| false));
    assert!(trainer.wait_for_idle(LIMIT));
    assert!(f.models.current_model_id().is_some());
}

#[test]
fn trainer_releases_only_its_own_run_after_cancellation_and_panic() {
    let f = Fixture::new();
    for i in 0..3 {
        let sha = hex_sha(i);
        f.examples.save(&example(&sha, i)).unwrap();
        f.features.save(&sha, &signals(i)).unwrap();
    }
    let trainer = LearningTrainer::new(
        f.examples.clone(),
        f.features.clone(),
        f.models.clone(),
        None,
    );
    assert!(!trainer.train_once(&|| true));
    assert!(!trainer.train_once(&|| panic!("cancel callback")));
    assert!(trainer.wait_for_idle(LIMIT));
    assert!(trainer.train_once(&|| false));
    assert!(!trainer.is_running());
}

#[test]
fn failure_after_clear_keeps_the_new_task_for_the_same_key() {
    let (resume, wait) = std::sync::mpsc::channel();
    let (entered, start) = std::sync::mpsc::channel();
    let wait = Mutex::new(wait);
    let count = AtomicI32::new(0);
    let cache = LearningSignalCache::new(Arc::new(move |_| {
        if count.fetch_add(1, Ordering::SeqCst) == 0 {
            entered.send(()).unwrap();
            wait.lock().unwrap().recv_timeout(LIMIT).unwrap();
            return Err(TaskFailure::new("stale"));
        }
        Ok(signals(0))
    }));
    let idx = index("same.mp4", 1000);
    let old = cache.get_or_start(&idx);
    start.recv_timeout(LIMIT).unwrap();
    cache.clear();
    let second = cache.get_or_start(&idx);
    resume.send(()).unwrap();
    assert!(old.wait().is_err());
    assert!(second.wait().is_ok());
    assert!(cache.try_get(idx.source()).is_some());
}

#[test]
fn extractor_panic_does_not_disable_later_recordings() {
    let count = AtomicI32::new(0);
    let cache = LearningSignalCache::new(Arc::new(move |_| {
        assert_ne!(count.fetch_add(1, Ordering::SeqCst), 0, "first call only");
        Ok(signals(0))
    }));
    for i in 0..3 {
        let idx = index(&format!("movie{i}.mp4"), 1000 + i);
        assert_eq!(cache.get_or_start(&idx).wait().is_ok(), i != 0);
    }
}
