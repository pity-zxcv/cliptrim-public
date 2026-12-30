//! Optional, process-local snapshot. Never load reference audio from the checkout
//! or the installation directory. Only explicit registration writes audio.
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result, ensure};
use hl_render::audio::decode_audio_file_range;
use sha2::{Digest, Sha256};

const HIT: usize = 8_640;
const KILL: usize = 12_000;
const SLOTS: usize = 15;

#[derive(Default)]
pub(crate) struct Templates {
    pub hit: Vec<f32>,
    pub kill: Vec<Vec<f32>>,
    pub cache_suffix: String,
}

fn directory() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLIPTRIM_AUDIO_TEMPLATES") {
        return Some(PathBuf::from(dir)).filter(|p| p.is_absolute());
    }
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("ClipTrim").join("audio-templates"))
}

fn slot(index: usize) -> (String, usize) {
    if index == 0 {
        ("hit.s16le".into(), HIT)
    } else {
        (format!("kill-{index:02}.s16le"), KILL)
    }
}

fn varying(bytes: &[u8]) -> bool {
    bytes
        .as_chunks::<2>()
        .0
        .windows(2)
        .any(|pair| pair[0] != pair[1])
}

fn load(dir: Option<&Path>) -> Templates {
    let mut result = Templates::default();
    let mut hash = Sha256::new();
    if let Some(dir) = dir {
        for i in 0..=SLOTS {
            let (name, frames) = slot(i);
            let Ok(file) = File::open(dir.join(name)) else {
                continue;
            };
            let mut bytes = Vec::new();
            if file
                .take((frames * 2 + 1) as u64)
                .read_to_end(&mut bytes)
                .ok()
                != Some(frames * 2)
                || !varying(&bytes)
            {
                continue;
            }
            hash.update(&bytes);
            let samples = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| i16::from_le_bytes(*pair) as f32 / 32768.0)
                .collect();
            if i == 0 {
                result.hit = samples;
            } else {
                result.kill.push(samples);
            }
        }
    }
    // Preserve existing cache keys and their review sidecars on machines
    // migrated from the original, ordered reference set.
    let digest = cliptrim_media::probe::fingerprint::hex_lower(&hash.finalize());
    if digest != "1147769170e5189ff596a13bd17cd20ffe8e6be810ee4b6b6ef8ece7c85adb49" {
        result.cache_suffix = format!("|audio={digest}");
    }
    result
}

pub(crate) fn own_templates() -> &'static Templates {
    static BANK: OnceLock<Templates> = OnceLock::new();
    BANK.get_or_init(|| load(directory().as_deref()))
}

/// Register one user-selected reference. Slot 0 is the hit, 1..=15 are kills.
/// Restart running analysis processes after registering new sounds.
pub fn register_audio_template(path: &Path, seconds: f64, index: usize) -> Result<PathBuf> {
    ensure!(index <= SLOTS, "slot must be 0..=15");
    ensure!(
        seconds.is_finite() && (0.0..1.0e9).contains(&seconds),
        "invalid start time"
    );
    let dir = directory().context("No absolute local audio template directory")?;
    let (name, frames) = slot(index);
    let pcm = decode_audio_file_range(path, seconds, seconds + frames as f64 / 48_000.0)?;
    ensure!(
        pcm.sample_rate == 48_000 && pcm.channels == 2 && pcm.frame_count() >= frames,
        "expected 48 kHz stereo audio"
    );
    let bytes: Vec<u8> = pcm
        .samples
        .as_chunks::<2>()
        .0
        .iter()
        .take(frames)
        .flat_map(|pair| (((i32::from(pair[0]) + i32::from(pair[1])) / 2) as i16).to_le_bytes())
        .collect();
    ensure!(varying(&bytes), "empty or constant audio");
    std::fs::create_dir_all(&dir)?;
    let dest = dir.join(name);
    let mut file = File::create_new(&dest).with_context(|| {
        format!(
            "cannot create {} (existing files are preserved)",
            dest.display()
        )
    })?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_local_bank_rejects_wrong_lengths_and_changes_cache() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let empty = load(Some(&dir));
        assert!(empty.hit.is_empty() && empty.kill.is_empty());
        assert!(!empty.cache_suffix.is_empty());
        std::fs::create_dir(&dir).unwrap();
        let mut data = vec![0; KILL * 2];
        data[1] = 64;
        for (i, bytes) in [
            (0, &data[..HIT * 2]),
            (1, &data[..17]),
            (2, &data[..]),
            (3, &data[2..]),
        ] {
            std::fs::write(dir.join(slot(i).0), bytes).unwrap();
        }
        std::fs::write(dir.join(slot(4).0), vec![0; KILL * 2]).unwrap();
        let bank = load(Some(&dir));
        assert_eq!(bank.hit.len(), HIT);
        assert_eq!(bank.hit[0], 0.5);
        assert_eq!(bank.kill.len(), 1);
        assert_eq!(bank.kill[0].len(), KILL);
        assert_ne!(bank.cache_suffix, empty.cache_suffix);
        data[1] = 32;
        std::fs::write(dir.join(slot(2).0), data).unwrap();
        assert_ne!(bank.cache_suffix, load(Some(&dir)).cache_suffix);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
