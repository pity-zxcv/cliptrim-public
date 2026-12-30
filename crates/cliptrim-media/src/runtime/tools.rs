//! ffmpeg / ffprobe / mpv の解決（C# `ClipTrim.Media.Tools.MediaToolLocator`）。
//!
//! アプリが同梱する既知バージョンを優先し、PATH の別バージョンへ無断で切り替えない
//! （technical-spec §3）。探索順は C# と同じ:
//! 環境変数 `CLIPTRIM_TOOLS_DIR` → アプリの tools → `%LOCALAPPDATA%\ClipTrim\tools`
//! → PATH → 既知のインストール先（mpv のみ Program Files）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::process::{self, ProcessPriority};

/// 解決するツールの種類（C# `MediaToolKind`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaToolKind {
    Ffmpeg = 0,
    Ffprobe = 1,
    Mpv = 2,
}

/// ツールをどの探索段階で見つけたか（C# `MediaToolSource`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaToolSource {
    /// 環境変数 CLIPTRIM_TOOLS_DIR で明示されたディレクトリー。
    EnvironmentOverride = 0,
    /// アプリの exe と同じ場所の tools フォルダー。
    ApplicationDirectory = 1,
    /// %LOCALAPPDATA%\ClipTrim\tools。
    LocalAppData = 2,
    /// PATH 上のもの。
    PathEnvironment = 3,
    /// 既知のインストール先（mpv の Program Files など）。
    WellKnownLocation = 4,
}

/// 解決したツールの実体とバージョン（C# `MediaTool`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaTool {
    pub name: String,
    pub executable_path: String,
    pub version: String,
    pub source: MediaToolSource,
}

impl std::fmt::Display for MediaTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {} ({}) [{:?}]",
            self.name, self.version, self.executable_path, self.source
        )
    }
}

/// バージョン取得のタイムアウト（C# `VersionQueryTimeout`）。
pub const VERSION_QUERY_TIMEOUT: Duration = Duration::from_secs(10);

/// ツール解決。探索順は C# と同じ。
pub struct MediaToolLocator {
    application_directory: PathBuf,
    local_app_data_tools_directory: PathBuf,
    tools_override_directory: PathBuf,
    path_directories: Vec<PathBuf>,
    well_known_directories: Vec<PathBuf>,
    resolved: Mutex<HashMap<MediaToolKind, Option<MediaTool>>>,
}

impl MediaToolLocator {
    /// 開発時・テスト時に同梱ツールの置き場所を差し替える環境変数。
    pub const TOOLS_DIRECTORY_ENVIRONMENT_VARIABLE: &'static str = "CLIPTRIM_TOOLS_DIR";

    /// 全環境から作る。テストでは `new` で探索元を差し替えられる。
    pub fn create_default() -> Self {
        Self::new(None, None, None, None)
    }

    /// C# コンストラクタ相当。`None` は環境から決める。
    /// `path_variable` / `tools_directory_override` は環境変数ではなく引数優先。
    pub fn new(
        application_directory: Option<&str>,
        local_app_data_directory: Option<&str>,
        path_variable: Option<&str>,
        tools_directory_override: Option<&str>,
    ) -> Self {
        let application = normalize_directory(application_directory)
            .or_else(application_base_directory)
            .unwrap_or_else(|| PathBuf::from("."));
        let local_app_data = normalize_directory(local_app_data_directory)
            .or_else(local_app_data_env)
            .unwrap_or_else(|| application.clone());
        let tools_override = normalize_directory(tools_directory_override)
            .or_else(|| {
                normalize_directory(
                    std::env::var(Self::TOOLS_DIRECTORY_ENVIRONMENT_VARIABLE)
                        .ok()
                        .as_deref(),
                )
            })
            .unwrap_or_default();
        Self {
            local_app_data_tools_directory: local_app_data.join("ClipTrim").join("tools"),
            application_directory: application,
            tools_override_directory: tools_override,
            path_directories: split_path_variable(
                path_variable
                    .map(str::to_string)
                    .or_else(|| std::env::var("PATH").ok())
                    .as_deref(),
            ),
            well_known_directories: well_known_directories(),
            resolved: Mutex::new(HashMap::new()),
        }
    }

    /// このロケーターが探索するディレクトリー（診断・ログ用）。
    pub fn search_directories(&self) -> Vec<PathBuf> {
        let mut list = Vec::new();
        if !self.tools_override_directory.as_os_str().is_empty() {
            list.push(self.tools_override_directory.clone());
        }
        list.push(self.application_directory.clone());
        list.push(self.local_app_data_tools_directory.clone());
        list.extend(self.path_directories.iter().cloned());
        list.extend(self.well_known_directories.iter().cloned());
        list
    }

