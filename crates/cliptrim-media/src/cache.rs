//! 索引のディスクキャッシュ（C# `ClipTrim.Media.Cache.MediaIndexCache`）。
//! technical-spec §5「同一内容と分かる場合にだけ索引を再利用する」・§10。
//!
//! 置き場所は `%LOCALAPPDATA%\ClipTrim\cache\index`（環境変数 `CLIPTRIM_DATA_DIR` があれば
//! その下の `cache\index`）。鍵は「ボリューム通し番号＋ファイル ID＋サイズ＋更新時刻＋
//! ffprobe の実体＋スキーマ版」で、1つでも変われば別ファイルになる。壊れたファイル・
//! スキーマ不一致・形式不一致はすべて「無い」と同じ扱い（例外にしない）。
//! 64bit 整数は JSON 文字列として保存する（technical-spec §4）。
//! ファイル形式は C# と同一で、C# が書いたキャッシュを読める（その逆も同じ）。

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use cliptrim_core::{PacketEntry, PacketIndex, PacketTrack, TimeBase};
use sha2::{Digest, Sha256};

use crate::datetime::format_round_trip_utc;
use crate::index::PacketIndexBuildResult;
use crate::probe::ProbeOutcome;
use crate::probe::fingerprint::hex_lower;
use crate::tools::full_path;
use crate::win32::Win32FileIdentity;

/// 索引キャッシュのキーに含める ffprobe の実体情報
/// （バージョン取得のプロセス起動を避けるため）。
#[derive(Debug, Clone)]
pub struct MediaToolIdentity {
    pub path: String,
    pub size: i64,
    pub last_write_utc_ticks: i64,
}

