//! メディアの probe と波形生成（GUI の裏側。どちらも失敗しても編集を止めない）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use cliptrim_media::CancelToken;
use cliptrim_media::imaging::SymphoniaWaveformService;
use hl_render::input::VideoInput;

use crate::model::SourceMeta;

pub fn probe_source(path: &Path) -> Result<SourceMeta> {
    let input =
        VideoInput::open(path).with_context(|| format!("MP4 を読めません: {}", path.display()))?;
    Ok(SourceMeta {
        path: input.path(),
        fps: input.fps,
        width: input.width,
        height: input.height,
        duration_seconds: input.duration_seconds,
    })
}

/// 新しい順に mp4 を返す。巨大なフォルダーで UI を止めないため上限を付ける。
pub fn scan_mp4s(dir: &Path, limit: usize) -> Vec<PathBuf> {
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    for entry in read.flatten() {
        let path = entry.path();
        if !path.is_file()
            || !path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
        {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        files.push((modified, path));
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    files.into_iter().take(limit).map(|(_, p)| p).collect()
}

/// ClipTrim と同じ symphonia 波形。1200 バケットのピーク（0..1）。
pub fn waveform_peaks(path: &Path) -> Option<Arc<[f32]>> {
    let text = path.to_string_lossy().into_owned();
    let wave = SymphoniaWaveformService::new()
        .get(&text, 1200, CancelToken::none())
        .ok()??;
    Some(wave.peaks.into())
}

/// Media Foundation で音声床を decode し、表示用ピークと正確な尺を返す。
/// 動画ファイルの音声トラック・wav・mp3 を同じ経路で扱う。失敗しても編集は止めない。
pub fn audio_peaks_and_duration(path: &Path) -> Option<(Arc<[f32]>, f64)> {
    let pcm = hl_render::audio::decode_audio_file(path).ok()?;
    let channels = pcm.channels.max(1) as usize;
    let frames = pcm.frame_count();
    if frames == 0 {
        return None;
    }
    let buckets = 1200usize;
    let mut peaks = vec![0.0f32; buckets];
    for frame in 0..frames {
        let bucket = (frame * buckets / frames).min(buckets - 1);
        let base = frame * channels;
        let mut amp = 0.0f32;
        for channel in 0..channels {
            amp = amp.max((pcm.samples[base + channel] as f32 / 32768.0).abs());
        }
        peaks[bucket] = peaks[bucket].max(amp);
    }
    Some((peaks.into(), pcm.duration_seconds()))
}