    /// 実行ファイルのパスだけを解決する。見つからなければ None。
    pub fn find_executable(&self, kind: MediaToolKind) -> Option<PathBuf> {
        self.enumerate_candidates(kind)
            .into_iter()
            .find(|candidate| candidate.is_file())
    }

    /// 解決してバージョン文字列まで取得する。見つからなければ日本語メッセージのエラー。
    /// C# `ResolveAsync(kind, cancellationToken)` に対応する同期版
    /// （呼び出し側がスレッドで使う）。
    pub fn resolve(&self, kind: MediaToolKind, cancel: &CancelToken) -> MediaResult<MediaTool> {
        if let Some(cached) = self
            .resolved
            .lock()
            .expect("resolved lock")
            .get(&kind)
            .cloned()
        {
            return cached.ok_or_else(|| create_not_found(kind));
        }

        let (path, source) = self
            .resolve_path_with_source(kind)
            .ok_or_else(|| create_not_found(kind))?;
        let version = self.query_version(kind, &path, cancel)?;
        let tool = MediaTool {
            name: Self::tool_name(kind).to_string(),
            executable_path: path.to_string_lossy().into_owned(),
            version,
            source,
        };
        self.resolved
            .lock()
            .expect("resolved lock")
            .insert(kind, Some(tool.clone()));
        Ok(tool)
    }

    /// 解決できた場合だけ返す。
    pub fn try_resolve(&self, kind: MediaToolKind, cancel: &CancelToken) -> Option<MediaTool> {
        self.find_executable(kind)?;
        self.resolve(kind, cancel).ok()
    }

    /// バージョン取得をスキップしてパスだけを返す。
    pub fn resolve_without_version(&self, kind: MediaToolKind) -> MediaResult<MediaTool> {
        let (path, source) = self
            .resolve_path_with_source(kind)
            .ok_or_else(|| create_not_found(kind))?;
        Ok(MediaTool {
            name: Self::tool_name(kind).to_string(),
            executable_path: path.to_string_lossy().into_owned(),
            version: String::new(),
            source,
        })
    }

    /// ツールの表示名。
    pub fn tool_name(kind: MediaToolKind) -> &'static str {
        match kind {
            MediaToolKind::Ffmpeg => "ffmpeg",
            MediaToolKind::Ffprobe => "ffprobe",
            MediaToolKind::Mpv => "mpv",
        }
    }

    fn executable_file_name(kind: MediaToolKind) -> String {
        match kind {
            MediaToolKind::Mpv => "mpv.exe".to_string(),
            _ => format!("{}.exe", Self::tool_name(kind)),
        }
    }

    fn resolve_path_with_source(&self, kind: MediaToolKind) -> Option<(PathBuf, MediaToolSource)> {
        let file_name = Self::executable_file_name(kind);
        for root in self.enumerate_roots() {
            for relative in relative_candidates(kind, &file_name) {
                let candidate = root.join(&relative);
                if candidate.is_file() {
                    return Some((candidate, self.root_source(&root)));
                }
            }
        }

        for directory in &self.path_directories {
            let candidate = directory.join(&file_name);
            if candidate.is_file() {
                return Some((candidate, MediaToolSource::PathEnvironment));
            }
        }

        if kind == MediaToolKind::Mpv {
            for directory in &self.well_known_directories {
                let candidate = directory.join("MPV Player").join(&file_name);
                if candidate.is_file() {
                    return Some((candidate, MediaToolSource::WellKnownLocation));
                }
            }
        }

        None
    }

    fn enumerate_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if !self.tools_override_directory.as_os_str().is_empty() {
            roots.push(self.tools_override_directory.clone());
        }
        roots.push(self.application_directory.clone());
        roots.push(self.local_app_data_tools_directory.clone());
        roots
    }

    fn enumerate_candidates(&self, kind: MediaToolKind) -> Vec<PathBuf> {
        let file_name = Self::executable_file_name(kind);
        let mut list = Vec::new();
        for root in self.enumerate_roots() {
            for relative in relative_candidates(kind, &file_name) {
                list.push(root.join(&relative));
            }
        }
        for directory in &self.path_directories {
            list.push(directory.join(&file_name));
        }
        list
    }

    fn root_source(&self, root: &Path) -> MediaToolSource {
        if !self.tools_override_directory.as_os_str().is_empty()
            && paths_equal(root, &self.tools_override_directory)
        {
            return MediaToolSource::EnvironmentOverride;
        }
        if paths_equal(root, &self.application_directory) {
            return MediaToolSource::ApplicationDirectory;
        }
        if paths_equal(root, &self.local_app_data_tools_directory) {
            return MediaToolSource::LocalAppData;
        }
        if self
            .path_directories
            .iter()
            .any(|directory| paths_equal(directory, root))
        {
            MediaToolSource::PathEnvironment
        } else {
            MediaToolSource::WellKnownLocation
        }
    }

    fn query_version(
        &self,
        kind: MediaToolKind,
        executable_path: &Path,
        cancel: &CancelToken,
    ) -> MediaResult<String> {
        let arguments: Vec<String> = match kind {
            MediaToolKind::Mpv => vec!["--version".to_string()],
            _ => vec!["-hide_banner".to_string(), "-version".to_string()],
        };
        let mut command = process::create_command(&executable_path.to_string_lossy(), &arguments)?;
        let capture = process::run_to_end(
            &mut command,
            VERSION_QUERY_TIMEOUT,
            Some(ProcessPriority::BelowNormal),
            cancel,
        )?;
        let text = if capture.standard_output.trim().is_empty() {
            capture.standard_error
        } else {
            capture.standard_output
        };
        Ok(parse_version(&text))
    }
}

