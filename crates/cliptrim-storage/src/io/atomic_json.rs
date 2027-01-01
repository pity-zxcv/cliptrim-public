//! JSON の一時ファイル→flush→置換による更新（C# `AtomicJsonFile`、technical-spec §10）。
//!
//! - temp 名: `path + ".tmp-" + guid("N")`
//! - 書き込み後にディスクへ flush（`File::sync_all` ≡ C# `Flush(flushToDisk: true)`）
//! - 宛先が既にあれば `ReplaceFileW`（C# `File.Replace`）、無ければ `MoveFileExW`
//! - 共有違反などの I/O 失敗は 10*attempt ms 待って最大 5 回 retry
//! - 同一パスの読み書きはプロセス内で直列化（OrdinalIgnoreCase のパスごとゲート）
//! - 読み取りは `FileShare.ReadWrite | Delete` 相当（Rust 標準の既定共有モードと同じ）

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::win32;

/// 置換の retry 回数。C# の `MoveRetryAttempts` は 5 だが、スキャナーや
/// 同時置換の一時的な掴みに耐えるため 10ms*attempt の backoff が
/// 計約 2 秒になるよう強化してある（監査 hl#20 で耐性を全保存対象に統一）。
const MOVE_RETRY_ATTEMPTS: u32 = 20;

/// 一時ファイルの書き込み対象。実ファイルは `sync_all`、注入ストリームは `flush` で締める。
pub trait TempWrite: Write + Send {
    /// C# `FlushToDisk` 相当。実ファイルならディスクまで、それ以外はバッファの吐き出し。
    fn sync_disk(&mut self) -> io::Result<()>;
}

impl TempWrite for File {
    fn sync_disk(&mut self) -> io::Result<()> {
        self.sync_all()
    }
}

/// 注入された書き込みストリームを `TempWrite` にする包み（`sync_disk` は `flush` と同等）。
pub struct FlushOnlyWrite<T: Write + Send>(pub T);

impl<T: Write + Send> Write for FlushOnlyWrite<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl<T: Write + Send> TempWrite for FlushOnlyWrite<T> {
    fn sync_disk(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// パスごとのロック。読み取りと置換を直列化する（C# の `Gates` と同じ役割）。
fn gates() -> &'static Mutex<HashMap<String, Arc<Mutex<()>>>> {
    static GATES: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    GATES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn gate_for(path: &Path) -> Arc<Mutex<()>> {
    let key = crate::pathutil::full_path(path)
        .to_string_lossy()
        .to_lowercase();
    let mut map = gates().lock().unwrap();
    map.entry(key).or_default().clone()
}

/// 一時ファイルの書き込みストリームを作る差し込み口（試験で容量不足を擬似的に起こす注入点）。
/// C# の `AtomicJsonFile.TempFileStreamFactory` に相当。本番は必ず実ファイルシステムを使う。
type TempStreamFactory = dyn Fn(&Path) -> io::Result<Box<dyn TempWrite>> + Send + Sync;
static TEMP_STREAM_FACTORY: OnceLock<Mutex<Option<Arc<TempStreamFactory>>>> = OnceLock::new();

fn factory_slot() -> &'static Mutex<Option<Arc<TempStreamFactory>>> {
    TEMP_STREAM_FACTORY.get_or_init(|| Mutex::new(None))
}

/// 一時ファイル生成を注入する（試験専用）。`None` で実ファイルシステムへ戻す。
pub fn set_temp_stream_factory(factory: Option<Arc<TempStreamFactory>>) {
    *factory_slot().lock().unwrap() = factory;
}

/// 一時ファイルを排他的作成で開く（C# `new FileStream(tempPath, FileMode.CreateNew, Write, None)`）。
pub fn open_temp_file_for_write(temp_path: &Path) -> io::Result<Box<dyn TempWrite>> {
    if let Some(factory) = factory_slot().lock().unwrap().as_ref().map(Arc::clone) {
        return factory(temp_path);
    }
    open_exclusive_write(temp_path).map(|f| Box::new(f) as Box<dyn TempWrite>)
}

/// 排他的作成の書き込みストリーム（共有モードなし）。
pub fn open_exclusive_write(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(path)
}

/// `FlushFileBuffers` 相当。
pub fn flush_file_to_disk(file: &File) -> io::Result<()> {
    file.sync_all()
}

/// JSON を読む。ファイルが無い・空なら `Ok(None)`。構文エラーは `Err`（`InvalidData`）。
/// 共有モードは読み取り中に置換を妨げない広さで開く（`FileShare.ReadWrite | Delete` 相当）。
pub fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let gate = gate_for(path);
    let _lock = gate.lock().unwrap();
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    // C# の File.ReadAllText 相当: UTF-8 BOM を外してから JSON として読む。
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    if whitespace_only(body) {
        return Ok(None);
    }
    let value = serde_json::from_slice::<T>(body)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    Ok(Some(value))
}

