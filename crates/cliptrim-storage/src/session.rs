//! 編集状態の自動保存・復元（C# `SessionStore`、ui-spec §11）。
//!
//! 一時 JSON → flush → 置換で更新し、64bit 整数は文字列として保存する。
//! ファイル名は `sessions/{sha256(canonical full path) の小文字 hex}.json`。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};

use serde::{Deserialize, Serialize};
use sha2::Digest;

use cliptrim_core::ClipRangeSnapshot;
use cliptrim_core::editing::format_uuid_d;

use crate::atomic_json;
use crate::domain::EditingSessionState;
use crate::dotnet_time::{self, DateTimeOffset};
use crate::paths::ClipTrimPaths;
use crate::pathutil;

const CURRENT_SCHEMA_VERSION: i32 = 1;

/// 終了時の同期保存が、残っている自動保存の完了を待つ上限（C# `SaveNowDrainTimeout`）。
const SAVE_NOW_DRAIN_TIMEOUT_MS: u64 = 5000;

/// `save_async` の結果。呼び出し順に 1 本の鎖へつながれて書かれる。
pub struct SaveHandle {
    receiver: Receiver<io::Result<()>>,
}

impl SaveHandle {
    /// 書き込みが終わるまで待つ。
    pub fn wait(self) -> io::Result<()> {
        self.receiver.recv().unwrap_or_else(|_| {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "保存ワーカーが終了しました",
            ))
        })
    }
}

/// 編集状態の自動保存・復元（C# `SessionStore`）。
pub struct SessionStore {
    paths: ClipTrimPaths,
    /// 自動保存の書き込み順を保つ直列化（ワーカースレッドへのキュー）。
    save_queue: Mutex<Sender<SaveRequest>>,
}

struct SaveRequest {
    path: PathBuf,
    record: SessionFile,
    completion: Sender<io::Result<()>>,
}

impl SessionStore {
    pub fn new(paths: ClipTrimPaths) -> io::Result<Self> {
        fs::create_dir_all(paths.sessions_directory())?;
        let (tx, rx) = mpsc::channel::<SaveRequest>();
        std::thread::spawn(move || {
            while let Ok(request) = rx.recv() {
                let result = atomic_json::write(&request.path, &request.record);
                let _ = request.completion.send(result);
            }
        });
        Ok(Self {
            paths,
            save_queue: Mutex::new(tx),
        })
    }

    pub fn paths(&self) -> &ClipTrimPaths {
        &self.paths
    }

    /// セッションのファイルパス（`sessions/{canonical パスの sha256 小文字 hex}.json`）。
    pub fn get_path(source_path: &Path, sessions_directory: &Path) -> PathBuf {
        let canonical = pathutil::full_path(source_path);
        let hash = sha2::Sha256::digest(canonical.to_string_lossy().as_bytes());
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        sessions_directory.join(format!("{hex}.json"))
    }

    fn path_for(&self, source_path: &str) -> PathBuf {
        Self::get_path(Path::new(source_path), self.paths.sessions_directory())
    }