impl MediaToolIdentity {
    pub fn try_read(executable_path: Option<PathBuf>) -> Option<Self> {
        let path = executable_path?;
        let metadata = std::fs::metadata(&path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        let full = full_path(&path.to_string_lossy()).unwrap_or(path);
        let modified = metadata.modified().ok()?;
        let ticks = cliptrim_core::Timestamp::from_system_time(modified).utc_ticks();
        Some(Self {
            path: full.to_string_lossy().into_owned(),
            size: metadata.len() as i64,
            last_write_utc_ticks: ticks,
        })
    }
}

/// 索引のディスクキャッシュ。
pub struct MediaIndexCache {
    directory: PathBuf,
}

pub const PROBE_MAGIC: &str = "ClipTrimProbeCache";
pub const INDEX_MAGIC: &str = "ClipTrimIndexCache";
/// 保存形式の版。形式を変えたら上げる（古いファイルは読まれず作り直される）。
pub const PROBE_SCHEMA: i64 = 1;
pub const INDEX_SCHEMA: i64 = 2;
/// 1 エントリの上限。これを超える入力はキャッシュしない。
pub const MAXIMUM_ENTRY_BYTES: u64 = 64 * 1024 * 1024;

const KEY_LENGTH: usize = 32;

/// 索引ヘッダ部分のサイズ見積もり（バイト）。
const INDEX_HEADER_ESTIMATED_BYTES: u64 = 8 * 1024;
/// 1 パケットあたりの索引テキストの見積もり（バイト）。
const PACKET_CONTENT_ESTIMATED_BYTES_PER_PACKET: u64 = 32;
/// トラックごとの余剰（ヘッダ等）の見積もり（バイト）。
const PACKET_CONTENT_ESTIMATED_OVERHEAD_BYTES: u64 = 512;

impl MediaIndexCache {
    /// 保存先の既定ディレクトリー。環境変数 `CLIPTRIM_DATA_DIR` を尊重する。
    /// 作れない場合は None。
    pub fn resolve_default_directory() -> Option<PathBuf> {
        let root = std::env::var("CLIPTRIM_DATA_DIR").ok().and_then(|root| {
            if root.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(root))
            }
        });
        let root = root.or_else(|| {
            std::env::var("LOCALAPPDATA")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|local| PathBuf::from(local).join("ClipTrim"))
        })?;
        full_path(&root.join("cache").join("index").to_string_lossy()).ok()
    }

    /// 既定の場所でキャッシュを作る。場所を決められない場合は None。
    pub fn create_default(directory: Option<&str>) -> Option<Self> {
        let resolved = directory
            .filter(|d| !d.trim().is_empty())
            .map(PathBuf::from)
            .or_else(Self::resolve_default_directory)?;
        Some(Self {
            directory: resolved,
        })
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// キャッシュの鍵。内容が同一と確認できない限り一致しない。
    pub fn compute_key(
        identity: &Win32FileIdentity,
        tool: &MediaToolIdentity,
        schema: i64,
    ) -> String {
        let material = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            schema,
            identity.volume_serial,
            identity.file_id,
            identity.size,
            identity.last_write_utc_ticks,
            tool.path,
            tool.size,
            tool.last_write_utc_ticks
        );
        let digest = Sha256::digest(material.as_bytes());
        hex_lower(&digest)[..KEY_LENGTH].to_string()
    }

    fn probe_path(&self, key: &str) -> PathBuf {
        self.directory.join(format!("{key}.probe.json"))
    }

    fn index_path(&self, key: &str) -> PathBuf {
        self.directory.join(format!("{key}.index.json"))
    }

    /// 索引キャッシュのファイルがあるかだけを調べる。
    pub fn index_cache_exists(
        &self,
        identity: &Win32FileIdentity,
        tool: &MediaToolIdentity,
    ) -> bool {
        let key = Self::compute_key(identity, tool, INDEX_SCHEMA);
        self.index_path(&key).is_file()
    }

    /// probe の結果を読む。読めない・内容が違う場合は None と理由。
    /// 戻り値は（キャッシュ済みの ffprobe JSON 文書, ffprobe のバージョン文字列）。
    pub fn try_read_probe(
        &self,
        identity: &Win32FileIdentity,
        tool: &MediaToolIdentity,
    ) -> (Option<(String, String)>, Option<String>) {
        let key = Self::compute_key(identity, tool, PROBE_SCHEMA);
        let path = self.probe_path(&key);
        if !path.is_file() {
            return (None, Some("probe キャッシュがありません".to_string()));
        }
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => return (None, Some("probe キャッシュを読めません".to_string())),
        };

        match parse_probe_cache(&bytes, &key, identity, tool) {
            Ok(result) => (Some(result), None),
            Err(reason) => (None, Some(reason)),
        }
    }

    /// probe の結果を保存する。失敗しても例外にしない。
    pub fn try_write_probe(
        &self,
        identity: &Win32FileIdentity,
        tool: &MediaToolIdentity,
        document_json: &str,
        tool_name: &str,
        tool_version: &str,
        log: Option<&(dyn Fn(&str) + Send)>,
    ) {
        let result = (|| -> Result<(), String> {
            let key = Self::compute_key(identity, tool, PROBE_SCHEMA);
            let estimated = document_json.len() as u64 + 2048;
            if estimated > MAXIMUM_ENTRY_BYTES {
                return Ok(());
            }

            // document は生の JSON を埋め込む（再シリアライズしない）。
            let mut buffer = String::with_capacity(estimated as usize);
            buffer.push_str("{\"magic\":\"");
            buffer.push_str(PROBE_MAGIC);
            buffer.push_str("\",\"schema\":");
            buffer.push_str(&PROBE_SCHEMA.to_string());
            buffer.push_str(",\"key\":\"");
            buffer.push_str(&key);
            buffer.push_str("\",\"identity\":");
            write_identity(&mut buffer, identity);
            buffer.push_str(",\"tool\":");
            write_tool(&mut buffer, tool, tool_name, tool_version);
            buffer.push_str(",\"capturedAtUtc\":\"");
            buffer.push_str(&format_round_trip_utc(
                cliptrim_core::Timestamp::now().utc_ticks(),
            ));
            buffer.push_str("\",\"document\":");
            buffer.push_str(document_json);
            buffer.push('}');

            write_atomically(&self.probe_path(&key), buffer.as_bytes())
        })();

        if let Err(message) = result
            && let Some(log) = log
        {
            log(&format!("probe キャッシュを保存できません: {message}"));
        }
    }

    /// 索引を読み、`PacketIndexBuildResult` を復元する。1つでも不一致なら None と理由。
    pub fn try_read_index(
        &self,
        identity: &Win32FileIdentity,
        tool: &MediaToolIdentity,
        probe: &ProbeOutcome,
    ) -> (Option<PacketIndexBuildResult>, Option<String>) {
        let key = Self::compute_key(identity, tool, INDEX_SCHEMA);
        let path = self.index_path(&key);
        if !path.is_file() {
            return (None, Some("索引キャッシュがありません".to_string()));
        }
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => return (None, Some("索引キャッシュを読めません".to_string())),
        };

        match parse_index_cache(&bytes, &key, identity, tool, probe) {
            Ok(result) => (Some(result), None),
            Err(reason) => (None, Some(reason)),
        }
    }

    /// 索引を保存する。書き込み失敗は例外にしない（キャッシュは再生成できる）。
    pub fn try_write_index(
        &self,
        identity: &Win32FileIdentity,
        tool: &MediaToolIdentity,
        build: &PacketIndexBuildResult,
        log: Option<&(dyn Fn(&str) + Send)>,
    ) {
        let result = (|| -> Result<(), String> {
            let key = Self::compute_key(identity, tool, INDEX_SCHEMA);

            // 書き込み前にサイズを見積もる。上限を超える索引はキャッシュしない。
            let mut estimated = INDEX_HEADER_ESTIMATED_BYTES;
            for track in build.index.iter_tracks() {
                estimated += track.count() as u64 * PACKET_CONTENT_ESTIMATED_BYTES_PER_PACKET
                    + PACKET_CONTENT_ESTIMATED_OVERHEAD_BYTES;
            }
            if estimated > MAXIMUM_ENTRY_BYTES {
                if let Some(log) = log {
                    log("索引キャッシュ: サイズ上限を超えるため保存しません");
                }
                return Ok(());
            }

            let mut buffer = String::with_capacity(estimated as usize);
            buffer.push_str("{\"magic\":\"");
            buffer.push_str(INDEX_MAGIC);
            buffer.push_str("\",\"schema\":");
            buffer.push_str(&INDEX_SCHEMA.to_string());
            buffer.push_str(",\"indexVersion\":");
            buffer.push_str(&PacketIndex::CURRENT_VERSION.to_string());
            buffer.push_str(",\"key\":\"");
            buffer.push_str(&key);
            buffer.push_str("\",\"identity\":");
            write_identity(&mut buffer, identity);
            buffer.push_str(",\"tool\":");
            write_tool(
                &mut buffer,
                tool,
                &build.probe.result.tool_name,
                &build.probe.result.tool_version,
            );
            buffer.push_str(",\"movieTimeBase\":{\"numerator\":\"");
            buffer.push_str(&build.index.movie_time_base().numerator().to_string());
            buffer.push_str("\",\"denominator\":\"");
            buffer.push_str(&build.index.movie_time_base().denominator().to_string());
            buffer.push_str("\"},\"videoEndPts\":\"");
            buffer.push_str(&build.index.video().end_pts().to_string());
            buffer.push_str("\",\"safeBoundaryPts\":\"");
            buffer.push_str(
                &build
                    .index
                    .safe_boundary_pts()
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            );
            buffer.push_str("\",\"firstVideoPacketIsKey\":");
            buffer.push_str(if build.first_video_packet_is_key {
                "true"
            } else {
                "false"
            });
            buffer.push_str(",\"headFrameBoundaryFallback\":");
            buffer.push_str(if build.head_frame_boundary_fallback {
                "true"
            } else {
                "false"
            });
            buffer.push_str(",\"packetsRead\":\"");
            buffer.push_str(&build.packets_read.to_string());
            buffer.push_str("\",\"payloadBytes\":\"");
            buffer.push_str(&build.packet_payload_bytes.to_string());
            buffer.push_str("\",\"nonMonotonicDts\":\"");
            buffer.push_str(&build.non_monotonic_dts_packets.to_string());
            buffer.push_str("\",\"unknownStreamPackets\":\"");
            buffer.push_str(&build.unknown_stream_packets.to_string());
            buffer.push_str("\",\"diagnostics\":[");
            for (i, diagnostic) in build.diagnostics.iter().enumerate() {
                if i > 0 {
                    buffer.push(',');
                }
                push_json_string(&mut buffer, diagnostic);
            }
            buffer.push_str("],\"streams\":[");
            for (i, track) in build.index.iter_tracks().enumerate() {
                if i > 0 {
                    buffer.push(',');
                }
                buffer.push_str("{\"index\":\"");
                buffer.push_str(&track.descriptor().index.to_string());
                buffer.push_str("\",\"count\":\"");
                buffer.push_str(&track.count().to_string());
                buffer.push_str("\",\"packets\":\"");
                write_packet_content(&mut buffer, track);
                buffer.push_str("\"}");
            }
            buffer.push_str("]}");

            if buffer.len() as u64 > MAXIMUM_ENTRY_BYTES {
                return Ok(());
            }
            write_atomically(&self.index_path(&key), buffer.as_bytes())
        })();

        if let Err(message) = result
            && let Some(log) = log
        {
            log(&format!("索引キャッシュを保存できません: {message}"));
        }
    }
}

