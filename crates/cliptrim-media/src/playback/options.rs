//! mpv の起動条件（C# `ClipTrim.Media.Playback.MpvLaunchOptions`）。
//! technical-spec §2 の推奨引数を既定値にしている。

use std::time::Duration;

/// mpv の起動条件。
#[derive(Debug, Clone)]
pub struct MpvLaunchOptions {
    /// mpv の描画先にする子ウィンドウのハンドル。0 のときは --vo=null のヘッドレスになる。
    pub video_window_handle: isize,
    /// 既定のハードウェアデコード方式。
    pub hwdec_mode: String,
    /// D3D11 アダプター名。None なら D3D11 の既定選択（一般に高性能 GPU）を使う。
    /// 機種名を固定すると、別の GPU を積んだ環境で mpv 自体が起動できなくなる。
    pub d3d11_adapter_name: Option<String>,
    /// 音声出力を使うか。ヘッドレス検証では false にして --ao=null にする。
    pub use_audio_output: bool,
    /// mpv.exe の明示パス。未指定なら `MediaToolLocator` で解決する。
    pub executable_path: Option<String>,
    /// プロセス起動と IPC 接続の上限。設計値は 10 秒。
    pub startup_timeout: Duration,
    /// IPC の 1 要求あたりの応答上限。設計提案は 2 秒。
    pub request_timeout: Duration,
    /// 終了要求（quit）後に待つ上限。これを超えたら kill する。
    pub shutdown_timeout: Duration,
    /// mpv のログをファイルへ出す場合のパス。起動失敗の原因調査用。
    pub log_file_path: Option<String>,
    /// 追加の引数。テストや将来の実験用。
    pub additional_arguments: Vec<String>,
}

impl Default for MpvLaunchOptions {
    fn default() -> Self {
        Self {
            video_window_handle: 0,
            hwdec_mode: "d3d11va".to_string(),
            d3d11_adapter_name: None,
            use_audio_output: true,
            executable_path: None,
            startup_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(2),
            shutdown_timeout: Duration::from_secs(5),
            log_file_path: None,
            additional_arguments: Vec::new(),
        }
    }
}

impl MpvLaunchOptions {
    /// 画面も音声も使わない検証用の既定値。
    pub fn headless() -> Self {
        Self {
            video_window_handle: 0,
            use_audio_output: false,
            ..Default::default()
        }
    }

    /// 起動引数を組み立てる。1 要素を 1 引数として `Command::args` へ渡す前提で、
    /// 空白や日本語を含むパスでも壊れない形にする。
    pub fn build_arguments(
        options: &MpvLaunchOptions,
        ipc_pipe_path: &str,
        video_window_handle: isize,
    ) -> Vec<String> {
        assert!(!ipc_pipe_path.trim().is_empty(), "IPC パイプのパスが空です");

        let mut arguments = vec![
            "--no-config".to_string(),
            "--idle=yes".to_string(),
            "--pause=yes".to_string(),
            "--osc=no".to_string(),
            "--input-default-bindings=no".to_string(),
            // 動画 HWND の上には Lead 作成の透明オーバーレイがあり、クリックはそちらが受ける。
            // mpv 側はウィンドウのキーボード入力も取りに行かない。
            "--input-vo-keyboard=no".to_string(),
            "--terminal=no".to_string(),
            "--msg-level=all=warn".to_string(),
            format!("--input-ipc-server={ipc_pipe_path}"),
        ];

        if video_window_handle != 0 {
            // --wid は符号なし 32bit として渡す。HWND はポインターサイズを維持したまま保持し、
            // ここでだけ 32bit へ切り詰める（負値になる符号拡張を避けるため u32 を経由する）。
            let handle_value = video_window_handle as i64 as u32;
            arguments.push(format!("--wid={handle_value}"));
            arguments.push("--vo=gpu".to_string());
            arguments.push("--gpu-api=d3d11".to_string());
            arguments.push("--gpu-context=d3d11".to_string());
            arguments.push("--d3d11-output-mode=window".to_string());
            if !options.hwdec_mode.trim().is_empty() {
                arguments.push(format!("--hwdec={}", options.hwdec_mode));
            }
            if let Some(adapter) = &options.d3d11_adapter_name
                && !adapter.trim().is_empty()
            {
                arguments.push(format!("--d3d11-adapter={adapter}"));
            }
        } else {
            // ウィンドウが無い場合のヘッドレス。IPC の往復だけを検証できる。
            arguments.push("--vo=null".to_string());
            arguments.push("--hwdec=no".to_string());
        }

        if !options.use_audio_output {
            arguments.push("--ao=null".to_string());
        }
        if let Some(log_file) = &options.log_file_path
            && !log_file.trim().is_empty()
        {
            arguments.push(format!("--log-file={log_file}"));
        }
        arguments.extend(options.additional_arguments.iter().cloned());
        arguments
    }
}
