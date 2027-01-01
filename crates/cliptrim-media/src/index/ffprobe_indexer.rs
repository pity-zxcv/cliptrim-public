//! ffprobe のパケット一覧から `PacketIndex` を構築する
//! （C# `ClipTrim.Media.Index.FfprobePacketIndexer`）。
//!
//! - 標準出力を逐次解析し、一覧全体を文字列として保持しない
//! - 既定は CSV（`-of csv=p=0`）。JSON 経路は比較試験用に残す
//! - 大きな入力では `-read_intervals` 分割の並行取得を試し、併合検査
//!   （位置重複・DTS 単調・nb_frames 一致）に落ちたら単一パスへ戻す
//! - 安全境界は「映像の K フラグ付きパケットの PTS」の候補集合
//! - K が1つも無い場合は先頭パケットを表示用フォールバック境界にし
//!   `head_frame_boundary_fallback` を立てる（適格性判定で Blocking）

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use cliptrim_core::{IndexProgress, PacketEntry, PacketFlags, PacketIndex, PacketTrack};

use crate::cache::MediaIndexCache;
use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::index::PacketIndexBuildResult;
use crate::index::csv_reader::PacketCsvStreamReader;
use crate::index::json_reader::parse_packets_json;
use crate::index::packet::{PacketDraft, PacketIndexFormat};
use crate::native::indexer::keyframe_is_random_access;
use crate::native::mp4::{first_sample_entry, handler_type, read_header};
use crate::probe::ProbeOutcome;
use crate::probe::document::FfprobeDocument;
use crate::probe::ffprobe::{FfprobeProbe, map_stream, resolve_input_path};
use crate::process::{self, ProcessPriority};
use crate::tools::MediaTool;
use crate::win32::{self, Win32FileIdentity};

/// パケット取得の読み取り単位。
const READ_CHUNK_SIZE: usize = 256 * 1024;
const PROGRESS_INTERVAL_PACKETS: i32 = 2048;
const PROGRESS_INTERVAL_TIME: Duration = Duration::from_millis(100);
/// パケットから取り出す列。CSV 出力の列順の根拠になるので変えない。
const PACKET_FIELDS: &str = "packet=stream_index,pts,dts,duration,size,pos,flags";
/// メモリー内に保持する索引の最大件数。
const MAXIMUM_CACHED_INDEXES: usize = 4;
const DEFAULT_PARALLEL_PARTITIONS: i32 = 4;
const DEFAULT_PARALLEL_MINIMUM_BYTES: i64 = 8 * 1024 * 1024;
const DEFAULT_PARALLEL_MINIMUM_SECONDS: f64 = 5.0;
/// ストリームごとの初期容量。
const INITIAL_PACKET_CAPACITY: usize = 4096;

/// キャッシュのヒット・ミスを記録する先の型（C# `Action<string>? CacheLog`）。
pub type CacheLog = Option<Box<dyn Fn(&str) + Send>>;

/// 索引のメモリー内再利用に使う実体照合エントリ。
struct CacheEntry {
    identity: Win32FileIdentity,
    result: PacketIndexBuildResult,
}

type ProbeJoin<'scope> = std::thread::ScopedJoinHandle<'scope, MediaResult<ProbeOutcome>>;

/// まだ join していなければ probe スレッドの結果を取る。
fn take_probe<'scope>(
    handle: &mut Option<ProbeJoin<'scope>>,
    done: &mut Option<ProbeOutcome>,
) -> MediaResult<ProbeOutcome> {
    if let Some(outcome) = done.take() {
        return Ok(outcome);
    }
    handle
        .take()
        .expect("probe handle already used")
        .join()
        .expect("probe thread panicked")
}

/// ffprobe による索引構築（`PacketIndexer` 相当の実装）。
/// probe と索引で同じ `MediaToolLocator` を共有する（probe 側に保持）。
pub struct FfprobePacketIndexer {
    probe: FfprobeProbe,
    timeout: Duration,
    cache: Mutex<HashMap<String, CacheEntry>>,
    /// パケット一覧の取得形式。既定は CSV。
    pub output_format: PacketIndexFormat,
    /// パケット取得を何分割して並行実行するか。1 で単一パス。既定は 4。
    pub parallel_partitions: i32,
    /// 並行取得を使う最小ファイルサイズ。
    pub parallel_minimum_bytes: i64,
    /// 並行取得を使う最小の長さ（秒）。
    pub parallel_minimum_seconds: f64,
    /// 索引のディスクキャッシュを使うか。既定は有効。
    pub enable_disk_cache: bool,
    /// 索引ディスクキャッシュの置き場所。None なら既定の場所。
    pub disk_cache_directory: Option<String>,
    /// キャッシュのヒット・ミスを記録する先（ログ用）。
    pub cache_log: Mutex<CacheLog>,
    /// 同一内容の索引をメモリー内で再利用するか。既定は有効。
    pub enable_in_memory_reuse: bool,
}