// ---- 保存側ヘルパー ----

fn write_identity(buffer: &mut String, identity: &Win32FileIdentity) {
    buffer.push_str("{\"volumeSerial\":\"");
    buffer.push_str(&identity.volume_serial);
    buffer.push_str("\",\"fileId\":\"");
    buffer.push_str(&identity.file_id);
    buffer.push_str("\",\"size\":\"");
    buffer.push_str(&identity.size.to_string());
    buffer.push_str("\",\"lastWriteUtcTicks\":\"");
    buffer.push_str(&identity.last_write_utc_ticks.to_string());
    buffer.push_str("\"}");
}

fn write_tool(buffer: &mut String, tool: &MediaToolIdentity, name: &str, version: &str) {
    buffer.push_str("{\"name\":");
    push_json_string(buffer, name);
    buffer.push_str(",\"version\":");
    push_json_string(buffer, version);
    buffer.push_str(",\"path\":");
    push_json_string(buffer, &tool.path);
    buffer.push_str(",\"size\":\"");
    buffer.push_str(&tool.size.to_string());
    buffer.push_str("\",\"lastWriteUtcTicks\":\"");
    buffer.push_str(&tool.last_write_utc_ticks.to_string());
    buffer.push_str("\"}");
}

/// 1 パケット 1 区切り（`;`）、6 列: pts,dts,duration,pos,size,flags。
/// パケットごとの一時 String を作らず、キャッシュ本文へ直接書く。
fn write_packet_content(buffer: &mut String, track: &PacketTrack) {
    for (i, packet) in track.packets().iter().enumerate() {
        if i > 0 {
            buffer.push(';');
        }
        write!(
            buffer,
            "{},{},{},{},{},{}",
            packet.pts, packet.dts, packet.duration, packet.file_offset, packet.size, packet.flags
        )
        .expect("String への書き込みは失敗しない");
    }
}

