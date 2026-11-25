//! cliptrim-core の性能計測（P1）。`harness = false` で通常の benchmark harness を使わず、
//! 合成データで「変更前後を同じ条件」にして 3 回ずつ測る。
//!
//! 実行例:
//!   cargo bench -p cliptrim-core --bench performance -- all
//!   cargo bench -p cliptrim-core --bench performance -- train-default
//!
//! 出力は 1 項目 5 行の機械可読テキスト。時間は wall-clock、alloc bytes は
//! 要求された割り当て量の合計（live bytes ではなく割り当て交通量）。

#![allow(dead_code)]

#[path = "../tests/common/mod.rs"]
mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use cliptrim_core::learning::decoder;
use cliptrim_core::learning::features;
use cliptrim_core::learning::models::PositionPrior;
use cliptrim_core::learning::trainer::{self, TrainerOptions, TrainingInput};
use cliptrim_core::learning::{DateTimeOffset, DecoderParameters};
use cliptrim_core::{ClipSet, CutPlanner, CutRange, ExportPlanBuilder, Timestamp};

use common::synthetic;

static ALLOCATED_BYTES: AtomicUsize = AtomicUsize::new(0);
static ALLOCATION_COUNT: AtomicUsize = AtomicUsize::new(0);

struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            ALLOCATED_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
            ALLOCATION_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn reset_allocation_counters() {
    ALLOCATED_BYTES.store(0, Ordering::Relaxed);
    ALLOCATION_COUNT.store(0, Ordering::Relaxed);
}

fn allocation_bytes() -> usize {
    ALLOCATED_BYTES.load(Ordering::Relaxed)
}

fn allocation_count() -> usize {
    ALLOCATION_COUNT.load(Ordering::Relaxed)
}

fn median_usize(values: &mut [usize]) -> f64 {
    values.sort_unstable();
    if values.len() % 2 == 1 {
        values[values.len() / 2] as f64
    } else {
        (values[values.len() / 2 - 1] + values[values.len() / 2]) as f64 / 2.0
    }
}

fn median_duration(values: &mut [Duration]) -> Duration {
    values.sort_unstable();
    values[values.len() / 2]
}

fn measure(name: &str, iterations: usize, rounds: usize, mut body: impl FnMut()) {
    let mut times = Vec::with_capacity(rounds);
    let mut bytes = Vec::with_capacity(rounds);
    let mut allocations = Vec::with_capacity(rounds);

    for _ in 0..rounds {
        reset_allocation_counters();
        let started = Instant::now();
        for _ in 0..iterations {
            body();
        }
        times.push(started.elapsed());
        bytes.push(allocation_bytes());
        allocations.push(allocation_count());
    }

    let raw_ms: Vec<f64> = times.iter().map(|t| t.as_secs_f64() * 1000.0).collect();
    let median_time = median_duration(&mut times).as_secs_f64() * 1000.0 / iterations as f64;
    let median_bytes = median_usize(&mut bytes) / iterations as f64;
    let median_allocations = median_usize(&mut allocations) / iterations as f64;
    println!("== {name} ==");
    println!("median_per_iter_ms={median_time:.6}");
    println!("median_alloc_bytes_per_iter={median_bytes:.1}");
    println!("median_alloc_count_per_iter={median_allocations:.1}");
    println!(
        "round_total_ms={}",
        raw_ms
            .iter()
            .map(|v| format!("{v:.3}"))
            .collect::<Vec<_>>()
            .join(",")
    );
}

fn now() -> DateTimeOffset {
    DateTimeOffset::from_local(2026, 11, 13, 9, 0, 0, 9 * 60)
}

fn make_input(count: usize, seed: i32, seconds: f64) -> TrainingInput {
    let samples = synthetic::create(count, seed, seconds, false);
    TrainingInput::from(
        samples.iter().map(|s| s.example.clone()).collect(),
        samples.iter().map(|s| s.signals.clone()).collect(),
    )
}

fn bench_train_default(rounds: usize) {
    // 実素材に近い 120 秒・30 本、本番既定（GBDT 200 本上限・復号格子 108 点）。
    let input = make_input(30, 4242, 120.0);
    measure("train_default_parallel_n30_s120", 1, rounds, || {
        let result = trainer::train(black_box(&input), None, now(), None);
        black_box(result.map(|r| r.model.kind));
    });

    let sequential = TrainerOptions {
        parallelize_cross_validation: false,
        ..TrainerOptions::default()
    };
    measure("train_default_sequential_n30_s120", 1, rounds, || {
        let result = trainer::train(black_box(&input), None, now(), Some(&sequential));
        black_box(result.map(|r| r.model.kind));
    });
}

fn bench_train_scaling(rounds: usize) {
    // 計算量の伸びを見るため、GBDT を 10 本に絞る。本番既定の 200 本では
    // 大きい n の基線計測が実時間に入らないため。形状は同じなので n の伸びは読める。
    let options = TrainerOptions {
        maximum_trees: 10,
        decoder_grid: Some(vec![DecoderParameters::default()]),
        ..TrainerOptions::default()
    };
    for count in [20usize, 40, 80, 160] {
        let input = make_input(count, 10_000 + count as i32, 40.0);
        measure(
            &format!("train_scaling_n{count}_s40_t10"),
            1,
            rounds,
            || {
                let result = trainer::train(black_box(&input), None, now(), Some(&options));
                black_box(result.map(|r| r.model.kind));
            },
        );
    }
}