impl FfprobePacketIndexer {
    /// C# `FfprobePacketIndexer(locator, probe, timeout)` 相当。
    /// 同じロケーターを共有するには `FfprobeProbe::new(Some(locator))` で作った
    /// probe を渡す（索引側は probe のロケーターを使う）。
    pub fn new(probe: Option<FfprobeProbe>, timeout: Option<Duration>) -> Self {
        Self {
            probe: probe.unwrap_or_else(|| FfprobeProbe::new(None)),
            timeout: timeout.unwrap_or_else(|| Duration::from_secs(600)),
            cache: Mutex::new(HashMap::new()),
            output_format: PacketIndexFormat::Csv,
            parallel_partitions: DEFAULT_PARALLEL_PARTITIONS,
            parallel_minimum_bytes: DEFAULT_PARALLEL_MINIMUM_BYTES,
            parallel_minimum_seconds: DEFAULT_PARALLEL_MINIMUM_SECONDS,
            enable_disk_cache: true,
            disk_cache_directory: None,
            cache_log: Mutex::new(None),
            enable_in_memory_reuse: true,
        }
    }

    /// 既定構成。
    pub fn create_default() -> Self {
        Self::new(None, None)
    }

    pub fn probe(&self) -> &FfprobeProbe {
        &self.probe
    }

    pub fn uncached(mut self) -> Self {
        self.enable_disk_cache = false;
        self.enable_in_memory_reuse = false;
        self
    }

    fn log(&self, message: &str) {
        if let Some(log) = self.cache_log.lock().expect("cache log").as_ref() {
            log(message);
        }
    }

    /// `cache_log` を `Option<&dyn Fn(&str)>` として取り出して `f` を実行する。
    fn with_log<R>(&self, f: impl FnOnce(Option<&(dyn Fn(&str) + Send)>) -> R) -> R {
        let guard = self.cache_log.lock().expect("cache log");
        f(guard.as_deref())
    }

    /// 保持している索引を捨てる。
    pub fn clear_cache(&self) {
        self.cache.lock().expect("index cache").clear();
    }