fn push_json_string(buffer: &mut String, value: &str) {
    let encoded = serde_json::to_string(value).expect("json string");
    buffer.push_str(&encoded);
}

fn write_atomically(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    }
    let temp_path = path.with_file_name(format!(
        "{}.tmp-{}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        uuid_like()
    ));
    let write_result = (|| -> Result<(), String> {
        std::fs::write(&temp_path, content).map_err(|e| e.to_string())?;
        rename_overwrite(&temp_path, path).map_err(|e| e.to_string())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    write_result
}

/// `.tmp-` 用のランダムな 16 進数（GUID の "N" 形式に相当）。
fn uuid_like() -> String {
    let mut bytes = [0u8; 16];
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut state = seed ^ (std::process::id() as u64) << 32 ^ 0x9E37_79B9_7F4A_7C15;
    for chunk in bytes.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        chunk.copy_from_slice(&state.to_le_bytes());
    }
    hex_lower(&bytes)
}

#[cfg(windows)]
fn rename_overwrite(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};
    let from_wide: Vec<u16> = from
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let to_wide: Vec<u16> = to
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let ok = unsafe {
        MoveFileExW(
            from_wide.as_ptr(),
            to_wide.as_ptr(),
            MOVEFILE_REPLACE_EXISTING,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn rename_overwrite(from: &Path, to: &Path) -> std::io::Result<()> {
    let _ = std::fs::remove_file(to);
    std::fs::rename(from, to)
}

// ---- 読み取り側 ----

/// 数値・文字列のどちらでも i64 を読む（C# `TryReadInt64`）。
fn json_i64(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(n) => n.as_i64(),
        serde_json::Value::String(s) => s.parse::<i64>().ok(),
        _ => None,
    }
}

fn json_str<'a>(value: &'a serde_json::Value, name: &str) -> Option<&'a str> {
    value.get(name).and_then(|v| v.as_str())
}

