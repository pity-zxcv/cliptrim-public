mod ci_skip;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use hl_render::synthetic::{write_synthetic_av_video, write_synthetic_video_with_offset};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

fn workspace() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hl-mcp-it-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn editlist_with_path(video_path: &str) -> Value {
    json!({
        "schemaVersion": 1,
        "project": {
            "output": {"width": 1920, "height": 1080, "fps": {"num": 60, "den": 1}, "codec": "h264", "bitrate": 36000000, "encoder": "hardware"},
            "audioPolicy": "mute"
        },
        "sources": [{
            "id": "src", "path": video_path, "fps": 30.0, "width": 320, "height": 192,
            "duration": {"value": 2, "rate": 1}, "colorSpace": "bt709Limited", "sourceType": "replayPov"
        }],
        "tracks": [{"id": "v", "kind": "video", "clips": [{
            "id": "c0", "sourceId": "src",
            "sourceRange": {"start": {"value": 0, "rate": 1}, "duration": {"value": 2, "rate": 1}},
            "timeMap": {"keyframes": [{"t": {"value": 0, "rate": 1}, "speed": 1.0, "ease": "linear"}]},
            "frameSynthesis": {"mode": "nearest"}
        }]}]
    })
}

fn editlist(video_path: &Path) -> Value {
    editlist_with_path(&video_path.to_string_lossy())
}

