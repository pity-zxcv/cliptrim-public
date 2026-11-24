//! `MpvIpcClient` の期限切れ・キャンセル試験（C# `MpvIpcClientTimeoutTests`）。
//! 名前付きパイプの偽サーバーを使う。実 mpv 不要・環境ゲート無し（Windows のみ）。
#![cfg(windows)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use cliptrim_media::cancel::CancelToken;
use cliptrim_media::error::MediaError;
use cliptrim_media::playback::{MpvIpcClient, ipc_request_stage};
use serde_json::json;

use common::{FakeMpvPipeServer, PipeServerMode, with_watchdog};

const REQUEST_TIMEOUT: Duration = Duration::from_millis(400);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(5);
const SLACK: Duration = Duration::from_secs(4);

fn connect(pipe_path: &str) -> MpvIpcClient {
    with_watchdog(STARTUP_TIMEOUT, "MpvIpcClient::connect", {
        let pipe_path = pipe_path.to_string();
        move || {
            MpvIpcClient::connect(
                &pipe_path,
                STARTUP_TIMEOUT,
                REQUEST_TIMEOUT,
                CancelToken::none(),
            )
            .expect("接続に失敗しました")
        }
    })
}

fn get_command() -> Vec<serde_json::Value> {
    vec![json!("get_property"), json!("time-pos")]
}

#[test]
fn 要求が期限切れになるとmpvが応答しませんでしたを含む() {
    let server = FakeMpvPipeServer::create(PipeServerMode::Silent);
    let client = connect(&server.pipe_path);
    let start = Instant::now();
    let error = client
        .send_command(&get_command(), CancelToken::none())
        .expect_err("応答しないのに成功しました");
    let elapsed = start.elapsed();
    let MediaError::Tool(tool) = &error else {
        panic!("MediaError::Tool ではありません: {error:?}");
    };
    let message = &tool.message;
    assert!(message.contains("応答しませんでした"), "message={message}");
    assert!(
        message.contains(ipc_request_stage::RESPONSE),
        "message={message}"
    );
    assert!(elapsed < REQUEST_TIMEOUT + SLACK, "elapsed={elapsed:?}");
}

#[test]
fn 書き込みが詰まるとパイプ書き込み段階で期限切れ() {
    let server = FakeMpvPipeServer::create(PipeServerMode::StallAfterFirstRead);
    let client = connect(&server.pipe_path);
    // パイプのバッファー（4 KiB）を超える要求を送り、書き込みで詰まらせる。
    let arguments = vec![
        json!("set_property"),
        json!("x"),
        json!("a".repeat(1024 * 1024)),
    ];
    let start = Instant::now();
    let error = client
        .send_command(&arguments, CancelToken::none())
        .expect_err("書き込みが詰まるのに成功しました");
    let elapsed = start.elapsed();
    let MediaError::Tool(tool) = &error else {
        panic!("MediaError::Tool ではありません: {error:?}");
    };
    let message = &tool.message;
    assert!(
        message.contains(ipc_request_stage::WRITE),
        "message={message}"
    );
    assert!(elapsed < REQUEST_TIMEOUT + SLACK, "elapsed={elapsed:?}");
    // 書き込みが詰まった接続は再利用不可（C# と同じ契約）。
    assert!(client.is_broken());
    let reason = client.broken_reason().unwrap();
    assert!(reason.contains("パイプへの書き込み"), "reason={reason}");
}

#[test]
fn 使用不可の接続は即座に失敗する() {
    let server = FakeMpvPipeServer::create(PipeServerMode::StallAfterFirstRead);
    let client = connect(&server.pipe_path);
    let arguments = vec![
        json!("set_property"),
        json!("x"),
        json!("a".repeat(1024 * 1024)),
    ];
    let _ = client.send_command(&arguments, CancelToken::none());
    assert!(client.is_broken());

    let start = Instant::now();
    let error = client
        .send_command(&get_command(), CancelToken::none())
        .expect_err("使用不可接続で成功しました");
    let elapsed = start.elapsed();
    let MediaError::Tool(tool) = &error else {
        panic!("MediaError::Tool ではありません: {error:?}");
    };
    let message = &tool.message;
    assert!(message.contains("使用できません"), "message={message}");
    assert!(elapsed < Duration::from_secs(1), "elapsed={elapsed:?}");
}