/// probe キャッシュを解析し、(document JSON, tool version) を返す。
fn parse_probe_cache(
    bytes: &[u8],
    key: &str,
    identity: &Win32FileIdentity,
    tool: &MediaToolIdentity,
) -> Result<(String, String), String> {
    let root: serde_json::Value =
        serde_json::from_slice(cliptrim_core::serde_util::strip_utf8_bom_bytes(bytes))
            .map_err(|_| "probe キャッシュの形式が不正です".to_string())?;
    if !root.is_object() {
        return Err("probe キャッシュの先頭が JSON オブジェクトではありません".to_string());
    }

    if json_str(&root, "magic") != Some(PROBE_MAGIC) {
        return Err("probe キャッシュのスキーマが一致しません".to_string());
    }
    if root.get("schema").and_then(json_i64) != Some(PROBE_SCHEMA) {
        return Err("probe キャッシュのスキーマが一致しません".to_string());
    }
    if json_str(&root, "key") != Some(key) {
        return Err("probe キャッシュの対象が一致しません".to_string());
    }
    if !read_identity_matches(root.get("identity"), identity) {
        return Err("probe キャッシュの対象が一致しません".to_string());
    }
    let (tool_version, tool_matches) = read_tool(root.get("tool"), tool);
    if !tool_matches {
        return Err("probe キャッシュの対象が一致しません".to_string());
    }

    let document = root.get("document");
    let Some(document) = document.filter(|d| d.is_object()) else {
        return Err("probe キャッシュに document がありません".to_string());
    };
    let document_json = serde_json::to_string(document)
        .map_err(|_| "probe キャッシュの document が読めません".to_string())?;
    Ok((document_json, tool_version))
}

fn read_identity_matches(value: Option<&serde_json::Value>, identity: &Win32FileIdentity) -> bool {
    let Some(object) = value.filter(|v| v.is_object()) else {
        return false;
    };
    let volume_serial = json_str(object, "volumeSerial").unwrap_or_default();
    let file_id = json_str(object, "fileId").unwrap_or_default();
    let size = object.get("size").and_then(json_i64);
    let ticks = object.get("lastWriteUtcTicks").and_then(json_i64);
    size == Some(identity.size)
        && ticks == Some(identity.last_write_utc_ticks)
        && volume_serial.eq_ignore_ascii_case(&identity.volume_serial)
        && file_id.eq_ignore_ascii_case(&identity.file_id)
}

/// tool ブロックを読んで (version, 一致したか) を返す。
fn read_tool(value: Option<&serde_json::Value>, tool: &MediaToolIdentity) -> (String, bool) {
    let Some(object) = value.filter(|v| v.is_object()) else {
        return (String::new(), false);
    };
    let path = json_str(object, "path").unwrap_or_default();
    let version = json_str(object, "version").unwrap_or_default().to_string();
    let size = object.get("size").and_then(json_i64);
    let ticks = object.get("lastWriteUtcTicks").and_then(json_i64);
    let matches = size == Some(tool.size)
        && ticks == Some(tool.last_write_utc_ticks)
        && path.eq_ignore_ascii_case(&tool.path);
    (version, matches)
}