fn bench_train_scaling_wide(rounds: usize) {
    let options = TrainerOptions {
        maximum_trees: 2,
        decoder_grid: Some(vec![DecoderParameters::default()]),
        ..TrainerOptions::default()
    };
    for count in [100usize, 200, 400, 800] {
        let input = make_input(count, 20_000 + count as i32, 40.0);
        measure(
            &format!("train_scaling_wide_n{count}_s40_t2"),
            1,
            rounds,
            || {
                let result = trainer::train(black_box(&input), None, now(), Some(&options));
                black_box(result.map(|r| r.model.kind));
            },
        );
    }
}

fn bench_feature_extract(rounds: usize) {
    let sample = synthetic::create(1, 777, 180.0, false).remove(0);
    measure("feature_extract_s180", 30, rounds, || {
        black_box(features::build(black_box(&sample.signals)));
    });
}

fn bench_prior_build(rounds: usize) {
    let samples = synthetic::create(200, 8800, 120.0, false);
    let examples: Vec<_> = samples.iter().map(|s| s.example.clone()).collect();
    let signals: Vec<_> = samples.iter().map(|s| s.signals.clone()).collect();
    measure("position_prior_train_n200_s120", 10, rounds, || {
        black_box(PositionPrior::train(
            black_box(&examples),
            black_box(&signals),
        ));
    });
}

fn bench_proposal(rounds: usize) {
    let samples = synthetic::create(30, 4242, 120.0, false);
    let examples: Vec<_> = samples.iter().map(|s| s.example.clone()).collect();
    let signals: Vec<_> = samples.iter().map(|s| s.signals.clone()).collect();
    let input = TrainingInput::from(examples.clone(), signals.clone());
    let result = trainer::train(&input, None, now(), None).expect("合成データで学習できる");
    println!("proposal_model_kind={:?}", result.model.kind);

    let prior =
        PositionPrior::train(&examples, &signals).with_preferred_anchor(result.model.anchor);
    let target = &samples[0].signals;
    let seconds_per_tick = target.header.seconds_per_tick();
    let feature_vector = features::build(target);

    measure("proposal_open_warm_s120", 20, rounds, || {
        let feature_vector = features::build(black_box(target));
        let probabilities = result.model.score(
            black_box(&feature_vector),
            black_box(&prior),
            black_box(seconds_per_tick),
        );
        let ranges = decoder::decode_ranges(
            black_box(&feature_vector),
            black_box(&probabilities),
            black_box(&result.model.decoder),
        );
        black_box(ranges);
    });

    measure("proposal_score_decode_s120", 100, rounds, || {
        let probabilities = result.model.score(
            black_box(&feature_vector),
            black_box(&prior),
            black_box(seconds_per_tick),
        );
        let ranges = decoder::decode_ranges(
            black_box(&feature_vector),
            black_box(&probabilities),
            black_box(&result.model.decoder),
        );
        black_box(ranges);
    });
}

fn clip_set(start_pts: i64, end_pts: i64) -> ClipSet {
    let clip = CutRange::new(
        uuid::Uuid::new_v4(),
        None,
        None,
        None,
        Some(start_pts),
        Some(end_pts),
        common::video_time_base(),
    );
    ClipSet::new(vec![clip.clone()], Some(clip.id), 7)
}

fn bench_save_plan(rounds: usize) {
    let index = common::real();
    let clips = clip_set(144000, 320000);
    measure("save_plan_static_with_index_clone", 30, rounds, || {
        let plan = ExportPlanBuilder::build(
            black_box(index.clone()),
            black_box(&clips),
            "Replay 2026-11-07 15-13-25.mp4",
            r"D:\obs\Clips",
            &[],
            Some(Timestamp::from_utc_ticks(621_355_968_000_000_000)),
            None,
        );
        black_box(plan.plan_id);
    });

    let builder = ExportPlanBuilder::new(index.clone());
    measure("save_plan_reuse_builder", 200, rounds, || {
        let plan = builder.plan(
            black_box(&clips),
            r"D:\obs\Clips",
            "Replay 2026-11-07 15-13-25.mp4",
            &[],
            Timestamp::from_utc_ticks(621_355_968_000_000_000),
            None,
        );
        black_box(plan.plan_id);
    });
}

fn bench_planner(rounds: usize) {
    let planner = CutPlanner::new(common::real());
    let mut position = 0i64;
    measure("planner_snap_and_count", 10_000, rounds, || {
        position = (position + 997) % 2_500_000;
        let start = planner.snap_start_pts(black_box(position));
        let end = planner.snap_end_pts(black_box(position + 2_000), 64);
        black_box(planner.count_frames(start, end));
    });
}

fn main() {
    let suite = std::env::args().nth(1).unwrap_or_else(|| "all".to_string());
    let rounds = std::env::var("CLIPTRIM_PERF_ROUNDS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(3)
        .max(1);
    println!("suite={suite} rounds={rounds}");

    match suite.as_str() {
        "train-default" => bench_train_default(rounds),
        "train-scaling" => bench_train_scaling(rounds),
        "train-scaling-wide" => bench_train_scaling_wide(rounds),
        "feature" => bench_feature_extract(rounds),
        "prior" => bench_prior_build(rounds),
        "proposal" => bench_proposal(rounds),
        "save-plan" => bench_save_plan(rounds),
        "planner" => bench_planner(rounds),
        "hot" => {
            bench_feature_extract(rounds);
            bench_proposal(rounds);
            bench_save_plan(rounds);
            bench_planner(rounds);
        }
        "learning" => {
            bench_train_default(rounds);
            bench_train_scaling(rounds);
            bench_feature_extract(rounds);
            bench_prior_build(rounds);
            bench_proposal(rounds);
        }
        "all" => {
            bench_train_default(rounds);
            bench_feature_extract(rounds);
            bench_prior_build(rounds);
            bench_proposal(rounds);
            bench_save_plan(rounds);
            bench_planner(rounds);
        }
        other => {
            eprintln!("unknown suite: {other}");
            std::process::exit(2);
        }
    }
}