fn whitespace_only(bytes: &[u8]) -> bool {
    let mut has_non_ascii = false;
    for &byte in bytes {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte.is_ascii() {
            return false;
        }
        has_non_ascii = true;
    }
    if !has_non_ascii {
        return true;
    }
    std::str::from_utf8(bytes)
        .map(str::trim)
        .map(str::is_empty)
        .unwrap_or(false)
}

/// System.Text.Json は整数値の浮動小数を `0` / `1` のように小数点無しで書く。
/// serde_json は `0.0` と書くので、ファイルの形を C# と揃えるため
/// 整数の浮動小数は整数として出す。
fn normalize_numbers(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Number(number) => {
            let Some(float) = number.as_f64() else {
                return;
            };
            if float.is_finite() && float.fract() == 0.0 && float.abs() < 9_007_199_254_740_992.0 {
                *value = serde_json::Value::from(float as i64);
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(normalize_numbers),
        serde_json::Value::Object(map) => map.values_mut().for_each(normalize_numbers),
        _ => {}
    }
}

/// JSON をシリアライズする（`AtomicJsonFile.Serialize` 相当。診断・試験用）。
/// System.Text.Json（WriteIndented）は改行に CRLF を使うので、serde_json の
/// 構造上の改行（LF）を CRLF に揃える。文字列値中の `\n` はバックスラッシュ
/// エスケープなので実改行としては現れず、置換の対象にならない。
pub fn serialize<T: Serialize>(value: &T) -> String {
    let mut value = serde_json::to_value(value).expect("serialize");
    normalize_numbers(&mut value);
    serde_json::to_string_pretty(&value)
        .expect("serialize")
        .replace('\n', "\r\n")
}

/// 一時ファイル → flush → 置換で JSON を書く。
pub fn write<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    write_bytes(path, serialize(value).as_bytes())
}

/// バイト列を一時ファイル → flush → 置換で書く共通処理（監査 hl#20）。
/// JSON の表現は呼び出し側に残し、ここはバイト列だけを扱う。
/// 解析キャッシュ・確認メタ・編集の保存もこの経路を使う。
pub fn write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    publish_bytes(path, bytes, move_with_retry)
}

/// 利用者が指定した新規 JSON の出力先。公開時も上書きなしで確定する。
pub fn check_new_path(path: &Path) -> io::Result<()> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        || path
            .file_name()
            .is_none_or(|s| s.to_string_lossy().contains(':'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "新しい .json ファイルを指定してください",
        ));
    }
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "出力先にファイルが存在します",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn create_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    check_new_path(path)?;
    publish_bytes(path, bytes, win32::move_file_no_overwrite)
}

fn publish_bytes(
    path: &Path,
    bytes: &[u8],
    publish: fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    if let Some(directory) = path.parent()
        && !directory.as_os_str().is_empty()
    {
        fs::create_dir_all(directory)?;
    }

    let temp_name = format!(
        "{}.tmp-{}",
        path.as_os_str().to_string_lossy(),
        crate::guid_n()
    );
    let temp_path = PathBuf::from(&temp_name);
    let result = (|| {
        {
            let mut stream = open_temp_file_for_write(&temp_path)?;
            stream.write_all(bytes)?;
            stream.sync_disk()?;
        }

        let gate = gate_for(path);
        let _lock = gate.lock().unwrap();
        publish(&temp_path, path)
    })();

    if temp_path.exists() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

/// 置換する。既に宛先がある場合は `ReplaceFileW` を使う（`File.Replace` 相当。
/// `MoveFileExW` 上書きと違って delete 共有を許す読み取りに邪魔されない）。
fn move_with_retry(source: &Path, destination: &Path) -> io::Result<()> {
    for attempt in 1..=MOVE_RETRY_ATTEMPTS {
        let result = if destination.exists() {
            win32::replace_file(source, destination)
        } else {
            win32::move_file(source, destination)
        };
        match result {
            Ok(()) => return Ok(()),
            Err(e) if attempt < MOVE_RETRY_ATTEMPTS => {
                // C# は IOException / UnauthorizedAccessException で retry する。
                // ここに来るのはどちらも OS の I/O エラーなので同じ扱いにする。
                std::thread::sleep(std::time::Duration::from_millis(10 * attempt as u64));
                let _ = e;
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}
