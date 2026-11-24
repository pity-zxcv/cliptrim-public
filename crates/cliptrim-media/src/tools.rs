//! ffmpeg / ffprobe / mpv の解決（C# `ClipTrim.Media.Tools.MediaToolLocator`）。
//!
//! アプリが同梱する既知バージョンを優先し、PATH の別バージョンへ無断で切り替えない
//! （technical-spec §3）。探索順は 環境変数 → アプリの tools →
//! %LOCALAPPDATA%\ClipTrim\tools → PATH → 既知のインストール先。

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult};
use crate::internal;

/// 解決するツールの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaToolKind {
    Ffmpeg = 0,
    Ffprobe = 1,
    Mpv = 2,
}

/// ツールをどの探索段階で見つけたか。ログと詳細表示に使う。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaToolSource {
    /// 環境変数 CLIPTRIM_TOOLS_DIR で明示されたディレクトリ。
    EnvironmentOverride = 0,
    /// アプリの exe と同じ場所の tools フォルダ（配布物の同梱物）。
    ApplicationDirectory = 1,
    /// %LOCALAPPDATA%\ClipTrim\tools。
    LocalAppData = 2,
    /// PATH 上のもの。
    PathEnvironment = 3,
    /// 既知のインストール先（mpv の Program Files など）。
    WellKnownLocation = 4,
}

/// 解決したツールの実体とバージョン。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaTool {
    pub name: String,
    pub executable_path: String,
    pub version: String,
    pub source: MediaToolSource,
}

impl fmt::Display for MediaTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} ({}) [{:?}]",
            self.name, self.version, self.executable_path, self.source
        )
    }
}

/// バージョン取得のタイムアウト（C# `VersionQueryTimeout`）。
pub const VERSION_QUERY_TIMEOUT: Duration = Duration::from_secs(10);

/// `MediaToolLocator`。ツール種別ごとに解決結果を覚える。
pub struct MediaToolLocator {
    application_directory: String,
    local_app_data_tools_directory: String,
    tools_override_directory: String,
    path_directories: Vec<String>,
    well_known_directories: Vec<String>,
    resolved: Mutex<HashMap<MediaToolKind, Option<MediaTool>>>,
}

/// 開発時・試験時に同梱ツールの置き場所を差し替える環境変数。
pub const TOOLS_DIRECTORY_ENVIRONMENT_VARIABLE: &str = "CLIPTRIM_TOOLS_DIR";

impl MediaToolLocator {
    /// 既定の環境から作る。
    pub fn create_default() -> Self {
        Self::new(None, None, None, None)
    }

    /// 探索元を差し替えて作る（試験用。`None` は実環境の値）。
    pub fn new(
        application_directory: Option<&str>,
        local_app_data_directory: Option<&str>,
        path_variable: Option<&str>,
        tools_directory_override: Option<&str>,
    ) -> Self {
        let application_directory =
            normalize_directory(application_directory).unwrap_or_else(application_base_directory);
        let local_app_data = normalize_directory(local_app_data_directory)
            .or_else(local_app_data_dir)
            .unwrap_or_else(|| application_directory.clone());
        let tools_override = normalize_directory(tools_directory_override)
            .or_else(|| {
                normalize_directory(
                    std::env::var(TOOLS_DIRECTORY_ENVIRONMENT_VARIABLE)
                        .ok()
                        .as_deref(),
                )
            })
            .unwrap_or_default();

        Self {
            application_directory,
            local_app_data_tools_directory: Path::new(&local_app_data)
                .join("ClipTrim")
                .join("tools")
                .to_string_lossy()
                .into_owned(),
            tools_override_directory: tools_override,
            path_directories: split_path_variable(
                path_variable
                    .map(str::to_string)
                    .or_else(|| std::env::var("PATH").ok())
                    .as_deref(),
            ),
            well_known_directories: build_well_known_directories(),
            resolved: Mutex::new(HashMap::new()),
        }
    }

    /// このロケーターが探索するディレクトリ（診断・ログ用）。
    pub fn search_directories(&self, _kind: MediaToolKind) -> Vec<String> {
        let mut list = Vec::new();
        if !self.tools_override_directory.is_empty() {
            list.push(self.tools_override_directory.clone());
        }
        list.push(self.application_directory.clone());
        list.push(self.local_app_data_tools_directory.clone());
        list.extend(self.path_directories.iter().cloned());
        list.extend(self.well_known_directories.iter().cloned());
        list
    }