/// 索引キャッシュを解析して復元する。検査は C# `TryParseIndex` と同じ順・同じ条件。
fn parse_index_cache(
    bytes: &[u8],
    key: &str,
    identity: &Win32FileIdentity,
    tool: &MediaToolIdentity,
    probe: &ProbeOutcome,
) -> Result<PacketIndexBuildResult, String> {
    let root: serde_json::Value =
        serde_json::from_slice(cliptrim_core::serde_util::strip_utf8_bom_bytes(bytes))
            .map_err(|_| "索引キャッシュの形式が不正です".to_string())?;
    if !root.is_object() {
        return Err("索引キャッシュの形式が不正です".to_string());
    }
    if json_str(&root, "magic") != Some(INDEX_MAGIC) {
        return Err("索引キャッシュのスキーマが一致しません".to_string());
    }
    if root.get("schema").and_then(json_i64) != Some(INDEX_SCHEMA) {
        return Err("索引キャッシュのスキーマが一致しません".to_string());
    }
    if root.get("indexVersion").and_then(json_i64) != Some(i64::from(PacketIndex::CURRENT_VERSION))
    {
        return Err("索引キャッシュのスキーマが一致しません".to_string());
    }
    if json_str(&root, "key") != Some(key) {
        return Err("索引キャッシュの対象が一致しません".to_string());
    }
    if !read_identity_matches(root.get("identity"), identity) {
        return Err("索引キャッシュの対象が一致しません".to_string());
    }
    let (_, tool_matches) = read_tool(root.get("tool"), tool);
    if !tool_matches {
        return Err("索引キャッシュの対象が一致しません".to_string());
    }

    let Some(movie_time_base) = read_time_base(root.get("movieTimeBase")) else {
        return Err("索引キャッシュの形式が不正です".to_string());
    };
    if movie_time_base != probe.result.movie_time_base {
        return Err("索引キャッシュの対象が一致しません".to_string());
    }

    let Some(boundaries) = root
        .get("safeBoundaryPts")
        .and_then(|v| v.as_str())
        .map(parse_long_list)
    else {
        return Err("索引キャッシュの形式が不正です".to_string());
    };

    let first_video_packet_is_key = root
        .get("firstVideoPacketIsKey")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let head_fallback = root
        .get("headFrameBoundaryFallback")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let packets_read = root
        .get("packetsRead")
        .and_then(json_i64)
        .ok_or_else(|| "索引キャッシュの形式が不正です".to_string())?;
    let payload_bytes = root
        .get("payloadBytes")
        .and_then(json_i64)
        .ok_or_else(|| "索引キャッシュの形式が不正です".to_string())?;
    let non_monotonic_dts = root
        .get("nonMonotonicDts")
        .and_then(json_i64)
        .ok_or_else(|| "索引キャッシュの形式が不正です".to_string())?;
    let unknown_stream_packets = root
        .get("unknownStreamPackets")
        .and_then(json_i64)
        .ok_or_else(|| "索引キャッシュの形式が不正です".to_string())?;
    let diagnostics = root
        .get("diagnostics")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .ok_or_else(|| "索引キャッシュの形式が不正です".to_string())?;

    // streams
    let mut tracks: Vec<PacketTrack> = Vec::new();
    let mut stream_counts: std::collections::HashMap<i32, i32> = std::collections::HashMap::new();
    let Some(streams) = root.get("streams").and_then(|v| v.as_array()) else {
        return Err("索引キャッシュの形式が不正です".to_string());
    };
    for stream in streams {
        let index = stream
            .get("index")
            .and_then(json_i64)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| "索引キャッシュの形式が不正です".to_string())?;
        let count = stream
            .get("count")
            .and_then(json_i64)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| "索引キャッシュの形式が不正です".to_string())?;
        if index < 0 || count < 0 {
            return Err("索引キャッシュの形式が不正です".to_string());
        }
        let Some(packets) = stream
            .get("packets")
            .and_then(|v| v.as_str())
            .map(|content| parse_packets(content, count))
        else {
            return Err("索引キャッシュの形式が不正です".to_string());
        };
        let packets = packets.map_err(|e| e.to_string())?;
        if packets.len() != count as usize {
            return Err("索引キャッシュの形式が不正です".to_string());
        }
        let Some(descriptor) = probe
            .result
            .streams
            .iter()
            .find(|d| d.index == index)
            .cloned()
        else {
            return Err("索引キャッシュの形式が不正です".to_string());
        };
        stream_counts.insert(index, count);
        tracks.push(PacketTrack::new(descriptor, packets));
    }

    if tracks.is_empty() {
        return Err("索引キャッシュの対象が一致しません".to_string());
    }

    // 映像の提示終端が保存値と一致することを確認する。
    let Some(video) = tracks.iter().find(|t| t.descriptor().is_video()) else {
        return Err("索引キャッシュの対象が一致しません".to_string());
    };
    let video_end_pts = root
        .get("videoEndPts")
        .and_then(json_i64)
        .ok_or_else(|| "索引キャッシュの形式が不正です".to_string())?;
    if video_end_pts != video.end_pts() {
        return Err("索引キャッシュの対象が一致しません".to_string());
    }

    // 境界の並びを検査する（昇順・重複なし）。
    let mut previous = i64::MIN;
    for &boundary in &boundaries {
        if boundary <= previous {
            return Err("索引キャッシュの形式が不正です".to_string());
        }
        previous = boundary;
    }

    for (&stream_index, &expected) in &stream_counts {
        let track = tracks.iter().find(|t| t.descriptor().index == stream_index);
        if track.map(|t| t.count() as i32) != Some(expected) {
            return Err("索引キャッシュの対象が一致しません".to_string());
        }
    }

    let index = PacketIndex::new(
        probe.result.identity.clone(),
        tracks,
        boundaries,
        movie_time_base,
    )
    .map_err(|_| "索引キャッシュの形式が不正です".to_string())?;

    Ok(PacketIndexBuildResult {
        index,
        probe: probe.clone(),
        elapsed: std::time::Duration::ZERO,
        packets_read: i32::try_from(packets_read)
            .map_err(|_| "索引キャッシュの形式が不正です".to_string())?,
        packet_payload_bytes: payload_bytes,
        non_monotonic_dts_packets: i32::try_from(non_monotonic_dts)
            .map_err(|_| "索引キャッシュの形式が不正です".to_string())?,
        unknown_stream_packets: i32::try_from(unknown_stream_packets)
            .map_err(|_| "索引キャッシュの形式が不正です".to_string())?,
        first_video_packet_is_key,
        head_frame_boundary_fallback: head_fallback,
        diagnostics,
        from_cache: false,
        from_disk_cache: true,
    })
}

