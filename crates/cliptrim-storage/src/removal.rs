//! 元動画の完全削除の低レベル実装（C# `SourceRemovalService`、technical-spec §9）。
//!
//! 削除前に、保存計画・出力 receipt・元動画の実体と内容指紋を再確認する。強検証が
//! 済んでいない receipt しか無い場合は削除しない。削除はパスではなくファイル
//! ハンドルに対して行い、パスの差し替え競合で別ファイルを消さない。
//!
//! この型は「検証済み receipt を受け取る低レベル実装」で、公開 API は上位の
//! VerifiedSourceRemovalService 経由で使う（learning-plan §2 A3）。

use std::fs::File;
use std::path::Path;

use cliptrim_core::SourceRemovalResult;

use crate::domain::{ExportPlan, ExportRunResult, OutputReceipt, VerificationLevel};
use crate::win32;

/// 元動画の完全削除の低レベル実装（C# `SourceRemovalService`）。
#[derive(Default)]
pub struct SourceRemovalService {
    _private: (),
}

fn result(error_code: &str, message: impl Into<String>) -> SourceRemovalResult {
    SourceRemovalResult {
        removed: false,
        freed_bytes: 0,
        error_code: Some(error_code.to_string()),
        error_message: Some(message.into()),
    }
}

impl SourceRemovalService {
    pub fn new() -> Self {
        Self { _private: () }
    }

