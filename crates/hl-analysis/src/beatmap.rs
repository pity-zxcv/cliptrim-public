//! 音楽床の解析拍を EditList の出力タイムラインへ写す変換。
//!
//! GUI と MCP はこの変換を共有し、marker への重複排除は hl-editlist 側の
//! `import_beat_markers` に寄せる。

use hl_editlist::{AudioTrack, MarkerKind};

use crate::AudioAnalysis;

/// `AudioTrack` の配置・sourceStart・明示 duration を考慮した出力拍列を返す。
/// 返り値は `(output seconds, downbeat, strength)`。末尾側は解析した音声ファイルの
/// 残り長と明示 duration の短い方で切る。どちらも無いときは
/// `fallback_timeline_duration` までを有効範囲とみなす。
pub fn audio_track_output_beats(
    track: &AudioTrack,
    audio: &AudioAnalysis,
    fallback_timeline_duration: f64,
) -> Vec<(f64, bool, f64)> {
    let explicit = track.duration.map(|duration| duration.seconds());
    let file_remaining = (audio.duration_seconds - track.source_start.seconds()).max(0.0);
    let duration = match explicit {
        Some(duration) => duration.clamp(0.1, file_remaining.max(0.1)),
        None if file_remaining > 0.0 => file_remaining.max(0.1),
        None => (fallback_timeline_duration - track.start.seconds()).max(1.0),
    };
    let start = track.start.seconds();
    let source_start = track.source_start.seconds();
    let downbeats = audio
        .downbeats
        .iter()
        .map(|beat| beat.time)
        .collect::<Vec<_>>();
    let mut out = Vec::new();
    for beat in &audio.beats {
        if beat.time < source_start || beat.time - source_start > duration {
            continue;
        }
        let output = start + beat.time - source_start;
        let downbeat = downbeats
            .iter()
            .any(|down| (down - beat.time).abs() < 0.012);
        out.push((output, downbeat, beat.strength));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.dedup_by(|a, b| (a.0 - b.0).abs() < 0.012 && a.1 == b.1);
    out
}

/// marker import 用の `(time, kind, weight)` へ変換する。
/// downbeat 以外は GUI と同じく Snare、weight は 0.2..=2.0 にクランプする。
pub fn audio_track_marker_beats(
    track: &AudioTrack,
    audio: &AudioAnalysis,
    fallback_timeline_duration: f64,
) -> Vec<(f64, MarkerKind, f64)> {
    audio_track_output_beats(track, audio, fallback_timeline_duration)
        .into_iter()
        .map(|(time, downbeat, strength)| {
            (
                time,
                if downbeat {
                    MarkerKind::Downbeat
                } else {
                    MarkerKind::Snare
                },
                strength.clamp(0.2, 2.0),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioAnalysis, Beat, Envelope, SignalSeries, TempoEstimate};
    use hl_editlist::RationalTime;

    fn audio() -> AudioAnalysis {
        AudioAnalysis {
            sample_rate: 48_000,
            channels: 2,
            duration_seconds: 10.0,
            envelope: Envelope {
                hop_seconds: 0.01,
                rms: Vec::new(),
                peak: Vec::new(),
            },
            onset_strength: SignalSeries {
                hop_seconds: 0.01,
                values: Vec::new(),
            },
            onsets: Vec::new(),
            tempo: TempoEstimate {
                bpm: 120.0,
                confidence: 1.0,
            },
            beats: vec![
                Beat {
                    time: 1.0,
                    strength: 0.1,
                    beat_index: Some(0),
                },
                Beat {
                    time: 2.0,
                    strength: 1.5,
                    beat_index: Some(1),
                },
                Beat {
                    time: 9.5,
                    strength: 1.0,
                    beat_index: Some(2),
                },
            ],
            downbeats: vec![Beat {
                time: 2.0,
                strength: 1.5,
                beat_index: Some(1),
            }],
        }
    }

    #[test]
    fn marker_beats_respect_track_offset_duration_and_strength_clamp() {
        let track = AudioTrack {
            id: "audio-1".into(),
            path: "music.wav".into(),
            start: RationalTime::new(5, 1),
            source_start: RationalTime::new(1, 1),
            duration: Some(RationalTime::new(2, 1)),
            volume: 1.0,
            fade_in: RationalTime::ZERO,
            fade_out: RationalTime::ZERO,
            ducking: Vec::new(),
        };
        let beats = audio_track_marker_beats(&track, &audio(), 30.0);
        assert_eq!(beats.len(), 2);
        assert_eq!(beats[0].0, 5.0);
        assert_eq!(beats[0].1, MarkerKind::Snare);
        assert_eq!(beats[0].2, 0.2);
        assert_eq!(beats[1].0, 6.0);
        assert_eq!(beats[1].1, MarkerKind::Downbeat);
        assert_eq!(beats[1].2, 1.5);
    }
}
