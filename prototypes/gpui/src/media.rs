//! サムネイル帯と波形の簡易生成（ffmpeg を子プロセスで呼ぶ）。
//! 素材は読み取りだけ。出力は %TEMP%\cliptrim-gpui-proto\<キー>\ に置く。
//! キーは本体の LearningSignalCache.KeyOf と同じ考え方（パス + サイズ + 更新時刻）。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const THUMB_W: u32 = 160;
pub const THUMB_H: u32 = 90;
/// 波形のピーク列は 1 秒あたりこの数（10ms 刻み）。
pub const PEAKS_PER_SEC: f64 = 100.0;

#[derive(Default)]
pub struct MediaAssets {
    /// (時刻秒, ファイル)。時刻順。生成済みのものだけ入る。
    pub thumbs: Vec<(f64, PathBuf)>,
    pub thumbs_total: usize,
    pub peaks: Vec<f32>,
    pub thumbs_ms: Option<u128>,
    pub wave_ms: Option<u128>,
}

pub fn cache_dir(source: &Path) -> PathBuf {
    let mut h = DefaultHasher::new();
    source.to_string_lossy().to_lowercase().hash(&mut h);
    if let Ok(meta) = std::fs::metadata(source) {
        meta.len().hash(&mut h);
        if let Ok(m) = meta.modified() {
            m.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos().hash(&mut h);
        }
    }
    std::env::temp_dir()
        .join("cliptrim-gpui-proto")
        .join(format!("{:016x}", h.finish()))
}

/// サムネイルを並列生成する。生成できた順に `assets.thumbs` へ入れる。
pub fn generate_thumbnails(
    ffmpeg: PathBuf,
    source: PathBuf,
    duration: f64,
    count: usize,
    assets: Arc<Mutex<MediaAssets>>,
    on_progress: impl Fn() + Send + Sync + 'static,
) {
    let dir = cache_dir(&source).join("thumbs");
    let _ = std::fs::create_dir_all(&dir);
    let times: Vec<f64> = (0..count)
        .map(|i| (i as f64 + 0.5) * duration / count as f64)
        .collect();
    assets.lock().unwrap().thumbs_total = count;
    let next = Arc::new(AtomicUsize::new(0));
    let on_progress = Arc::new(on_progress);
    let started = Instant::now();
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 6))
        .unwrap_or(4);
    let done = Arc::new(AtomicUsize::new(0));
    for _ in 0..workers {
        let (ffmpeg, source, dir, times, next, assets, on_progress, done) = (
            ffmpeg.clone(),
            source.clone(),
            dir.clone(),
            times.clone(),
            next.clone(),
            assets.clone(),
            on_progress.clone(),
            done.clone(),
        );
        std::thread::spawn(move || {
            loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= times.len() {
                    break;
                }
                let t = times[i];
                let out = dir.join(format!("t{i:04}.jpg"));
                if !out.is_file() {
                    let _ = Command::new(&ffmpeg)
                        .args(["-hide_banner", "-loglevel", "error", "-y"])
                        .args(["-skip_frame", "nokey"])
                        .args(["-ss", &format!("{t:.3}")])
                        .arg("-i")
                        .arg(&source)
                        .args(["-frames:v", "1", "-an"])
                        .args([
                            "-vf",
                            &format!("scale={THUMB_W}:{THUMB_H}:force_original_aspect_ratio=increase,crop={THUMB_W}:{THUMB_H}"),
                        ])
                        .args(["-q:v", "5"])
                        .arg(&out)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .creation_flags(CREATE_NO_WINDOW)
                        .status();
                }
                if out.is_file() {
                    let mut a = assets.lock().unwrap();
                    let pos = a.thumbs.partition_point(|(tt, _)| *tt < t);
                    a.thumbs.insert(pos, (t, out));
                }
                let finished = done.fetch_add(1, Ordering::SeqCst) + 1;
                if finished == times.len() {
                    assets.lock().unwrap().thumbs_ms = Some(started.elapsed().as_millis());
                }
                on_progress();
            }
        });
    }
}

/// 音声を 1ch 4kHz の s16 で読み、10ms ごとの絶対値ピーク（0..1）にする。
pub fn generate_waveform(
    ffmpeg: PathBuf,
    source: PathBuf,
    assets: Arc<Mutex<MediaAssets>>,
    on_done: impl FnOnce() + Send + 'static,
) {
    std::thread::spawn(move || {
        let started = Instant::now();
        let cache = cache_dir(&source).join("peaks.f32");
        let peaks = if let Ok(bytes) = std::fs::read(&cache) {
            bytes
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        } else {
            let peaks = decode_peaks(&ffmpeg, &source).unwrap_or_default();
            let _ = std::fs::create_dir_all(cache.parent().unwrap());
            let bytes: Vec<u8> = peaks.iter().flat_map(|p| p.to_le_bytes()).collect();
            let _ = std::fs::write(&cache, bytes);
            peaks
        };
        {
            let mut a = assets.lock().unwrap();
            a.peaks = peaks;
            a.wave_ms = Some(started.elapsed().as_millis());
        }
        on_done();
    });
}

fn decode_peaks(ffmpeg: &Path, source: &Path) -> anyhow::Result<Vec<f32>> {
    const RATE: usize = 4000;
    let per_bucket = (RATE as f64 / PEAKS_PER_SEC) as usize;
    let mut child = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-vn", "-sn", "-dn"])
        .arg("-i")
        .arg(source)
        .args(["-ac", "1", "-ar", &RATE.to_string(), "-f", "s16le", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let mut stdout = child.stdout.take().unwrap();
    let mut peaks = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut carry: Option<u8> = None;
    let (mut n, mut peak) = (0usize, 0i32);
    loop {
        let read = stdout.read(&mut buf)?;
        if read == 0 {
            break;
        }
        let mut bytes = &buf[..read];
        let mut sample_from = |lo: u8, hi: u8| {
            let v = (i16::from_le_bytes([lo, hi]) as i32).abs();
            peak = peak.max(v);
            n += 1;
            if n == per_bucket {
                peaks.push(peak as f32 / 32768.0);
                n = 0;
                peak = 0;
            }
        };
        if let Some(lo) = carry.take() {
            sample_from(lo, bytes[0]);
            bytes = &bytes[1..];
        }
        let mut chunks = bytes.chunks_exact(2);
        for c in &mut chunks {
            sample_from(c[0], c[1]);
        }
        if let [last] = chunks.remainder() {
            carry = Some(*last);
        }
    }
    let _ = child.wait();
    // 見やすさのため軽く正規化（最大値を 0.95 に）
    let max = peaks.iter().cloned().fold(0.0f32, f32::max);
    if max > 0.0 {
        for p in &mut peaks {
            *p = (*p / max * 0.95).sqrt().min(1.0);
        }
    }
    Ok(peaks)
}
