//! 録画 1 本分の基礎信号の抽出を 1 回だけ走らせ、提案と記録で同じ結果を使い回す
//! 小さな共有キャッシュ（C# `LearningSignalCache`。docs/auto-cut-learning-plan.md §4.2・I5・I7）。
//!
//! - 抽出は録画を開いた直後（索引の完成時）にウォームアップとして始め、
//!   保存時は完成済みの結果をそのままディスクへ書く。
//! - **保存されない録画のためにディスクへは何も書かない**。保持先はメモリだけで、
//!   件数に上限がある（`MAXIMUM_ENTRIES`）。追い出しは LRU。
//! - 抽出タスクは呼び出し側のキャンセルと切り離す。提案が時間切れで取り消されても
//!   抽出は続き、完了した結果は次回の提案・保存で再利用される。
//!   ffmpeg の同時起動を避けるため、抽出は 1 本ずつ直列に行う。
//! - キーは元動画の識別（パス・サイズ・更新時刻。`SourceIdentity::key_of`）。
//!   開いた直後は SHA-256 が未計算のことがあるため、SHA-256 は使わない。

use std::sync::{Arc, Mutex};

use cliptrim_core::identity::SourceIdentity;
use cliptrim_core::index::PacketIndex;
use cliptrim_core::learning::BaseSignals;

use crate::shared_task::{SharedTask, TaskFailure};

/// メモリに残す録画の数（C# `MaximumEntries`）。音声特徴は 1 時間で数 MB なので少数に絞る。
pub const MAXIMUM_ENTRIES: usize = 3;

/// 抽出の本体（索引 → 基礎信号）。試験で差し替えられるようクロージャで受ける。
/// C# では呼び出し側のキャンセルは渡らない（抽出は呼び出しと切り離す）。
pub type SignalExtractor =
    Arc<dyn Fn(&PacketIndex) -> Result<BaseSignals, TaskFailure> + Send + Sync>;

type SignalTask = SharedTask<Arc<BaseSignals>>;

struct State {
    // 先頭が最も古く使われたもの（LRU）、末尾が直近（MRU）。追い出しは先頭から。
    entries: Vec<(String, SignalTask, Arc<()>)>,
}

/// 基礎信号の抽出キャッシュ。
pub struct LearningSignalCache {
    extract: SignalExtractor,
    /// 抽出の直列化（ffmpeg の同時起動を避けるため 1 本ずつ）。
    slot: Arc<Mutex<()>>,
    state: Arc<Mutex<State>>,
}

impl LearningSignalCache {
    /// `extract`: 抽出の本体（試験で差し替える）。
    pub fn new(extract: SignalExtractor) -> Self {
        Self {
            extract,
            slot: Arc::new(Mutex::new(())),
            state: Arc::new(Mutex::new(State {
                entries: Vec::new(),
            })),
        }
    }

    /// いまキャッシュしている録画の数（試験・診断用）。
    pub fn count(&self) -> usize {
        self.state.lock().unwrap().entries.len()
    }

    /// 元動画の識別から作るキー（SHA-256 は未計算のことがあるので使わない）。
    /// `SourceIdentity::key_of` と同じ基準。
    pub fn key_of(source: &SourceIdentity) -> String {
        source.key_of()
    }

    /// この録画の基礎信号。抽出が走っていればそのハンドルを、無ければ新しく始めて返す。
    /// 返すハンドルは共有なので、待つ側は `wait_cancel` などを使い、計算自体は取り消さない。
    pub fn get_or_start(&self, index: &PacketIndex) -> SignalTask {
        let key = index.recording_key();
        let mut state = self.state.lock().unwrap();
        if let Some(existing) = Self::find(&mut state, &key) {
            return existing;
        }

        let index_clone = index.clone();
        let extract = self.extract.clone();
        let slot = self.slot.clone();
        let state_weak = Arc::downgrade(&self.state);
        let key_for_cleanup = key.clone();
        let generation = Arc::new(());
        let owner = generation.clone();
        let task: SignalTask = SharedTask::spawn(
            move || {
                // 抽出は 1 本ずつ直列（ffmpeg の同時起動を避ける）。
                // データを持たない直列化用ロック。抽出器の panic 後も次を走らせる。
                let _serial = slot.lock().unwrap_or_else(|e| e.into_inner());
                extract(&index_clone).map(Arc::new)
            },
            move |outcome| {
                // 失敗した抽出は残さない（次の要求でやり直せるように）。
                if outcome.is_err()
                    && let Some(state) = state_weak.upgrade()
                {
                    let mut state = state.lock().unwrap();
                    if let Some(position) = state.entries.iter().position(|(k, _, token)| {
                        *k == key_for_cleanup && Arc::ptr_eq(token, &owner)
                    }) {
                        state.entries.remove(position);
                    }
                }
            },
        );
        state.entries.push((key, task.clone(), generation));
        while state.entries.len() > MAXIMUM_ENTRIES {
            state.entries.remove(0);
        }
        task
    }

    /// 始まっている（または完了済みの）抽出があればそのハンドル。無ければ None。
    pub fn try_get(&self, source: &SourceIdentity) -> Option<SignalTask> {
        let key = Self::key_of(source);
        let mut state = self.state.lock().unwrap();
        Self::find(&mut state, &key)
    }

    /// 学習データの全消去などで、保持しているものをすべて捨てる。
    pub fn clear(&self) {
        self.state.lock().unwrap().entries.clear();
    }

    /// キーで探す。見つかれば末尾（MRU）へ移してから返す。
    fn find(state: &mut State, key: &str) -> Option<SignalTask> {
        let position = state.entries.iter().position(|(k, _, _)| *k == key)?;
        let entry = state.entries.remove(position);
        state.entries.push(entry.clone());
        Some(entry.1)
    }
}