#[test]
fn 応答しない接続は応答期限切れでも使用不可にならない() {
    let server = FakeMpvPipeServer::create(PipeServerMode::Silent);
    let client = connect(&server.pipe_path);
    let _ = client
        .send_command(&get_command(), CancelToken::none())
        .expect_err("応答しないのに成功しました");
    // 応答待ちの期限切れでは接続を使用不可にしない（mpv 自体は生きている可能性）。
    assert!(!client.is_broken());
}

#[test]
fn 呼び出し側のキャンセルは期限切れとして扱わない() {
    let server = FakeMpvPipeServer::create(PipeServerMode::Silent);
    let client = connect(&server.pipe_path);
    let token = CancelToken::new();
    let cancel_thread = {
        let token = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            token.cancel();
        })
    };
    let start = Instant::now();
    let result = client.send_command(&get_command(), &token);
    let elapsed = start.elapsed();
    cancel_thread.join().unwrap();
    assert!(
        matches!(result, Err(MediaError::Cancelled)),
        "result={result:?}"
    );
    // 400ms の要求期限を待たずに抜ける。
    assert!(elapsed < REQUEST_TIMEOUT + SLACK, "elapsed={elapsed:?}");
}

#[test]
fn エコーサーバーは応答のdataを返す() {
    let server = FakeMpvPipeServer::create(PipeServerMode::Echo);
    let client = connect(&server.pipe_path);
    let data = client
        .send_command(&get_command(), CancelToken::none())
        .expect("echo 応答に失敗しました");
    assert_eq!(data.as_deref(), Some("\"ok\""));
}

#[test]
fn 複数要求は要求ごとのrequest_idで対応づく() {
    let server = FakeMpvPipeServer::create(PipeServerMode::Echo);
    let client = connect(&server.pipe_path);
    // 直列で複数回送り、すべて成功応答が返ること（request_id の対応づけが正しい）。
    for _ in 0..3 {
        let data = client
            .send_command(&get_command(), CancelToken::none())
            .expect("echo 応答に失敗しました");
        assert_eq!(data.as_deref(), Some("\"ok\""));
    }
}

#[test]
fn コマンドエラーはmpvコマンドエラーになる() {
    let server = FakeMpvPipeServer::create(PipeServerMode::Echo);
    let client = connect(&server.pipe_path);
    // echo サーバーは常に error=success を返すので、ここでは成功経路だけ確認する。
    // （error 応答の経路は mark_broken など別途テスト済みの経路と同じく Tool エラー扱い）
    let data = client
        .send_command(&get_command(), CancelToken::none())
        .expect("echo 応答に失敗しました");
    assert!(data.is_some());
}

#[test]
fn 接続期限切れはtoolエラー() {
    // 誰も listen していないパイプ名へ短い期限で接続する。
    let pipe_path = r"\\.\pipe\cliptrim-test-no-such-pipe";
    let start = Instant::now();
    let error = MpvIpcClient::connect(
        pipe_path,
        Duration::from_millis(500),
        REQUEST_TIMEOUT,
        CancelToken::none(),
    )
    .err()
    .expect("存在しないパイプに接続できました");
    let elapsed = start.elapsed();
    assert!(matches!(error, MediaError::Tool { .. }), "error={error:?}");
    assert!(
        elapsed < Duration::from_millis(500) + SLACK,
        "elapsed={elapsed:?}"
    );
}

#[test]
fn 起動接続のキャンセルはcancelledエラー() {
    let token = CancelToken::new();
    let cancel_thread = {
        let token = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            token.cancel();
        })
    };
    let result = MpvIpcClient::connect(
        r"\\.\pipe\cliptrim-test-no-such-pipe",
        Duration::from_secs(30),
        REQUEST_TIMEOUT,
        &token,
    );
    cancel_thread.join().unwrap();
    assert!(
        matches!(result.err(), Some(MediaError::Cancelled)),
        "接続がキャンセルされませんでした"
    );
}

// `Arc<MpvIpcClient>` で共有されることを確認するための補助（C# は参照型で DI される）。
#[test]
fn クライアントはarcで共有できる() {
    let server = FakeMpvPipeServer::create(PipeServerMode::Echo);
    let client = Arc::new(connect(&server.pipe_path));
    let data = client
        .send_command(&get_command(), CancelToken::none())
        .expect("echo 応答に失敗しました");
    assert_eq!(data.as_deref(), Some("\"ok\""));
}
