//! symphonia で AAC をネイティブ復号し、モノラル s16le PCM を作る
//! （docs/rust-migration-research.md §3・§4。ffmpeg 子プロセス経路の代替）。
//!
//! 対象は表示専用の解析（波形）と学習の入力（音声特徴）で、保存対象の音声パケットには
//! 一切触れない（再エンコードしない・パケットを改変しない）。
//!
//! ffmpeg 経路との違い（許容誤差は試験で実測して記録する）:
//! - ダウンミックスは「全チャンネルの平均」（ffmpeg の `-ac 1` と同じ。ステレオでは
//!   (L+R)/2 で一致）。
//! - リサンプルは自前の窓付き sinc（ffmpeg の swresample とは係数が違うため
//!   サンプル完全一致にはならない）。
//! - 先頭のプライミング（AAC のエンコーダ遅延）は `codec_params.delay` /
//!   `padding` に従って捨てる。

use std::collections::HashMap;
use std::fs::File;
use std::path::Path;

use cliptrim_core::learning::BaseSignals;
use cliptrim_core::time::TimeBase;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::audio::well_known::CODEC_ID_AAC;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};

use super::audio_frame;
use super::signals::{AudioFeatureExtractor, TrackFeatures};

/// 復号済みモノラル PCM（f32、-1.0〜1.0 目安）とそのサンプルレート。
pub struct DecodedMono {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

/// `path` の `audio_ordinal` 番目の音声トラック（AAC）をモノラル f32 へ復号する。
/// AAC 以外・トラックなし・壊れた入力は `MediaError::Tool`。
pub fn decode_aac_to_mono(
    path: &str,
    audio_ordinal: usize,
    cancel: &CancelToken,
) -> MediaResult<DecodedMono> {
    let file = File::open(path).map_err(|error| {
        MediaError::tool(format!("音声を読み出せませんでした: {path}（{error}）"))
    })?;
    let source = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    hint.with_extension(
        Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("mp4"),
    );

    let mut reader = symphonia::default::get_probe()
        .probe(
            &hint,
            source,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|error| {
            MediaError::tool(format!("コンテナを読めませんでした: {path}（{error}）"))
        })?;

    let (track_id, codec_params, delay, padding) = {
        let audio_tracks: Vec<_> = reader
            .tracks()
            .iter()
            .filter(|t| t.codec_params.as_ref().and_then(|p| p.audio()).is_some())
            .collect();
        let Some(track) = audio_tracks.get(audio_ordinal) else {
            return Err(MediaError::tool(format!(
                "{audio_ordinal} 番目の音声トラックがありません: {path}"
            )));
        };
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .filter(|a| a.codec == CODEC_ID_AAC)
            .ok_or_else(|| {
                MediaError::tool(format!(
                    "{audio_ordinal} 番目の音声トラックは AAC ではありません: {path}"
                ))
            })?
            .clone();
        (
            track.id,
            params,
            track.delay.unwrap_or(0) as usize,
            track.padding.unwrap_or(0) as usize,
        )
    };

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&codec_params, &AudioDecoderOptions::default())
        .map_err(|error| {
            MediaError::tool(format!("AAC デコーダーを作れませんでした（{error}）"))
        })?;

    let mut interleaved: Vec<f32> = Vec::new();
    let mut channels = 0usize;
    let mut sample_rate = 0u32;

