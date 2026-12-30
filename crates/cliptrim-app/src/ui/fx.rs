//! ホバーの色の移り変わり（150ms・`--ease`）と、ホバーのサムネイルの置き場。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use crate::backend::ThumbnailImage;
use crate::theme;

/// 番号の付いた部品の id（`rec-3` など）。ホバーの記録に `&'static str` が要るので、
/// 1 度だけ作って使い回す（録画の本数ぶんしか増えない）。
pub fn id_at(kind: &'static str, i: usize) -> &'static str {
    use std::sync::{Mutex, OnceLock};
    type Ids = HashMap<(&'static str, usize), &'static str>;
    static IDS: OnceLock<Mutex<Ids>> = OnceLock::new();
    let mut ids = IDS.get_or_init(Mutex::default).lock().unwrap();
    ids.entry((kind, i))
        .or_insert_with(|| Box::leak(format!("{kind}-{i}").into_boxed_str()))
}

/// 部品ごとの「ホバーしている / 外れた」と、その時刻。
#[derive(Default)]
pub struct HoverFx {
    map: HashMap<&'static str, (bool, f64)>,
    last_change: f64,
}

impl HoverFx {
    pub fn set(&mut self, id: &'static str, hovered: bool) {
        let now = crate::ui::perf::now_ms();
        let prev = self.map.get(id).copied();
        let from = match prev {
            // 途中で向きが変わったら、いまの位置から逆向きに進める。
            Some((was, at)) if was != hovered => {
                let k = ((now - at) / theme::T_FAST_MS).clamp(0.0, 1.0);
                now - (1.0 - k) * theme::T_FAST_MS
            }
            Some((_, at)) => at,
            None => now,
        };
        if prev.map(|p| p.0) != Some(hovered) {
            self.map.insert(id, (hovered, from));
            self.last_change = now;
        }
    }

    /// ホバーの度合い（0..1、ease 済み）。
    pub fn k(&self, id: &str) -> f32 {
        // 描画中の「いま」は最後の変化から測る（描画のたびに時計を渡さないため、
        // 進行中は animating() が毎フレーム描き直させる）。
        let now = crate::ui::perf::now_ms();
        match self.map.get(id) {
            Some((h, at)) => {
                let k = theme::ease(((now - at) / theme::T_FAST_MS).clamp(0.0, 1.0)) as f32;
                if *h { k } else { 1.0 - k }
            }
            None => 0.0,
        }
    }

    pub fn animating(&self) -> bool {
        crate::ui::perf::now_ms() - self.last_change < theme::T_FAST_MS + 20.0
    }

    /// 画面外へ出た録画行のホバー状態を捨てる。行以外の部品の状態は残す。
    pub fn retain_rows(&mut self, mut keep: impl FnMut(usize) -> bool) {
        self.map.retain(|id, _| {
            id.strip_prefix("rec-")
                .and_then(|n| n.parse::<usize>().ok())
                .is_none_or(&mut keep)
        });
    }
}

/// ホバーのサムネイル（録画・0.5 秒刻み）。Backend の `thumbnail_at` を毎回呼ばない。
#[derive(Default)]
pub struct HoverThumbs {
    path: Option<PathBuf>,
    /// Backend のサムネイルが増えた回数（増えたら手元の粗い代用を捨てて取り直す）。
    generation: u64,
    map: HashMap<i64, ThumbnailImage>,
    order: VecDeque<i64>,
}

const HOVER_MAX: usize = 96;

impl HoverThumbs {
    pub fn bucket(t: f64) -> i64 {
        (t * 2.0).floor() as i64
    }

    pub fn get_or(
        &mut self,
        path: &Path,
        generation: u64,
        t: f64,
        fetch: impl FnOnce(f64) -> Option<ThumbnailImage>,
    ) -> Option<ThumbnailImage> {
        if self.path.as_deref() != Some(path) || self.generation != generation {
            self.path = Some(path.to_path_buf());
            self.generation = generation;
            self.map.clear();
            self.order.clear();
        }
        let b = Self::bucket(t);
        if let Some(img) = self.map.get(&b) {
            return Some(img.clone());
        }
        let img = fetch(b as f64 / 2.0)?;
        self.map.insert(b, img.clone());
        self.order.push_back(b);
        while self.order.len() > HOVER_MAX {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        Some(img)
    }
}
