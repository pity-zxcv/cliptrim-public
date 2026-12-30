//! アプリ専用の保存領域（C# `ClipTrimPaths`、technical-spec §10）。
//!
//! 作業フォルダーが OneDrive 配下でも動画キャッシュを同期対象に増やさないよう、
//! 状態は %LOCALAPPDATA% 側に置く。学習データは `cache/` の下ではなく独立の
//! `learning/` に置く（CacheManager の削除対象に入れない。計画書 I7）。

use std::path::PathBuf;
use std::sync::OnceLock;

use crate::pathutil;

/// 保存領域のディレクトリ構成（C# `ClipTrimPaths`）。
#[derive(Debug, Clone)]
pub struct ClipTrimPaths {
    base_directory: PathBuf,
    sessions_directory: PathBuf,
    receipts_directory: PathBuf,
    cache_directory: PathBuf,
    partials_directory: PathBuf,
    logs_directory: PathBuf,
    learning_directory: PathBuf,
    examples_directory: PathBuf,
    features_directory: PathBuf,
    pending_directory: PathBuf,
    models_directory: PathBuf,
    metrics_directory: PathBuf,
}

impl ClipTrimPaths {
    /// テストや開発時に保存領域のルートを差し替える環境変数。
    pub const ROOT_PATH_VARIABLE: &'static str = "CLIPTRIM_DATA_DIR";

    /// 既定の共有インスタンス（C# `ClipTrimPaths.Default`）。
    pub fn shared() -> &'static ClipTrimPaths {
        static DEFAULT: OnceLock<ClipTrimPaths> = OnceLock::new();
        DEFAULT.get_or_init(ClipTrimPaths::new)
    }

    /// ルートを決める。優先順位: 引数 → `CLIPTRIM_DATA_DIR` → %LOCALAPPDATA%\ClipTrim。
    /// `base_directory` を省略（None・空白）したときは環境変数を見る。
    pub fn new() -> Self {
        Self::from_base(None)
    }

    /// `base_directory` 省略時は `CLIPTRIM_DATA_DIR`、それも無ければ %LOCALAPPDATA%\ClipTrim。
    pub fn from_base(base_directory: Option<&str>) -> Self {
        let mut root = base_directory
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        if root.is_none() {
            root = std::env::var(Self::ROOT_PATH_VARIABLE)
                .ok()
                .filter(|s| !s.trim().is_empty());
        }

        if root.is_none() {
            let local_app_data = std::env::var("LOCALAPPDATA").ok().unwrap_or_default();
            let local = if local_app_data.trim().is_empty() {
                std::env::current_dir()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default()
            } else {
                local_app_data
            };
            root = Some(format!("{}\\ClipTrim", local.trim_end_matches(['\\', '/'])));
        }

        Self::from_root(root.unwrap())
    }

    /// ルートを明示して作る（試験用。環境変数は見ない）。
    pub fn from_root(root: impl AsRef<std::path::Path>) -> Self {
        let base = pathutil::full_path(root.as_ref());
        let join = |name: &str| base.join(name);
        let learning = join("learning");
        Self {
            sessions_directory: join("sessions"),
            receipts_directory: join("receipts"),
            cache_directory: join("cache"),
            partials_directory: join("partials"),
            logs_directory: join("logs"),
            examples_directory: learning.join("examples"),
            features_directory: learning.join("features"),
            pending_directory: learning.join("pending"),
            models_directory: learning.join("models"),
            metrics_directory: learning.join("metrics"),
            learning_directory: learning,
            base_directory: base,
        }
    }

    pub fn base_directory(&self) -> &PathBuf {
        &self.base_directory
    }

    pub fn sessions_directory(&self) -> &PathBuf {
        &self.sessions_directory
    }

    pub fn receipts_directory(&self) -> &PathBuf {
        &self.receipts_directory
    }

    pub fn cache_directory(&self) -> &PathBuf {
        &self.cache_directory
    }

    /// 未完成 partial の記録（technical-spec §8）。
    pub fn partials_directory(&self) -> &PathBuf {
        &self.partials_directory
    }

    pub fn logs_directory(&self) -> &PathBuf {
        &self.logs_directory
    }

    /// 学習データのルート（`cache/` ではない）。
    pub fn learning_directory(&self) -> &PathBuf {
        &self.learning_directory
    }

    /// 学習例（1 録画 1 ファイル）。
    pub fn examples_directory(&self) -> &PathBuf {
        &self.examples_directory
    }

    /// 基礎信号（メタ JSON ＋ float32 の生配列）。
    pub fn features_directory(&self) -> &PathBuf {
        &self.features_directory
    }

    /// SHA 確定前の仮置き。
    pub fn pending_directory(&self) -> &PathBuf {
        &self.pending_directory
    }

    /// 学習済みモデルと世代の鎖（generations.json）。
    pub fn models_directory(&self) -> &PathBuf {
        &self.models_directory
    }

    /// 学習の効果を見るための指標（1 録画 1 ファイル）。
    pub fn metrics_directory(&self) -> &PathBuf {
        &self.metrics_directory
    }

    /// 未完成 partial の記録ファイル。
    pub fn journal_file_path(&self) -> PathBuf {
        self.partials_directory.join("journal.json")
    }

    /// 保存領域のディレクトリを作る（学習データの 4 つもここで作る）。
    pub fn ensure_directories(&self) -> std::io::Result<()> {
        for dir in [
            &self.base_directory,
            &self.sessions_directory,
            &self.receipts_directory,
            &self.cache_directory,
            &self.partials_directory,
            &self.learning_directory,
            &self.examples_directory,
            &self.features_directory,
            &self.pending_directory,
            &self.models_directory,
            &self.metrics_directory,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

impl Default for ClipTrimPaths {
    fn default() -> Self {
        Self::new()
    }
}