    loop {
        cancel.check()?;
        let packet = match reader.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::ResetRequired) => {
                // トラック中間でのリセット（レア）。デコーダーを作り直して続行する。
                decoder = symphonia::default::get_codecs()
                    .make_audio_decoder(&codec_params, &AudioDecoderOptions::default())
                    .map_err(|e| {
                        MediaError::tool(format!("AAC デコーダーを作れませんでした（{e}）"))
                    })?;
                continue;
            }
            Err(error) => {
                return Err(MediaError::tool(format!(
                    "パケットを読めませんでした: {path}（{error}）"
                )));
            }
        };
        if packet.track_id != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => continue,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(_) => break,
        };

        let frame_channels = decoded.spec().channels().count();
        if frame_channels == 0 {
            continue;
        }
        if channels == 0 {
            channels = frame_channels;
            sample_rate = decoded.spec().rate();
        }
        if frame_channels != channels {
            // 途中でチャンネル構成が変わる素材は扱わない（実素材は一定）。
            break;
        }

        let mut block: Vec<f32> = Vec::new();
        decoded.copy_to_vec_interleaved(&mut block);
        interleaved.append(&mut block);
    }

    if channels == 0 || interleaved.is_empty() {
        return Err(MediaError::tool(format!(
            "音声サンプルを復号できませんでした: {path}"
        )));
    }

    // プライミング（エンコーダ遅延）と末尾のパディングを捨てる。
    let head = delay.saturating_mul(channels).min(interleaved.len());
    let tail = padding
        .saturating_mul(channels)
        .min(interleaved.len() - head);
    let usable = &interleaved[head..interleaved.len() - tail];

    let mono = downmix_to_mono(usable, channels);
    Ok(DecodedMono {
        samples: mono,
        sample_rate,
    })
}