static GPU_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct McpChild {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpChild {
    async fn spawn(workspace: &Path) -> Result<Self> {
        let exe = env!("CARGO_BIN_EXE_hl-mcp");
        let mut child = Command::new(exe)
            .arg("--workspace")
            .arg(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = child.stdin.take().context("stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("stdout")?);
        Ok(Self {
            child,
            stdin,
            stdout,
            next_id: 1,
        })
    }

    async fn request_raw(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.stdin
            .write_all(serde_json::to_string(&message)?.as_bytes())
            .await?;
        self.stdin.write_all(b"\n").await?;
        self.stdin.flush().await?;
        let mut line = String::new();
        timeout(Duration::from_secs(90), self.stdout.read_line(&mut line)).await??;
        if line.trim().is_empty() {
            bail!("empty MCP response for {method}");
        }
        Ok(serde_json::from_str(&line)?)
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let response = self.request_raw(method, params).await?;
        if let Some(error) = response.get("error") {
            bail!("MCP error for {method}: {error}");
        }
        Ok(response.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn notify(&mut self, method: &str) -> Result<()> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": {}});
        self.stdin
            .write_all(serde_json::to_string(&message)?.as_bytes())
            .await?;
        self.stdin.write_all(b"\n").await?;
        self.stdin.flush().await?;
        Ok(())
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let result = self
            .request("tools/call", json!({"name": name, "arguments": arguments}))
            .await?;
        if result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            bail!("tool {name} failed: {result}");
        }
        Ok(result.get("structuredContent").cloned().unwrap_or(result))
    }

    async fn call_tool_failure(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let response = self
            .request_raw("tools/call", json!({"name": name, "arguments": arguments}))
            .await?;
        if let Some(error) = response.get("error") {
            bail!("tool {name} unexpectedly returned a JSON-RPC error: {error}");
        }
        let result = response.get("result").cloned().unwrap_or(Value::Null);
        if !result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            bail!("tool {name} did not return an isError tool result: {result}");
        }
        Ok(result)
    }
}

fn assert_tool_error_shape(result: &Value, expected_code: &str) {
    let structured = result
        .get("structuredContent")
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("missing structuredContent error object: {result}"));
    assert_eq!(
        structured.get("code").and_then(Value::as_str),
        Some(expected_code),
        "{result}"
    );
    for key in ["message", "next", "retryable"] {
        assert!(structured.contains_key(key), "missing {key}: {result}");
    }
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let message = structured["message"].as_str().unwrap_or_default();
    assert!(text.contains(message), "text lacks message: {result}");
    assert!(text.contains("Next:"), "text lacks next action: {result}");
    assert!(
        text.contains(&format!("\"code\": \"{expected_code}\"")),
        "text lacks JSON details: {result}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stdio_server_runs_required_tool_flow() -> Result<()> {
    if ci_skip::should_skip_gpu() {
        return Ok(());
    }
    let _gpu_guard = GPU_TEST_LOCK.lock().await;
    let workspace = workspace();
    let video = workspace.join("synthetic.mp4");
    write_synthetic_av_video(&video, 320, 192, 30, 60)?;
    let edit = editlist(&video);

    let mut mcp = McpChild::spawn(&workspace).await?;
    let initialize = mcp
        .request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "hl-mcp-integration-test", "version": "0.1"}
            }),
        )
        .await?;
    assert!(
        initialize.get("serverInfo").is_some(),
        "initialize: {initialize}"
    );
    mcp.notify("notifications/initialized").await?;

    let tools = mcp.request("tools/list", json!({})).await?;
    let names = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect::<Vec<_>>();
    for expected in [
        "inspect_editlist",
        "analyze_media",
        "get_frames",
        "set_editlist",
        "validate_editlist",
        "render_proxy_segment",
        "get_rendered_frames",
        "list_styles",
        "apply_style",
        "analyze_media_batch",
        "get_analysis_batch_status",
        "scaffold_editlist",
        "create_clip_from_kill_event",
        "get_kill_review",
        "set_kill_review_status",
        "add_manual_kill",
        "import_beat_markers",
        "align_clip_to_beat",
        "draft_edit",
        "add_audio_track",
        "set_project_output",
        "set_lut",
        "list_analysis_events",
        "set_kill_review_statuses",
        "render_export",
        "get_render_export_status",
        "cancel_render_export",
        "synthesize_bgm",
        "inspect_rendered_media",
        "add_manual_kills",
        "copy_artifacts",
        "preview_delivery_modes",
    ] {
        assert!(names.contains(&expected), "missing {expected} in {names:?}");
    }
    assert_eq!(names.len(), 33, "unexpected tools: {names:?}");

    let analysis = mcp.call_tool("analyze_media", json!({
        "path": video.to_string_lossy(), "maxDurationSeconds": 1.0, "sampleFps": 2.0, "sampleWidth": 160
    })).await?;
    assert!(
        analysis.get("analysis").is_none(),
        "default analyze response must stay summarized: {analysis}"
    );
    assert!(analysis["summary"]["mediaPath"].as_str().is_some());
    assert!(analysis["summary"]["video"]["width"].as_u64() == Some(320));
    let output_path = analysis["outputPath"].as_str().unwrap().to_string();
    let cache_metadata = PathBuf::from(&output_path).with_extension("cache.json");
    assert!(
        cache_metadata.exists(),
        "cache metadata missing: {}",
        cache_metadata.display()
    );

    let cached = mcp.call_tool("analyze_media", json!({
        "path": video.to_string_lossy(), "maxDurationSeconds": 1.0, "sampleFps": 2.0, "sampleWidth": 160
    })).await?;
    assert_eq!(cached["cached"], true);

    let different_options = mcp.call_tool("analyze_media", json!({
        "path": video.to_string_lossy(), "maxDurationSeconds": 1.0, "sampleFps": 4.0, "sampleWidth": 160, "includeAnalysis": true
    })).await?;
    assert_eq!(different_options["cached"], false);
    assert_eq!(different_options["analysis"]["video"]["sampleFps"], 4.0);

    let outside_editlist =
        std::env::temp_dir().join(format!("hl-mcp-outside-{}.json", std::process::id()));
    std::fs::write(&outside_editlist, serde_json::to_string_pretty(&edit)?)?;
    let outside_render = mcp
        .call_tool_failure(
            "render_proxy_segment",
            json!({"editlistPath": outside_editlist.to_string_lossy(), "start": 0.0, "end": 0.2}),
        )
        .await?;
    assert_tool_error_shape(&outside_render, "outside_workspace");

    let set = mcp
        .call_tool(
            "set_editlist",
            json!({"path": "editlist.json", "editlist": edit}),
        )
        .await?;
    assert_eq!(set["written"], true);
    assert!(set["transactionId"].as_str().is_some());
    let receipt = PathBuf::from(set["receiptPath"].as_str().unwrap());
    assert!(receipt.exists(), "receipt missing: {}", receipt.display());

    let inspected = mcp
        .call_tool("inspect_editlist", json!({"path": "editlist.json"}))
        .await?;
    assert_eq!(inspected["summary"]["clips"], 1);
    let validated = mcp
        .call_tool("validate_editlist", json!({"path": "editlist.json"}))
        .await?;
    assert_eq!(validated["validation"]["valid"], true);
    assert!(validated.get("audioAlignment").is_none(), "{validated}");
    assert!(validated["beatAlignmentSummary"].is_object(), "{validated}");
    assert!(
        Path::new(validated["detailsPath"].as_str().unwrap()).exists(),
        "{validated}"
    );

    let audio_added = mcp
        .call_tool(
            "add_audio_track",
            json!({
                "editlistPath": "editlist.json",
                "path": "synthetic.mp4",
                "audioTrackId": "music",
                "start": 0.2,
                "volume": 0.8
            }),
        )
        .await?;
    assert_eq!(audio_added["written"], true, "{audio_added}");
    assert_eq!(audio_added["audioTrackId"], "music");
    let normalized_audio = audio_added["normalizedPath"].as_str().unwrap();
    assert!(!normalized_audio.contains("//?/") && !normalized_audio.contains("\\\\?\\"));

    let output_set = mcp
        .call_tool(
            "set_project_output",
            json!({
                "editlistPath": "editlist.json",
                "width": 1080,
                "height": 1920,
                "fps": 60.0,
                "deliveryAspect": "9:16"
            }),
        )
        .await?;
    assert_eq!(output_set["written"], true, "{output_set}");
    assert_eq!(output_set["output"]["width"], 1080);
    assert_eq!(output_set["delivery"]["aspect"], "9:16");

    let lut_path = workspace.join("look.cube");
    let lut_text = "LUT_3D_SIZE 17\n".to_string() + &"0 0 0\n".repeat(17usize.pow(3));
    std::fs::write(&lut_path, lut_text)?;
    let lut_set = mcp
        .call_tool(
            "set_lut",
            json!({
                "editlistPath": "editlist.json",
                "path": "look.cube",
                "intensity": 0.5
            }),
        )
        .await?;
    assert_eq!(lut_set["written"], true, "{lut_set}");
    assert_eq!(lut_set["target"], "project");
    assert_eq!(lut_set["lut"]["intensity"], 0.5);

    let styles = mcp.call_tool("list_styles", json!({})).await?;
    assert_eq!(styles["styles"].as_array().unwrap().len(), 6);
    let applied = mcp
        .call_tool(
            "apply_style",
            json!({
                "editlistPath": "editlist.json",
                "styleId": "frost-velocity",
                "sourceId": "src",
                "sourceTime": 1.0,
                "grade": "multi"
            }),
        )
        .await?;
    assert_eq!(applied["written"], true, "{applied}");
    assert!(applied["transactionId"].as_str().is_some());
    assert_eq!(applied["application"]["createdClip"], false);
    assert!(
        applied["application"]["density"]["effectsPer10Seconds"]
            .as_f64()
            .unwrap()
            > 0.0
    );
    let reapplied = mcp
        .call_tool(
            "apply_style",
            json!({
                "editlistPath": "editlist.json",
                "styleId": "frost-velocity",
                "clipId": "c0",
                "anchorSourceTime": 1.0
            }),
        )
        .await?;
    assert_eq!(reapplied["application"]["grade"], "multi", "{reapplied}");
    assert_eq!(
        reapplied["gradeSource"], "preserved-from-existing-impact",
        "{reapplied}"
    );

    let inspected_after_style = mcp
        .call_tool("inspect_editlist", json!({"path": "editlist.json"}))
        .await?;
    assert_eq!(
        inspected_after_style["editlist"]["tracks"][0]["clips"][0]["effects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let rendered = mcp
        .call_tool(
            "render_proxy_segment",
            json!({
                "editlistPath": "editlist.json",
                "width": 640, "height": 360, "fps": 10.0
            }),
        )
        .await?;
    assert_eq!(rendered["rendered"], true, "{rendered}");
    assert_eq!(rendered["wholeTimeline"], true, "{rendered}");
    assert!(rendered["end"].as_f64().unwrap() > 1.5, "{rendered}");
    let rendered_path = rendered["outputPath"].as_str().unwrap().to_string();
    assert!(Path::new(&rendered_path).exists());

    let delivery_preview = mcp
        .call_tool(
            "preview_delivery_modes",
            json!({
                "editlistPath": "editlist.json",
                "time": 1.0,
                "width": 108,
                "height": 192,
                "fps": 5.0,
                "durationSeconds": 0.2,
                "outputDir": "renders/delivery-test"
            }),
        )
        .await?;
    assert_eq!(delivery_preview["compared"], true, "{delivery_preview}");
    assert_eq!(
        delivery_preview["layout"]["left"], "cropCenter",
        "{delivery_preview}"
    );
    assert!(
        Path::new(delivery_preview["comparisonPath"].as_str().unwrap()).exists(),
        "{delivery_preview}"
    );

    let bgm = mcp.call_tool("synthesize_bgm", json!({
        "outputPath": "generated/bgm.wav", "bpm": 128.0, "durationSeconds": 0.6, "intensity": 0.7
    })).await?;
    assert!(
        Path::new(bgm["outputPath"].as_str().unwrap()).exists(),
        "{bgm}"
    );
    let bgm_inspect = mcp
        .call_tool(
            "inspect_rendered_media",
            json!({
                "path": "generated/bgm.wav", "sampleCount": 1
            }),
        )
        .await?;
    assert!(bgm_inspect["audio"].is_object(), "{bgm_inspect}");

    let export = mcp.call_tool("render_export", json!({
        "editlistPath": "editlist.json", "outputPath": "renders/final.mp4", "wait": true,
        "variants": [
            {"name": "wide", "width": 1920, "height": 1080, "fps": 30.0, "deliveryAspect": "16:9", "deliveryMode": "cropCenter"},
            {"name": "vertical", "width": 1080, "height": 1920, "fps": 30.0, "deliveryAspect": "9:16", "deliveryMode": "cropCenter"}
        ]
    })).await?;
    assert_eq!(export["status"], "completed", "{export}");
    assert_eq!(export["editlistMutated"], false, "{export}");
    let exact = export["exactOutputPaths"].as_array().unwrap();
    assert_eq!(exact.len(), 2, "{export}");
    for path in exact {
        assert!(
            Path::new(path.as_str().unwrap()).exists(),
            "missing exact export {path}"
        );
    }
    let exported_inspect = mcp
        .call_tool(
            "inspect_rendered_media",
            json!({
                "path": exact[0].as_str().unwrap(), "sampleCount": 2
            }),
        )
        .await?;
    assert_eq!(
        exported_inspect["video"]["width"], 1920,
        "{exported_inspect}"
    );
    assert!(
        exported_inspect["durationSeconds"].as_f64().unwrap() > 0.5,
        "{exported_inspect}"
    );
    assert_eq!(
        exported_inspect["streams"][1]["codecName"], "aac",
        "{exported_inspect}"
    );
    // Real rendered AAC must satisfy the delivery loudness safety target:
    // true peak at or below -1 dBTP, with LUFS measurement reported.
    let true_peak = exported_inspect["audio"]["truePeakDbtp"]
        .as_f64()
        .unwrap_or_else(|| panic!("missing truePeakDbtp: {exported_inspect}"));
    assert!(
        true_peak <= -0.99,
        "rendered export true peak {true_peak} dBTP exceeds -1 dBTP: {exported_inspect}"
    );
    assert!(
        exported_inspect["audio"]["integratedLoudnessLufs"]
            .as_f64()
            .is_some(),
        "{exported_inspect}"
    );
    assert!(
        exported_inspect["streams"][1]["channels"].as_u64().unwrap() >= 1,
        "{exported_inspect}"
    );
    assert!(
        exported_inspect["streams"][1]["sampleRate"]
            .as_u64()
            .unwrap()
            >= 44_100,
        "{exported_inspect}"
    );

    let outside_dir =
        std::env::temp_dir().join(format!("hl-mcp-artifacts-{}", uuid::Uuid::new_v4()));
    let outside_output = outside_dir.join("outside-export.mp4");
    let outside_export = mcp.call_tool("render_export", json!({
        "editlistPath": "editlist.json", "outputPath": outside_output.to_string_lossy(), "wait": true,
        "variants": [{"name": "small", "width": 1080, "height": 1920, "fps": 24.0}]
    })).await?;
    assert_eq!(outside_export["status"], "completed", "{outside_export}");
    assert!(outside_output.exists(), "{outside_export}");
    let copy_dir = outside_dir.join("copied");
    let copied = mcp
        .call_tool(
            "copy_artifacts",
            json!({"sources": [outside_output.to_string_lossy()], "outputDir": copy_dir.to_string_lossy()}),
        )
        .await?;
    assert_eq!(copied["fileCount"], 1, "{copied}");
    assert!(copy_dir.join("outside-export.mp4").exists(), "{copied}");

    let cancel_start = mcp
        .call_tool(
            "render_export",
            json!({
                "editlistPath": "editlist.json", "outputPath": "renders/cancel.mp4", "wait": false
            }),
        )
        .await?;
    let cancel_id = cancel_start["jobId"].as_str().unwrap().to_string();
    let cancel = mcp
        .call_tool("cancel_render_export", json!({"jobId": cancel_id}))
        .await?;
    assert_eq!(cancel["cancelRequested"], true, "{cancel}");

    let frames = mcp.call_tool("get_rendered_frames", json!({
        "videoPath": rendered_path, "times": [0.1], "width": 160, "outputDir": "rendered-frames-test"
    })).await?;
    assert_eq!(frames["frames"].as_array().unwrap().len(), 1);
    assert!(Path::new(frames["frames"][0].as_str().unwrap()).exists());

    let _ = std::fs::remove_file(&outside_editlist);
    mcp.child.kill().await.ok();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proxy_segment_rebases_media_paths_and_preserves_existing_artifacts() -> Result<()> {
    if ci_skip::should_skip_gpu() {
        return Ok(());
    }
    let _gpu_guard = GPU_TEST_LOCK.lock().await;
    let workspace = workspace();
    let project = workspace.join("project");
    let renders = workspace.join("renders");
    std::fs::create_dir_all(project.join("media"))?;
    std::fs::create_dir_all(renders.join("media"))?;

    let correct_video = project.join("media").join("same.mp4");
    let decoy_video = renders.join("media").join("same.mp4");
    write_synthetic_video_with_offset(&correct_video, 320, 192, 30, 60, 0)?;
    write_synthetic_video_with_offset(&decoy_video, 320, 192, 30, 60, 100)?;
    assert_ne!(
        std::fs::read(&correct_video)?,
        std::fs::read(&decoy_video)?,
        "test needs distinct same-name videos"
    );

    let editlist_path = project.join("editlist.json");
    let edit = editlist_with_path("media/same.mp4");
    std::fs::write(&editlist_path, serde_json::to_string_pretty(&edit)?)?;
    let original_editlist_bytes = std::fs::read(&editlist_path)?;

    let requested_output = renders.join("proxy.mp4");
    let existing_mp4 = b"existing mp4 bytes".to_vec();
    std::fs::write(&requested_output, &existing_mp4)?;
    let stale_segment = renders.join("proxy.segment.editlist.json");
    let existing_segment = b"existing segment json bytes".to_vec();
    std::fs::write(&stale_segment, &existing_segment)?;

    let mut mcp = McpChild::spawn(&workspace).await?;
    mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "hl-mcp-artifact-test", "version": "0.1"}
        }),
    )
    .await?;
    mcp.notify("notifications/initialized").await?;

    let rendered = mcp
        .call_tool(
            "render_proxy_segment",
            json!({
                "editlistPath": "project/editlist.json",
                "start": 0.0,
                "end": 0.6,
                "width": 320,
                "height": 192,
                "fps": 10.0,
                "outputPath": "renders/proxy.mp4"
            }),
        )
        .await?;
    assert_eq!(rendered["rendered"], true, "{rendered}");
    let transaction_id = rendered["transactionId"].as_str().unwrap();
    let output_path = PathBuf::from(rendered["outputPath"].as_str().unwrap());
    let segment_path = PathBuf::from(rendered["segmentEditlistPath"].as_str().unwrap());
    assert_ne!(output_path, requested_output);
    assert_ne!(segment_path, stale_segment);
    assert!(
        output_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(transaction_id),
        "output is not job-specific: {}",
        output_path.display()
    );
    assert!(
        segment_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(transaction_id),
        "segment EditList is not job-specific: {}",
        segment_path.display()
    );
    assert!(output_path.exists());
    assert!(segment_path.exists());
    assert_eq!(std::fs::read(&requested_output)?, existing_mp4);
    assert_eq!(std::fs::read(&stale_segment)?, existing_segment);
    assert_eq!(std::fs::read(&editlist_path)?, original_editlist_bytes);

    let segment_json: Value = serde_json::from_slice(&std::fs::read(&segment_path)?)?;
    let rebased_source = segment_json["sources"][0]["path"]
        .as_str()
        .expect("segment source path");
    assert!(
        !PathBuf::from(rebased_source).is_absolute(),
        "rebased source should stay relative inside the workspace: {rebased_source}"
    );
    let resolved = segment_path
        .parent()
        .unwrap()
        .join(rebased_source)
        .canonicalize()?;
    assert_eq!(resolved, correct_video.canonicalize()?);
    assert_ne!(resolved, decoy_video.canonicalize()?);

    mcp.child.kill().await.ok();
    Ok(())
}