fn create_not_found(kind: MediaToolKind) -> MediaError {
    let name = MediaToolLocator::tool_name(kind);
    MediaError::tool(format!(
        "必要なツール {name} が見つかりません。アプリの tools フォルダー、\
         %LOCALAPPDATA%\\ClipTrim\\tools、PATH のいずれにも {name}.exe がありません。\
         環境変数 {} で場所を指定できます。",
        MediaToolLocator::TOOLS_DIRECTORY_ENVIRONMENT_VARIABLE
    ))
}

fn relative_candidates(kind: MediaToolKind, file_name: &str) -> Vec<PathBuf> {
    if kind == MediaToolKind::Mpv {
        vec![
            Path::new("tools").join("mpv").join(file_name),
            Path::new("mpv").join(file_name),
            Path::new("tools").join(file_name),
            PathBuf::from(file_name),
        ]
    } else {
        vec![
            Path::new("tools")
                .join("ffmpeg")
                .join("bin")
                .join(file_name),
            Path::new("tools").join("ffmpeg").join(file_name),
            Path::new("ffmpeg").join("bin").join(file_name),
            Path::new("ffmpeg").join(file_name),
            Path::new("tools").join(file_name),
        ]
    }
}

/// バージョン表記から数値文字列だけを取り出す（C# `MediaToolLocator.ParseVersion`）。
/// ffmpeg/ffprobe は "ffmpeg version 8.1.1-..."、mpv は "mpv v0.42.0-3-..." の形。
pub fn parse_version(version_output: &str) -> String {
    let first_line = version_output
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let tokens: Vec<String> = first_line
        .split([' ', '\t'])
        .map(|token| token.trim_end_matches([',', ';']))
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect();
    if tokens.is_empty() {
        return String::new();
    }

    if let Some(index) = tokens
        .iter()
        .position(|token| token.eq_ignore_ascii_case("version"))
        && index + 1 < tokens.len()
    {
        return trim_version_token(&tokens[index + 1]);
    }

    if tokens.len() > 1 && !tokens[0].chars().any(|c| c.is_ascii_digit()) {
        return trim_version_token(&tokens[1]);
    }

    trim_version_token(&tokens[0])
}

fn trim_version_token(token: &str) -> String {
    let text = token.trim();
    if text.len() > 1
        && text[..1].eq_ignore_ascii_case("v")
        && text[1..2]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    {
        return text[1..].to_string();
    }
    text.to_string()
}

/// C# `NormalizeDirectory`: 空白を取り除きフルパス化。失敗は None。
fn normalize_directory(value: Option<&str>) -> Option<PathBuf> {
    let value = value?;
    let trimmed = value.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    full_path(trimmed).ok()
}

fn split_path_variable(path_variable: Option<&str>) -> Vec<PathBuf> {
    let Some(path_variable) = path_variable else {
        return Vec::new();
    };
    path_variable
        .split(';')
        .filter(|part| !part.is_empty())
        .filter_map(|part| normalize_directory(Some(part)))
        .collect()
}

fn well_known_directories() -> Vec<PathBuf> {
    let mut list: Vec<PathBuf> = Vec::new();
    for name in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(directory) = normalize_directory(std::env::var(name).ok().as_deref())
            && !list.iter().any(|item| paths_equal(item, &directory))
        {
            list.push(directory);
        }
    }
    list
}

fn application_base_directory() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.parent().map(Path::to_path_buf)
}

fn local_app_data_env() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

/// `Path.GetFullPath` 相当。相対パスはカレントから絶対化し、`.`・`..`・区切りを
/// 字句的に正規化する（`std::fs::canonicalize` と違い実在確認をしない）。
pub fn full_path(path: &str) -> std::io::Result<PathBuf> {
    use std::path::Component;

    let path = Path::new(path);
    let base = if path.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir()?
    };

    let mut normalized = base.clone();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Prefix(prefix) => {
                normalized = PathBuf::from(prefix.as_os_str());
            }
            Component::RootDir => {
                normalized.push(Path::new(&std::path::MAIN_SEPARATOR.to_string()));
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}
