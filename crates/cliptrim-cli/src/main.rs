//! cliptrim CLI（Rust 版）。C# 版 `ClipTrim.Cli` と同じコマンド・同じ JSON を目指す
//! （差分試験の要: tests/differential/ で同素材・同引数の出力を突き合わせる）。
//!
//! R0 ではコマンド形状だけ。各サブコマンドの実装は R3〜R5 で行う。
//! C# 版の終了コード規約: 成功 0 / 使い方エラー 2 / 実行失敗 1。

use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "cliptrim",
    version,
    about = "OBS 録画の無劣化カット（検証用 CLI）"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 入力の形式・ストリーム・同一性を JSON で出す。
    Probe {
        /// 元動画のパス。
        file: String,
        /// SHA-256 を計算しない。
        #[arg(long = "no-sha256")]
        no_sha256: bool,
    },
    /// パケット索引の概要を JSON で出す。
    Index {
        /// 元動画のパス。
        file: String,
        /// SHA-256 を計算する。
        #[arg(long)]
        sha256: bool,
    },
    /// 区間ごとに無劣化保存し、検証する。
    Export {
        /// 元動画のパス。
        #[arg(long)]
        source: Option<String>,
        /// 保存先ディレクトリ。
        #[arg(long)]
        out: Option<String>,
        /// 保存計画 JSON（plan.json）。
        #[arg(long)]
        plan: Option<String>,
        /// 保存範囲 "秒-秒"（複数可）。
        #[arg(long)]
        range: Vec<String>,
        /// 検証レベル。
        #[arg(long)]
        verify: Option<String>,
        /// データディレクトリ（既定: %LOCALAPPDATA%\ClipTrim）。
        #[arg(long = "data-dir")]
        data_dir: Option<String>,
    },
    /// 保存結果の検証レポートを出す。
    Verify {
        /// plan.json または検証対象。
        target: String,
        /// データディレクトリ。
        #[arg(long = "data-dir")]
        data_dir: Option<String>,
    },
    /// 切り方の学習（status / import / train / eval / suggest）。
    Learn {
        #[command(subcommand)]
        command: LearnCommand,
        /// データディレクトリ。
        #[arg(long = "data-dir", global = true)]
        data_dir: Option<String>,
    },
}

#[derive(Subcommand)]
enum LearnCommand {
    /// 学習例・特徴・使用量を出す。
    Status,
    /// 既存セッションと receipt から学習例を取り込む。
    Import,
    /// 全学習例でモデルを学習し直す。
    Train {
        /// 採否判定を待たず現行モデルを置き換える。
        #[arg(long)]
        force: bool,
    },
    /// 交差検証を回し、基準と候補モデルごとの指標を出す。
    Eval,
    /// 採用中モデルで保存範囲を提案し JSON で出す。
    Suggest {
        /// 元動画のパス。
        file: String,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: &Cli) -> anyhow::Result<ExitCode> {
    match &cli.command {
        Command::Probe { .. }
        | Command::Index { .. }
        | Command::Export { .. }
        | Command::Verify { .. }
        | Command::Learn { .. } => {
            anyhow::bail!("このコマンドはまだ実装されていません（R3〜R5 で実装予定）")
        }
    }
}
