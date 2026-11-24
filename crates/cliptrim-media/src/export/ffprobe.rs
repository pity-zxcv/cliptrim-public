//! 検証用の ffprobe 呼び出し（C# `ExportFfprobe.cs` の移植）。
//! JSON 解析は media の `FfprobeDocument` を再利用し、検証だけが必要とする
//! パケット（payload ハッシュ・file offset・編集情報の無視）を追加で読む。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::cancel::CancelToken;
use crate::error::{MediaError, MediaResult, MediaToolError};
use crate::export::packets::{self, ExportPacket};
use crate::probe::document::FfprobeDocument;
use crate::process::{self, ProcessCapture, ProcessPriority};
use crate::tools::{MediaTool, MediaToolKind, MediaToolLocator};

/// 検証用の ffprobe / ffmpeg 実行の失敗（C# `VerificationToolException`）。
/// メッセージは `message + " / " + stderr.Trim()` の形にする。
pub fn verification_tool_error(message: impl Into<String>, standard_error: &str) -> MediaError {
    let message = message.into();
    let trimmed = standard_error.trim();
    let full = if trimmed.is_empty() {
        message
    } else {
        format!("{message} / {trimmed}")
    };
    MediaError::Tool(MediaToolError {
        message: full,
        standard_error: if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        },
    })
}

/// 検証用の ffprobe 呼び出し。ツールは初回使用時に解決して保持する。
pub struct ExportFfprobe {
    locator: Arc<MediaToolLocator>,
    timeout: Duration,
    ffprobe: Mutex<Option<MediaTool>>,
}

impl ExportFfprobe {
    pub fn new(locator: Arc<MediaToolLocator>, timeout: Option<Duration>) -> Self {
        Self {
            locator,
            timeout: timeout.unwrap_or(Duration::from_secs(30 * 60)),
            ffprobe: Mutex::new(None),
        }
    }

    pub fn resolve(&self, cancel: &CancelToken) -> MediaResult<MediaTool> {
        let mut cached = self.ffprobe.lock().unwrap();
        if let Some(tool) = cached.clone() {
            return Ok(tool);
        }
        let tool = self.locator.resolve(MediaToolKind::Ffprobe, cancel)?;
        *cached = Some(tool.clone());
        Ok(tool)
    }

    /// format と stream を読む。
    pub fn get_document(&self, path: &str, cancel: &CancelToken) -> MediaResult<FfprobeDocument> {
        let tool = self.resolve(cancel)?;
        let arguments = vec![
            "-hide_banner".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-print_format".to_string(),
            "json".to_string(),
            "-show_format".to_string(),
            "-show_streams".to_string(),
            path.to_string(),
        ];
        let capture = self.run_to_end(&tool, &arguments, cancel)?;
        FfprobeDocument::parse(&capture.standard_output)
    }

    /// パケット一覧を読む。
    ///
    /// data_hash が不要な経路（検証の本体）は compact 形式で読む。JSON は 5 万パケットで
    /// 十数 MB になり、その生成と解析が検証時間の大半を占めていたため。
    /// 想定と違う出力（キーの欠落・数値でない値など）では JSON 経路へ戻す
    /// （値の取り違えを黙って通さない）。
    pub fn read_packets(
        &self,
        path: &str,
        with_data_hash: bool,
        ignore_edit_list: bool,
        cancel: &CancelToken,
    ) -> MediaResult<Vec<ExportPacket>> {
        if !with_data_hash
            && let Some(compact) = self.read_packets_compact(path, ignore_edit_list, cancel)?
            && let Some(parsed) = packets::try_parse_packets_compact(&compact, file_length(path))
        {
            return Ok(parsed);
        }

        let tool = self.resolve(cancel)?;
        let mut arguments = vec![
            "-hide_banner".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-print_format".to_string(),
            "json".to_string(),
            "-show_packets".to_string(),
            "-show_entries".to_string(),
            format!(
                "packet=stream_index,pts,dts,duration,pos,size,flags{}",
                if with_data_hash { ",data_hash" } else { "" }
            ),
        ];
        if with_data_hash {
            arguments.push("-show_data_hash".to_string());
            arguments.push("sha256".to_string());
        }
        if ignore_edit_list {
            arguments.push("-ignore_editlist".to_string());
            arguments.push("1".to_string());
        }
        arguments.push(path.to_string());
        let capture = self.run_to_end(&tool, &arguments, cancel)?;
        Ok(packets::parse_packets(&capture.standard_output))
    }