fn read_time_base(value: Option<&serde_json::Value>) -> Option<TimeBase> {
    let object = value.filter(|v| v.is_object())?;
    let numerator = object.get("numerator").and_then(json_i64)?;
    let denominator = object.get("denominator").and_then(json_i64)?;
    if denominator == 0 {
        return None;
    }
    Some(TimeBase::new_unchecked(numerator, denominator))
}

fn parse_long_list(content: &str) -> Vec<i64> {
    let mut values = Vec::new();
    for item in content.split(',') {
        if item.is_empty() {
            continue;
        }
        if let Ok(value) = item.parse::<i64>() {
            values.push(value);
        }
    }
    values
}

/// 1 パケット 1 区切り（`;`）、6 列: pts,dts,duration,pos,size,flags。
fn parse_packets(content: &str, expected_count: i32) -> Result<Vec<PacketEntry>, String> {
    let mut packets = Vec::with_capacity(if expected_count > 0 {
        expected_count as usize
    } else {
        4096
    });
    let mut ordinal = 0i32;
    for line in content.split(';') {
        if line.is_empty() {
            continue;
        }
        let mut values = [0i64; 6];
        let mut field = 0usize;
        let mut start = 0usize;
        let bytes = line.as_bytes();
        for i in 0..=bytes.len() {
            if i != bytes.len() && bytes[i] != b',' {
                continue;
            }
            if field >= 6 {
                break;
            }
            values[field] = line[start..i]
                .parse::<i64>()
                .map_err(|_| "索引キャッシュのパケット列が不正です".to_string())?;
            field += 1;
            start = i + 1;
        }
        if field != 6 {
            return Err("索引キャッシュのパケット列が不正です".to_string());
        }

        packets.push(PacketEntry {
            ordinal,
            pts: values[0],
            dts: values[1],
            duration: values[2],
            file_offset: values[3],
            size: i32::try_from(values[4])
                .map_err(|_| "索引キャッシュのパケット列が不正です".to_string())?,
            flags: values[5] as u8,
        });
        ordinal += 1;
    }
    Ok(packets)
}