/// チャンネル平均でモノラルへ（ffmpeg `-ac 1` のステレオ→モノラル (L+R)/2 と同じ）。
/// sample_table で音声サンプルの位置だけを狙い読みする高速版。
/// symphonia のストリーミング読み取りは映像を含む全パケットの実データを
/// 読み進めるため、音声だけが欲しい用途ではファイル全量（数 GB）を読んでいた。
/// こちらは音声サンプル（数 MB）だけを読む。出力は `decode_aac_to_mono` と
/// ビット一致する（同じデコーダに同じバイト列を同じ順で食わせるため）。
pub fn decode_aac_to_mono_fast(
    path: &str,
    audio_ordinal: usize,
    cancel: &CancelToken,
) -> MediaResult<DecodedMono> {
    use crate::export::sample_table;

    // コンテナの probe は codec params と delay/padding のためだけに使う
    // （moov の構造読み取りだけでパケット実データは読まない）。
    let file = File::open(path).map_err(|error| {
        MediaError::tool(format!("ファイルを開けませんでした: {path}（{error}）"))
    })?;
    let source = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp4");
    let reader = symphonia::default::get_probe()
        .probe(
            &hint,
            source,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|error| {
            MediaError::tool(format!("コンテナを読めませんでした: {path}（{error}）"))
        })?;
    let (codec_params, delay, padding) = {
        let audio_tracks: Vec<_> = reader
            .tracks()
            .iter()
            .filter(|t| t.codec_params.as_ref().and_then(|p| p.audio()).is_some())
            .collect();
        let Some(track) = audio_tracks.get(audio_ordinal) else {
            return Err(MediaError::tool(format!(
                "{audio_ordinal} 番目の音声トラックがありません: {path}"
            )));
        };
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .filter(|a| a.codec == CODEC_ID_AAC)
            .ok_or_else(|| {
                MediaError::tool(format!(
                    "{audio_ordinal} 番目の音声トラックは AAC ではありません: {path}"
                ))
            })?
            .clone();
        (
            params,
            track.delay.unwrap_or(0) as usize,
            track.padding.unwrap_or(0) as usize,
        )
    };
    drop(reader);

    // sample_table から音声トラックのサンプル位置を引く。
    let table = sample_table::try_read(path)
        .ok_or_else(|| MediaError::tool(format!("sample_table を読めませんでした: {path}")))?;
    let audios = table.audio_tracks();
    let Some(track) = audios.get(audio_ordinal) else {
        return Err(MediaError::tool(format!(
            "{audio_ordinal} 番目の音声トラックが sample_table にありません: {path}"
        )));
    };
    let track = track.clone();

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&codec_params, &AudioDecoderOptions::default())
        .map_err(|error| {
            MediaError::tool(format!("AAC デコーダーを作れませんでした（{error}）"))
        })?;

    let mut file = File::open(path).map_err(|error| {
        MediaError::tool(format!("ファイルを開けませんでした: {path}（{error}）"))
    })?;
    use std::io::{Read, Seek, SeekFrom};
    let mut interleaved: Vec<f32> = Vec::new();
    let mut channels = 0usize;
    let mut sample_rate = 0u32;
    let mut buffer: Vec<u8> = Vec::new();
    let count = track.sample_count();
    // 予想出力量を先に確保して伸長コピーを避ける（1024 サンプル/フレーム・2ch 想定、上限付き）。
    const MAX_PREALLOC_SAMPLES: usize = 48_000 * 2 * 600;
    interleaved.reserve(count.saturating_mul(2048).min(MAX_PREALLOC_SAMPLES));

    for ordinal in 0..count {
        if ordinal % 256 == 0 {
            cancel.check()?;
        }
        let sample = track.sample_at(ordinal);
        if sample.size <= 0 {
            continue;
        }
        buffer.resize(sample.size as usize, 0);
        file.seek(SeekFrom::Start(sample.position as u64))
            .map_err(|error| {
                MediaError::tool(format!("シークに失敗しました: {path}（{error}）"))
            })?;
        file.read_exact(&mut buffer).map_err(|error| {
            MediaError::tool(format!("読み取りに失敗しました: {path}（{error}）"))
        })?;

        let packet = symphonia::core::packet::Packet::new(
            0,
            symphonia::core::units::Timestamp::new(sample.pts),
            symphonia::core::units::Duration::new(sample.duration.max(0) as u64),
            buffer.clone().into_boxed_slice(),
        );
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => continue,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(_) => break,
        };

        let frame_channels = decoded.spec().channels().count();
        if frame_channels == 0 {
            continue;
        }
        if channels == 0 {
            channels = frame_channels;
            sample_rate = decoded.spec().rate();
        }
        if frame_channels != channels {
            return Err(MediaError::tool(format!(
                "音声チャンネル数が途中で変化しました: {path}"
            )));
        }
        let frame_len = decoded.frames() * frame_channels;
        let offset = interleaved.len();
        interleaved.resize(offset + frame_len, 0.0);
        decoded.copy_to_slice_interleaved(&mut interleaved[offset..]);
    }

    if channels == 0 || interleaved.is_empty() {
        return Err(MediaError::tool(format!(
            "音声サンプルを復号できませんでした: {path}"
        )));
    }

    // プライミング（エンコーダ遅延）と末尾のパディングを捨てる。
    let head = delay.saturating_mul(channels).min(interleaved.len());
    let tail = padding
        .saturating_mul(channels)
        .min(interleaved.len() - head);
    let usable = &interleaved[head..interleaved.len() - tail];

    let mono = downmix_to_mono(usable, channels);
    Ok(DecodedMono {
        samples: mono,
        sample_rate,
    })
}

fn downmix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    let scale = 1.0 / channels as f32;
    interleaved
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() * scale)
        .collect()
}

/// モノラル f32 を `out_rate` の s16le バイト列へ（リサンプル + 量子化）。
pub fn to_s16_mono(samples: &[f32], in_rate: u32, out_rate: u32) -> Vec<u8> {
    let resampled = if in_rate == out_rate {
        samples.to_vec()
    } else {
        resample_sinc(samples, in_rate, out_rate)
    };
    let mut bytes = Vec::with_capacity(resampled.len() * 2);
    for &sample in &resampled {
        let quantized = (f64::from(sample) * 32768.0)
            .round()
            .clamp(-32768.0, 32767.0) as i16;
        bytes.extend_from_slice(&quantized.to_le_bytes());
    }
    bytes
}