fn stable_analysis_event_id(index: usize, kind: &str, time: f64, confidence: f64) -> String {
    let hash = Sha256::digest(format!("{index}:{kind}:{time:.6}:{confidence:.6}").as_bytes());
    let short = hash
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("event-{index:04}-{}", &short[..8])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn analysis_batch_scaffold_kill_clip_beats_and_structured_errors() -> Result<()> {
    if ci_skip::should_skip_gpu() {
        return Ok(());
    }
    let _gpu_guard = GPU_TEST_LOCK.lock().await;
    let workspace = workspace();
    let video_a = workspace.join("batch-a.mp4");
    let video_b = workspace.join("batch-b.mp4");
    write_synthetic_av_video(&video_a, 320, 192, 30, 60)?;
    std::fs::copy(&video_a, &video_b)?;

    let mut mcp = McpChild::spawn(&workspace).await?;
    mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "hl-mcp-ai-flow-test", "version": "0.1"}
        }),
    )
    .await?;
    mcp.notify("notifications/initialized").await?;

    let batch = mcp
        .call_tool(
            "analyze_media_batch",
            json!({
                "items": [
                    {"path": video_a.to_string_lossy(), "maxDurationSeconds": 1.2, "sampleFps": 1.0, "sampleWidth": 160},
                    {"path": video_b.to_string_lossy(), "maxDurationSeconds": 1.2, "sampleFps": 1.0, "sampleWidth": 160}
                ],
                "maxConcurrency": 8,
                "wait": true
            }),
        )
        .await?;
    assert_eq!(batch["progress"]["total"], 2, "{batch}");
    assert_eq!(batch["progress"]["completed"], 2, "{batch}");
    assert!(batch["concurrency"].as_u64().unwrap() <= 4, "{batch}");
    let job_id = batch["jobId"].as_str().unwrap().to_string();
    let first_output = batch["items"][0]["outputPath"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(Path::new(&first_output).exists());

    let status = mcp
        .call_tool(
            "get_analysis_batch_status",
            json!({"jobId": job_id, "includeAnalyses": false}),
        )
        .await?;
    assert_eq!(status["status"], "completed", "{status}");
    assert_eq!(status["progress"]["finished"], 2, "{status}");
    assert!(status["items"][0].get("analysis").is_none(), "{status}");

    let mut analysis_json: Value = serde_json::from_slice(&std::fs::read(&first_output)?)?;
    analysis_json["events"] = json!([{
        "time": 0.8,
        "type": "ownKillCandidate",
        "confidence": 0.9,
        "details": {"test": true}
    }]);
    analysis_json["audio"] = json!({
        "sampleRate": 48000,
        "channels": 2,
        "durationSeconds": 4.0,
        "envelope": {"hopSeconds": 0.01, "rms": [], "peak": []},
        "onsetStrength": {"hopSeconds": 0.01, "values": []},
        "onsets": [],
        "tempo": {"bpm": 120.0, "confidence": 1.0},
        "beats": [
            {"time": 0.5, "strength": 1.0, "beatIndex": 0},
            {"time": 1.0, "strength": 1.5, "beatIndex": 1}
        ],
        "downbeats": [{"time": 1.0, "strength": 1.5, "beatIndex": 1}]
    });
    std::fs::write(&first_output, serde_json::to_vec_pretty(&analysis_json)?)?;

    let scaffold = mcp
        .call_tool(
            "scaffold_editlist",
            json!({
                "analyses": [{"analysisPath": &first_output}],
                "path": "kill-edit.json",
                "outputWidth": 1920,
                "outputHeight": 1080,
                "outputFps": 30.0
            }),
        )
        .await?;
    assert_eq!(scaffold["written"], true, "{scaffold}");
    let destination = workspace.join("kill-edit.json");
    let original = std::fs::read(&destination)?;
    let rejected = mcp
        .call_tool_failure(
            "scaffold_editlist",
            json!({
                "analyses": [{"analysisPath": &first_output}], "path": "kill-edit.json"
            }),
        )
        .await?;
    assert_tool_error_shape(&rejected, "output_exists");
    assert_eq!(std::fs::read(destination)?, original);
    assert_eq!(
        scaffold["editlist"]["sources"][0]["width"], 320,
        "{scaffold}"
    );
    assert_eq!(
        scaffold["editlist"]["sources"][0]["height"], 192,
        "{scaffold}"
    );
    assert_eq!(
        scaffold["editlist"]["sources"][0]["sourceType"], "replayPov",
        "{scaffold}"
    );

    let event_id = stable_analysis_event_id(0, "ownKillCandidate", 0.8, 0.9);
    let bad = mcp
        .request_raw(
            "tools/call",
            json!({
                "name": "create_clip_from_kill_event",
                "arguments": {
                    "editlistPath": "kill-edit.json",
                    "analysisPath": &first_output,
                    "eventId": "not-an-event"
                }
            }),
        )
        .await?;
    let bad_text = bad.to_string();
    assert!(bad_text.contains("unknown_event_id"), "{bad}");
    assert!(bad_text.contains("eventId"), "{bad}");
    assert!(bad_text.contains("Copy an id"), "{bad}");

    let created = mcp
        .call_tool(
            "create_clip_from_kill_event",
            json!({
                "editlistPath": "kill-edit.json",
                "analysisPath": &first_output,
                "eventId": &event_id,
                "preSeconds": 0.2,
                "postSeconds": 0.8
            }),
        )
        .await?;
    assert_eq!(created["written"], true, "{created}");
    assert_eq!(created["clip"]["created_clip"], true, "{created}");
    let clip_id = created["clip"]["clip_id"].as_str().unwrap().to_string();

    let reused = mcp
        .call_tool(
            "create_clip_from_kill_event",
            json!({
                "editlistPath": "kill-edit.json",
                "analysisPath": &first_output,
                "eventId": &event_id,
                "preSeconds": 0.2,
                "postSeconds": 0.8,
                "reuseExisting": true
            }),
        )
        .await?;
    assert_eq!(reused["clip"]["created_clip"], false, "{reused}");
    assert_eq!(reused["clip"]["clip_id"], clip_id, "{reused}");

    let inspected = mcp
        .call_tool("inspect_editlist", json!({"path": "kill-edit.json"}))
        .await?;
    let mut with_audio = inspected["editlist"].clone();
    with_audio["audioTracks"] = json!([{
        "id": "music",
        "path": video_a.to_string_lossy(),
        "start": {"value": 0, "rate": 1000000},
        "sourceStart": {"value": 0, "rate": 1000000},
        "volume": 1.0
    }]);
    let set = mcp
        .call_tool(
            "set_editlist",
            json!({"path": "kill-edit.json", "editlist": with_audio}),
        )
        .await?;
    assert_eq!(set["written"], true, "{set}");

    let imported = mcp
        .call_tool(
            "import_beat_markers",
            json!({
                "editlistPath": "kill-edit.json",
                "analysisPath": &first_output,
                "audioTrackId": "music"
            }),
        )
        .await?;
    assert_eq!(imported["written"], true, "{imported}");
    assert!(imported["imported"].as_u64().unwrap() >= 2, "{imported}");
    assert!(
        imported["markerIds"].as_array().unwrap().len() >= 2,
        "{imported}"
    );

    let manual = mcp
        .call_tool(
            "add_manual_kill",
            json!({"analysisPath": &first_output, "time": 1.4}),
        )
        .await?;
    assert_eq!(manual["added"], true, "{manual}");
    assert!(manual["labelPath"].as_str().is_some(), "{manual}");

    let corrected = mcp
        .call_tool(
            "set_kill_review_status",
            json!({
                "analysisPath": &first_output,
                "time": 0.8,
                "kind": "ownKillCandidate",
                "status": "confirmed",
                "correctedTime": 0.82,
                "confidence": 0.9
            }),
        )
        .await?;
    assert_eq!(corrected["written"], true, "{corrected}");
    assert_eq!(
        corrected["candidate"]["correctedTime"].as_f64(),
        Some(0.82),
        "{corrected}"
    );

    let batch_review = mcp
        .call_tool(
            "set_kill_review_statuses",
            json!({
                "analysisPath": &first_output,
                "updates": [{
                    "time": 0.8,
                    "kind": "ownKillCandidate",
                    "status": "confirmed",
                    "correctedTime": 0.82,
                    "markAsOwnKill": true,
                    "confidence": 0.9
                }]
            }),
        )
        .await?;
    assert_eq!(batch_review["atomic"], true, "{batch_review}");
    assert_eq!(batch_review["updateCount"], 1, "{batch_review}");
    assert_eq!(
        batch_review["results"][0]["markAsOwnKill"], true,
        "{batch_review}"
    );
    assert_eq!(
        batch_review["results"][0]["promotionLineage"]["promotedFrom"]["kind"], "ownKillCandidate",
        "{batch_review}"
    );
    assert!(
        batch_review["results"][0]["ownKillCandidate"].is_object(),
        "{batch_review}"
    );

    let manual_batch = mcp
        .call_tool(
            "add_manual_kills",
            json!({"analysisPath": &first_output, "times": [1.5, 1.6]}),
        )
        .await?;
    assert_eq!(manual_batch["atomic"], true, "{manual_batch}");
    assert_eq!(manual_batch["addedCount"], 2, "{manual_batch}");

    let review = mcp
        .call_tool("get_kill_review", json!({"analysisPath": &first_output}))
        .await?;
    assert_eq!(
        review["candidates"].as_array().unwrap().len(),
        5,
        "{review}"
    );
    // The manualKill promoted from the ownKillCandidate at 0.8s (corrected to
    // 0.82s) must carry lineage back to the detected row it was promoted from.
    let promoted = review["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| {
            candidate["manual"] == true
                && (candidate["time"].as_f64().unwrap_or(0.0) - 0.82).abs() < 0.05
        })
        .unwrap_or_else(|| panic!("no manual candidate near 0.82: {review}"));
    assert_eq!(
        promoted["promotedFrom"]["kind"], "ownKillCandidate",
        "{review}"
    );
    assert!(
        review["allowedStatuses"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "unreviewed"),
        "{review}"
    );
    assert!(
        Path::new(review["reviewMetaPath"].as_str().unwrap()).exists(),
        "{review}"
    );
    assert!(
        review["labelCounts"]["events"].as_u64().unwrap() >= 2,
        "{review}"
    );

    let draft = mcp
        .call_tool(
            "draft_edit",
            json!({
                "editlistPath": "kill-edit.json",
                "analysisPaths": [&first_output],
                "includeDetails": true,
                "options": {"preSeconds": 0.5, "postSeconds": 0.4, "clusterGapSeconds": 3.0, "minConfidence": 0.0, "trimSlackSeconds": 0.2, "beatLookaheadSeconds": 1.0, "strongBeatMinWeight": 0.95}
            }),
        )
        .await?;
    let candidates = draft["draft"]["candidates"].as_array().unwrap();
    assert!(
        candidates
            .iter()
            .any(|candidate| { candidate["kind"] == "manualKill" && candidate["manual"] == true }),
        "{draft}"
    );
    assert!(
        candidates.iter().any(|candidate| {
            candidate["kind"] == "ownKillCandidate"
                && (candidate["sourceTime"].as_f64().unwrap() - 0.82).abs() < 0.001
        }),
        "{draft}"
    );

    let rejected = mcp
        .call_tool(
            "set_kill_review_status",
            json!({
                "analysisPath": &first_output,
                "time": 0.8,
                "kind": "ownKillCandidate",
                "status": "rejected",
                "confidence": 0.9
            }),
        )
        .await?;
    assert_eq!(rejected["written"], true, "{rejected}");
    let draft_rejected = mcp
        .call_tool(
            "draft_edit",
            json!({
                "editlistPath": "kill-edit.json",
                "analysisPaths": [&first_output],
                "includeDetails": true,
                "options": {"preSeconds": 0.5, "postSeconds": 0.4, "clusterGapSeconds": 3.0, "minConfidence": 0.0, "trimSlackSeconds": 0.2, "beatLookaheadSeconds": 1.0, "strongBeatMinWeight": 0.95}
            }),
        )
        .await?;
    assert!(
        draft_rejected["draft"]["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|candidate| {
                candidate["kind"] == "ownKillCandidate" && candidate["status"] == "skippedRejected"
            }),
        "{draft_rejected}"
    );

    let aligned = mcp
        .call_tool(
            "align_clip_to_beat",
            json!({
                "editlistPath": "kill-edit.json",
                "clipId": clip_id,
                "analysisPath": &first_output,
                "eventId": &event_id
            }),
        )
        .await?;
    assert_eq!(aligned["written"], true, "{aligned}");
    assert!(
        aligned["alignment"]["after_deviation_ms"]
            .as_f64()
            .unwrap()
            .abs()
            < 1.0,
        "{aligned}"
    );
    assert!(
        aligned["alignment"]["target_output_time"].as_f64().unwrap() > 0.0,
        "{aligned}"
    );

    mcp.child.kill().await.ok();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn draft_edit_requires_preview_token_then_adopts_atomically() -> Result<()> {
    let workspace = workspace();
    let video = workspace.join("draft-source.mp4");
    std::fs::write(&video, b"original video")?;
    let video_text = video.to_string_lossy().replace('\\', "/");
    let markers = (0..=80)
        .map(|index| {
            let downbeat = index % 4 == 0;
            json!({
                "id": format!("marker-{}", index + 1),
                "at": {"value": index * 500, "rate": 1000},
                "kind": if downbeat { "downbeat" } else { "snare" },
                "weight": if downbeat { 1.2 } else { 0.6 }
            })
        })
        .collect::<Vec<_>>();
    let edit = json!({
        "schemaVersion": 1,
        "project": {
            "output": {"width": 1920, "height": 1080, "fps": {"num": 60, "den": 1}, "codec": "h264", "bitrate": 24000000, "encoder": "hardware"},
            "audioPolicy": "mute"
        },
        "sources": [{
            "id": "src", "path": video_text, "fps": 240.0, "width": 1920, "height": 1080,
            "duration": {"value": 40, "rate": 1}, "colorSpace": "bt709Limited", "sourceType": "replayPov"
        }],
        "tracks": [{"id": "v", "kind": "video", "clips": [{
            "id": "clip-1", "sourceId": "src",
            "sourceRange": {"start": {"value": 0, "rate": 1}, "duration": {"value": 1, "rate": 1}},
            "timeMap": {"keyframes": [{"t": {"value": 0, "rate": 1}, "speed": 1.0, "ease": "linear"}]},
            "frameSynthesis": {"mode": "nearest"}
        }]}],
        "markers": markers
    });
    let analysis_path = workspace.join("draft.analysis.json");
    let analysis = json!({
        "schemaVersion": 1,
        "media": {"path": video_text, "fileSize": 1, "durationSeconds": 40.0, "container": "mp4"},
        "events": [
            {"time": 10.0, "type": "ownKillCandidate", "confidence": 0.8, "details": {}},
            {"time": 11.2, "type": "ownKillCandidate", "confidence": 0.85, "details": {}},
            {"time": 25.0, "type": "ownKillCandidate", "confidence": 0.75, "details": {}}
        ]
    });
    std::fs::write(&analysis_path, serde_json::to_string_pretty(&analysis)?)?;

    let mut mcp = McpChild::spawn(&workspace).await?;
    mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "hl-mcp-draft-test", "version": "0.1"}
        }),
    )
    .await?;
    mcp.notify("notifications/initialized").await?;
    for path in ["draft-source.mp4", "draft.analysis.json"] {
        let before = std::fs::read(workspace.join(path))?;
        mcp.call_tool_failure("set_editlist", json!({"path":path,"editlist":edit}))
            .await?;
        assert_eq!(std::fs::read(workspace.join(path))?, before);
    }
    mcp.call_tool(
        "set_editlist",
        json!({"path": "editlist.json", "editlist": edit}),
    )
    .await?;

    for path in ["draft-source.mp4", "editlist.json", "draft.analysis.json"] {
        let before = std::fs::read(workspace.join(path))?;
        mcp.call_tool_failure(
            "validate_editlist",
            json!({
                "path":"editlist.json","detailsPath":path,"includeDetails":false
            }),
        )
        .await?;
        assert_eq!(std::fs::read(workspace.join(path))?, before);
    }
    let previous = workspace.join("previous.mp4");
    std::fs::write(&previous, b"keep")?;
    for second in [
        json!({"name":"a","outputPath":"other.mp4"}),
        json!({"name":"b","outputPath":"PREVIOUS.mp4"}),
    ] {
        mcp.call_tool_failure(
            "render_export",
            json!({
                "editlistPath":"editlist.json","overwrite":true,
                "variants":[{"name":"a","outputPath":"previous.mp4"},second]
            }),
        )
        .await?;
        assert_eq!(std::fs::read(&previous)?, b"keep");
    }

    let mut early_analysis = analysis.clone();
    early_analysis["events"] =
        json!([{"time": 1.0, "type": "ownKillCandidate", "confidence": 0.9, "details": {}}]);
    std::fs::write(
        workspace.join("early.analysis.json"),
        serde_json::to_string_pretty(&early_analysis)?,
    )?;
    let early_error = mcp
        .call_tool_failure(
            "draft_edit",
            json!({
                "editlistPath": "editlist.json",
                "analysisPaths": ["early.analysis.json"]
            }),
        )
        .await?;
    assert_tool_error_shape(&early_error, "event_before_preroll");
    assert!(
        !early_error.to_string().contains("internal panic"),
        "{early_error}"
    );

    let mut music_analysis = analysis.clone();
    music_analysis["audio"] = json!({
        "sampleRate": 48000,
        "channels": 2,
        "durationSeconds": 4.0,
        "envelope": {"hopSeconds": 0.01, "rms": [], "peak": []},
        "onsetStrength": {"hopSeconds": 0.01, "values": []},
        "onsets": [],
        "tempo": {"bpm": 120.0, "confidence": 1.0},
        "beats": [{"time": 0.5, "strength": 1.0, "beatIndex": 0}],
        "downbeats": [{"time": 0.5, "strength": 1.0, "beatIndex": 0}]
    });
    std::fs::write(
        workspace.join("music.analysis.json"),
        serde_json::to_string_pretty(&music_analysis)?,
    )?;
    let no_audio_track = mcp
        .call_tool_failure(
            "draft_edit",
            json!({
                "editlistPath": "editlist.json",
                "analysisPaths": ["draft.analysis.json"],
                "musicAnalysisPath": "music.analysis.json"
            }),
        )
        .await?;
    // 一致するトラックがないときは代替せず audio_track_not_found と候補 id を返す（監査 hl#22）。
    assert_tool_error_shape(&no_audio_track, "audio_track_not_found");
    assert!(
        no_audio_track["structuredContent"]["candidateAudioTrackIds"].is_array(),
        "missing candidate ids: {no_audio_track}"
    );

    let draft = mcp
        .call_tool(
            "draft_edit",
            json!({
                "editlistPath": "editlist.json",
                "analysisPaths": ["draft.analysis.json"],
                "draftPath": "draft.editlist.json",
                "includeDetails": true
            }),
        )
        .await?;
    assert_eq!(draft["applied"], false);
    assert_eq!(draft["draftWritten"], true);
    for path in [
        "draft-source.mp4",
        "draft.editlist.json",
        "draft.analysis.json",
    ] {
        let before = std::fs::read(workspace.join(path))?;
        let rejected = mcp
            .call_tool_failure(
                "draft_edit",
                json!({
                    "editlistPath":"editlist.json", "analysisPaths":["draft.analysis.json"],
                    "draftPath":path, "write":false
                }),
            )
            .await?;
        assert_tool_error_shape(
            &rejected,
            if path.ends_with(".mp4") {
                "invalid_output_path"
            } else {
                "output_exists"
            },
        );
        assert_eq!(std::fs::read(workspace.join(path))?, before);
    }
    assert!(workspace.join("draft.editlist.json").exists());
    assert_eq!(draft["draft"]["clips"].as_array().unwrap().len(), 2);
    assert_eq!(draft["draft"]["clips"][0]["clusterSize"], 2);
    let token = draft["previewToken"].as_str().unwrap().to_string();

    let rejected = mcp
        .call_tool(
            "draft_edit",
            json!({
                "editlistPath": "editlist.json",
                "analysisPaths": ["draft.analysis.json"],
                "write": true
            }),
        )
        .await;
    assert!(
        rejected.is_err(),
        "adoption without previewToken unexpectedly succeeded"
    );

    mcp.child.kill().await.ok();

    let mut restarted = McpChild::spawn(&workspace).await?;
    restarted
        .request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "hl-mcp-draft-restart-test", "version": "0.1"}
            }),
        )
        .await?;
    restarted.notify("notifications/initialized").await?;
    let missing = restarted
        .call_tool_failure(
            "draft_edit",
            json!({
                "write": true,
                "previewToken": "0000000000000000000000000000000000000000000000000000000000000000"
            }),
        )
        .await?;
    assert_tool_error_shape(&missing, "preview_token_not_found");

    let adopted = restarted
        .call_tool(
            "draft_edit",
            json!({
                "write": true,
                "previewToken": token
            }),
        )
        .await?;
    assert_eq!(adopted["applied"], true);
    assert!(adopted["transactionId"].as_str().is_some());
    assert!(adopted["detailsPath"].as_str().is_some(), "{adopted}");
    assert!(adopted.get("draftSummary").is_some(), "{adopted}");
    let inspected = restarted
        .call_tool("inspect_editlist", json!({"path": "editlist.json"}))
        .await?;
    assert_eq!(inspected["summary"]["clips"], 2);
    assert_eq!(inspected["validation"]["valid"], true);

    restarted.child.kill().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_tool_path_errors_and_frame_output_uniqueness() -> Result<()> {
    if ci_skip::should_skip_gpu() {
        return Ok(());
    }
    let _gpu_guard = GPU_TEST_LOCK.lock().await;
    let workspace = workspace();
    let video = workspace.join("synthetic.mp4");
    write_synthetic_av_video(&video, 320, 192, 30, 60)?;
    let mut mcp = McpChild::spawn(&workspace).await?;
    mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "hl-mcp-workspace-test", "version": "0.1"}
        }),
    )
    .await?;
    mcp.notify("notifications/initialized").await?;

    // get_workspace exposes the root and the exact read/write path rules.
    let ws = mcp.call_tool("get_workspace", json!({})).await?;
    let ws_path = ws["workspacePath"].as_str().unwrap();
    assert!(!ws_path.is_empty(), "{ws}");
    assert!(
        ws["pathRules"]["editlistWritePaths"].as_str().is_some(),
        "{ws}"
    );

    // Absolute EditList writes outside the workspace fail with the workspace
    // path and the accepted path forms in the error message.
    let outside = std::env::temp_dir().join(format!("outside-{}.json", uuid::Uuid::new_v4()));
    let failure = mcp
        .call_tool_failure(
            "set_editlist",
            json!({
                "path": outside.to_string_lossy(),
                "editlist": editlist(&video)
            }),
        )
        .await?;
    let message = failure["structuredContent"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_string()
        + failure["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        message.contains("workspace") || message.contains("Workspace"),
        "error should mention the workspace: {failure}"
    );

    // Repeated get_frames calls to the same outputDir never collide.
    let frames_a = mcp
        .call_tool(
            "get_frames",
            json!({
                "videoPath": video.to_string_lossy(),
                "times": [0.5, 1.0],
                "width": 64,
                "outputDir": "frames-repeat"
            }),
        )
        .await?;
    let frames_b = mcp
        .call_tool(
            "get_frames",
            json!({
                "videoPath": video.to_string_lossy(),
                "times": [0.5, 1.0],
                "width": 64,
                "outputDir": "frames-repeat"
            }),
        )
        .await?;
    assert_ne!(
        frames_a["batchId"].as_str(),
        frames_b["batchId"].as_str(),
        "batch ids must differ"
    );
    let mut all_paths = Vec::new();
    for result in [&frames_a, &frames_b] {
        for path in result["frames"].as_array().unwrap() {
            all_paths.push(path.as_str().unwrap().to_string());
        }
        all_paths.push(result["contactSheet"].as_str().unwrap().to_string());
        assert!(
            result["frameDetails"].as_array().unwrap().len() == 2,
            "{result}"
        );
    }
    let unique: std::collections::HashSet<_> = all_paths.iter().collect();
    assert_eq!(unique.len(), all_paths.len(), "frame paths collide");
    for path in &all_paths {
        assert!(Path::new(path).exists(), "missing {path}");
    }

    // inspect_rendered_media reports loudness and true peak.
    let inspect = mcp
        .call_tool(
            "inspect_rendered_media",
            json!({"path": video.to_string_lossy(), "sampleCount": 1}),
        )
        .await?;
    assert!(
        inspect["audio"]["integratedLoudnessLufs"].is_number()
            || inspect["audio"]["integratedLoudnessLufs"].is_null(),
        "{inspect}"
    );
    assert!(inspect["audio"]["truePeakDbtp"].is_number(), "{inspect}");

    // A horizontal authored EditList can be compared in vertical 9:16 delivery
    // modes through temporary in-memory variants.
    std::fs::write(
        workspace.join("editlist.json"),
        serde_json::to_string_pretty(&editlist(&video))?,
    )?;
    let horizontal_before: Value =
        serde_json::from_str(&std::fs::read_to_string(workspace.join("editlist.json"))?)?;
    assert_eq!(horizontal_before["project"]["output"]["width"], 1920);
    let preview = mcp
        .call_tool(
            "preview_delivery_modes",
            json!({
                "editlistPath": "editlist.json",
                "time": 1.0,
                "width": 108,
                "height": 192,
                "fps": 5.0,
                "durationSeconds": 0.2,
                "outputDir": "renders/delivery-horizontal"
            }),
        )
        .await?;
    assert_eq!(preview["compared"], true, "{preview}");
    assert_eq!(preview["modes"][0]["temporaryVariant"], true, "{preview}");
    let horizontal_after: Value =
        serde_json::from_str(&std::fs::read_to_string(workspace.join("editlist.json"))?)?;
    assert_eq!(
        horizontal_before, horizontal_after,
        "authored horizontal EditList must not be mutated"
    );

    // validate response carries the compact beat summary shape.
    let validated = mcp
        .call_tool(
            "validate_editlist",
            json!({"path": "editlist.json", "includeDetails": true}),
        )
        .await?;
    let summary = &validated["beatAlignmentSummary"];
    assert!(summary["needsFixCount"].is_number(), "{validated}");
    assert!(
        summary["primaryKill"]["maxAbsDeltaMs"].is_null(),
        "{validated}"
    );

    mcp.child.kill().await?;
    Ok(())
}