    /// 実行ファイルのパスだけを解決する。見つからなければ None。
    pub fn find_executable(&self, kind: MediaToolKind) -> Option<String> {
        self.enumerate_candidates(kind)
            .into_iter()
            .find(|candidate| Path::new(candidate).is_file())
    }

    /// 解決してバージョン文字列まで取得する。見つからなければ日本語メッセージのエラー。
    pub fn resolve(&self, kind: MediaToolKind, cancel: &CancelToken) -> MediaResult<MediaTool> {
        if let Some(cached) = self.resolved.lock().unwrap().get(&kind) {
            return cached.clone().ok_or_else(|| self.create_not_found(kind));
        }

        let (path, source) = self
            .resolve_path_with_source(kind)
            .ok_or_else(|| self.create_not_found(kind))?;
        let version = self.query_version(kind, &path, cancel)?;
        let tool = MediaTool {
            name: tool_name(kind).to_string(),
            executable_path: path,
            version,
            source,
        };
        self.resolved
            .lock()
            .unwrap()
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
            .ok_or_else(|| self.create_not_found(kind))?;
        Ok(MediaTool {
            name: tool_name(kind).to_string(),
            executable_path: path,
            version: String::new(),
            source,
        })
    }

    fn resolve_path_with_source(&self, kind: MediaToolKind) -> Option<(String, MediaToolSource)> {
        let file_name = tool_file_name(kind);
        for root in self.enumerate_roots() {
            for relative in relative_candidates(kind, file_name) {
                let candidate = Path::new(&root).join(&relative);
                if candidate.is_file() {
                    let path = candidate.to_string_lossy().into_owned();
                    return Some((path, self.root_source(&root)));
                }
            }
        }

        for directory in &self.path_directories {
            let candidate = Path::new(directory).join(file_name);
            if candidate.is_file() {
                return Some((
                    candidate.to_string_lossy().into_owned(),
                    MediaToolSource::PathEnvironment,
                ));
            }
        }

        if kind == MediaToolKind::Mpv {
            for directory in &self.well_known_directories {
                let candidate = Path::new(directory).join("MPV Player").join("mpv.exe");
                if candidate.is_file() {
                    return Some((
                        candidate.to_string_lossy().into_owned(),
                        MediaToolSource::WellKnownLocation,
                    ));
                }
            }
        }

        None
    }

    fn enumerate_roots(&self) -> Vec<String> {
        let mut roots = Vec::new();
        if !self.tools_override_directory.is_empty() {
            roots.push(self.tools_override_directory.clone());
        }
        roots.push(self.application_directory.clone());
        roots.push(self.local_app_data_tools_directory.clone());
        roots
    }