/// 復号済みモノラルの直近 1 件のキャッシュ。波形（8 kHz）と音声特徴（16 kHz）は
/// 同じファイルを短い間隔で別々に復号するが、復号は入力レートで 1 回で済み
/// リサンプルだけが消費者ごとに違う。復号は全体コストの大半を占めるため、
/// 入力レートの復号結果を 1 件だけ覚えておく。
/// メモリは 48 kHz 5 分で約 57 MB になるため、長い入力（30M サンプル超）は
/// 覚えない（従来どおり消費者ごとに復号するだけで、退化はしない）。
static DECODE_CACHE: std::sync::Mutex<Option<(DecodeKey, std::sync::Arc<DecodedMono>)>> =
    std::sync::Mutex::new(None);

const DECODE_CACHE_MAX_SAMPLES: usize = 30_000_000;

#[derive(PartialEq)]
struct DecodeKey {
    path: String,
    ordinal: usize,
    len: u64,
    modified: Option<std::time::SystemTime>,
}

fn decode_key(path: &str, ordinal: usize) -> DecodeKey {
    let meta = std::fs::metadata(path).ok();
    DecodeKey {
        path: path.to_string(),
        ordinal,
        len: meta.as_ref().map(|m| m.len()).unwrap_or(0),
        modified: meta.and_then(|m| m.modified().ok()),
    }
}

/// 入力レートのモノラル復号をキャッシュ経由で返す。中止した結果は覚えない。
fn decode_source_cached(
    path: &str,
    audio_ordinal: usize,
    cancel: &CancelToken,
) -> MediaResult<std::sync::Arc<DecodedMono>> {
    let key = decode_key(path, audio_ordinal);
    {
        let cache = DECODE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((k, v)) = cache.as_ref()
            && *k == key
        {
            return Ok(v.clone());
        }
    }
    // 狙い読みの高速経路を優先する（出力はビット一致。実測 3.4 倍速）。
    // MP4 以外のコンテナなど sample_table の前提が合わない入力では
    // ストリーミング経路に戻す。中止はフォールバックせずそのまま返す。
    let decoded = match decode_aac_to_mono_fast(path, audio_ordinal, cancel) {
        Ok(decoded) => decoded,
        Err(error) if error.is_cancelled() => return Err(error),
        Err(_) => decode_aac_to_mono(path, audio_ordinal, cancel)?,
    };
    let decoded = std::sync::Arc::new(decoded);
    if decoded.samples.len() <= DECODE_CACHE_MAX_SAMPLES {
        *DECODE_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, decoded.clone()));
    }
    Ok(decoded)
}

/// `path` の `audio_ordinal` 番目の音声トラックを s16le モノラル `out_rate` Hz へ。
/// ffmpeg の `-map 0:a:{n} -ac 1 -ar {rate} -f s16le -` に相当するネイティブ経路。
pub fn decode_to_s16_mono(
    path: &str,
    audio_ordinal: usize,
    out_rate: u32,
    cancel: &CancelToken,
) -> MediaResult<Vec<u8>> {
    let decoded = decode_source_cached(path, audio_ordinal, cancel)?;
    Ok(to_s16_mono(&decoded.samples, decoded.sample_rate, out_rate))
}