    /// 自動保存。実際の書き込みはワーカーが呼び出し順に行う（順序逆転を起こさない）。
    /// 状態は呼び出し時に確定させる（DTO に変換してから積む）。
    pub fn save_async(&self, state: &EditingSessionState) -> io::Result<SaveHandle> {
        if state.source.canonical_path.trim().is_empty() {
            // C# の ArgumentNullException 相当: 保存先を決めるキーが無い状態は送らない。
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "state.Source.CanonicalPath が空です",
            ));
        }
        let path = self.path_for(&state.source.canonical_path);
        let record = Self::to_record(state);
        let (tx, rx) = mpsc::channel();
        let request = SaveRequest {
            path,
            record,
            completion: tx,
        };
        let queue = self.save_queue.lock().unwrap();
        queue
            .send(request)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "保存ワーカーが終了しました"))?;
        Ok(SaveHandle { receiver: rx })
    }

    /// 同期保存。終了時の最終 flush 用。
    /// 自動保存の書き込みが残っている場合は先にその完了を待つ（上限あり）。
    /// 超えたら書いて先へ進む（終了が固まらないことを優先する）。
    pub fn save_now(&self, state: &EditingSessionState) -> io::Result<()> {
        if state.source.canonical_path.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "state.Source.CanonicalPath が空です",
            ));
        }
        let path = self.path_for(&state.source.canonical_path);
        let record = Self::to_record(state);
        let (tx, rx) = mpsc::channel();
        {
            let queue = self.save_queue.lock().unwrap();
            if queue
                .send(SaveRequest {
                    path: path.clone(),
                    record: record.clone(),
                    completion: tx,
                })
                .is_ok()
                && let Ok(result) =
                    rx.recv_timeout(std::time::Duration::from_millis(SAVE_NOW_DRAIN_TIMEOUT_MS))
            {
                // ワーカーの書き込み結果（失敗を含む）をそのまま返す。
                return result;
            }
        }
        // ワーカーが応答しないときはここで書く（最終状態を残すことを優先）。
        atomic_json::write(&path, &record)
    }

    /// 保存された状態を読む。読めない・版が違う・必須項目が欠けているときは None
    /// （ファイルは残し、復元への採用だけを見送る）。
    pub fn try_load(&self, source_path: &str) -> Option<EditingSessionState> {
        Self::try_read_state(&self.path_for(source_path))
    }

    /// 最近のセッション（SavedAt の新しい順）。
    pub fn load_recent(&self, max: usize) -> Vec<EditingSessionState> {
        let mut states = Vec::new();
        if max == 0 {
            return states;
        }
        let dir = self.paths.sessions_directory();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().map(|e| e == "json").unwrap_or(false)
                    && let Some(state) = Self::try_read_state(&path)
                {
                    states.push(state);
                }
            }
        }
        states.sort_by_key(|a| std::cmp::Reverse(a.saved_at));
        states.truncate(max);
        states
    }

    /// この録画のセッションを消す。
    pub fn forget(&self, source_path: &str) -> io::Result<()> {
        let path = self.path_for(source_path);
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    fn try_read_state(path: &Path) -> Option<EditingSessionState> {
        let record: SessionFile = atomic_json::read(path).ok()??;
        // JSON の参照型は、非 nullable の DTO でも欠落・null になりうる。
        // 読めない1件のために正常な履歴まで失わないよう、変換前に確認する。
        if record.schema_version != CURRENT_SCHEMA_VERSION {
            return None;
        }
        let source = record.source.as_ref()?;
        if source
            .canonical_path
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            return None;
        }
        let clips = record.clips.as_ref()?;
        if clips.iter().any(|clip| clip.is_none()) {
            return None;
        }
        Some(Self::to_state(record))
    }

    fn to_state(record: SessionFile) -> EditingSessionState {
        let source_file = record.source.expect("canonical path checked");
        let source = cliptrim_core::SourceIdentity::new(
            source_file.canonical_path.unwrap_or_default(),
            source_file.volume_serial.unwrap_or_default(),
            source_file.file_id.unwrap_or_default(),
            parse_long(source_file.size.as_deref()),
            cliptrim_core::Timestamp::from_utc_ticks(
                dotnet_time::parse_o(source_file.last_write_time.as_deref())
                    .map(|t| t.utc_ticks())
                    .unwrap_or(0),
            ),
            cliptrim_core::Timestamp::from_utc_ticks(
                dotnet_time::parse_o(source_file.captured_at.as_deref())
                    .map(|t| t.utc_ticks())
                    .unwrap_or(0),
            ),
            source_file.sha256.unwrap_or_default(),
        );
        EditingSessionState {
            source_path: source.canonical_path.clone(),
            source,
            clips: record
                .clips
                .unwrap_or_default()
                .into_iter()
                .flatten()
                .collect(),
            target_clip_id: record
                .target_clip_id
                .as_deref()
                .and_then(|t| uuid::Uuid::parse_str(t).ok()),
            playhead_pts: parse_long(record.playhead_pts.as_deref()),
            zoom: record.zoom,
            saved_at: dotnet_time::parse_o(record.saved_at.as_deref())
                .unwrap_or(DateTimeOffset::MIN),
            schema_version: record.schema_version,
        }
    }

    fn to_record(state: &EditingSessionState) -> SessionFile {
        SessionFile {
            schema_version: CURRENT_SCHEMA_VERSION,
            source: Some(SessionSourceFile {
                canonical_path: Some(state.source.canonical_path.clone()),
                volume_serial: Some(state.source.volume_serial.clone()),
                file_id: Some(state.source.file_id.clone()),
                size: Some(state.source.size.to_string()),
                last_write_time: Some(
                    DateTimeOffset::new(state.source.last_write_utc_ticks, 0).to_o_string(),
                ),
                captured_at: Some(
                    DateTimeOffset::new(state.source.captured_at_utc_ticks, 0).to_o_string(),
                ),
                sha256: Some(state.source.sha256.clone()),
            }),
            clips: Some(state.clips.iter().cloned().map(Some).collect()),
            target_clip_id: state.target_clip_id.map(format_uuid_d),
            playhead_pts: Some(state.playhead_pts.to_string()),
            zoom: state.zoom,
            saved_at: Some(state.saved_at.to_o_string()),
        }
    }
}

fn parse_long(text: Option<&str>) -> i64 {
    text.and_then(|t| t.trim().parse::<i64>().ok()).unwrap_or(0)
}

/// `sessions/*.json` の保存形式（C# の `SessionSourceFile` / `SessionFile`）。
/// C# の位置引数レコードは PascalCase のプロパティ名で書かれ、null は省略しない。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SessionSourceFile {
    #[serde(default)]
    canonical_path: Option<String>,
    #[serde(default)]
    volume_serial: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    last_write_time: Option<String>,
    #[serde(default)]
    captured_at: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SessionFile {
    schema_version: i32,
    #[serde(default)]
    source: Option<SessionSourceFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    clips: Option<Vec<Option<ClipRangeSnapshot>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_clip_id: Option<String>,
    #[serde(default)]
    playhead_pts: Option<String>,
    #[serde(default)]
    zoom: f64,
    #[serde(default)]
    saved_at: Option<String>,
}