    /// 元動画を削除する（C# `RemoveSourceAsync`）。
    /// 成否は例外ではなく `SourceRemovalResult` で返す。
    pub fn remove_source(
        &self,
        plan: &ExportPlan,
        run_result: &ExportRunResult,
        receipts: &[OutputReceipt],
    ) -> SourceRemovalResult {
        if plan.clips.is_empty() {
            return result("no-clips", "保存計画にクリップがありません。");
        }

        if run_result.plan_id != plan.plan_id
            || run_result.cancelled
            || !run_result.all_succeeded()
            || run_result.clips.len() != plan.clips.len()
        {
            return result("export-incomplete", "全クリップの保存が成功していません。");
        }

        let mut ranges = std::collections::HashSet::new();
        let mut verified_clips: Vec<(&OutputReceipt, String)> =
            Vec::with_capacity(plan.clips.len());
        for clip in &plan.clips {
            let Some(saved) = run_result
                .clips
                .iter()
                .find(|c| c.range_id == clip.range_id)
            else {
                return result("export-incomplete", "保存結果に不足があります。");
            };
            let Some(receipt) = receipts.iter().find(|r| r.range_id == clip.range_id) else {
                return result(
                    "receipt-missing",
                    format!("範囲 {} の receipt がありません。", clip.range_id),
                );
            };

            if !ranges.insert(clip.range_id)
                || receipt.plan_id != plan.plan_id
                || receipt.edit_revision != plan.edit_revision
                || Path::new(&receipt.output_path) != Path::new(&saved.output_path)
            {
                return result(
                    "plan-mismatch",
                    format!("receipt の plan が一致しません: {}", clip.range_id),
                );
            }

            if !receipt.verified || receipt.verified_level != VerificationLevel::Strong {
                return result(
                    "strong-verification-required",
                    "強検証が完了していない出力があります。検証を省略して削除はできません。",
                );
            }

            let output_path = receipt.output_path.clone();
            if !Path::new(&output_path).is_file() {
                return result(
                    "output-missing",
                    format!("出力が見つかりません: {output_path}"),
                );
            }
            verified_clips.push((receipt, output_path));
        }

        let source_path = plan.source.canonical_path.clone();
        if !Path::new(&source_path).is_file() {
            return result("source-missing", "元動画が見つかりません。");
        }

        // 欠損・破損した記録で元動画の内容照合を省略してはいけない。
        let expected_sha = &plan.source.sha256;
        if expected_sha.len() != 64
            || !expected_sha.bytes().all(|b| b.is_ascii_hexdigit())
            || receipts
                .iter()
                .any(|r| !r.source_sha256.eq_ignore_ascii_case(expected_sha))
        {
            return result(
                "source-fingerprint-mismatch",
                "元動画の保存記録が一致しません。",
            );
        }

        // 出力の重い SHA-256 計算より先に元動画を開いて実体照合する。
        // 使用中（sharing violation）のとき、再試行ごとに出力全件を読み直さない。
        let mut handle = match win32::create_file(
            Path::new(&source_path),
            win32::GENERIC_READ | win32::DELETE_ACCESS,
            0x00000001, // FILE_SHARE_READ
            0,
        ) {
            Ok(h) => h,
            Err(e) => {
                let code = win32::error_code(&e);
                if win32::is_sharing_violation(&e) || matches!(code, Some(32) | Some(33)) {
                    return result(
                        "in-use",
                        "元動画が他のアプリで開かれているため削除できません。利用中のアプリを閉じてください。",
                    );
                }
                return result(
                    "io-error",
                    format!(
                        "元動画を開けませんでした（Win32 エラー {}）。",
                        code.unwrap_or(0)
                    ),
                );
            }
        };

        let before = match unsafe { win32::identity_of_handle(win32::raw_handle(&handle)) } {
            Ok(i) => i,
            Err(e) => {
                return result(
                    "io-error",
                    format!(
                        "元動画の実体情報を取得できません（Win32 エラー {}）",
                        win32::error_code(&e).unwrap_or(0)
                    ),
                );
            }
        };

        if !crate::pathutil::eq_ignore_case(&before.volume_serial, &plan.source.volume_serial)
            || !crate::pathutil::eq_ignore_case(&before.file_id, &plan.source.file_id)
            || before.size != plan.source.size
        {
            return result(
                "source-changed",
                "元動画の実体が保存計画の作成時と変わっています。削除しません。",
            );
        }

        let mut outputs = std::collections::HashSet::new();
        // ハッシュ後から削除確定まで出力を開いたままにし、
        // 別プロセスによる書き換え・削除を防ぐ。
        let mut output_guards: Vec<File> = Vec::with_capacity(verified_clips.len());
        for (receipt, output_path) in verified_clips {
            // FileShare.Read で開いて保持する。
            use std::os::windows::fs::OpenOptionsExt;
            let mut guard = match std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0x00000001)
                .open(&output_path)
            {
                Ok(g) => g,
                Err(e) => {
                    return result(
                        "output-in-use",
                        format!("出力を検証用に排他で開けません: {output_path}（{e}）"),
                    );
                }
            };
            // SAFETY: guard は照合から削除確定まで閉じず、内容も同じハンドルで読む。
            let identity = match unsafe { win32::identity_of_handle(win32::raw_handle(&guard)) } {
                Ok(i) => i,
                Err(e) => {
                    return result("io-error", format!("出力の実体情報を取得できません（{e}）"));
                }
            };
            if !crate::pathutil::eq_ignore_case(&identity.volume_serial, &receipt.volume_serial)
                || !crate::pathutil::eq_ignore_case(&identity.file_id, &receipt.file_id)
                || identity.size != receipt.size
            {
                return result(
                    "output-changed",
                    format!("出力の実体が receipt と一致しません: {output_path}"),
                );
            }

            let sha256 = match win32::compute_sha256_of_file(&mut guard) {
                Ok(s) => s,
                Err(e) => {
                    return result("io-error", format!("出力の内容指紋を計算できません（{e}）"));
                }
            };
            output_guards.push(guard);
            if !crate::pathutil::eq_ignore_case(&sha256, &receipt.sha256) {
                return result(
                    "output-changed",
                    format!("出力の内容指紋が receipt と一致しません: {output_path}"),
                );
            }

            if crate::pathutil::eq_ignore_case(&identity.volume_serial, &plan.source.volume_serial)
                && crate::pathutil::eq_ignore_case(&identity.file_id, &plan.source.file_id)
            {
                return result(
                    "source-is-output",
                    "出力が元動画と同じ実体です。削除しません。",
                );
            }
            if !outputs.insert((identity.volume_serial, identity.file_id)) {
                return result("duplicate-output", "複数の範囲が同じ出力を参照しています。");
            }
        }

        match win32::compute_sha256_of_file(&mut handle) {
            Ok(actual_sha) => {
                if !crate::pathutil::eq_ignore_case(&actual_sha, expected_sha) {
                    return result(
                        "source-changed",
                        "元動画の内容指紋が保存時と変わっています。削除しません。",
                    );
                }
            }
            Err(e) => {
                return result(
                    "io-error",
                    format!("元動画の内容指紋を計算できません（{e}）"),
                );
            }
        }

        if let Err(e) = unsafe { win32::mark_handle_for_delete(win32::raw_handle(&handle)) } {
            let message = if win32::is_sharing_violation(&e) || win32::error_code(&e) == Some(32) {
                "元動画が他のアプリで開かれているため削除できません。利用中のアプリを閉じてください。"
                    .to_string()
            } else {
                format!(
                    "元動画を削除できませんでした（Win32 エラー {}）。",
                    win32::error_code(&e).unwrap_or(0)
                )
            };
            return result("in-use", message);
        }

        // ハンドルはドロップ時に閉じられ、その時点で削除が確定する。
        drop(handle);
        SourceRemovalResult {
            removed: true,
            freed_bytes: before.size,
            error_code: None,
            error_message: None,
        }
    }
}