    /// `BuildAsync` 相当。結果の索引だけを返す。
    pub fn build(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<PacketIndex> {
        Ok(self.build_detailed(path, progress)?.index)
    }

    /// `BuildValidatedAsync` 相当。
    pub fn build_validated(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<cliptrim_core::PacketIndexBuildOutcome> {
        let result = self.build_detailed(path, progress)?;
        let eligibility = result.eligibility();
        Ok(cliptrim_core::PacketIndexBuildOutcome {
            index: result.index,
            eligibility,
        })
    }

    /// `BuildDetailedAsync` 相当。索引と、判定に使った事実を返す。
    pub fn build_detailed(
        &self,
        path: &str,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
    ) -> MediaResult<PacketIndexBuildResult> {
        if path.trim().is_empty() {
            return Err(MediaError::input("パスが空です"));
        }
        let full_path = resolve_input_path(path)?;

        let stopwatch = Instant::now();

        // 外部プロセスを起動する前に、同一内容の索引を再利用できないか確かめる。
        if self.enable_in_memory_reuse
            && let Some(mut reused) = self.try_reuse(&full_path)
        {
            reused.from_cache = true;
            reused.elapsed = stopwatch.elapsed();
            return Ok(reused);
        }

        let total_bytes = std::fs::metadata(&full_path).map_err(MediaError::Io)?.len() as i64;

        // ディスクキャッシュの鍵に使う情報。ffprobe のバージョン取得（プロセス起動）は避け、
        // 実行ファイルの実体（パス・サイズ・更新時刻）で同一性を見る。
        let disk_cache = self
            .enable_disk_cache
            .then(|| MediaIndexCache::create_default(self.disk_cache_directory.as_deref()))
            .flatten();
        let tool_identity = disk_cache.as_ref().and_then(|_| self.probe.tool_identity());
        let file_identity = disk_cache
            .as_ref()
            .and(tool_identity.as_ref())
            .and_then(|_| win32::try_read(&full_path));

        std::thread::scope(|scope| {
            // ヘッダー解析（probe）とパケット取得は同じ入力に対する独立した読み取りなので、
            // probe を別スレッドで進めて待ち時間を重ねる。
            let mut probe_handle: Option<ProbeJoin> =
                Some(scope.spawn(|| self.probe.probe_document(&full_path)));
            let mut probe_done: Option<ProbeOutcome> = None;

            // 同じ内容・同じ ffprobe の実体であれば、前回作った索引をそのまま使う。
            // キャッシュファイルが無いと分かっている場合は probe の完了を待たない
            // （パケット取得のプロセス起動を先に進め、待ち時間を重ねられる）。
            if let (Some(cache), Some(tool), Some(file)) = (
                disk_cache.as_ref(),
                tool_identity.as_ref(),
                file_identity.as_ref(),
            ) {
                if cache.index_cache_exists(file, tool) {
                    let cached_probe = take_probe(&mut probe_handle, &mut probe_done)?;
                    let (cached, reason) = cache.try_read_index(file, tool, &cached_probe);
                    if let Some(mut cached_result) = cached {
                        cached_result.elapsed = stopwatch.elapsed();
                        self.log(&format!(
                            "索引キャッシュ: ヒット（{} パケット、{:.1} ms）",
                            cached_result.packets_read,
                            stopwatch.elapsed().as_secs_f64() * 1000.0
                        ));
                        self.remember(&full_path, cached_result.clone());
                        return Ok(cached_result);
                    }

                    self.log(&format!(
                        "索引キャッシュ: ミス（{}）",
                        reason.unwrap_or_else(|| "内容が一致しません".to_string())
                    ));
                    // probe は済んでいるので、作り直しの経路ではその結果を使い回す。
                    probe_done = Some(cached_probe);
                } else {
                    self.log("索引キャッシュ: ミス（索引キャッシュがありません）");
                }
            }

            let tool = self.probe.resolve_ffprobe()?;

            // 大きな入力では時間範囲を分割した並行取得を先に試す。検査に通らなければ単一パスで作り直す。
            if self.output_format == PacketIndexFormat::Csv
                && self.parallel_partitions > 1
                && total_bytes >= self.parallel_minimum_bytes
            {
                let probe_outcome = take_probe(&mut probe_handle, &mut probe_done)?;
                if let Some(parallel) = self.try_build_parallel(
                    &full_path,
                    total_bytes,
                    &tool,
                    &probe_outcome,
                    progress,
                    &stopwatch,
                )? {
                    self.remember(&full_path, parallel.clone());
                    if let (Some(cache), Some(tool_id), Some(file_id)) = (
                        disk_cache.as_ref(),
                        tool_identity.as_ref(),
                        file_identity.as_ref(),
                    ) {
                        self.with_log(|log| {
                            cache.try_write_index(file_id, tool_id, &parallel, log)
                        });
                    }
                    return Ok(parallel);
                }
                probe_done = Some(probe_outcome);
            }

            let use_csv = self.output_format == PacketIndexFormat::Csv;
            let fields = PACKET_FIELDS.to_string();
            let mut arguments = vec![
                "-hide_banner".to_string(),
                "-v".to_string(),
                "error".to_string(),
                "-show_packets".to_string(),
                "-show_entries".to_string(),
                fields,
                "-of".to_string(),
                if use_csv {
                    "csv=p=0".to_string()
                } else {
                    "json".to_string()
                },
            ];
            arguments.push(full_path.clone());

            // パケット取得のプロセスを先に起動し、probe の完了をその裏で待つ。
            let mut command = process::create_command(&tool.executable_path, &arguments)?;
            let mut child = process::start_process(&mut command)?;
            process::try_set_priority(&child, ProcessPriority::BelowNormal);
            process::attach_kill_on_close_job(&child);
            let stderr_task = process::spawn_reader(child.stderr.take().expect("stderr piped"));

            let single_pass = (|| -> MediaResult<(PacketIndexBuildResult, ProbeOutcome)> {
                let probe_outcome = take_probe(&mut probe_handle, &mut probe_done)?;
                let mut accumulator =
                    PacketAccumulator::new(total_bytes, progress, &probe_outcome.document);

                if use_csv {
                    let mut parser = PacketCsvStreamReader::new();
                    let mut stdout = child.stdout.take().expect("stdout piped");
                    loop {
                        let read = {
                            let memory = parser.get_write_memory(READ_CHUNK_SIZE);
                            stdout
                                .read(&mut memory[..READ_CHUNK_SIZE])
                                .map_err(MediaError::Io)?
                        };
                        let is_final = read == 0;
                        if !is_final {
                            parser.advance(read);
                        }
                        let mut on_packet = |draft: PacketDraft| accumulator.add(draft);
                        parser.parse(is_final, &mut on_packet)?;
                        if is_final {
                            break;
                        }
                    }
                } else {
                    // JSON 経路は比較試験用。終端まで読んでから一括解析する。
                    let mut buffer = Vec::new();
                    let mut stdout = child.stdout.take().expect("stdout piped");
                    stdout.read_to_end(&mut buffer).map_err(MediaError::Io)?;
                    let text = String::from_utf8_lossy(&buffer);
                    for draft in parse_packets_json(&text)? {
                        accumulator.add(draft);
                    }
                }

                process::wait_or_kill(
                    &mut child,
                    &tool.executable_path,
                    self.timeout,
                    CancelToken::none(),
                )?;
                let standard_error = stderr_task.recv().unwrap_or_default();
                let exit_code = process::exit_code(&mut child).unwrap_or(-1);
                if exit_code != 0 {
                    return Err(MediaError::tool_with_stderr(
                        format!(
                            "パケット索引を作れませんでした（終了コード {exit_code}）: {full_path}"
                        ),
                        standard_error,
                    ));
                }

                accumulator.report_final();
                let result = accumulator.create_result(&probe_outcome, stopwatch.elapsed())?;
                Ok((result, probe_outcome))
            })();

            if single_pass.is_err() {
                process::kill(&mut child);
            }
            let (mut result, probe_outcome) = single_pass?;
            result.elapsed = stopwatch.elapsed();
            self.remember(&full_path, result.clone());

            if let (Some(cache), Some(tool_id), Some(file_id)) = (
                disk_cache.as_ref(),
                tool_identity.as_ref(),
                file_identity.as_ref(),
            ) {
                self.with_log(|log| cache.try_write_index(file_id, tool_id, &result, log));
                if !probe_outcome.raw_json.is_empty() {
                    // probe 側がキャッシュを書いていない構成でも、次回起動で probe を丸ごと省ける
                    // ようにここでも保存しておく。
                    self.with_log(|log| {
                        cache.try_write_probe(
                            file_id,
                            tool_id,
                            &probe_outcome.raw_json,
                            &probe_outcome.result.tool_name,
                            &probe_outcome.result.tool_version,
                            log,
                        )
                    });
                }
            }

            Ok(result)
        })
    }

    /// 時間範囲を分割した並行取得。検査に通れば結果を返し、少しでも想定外なら None。
    fn try_build_parallel(
        &self,
        full_path: &str,
        total_bytes: i64,
        tool: &MediaTool,
        probe_outcome: &ProbeOutcome,
        progress: Option<&(dyn Fn(IndexProgress) + Sync)>,
        stopwatch: &Instant,
    ) -> MediaResult<Option<PacketIndexBuildResult>> {
        let Some(duration_seconds) =
            try_parse_seconds(probe_outcome.document.format.duration.as_deref())
        else {
            return Ok(None);
        };
        if duration_seconds < self.parallel_minimum_seconds {
            return Ok(None);
        }

        let partitions = self.parallel_partitions.clamp(2, 16);
        let mut estimated_packets = 0i64;
        for stream in &probe_outcome.document.streams {
            estimated_packets += stream.frame_count.unwrap_or(0).clamp(0, 4_000_000);
        }

        let mut accumulator =
            PacketAccumulator::new(total_bytes, progress, &probe_outcome.document);
        let per_partition = ((estimated_packets / i64::from(partitions)) + 1024).max(1024) as usize;

        let collected = std::thread::scope(|scope| -> MediaResult<Option<Vec<MergedPacket>>> {
            let handles: Vec<_> = (0..partitions)
                .map(|index| {
                    let from_seconds = duration_seconds * f64::from(index) / f64::from(partitions);
                    let interval = if index == partitions - 1 {
                        format!("{}%", format_seconds(from_seconds))
                    } else if index == 0 {
                        // 先頭の区間は開始を書かない。0 秒から読むと AAC priming のように
                        // 負の PTS を持つ先頭パケットが落ちるため。
                        format!(
                            "%{}",
                            format_seconds(duration_seconds / f64::from(partitions))
                        )
                    } else {
                        format!(
                            "{}%{}",
                            format_seconds(from_seconds),
                            format_seconds(
                                duration_seconds * f64::from(index + 1) / f64::from(partitions)
                            )
                        )
                    };

                    let executable_path = tool.executable_path.clone();
                    let path_owned = full_path.to_string();
                    let timeout = self.timeout;
                    scope.spawn(move || {
                        read_partition(
                            &executable_path,
                            &path_owned,
                            &interval,
                            per_partition,
                            timeout,
                        )
                    })
                })
                .collect::<Vec<_>>();

            let mut all = Vec::with_capacity((estimated_packets.max(1024) + 1024) as usize);
            for handle in handles {
                match handle.join().expect("partition thread") {
                    Ok(Some(packets)) => all.extend(packets),
                    Ok(None) => return Ok(None),
                    Err(MediaError::Tool(_)) => return Ok(None),
                    Err(error) => return Err(error),
                }
            }
            Ok(Some(all))
        });
        let Some(mut all) = collected? else {
            return Ok(None);
        };

        let partitions_packets = all.len() as i64;
        let payload_bytes = all.iter().map(|p| i64::from(p.size)).sum::<i64>();
        accumulator.report_progress(partitions_packets as i32, payload_bytes);

        if !try_merge_partitions(&mut all, &probe_outcome.document, &mut accumulator) {
            return Ok(None);
        }

        accumulator.report_final();
        accumulator
            .create_result(probe_outcome, stopwatch.elapsed())
            .map(Some)
    }

    /// メモリー内の索引を実体照合して再利用する（C# `TryReuse`）。
    fn try_reuse(&self, full_path: &str) -> Option<PacketIndexBuildResult> {
        let stored_identity = {
            let cache = self.cache.lock().expect("index cache");
            cache.get(full_path).map(|entry| entry.identity.clone())
        }?;
        let identity = win32::try_read(full_path)?;
        if !stored_identity.matches(&identity) {
            return None;
        }
        self.cache
            .lock()
            .expect("index cache")
            .get(full_path)
            .map(|entry| entry.result.clone())
    }

    fn remember(&self, full_path: &str, result: PacketIndexBuildResult) {
        let Some(identity) = win32::try_read(full_path) else {
            return;
        };
        let mut cache = self.cache.lock().expect("index cache");
        if cache.len() >= MAXIMUM_CACHED_INDEXES {
            cache.clear();
        }
        cache.insert(full_path.to_string(), CacheEntry { identity, result });
    }
}

/// 1 分割分の ffprobe を走らせ、パケット生値を読む。失敗（終了コード非 0 など）は None。
fn read_partition(
    executable_path: &str,
    full_path: &str,
    interval: &str,
    capacity: usize,
    timeout: Duration,
) -> MediaResult<Option<Vec<MergedPacket>>> {
    let fields = PACKET_FIELDS.to_string();
    let interval = interval.to_string();
    let arguments = vec![
        "-hide_banner".to_string(),
        "-v".to_string(),
        "error".to_string(),
        "-show_packets".to_string(),
        "-show_entries".to_string(),
        fields,
        "-of".to_string(),
        "csv=p=0".to_string(),
        "-read_intervals".to_string(),
        interval,
        full_path.to_string(),
    ];

    let mut command = process::create_command(executable_path, &arguments)?;
    let mut child = process::start_process(&mut command)?;
    process::try_set_priority(&child, ProcessPriority::BelowNormal);
    process::attach_kill_on_close_job(&child);
    let stderr_task = process::spawn_reader(child.stderr.take().expect("stderr piped"));

    let mut packets = Vec::with_capacity(capacity);
    let mut parser = PacketCsvStreamReader::new();
    let run = (|| -> MediaResult<()> {
        let mut stdout = child.stdout.take().expect("stdout piped");
        loop {
            let read = {
                let memory = parser.get_write_memory(READ_CHUNK_SIZE);
                stdout
                    .read(&mut memory[..READ_CHUNK_SIZE])
                    .map_err(MediaError::Io)?
            };
            let is_final = read == 0;
            if !is_final {
                parser.advance(read);
            }
            let mut on_packet = |draft: PacketDraft| packets.push(MergedPacket::from_draft(&draft));
            parser.parse(is_final, &mut on_packet)?;
            if is_final {
                break;
            }
        }
        process::wait_or_kill(&mut child, executable_path, timeout, CancelToken::none())
    })();

    if let Err(error) = run {
        process::kill(&mut child);
        if matches!(error, MediaError::Tool(_)) {
            return Ok(None);
        }
        return Err(error);
    }

    let _ = stderr_task.recv();
    if process::exit_code(&mut child).unwrap_or(-1) != 0 {
        return Ok(None);
    }

    Ok(Some(packets))
}

/// 並行取得の併合に使う、位置を含むパケット生値（C# `MergedPacket`）。
#[derive(Debug, Clone, Copy)]
struct MergedPacket {
    stream_index: i32,
    pts: i64,
    dts: i64,
    duration: i64,
    position: i64,
    size: i32,
    flags: PacketFlags,
}

impl MergedPacket {
    fn from_draft(draft: &PacketDraft) -> Self {
        Self {
            stream_index: if draft.has_stream_index {
                draft.stream_index
            } else {
                -1
            },
            pts: draft.pts.unwrap_or(0),
            dts: draft.dts.unwrap_or(0),
            duration: draft.duration.unwrap_or(0),
            position: draft.position.unwrap_or(-1),
            size: draft.size.unwrap_or(0).clamp(0, i64::from(i32::MAX)) as i32,
            flags: draft.flags,
        }
    }

    fn to_draft(self) -> PacketDraft {
        PacketDraft {
            stream_index: self.stream_index,
            has_stream_index: self.stream_index >= 0,
            pts: Some(self.pts),
            dts: Some(self.dts),
            duration: Some(self.duration),
            position: Some(self.position),
            size: Some(i64::from(self.size)),
            flags: self.flags,
        }
    }

    fn same_content(&self, other: &MergedPacket) -> bool {
        self.stream_index == other.stream_index
            && self.pts == other.pts
            && self.dts == other.dts
            && self.duration == other.duration
            && self.position == other.position
            && self.size == other.size
            && self.flags == other.flags
    }
}

/// 分割取得した生値を位置順に併合しながら accumulator へ渡す（C# `TryMergePartitions`）。
/// 検査: 全パケットが pos を持つ・同一 (stream,pos) は内容一致・
/// 位置順で DTS が逆行しない・nb_frames と件数一致。1つでも違えば false。
fn try_merge_partitions(
    all: &mut [MergedPacket],
    document: &FfprobeDocument,
    accumulator: &mut PacketAccumulator,
) -> bool {
    // 分割の境界では前後の区間が同じパケットを読む（ffprobe は開始時刻の直前キーフレームから読む）。
    // (stream, pos) で一意にし、位置順に並べれば demux 順（= DTS 順）に一致する。
    all.sort_by(|left, right| {
        left.stream_index
            .cmp(&right.stream_index)
            .then(left.position.cmp(&right.position))
    });

    let mut counts: HashMap<i32, i32> = HashMap::new();
    let mut last_dts: HashMap<i32, i64> = HashMap::new();
    let mut previous: Option<MergedPacket> = None;
    for &packet in all.iter() {
        if packet.position < 0 {
            return false;
        }
        if let Some(prior) = previous
            && prior.stream_index == packet.stream_index
            && prior.position == packet.position
        {
            if !prior.same_content(&packet) {
                return false;
            }
            continue;
        }

        previous = Some(packet);
        if let Some(&dts) = last_dts.get(&packet.stream_index)
            && packet.dts < dts
        {
            return false;
        }
        last_dts.insert(packet.stream_index, packet.dts);
        *counts.entry(packet.stream_index).or_insert(0) += 1;
        accumulator.add(packet.to_draft());
    }

    for stream in &document.streams {
        let Some(frame_count) = stream.frame_count else {
            continue;
        };
        if frame_count <= 0 {
            continue;
        }
        let actual = counts.get(&stream.index).copied().unwrap_or(0);
        if i64::from(actual) != frame_count {
            return false;
        }
    }

    !counts.is_empty()
}

/// C# "0.######" 相当。小数第6位まで、末尾の 0 と孤立した小数点を落とす。
fn format_seconds(seconds: f64) -> String {
    let text = format!("{seconds:.6}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn try_parse_seconds(text: Option<&str>) -> Option<f64> {
    let text = text?.trim();
    if text.is_empty() {
        return None;
    }
    let value: f64 = text.parse().ok()?;
    (value > 0.0).then_some(value)
}

/// パケットをストリーム別に積み上げ、索引と事実を組み立てる（C# `PacketAccumulator`）。
struct PacketAccumulator<'a> {
    total_bytes: i64,
    progress: Option<&'a (dyn Fn(IndexProgress) + Sync)>,
    tracks: HashMap<i32, Vec<PacketEntry>>,
    ordinals: HashMap<i32, i32>,
    diagnostics: Vec<String>,
    packets_read: i32,
    max_end_offset: i64,
    payload_bytes: i64,
    unknown_stream_packets: i32,
    non_monotonic_dts: i32,
    since_progress: i32,
    last_reported_packets: i32,
    last_reported_bytes: i64,
    progress_clock: Instant,
}

impl<'a> PacketAccumulator<'a> {
    fn new(
        total_bytes: i64,
        progress: Option<&'a (dyn Fn(IndexProgress) + Sync)>,
        document: &FfprobeDocument,
    ) -> Self {
        let mut tracks = HashMap::new();
        let mut ordinals = HashMap::new();
        // nb_frames が分かっているストリームは最初から必要な容量を確保する
        // （Vec の倍々拡張を避ける）。
        for stream in &document.streams {
            if let Some(frame_count) = stream.frame_count
                && frame_count > 0
                && frame_count <= 4_000_000
            {
                tracks.insert(stream.index, Vec::with_capacity(frame_count as usize));
                ordinals.insert(stream.index, 0);
            }
        }

        Self {
            total_bytes,
            progress,
            tracks,
            ordinals,
            diagnostics: Vec::new(),
            packets_read: 0,
            max_end_offset: 0,
            payload_bytes: 0,
            unknown_stream_packets: 0,
            non_monotonic_dts: 0,
            since_progress: 0,
            last_reported_packets: 0,
            last_reported_bytes: 0,
            progress_clock: Instant::now(),
        }
    }

    fn add(&mut self, draft: PacketDraft) {
        if !draft.has_stream_index {
            self.unknown_stream_packets += 1;
            return;
        }

        let ordinal = {
            let ordinal = self.ordinals.entry(draft.stream_index).or_insert(0);
            let value = *ordinal;
            *ordinal += 1;
            value
        };

        let size = draft.size.unwrap_or(0);
        let position = draft.position.unwrap_or(-1);
        let entry = PacketEntry {
            ordinal,
            pts: draft.pts.unwrap_or(0),
            dts: draft.dts.unwrap_or(0),
            duration: draft.duration.unwrap_or(0),
            file_offset: position,
            size: size.clamp(0, i64::from(i32::MAX)) as i32,
            flags: draft.flags.raw(),
        };

        let list = self
            .tracks
            .entry(draft.stream_index)
            .or_insert_with(|| Vec::with_capacity(INITIAL_PACKET_CAPACITY));
        if let Some(last) = list.last()
            && entry.dts < last.dts
        {
            self.non_monotonic_dts += 1;
        }
        list.push(entry);

        self.packets_read += 1;
        self.payload_bytes += size;
        if position >= 0 {
            self.max_end_offset = self.max_end_offset.max(position + size);
        }

        self.since_progress += 1;
        if self.since_progress >= PROGRESS_INTERVAL_PACKETS
            || self.progress_clock.elapsed() >= PROGRESS_INTERVAL_TIME
        {
            self.report();
        }
    }

    fn report_final(&mut self) {
        self.report();
    }

    fn report(&mut self) {
        self.since_progress = 0;
        self.progress_clock = Instant::now();
        self.report_progress(self.packets_read, self.max_end_offset);
    }

    /// 進捗を通知する。並行取得では区間ごとの実測値を渡すため、単調に増えるよう丸める
    /// （分割の重複分を含む値と、実際の読み取り末端が前後しても戻らないようにする）。
    fn report_progress(&mut self, packets_read: i32, bytes_read: i64) {
        let clamped_packets = packets_read.max(self.last_reported_packets);
        let clamped_bytes = bytes_read.max(self.last_reported_bytes);
        self.last_reported_packets = clamped_packets;
        self.last_reported_bytes = clamped_bytes;
        if let Some(progress) = self.progress {
            progress(IndexProgress {
                packets_read: clamped_packets,
                bytes_read: clamped_bytes.min(self.total_bytes),
                total_bytes: self.total_bytes,
            });
        }
    }

    /// 積み上げたパケットから索引と診断を組み立てる（C# `CreateResult`）。
    fn create_result(
        mut self,
        probe: &ProbeOutcome,
        elapsed: Duration,
    ) -> MediaResult<PacketIndexBuildResult> {
        let document = &probe.document;
        let mut tracks: Vec<PacketTrack> = Vec::new();
        for stream in &document.streams {
            let packets = match self.tracks.remove(&stream.index) {
                Some(packets) if !packets.is_empty() => packets,
                _ => {
                    self.diagnostics.push(format!(
                        "ストリーム {}（{}）にパケットがありません。索引から除外しました。",
                        stream.index, stream.codec_type
                    ));
                    continue;
                }
            };

            let descriptor = probe
                .result
                .streams
                .iter()
                .find(|s| s.index == stream.index)
                .cloned()
                .unwrap_or_else(|| map_stream(stream));
            tracks.push(PacketTrack::new(descriptor, packets));
        }

        for stream_index in self.tracks.keys() {
            if document.streams.iter().all(|s| s.index != *stream_index) {
                self.diagnostics.push(format!(
                    "ffprobe の streams に無いストリーム {stream_index} のパケットがありました。索引から除外しました。"
                ));
            }
        }

        let Some(video_track) = tracks.iter().find(|t| t.descriptor().is_video()) else {
            return Err(MediaError::input(
                "映像パケットが1件も取得できませんでした。",
            ));
        };

        // 安全境界の候補: 映像の K フラグ付きパケット。PTS 昇順・重複なしで持つ。
        // 適格な MP4 の HEVC / H.264 は ffprobe の K 印だけでは許可せず、サンプル実体の
        // NAL が IRAP / IDR であることを確認できたものだけを境界にする。
        // 非 MP4 や未対応タグなど既に probe で不適格な素材はハードエラーにせず、
        // 元の適格性理由（未対応コンテナー等）を上位へ伝えられるようにする。
        let checked_codec = probe
            .result
            .eligibility
            .is_supported
            .then(|| {
                tracks
                    .iter()
                    .find(|track| track.descriptor().is_video())
                    .and_then(|track| {
                        let codec = track.descriptor().codec_name.to_ascii_lowercase();
                        (codec == "hevc" || codec == "h264").then_some(codec)
                    })
            })
            .flatten();
        let mut boundaries = Vec::new();
        let mut seen = HashSet::new();
        let mut checked_first_key = None;
        if let Some(codec) = checked_codec {
            let path = std::path::Path::new(&probe.result.identity.canonical_path);
            let header = read_header(path).map_err(|error| {
                MediaError::input(format!("キーフレームの NAL を確認できません: {error}"))
            })?;
            let trak = header
                .moov
                .trak_boxes
                .iter()
                .find(|trak| {
                    handler_type(trak) == *b"vide"
                        && matches!(
                            first_sample_entry(trak),
                            Some(shiguredo_mp4::boxes::SampleEntry::Avc1(_)) if codec == "h264"
                        )
                        || handler_type(trak) == *b"vide"
                            && matches!(
                                first_sample_entry(trak),
                                Some(
                                    shiguredo_mp4::boxes::SampleEntry::Hev1(_)
                                        | shiguredo_mp4::boxes::SampleEntry::Hvc1(_)
                                ) if codec == "hevc"
                            )
                })
                .ok_or_else(|| MediaError::input("映像トラックのサンプル記述を確認できません。"))?;
            let mut file = std::fs::File::open(path).map_err(MediaError::Io)?;
            let mut first_is_random_access = false;
            for (index, packet) in video_track.packets().iter().enumerate() {
                if !packet.is_key() {
                    continue;
                }
                if packet.file_offset < 0 || packet.size < 0 {
                    return Err(MediaError::input(
                        "キーフレームの位置を取得できませんでした。",
                    ));
                }
                let offset = packet.file_offset as u64;
                let size = packet.size as u64;
                if offset
                    .checked_add(size)
                    .is_none_or(|end| end > header.file_size)
                {
                    return Err(MediaError::input(
                        "キーフレームの位置またはサイズがファイル範囲外です。",
                    ));
                }
                let mut data = vec![0u8; packet.size as usize];
                file.seek(SeekFrom::Start(offset)).map_err(MediaError::Io)?;
                file.read_exact(&mut data).map_err(|error| {
                    MediaError::input(format!(
                        "キーフレームの読み取りに失敗しました（書き込み中か切り詰め）: {error}"
                    ))
                })?;
                if keyframe_is_random_access(trak, &data)? {
                    if index == 0 {
                        first_is_random_access = true;
                    }
                    if seen.insert(packet.pts) {
                        boundaries.push(packet.pts);
                    }
                } else {
                    self.diagnostics.push(format!(
                        "PTS {} は ffprobe で K とされていますが、先頭の VCL NAL が IRAP / IDR ではありませんでした。境界から除外しました。",
                        packet.pts
                    ));
                }
            }
            checked_first_key = Some(first_is_random_access);
        } else {
            for packet in video_track.packets() {
                if !packet.is_key() {
                    continue;
                }
                if seen.insert(packet.pts) {
                    boundaries.push(packet.pts);
                }
            }
        }
        boundaries.sort();

        let first_video_packet_is_key =
            checked_first_key.unwrap_or_else(|| video_track.packets()[0].is_key());
        let mut head_fallback = false;
        if !first_video_packet_is_key {
            self.diagnostics.push(format!(
                "先頭の映像パケット（PTS {}）にキーフレームの印がありません。この位置からの独立復号は未確認です。",
                video_track.packets()[0].pts
            ));
        }

        if boundaries.is_empty() {
            // K フラグが1つも無い素材。UI が先頭に印を置けないため表示用のフォールバック境界を
            // 1つだけ置く。保存は適格性判定（index.safe_boundary.none / index.first_frame.not_key）
            // で Blocking になる。
            boundaries.push(video_track.packets()[0].pts);
            head_fallback = true;
            self.diagnostics.push(
                "K フラグ付きの映像パケットが無いため、先頭パケットを表示用の境界にした。保存は不可。"
                    .to_string(),
            );
        }

        if self.non_monotonic_dts > 0 {
            self.diagnostics.push(format!(
                "DTS が逆行するパケットが {} 件ありました。",
                self.non_monotonic_dts
            ));
        }

        if self.unknown_stream_packets > 0 {
            self.diagnostics.push(format!(
                "stream_index を持たないパケットが {} 件ありました。",
                self.unknown_stream_packets
            ));
        }

        let index = PacketIndex::new(
            probe.result.identity.clone(),
            tracks,
            boundaries,
            probe.result.movie_time_base,
        )
        .map_err(MediaError::Core)?;

        Ok(PacketIndexBuildResult {
            index,
            probe: probe.clone(),
            elapsed,
            packets_read: self.packets_read,
            packet_payload_bytes: self.payload_bytes,
            non_monotonic_dts_packets: self.non_monotonic_dts,
            unknown_stream_packets: self.unknown_stream_packets,
            first_video_packet_is_key,
            head_frame_boundary_fallback: head_fallback,
            diagnostics: self.diagnostics,
            from_cache: false,
            from_disk_cache: false,
        })
    }
}