    fn enumerate_candidates(&self, kind: MediaToolKind) -> Vec<String> {
        let file_name = tool_file_name(kind);
        let mut list = Vec::new();
        for root in self.enumerate_roots() {
            for relative in relative_candidates(kind, file_name) {
                list.push(
                    Path::new(&root)
                        .join(&relative)
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
        for directory in &self.path_directories {
            list.push(
                Path::new(directory)
                    .join(file_name)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        list
    }

    fn root_source(&self, root: &str) -> MediaToolSource {
        if !self.tools_override_directory.is_empty()
            && root.eq_ignore_ascii_case(&self.tools_override_directory)
        {
            return MediaToolSource::EnvironmentOverride;
        }
        if root.eq_ignore_ascii_case(&self.application_directory) {
            return MediaToolSource::ApplicationDirectory;
        }
        if root.eq_ignore_ascii_case(&self.local_app_data_tools_directory) {
            return MediaToolSource::LocalAppData;
        }
        if self
            .path_directories
            .iter()
            .any(|dir| dir.eq_ignore_ascii_case(root))
        {
            return MediaToolSource::PathEnvironment;
        }
        MediaToolSource::WellKnownLocation
    }

    fn create_not_found(&self, kind: MediaToolKind) -> MediaError {
        let name = tool_name(kind);
        MediaError::tool(format!(
            "必要なツール {name} が見つかりません。アプリの tools フォルダー、\
             %LOCALAPPDATA%\\ClipTrim\\tools、PATH のいずれにも {name}.exe がありません。\
             環境変数 {TOOLS_DIRECTORY_ENVIRONMENT_VARIABLE} で場所を指定できます。"
        ))
    }

    fn query_version(
        &self,
        kind: MediaToolKind,
        executable_path: &str,
        cancel: &CancelToken,
    ) -> MediaResult<String> {
        let arguments: Vec<String> = if kind == MediaToolKind::Mpv {
            vec!["--version".to_string()]
        } else {
            vec!["-hide_banner".to_string(), "-version".to_string()]
        };

        let mut command = internal::create_command(executable_path, &arguments);
        let capture = internal::run_to_end(
            &mut command,
            VERSION_QUERY_TIMEOUT,
            Some(internal::ProcessPriority::BelowNormal),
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

/// ツールの表示名。
pub fn tool_name(kind: MediaToolKind) -> &'static str {
    match kind {
        MediaToolKind::Ffmpeg => "ffmpeg",
        MediaToolKind::Ffprobe => "ffprobe",
        MediaToolKind::Mpv => "mpv",
    }
}

fn tool_file_name(kind: MediaToolKind) -> &'static str {
    match kind {
        MediaToolKind::Mpv => "mpv.exe",
        MediaToolKind::Ffmpeg => "ffmpeg.exe",
        MediaToolKind::Ffprobe => "ffprobe.exe",
    }
}

fn relative_candidates(kind: MediaToolKind, file_name: &str) -> Vec<String> {
    let join = |parts: &[&str]| -> String {
        let mut path = PathBuf::new();
        for part in parts {
            path.push(part);
        }
        path.to_string_lossy().into_owned()
    };
    if kind == MediaToolKind::Mpv {
        vec![
            join(&["tools", "mpv", file_name]),
            join(&["mpv", file_name]),
            join(&["tools", file_name]),
            file_name.to_string(),
        ]
    } else {
        vec![
            join(&["tools", "ffmpeg", "bin", file_name]),
            join(&["tools", "ffmpeg", file_name]),
            join(&["ffmpeg", "bin", file_name]),
            join(&["ffmpeg", file_name]),
            join(&["tools", file_name]),
        ]
    }
}

/// バージョン表記から数値文字列だけを取り出す（C# `ParseVersion`）。
/// ffmpeg/ffprobe は "ffmpeg version 8.1.1-full_build-... Copyright ..."、
/// mpv は "mpv v0.42.0-3-g902818753 Copyright ..." の形で 1 行目を返す。
pub fn parse_version(version_output: &str) -> String {
    if version_output.trim().is_empty() {
        return String::new();
    }
    let first_line = version_output
        .split(['\r', '\n'])
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let tokens: Vec<String> = first_line
        .split([' ', '\t'])
        .filter(|token| !token.is_empty())
        .map(|token| token.trim_end_matches([',', ';']).to_string())
        .filter(|token| !token.is_empty())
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

    // "mpv v0.42.0-..." のように先頭がツール名の場合は 2 番目の要素がバージョン。
    if tokens.len() > 1 && !tokens[0].chars().any(|c| c.is_ascii_digit()) {
        return trim_version_token(&tokens[1]);
    }

    trim_version_token(&tokens[0])
}

fn trim_version_token(token: &str) -> String {
    let text = token.trim();
    let mut chars = text.chars();
    if matches!(chars.next(), Some('v' | 'V')) && chars.next().is_some_and(|c| c.is_ascii_digit()) {
        return text[1..].to_string();
    }
    text.to_string()
}

fn normalize_directory(value: Option<&str>) -> Option<String> {
    let value = value?;
    if value.trim().is_empty() {
        return None;
    }
    let trimmed = value.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    // Path.GetFullPath 相当: 相対ならカレント基準の絶対へ。失敗しうる入力は捨てる。
    let path = Path::new(trimmed);
    if path.is_absolute() {
        Some(path.to_string_lossy().into_owned())
    } else {
        std::env::current_dir()
            .ok()
            .map(|cwd| cwd.join(path).to_string_lossy().into_owned())
    }
}

fn split_path_variable(path_variable: Option<&str>) -> Vec<String> {
    let Some(value) = path_variable else {
        return Vec::new();
    };
    if value.trim().is_empty() {
        return Vec::new();
    }
    value
        .split(';')
        .filter(|part| !part.is_empty())
        .filter_map(|part| normalize_directory(Some(part)))
        .collect()
}

fn build_well_known_directories() -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for name in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(normalized) = normalize_directory(std::env::var(name).ok().as_deref())
            && !list.iter().any(|dir| dir.eq_ignore_ascii_case(&normalized))
        {
            list.push(normalized);
        }
    }
    list
}

/// AppContext.BaseDirectory 相当（この exe のあるフォルダ）。
fn application_base_directory() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()))
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".to_string())
}

fn local_app_data_dir() -> Option<String> {
    std::env::var("LOCALAPPDATA").ok()
}