/// 窓付き sinc による任意比リサンプル（モノラル）。
/// 出力サンプルごとに係数を正規化して DC ゲインを 1 に保つ。
/// swresample とは係数が違うため、サンプル完全一致にはならない（許容誤差は実測で記録）。
fn resample_sinc(input: &[f32], in_rate: u32, out_rate: u32) -> Vec<f32> {
    if input.is_empty() || in_rate == 0 || out_rate == 0 {
        return Vec::new();
    }
    // 入力サンプルあたりの出力 1 サンプル分の幅。
    let step = in_rate as f64 / out_rate as f64;
    // 折り返しを防ぐカットオフ（小さいほうのナイキストの少し内側）。
    let cutoff = (0.5f64).min(0.5 / step) * 0.9;
    // フィルタ半径。サイドローブが十分に減衰する長さ（8 波）。
    let half_width = ((8.0 / (2.0 * cutoff)).ceil() as usize).max(8);

    let out_len = ((input.len() as f64) / step) as usize;
    let mut output = Vec::with_capacity(out_len);

    // 48 kHz → 16 kHz / 8 kHz のように整数比で間引く場合、各出力サンプルの
    // 係数列はまったく同じになる。係数（窓付き sinc）の sin/cos 計算は復号より
    // 高くつくため、この場合だけ先に 1 列だけ計算する。係数を乗せる順序と
    // 加算順は元のループと同じなので、出力値は変わらない。
    if in_rate.is_multiple_of(out_rate) {
        let width = 2 * half_width + 1;
        let coefficients: Vec<f64> = (0..width)
            .map(|index| windowed_sinc(index as f64 - half_width as f64, cutoff, half_width))
            .collect();
        // 1 出力サンプル分。入力は読み取りだけ・出力位置は互いに素なので
        // 並列化の単位になる。係数を乗せる順序は並列でも同じ（ビット一致）。
        let compute_one = |n: usize| -> f32 {
            let center = n as f64 * step;
            let mut first = (center - half_width as f64).ceil() as isize;
            let mut sum = 0.0f64;
            let mut weight = 0.0f64;
            for coefficient in &coefficients {
                if first < 0 || first >= input.len() as isize {
                    first += 1;
                    continue;
                }
                sum += f64::from(input[first as usize]) * *coefficient;
                weight += *coefficient;
                first += 1;
            }
            let value = if weight.abs() > f64::EPSILON {
                sum / weight
            } else {
                0.0
            };
            value as f32
        };
        // 出力が十分あるときだけ行分割で並列化する。
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(8);
        if out_len < 100_000 || workers <= 1 {
            let mut output = Vec::with_capacity(out_len);
            for n in 0..out_len {
                output.push(compute_one(n));
            }
            return output;
        }
        let mut output = vec![0.0f32; out_len];
        let chunk_len = out_len.div_ceil(workers);
        let input_ref = &input;
        std::thread::scope(|scope| {
            for (chunk_index, chunk) in output.chunks_mut(chunk_len).enumerate() {
                let compute_one = &compute_one;
                let _ = input_ref;
                scope.spawn(move || {
                    let start = chunk_index * chunk_len;
                    for (offset, cell) in chunk.iter_mut().enumerate() {
                        *cell = compute_one(start + offset);
                    }
                });
            }
        });
        return output;
    }

    for n in 0..out_len {
        let center = n as f64 * step;
        let first = (center - half_width as f64).ceil() as isize;
        let last = (center + half_width as f64).floor() as isize;
        let mut sum = 0.0f64;
        let mut weight = 0.0f64;
        for i in first..=last {
            if i < 0 || i >= input.len() as isize {
                continue;
            }
            let t = i as f64 - center;
            let coefficient = windowed_sinc(t, cutoff, half_width);
            sum += f64::from(input[i as usize]) * coefficient;
            weight += coefficient;
        }
        let value = if weight.abs() > f64::EPSILON {
            sum / weight
        } else {
            0.0
        };
        output.push(value as f32);
    }
    output
}

