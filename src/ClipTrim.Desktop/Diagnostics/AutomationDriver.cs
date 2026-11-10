using ClipTrim.Desktop.Interop;
using ClipTrim.WinUI.Input;
using ClipTrim.WinUI.ViewModels;

namespace ClipTrim.Desktop.Diagnostics;

/// <summary>
/// 画面を実際に動かして「開く → 印を付ける → 保存」まで通す自動確認。
/// 物理キーボードを使わず ViewModel のコマンドを呼ぶが、以降の経路（Core の境界計算、
/// Media の索引・mpv、Export の保存と検証、Storage の receipt）は本番と同じものを通る。
/// </summary>
internal static class AutomationDriver
{
    public static async Task<int> RunAsync(MainViewModel viewModel, Action<string> log, CancellationToken cancellationToken)
    {
        var deadline = DateTimeOffset.UtcNow.AddMinutes(5);
        try
        {
            if (!viewModel.HasSource)
            {
                log("hasSource=false");
                return 2;
            }

            // 読み込みと索引の完成を待つ（保存は索引完成後にだけ許可される）。
            while ((!viewModel.HasSource || viewModel.IsIndexing || !viewModel.IsEditingScreen) && DateTimeOffset.UtcNow < deadline)
            {
                await Task.Delay(200, cancellationToken).ConfigureAwait(true);
            }

            log($"indexed: clips={viewModel.Clips.Count} position={viewModel.PositionText} frame={viewModel.FrameText}");

            // 10 秒進めて I、さらに 10 秒進めて O（ui-spec §4.1: 前進型の流れ）。
            for (var i = 0; i < 10; i++)
            {
                await viewModel.ExecuteCommandAsync(UiCommand.SeekForwardOneSecond).ConfigureAwait(true);
            }

            await Task.Delay(400, cancellationToken).ConfigureAwait(true);
            await viewModel.ExecuteCommandAsync(UiCommand.SetIn).ConfigureAwait(true);
            await Task.Delay(300, cancellationToken).ConfigureAwait(true);

            for (var i = 0; i < 10; i++)
            {
                await viewModel.ExecuteCommandAsync(UiCommand.SeekForwardOneSecond).ConfigureAwait(true);
            }

            await Task.Delay(400, cancellationToken).ConfigureAwait(true);
            await viewModel.ExecuteCommandAsync(UiCommand.SetOut).ConfigureAwait(true);
            await Task.Delay(700, cancellationToken).ConfigureAwait(true);

            log($"clip: count={viewModel.Clips.Count} total={viewModel.TotalText} saveButton={viewModel.SaveButtonText} canExport={viewModel.CanExport} reason={viewModel.ExportDisabledReasonText}");

            if (viewModel.Clips.Count == 0)
            {
                log("clip が作られませんでした");
                return 3;
            }

            await viewModel.ExecuteCommandAsync(UiCommand.Export).ConfigureAwait(true);
            log("export command issued");

            var lastStage = string.Empty;
            while (!viewModel.IsResultScreen && DateTimeOffset.UtcNow < deadline)
            {
                await Task.Delay(300, cancellationToken).ConfigureAwait(true);
                if (viewModel.ExportStageText != lastStage)
                {
                    lastStage = viewModel.ExportStageText;
                    log("stage: " + lastStage);
                }
            }

            if (!viewModel.IsResultScreen)
            {
                log("export finished: TIMEOUT");
                return 4;
            }

            log("export finished: " + viewModel.SaveButtonText);
            foreach (var result in viewModel.ExportResults)
            {
                log($"output: {result.OutputFileName} len={result.LengthText} size={result.SizeText} status={result.StatusText} succeeded={result.Succeeded} path={result.OutputPath} error={result.ErrorText}");
            }

            // 保存成功後に裏で始まる強検証の完了を待つ（削除は実行しない）。
            var verifyDeadline = DateTimeOffset.UtcNow.AddMinutes(4);
            while (!viewModel.CanRequestDelete && DateTimeOffset.UtcNow < verifyDeadline)
            {
                await Task.Delay(500, cancellationToken).ConfigureAwait(true);
            }

            log($"strong verification: ready={viewModel.CanRequestDelete} text={viewModel.StrongVerificationText} message={viewModel.StrongVerificationMessage}");
            return 0;
        }
        catch (Exception ex)
        {
            Log.WriteException("automation failed", ex);
            log("automation failed: " + ex.Message);
            return 1;
        }
    }
}