    /// パケット一覧を compact 形式で読む。この経路を使えない事情があれば `Ok(None)`。
    fn read_packets_compact(
        &self,
        path: &str,
        ignore_edit_list: bool,
        cancel: &CancelToken,
    ) -> MediaResult<Option<String>> {
        let tool = self.resolve(cancel)?;
        let mut arguments = vec![
            "-hide_banner".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-print_format".to_string(),
            "compact".to_string(),
            "-show_packets".to_string(),
            "-show_entries".to_string(),
            "packet=stream_index,pts,dts,duration,size,pos,flags".to_string(),
        ];
        if ignore_edit_list {
            arguments.push("-ignore_editlist".to_string());
            arguments.push("1".to_string());
        }
        arguments.push(path.to_string());
        match self.run_to_end(&tool, &arguments, cancel) {
            Ok(capture) => Ok(Some(capture.standard_output)),
            // C# は VerificationToolException だけを飲んで null（JSON 経路へ）。
            Err(error) if error.is_tool() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// 復号した映像フレーム数を数える（Strong 検証）。
    pub fn count_decoded_video_frames(&self, path: &str, cancel: &CancelToken) -> MediaResult<i64> {
        let tool = self.resolve(cancel)?;
        let arguments = vec![
            "-hide_banner".to_string(),
            "-v".to_string(),
            "error".to_string(),
            "-print_format".to_string(),
            "json".to_string(),
            "-count_frames".to_string(),
            "-select_streams".to_string(),
            "v:0".to_string(),
            "-show_entries".to_string(),
            "stream=nb_read_frames".to_string(),
            path.to_string(),
        ];
        let capture = self.run_to_end(&tool, &arguments, cancel)?;
        let document: serde_json::Value =
            serde_json::from_str(&capture.standard_output).map_err(|error| {
                verification_tool_error("ffprobe の出力を解釈できませんでした", &error.to_string())
            })?;
        if let Some(streams) = document.get("streams").and_then(|v| v.as_array())
            && let Some(first) = streams.first()
            && let Some(value) = first.get("nb_read_frames")
        {
            match value {
                serde_json::Value::Number(number) => {
                    if let Some(count) = number.as_i64() {
                        return Ok(count);
                    }
                }
                serde_json::Value::String(text) => {
                    if let Ok(count) = text.parse::<i64>() {
                        return Ok(count);
                    }
                }
                _ => {}
            }
        }
        Ok(-1)
    }

    fn run_to_end(
        &self,
        tool: &MediaTool,
        arguments: &[String],
        cancel: &CancelToken,
    ) -> MediaResult<ProcessCapture> {
        let mut command = process::create_command(&tool.executable_path, arguments)?;
        let capture = process::run_to_end(
            &mut command,
            self.timeout,
            Some(ProcessPriority::BelowNormal),
            cancel,
        )
        .map_err(|error| match error {
            MediaError::Tool(tool_error) => verification_tool_error(
                tool_error.message,
                tool_error.standard_error.as_deref().unwrap_or(""),
            ),
            other => other,
        })?;
        if capture.exit_code != 0 {
            return Err(verification_tool_error(
                format!("ffprobe が失敗しました（終了コード {}）", capture.exit_code),
                &capture.standard_error,
            ));
        }
        Ok(capture)
    }
}

fn file_length(path: &str) -> i64 {
    std::fs::metadata(path)
        .map(|m| m.len() as i64)
        .unwrap_or(i64::MAX)
}