/// `t`（入力サンプル単位）の窓付き sinc。カットオフは入力レートに対する
/// 正規化周波数（0.5 = ナイキスト）。窓は Blackman。
fn windowed_sinc(t: f64, cutoff: f64, half_width: usize) -> f64 {
    let x = 2.0 * cutoff * t;
    let sinc = if x.abs() < 1e-9 {
        1.0
    } else {
        (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
    };
    let u = t / half_width as f64; // -1..1
    let window = 0.42
        + 0.5 * (std::f64::consts::PI * u).cos()
        + 0.08 * (2.0 * std::f64::consts::PI * u).cos();
    2.0 * cutoff * sinc * window.max(0.0)
}

/// symphonia で AAC を復号して音声特徴を作る実装（ffmpeg 経路の代替）。
/// `AudioFeatureExtractor` と同じ出力形を返す。
pub struct SymphoniaAudioFeatureExtractor;

impl SymphoniaAudioFeatureExtractor {
    pub fn new() -> Self {
        Self
    }
}

impl Default for SymphoniaAudioFeatureExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioFeatureExtractor for SymphoniaAudioFeatureExtractor {
    fn extract(
        &self,
        path: &str,
        audio_stream_indices: &[i32],
        audio_time_bases: &HashMap<i32, TimeBase>,
        video_time_base: TimeBase,
        cancel: &CancelToken,
    ) -> MediaResult<Vec<TrackFeatures>> {
        if path.trim().is_empty() || audio_stream_indices.is_empty() || !Path::new(path).is_file() {
            return Ok(Vec::new());
        }

        let mut results = Vec::new();
        let limit = audio_stream_indices
            .len()
            .min(BaseSignals::MAXIMUM_AUDIO_TRACKS);
        for (ordinal, &stream_index) in audio_stream_indices.iter().enumerate().take(limit) {
            cancel.check()?;
            match extract_track(
                path,
                ordinal,
                stream_index,
                audio_time_bases.get(&stream_index).copied(),
                video_time_base,
                cancel,
            ) {
                Ok(Some(features)) => results.push(features),
                Ok(None) => {}
                Err(error) if error.is_cancelled() => return Err(error),
                Err(_) => {}
            }
        }
        Ok(results)
    }
}

fn extract_track(
    path: &str,
    audio_ordinal: usize,
    stream_index: i32,
    audio_time_base: Option<TimeBase>,
    video_time_base: TimeBase,
    cancel: &CancelToken,
) -> MediaResult<Option<TrackFeatures>> {
    let pcm = decode_to_s16_mono(path, audio_ordinal, audio_frame::SAMPLE_RATE, cancel)?;
    super::signals::track_features_from_pcm(&pcm, stream_index, audio_time_base, video_time_base)
}

#[cfg(test)]
mod tests {
    use super::{resample_sinc, windowed_sinc};

    fn resample_sinc_reference(input: &[f32], in_rate: u32, out_rate: u32) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        let step = in_rate as f64 / out_rate as f64;
        let cutoff = (0.5f64).min(0.5 / step) * 0.9;
        let half_width = ((8.0 / (2.0 * cutoff)).ceil() as usize).max(8);
        let out_len = ((input.len() as f64) / step) as usize;
        let mut output = Vec::with_capacity(out_len);
        for n in 0..out_len {
            let center = n as f64 * step;
            let first = (center - half_width as f64).ceil() as isize;
            let last = (center + half_width as f64).floor() as isize;
            let mut sum = 0.0f64;
            let mut weight = 0.0f64;
            for i in first..=last {
                if i < 0 || i >= input.len() as isize {
                    continue;
                }
                let t = i as f64 - center;
                let coefficient = windowed_sinc(t, cutoff, half_width);
                sum += f64::from(input[i as usize]) * coefficient;
                weight += coefficient;
            }
            output.push(
                (if weight.abs() > f64::EPSILON {
                    sum / weight
                } else {
                    0.0
                }) as f32,
            );
        }
        output
    }

    #[test]
    fn integer_ratio_resample_matches_reference_bitwise() {
        let input: Vec<f32> = (0..20_000)
            .map(|i| ((i * 37 % 1000) as f32 - 500.0) / 500.0)
            .collect();
        for out_rate in [8_000, 16_000] {
            let expected = resample_sinc_reference(&input, 48_000, out_rate);
            let actual = resample_sinc(&input, 48_000, out_rate);
            assert_eq!(expected.len(), actual.len());
            for (index, (&expected, &actual)) in expected.iter().zip(&actual).enumerate() {
                assert_eq!(
                    expected.to_bits(),
                    actual.to_bits(),
                    "rate={out_rate} index={index}"
                );
            }
        }
    }
}
