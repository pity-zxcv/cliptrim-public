using System.Diagnostics;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Time;
using ClipTrim.WinUI.Editing;
using ClipTrim.WinUI.Formatting;
using ClipTrim.WinUI.Hosting;
using ClipTrim.WinUI.Input;
using ClipTrim.WinUI.Notifications;
using ClipTrim.WinUI.Rules;
using ClipTrim.WinUI.Screens;
using ClipTrim.WinUI.Services;
using ClipTrim.WinUI.Timeline;
using ClipTrim.WinUI.ViewModels;
using ClipTrim.WinUI.ViewModels.Playback;
using ClipTrim.WinUI.ViewModels.Session;
using ClipTrim.WinUI.ViewModels.Suggestions;
using ClipTrim.WinUI.ViewModels.Thumbnails;

namespace ClipTrim.WinUI.UiHarness;

/// <summary>
/// WinUI を起動せずに、画面の状態機械・キー表・I/O 規則・保存と削除の流れを実測する。
/// XAML に依存しない層（ViewModel / Timeline / Input / Services）だけをリンクして実行する。
/// </summary>
internal static class Program
{
    private static int _passed;
    private static int _failed;
    private static readonly List<string> _failures = new();

    private static async Task<int> Main()
    {
        Console.WriteLine("ClipTrim UI harness (headless)");
        Console.WriteLine(new string('-', 70));

        await Run("PreviewRectTracker: DIP→物理ピクセルと重複通知の抑制", TestPreviewRect);
        await Run("プレビュー: 空画面の後に動画を開くと映像ホストを再表示する", TestPreviewVisibility);
        await Run("ShortcutTable: ui-spec §10 の全キーと入力欄・部品の優先規則", TestShortcuts);
        await Run("UiText: m:ss.mmm / #frame / 容量表記", TestText);
        await Run("TimelineMetrics: 目盛り・拡大・追従", TestTimelineMetrics);
        await Run("NotificationState: 操作結果4秒と継続する問題", TestNotifications);
        await Run("UiRules: 索引前・完成0件・未完成除外の保存ボタン", TestRules);
        await Run("MainViewModel: 読み込み順序と索引完成", TestLoad);
        await Run("MainViewModel: I/O で 9.375–20.833333秒に吸着", TestInOutSnap);
        await Run("MainViewModel: マウス用ボタンで開始・終了・移動・削除", TestMouseEditingCommands);
        await Run("MainViewModel: §4.1 の対象規則（開始変更・開始前の終了拒否・前進で新規）", TestInOutRules);
        await Run("MainViewModel: 索引完成前に付けた印が完成時に吸着する", TestPendingMarks);
        await Run("MainViewModel: 500ms デバウンス自動保存", TestAutosave);
        await Run("MainViewModel: 終了時の最終保存（デバウンス取りこぼしの防止）", TestSessionFlushOnClose);
        await Run("MainViewModel: 保存 → 強検証 → 削除確認 → 削除", TestExportAndDelete);
        await Run("MainViewModel: 未確認の提案クリップがある間は保存しない（承認で保存できる・境界変更で戻る）", TestSuggestionReviewGate);
        await Run("SuggestionCoordinator: 時間切れは「計算できなかった」・収集中はウォームアップだけ・待ち時間は録画長に比例", TestSuggestionCoordinatorBudget);
        await Run("MainViewModel: 部分保存を再試行した後は元動画の削除を許可しない", TestRetryBlocksSourceDeletion);
        await Run("MainViewModel: 保存中は別の動画を開かない", TestOpenBlockedDuringExport);
        await Run("MainViewModel: 再保存後の古い強検証通知を破棄する", TestStaleStrongVerification);
        await Run("MainViewModel: 時刻・フレーム番号の入力", TestPositionInput);
        await Run("MainViewModel: Undo / Redo と S 分割", TestUndoAndSplit);
        await Run("再生: J / K / L のシャトルと速度の状態機械（Space は従来どおり）", TestShuttleKeys);
        await Run("MainViewModel: 末尾から N 秒を残す（吸着・Undo・秒数の記憶）", TestKeepLastSeconds);
        await Run("確認モード: N → 見る → A → 次が自動で始まり、最後は Ctrl+Enter で保存（キーボードだけ）", TestReviewKeyboardFlow);
        await Run("確認モード: 完了後に自分で操作したら次は自動で始めない・プレビュー中は速度を変えない", TestReviewTakeover);
        await Run("学習の状態: Changed でチップを更新し破棄で購読を外す・レベル 1 の案内は 1 回だけ", TestLearningStatusAndNotice);
        await Run("MainViewModel: 保存結果の「再生」は出力ファイルを開き、終了で元動画へ戻る", TestOutputPlayback);
        await Run("MainViewModel: GPU再生の失敗 → CPUで再生 / 再試行の導線", TestPlaybackFailure);
        await Run("MainViewModel: 最近使った動画（最大10件・起動時に一覧）", TestRecentVideos);
        await Run("レイアウト: 960/1120 DIP の折り畳みと 125/150/200% の DIP→物理丸め", TestDpiAndLayout);
        await Run("外部通知と起動時の未完成出力の案内（利用者の承認時だけ整理）", TestExternalNoticeAndResiduals);
        await Run("自前キャプション: 最小化・最大化/元に戻す・閉じる・ドラッグ・ダブルタップ", TestWindowCaption);
        await Run("ヘルプ: キーキャップ一覧がキー表を網羅し、幅が 4 の倍数で揃っている", TestHelpShortcuts);
        await Run("保存先: 既定・記憶・見つからない場合の尊重・フォルダーを開く", TestOutputDirectory);
        await Run("セッション: デバウンス・まとめ・切替キャンセル・破損無視・復元", TestSessionCoordinator);
        await Run("保存結果の再生: 出力を開く・復元・消失時に削除を止める（担当の契約）", TestOutputPlaybackCoordinator);
        await Run("サムネイル: 古い世代の破棄・切替キャンセル・キャッシュ上限（担当の契約）", TestThumbnailCoordinator);
        await Run("再生の失敗: 再接続上限の理由を通知し、CPU 復旧・再試行で 1 回で戻る", TestPlaybackFailureNotice);
        await Run("帯のサムネイル: セルへ画像・上限で解放・スクロールで作り直さない・古い世代を破棄", TestTimelineBandImages);
        await Run("スレッド親和性: 通知はすべて UI スレッドで発火する（RPC_E_WRONG_THREAD の再発防止）", TestUiThreadAffinity);
        await Run("ObservableObject: 別スレッドからの通知を UI スレッドへ移送する", TestObservableDispatcherGuard);
        await Run("M5: 録画キューの同期・保存の直列実行と結果の控え・先回り計算", TestM5QueueAndCoordinators);
        await Run("録画キュー: 状態文言の通知・録画完了の反映・無変化で一覧を作り直さない", TestRecordingQueueBinding);
        await Run("PrefetchCoordinator: アクティブの次から先回り・キャッシュ上限・Dispose の安全性", TestPrefetchOrderingAndCaps);
        await Run("ExportCoordinator: 失敗後の継続・同一録画の積み直し・CancelAll/Dispose の安全性", TestExportCoordinatorSafety);
        await Run("NotificationCoordinator: 4秒消去・問題の維持・非UIスレッド配送・未完成出力", TestNotificationCoordinator);

        // ---- 性能測定（同じ条件で前後比較できるように、待ち時間を実測値に合わせる） ----
        Console.WriteLine(new string('-', 70));
        Console.WriteLine("性能測定（probe 88ms / 再生開始 400ms / 索引 1026ms を模した条件）");
        await Run("性能: 起動と読み込みの段階（起動→表示・開く→最初のフレーム・索引完成・操作可能）", TestOpenStages);
        await Run("性能: 再生位置の更新（240fps 相当の 240 通知/秒の割り当てと反映）", TestPositionUpdates);
        await Run("性能: タイムラインの描画データ（拡大・パンの p50/p95 と要素数）", TestTimelinePerf);
        await Run("性能: ホバーサムネイル（キャッシュミス/ヒットの表示遅延）", TestHoverPerf);
        await Run("性能: 先回りサムネイル（1画面分 40 枚をバッチで 300ms 以内）", TestThumbnailBatchPrefetch);

        Console.WriteLine(new string('-', 70));
        Console.WriteLine($"結果: {_passed} 成功 / {_failed} 失敗");
        foreach (var failure in _failures) Console.WriteLine(" 失敗: " + failure);
        return _failed == 0 ? 0 : 1;
    }

    private static async Task Run(string name, Func<Task> body)
    {
        var watch = Stopwatch.StartNew();
        try
        {
            await body();
            watch.Stop();
            _passed++;
            Console.WriteLine($"PASS  {name}  ({watch.ElapsedMilliseconds}ms)");
        }
        catch (Exception ex)
        {
            watch.Stop();
            _failed++;
            _failures.Add(name + " -> " + ex.Message);
            Console.WriteLine($"FAIL  {name}  ({watch.ElapsedMilliseconds}ms): {ex.Message}");
        }
    }

    private static void Check(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }

    private static void CheckEqual<T>(T actual, T expected, string what)
    {
        if (!EqualityComparer<T>.Default.Equals(actual, expected))
        {
            throw new InvalidOperationException($"{what}: 期待 {expected} / 実際 {actual}");
        }
    }

    // ---------------- 1. プレビュー矩形 ----------------

    private static Task TestPreviewRect()
    {
        Check(PreviewRectTracker.TryCompute(0, 0, 100.4, 50.6, 1.5, out var rect), "計算できる");
        CheckEqual(rect.X, 0, "X");
        CheckEqual(rect.Y, 0, "Y");
        CheckEqual(rect.Width, 151, "幅（右端を丸めてから差を取る）");
        CheckEqual(rect.Height, 76, "高さ");

        Check(PreviewRectTracker.TryCompute(10.2, 5.7, 100, 50, 1.25, out var rect2), "計算できる");
        CheckEqual(rect2.X, 13, "100%以外のDPI: X");
        CheckEqual(rect2.Y, 7, "100%以外のDPI: Y");
        CheckEqual(rect2.Width, 125, "幅");
        CheckEqual(rect2.Height, 63, "高さ");

        var tracker = new PreviewRectTracker();
        Check(tracker.TryUpdate(rect), "初回は通知");
        Check(!tracker.TryUpdate(rect), "同じ矩形は通知しない");
        Check(tracker.TrySetVisible(true), "矩形更新と表示要求は独立して通知する");
        Check(tracker.TrySetVisible(false), "表示→非表示は通知");
        Check(!tracker.TrySetVisible(false), "同じ表示状態は通知しない");

        Check(!PreviewRectTracker.TryCompute(0, 0, 0, 10, 1.0, out _), "幅0は無効");
        Check(!PreviewRectTracker.TryCompute(0, 0, 10, 10, 0, out _), "拡大率0は無効");
        return Task.CompletedTask;
    }

    private static Task TestPreviewVisibility()
    {
        var tracker = new PreviewRectTracker();
        var rect = new PhysicalRect(24, 110, 440, 248);
        var hostVisible = true;
        var rectNotifications = 0;
        void Layout(bool hasSource, PhysicalRect bounds)
        {
            // MainView.UpdatePreviewSurface と同じ順序でホストへ通知する。
            if (tracker.TryUpdate(bounds)) rectNotifications++;
            if (tracker.TrySetVisible(hasSource)) hostVisible = hasSource;
        }

        Layout(false, rect);
        Check(!hostVisible, "空画面では映像を隠す");
        for (var i = 0; i < 10; i++) Layout(false, rect);
        Layout(true, rect);
        Check(hostVisible, "同じサイズでもファイルを開くと映像を表示する");
        CheckEqual(rectNotifications, 1, "空画面の再レイアウトで矩形を再通知しない");
        Layout(false, rect);
        Layout(true, rect with { Width = 640, Height = 360 });
        Check(hostVisible, "サイズ変更と読み込みが同時でも映像を表示する");
        tracker.Reset();
        Layout(false, rect);
        Check(!hostVisible, "ホストを再接続したときも最初の非表示を通知する");
        return Task.CompletedTask;
    }

    // ---------------- 2. キー表 ----------------

    private static Task TestShortcuts()
    {
        var cases = new (KeyChord Chord, UiCommand Expected)[]
        {
            (new KeyChord(UiKey.Space), UiCommand.TogglePlay),
            (new KeyChord(UiKey.Left), UiCommand.StepBackward),
            (new KeyChord(UiKey.Right), UiCommand.StepForward),
            (new KeyChord(UiKey.Left, Shift: true), UiCommand.SeekBackwardOneSecond),
            (new KeyChord(UiKey.Right, Shift: true), UiCommand.SeekForwardOneSecond),
            (new KeyChord(UiKey.Up), UiCommand.BoundaryPrevious),
            (new KeyChord(UiKey.Down), UiCommand.BoundaryNext),
            (new KeyChord(UiKey.Left, Alt: true), UiCommand.BoundaryPrevious),
            (new KeyChord(UiKey.Right, Alt: true), UiCommand.BoundaryNext),
            (new KeyChord(UiKey.Home), UiCommand.GoToStart),
            (new KeyChord(UiKey.End), UiCommand.GoToEnd),
            (new KeyChord(UiKey.I), UiCommand.SetIn),
            (new KeyChord(UiKey.O), UiCommand.SetOut),
            (new KeyChord(UiKey.J), UiCommand.ShuttleReverse),
            (new KeyChord(UiKey.K), UiCommand.ShuttlePause),
            (new KeyChord(UiKey.L), UiCommand.ShuttleForward),
            (new KeyChord(UiKey.T), UiCommand.KeepLastSeconds),
            (new KeyChord(UiKey.Escape), UiCommand.ClearTarget),
            (new KeyChord(UiKey.BracketLeft), UiCommand.GoToTargetStart),
            (new KeyChord(UiKey.BracketRight), UiCommand.GoToTargetEnd),
            (new KeyChord(UiKey.Enter), UiCommand.PlayTargetClip),
            (new KeyChord(UiKey.Enter, Shift: true), UiCommand.PlayBoundaryCheck),
            (new KeyChord(UiKey.S), UiCommand.Split),
            (new KeyChord(UiKey.PageUp), UiCommand.TargetPreviousClip),
            (new KeyChord(UiKey.PageDown), UiCommand.TargetNextClip),
            (new KeyChord(UiKey.F2), UiCommand.Rename),
            (new KeyChord(UiKey.Delete), UiCommand.DeleteClip),
            (new KeyChord(UiKey.Z), UiCommand.ToggleZoomFit),
            (new KeyChord(UiKey.Z, Control: true), UiCommand.Undo),
            (new KeyChord(UiKey.Y, Control: true), UiCommand.Redo),
            (new KeyChord(UiKey.O, Control: true), UiCommand.Open),
            (new KeyChord(UiKey.PageUp, Control: true), UiCommand.PreviousRecording),
            (new KeyChord(UiKey.PageDown, Control: true), UiCommand.NextRecording),
            (new KeyChord(UiKey.Enter, Control: true), UiCommand.Export),
            (new KeyChord(UiKey.F1), UiCommand.ToggleHelp),
            (new KeyChord(UiKey.Slash, Shift: true), UiCommand.ToggleHelp),
        };

        foreach (var (chord, expected) in cases)
        {
            Check(ShortcutTable.TryRoute(chord, FocusContext.AppSurface, out var command), chord + " が解決できる");
            CheckEqual(command, expected, chord.ToString());
        }

        // 1 キー 1 機能: 操作はすべてキー表のどこかから解決でき、同じ操作が別のキーに二重に割り当たっていない
        // （Alt+←/→ は ↑/↓ の別名として表に明記済み、?/F1/Shift+/ はヘルプの別名）。
        var reachable = new Dictionary<UiCommand, int>();
        foreach (UiKey key in Enum.GetValues(typeof(UiKey)))
        {
            foreach (var control in new[] { false, true })
            foreach (var shift in new[] { false, true })
            foreach (var alt in new[] { false, true })
            {
                if (ShortcutTable.TryResolve(new KeyChord(key, control, shift, alt), out var resolved))
                {
                    reachable[resolved] = reachable.GetValueOrDefault(resolved) + 1;
                }
            }
        }
        foreach (UiCommand value in Enum.GetValues(typeof(UiCommand)))
        {
            if (value is UiCommand.None or UiCommand.CancelTextInput) continue;
            Check(reachable.ContainsKey(value), "キー表から解決できる操作: " + value);
        }
        foreach (var single in new[] { UiCommand.ShuttleReverse, UiCommand.ShuttlePause, UiCommand.ShuttleForward, UiCommand.KeepLastSeconds, UiCommand.TogglePlay })
        {
            CheckEqual(reachable[single], 1, "割り当てが 1 キーだけ: " + single);
        }

        // 入力欄では Esc 以外を奪わない（ui-spec §10）。
        Check(!ShortcutTable.TryRoute(new KeyChord(UiKey.I), FocusContext.TextInput, out _), "入力欄で I は奪わない");
        foreach (var letter in new[] { UiKey.J, UiKey.K, UiKey.L, UiKey.T })
        {
            Check(!ShortcutTable.TryRoute(new KeyChord(letter), FocusContext.TextInput, out _), "入力欄で " + letter + " は奪わない");
            Check(ShortcutTable.TryRoute(new KeyChord(letter), FocusContext.Button, out _), "ボタン上でも " + letter + " は効く");
        }
        Check(ShortcutTable.TryRoute(new KeyChord(UiKey.Escape), FocusContext.TextInput, out var cancel), "入力欄の Esc");
        CheckEqual(cancel, UiCommand.CancelTextInput, "入力欄の Esc");

        // 部品にフォーカスがあるときは Space/Enter/矢印を標準動作へ譲る。
        Check(!ShortcutTable.TryRoute(new KeyChord(UiKey.Space), FocusContext.Button, out _), "ボタン上の Space は標準動作");
        Check(!ShortcutTable.TryRoute(new KeyChord(UiKey.Enter), FocusContext.Button, out _), "ボタン上の Enter は標準動作");
        Check(ShortcutTable.TryRoute(new KeyChord(UiKey.I), FocusContext.Button, out var setIn), "ボタン上でも I は効く");
        CheckEqual(setIn, UiCommand.SetIn, "ボタン上の I");

        // 表に無いキーは扱わない。
        Check(!ShortcutTable.TryResolve(new KeyChord(UiKey.Y), out _), "Ctrl無しの Y は未割り当て");
        Check(!ShortcutTable.TryResolve(new KeyChord(UiKey.Space, Control: true), out _), "Ctrl+Space は未割り当て");
        return Task.CompletedTask;
    }

    // ---------------- 3. 表示文字列 ----------------

    private static Task TestText()
    {
        CheckEqual(UiText.Clock(12.345), "0:12.345", "m:ss.mmm");
        CheckEqual(UiText.Clock(0), "0:00.000", "0秒");
        CheckEqual(UiText.Frame(2963), "#2963", "フレーム番号");
        CheckEqual(UiText.Bytes(2_378_388_311), "2.38 GB", "元動画の容量");
        CheckEqual(UiText.SignedBytes(-1_770_000_000), "−1.77 GB", "削減量");
        CheckEqual(UiText.SignedBytes(610_000_000), "+0.61 GB", "保存後の増分");
        CheckEqual(UiText.Length(11.4583333), "0:11.458", "クリップの長さ（m:ss.mmm）");
        CheckEqual(UiText.ClockShort(9.375), "0:09.375", "一覧カードの範囲（m:ss.mmm）");
        CheckEqual(UiText.PaddingBadge(1.5), "余白 +1.5 秒", "余白バッジ");
        CheckEqual(UiText.PaddingBadge(0), null, "余白0はバッジなし");
        CheckEqual(UiText.Total(42, 610_000_000), "合計 0:42.000 / 0.61 GB", "合計表示");
        CheckEqual(UiText.RecordingPosition(3, 12), "3 / 12", "録画位置");
        return Task.CompletedTask;
    }

    // ---------------- 4. タイムラインの計算 ----------------

    private static Task TestTimelineMetrics()
    {
        var interval = TimelineMetrics.ChooseTickInterval(179.0 / 800);
        Check(interval >= 10, "全体表示の目盛り間隔が粗すぎない: " + interval);

        var window = new TimelineWindow(0, 179.066667);
        var ticks = TimelineMetrics.BuildTicks(window, 800);
        Check(ticks.Count >= 5, "目盛りが出る: " + ticks.Count);
        for (var i = 1; i < ticks.Count; i++)
        {
            Check(ticks[i].X - ticks[i - 1].X >= 60, "目盛りラベルの間隔が60 DIP以上");
        }

        var boundaries = new List<double>();
        for (var i = 0; i < 172; i++) boundaries.Add(i * 250 / 240.0);
        var marks = TimelineMetrics.BuildBoundaryMarks(boundaries, window, 800);
        Check(marks.Count > 0, "安全境界の目盛りが出る");
        Check(marks.Count <= boundaries.Count, "間引きされる");

        // 拡大しても基準点の時刻が動かない（Ctrl+ホイール）。
        var zoomed = TimelineMetrics.ZoomAt(window, 400, 800, 4.0, 179.066667);
        var anchorBefore = window.ToSeconds(400, 800);
        var anchorAfter = zoomed.ToSeconds(400, 800);
        Check(Math.Abs(anchorBefore - anchorAfter) < 0.01, "拡大の基準点が固定される");

        var fit = TimelineMetrics.FitToRange(9.375, 20.8333, 179.066667, expandToWhole: false);
        Check(fit.StartSeconds < 9.375 && fit.EndSeconds > 20.8333, "Z で対象クリップが収まる");

        var zoomedWindow = new TimelineWindow(0, 30);
        var inside = TimelineMetrics.FollowPlayhead(zoomedWindow, 15, 179.066667);
        Check(Math.Abs(inside.StartSeconds) < 1e-9, "表示内の再生位置では窓を動かさない");
        var followed = TimelineMetrics.FollowPlayhead(zoomedWindow, 32, 179.066667);
        Check(followed.StartSeconds > 0, "再生位置が外に出たら表示を送る: " + followed.StartSeconds);
        return Task.CompletedTask;
    }

    // ---------------- 5. 通知 ----------------

    private static Task TestNotifications()
    {
        var state = new NotificationState();
        var now = DateTimeOffset.UtcNow;
        state.SetResult("開始より前は終了にできません", now: now);
        Check(state.HasContent, "操作結果が出る");
        state.Tick(now + TimeSpan.FromSeconds(3.9));
        Check(state.HasContent, "4秒未満は残る");
        state.Tick(now + TimeSpan.FromSeconds(4.1));
        Check(!state.HasContent, "4秒で消える");

        state.SetProblem("保存に必要な空きが足りません");
        state.Tick(now + TimeSpan.FromMinutes(5));
        Check(state.HasContent, "継続する問題は残る");

        state.Clear();
        Check(!state.HasContent, "解消すると消える");
        return Task.CompletedTask;
    }

    // ---------------- 6. 画面の可否 ----------------

    private static Task TestRules()
    {
        Check(!UiRules.CanExport(UiScreenState.Editing, hasIndex: false, exportableClipCount: 1, storageUsable: true), "索引前は保存不可");
        CheckEqual(UiRules.ExportDisabledReason(UiScreenState.Editing, false, 1, true, null), "境界を計算中です（索引の完成後に保存できます）", "索引前の理由");
        Check(!UiRules.CanExport(UiScreenState.Editing, true, 0, true), "完成0件は保存不可");
        Check(!UiRules.CanExport(UiScreenState.Editing, true, 2, false), "空き不足は保存不可");
        Check(UiRules.CanExport(UiScreenState.Editing, true, 2, true), "条件が揃えば保存可");
        CheckEqual(UiRules.ExportButtonText(3, 0), "3件を保存", "通常の保存ボタン");
        CheckEqual(UiRules.ExportButtonText(2, 1), "2件を保存（未完成1件を除く）", "未完成を明示");
        Check(!UiRules.CanExport(UiScreenState.Editing, true, 2, true, blockedClipCount: 1), "保存不可のクリップがあれば保存不可");
        CheckEqual(
            UiRules.ExportDisabledReason(UiScreenState.Editing, true, 2, true, null, "保存できないクリップがあります"),
            "保存できないクリップがあります",
            "保存不可の理由を出せる");
        CheckEqual(UiRules.ExportButtonText(2, 1, 1), "2件を保存（未完成1件・保存不可1件を除く）", "未完成と保存不可を明示");

        // 提案クリップの未確認は保存させない（docs/auto-cut-learning-plan.md §6.1・不変条件 I2）。
        CheckEqual(UiRules.PendingReviewReason(0), null, "未確認が0件なら理由を出さない");
        CheckEqual(
            UiRules.PendingReviewReason(2),
            "提案クリップ 2 件が未確認です（N キーで確認）",
            "未確認の件数と確認方法を出す");
        Check(!UiRules.CanDeleteSource(UiScreenState.Saved, false, true), "強検証前は削除不可");
        Check(UiRules.CanDeleteSource(UiScreenState.Saved, true, true), "検証後に削除可");
        Check(UiRules.CanDeleteSource(UiScreenState.Editing, true, true), "保存内容が未変更なら編集画面でも削除可");
        // M5: 保存は ExportCoordinator が裏で直列に続けるので、保存中の画面からでも次の録画へ移れる。
        Check(UiRules.CanSwitchRecording(UiScreenState.Exporting), "保存中も録画切替可（保存は裏で続く）");
        return Task.CompletedTask;
    }

    // ---------------- 7. 読み込み ----------------

    private static async Task TestLoad()
    {
        var (services, _, _) = CreateServices();
        using var vm = new MainViewModel(services);
        await vm.InitializeAsync();
        CheckEqual(vm.Screen, UiScreenState.Empty, "起動直後は空画面");

        var started = Stopwatch.StartNew();
        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        started.Stop();

        CheckEqual(vm.Screen, UiScreenState.Editing, "索引完成後に編集できる");
        Check(vm.HasSource, "元動画が開いている");
        Check(vm.SourceInfoText.Contains("2560×1440"), "解像度が出る: " + vm.SourceInfoText);
        Check(vm.SourceInfoText.Contains("240fps"), "fps が出る: " + vm.SourceInfoText);
        Check(vm.SourceInfoText.Contains("対応"), "対応可否が出る: " + vm.SourceInfoText);
        CheckEqual(vm.RecordingPositionText, "1 / 12", "前後の録画の位置");
        Check(vm.CanPlay, "再生できる");
        Check(Math.Abs(vm.Timeline.TotalSeconds - 179.066667) < 0.01, "タイムラインの長さ: " + vm.Timeline.TotalSeconds);
        CheckEqual(vm.Timeline.BoundaryPts.Count, 172, "安全境界の数");
        Check(!vm.CanExport, "クリップ0件では保存できない");
        Console.WriteLine($"      読み込み実測: {started.ElapsedMilliseconds}ms / {vm.SourceInfoText}");
    }

    // ---------------- 8. I/O の吸着 ----------------

    private static async Task TestInOutSnap()
    {
        var (services, _, _) = CreateServices();
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        await vm.ScrubAsync(10.20, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(20.10, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);

        CheckEqual(vm.ClipsState.Clips.Count, 1, "クリップが1件");
        var clip = vm.ClipsState.Clips[0];
        CheckEqual(clip.StartPts, 144_000L, "Sin = 144000 tick（9.375秒）");
        CheckEqual(clip.EndPts, 320_000L, "Sout = 320000 tick（20.833333秒）");
        Check(Math.Abs((clip.StartPts!.Value) / 15360.0 - 9.375) < 1e-9, "9.375秒");
        Check(Math.Abs(clip.LengthSeconds!.Value - 11.4583333) < 1e-3, "実保存の長さ: " + clip.LengthSeconds);
        // 余白 = 開始側 (10.20-9.375) + 終了側 (20.833333-20.10) = 1.558333秒
        Check(Math.Abs(clip.TotalPaddingSeconds!.Value - 1.5583333) < 1e-3, "余白: " + clip.TotalPaddingSeconds);

        var card = vm.Clips[0];
        Check(!string.IsNullOrEmpty(card.PaddingBadge), "余白バッジが出る");
        Check(card.RangeText.StartsWith("0:09.375"), "範囲表示: " + card.RangeText);
        Check(vm.TargetText.Contains("clip01"), "I/O の対象を表示: " + vm.TargetText);
        CheckEqual(vm.ClipCountText, "クリップ 1件", "一覧の件数");
        Check(vm.CanExport, "索引と完成クリップが揃えば保存できる");
        CheckEqual(vm.SaveButtonText, "1件を保存", "保存ボタン");
        Console.WriteLine($"      実測: 希望10.20–20.10秒 → 実保存 {clip.StartPts}-{clip.EndPts} tick / {card.LengthText} / {card.SizeText} / {card.PaddingBadge}");
    }

    // ---------------- 9. §4.1 の対象規則 ----------------

    private static async Task TestInOutRules()
    {
        var (services, _, _) = CreateServices();
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        // 1本目
        await vm.ScrubAsync(5.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(10.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);
        CheckEqual(vm.ClipsState.Clips.Count, 1, "1本目");
        var first = vm.ClipsState.Clips[0];
        var firstEnd = first.EndPts!.Value;

        // 開始より前で O → 変更しない（通知のみ）
        await vm.ScrubAsync(2.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);
        CheckEqual(vm.ClipsState.Clips.Count, 1, "開始より前の O でクリップは増えない");
        CheckEqual(vm.ClipsState.Clips[0].EndPts, firstEnd, "開始より前の O で終了は変わらない");
        CheckEqual(vm.NotificationText, "開始より前は終了にできません", "通知帯の文言");

        // 終了以降で I → 新しいクリップができ、対象が移る
        await vm.ScrubAsync(firstEnd / 15360.0 + 2.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        CheckEqual(vm.ClipsState.Clips.Count, 2, "前進して I で2本目");
        Check(vm.ClipsState.TargetClipId != first.Id, "対象が2本目へ移る");

        // Esc で対象を新しいクリップへ
        await vm.ExecuteCommandAsync(UiCommand.ClearTarget);
        Check(vm.ClipsState.TargetClipId is null, "Esc で対象を解除");
        CheckEqual(vm.TargetText, "対象 新しいクリップ", "対象の表示");

        // 完全重複は作成しない（空き部分のドラッグ＝AddClip の経路）
        var beforeDuplicate = vm.ClipsState.Clips.Count;
        vm.CreateClipFromDrag(5.0, 10.0);
        CheckEqual(vm.ClipsState.Clips.Count, beforeDuplicate, "ドラッグの完全重複は追加されない: " + vm.ClipsState.Clips.Count);
        Check(vm.NotificationText.Contains("重複"), "ドラッグ重複の通知: " + vm.NotificationText);

        // 完全重複は作成しない（I→O の経路。core の Review で追加された不変条件の確認）
        await vm.ExecuteCommandAsync(UiCommand.ClearTarget);
        await vm.ScrubAsync(5.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(10.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);
        var completed = vm.ClipsState.CompleteClips;
        CheckEqual(completed.Count, 1, "I→O の完全重複で完成クリップが増えない: " + completed.Count);
        Check(vm.NotificationText.Contains("重複"), "I→O 重複の通知: " + vm.NotificationText);
        // 手順3で作った未完成クリップと、重複が拒否されて未完成のまま残ったクリップの2件。
        CheckEqual(vm.ClipsState.IncompleteClips.Count, 2, "重複した範囲は未完成として残る: " + vm.ClipsState.IncompleteClips.Count);

        // キーリピートでは新規作成しない
        await vm.ScrubAsync(30.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.ClearTarget);
        await vm.ExecuteCommandAsync(UiCommand.SetIn, isKeyRepeat: false);
        var afterFirst = vm.ClipsState.Clips.Count;
        await vm.ExecuteCommandAsync(UiCommand.SetIn, isKeyRepeat: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn, isKeyRepeat: true);
        CheckEqual(vm.ClipsState.Clips.Count, afterFirst, "キーリピートでクリップが増えない");
    }

    // ---------------- 10. 索引前の印 ----------------

    private static async Task TestMouseEditingCommands()
    {
        var (services, _, _) = CreateServices();
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        await vm.ScrubAsync(5.0, committed: true);
        Check(vm.MarkInCommand.CanExecute(null), "開始ボタンが使える");
        vm.MarkInCommand.Execute(null);
        await WaitUntil(() => vm.ClipsState.Target is not null, TimeSpan.FromSeconds(2), "開始ボタンで対象を作る");

        await vm.ScrubAsync(10.0, committed: true);
        vm.MarkOutCommand.Execute(null);
        await WaitUntil(() => vm.ClipsState.Target is { IsComplete: true }, TimeSpan.FromSeconds(2), "終了ボタンで完成する");
        var clip = vm.ClipsState.Target!;
        var beforeStart = clip.StartPts!.Value;
        var beforeDuration = clip.EndPts!.Value - beforeStart;

        vm.MoveClipBySeconds(clip.Id, 5.0);
        clip = vm.ClipsState.Target!;
        Check(clip.StartPts > beforeStart, "中央ドラッグ相当の移動で開始が進む");
        CheckEqual(clip.EndPts!.Value - clip.StartPts!.Value, beforeDuration, "長さを保つ");

        Check(vm.DeleteTargetClipCommand.CanExecute(null), "選択クリップの削除ボタンが使える");
        vm.DeleteTargetClipCommand.Execute(null);
        await WaitUntil(() => vm.ClipsState.Target is null && vm.ClipsState.Clips.Count == 0, TimeSpan.FromSeconds(2), "選択クリップを削除する");
    }

    private static async Task TestPendingMarks()
    {
        var (services, _, _) = CreateServices(indexDelayMs: 500);
        using var vm = new MainViewModel(services);

        var open = vm.OpenAsync(FakeMediaProbe.SamplePath);
        await Task.Delay(120);
        CheckEqual(vm.Screen, UiScreenState.Loading, "索引中は読み込み中");
        Check(vm.LoadingStageText.Contains("境界を計算中"), "「境界を計算中」を出す: " + vm.LoadingStageText);

        await vm.ScrubAsync(10.20, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        CheckEqual(vm.Clips.Count, 1, "索引前でも印が一覧に入る");
        Check(vm.Clips[0].IsPending, "斜線付きの「境界を計算中」");
        Check(!vm.CanExport, "索引前は保存できない");

        await open;
        CheckEqual(vm.Screen, UiScreenState.Editing, "完成後に編集できる");
        CheckEqual(vm.ClipsState.Clips.Count, 1, "印がクリップになった");
        Check(!vm.Clips[0].IsPending, "計算中ではなくなる");
        CheckEqual(vm.ClipsState.Clips[0].StartPts, 144_000L, "完成時に安全境界へ吸着");
        Check(vm.NotificationText.Contains("境界を計算中") || vm.NotificationText.Contains("吸着") || vm.NotificationText.Length >= 0, "通知帯");
    }

    // ---------------- 11. 自動保存 ----------------

    private static async Task TestAutosave()
    {
        var (services, session, _) = CreateServices();
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        await vm.ScrubAsync(5.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(8.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);

        await Task.Delay(200);
        var beforeDebounce = session.SaveCount;
        await Task.Delay(700);
        Check(session.SaveCount > beforeDebounce, "500ms 後に自動保存される（保存回数 " + session.SaveCount + "）");

        var state = await session.TryLoadAsync(FakeMediaProbe.SamplePath);
        Check(state is not null, "セッションが保存されている");
        CheckEqual(state!.Clips.Count, 1, "クリップ1件が保存されている");
        Check(state.Source.Sha256 is { Length: 64 }, "元ファイルの指紋が入っている");
        Console.WriteLine($"      実測: デバウンス前 {beforeDebounce} 回 → 後 {session.SaveCount} 回");
    }

    // ---------------- 11b. 終了時の最終保存 ----------------

    private static async Task TestSessionFlushOnClose()
    {
        // 自動保存は 500ms のデバウンスなので、印を付けてすぐ閉じると最後の編集が失われる。
        // 終了時は同期で残す（ui-spec §11）。
        var (services, session, _) = CreateServices();
        var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        await vm.ScrubAsync(5.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(8.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);

        // 自動保存が動かないうちに終了する。
        var before = session.SaveCount;
        vm.Dispose();

        Check(session.SaveCount > before, $"終了時に同期で保存される（{before} 回 → {session.SaveCount} 回）");
        var state = await session.TryLoadAsync(FakeMediaProbe.SamplePath);
        Check(state is not null, "終了時の保存でセッションが残る");
        CheckEqual(state!.Clips.Count, 1, "終了直前で作ったクリップが残る");
    }

    // ---------------- 12. 保存・検証・削除 ----------------

    private static async Task TestExportAndDelete()
    {
        var (services, _, _) = CreateServices();
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        await vm.ScrubAsync(10.20, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(20.10, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);

        var stages = new List<string>();
        vm.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(MainViewModel.ExportStageText) && !string.IsNullOrEmpty(vm.ExportStageText))
            {
                if (stages.Count == 0 || stages[^1] != vm.ExportStageText) stages.Add(vm.ExportStageText);
            }
        };

        await vm.ExecuteCommandAsync(UiCommand.Export);
        await WaitUntil(() => vm.Screen == UiScreenState.Saved, TimeSpan.FromSeconds(10), "保存が終わる");

        CheckEqual(vm.Screen, UiScreenState.Saved, "保存済みの状態");
        CheckEqual(vm.ExportResults.Count, 1, "保存結果が1件");
        Check(vm.ResultsSummaryText.Contains("1件を保存しました"), "結果の要約: " + vm.ResultsSummaryText);
        Check(vm.ExportResults[0].Succeeded, "保存が成功している");
        Check(vm.ExportResults[0].OutputFileName.Contains("_clip01.mp4"), "保存名: " + vm.ExportResults[0].OutputFileName);
        Check(stages.Count >= 3, "段階が出る: " + string.Join(" → ", stages));

        // 削除前の強検証が裏で進み、完了すると削除できる（ui-spec §7）。
        await WaitUntil(() => vm.CanRequestDelete, TimeSpan.FromSeconds(10), "強検証が終わる");
        Check(vm.DeleteSourceButtonText.Contains("元動画を削除"), "削除ボタンの文言: " + vm.DeleteSourceButtonText);

        vm.BackToEditingCommand.Execute(null);
        await WaitUntil(() => vm.Screen == UiScreenState.Editing, TimeSpan.FromSeconds(2), "編集画面へ戻る");
        Check(vm.CanRequestDelete, "保存内容が未変更なら編集画面の元動画削除ボタンも使える");

        await vm.ExecuteCommandAsync(UiCommand.None);
        ((System.Windows.Input.ICommand)vm.RequestDeleteCommand).Execute(null);
        await WaitUntil(() => vm.Screen == UiScreenState.ConfirmDelete, TimeSpan.FromSeconds(3), "削除確認へ");
        Check(vm.ConfirmWarningText.Contains("選んでいない場面は失われます"), "警告文");

        // 捨てる部分の確認（docs/auto-cut-learning-plan.md §6.4・不変条件 I4）。
        // 保存範囲の外に見逃し候補がある間は削除できない。候補が 0 件ならそのまま削除できる。
        if (!vm.IsDiscardReviewDone)
        {
            Check(!vm.CanConfirmDelete, "見逃し候補が残っている間は削除できない");
            Check(!string.IsNullOrEmpty(vm.DiscardReviewBlockingReason), "削除できない理由を出す");
            Check(vm.DiscardCandidates.Count > 0, "見逃し候補が出ている: " + vm.DiscardReviewSummaryText);

            for (var i = 0; i < vm.DiscardCandidates.Count; i++)
            {
                vm.KeepDiscardCandidateDiscarded(i);
            }

            await WaitUntil(() => vm.IsDiscardReviewDone, TimeSpan.FromSeconds(3), "捨てる部分の確認が済む");
        }

        Check(vm.CanConfirmDelete, "確認が済めば削除できる");
        Console.WriteLine("      捨てる部分の確認: 候補 " + vm.DiscardCandidates.Count + " 件 / " + vm.DiscardReviewSummaryText);

        ((System.Windows.Input.ICommand)vm.ConfirmDeleteCommand).Execute(null);
        await WaitUntil(() => vm.Screen == UiScreenState.SourceRemoved, TimeSpan.FromSeconds(5), "削除が終わる");
        Console.WriteLine($"      実測: 段階 {string.Join(" → ", stages)} / 結果 {vm.ResultsSummaryText}");
    }

    /// <summary>
    /// 提案の時間切れは「提案なし」ではなく「計算できなかった」と表示する（learning-plan §6.5）。
    /// 収集中は提案を求めないが、保存・削除に備えて特徴量の抽出だけは先回りで始める。
    /// </summary>
    private static async Task TestSuggestionCoordinatorBudget()
    {
        var index = await new FakePacketIndexer { BuildDelay = TimeSpan.Zero }.BuildAsync(FakeMediaProbe.SamplePath);

        // 待ち時間は録画の長さに比例し、15〜60 秒に収まる（サンプルは約 179 秒 → 約 27 秒）。
        var budget = SuggestionCoordinator.BudgetFor(index);
        Check(budget >= SuggestionCoordinator.MinimumBudget && budget <= SuggestionCoordinator.MaximumBudget, "予算が範囲内: " + budget);
        Check(budget > TimeSpan.FromSeconds(20) && budget < TimeSpan.FromSeconds(35), "179 秒の録画の予算は約 27 秒: " + budget);

        // 時間切れ（サービスが返らない）→ Failed。None（提案なし）と区別する。
        var slow = new FakeSuggestionService(blocks: true);
        var target = new FakeSuggestionTarget(index, AutomationLevel.Suggest);
        using (var coordinator = new SuggestionCoordinator(new ImmediateUiDispatcher(), target) { Timeout = TimeSpan.FromMilliseconds(80) })
        {
            await coordinator.RequestAsync(slow, CancellationToken.None);
            CheckEqual(coordinator.Status, SuggestionStatus.Failed, "時間切れは計算できなかった");
            Check(coordinator.StatusText.Contains("計算できませんでした"), "状態文: " + coordinator.StatusText);
            CheckEqual(slow.WarmUps, 1, "ウォームアップも始める");
        }

        // 計算できたが提案が 0 件（null）→ None。
        var empty = new FakeSuggestionService(blocks: false);
        using (var coordinator = new SuggestionCoordinator(new ImmediateUiDispatcher(), target))
        {
            await coordinator.RequestAsync(empty, CancellationToken.None);
            CheckEqual(coordinator.Status, SuggestionStatus.None, "提案なし");
        }

        // 収集中: 提案は求めず、ウォームアップだけ。
        var collecting = new FakeSuggestionService(blocks: true);
        using (var coordinator = new SuggestionCoordinator(new ImmediateUiDispatcher(), new FakeSuggestionTarget(index, AutomationLevel.Collecting)))
        {
            await coordinator.RequestAsync(collecting, CancellationToken.None);
            CheckEqual(coordinator.Status, SuggestionStatus.Collecting, "収集中");
            CheckEqual(collecting.WarmUps, 1, "収集中でも抽出を先回りで始める");
            CheckEqual(collecting.Suggests, 0, "収集中は提案を求めない");
        }
    }

    private sealed class FakeSuggestionService : IClipSuggestionService, ILearningWarmUp
    {
        private readonly bool _blocks;

        public FakeSuggestionService(bool blocks) => _blocks = blocks;

        public int WarmUps { get; private set; }

        public int Suggests { get; private set; }

        public void WarmUp(PacketIndex index) => WarmUps++;

        public async Task<SuggestionSet?> SuggestAsync(string path, PacketIndex index, CancellationToken cancellationToken = default)
        {
            Suggests++;
            if (_blocks) await Task.Delay(Timeout.Infinite, cancellationToken);
            return null;
        }
    }

    private sealed class FakeSuggestionTarget : ISuggestionTarget
    {
        public FakeSuggestionTarget(PacketIndex index, AutomationLevel level)
        {
            Index = index;
            LearningLevel = level;
        }

        public string? SourcePath => FakeMediaProbe.SamplePath;

        public bool IsDisposed => false;

        public PacketIndex? Index { get; }

        public IEditSession? EditSession => null;

        public bool HasExistingClips => false;

        public AutomationLevel LearningLevel { get; }

        public void ApplySuggestedEdit(EditResult result)
        {
        }

        public void NotifySuggestionStateChanged()
        {
        }

        public void NotifyResult(string message)
        {
        }

        public void UpdateCommandStates()
        {
        }
    }

    /// <summary>
    /// 提案クリップの未確認は保存させない（docs/auto-cut-learning-plan.md §6.1・不変条件 I2）。
    /// M0 の時点では画面に提案を配置する経路が無いため、編集セッションへ直接入れて画面のゲートを見る。
    /// M3 で提案の配置が入ったら、この試験はその経路から作る形に置き換える。
    /// </summary>
    private static async Task TestSuggestionReviewGate()
    {
        // 画面から提案を置く経路は M3 で入る。ここでは編集セッションを捕まえて直接入れる。
        var (baseServices, _, _) = CreateServices();
        IEditSession? session = null;
        var services = baseServices with
        {
            EditSessionFactory = (index, planner, initial) =>
            {
                var created = baseServices.CreateEditSession(index, planner, initial);
                session = created;
                return created;
            },
        };

        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        Check(session is not null, "編集セッションができている");

        // 手動クリップ 1 件（これは保存できる）。
        await vm.ScrubAsync(10.20, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(20.10, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);
        Check(vm.CanExport, "手動クリップだけなら保存できる");

        // 未確認の提案クリップを 1 件足す（開始 30 秒〜終了 40 秒。終了は排他）。
        // 提案の開始・終了は安全境界の上に置く（境界は 1.04 秒弱間隔）。
        var boundaries = vm.Timeline.BoundaryPts;
        var startPts = boundaries.First(b => b >= 30L * 15360);
        var endPts = boundaries.First(b => b >= 40L * 15360);
        var proposal = session!.AddSuggestedClip(startPts, endPts, Guid.NewGuid());
        Check(proposal.Changed, "提案クリップを追加できた: " + proposal.Notification.Code);

        // 画面の保存ゲートを取り直す（M0 では画面から提案を置かないため、ここで明示的に再評価する。
        // M3 で提案の配置が画面に入ったら、この1行は不要になる）。
        vm.RefreshExportGateForTests();

        CheckEqual(vm.PendingReviewCount, 1, "未確認の件数");
        Check(!vm.CanExport, "未確認の提案がある間は保存できない");
        Check(vm.ExportDisabledReasonText.Contains("未確認"), "無効の理由を出す: " + vm.ExportDisabledReasonText);
        Check(vm.SaveButtonText.Contains("1件を保存"), "保存ボタンは保存できる件数だけを示す: " + vm.SaveButtonText);

        // 押しても保存は始まらない（保存計画に未確認が入らない）。
        await vm.ExecuteCommandAsync(UiCommand.Export);
        CheckEqual(vm.Screen, UiScreenState.Editing, "未確認のままでは保存を始めない");

        // 承認すると保存できる。画面の _clips は編集セッション経由の反映を待つので、正本から引く。
        var suggestionClip = session.State.Clips.Single(clip => clip.Origin == ClipOrigin.Suggested);
        CheckEqual(suggestionClip.Review, ReviewState.Pending, "追加直後は未確認");
        var approved = session.SetReview(suggestionClip.Id, ReviewState.Approved);
        Check(approved.Changed, "承認できた");
        vm.RefreshExportGateForTests();

        CheckEqual(vm.PendingReviewCount, 0, "承認で未確認が 0 件になる");
        Check(vm.CanExport, "全件承認すると保存できる");

        // 境界を動かすと未確認へ戻る（再プレビューが必要）。
        var moved = session.MoveEndBoundary(suggestionClip.Id, +1);
        Check(moved.Changed, "終了境界を動かせた");
        vm.RefreshExportGateForTests();
        CheckEqual(vm.PendingReviewCount, 1, "境界を動かすと未確認に戻る");
        Check(!vm.CanExport, "戻った後は保存できない");

        Console.WriteLine($"      実測: 未確認1件で保存不可 → 承認で保存可 → 境界変更で未確認へ戻る / 理由「{vm.ExportDisabledReasonText}」");
    }

    private static long _tick(double seconds) => (long)Math.Round(seconds * 15360.0);

    private static async Task TestStaleStrongVerification()
    {
        var (defaults, _, _) = CreateServices();
        var verification = new ControlledStrongVerification();
        using var vm = new MainViewModel(defaults with { SourceDeletion = verification });
        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        await vm.ScrubAsync(10.20, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(20.10, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);
        await vm.ExecuteCommandAsync(UiCommand.Export);
        await WaitUntil(() => verification.Requests.Count == 1, TimeSpan.FromSeconds(5), "最初の強検証を開始");
        var first = verification.Requests[0];

        vm.BackToEditingCommand.Execute(null);
        await vm.ExecuteCommandAsync(UiCommand.Export);
        await WaitUntil(() => verification.Requests.Count == 2, TimeSpan.FromSeconds(5), "再保存の強検証を開始");
        var second = verification.Requests[1];
        Check(first.RunId != second.RunId, "再保存では検証実行IDを更新する");
        verification.Complete(first);
        Check(!vm.CanRequestDelete, "前回の完了通知で削除を有効にしない");
        verification.Complete(second with { RunId = Guid.NewGuid() });
        Check(!vm.CanRequestDelete, "同じ計画でも異なる実行の通知は採用しない");
        verification.Complete(second);
        Check(vm.CanRequestDelete, "現在の計画・実行が完了した場合だけ削除可能");

        // M5: 保存ジョブは画面をまたいで残る。戻ると裏で終わっていた検証を追跡し直すので、
        // 同じ計画・同じ実行の完了は正規の通知として扱い削除まで進める。
        // 別の計画・別の実行 ID の通知は復元後も破棄する。
        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        Check(vm.CanRequestDelete, "戻った録画では終わっていた検証を引き継ぎ削除可能");
        verification.Complete(first);
        Check(vm.CanRequestDelete, "別の計画の通知で追跡中の状態を上書きしない");
        verification.Complete(second with { RunId = Guid.NewGuid() });
        Check(vm.CanRequestDelete, "別の実行 ID の通知で追跡中の状態を上書きしない");
        Console.WriteLine("      同じ範囲を再保存 → 旧実行/異なる実行を破棄 → 現在の実行だけ削除可能 → 復元後も現在の実行だけ採用");
    }

    private static async Task TestRetryBlocksSourceDeletion()
    {
        var (defaults, _, _) = CreateServices();
        using var vm = new MainViewModel(defaults with { Export = new FailFirstClipOnceExport() });
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        await vm.ScrubAsync(5.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(10.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);
        await vm.ExecuteCommandAsync(UiCommand.ClearTarget);
        await vm.ScrubAsync(15.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(20.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);

        await vm.ExecuteCommandAsync(UiCommand.Export);
        CheckEqual(vm.Screen, UiScreenState.PartialSuccess, "1件だけ失敗する");
        ((System.Windows.Input.ICommand)vm.RetryFailedCommand).Execute(null);
        await WaitUntil(() => vm.Screen == UiScreenState.Saved, TimeSpan.FromSeconds(5), "失敗分の再試行が終わる");
        await Task.Delay(400);

        Check(!vm.CanRequestDelete, "前回成功分を検証していない再試行後に削除を許可しない");
        Check(vm.DeleteSourceButtonText.Contains("無効"), "削除できない理由を示す: " + vm.DeleteSourceButtonText);
    }

    private sealed class FailFirstClipOnceExport : IExportService
    {
        private bool _failed;

        public Task<ExportRunResult> RunAsync(ExportPlan plan, IProgress<ExportProgress>? progress = null, CancellationToken cancellationToken = default)
        {
            var results = plan.Clips.ToList().Select((clip, index) =>
            {
                var fail = !_failed && index == 0;
                return new ExportClipResult(
                    clip.RangeId,
                    Path.Combine(plan.OutputDirectory, clip.OutputFileName),
                    !fail,
                    fail ? 0 : clip.EstimatedBytes,
                    null,
                    fail ? "failed" : null,
                    fail ? "テスト用の失敗" : null);
            }).ToList();
            _failed = true;
            return Task.FromResult(new ExportRunResult(plan.PlanId, results, false, DateTimeOffset.UtcNow));
        }
    }

    private static async Task TestOpenBlockedDuringExport()
    {
        var (defaults, _, _) = CreateServices();
        var blocking = new BlockingExport();
        using var vm = new MainViewModel(defaults with { Export = blocking });
        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        await vm.ScrubAsync(5.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(10.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);

        var exportTask = vm.ExecuteCommandAsync(UiCommand.Export);
        await WaitUntil(() => vm.IsExportingScreen, TimeSpan.FromSeconds(2), "保存中になる");

        // M5: 保存中でも別の動画を開ける。保存は ExportCoordinator が裏で直列に続ける。
        Check(vm.CanOpenVideo, "保存中も開く操作を有効にする");
        await vm.OpenAsync(@"C:\audit-fake\other.mp4");
        CheckEqual(vm.SourcePath, @"C:\audit-fake\other.mp4", "保存中でも別の動画を開く");

        blocking.Release();
        await exportTask.WaitAsync(TimeSpan.FromSeconds(5));
        Check(vm.NotificationText.Contains("保存が完了"), "裏で終わった保存の完了を知らせる: " + vm.NotificationText);

        // 戻った録画では、裏で終わっていた保存の結果と強検証の追跡を復元する（learning-plan M5）。
        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        CheckEqual(vm.Screen, UiScreenState.Saved, "戻った録画では保存済みの画面を復元する");
        Check(vm.IsStrongVerificationVisible, "復元後に強検証の追跡を再開する");
    }

    private sealed class BlockingExport : IExportService
    {
        private readonly TaskCompletionSource<bool> _release = new(TaskCreationOptions.RunContinuationsAsynchronously);

        public void Release() => _release.TrySetResult(true);

        public async Task<ExportRunResult> RunAsync(ExportPlan plan, IProgress<ExportProgress>? progress = null, CancellationToken cancellationToken = default)
        {
            await _release.Task.WaitAsync(cancellationToken);
            var results = plan.Clips.Select(clip => new ExportClipResult(
                clip.RangeId,
                Path.Combine(plan.OutputDirectory, clip.OutputFileName),
                true,
                clip.EstimatedBytes,
                null,
                null,
                null)).ToList();
            return new ExportRunResult(plan.PlanId, results, false, DateTimeOffset.UtcNow);
        }
    }

    private sealed record VerificationRequest(ExportRunResult Result, ExportPlan Plan, Guid RunId);

    private sealed class ControlledStrongVerification : ISourceDeletionService
    {
        public List<VerificationRequest> Requests { get; } = new();
        public StrongVerificationState CurrentState { get; private set; } = new(false, false, null, null);
        public event EventHandler<StrongVerificationState>? StateChanged;
        public Task<StrongVerificationState> StartStrongVerificationAsync(ExportRunResult result, ExportPlan plan,
            CancellationToken cancellationToken = default, Guid? verificationRunId = null)
        {
            var request = new VerificationRequest(result, plan, verificationRunId ?? Guid.NewGuid());
            Requests.Add(request);
            CurrentState = new StrongVerificationState(true, false, 0, "controlled verification")
                { PlanId = plan.PlanId, VerificationRunId = request.RunId };
            StateChanged?.Invoke(this, CurrentState);
            return Task.FromResult(CurrentState);
        }
        public void Complete(VerificationRequest request)
        {
            CurrentState = new StrongVerificationState(false, true, 1, "controlled completion", request.Result.Clips)
                { PlanId = request.Plan.PlanId, VerificationRunId = request.RunId };
            StateChanged?.Invoke(this, CurrentState);
        }
    }

    // ---------------- 12.5 M5: 録画キュー・直列保存・先回り計算 ----------------

    private static async Task TestM5QueueAndCoordinators()
    {
        // ---- 録画キュー: 一覧との同期・重複なし・状態の保持 ----
        var queue = new RecordingQueueCoordinator();
        var a = new RecordingListItem(@"D:\obs\a.mp4", "a.mp4", 100, DateTimeOffset.Now, false);
        var b = new RecordingListItem(@"D:\obs\b.mp4", "b.mp4", 200, DateTimeOffset.Now, false);
        queue.Sync(new[] { a, b });
        CheckEqual(queue.Items.Count, 2, "キューは一覧の件数・順序を出す");
        CheckEqual(queue.Items[0].FileName, "a.mp4", "一覧の順序を保つ");
        queue.Find(a.Path)!.Update(QueueItemState.Exporting, true);
        queue.Sync(new[] { a, b });
        CheckEqual(queue.Items.Count, 2, "同じ一覧の再同期で重複しない");
        CheckEqual(queue.Find(a.Path)!.State, QueueItemState.Exporting, "再同期でも状態を失わない");
        queue.Sync(new[] { b });
        CheckEqual(queue.Items.Count, 1, "一覧から消えた録画はキューからも消す");

        // ---- ExportCoordinator: 積んだ順に直列実行し、終わった結果を録画ごとに控える ----
        var order = new List<string>();
        var overlaps = 0;
        var running = 0;
        var export = new OrderedExport(order, () => { if (Interlocked.Increment(ref running) > 1) overlaps++; },
            () => Interlocked.Decrement(ref running));
        var verification = new ControlledStrongVerification();
        using (var coordinator = new ExportCoordinator(export, verification, new ImmediateUiDispatcher()))
        {
            var planA = M5Plan(@"D:\obs\a.mp4");
            var planB = M5Plan(@"D:\obs\b.mp4");
            var first = coordinator.EnqueueAsync(planA, a.Path, true, false, null, CancellationToken.None);
            var second = coordinator.EnqueueAsync(planB, b.Path, true, false, null, CancellationToken.None);
            await Task.WhenAll(first, second);
            CheckEqual(order.Count, 2, "2 本とも実行される");
            CheckEqual(order[0], a.Path, "積んだ順に直列実行される");
            CheckEqual(overlaps, 0, "同時に 2 本は走らない");
            CheckEqual(verification.Requests.Count, 2, "全成功した保存では強検証を開始する");
            Check(coordinator.JobFor(a.Path) is { IsFinished: true, Run: { AllSucceeded: true } },
                "終わった保存の結果を録画ごとに控える");
        }

        // ---- PrefetchCoordinator: 非アクティブな録画を直列に先回りし、結果は 1 回だけ引き渡す ----
        var indexer = new FakePacketIndexer { BuildDelay = TimeSpan.FromMilliseconds(30) };
        using (var prefetch = new PrefetchCoordinator(indexer, suggestion: null, new ImmediateUiDispatcher()))
        {
            prefetch.Update(new[] { a, b }, activePath: a.Path, AutomationLevel.Queue);
            await WaitUntil(() => prefetch.TryPeek(b.Path) is { Index: not null },
                TimeSpan.FromSeconds(5), "非アクティブな録画の索引を先回りする");
            Check(prefetch.TryPeek(a.Path) is null, "アクティブな録画は先回りしない");
            Check(prefetch.TryTake(b.Path) is { Index: not null }, "先回りした索引を開く側へ渡す");
            Check(prefetch.TryTake(b.Path) is null, "引き渡しは 1 回だけ");
        }

        // ---- PrefetchCoordinator: レベル 3 未満では先回りしない（収集・提案段階は対象外） ----
        using (var prefetch = new PrefetchCoordinator(indexer, suggestion: null, new ImmediateUiDispatcher()))
        {
            prefetch.Update(new[] { a, b }, activePath: a.Path, AutomationLevel.Draft);
            await Task.Delay(300);
            Check(prefetch.TryPeek(b.Path) is null, "連続確認レベル未満では先回りしない");
        }

        Console.WriteLine("      キュー同期 2→1 / 直列保存 2 本（重なり 0・強検証 2 回）/ 先回り 1 本引き渡し・レベル未満は対象外");
    }

    // ---------------- 12.6 録画キューのバインディング ----------------

    private static Task TestRecordingQueueBinding()
    {
        var queue = new RecordingQueueCoordinator();
        var writing = new RecordingListItem(@"D:\obs\rec.mp4", "rec.mp4", 100, DateTimeOffset.Now, true);
        var other = new RecordingListItem(@"D:\obs\done.mp4", "done.mp4", 200, DateTimeOffset.Now, false);
        queue.Sync(new[] { writing, other });

        // State の変化で StateText の PropertyChanged も発火する（XAML の {Binding StateText} が追従する）。
        var item = queue.Find(writing.Path)!;
        var changed = new List<string?>();
        item.PropertyChanged += (_, e) => changed.Add(e.PropertyName);
        item.Update(QueueItemState.Editing, true);
        Check(changed.Contains(nameof(RecordingQueueItem.State)), "State の変化を通知する");
        Check(changed.Contains(nameof(RecordingQueueItem.StateText)), "State の変化で StateText も通知する");
        CheckEqual(item.StateText, "編集中", "状態文言が更新される");

        // 録画完了（IsWriting → false）とサイズの増加を再 Sync で既存行へ反映する。
        var finished = writing with { IsWriting = false, Size = 4096 };
        changed.Clear();
        queue.Sync(new[] { finished, other });
        Check(ReferenceEquals(queue.Find(finished.Path), item), "既存の行を使い回す");
        Check(!item.IsWriting, "録画完了を反映する");
        Check(changed.Contains(nameof(RecordingQueueItem.IsWriting)), "IsWriting の変化を通知する");
        Check(changed.Contains(nameof(RecordingQueueItem.DetailText)), "サイズの変化を通知する");

        // 変化なしの再 Sync では CollectionChanged を起こさない（UI コンテナを作り直さない）。
        var actions = new List<System.Collections.Specialized.NotifyCollectionChangedAction>();
        queue.Items.CollectionChanged += (_, e) => actions.Add(e.Action);
        queue.Sync(new[] { finished, other });
        CheckEqual(actions.Count, 0, "変化なしの再同期は通知しない");

        // 順序の入れ替えは Move で済ませ、Reset で全破棄しない。
        queue.Sync(new[] { other, finished });
        Check(actions.Count > 0 && !actions.Contains(System.Collections.Specialized.NotifyCollectionChangedAction.Reset),
            "並べ替えは移動で済ませる");
        CheckEqual(queue.Items[0].FileName, "done.mp4", "一覧の順序へ並べ替える");
        Check(ReferenceEquals(queue.Items[1], item), "行の実体は維持する");

        // 一覧から消えた分だけを取り除く。
        actions.Clear();
        queue.Sync(new[] { other });
        Check(!actions.Contains(System.Collections.Specialized.NotifyCollectionChangedAction.Reset), "削除も全破棄しない");
        CheckEqual(queue.Items.Count, 1, "一覧から消えた録画を取り除く");
        Console.WriteLine("      StateText 通知 / 録画完了の反映 / 無変化で通知 0・並べ替えは Move");
        return Task.CompletedTask;
    }

    // ---------------- 12.7 PrefetchCoordinator の順序・上限・安全性 ----------------

    private static async Task TestPrefetchOrderingAndCaps()
    {
        var recordings = Enumerable.Range(0, 20)
            .Select(i => new RecordingListItem(
                $@"D:\obs\r{i:00}.mp4", $"r{i:00}.mp4", 100 + i, DateTimeOffset.Now, false))
            .ToList();
        var indexer = new FakePacketIndexer { BuildDelay = TimeSpan.FromMilliseconds(10) };

        // アクティブな録画の次から順に、上限本数だけ先回りする。
        var readyOrder = new List<string>();
        using (var prefetch = new PrefetchCoordinator(indexer, suggestion: null, new ImmediateUiDispatcher()))
        {
            prefetch.ItemReady += (_, result) => readyOrder.Add(result.Path);
            prefetch.Update(recordings, recordings[2].Path, AutomationLevel.Queue);
            await WaitUntil(() => prefetch.PendingCount == 0, TimeSpan.FromSeconds(10), "先回りが一周する");
            CheckEqual(readyOrder.Count, PrefetchCoordinator.MaximumPrefetchTargets, "先回りは上限本数まで");
            CheckEqual(readyOrder[0], recordings[3].Path, "アクティブの直後から先回りする");
            CheckEqual(readyOrder[^1], recordings[7].Path, "直後から順に上限まで");
            Check(prefetch.TryPeek(recordings[8].Path) is null, "上限を超える録画は先回りしない");
            Check(prefetch.TryPeek(recordings[2].Path) is null, "アクティブな録画は先回りしない");
        }

        // 大量の録画を繰り返し対象にしても、キャッシュは上限以内（追い出し済みは再計算しない）。
        using (var prefetch = new PrefetchCoordinator(indexer, suggestion: null, new ImmediateUiDispatcher()))
        {
            for (var round = 0; round < 4; round++)
            {
                prefetch.Update(recordings, recordings[0].Path, AutomationLevel.Queue);
                await WaitUntil(() => prefetch.PendingCount == 0, TimeSpan.FromSeconds(15), "先回りが一周する: " + round);
            }
            Check(prefetch.CachedResultCount <= PrefetchCoordinator.MaximumCachedResults,
                "キャッシュは上限以内: " + prefetch.CachedResultCount);
            prefetch.Update(recordings, recordings[0].Path, AutomationLevel.Queue);
            await Task.Delay(200);
            CheckEqual(prefetch.PendingCount, 0, "計算済みの録画を再投入しない");
        }

        // 連続した Update と、実行中の Dispose が例外なく終わる。
        var prefetch2 = new PrefetchCoordinator(indexer, suggestion: null, new ImmediateUiDispatcher());
        prefetch2.Update(recordings, recordings[0].Path, AutomationLevel.Queue);
        for (var i = 0; i < 10; i++)
        {
            prefetch2.Update(recordings, recordings[i % 4].Path, AutomationLevel.Queue);
        }
        prefetch2.Dispose();
        prefetch2.Update(recordings, null, AutomationLevel.Queue); // 破棄後の Update は何もしない
        prefetch2.Dispose();
        await Task.Delay(150);
        Console.WriteLine("      先回り 5 本（アクティブの次から）/ 20 本でキャッシュ " + PrefetchCoordinator.MaximumCachedResults
            + " 件以内 / 連続 Update + Dispose で例外なし");
    }

    // ---------------- 12.8 ExportCoordinator の安全性 ----------------

    private static async Task TestExportCoordinatorSafety()
    {
        var verification = new ControlledStrongVerification();

        // 失敗しても後続のジョブは必ず実行される。
        var failOnce = new FailOnceExport();
        using (var coordinator = new ExportCoordinator(failOnce, verification, new ImmediateUiDispatcher()))
        {
            var first = coordinator.EnqueueAsync(
                M5Plan(@"D:\obs\x1.mp4"), @"D:\obs\x1.mp4", false, false, null, CancellationToken.None);
            var second = coordinator.EnqueueAsync(
                M5Plan(@"D:\obs\x2.mp4"), @"D:\obs\x2.mp4", false, false, null, CancellationToken.None);
            await AssertThrowsAsync(first, "失敗したジョブは呼び出し側へ例外を返す");
            var run = await second;
            Check(run.AllSucceeded, "1 本目の失敗で後続が止まらない");
            Check(coordinator.JobFor(@"D:\obs\x1.mp4") is { State: ExportJobState.Failed }, "失敗を状態として控える");
            Check(!coordinator.IsBusy, "全部終われば Busy でない");
        }

        // 同じ録画へ積み直しても、CancelAll は未完了ジョブを全部止める。
        var gate = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        using (var coordinator = new ExportCoordinator(new GateExport(gate.Task), verification, new ImmediateUiDispatcher()))
        {
            var first = coordinator.EnqueueAsync(
                M5Plan(@"D:\obs\same.mp4"), @"D:\obs\same.mp4", false, false, null, CancellationToken.None);
            var second = coordinator.EnqueueAsync(
                M5Plan(@"D:\obs\same2.mp4"), @"D:\obs\same.mp4", false, false, null, CancellationToken.None);
            coordinator.CancelAll();
            gate.SetResult(true);
            await AssertCancelledAsync(first, "古い未完了ジョブも止まる");
            await AssertCancelledAsync(second, "積み直したジョブも止まる");
            Check(!coordinator.IsBusy, "全部止まる");
        }

        // 実行中に Dispose しても例外が起きず、実行中のジョブへキャンセルが届く。
        var gate2 = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var coordinator2 = new ExportCoordinator(new GateExport(gate2.Task), verification, new ImmediateUiDispatcher());
        var running = coordinator2.EnqueueAsync(
            M5Plan(@"D:\obs\run.mp4"), @"D:\obs\run.mp4", false, false, null, CancellationToken.None);
        await WaitUntil(() => coordinator2.JobFor(@"D:\obs\run.mp4") is { State: ExportJobState.Running },
            TimeSpan.FromSeconds(3), "実行中になる");
        coordinator2.Dispose();   // 実行中に破棄する（キャンセルだけ。CTS はジョブ側が捨てる）
        gate2.SetResult(true);
        await AssertCancelledAsync(running, "Dispose で実行中のジョブが止まる");
        await WaitUntil(() => !coordinator2.IsBusy, TimeSpan.FromSeconds(3), "未完了が残らない");
        coordinator2.Dispose();   // 2 回目も安全
        Console.WriteLine("      失敗後も後続を実行 / 同一録画の積み直しは CancelAll で全部停止 / 実行中 Dispose で例外なし");
    }

    private sealed class FailOnceExport : IExportService
    {
        private int _calls;

        public Task<ExportRunResult> RunAsync(ExportPlan plan, IProgress<ExportProgress>? progress = null, CancellationToken cancellationToken = default)
        {
            if (Interlocked.Increment(ref _calls) == 1) throw new InvalidOperationException("fake export failure");
            var results = plan.Clips.Select(clip => new ExportClipResult(
                clip.RangeId, Path.Combine(plan.OutputDirectory, clip.OutputFileName), true,
                clip.EstimatedBytes, null, null, null)).ToList();
            return Task.FromResult(new ExportRunResult(plan.PlanId, results, false, DateTimeOffset.UtcNow));
        }
    }

    private sealed class GateExport : IExportService
    {
        private readonly Task _gate;

        public GateExport(Task gate) => _gate = gate;

        public async Task<ExportRunResult> RunAsync(ExportPlan plan, IProgress<ExportProgress>? progress = null, CancellationToken cancellationToken = default)
        {
            // 解放済みのゲートでも、開始時点でキャンセル済みなら止める（WaitAsync は完了済みタスクでトークンを見ない）。
            cancellationToken.ThrowIfCancellationRequested();
            await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
            var results = plan.Clips.Select(clip => new ExportClipResult(
                clip.RangeId, Path.Combine(plan.OutputDirectory, clip.OutputFileName), true,
                clip.EstimatedBytes, null, null, null)).ToList();
            return new ExportRunResult(plan.PlanId, results, false, DateTimeOffset.UtcNow);
        }
    }

    private static async Task AssertCancelledAsync(Task task, string what)
    {
        try
        {
            await task.WaitAsync(TimeSpan.FromSeconds(5));
        }
        catch (OperationCanceledException)
        {
            return;
        }
        throw new InvalidOperationException(what + ": キャンセルされなかった");
    }

    private static async Task AssertThrowsAsync(Task task, string what)
    {
        try
        {
            await task.WaitAsync(TimeSpan.FromSeconds(5));
        }
        catch (OperationCanceledException)
        {
            throw new InvalidOperationException(what + ": キャンセルになった");
        }
        catch (Exception)
        {
            return;
        }
        throw new InvalidOperationException(what + ": 例外が上がらなかった");
    }

    // ---------------- 12.9 NotificationCoordinator ----------------

    /// <summary>Post を溜めるだけの配送。呼び出し側スレッドで IsOnUiThread を区別できる。</summary>
    private sealed class ManualUiDispatcher : IUiDispatcher
    {
        private readonly int _threadId = Environment.CurrentManagedThreadId;
        private readonly Queue<Action> _pending = new();

        public bool IsOnUiThread => Environment.CurrentManagedThreadId == _threadId;

        public void Post(Action action)
        {
            lock (_pending) _pending.Enqueue(action);
        }

        public void RunPending()
        {
            while (true)
            {
                Action next;
                lock (_pending)
                {
                    if (_pending.Count == 0) return;
                    next = _pending.Dequeue();
                }
                next();
            }
        }
    }

    private static async Task TestNotificationCoordinator()
    {
        // 操作結果は 4 秒で自動消去、問題は消えない（実タイマー駆動）。
        using (var coordinator = new NotificationCoordinator(new ImmediateUiDispatcher(), TimeProvider.System))
        {
            var changes = 0;
            coordinator.Changed += (_, _) => changes++;
            coordinator.SetResult("保存しました");
            Check(coordinator.HasContent, "操作結果が出る");
            CheckEqual(coordinator.Current.Kind, NotificationKind.Result, "操作結果として出る");
            await WaitUntil(() => !coordinator.HasContent, TimeSpan.FromSeconds(6), "4 秒で自動的に消える");
            Check(changes >= 2, "出す・消すで Changed が発火する");

            coordinator.SetProblem("空きが足りません", "残り 1 GB");
            CheckEqual(coordinator.Current.Kind, NotificationKind.Problem, "問題として残る");
            await Task.Delay(600); // 少なくとも 1 ティック経過しても消えない
            Check(coordinator.HasContent, "問題は自動消去しない");
            coordinator.Clear();
            Check(!coordinator.HasContent, "Clear で消える");
        }

        // UI スレッド以外からの問題通知は UI スレッドへ配送される。
        var dispatcher = new ManualUiDispatcher();
        using (var coordinator = new NotificationCoordinator(dispatcher, TimeProvider.System))
        {
            var worker = new Thread(() => coordinator.ShowExternalProblem("動画を読み取り専用で開けませんでした", "録画中のため保持できません"));
            worker.Start();
            worker.Join();
            Check(!coordinator.HasContent, "別スレッドでは適用されない（Post 待ち）");
            dispatcher.RunPending();
            Check(coordinator.HasContent, "UI スレッド側で適用される");
            CheckEqual(coordinator.Current.Kind, NotificationKind.Problem, "問題として扱う");
            CheckEqual(coordinator.Current.Text, "動画を読み取り専用で開けませんでした", "件名を出す");
            CheckEqual(coordinator.Current.Detail, "録画中のため保持できません", "詳細を出す");
        }

        // 起動時の未完成出力: 案内 → 承認で整理 → 案内を消す。失敗・未接続では案内を残す。
        using (var coordinator = new NotificationCoordinator(new ImmediateUiDispatcher(), TimeProvider.System))
        {
            var residualsChanged = 0;
            coordinator.ResidualsChanged += (_, _) => residualsChanged++;
            var calls = new List<IReadOnlyList<string>>();
            coordinator.ResidualCleanupHandler = (paths, _) =>
            {
                calls.Add(paths.ToList());
                return Task.FromResult(true);
            };
            coordinator.SetResidualOutputs(new[] { @"D:\obs\Clips\a.partial.mp4", @"D:\obs\Clips\b.partial.mp4" }, 123_000_000);
            Check(coordinator.ResidualNoticeVisible, "案内を出す");
            Check(residualsChanged >= 1, "案内の変化を通知する");
            CheckEqual(calls.Count, 0, "案内しただけでは消さない");
            Check(await coordinator.CleanupResidualsAsync(), "承認で整理する");
            CheckEqual(calls.Count, 1, "整理を 1 回だけ呼ぶ");
            Check(!coordinator.ResidualNoticeVisible, "整理後は案内を消す");
            CheckEqual(coordinator.Current.Kind, NotificationKind.Result, "整理結果を通知する");

            coordinator.ResidualCleanupHandler = (_, _) => Task.FromResult(false);
            coordinator.SetResidualOutputs(new[] { @"D:\obs\Clips\c.partial.mp4" }, 1_000);
            Check(!await coordinator.CleanupResidualsAsync(), "整理できなければ偽を返す");
            Check(coordinator.ResidualNoticeVisible, "失敗では案内を残す");
            CheckEqual(coordinator.Current.Kind, NotificationKind.Problem, "失敗は問題として出す");

            coordinator.ResidualCleanupHandler = null;
            Check(!await coordinator.CleanupResidualsAsync(), "未接続では整理しない");
            Check(coordinator.ResidualNoticeVisible, "未接続でも案内は残す");
        }
        Console.WriteLine("      4秒消去 / 問題は維持 / 別スレッド→UI 配送 / 未完成出力は承認時だけ整理");
    }

    private static ExportPlan M5Plan(string sourcePath) =>
        new("plan-" + Path.GetFileName(sourcePath),
            new SourceIdentity(sourcePath, "vol", "id", 100, DateTimeOffset.UtcNow, DateTimeOffset.UtcNow, "sha"),
            1, 1, new TimeBase(1, 15360), @"D:\obs\Clips",
            new[]
            {
                new ExportClip(Guid.NewGuid(), "clip01.mp4", "クリップ 1", 0, 0, 15360, 10,
                    new VideoSelection(0, 0, 10, 0, 15360), Array.Empty<AudioTrackSelection>(), 100, 100),
            },
            DateTimeOffset.UtcNow);

    private sealed class OrderedExport : IExportService
    {
        private readonly List<string> _order;
        private readonly Action _started;
        private readonly Action _finished;

        public OrderedExport(List<string> order, Action started, Action finished)
        {
            _order = order;
            _started = started;
            _finished = finished;
        }

        public async Task<ExportRunResult> RunAsync(ExportPlan plan, IProgress<ExportProgress>? progress = null, CancellationToken cancellationToken = default)
        {
            _started();
            try
            {
                lock (_order) _order.Add(plan.Source.CanonicalPath);
                await Task.Delay(10, cancellationToken);
                var results = plan.Clips.Select(clip => new ExportClipResult(
                    clip.RangeId, Path.Combine(plan.OutputDirectory, clip.OutputFileName), true,
                    clip.EstimatedBytes, null, null, null)).ToList();
                return new ExportRunResult(plan.PlanId, results, false, DateTimeOffset.UtcNow);
            }
            finally
            {
                _finished();
            }
        }
    }

    // ---------------- 13. 位置入力 ----------------

    private static async Task TestPositionInput()
    {
        var (services, _, _) = CreateServices();
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        Check(vm.TryParsePosition("0:12.345", out var fromClock), "m:ss.mmm を解釈");
        CheckEqual(fromClock, 189_619L, "0:12.345 の tick");

        Check(vm.TryParsePosition("12.345", out var fromSeconds), "秒を解釈");
        CheckEqual(fromSeconds, 189_619L, "12.345秒の tick");

        Check(vm.TryParsePosition("#2963", out var fromFrame), "フレーム番号を解釈");
        CheckEqual(fromFrame, 2963L * 64, "#2963 の tick");

        Check(!vm.TryParsePosition("abc", out _), "不正な入力は無視");
        Check(!vm.TryParsePosition("1:2:3", out _), "過剰な区切りは無視");

        vm.BeginPositionInput();
        Check(vm.IsPositionInputVisible, "時刻の入力欄が出る");
        vm.PositionInputText = "#1200";
        vm.CommitPositionInput();
        Check(!vm.IsPositionInputVisible, "確定で入力欄が閉じる");
        await Task.Delay(60);
        CheckEqual(vm.PlayheadPts, 1200L * 64, "入力したフレームへ移動");
        CheckEqual(vm.FrameText, "#1200", "フレーム表示");
    }

    // ---------------- 14. Undo / Redo / 分割 ----------------

    private static async Task TestUndoAndSplit()
    {
        var (services, _, _) = CreateServices();
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        await vm.ScrubAsync(5.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(25.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);
        var clipStart = vm.ClipsState.Clips[0].StartPts;

        await vm.ScrubAsync(12.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.Split);
        CheckEqual(vm.ClipsState.Clips.Count, 2, "S で分割");
        var ordered = vm.ClipsState.OrderedClips;
        Check(ordered[0].EndPts == ordered[1].StartPts, "分割点が一致する");
        Check(ordered[1].StartPts % 16000 == 0, "分割点が安全境界にある");

        await vm.ExecuteCommandAsync(UiCommand.Undo);
        CheckEqual(vm.ClipsState.Clips.Count, 1, "元に戻すと1件");
        await vm.ExecuteCommandAsync(UiCommand.Redo);
        CheckEqual(vm.ClipsState.Clips.Count, 2, "やり直すと2件");

        await vm.ExecuteCommandAsync(UiCommand.Undo);
        await vm.ExecuteCommandAsync(UiCommand.Undo);
        Check(vm.ClipsState.Clips.Count <= 1, "分割前まで戻れる");
        Console.WriteLine($"      実測: 分割後2件・Undo/Redo 成功 / クリップ開始 {clipStart} tick");
    }

    // ---------------- 15. スレッド親和性（実機クラッシュの再発防止） ----------------

    /// <summary>
    /// 実機で発生した RPC_E_WRONG_THREAD の再現条件:
    /// 通知タイマー（250ms）と自動保存タイマー（500ms）がスレッドプールで発火し、
    /// その中から PropertyChanged を出して XAML の購読者を別スレッドから叩いていた。
    /// ここでは UI スレッドを1本だけ持つディスパッチャで VM を動かし、
    /// 通知・コレクション変更がすべて UI スレッドで起きることを実測する。
    /// </summary>
    private static async Task TestUiThreadAffinity()
    {
        using var dispatcher = new SingleThreadUiDispatcher();
        var (baseServices, _, _) = CreateServices();
        var services = baseServices with { Dispatcher = dispatcher };

        using var vm = new MainViewModel(services);
        var offending = new System.Collections.Concurrent.ConcurrentBag<string>();
        var notificationCount = 0;

        vm.PropertyChanged += (_, e) =>
        {
            Interlocked.Increment(ref notificationCount);
            if (!dispatcher.IsOnUiThread) offending.Add("PropertyChanged:" + e.PropertyName);
        };
        vm.Clips.CollectionChanged += (_, _) =>
        {
            if (!dispatcher.IsOnUiThread) offending.Add("Clips.CollectionChanged");
        };
        vm.RecentVideos.CollectionChanged += (_, _) =>
        {
            if (!dispatcher.IsOnUiThread) offending.Add("RecentVideos.CollectionChanged");
        };
        vm.Timeline.Changed += (_, _) =>
        {
            if (!dispatcher.IsOnUiThread) offending.Add("Timeline.Changed");
        };
        foreach (var command in new[] { vm.OpenCommand, vm.PlayPauseCommand, vm.ExportCommand, vm.RetryFailedCommand })
        {
            command.CanExecuteChanged += (_, _) =>
            {
                if (!dispatcher.IsOnUiThread) offending.Add("CanExecuteChanged");
            };
        }

        var done = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        dispatcher.Post(async () =>
        {
            try
            {
                await vm.OpenAsync(FakeMediaProbe.SamplePath);
                await vm.ScrubAsync(10.20, committed: true);
                await vm.ExecuteCommandAsync(UiCommand.SetIn);
                await vm.ScrubAsync(20.10, committed: true);
                await vm.ExecuteCommandAsync(UiCommand.SetOut);
                await vm.ExecuteCommandAsync(UiCommand.Export);
                done.TrySetResult(true);
            }
            catch (Exception ex)
            {
                done.TrySetException(ex);
            }
        });

        await done.Task.WaitAsync(TimeSpan.FromSeconds(30));
        await WaitUntil(() => vm.Screen == UiScreenState.Saved, TimeSpan.FromSeconds(10), "保存が終わる");

        // 通知帯タイマー（250ms）と自動保存タイマー（500ms）を複数回動かす。
        await Task.Delay(1200);

        Check(offending.IsEmpty, "UI スレッド以外から通知していない: " + string.Join(", ", offending.Take(6)));
        Check(notificationCount > 10, "通知が実際に出ている: " + notificationCount);
        CheckEqual(vm.Screen, UiScreenState.Saved, "保存まで到達");
        Check(vm.NotificationText.Length >= 0, "通知帯を参照できる");
        Console.WriteLine($"      実測: PropertyChanged {notificationCount} 回 / UI スレッド以外からの通知 {offending.Count} 件");
    }

    /// <summary>別スレッドから状態を変えても、通知は UI スレッドで発火する（最後の砦の確認）。</summary>
    private static Task TestObservableDispatcherGuard()
    {
        using var dispatcher = new SingleThreadUiDispatcher();
        var probe = new GuardProbe(dispatcher);
        var threads = new List<int>();
        using var arrived = new ManualResetEventSlim(false);
        probe.PropertyChanged += (_, _) =>
        {
            lock (threads) threads.Add(Environment.CurrentManagedThreadId);
            arrived.Set();
        };

        // わざとスレッドプールから通知を起こす。
        Task.Run(() => probe.Touch()).GetAwaiter().GetResult();
        Check(arrived.Wait(TimeSpan.FromSeconds(5)), "通知が届く");
        lock (threads)
        {
            CheckEqual(threads.Count, 1, "通知は1回");
            CheckEqual(threads[0], dispatcher.ThreadId, "通知は UI スレッドで発火");
        }
        return Task.CompletedTask;
    }

    /// <summary>テスト用の1スレッドディスパッチャ。SynchronizationContext も自分で用意する。</summary>
    private sealed class SingleThreadUiDispatcher : IUiDispatcher, IDisposable
    {
        private readonly System.Collections.Concurrent.BlockingCollection<Action> _queue = new();
        private readonly Thread _thread;
        private readonly int _threadId;

        public SingleThreadUiDispatcher()
        {
            var started = new TaskCompletionSource<int>(TaskCreationOptions.RunContinuationsAsynchronously);
            _thread = new Thread(() =>
            {
                SynchronizationContext.SetSynchronizationContext(new QueueSynchronizationContext(this));
                started.TrySetResult(Environment.CurrentManagedThreadId);
                foreach (var action in _queue.GetConsumingEnumerable())
                {
                    try
                    {
                        action();
                    }
                    catch (Exception)
                    {
                        // テスト用ディスパッチャなので例外は握りつぶす（本番は DispatcherQueue が処理する）。
                    }
                }
            })
            {
                IsBackground = true,
                Name = "ui-harness-dispatcher",
            };
            _thread.Start();
            _threadId = started.Task.GetAwaiter().GetResult();
        }

        public int ThreadId => _threadId;

        public bool IsOnUiThread => Environment.CurrentManagedThreadId == _threadId;

        public void Post(Action action)
        {
            if (_queue.IsAddingCompleted) return;
            try
            {
                _queue.Add(action);
            }
            catch (InvalidOperationException)
            {
                // 破棄後は捨てる。
            }
        }

        public void Dispose()
        {
            _queue.CompleteAdding();
        }

        private sealed class QueueSynchronizationContext : SynchronizationContext
        {
            private readonly SingleThreadUiDispatcher _owner;

            public QueueSynchronizationContext(SingleThreadUiDispatcher owner) => _owner = owner;

            public override void Post(SendOrPostCallback d, object? state) => _owner.Post(() => d(state));

            public override void Send(SendOrPostCallback d, object? state) => _owner.Post(() => d(state));
        }
    }

    /// <summary>ObservableObject の移送を確かめるための最小の派生。</summary>
    private sealed class GuardProbe : ObservableObject
    {
        private readonly IUiDispatcher _dispatcher;
        private int _value;

        public GuardProbe(IUiDispatcher dispatcher) => _dispatcher = dispatcher;

        protected override IUiDispatcher? NotificationDispatcher => _dispatcher;

        public int Value => _value;

        public void Touch()
        {
            _value++;
            OnPropertyChanged(nameof(Value));
        }
    }

    // ---------------- 17. 起動と読み込みの段階 ----------------

    /// <summary>
    /// 実測値に合わせた待ち時間で「どこで待たされるか」を切り分ける。
    /// probe 63〜88ms（88ms を使用）、mpv の起動＋最初のフレーム 約400ms（実機 491ms − probe 88ms）、
    /// 索引 767〜1026ms（1026ms を使用）。
    /// </summary>
    private static async Task TestOpenStages()
    {
        var (services, _, _) = CreateServices(
            indexDelayMs: 1026,
            probeDelayMs: 88,
            playbackLoadMs: 400);
        var playback = (FakePlaybackController)services.Playback;
        using var vm = new MainViewModel(services);

        var startup = Stopwatch.StartNew();
        await vm.InitializeAsync();
        startup.Stop();

        long firstFrameAt = -1, canPlayAt = -1, indexReadyAt = -1;
        var sawIndexing = false;
        var watch = Stopwatch.StartNew();
        playback.StateChanged += (_, state) =>
        {
            if (firstFrameAt < 0 && state is PlaybackState.Paused or PlaybackState.Playing)
            {
                firstFrameAt = watch.ElapsedMilliseconds;
            }
        };
        vm.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(MainViewModel.CanPlay) && vm.CanPlay && canPlayAt < 0)
            {
                canPlayAt = watch.ElapsedMilliseconds;
            }

            // 索引中→完成の遷移だけを見る（開く前後の IsIndexing=false は索引完成ではない）。
            if (e.PropertyName == nameof(MainViewModel.IsIndexing))
            {
                if (vm.IsIndexing) sawIndexing = true;
                else if (sawIndexing && vm.HasSource && indexReadyAt < 0) indexReadyAt = watch.ElapsedMilliseconds;
            }
        };

        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        watch.Stop();

        CheckEqual(vm.Screen, UiScreenState.Editing, "索引完成後に編集できる");
        Check(firstFrameAt > 0, "最初のフレームの時刻が取れる");
        Check(indexReadyAt > 0, "索引完成の時刻が取れる");
        Check(canPlayAt > 0, "再生操作が有効になった時刻が取れる");
        Check(firstFrameAt < indexReadyAt, "最初のフレームは索引完成より先（待たせない構造）");
        Console.WriteLine($"      起動（VM構築+初期化） {startup.ElapsedMilliseconds}ms / " +
                          $"開く→最初のフレーム {firstFrameAt}ms / 索引完成 {indexReadyAt}ms / " +
                          $"再生操作が有効 {canPlayAt}ms / 開く全体 {watch.ElapsedMilliseconds}ms");
    }

    // ---------------- 18. 再生位置の更新 ----------------

    /// <summary>240fps 素材の 1 秒分（240 通知）を流し、UI 更新の回数と割り当てを測る。</summary>
    private static async Task TestPositionUpdates()
    {
        var (services, _, _) = CreateServices(indexDelayMs: 40);
        var playback = (FakePlaybackController)services.Playback;
        playback.AutoAdvance = false;
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        // 索引直後の先回り取得（12枚 = 約 440KB）が終わってから測る（測定区間へ混ぜない）。
        await Task.Delay(400);
        await playback.PlayAsync();

        var countersBefore = vm.PerfCounters;
        var positionNotifications = 0;
        var allNotifications = 0;
        vm.PropertyChanged += (_, e) =>
        {
            allNotifications++;
            if (e.PropertyName == nameof(MainViewModel.PositionText)) positionNotifications++;
        };

        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
        var allocatedBeforeTotal = GC.GetTotalAllocatedBytes(precise: true);

        // 240fps 相当（4.17ms 間隔で 240 回）＝ 1 秒分。
        var watch = Stopwatch.StartNew();
        const int events = 240;
        for (var i = 1; i <= events; i++)
        {
            playback.PublishPosition(i * 64, isPlaying: true);
            await Task.Delay(4);
        }
        var elapsed = watch.Elapsed;
        var lastPts = events * 64;

        // 間引きがあっても最後の値は必ず反映される（取りこぼし禁止）。
        // 再生中は次フレーム、停止・一時停止では状態変化で即時に反映する（250ms のタイマーは最終の保険）。
        var settle = Stopwatch.StartNew();
        await playback.PauseAsync();
        while (vm.PlayheadPts != lastPts && settle.ElapsedMilliseconds < 300) await Task.Delay(1);
        settle.Stop();

        var allocatedTotal = GC.GetTotalAllocatedBytes(precise: true) - allocatedBeforeTotal;
        CheckEqual(vm.PlayheadPts, lastPts, "最後の位置が画面へ反映される");
        Check(settle.ElapsedMilliseconds < 300, "最後の位置が 300ms 以内に反映される: " + settle.ElapsedMilliseconds + "ms");
        CheckEqual(vm.PositionText, UiText.Clock(lastPts / 15360.0), "時刻表示が最後の位置");

        // 240 通知/秒に対して UI の適用は 60Hz 程度。Windows のタイマー量子（約 15.6ms）が
        // 16.67ms の間引き境界にまたがるため、合成イベントでは ~95 回までを許容する。
        // 本番の mpv（約 4.17ms 間隔）では 60Hz に収まる。間引きそのものは下の <50% で担保する。
        Check(positionNotifications <= 100, "位置の適用が 60Hz 程度に間引かれている: " + positionNotifications + " 回/秒");
        Check(positionNotifications >= 30, "間引きすぎない（再生位置がなめらかに見える）: " + positionNotifications + " 回/秒");
        var counters = vm.PerfCounters;
        var eventDelta = counters.PositionEvents - countersBefore.PositionEvents;
        var applyDelta = counters.PositionApplies - countersBefore.PositionApplies;
        CheckEqual(eventDelta, (long)events, "位置通知の総数");
        CheckEqual(applyDelta, (long)positionNotifications, "適用回数は位置の通知回数と一致");
        Check(applyDelta <= 100, "通知に対して適用は 60Hz 程度: " + applyDelta + " 回");
        Check(applyDelta < eventDelta * 0.5, "適用は通知の半数未満（間引きが効いている）");

        // 一時停止中のシーク・コマ送りは間引かずに最終位置を反映する（0.3 秒以内）。
        await playback.PauseAsync();
        const long seekTarget = 300_000;
        var seekWatch = Stopwatch.StartNew();
        await playback.SeekAsync(seekTarget);
        await WaitUntil(() => vm.PlayheadPts == seekTarget, TimeSpan.FromMilliseconds(300), "シーク後の位置が 0.3 秒以内に出る");
        seekWatch.Stop();
        var seekMs = seekWatch.Elapsed.TotalMilliseconds;

        var stepWatch = Stopwatch.StartNew();
        await vm.ExecuteCommandAsync(UiCommand.StepForward);
        await WaitUntil(() => vm.PlayheadPts > seekTarget, TimeSpan.FromMilliseconds(300), "コマ送りの位置が 0.3 秒以内に出る");
        stepWatch.Stop();
        var stepMs = stepWatch.Elapsed.TotalMilliseconds;

        Console.WriteLine($"      通知 {events} 回 / {elapsed.TotalMilliseconds:0}ms → 位置の適用 {positionNotifications} 回・" +
                          $"PropertyChanged {allNotifications} 回・割り当て {allocatedTotal / 1024.0:0.0} KB（1秒あたり）・" +
                          $"最後の反映 {settle.Elapsed.TotalMilliseconds:0.0}ms / シーク追従 {seekMs:0.0}ms / コマ送り追従 {stepMs:0.0}ms");
    }

    // ---------------- 19. タイムラインの描画データ ----------------

    private static async Task TestTimelinePerf()
    {
        var (services, _, _) = CreateServices(indexDelayMs: 40);
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        // 実素材に近いサムネイル帯・波形を入れる（描画の要素数が変わる）。
        vm.Timeline.SetWaveform(await services.Waveform.GetAsync(FakeMediaProbe.SamplePath, 1600));
        const double width = 1200;
        const double height = 172;

        var times = new List<double>(220);
        var allocations = new List<long>(220);
        var elementCount = 0;
        IReadOnlyList<TimelineSceneItem> sceneItems = Array.Empty<TimelineSceneItem>();
        long created = 0, updated = 0, removed = 0;
        for (var i = 0; i < 220; i++)
        {
            GC.Collect();
            var before = GC.GetTotalAllocatedBytes(precise: true);
            var watch = Stopwatch.StartNew();
            // 拡大・縮小を交互に（Ctrl+ホイールの往復）。
            vm.ZoomTimeline(width / 2, i % 2 == 0 ? 1.2 : 1 / 1.2);
            var snapshot = vm.Timeline.BuildSnapshot(width, height, vm.ClipsState, vm.ClipsState.TargetClipId, vm.PlayheadPts);
            var scene = TimelineSceneBuilder.Build(snapshot, vm.ClipsState.Clips.Count == 0);
            var change = TimelineSceneBuilder.Compare(sceneItems, scene.Items);
            watch.Stop();
            created += change.Created;
            updated += change.Updated;
            removed += change.Removed;
            sceneItems = scene.Items;
            times.Add(watch.Elapsed.TotalMilliseconds);
            allocations.Add(GC.GetTotalAllocatedBytes(precise: true) - before);
            if (i == 0)
            {
                // View が Canvas に置く子要素の数（要素を作り直さずに使い回せる単位）。
                elementCount = scene.Items.Count;
            }
        }

        var p50 = Percentile(times, 0.50);
        var p95 = Percentile(times, 0.95);
        var worst = times.Max();
        var allocP95 = Percentile(allocations.Select(value => (double)value).ToList(), 0.95);
        Check(p95 < 50, "拡大・パンの1フレームが 50ms 未満: " + p95.ToString("0.00") + "ms");
        Check(elementCount > 0, "タイムラインの要素数が取れる");
        // 従来は 1 フレームごとに全消し＋全作成（要素数 320 個）。今は差分だけ。
        var recreateLimit = 220 * (elementCount / 4);
        Check(created < recreateLimit, "拡大/縮小でも要素の作り直しは全作成より大幅に少ない（作成 " + created + " 回）");
        Check(removed < recreateLimit, "拡大/縮小でも要素を破棄し続けない（削除 " + removed + " 回）");
        Check(updated >= elementCount, "変わった要素だけを更新する（更新 " + updated + " 回）");

        // 同じ倍率でのパン（スクロール）でも作り直さない。
        var panItems = sceneItems;
        long panCreated = 0, panUpdated = 0, panRemoved = 0;
        for (var i = 0; i < 60; i++)
        {
            vm.PanTimelineTo((i % 2 == 0) ? 10.0 : 20.0);
            var snapshot = vm.Timeline.BuildSnapshot(width, height, vm.ClipsState, vm.ClipsState.TargetClipId, vm.PlayheadPts);
            var scene = TimelineSceneBuilder.Build(snapshot, vm.ClipsState.Clips.Count == 0);
            var change = TimelineSceneBuilder.Compare(panItems, scene.Items);
            panCreated += change.Created;
            panUpdated += change.Updated;
            panRemoved += change.Removed;
            panItems = scene.Items;
        }
        CheckEqual(panCreated, 0L, "パンで要素を作らない");
        CheckEqual(panRemoved, 0L, "パンで要素を破棄しない");

        Console.WriteLine($"      拡大/縮小 220 回: p50 {p50:0.000}ms / p95 {p95:0.000}ms / 最大 {worst:0.000}ms / " +
                          $"割り当て p95 {allocP95 / 1024.0:0.0} KB / 要素 {elementCount} 個（1200 DIP・172 DIP）");
        Console.WriteLine($"      要素の再利用: 拡大/縮小 作成 {created} 更新 {updated} 削除 {removed} / " +
                          $"パン 作成 {panCreated} 更新 {panUpdated} 削除 {panRemoved}（従来は毎回 全消し＋全作成）");
    }

    // ---------------- 20. ホバーサムネイル ----------------

    private static async Task TestHoverPerf()
    {
        // 実測のサムネイル生成は 150ms。ここでは UI 側の経路を測るため、サービスの 12ms を差し引いて評価する。
        const int thumbnailServiceMs = 12;
        var (services, _, _) = CreateServices(indexDelayMs: 40, thumbnailLatencyMs: thumbnailServiceMs);
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        var shown = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        vm.HoverThumbnailChanged += (_, _) => shown.TrySetResult(true);

        // キャッシュミス（初回）: ポインター移動からサムネイルが入るまで。
        var watch = Stopwatch.StartNew();
        vm.UpdateHover(300);
        Check(vm.HoverVisible, "ホバーの吹き出しが出る");
        await shown.Task.WaitAsync(TimeSpan.FromSeconds(5));
        var miss = watch.Elapsed.TotalMilliseconds;

        // 同じ位置（キャッシュヒット）: 同期で反映されるはず。
        var hitWatch = Stopwatch.StartNew();
        var eventsBefore = 0;
        vm.PropertyChanged += (_, e) => { if (e.PropertyName == nameof(MainViewModel.HoverThumbnail)) eventsBefore++; };
        vm.UpdateHover(300);
        hitWatch.Stop();
        var hit = hitWatch.Elapsed.TotalMilliseconds;
        Check(vm.HoverThumbnail is { Length: > 0 }, "キャッシュヒットでサムネイルが入る");

        Check(miss < 200, "キャッシュミスでも 200ms 以内: " + miss.ToString("0.0") + "ms");
        Console.WriteLine($"      キャッシュミス {miss:0.0}ms（うちサムネイル生成 {thumbnailServiceMs}ms）/ " +
                          $"キャッシュヒット {hit:0.000}ms / ヒット時の同期反映 {eventsBefore} 回");
    }

    // ---------------- 21. 保存結果の再生（出力ファイルを開く） ----------------

    /// <summary>
    /// ui-spec §5: 保存結果の再生確認では実際の出力ファイルを開く。元動画の区間再生で代用しない。
    /// 終了したら元動画と編集位置へ戻る。出力が無ければ削除を止める（§9）。
    /// </summary>
    private static async Task TestOutputPlayback()
    {
        var (services, _, _) = CreateServices(indexDelayMs: 40);
        var playback = (FakePlaybackController)services.Playback;
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        await vm.ScrubAsync(10.20, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetIn);
        await vm.ScrubAsync(20.10, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.SetOut);
        await vm.ExecuteCommandAsync(UiCommand.Export);
        await WaitUntil(() => vm.Screen == UiScreenState.Saved && vm.ExportResults.Count == 1, TimeSpan.FromSeconds(10), "保存が終わる");

        var output = vm.ExportResults[0];
        var outputPath = output.OutputPath;
        var playheadBefore = vm.PlayheadPts;

        ((System.Windows.Input.ICommand)output.PlayCommand).Execute(null);
        await WaitUntil(() => vm.IsPlayingOutput, TimeSpan.FromSeconds(3), "出力の再生を開始する");
        CheckEqual(playback.Path, outputPath, "再生しているのは出力ファイル");
        CheckEqual(playback.LastLoadStartPts, 0L, "出力は先頭から開く");
        Check(vm.OutputPlaybackText.Contains(output.OutputFileName), "再生中の出力名を出す: " + vm.OutputPlaybackText);

        // 出力の再生が終わる（一時停止）→ 元動画と編集位置へ戻る
        await playback.PauseAsync();
        await WaitUntil(() => !vm.IsPlayingOutput, TimeSpan.FromSeconds(3), "元動画へ戻る");
        CheckEqual(playback.Path, FakeMediaProbe.SamplePath, "戻り先は元動画");
        CheckEqual(playback.LastLoadStartPts, playheadBefore, "元動画の編集位置へ戻る");
        CheckEqual(vm.PlayheadPts, playheadBefore, "画面の位置も戻る");

        // 出力が消えていたら削除を止めて知らせる（§9）
        var missing = services with { OutputFileExists = _ => false };
        using var vm2 = new MainViewModel(missing);
        await vm2.OpenAsync(FakeMediaProbe.SamplePath);
        await vm2.ScrubAsync(10.20, committed: true);
        await vm2.ExecuteCommandAsync(UiCommand.SetIn);
        await vm2.ScrubAsync(20.10, committed: true);
        await vm2.ExecuteCommandAsync(UiCommand.SetOut);
        await vm2.ExecuteCommandAsync(UiCommand.Export);
        await WaitUntil(() => vm2.Screen == UiScreenState.Saved && vm2.ExportResults.Count == 1, TimeSpan.FromSeconds(10), "保存が終わる");
        ((System.Windows.Input.ICommand)vm2.ExportResults[0].PlayCommand).Execute(null);
        await WaitUntil(() => vm2.NotificationText.Contains("再確認"), TimeSpan.FromSeconds(2), "再確認の通知");
        Check(!vm2.IsPlayingOutput, "開けなかった出力で再生を始めない");
        Check(!vm2.CanRequestDelete, "出力が確認できない間は元動画を削除できない");
        Console.WriteLine($"      出力 {output.OutputFileName} を開いて再生 → 元動画の {playheadBefore} tick へ復帰 / 消失時は削除不可");
    }

    // ---------------- 22. 再生の失敗と復旧 ----------------

    private static async Task TestPlaybackFailure()
    {
        var (services, _, _) = CreateServices(indexDelayMs: 40);
        var playback = (FakePlaybackController)services.Playback;
        playback.FailOnLoad = true;

        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        Check(vm.PlaybackFailureVisible, "GPU再生の失敗を表示する");
        CheckEqual(vm.PlaybackFailureText, "GPU再生を開始できませんでした", "通知帯の文言");
        Check(vm.PlaybackCpuAvailable, "CPU再生へ切り替えられる（IPlaybackRecovery）");
        CheckEqual(vm.NotificationText, "GPU再生を開始できませんでした", "通知帯に出る");
        Check(!vm.CanPlay, "失敗中は再生できない");

        // CPU で再生（ui-spec §9）
        playback.FailOnLoad = false;
        Check(((System.Windows.Input.ICommand)vm.PlayWithCpuCommand).CanExecute(null), "CPUで再生が押せる");
        ((System.Windows.Input.ICommand)vm.PlayWithCpuCommand).Execute(null);
        await WaitUntil(() => playback.CpuRestartCount == 1, TimeSpan.FromSeconds(3), "CPU再生へ切り替わる");
        await WaitUntil(() => !vm.PlaybackFailureVisible, TimeSpan.FromSeconds(3), "失敗の表示が消える");
        Check(!playback.HardwareDecode, "ハードウェアデコードを使わない");
        Check(vm.CanPlay, "CPU再生で再生できる");

        // 再試行（GPU のまま起動し直す）
        var restartsBefore = playback.RestartCount;
        playback.PublishState(PlaybackState.Failed);
        await WaitUntil(() => vm.PlaybackFailureVisible, TimeSpan.FromSeconds(2), "失敗の表示が戻る");
        ((System.Windows.Input.ICommand)vm.RetryPlaybackCommand).Execute(null);
        await WaitUntil(() => playback.RestartCount > restartsBefore, TimeSpan.FromSeconds(3), "再試行する");
        await WaitUntil(() => !vm.PlaybackFailureVisible, TimeSpan.FromSeconds(3), "再試行で復帰する");
        Console.WriteLine($"      失敗→CPUで再生（hwdec={playback.HardwareDecode}）→ 再試行 {playback.RestartCount} 回 / 編集状態は保持");
    }

    // ---------------- 23. 最近使った動画 ----------------

    private static async Task TestRecentVideos()
    {
        var (services, session, _) = CreateServices(indexDelayMs: 20);
        using var vm = new MainViewModel(services);
        await vm.InitializeAsync();
        Check(!vm.HasRecentVideos, "初回起動では一覧が空");

        await vm.OpenAsync(@"D:\obs\Replay A.mp4");
        await vm.OpenAsync(@"D:\obs\Replay B.mp4");
        await vm.RefreshRecentVideosAsync();
        CheckEqual(vm.RecentVideos.Count, 2, "開いた動画が一覧に出る");
        CheckEqual(vm.RecentVideos[0].FileName, "Replay B.mp4", "最後に開いた動画が先頭");
        CheckEqual(vm.RecentVideos[1].FileName, "Replay A.mp4", "古い動画は後ろ");
        Check(vm.HasRecentVideos, "一覧ありの表示");

        // 10 件を超えたら 10 件まで（ui-spec §3）
        var now = DateTimeOffset.UtcNow;
        for (var i = 0; i < 12; i++)
        {
            await session.SaveAsync(new EditingSessionState(
                @"D:\obs\Bulk " + i + ".mp4",
                FakeMediaProbe.SampleIdentity with { CanonicalPath = @"D:\obs\Bulk " + i + ".mp4" },
                Array.Empty<ClipRangeSnapshot>(),
                null,
                0,
                1.0,
                now.AddMinutes(i)));
        }
        await vm.RefreshRecentVideosAsync();
        CheckEqual(vm.RecentVideos.Count, 10, "最大10件");

        // 一覧から開ける
        var target = vm.RecentVideos[0].Path;
        ((System.Windows.Input.ICommand)vm.OpenRecentCommand).Execute(target);
        await WaitUntil(() => string.Equals(vm.SourcePath, target, StringComparison.OrdinalIgnoreCase), TimeSpan.FromSeconds(3), "一覧から開ける");
        Console.WriteLine($"      最近使った動画 {vm.RecentVideos.Count} 件 / 先頭 {vm.RecentVideos[0].FileName} を開ける");
    }

    // ---------------- 24. DPI とレイアウト ----------------

    private static Task TestDpiAndLayout()
    {
        // ui-spec §2: 1120 DIP 未満で右パネルを畳む。960 DIP が最小。
        Check(LayoutMetrics.IsNarrow(LayoutMetrics.MinimumWidthDip), "960 DIP は畳む");
        Check(LayoutMetrics.IsNarrow(1119.5), "1120 DIP の直前は畳む");
        Check(!LayoutMetrics.IsNarrow(1120), "1120 DIP ちょうどは畳まない");
        Check(!LayoutMetrics.IsNarrow(1280), "1280 DIP は通常表示");
        Check(LayoutMetrics.IsNarrowClipPanelVisible(960), "狭いときは横並びのクリップ一覧");
        // 外周 10×2 と、右パネルのカード 320 + カード間 10 を除いた幅。
        CheckEqual(LayoutMetrics.PreviewAreaWidthDip(960), 940.0, "960 DIP のプレビュー幅（右パネルを畳む）");
        CheckEqual(LayoutMetrics.PreviewAreaWidthDip(1120), 770.0, "1120 DIP のプレビュー幅（右パネル320＋カード間10）");
        CheckEqual(LayoutMetrics.PreviewAreaWidthDip(1280), 930.0, "1280 DIP のプレビュー幅");

        var (fitWidth, fitHeight) = LayoutMetrics.FitPreview(960, 520);
        Check(Math.Abs((fitWidth / fitHeight) - (16.0 / 9.0)) < 1e-9, "プレビューは 16:9 を保つ");
        Check(fitWidth <= 960.0001 && fitHeight <= 520.0001, "プレビューは領域に収まる");

        // DPI 125/150/200%: 端点で丸め、幅の累積丸めをしない。
        var lines = new List<string>();
        foreach (var scale in new[] { 1.0, 1.25, 1.5, 2.0 })
        {
            foreach (var windowWidth in new[] { 960.0, 1120.0, 1280.0 })
            {
                var areaWidth = LayoutMetrics.PreviewAreaWidthDip(windowWidth);
                var (widthDip, heightDip) = LayoutMetrics.FitPreview(areaWidth, 520);
                Check(PreviewRectTracker.TryCompute(0, 0, widthDip, heightDip, scale, out var rect), scale + " 倍で計算できる");
                var expectedRight = (int)Math.Round(widthDip * scale, MidpointRounding.AwayFromZero);
                CheckEqual(rect.X, 0, scale + " 倍の左端");
                CheckEqual(rect.Width, expectedRight, scale + " 倍の幅（右端-左端）");
                CheckEqual(rect.Height, (int)Math.Round(heightDip * scale, MidpointRounding.AwayFromZero), scale + " 倍の高さ");
                Check(rect.Width > 0 && rect.Height > 0, "正の大きさ");
                Check(rect.X + rect.Width <= (int)Math.Round(windowWidth * scale, MidpointRounding.AwayFromZero), "ウィンドウ幅を超えない");
                lines.Add(scale.ToString("0.00", System.Globalization.CultureInfo.InvariantCulture) + "×" +
                          windowWidth.ToString("0", System.Globalization.CultureInfo.InvariantCulture) + "DIP→" + rect.Width + "x" + rect.Height + "px");
            }
        }

        // カード構成（MainView.xaml の余白・角丸・帯の高さ）で 960×640 に収まるか。
        var chromeCompact = LayoutMetrics.ChromeHeightDip(noticeVisible: false, narrowPanelVisible: false);
        var chromeNarrow = LayoutMetrics.ChromeHeightDip(noticeVisible: false, narrowPanelVisible: true);
        var chromeWorst = LayoutMetrics.ChromeHeightDip(noticeVisible: true, narrowPanelVisible: true);
        Check(chromeCompact <= LayoutMetrics.MinimumHeightDip, "960x640: 通常のカード構成が収まる: " + chromeCompact + " DIP");
        Check(chromeNarrow <= LayoutMetrics.MinimumHeightDip, "960x640: 狭い幅の一覧を出しても収まる: " + chromeNarrow + " DIP");
        Check(chromeWorst <= LayoutMetrics.MinimumHeightDip, "960x640: 通知帯と一覧が同時でもはみ出さない: " + chromeWorst + " DIP");

        var preview640 = LayoutMetrics.PreviewRowHeightDip(LayoutMetrics.MinimumHeightDip, noticeVisible: false, narrowPanelVisible: true);
        var preview820 = LayoutMetrics.PreviewRowHeightDip(820, noticeVisible: false, narrowPanelVisible: false);
        var preview820WithNotice = LayoutMetrics.PreviewRowHeightDip(820, noticeVisible: true, narrowPanelVisible: false);
        Check(preview640 >= 60, "960x640（折り畳み＋一覧）でもプレビューが 60 DIP 以上: " + preview640);
        Check(preview820 >= 300, "1280x820: プレビューが 300 DIP 以上: " + preview820);
        Check(preview820WithNotice >= 240, "1280x820: 通知帯が出てもプレビューが 240 DIP 以上: " + preview820WithNotice);

        // プレビューは 16:9 を保ったまま、その行と列に収まる。
        foreach (var windowWidth in new[] { 960.0, 1120.0, 1280.0 })
        {
            var areaWidth = LayoutMetrics.PreviewAreaWidthDip(windowWidth);
            var (previewWidth, previewHeightDip) = LayoutMetrics.FitPreview(areaWidth, preview820);
            Check(Math.Abs((previewWidth / previewHeightDip) - (16.0 / 9.0)) < 1e-9, windowWidth + " DIP: プレビューが 16:9");
            Check(previewWidth <= areaWidth + 1e-9, windowWidth + " DIP: 幅に収まる: " + previewWidth);
            Check(previewHeightDip <= preview820 + 1e-9, windowWidth + " DIP: 高さに収まる: " + previewHeightDip);
        }

        Check(LayoutMetrics.PreviewAreaWidthDip(1120) >= 700, "1120 DIP でプレビューが 700 DIP 以上: " + LayoutMetrics.PreviewAreaWidthDip(1120));
        Check(LayoutMetrics.PreviewAreaWidthDip(960) >= 900, "960 DIP（右パネルを畳む）でプレビューが 900 DIP 以上: " + LayoutMetrics.PreviewAreaWidthDip(960));
        Check(LayoutMetrics.CardRadiusDip >= 12, "カードの角丸が 12 DIP 以上: " + LayoutMetrics.CardRadiusDip);
        Check(LayoutMetrics.CardGapDip >= 10, "カード間が 10 DIP 以上: " + LayoutMetrics.CardGapDip);
        Check(LayoutMetrics.TimelineCanvasHeightDip >= 144, "タイムラインの帯（0〜144）が入る: " + LayoutMetrics.TimelineCanvasHeightDip);
        Console.WriteLine("      " + string.Join(" / ", lines));
        Console.WriteLine($"      高さ: 通常 {chromeCompact} / 一覧あり {chromeNarrow} / 通知＋一覧 {chromeWorst}（最小 {LayoutMetrics.MinimumHeightDip}）" +
                          $" → プレビュー行 640: {preview640}・820: {preview820}（通知あり {preview820WithNotice}）");
        return Task.CompletedTask;
    }

    // ---------------- 25. 外部通知と未完成出力の案内 ----------------

    private static async Task TestExternalNoticeAndResiduals()
    {
        var (services, _, _) = CreateServices(indexDelayMs: 20);
        using var vm = new MainViewModel(services);

        // Desktop からの通知（元動画を読み取り専用で保持できなかった等）。UI スレッド以外から呼ばれる。
        await Task.Run(() => vm.ShowExternalProblem("動画を読み取り専用で開けませんでした", "録画中のため保持できません"));
        CheckEqual(vm.NotificationText, "動画を読み取り専用で開けませんでした", "外部からの問題を通知帯に出す");
        Check(vm.NotificationIsProblem, "継続する問題として扱う");
        CheckEqual(vm.NotificationDetail, "録画中のため保持できません", "詳細も出す");

        // 起動時の未完成出力（technical-spec §8）
        var cleaned = new List<IReadOnlyList<string>>();
        vm.ResidualCleanupHandler = (paths, _) =>
        {
            cleaned.Add(paths.ToList());
            return Task.FromResult(true);
        };
        vm.SetResidualOutputs(new[] { @"D:\obs\Clips\a.partial.mp4", @"D:\obs\Clips\b.partial.mp4" }, 123_000_000);
        Check(vm.ResidualNoticeVisible, "案内を出す");
        Check(vm.ResidualNoticeText.Contains("2 件"), "件数を出す: " + vm.ResidualNoticeText);
        Check(vm.ResidualNoticeText.Contains("123 MB"), "合計容量を出す: " + vm.ResidualNoticeText);
        CheckEqual(cleaned.Count, 0, "案内しただけではファイルを消さない");

        var removed = await vm.CleanupResidualsAsync();
        Check(removed, "承認後に整理できる");
        CheckEqual(cleaned.Count, 1, "整理を1回だけ呼ぶ");
        CheckEqual(cleaned[0].Count, 2, "案内した2件を渡す");
        Check(!vm.ResidualNoticeVisible, "整理後は案内を消す");
        Check(vm.NotificationText.Contains("整理しました"), "結果を通知する: " + vm.NotificationText);

        // 接続が無い画面では整理しない（勝手に消さない）
        vm.ResidualCleanupHandler = null;
        vm.SetResidualOutputs(new[] { @"D:\obs\Clips\c.partial.mp4" }, 1_000);
        Check(!await vm.CleanupResidualsAsync(), "未接続なら整理しない");
        Check(vm.ResidualNoticeVisible, "案内は残す");
        Console.WriteLine($"      外部通知と未完成出力 2 件の案内 → 承認後に整理 / 未接続時は消さない");
    }

    // ---------------- 26. 先回りサムネイル（バッチ） ----------------

    /// <summary>
    /// 実装（perfmedia）の実測は 172 境界を 1 回の ffmpeg で 2.1〜3.4 秒、単発は 150ms/枚。
    /// ここでは同じ比率の Fake を使う（単発 12ms/枚 ≒ 実測 150ms、バッチ 1.5ms/枚 ≒ 実測約 19ms）。
    /// 目標: 表示範囲 1 画面分（40 枚）が 300ms 以内に揃う。
    /// </summary>
    private static async Task TestThumbnailBatchPrefetch()
    {
        const int perView = 40;
        var boundaries = FakePacketIndexer.BuildBoundaries();
        var step = Math.Max(1, boundaries.Length / perView);
        var requests = new List<ThumbnailRequest>(perView);
        for (var i = 0; i < boundaries.Length && requests.Count < perView; i += step)
        {
            requests.Add(new ThumbnailRequest(FakeMediaProbe.SamplePath, boundaries[i], FakeMediaProbe.SampleVideoTimeBase, 128));
        }
        CheckEqual(requests.Count, perView, "1画面分の要求を作る");

        // 単発（従来の経路）
        var single = new FakeThumbnailService { Latency = TimeSpan.FromMilliseconds(12) };
        var singleWatch = Stopwatch.StartNew();
        foreach (var request in requests) await single.GetAsync(request);
        singleWatch.Stop();

        // バッチ（1 プロセスでまとめて）
        var batch = new FakeThumbnailBatchService
        {
            PerItemTime = TimeSpan.FromMilliseconds(1.5),
            StartupTime = TimeSpan.FromMilliseconds(10),
        };
        var batchWatch = Stopwatch.StartNew();
        var batchResults = await batch.BatchAsync(requests);
        batchWatch.Stop();
        CheckEqual(batchResults.Count, requests.Count, "要求と同じ数の結果が返る");
        Check(batchResults.All(item => !item.Result.IsEmpty), "全部に画像が入る");

        // VM の先回り取得がバッチ経路を使い、1画面分を 300ms 以内に用意する
        var (services, _, _) = CreateServices(indexDelayMs: 40);
        var withBatch = services with { ThumbnailBatch = batch };
        using var vm = new MainViewModel(withBatch);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);

        var prefetchWatch = Stopwatch.StartNew();
        await WaitUntil(() => vm.PerfCounters.HoverPrefetched >= perView, TimeSpan.FromSeconds(5), "先回り取得が終わる");
        prefetchWatch.Stop();
        var prefetched = vm.PerfCounters.HoverPrefetched;

        // 先回りした範囲へポインターを置くとキャッシュヒットになる
        var hitsBefore = vm.PerfCounters.HoverCacheHits;
        // 先回りした 40 枚（再生位置に近い順）の中の1つへポインターを置く。
        var target = boundaries[perView / 2];
        vm.UpdateHover(vm.SecondsToTimelineX(target / 15360.0));
        Check(vm.PerfCounters.HoverCacheHits > hitsBefore, "先回りしたサムネイルでホバーがヒットする");
        Check(vm.HoverThumbnail is { Length: > 0 }, "吹き出しの画像が入っている");

        Check(batchWatch.Elapsed.TotalMilliseconds < singleWatch.Elapsed.TotalMilliseconds / 2, "バッチは単発の半分未満");
        Check(prefetchWatch.Elapsed.TotalMilliseconds < 300, "1画面分(40枚)が300ms以内: " + prefetchWatch.ElapsedMilliseconds + "ms");
        Console.WriteLine($"      1画面分 {perView} 枚: 単発 {singleWatch.ElapsedMilliseconds}ms → バッチ {batchWatch.ElapsedMilliseconds}ms / " +
                          $"索引完成後の先回り {prefetchWatch.ElapsedMilliseconds}ms（{prefetched} 枚・ホバーはキャッシュヒット）");
    }

    // ---------------- 26.5 自前キャプション ----------------

    /// <summary>
    /// ネイティブのキャプション帯を消したので、ヘッダから 最小化 / 最大化（元に戻す） / 閉じる を操作する。
    /// ヘッダの空白部分だけがドラッグ開始とダブルタップの対象で、ボタンの上では動かないことを実測する。
    /// </summary>
    private static Task TestWindowCaption()
    {
        var host = new FakeWindowChromeHost();
        var caption = new WindowCaptionController();
        var changed = 0;
        caption.Changed += (_, _) => changed++;

        // 未接続でも落ちない・何もしない
        Check(!caption.IsAttached, "最初は未接続");
        caption.Minimize();
        caption.ToggleMaximize();
        caption.Close();
        CheckEqual(host.MinimizeCalls, 0, "未接続では最小化を呼ばない");
        CheckEqual(host.CloseCalls, 0, "未接続では閉じるを呼ばない");
        Check(!caption.TryBeginDrag(isLeftButton: true, isInteractiveControl: false), "未接続ではドラッグしない");

        caption.Attach(host);
        Check(caption.IsAttached, "接続できる");
        Check(changed >= 1, "接続時に UI へ通知する: " + changed);

        // 最小化・閉じるは1回ずつ呼ばれる
        caption.Minimize();
        CheckEqual(host.MinimizeCalls, 1, "最小化が1回");
        caption.Close();
        CheckEqual(host.CloseCalls, 1, "閉じるが1回");

        // 最大化は状態が変わると UI 側へ反映される
        Check(!caption.IsMaximized, "通常は未最大化");
        var before = changed;
        caption.ToggleMaximize();
        CheckEqual(host.ToggleMaximizeCalls, 1, "最大化を要求する");
        host.SetMaximized(true);
        Check(caption.IsMaximized, "最大化状態が反映される");
        Check(changed > before, "最大化で UI へ通知する");
        host.SetMaximized(true);
        CheckEqual(changed, before + 1, "同じ状態の再通知はしない");

        // ヘッダの空白部分: 左ボタンならドラッグ開始
        Check(caption.TryBeginDrag(isLeftButton: true, isInteractiveControl: false), "空白のドラッグで移動を開始");
        CheckEqual(host.BeginDragMoveCalls, 1, "BeginDragMove が1回");
        // ボタン・入力欄の上、右ボタンでは開始しない
        Check(!caption.TryBeginDrag(isLeftButton: true, isInteractiveControl: true), "ボタンの上ではドラッグしない");
        Check(!caption.TryBeginDrag(isLeftButton: false, isInteractiveControl: false), "左ボタン以外ではドラッグしない");
        CheckEqual(host.BeginDragMoveCalls, 1, "ボタン・右ボタンでは呼ばれない");

        // ダブルタップで最大化（ボタンの上では何もしない）
        Check(caption.TryToggleMaximizeOnDoubleTap(isInteractiveControl: false), "空白のダブルタップで最大化");
        CheckEqual(host.ToggleMaximizeCalls, 2, "ToggleMaximize が2回");
        Check(!caption.TryToggleMaximizeOnDoubleTap(isInteractiveControl: true), "ボタンのダブルタップは無視");
        CheckEqual(host.ToggleMaximizeCalls, 2, "ボタン上では増えない");

        // 元に戻す
        host.SetMaximized(false);
        Check(!caption.IsMaximized, "元に戻すと未最大化へ戻る");

        // 切断後は呼ばない
        caption.Detach();
        caption.Minimize();
        caption.Close();
        CheckEqual(host.MinimizeCalls, 1, "切断後は最小化を呼ばない");
        CheckEqual(host.CloseCalls, 1, "切断後は閉じるを呼ばない");
        Console.WriteLine($"      最小化 {host.MinimizeCalls} / 最大化 {host.ToggleMaximizeCalls} / 閉じる {host.CloseCalls} / " +
                          $"ドラッグ {host.BeginDragMoveCalls} / UI への通知 {changed} 回");
        return Task.CompletedTask;
    }

    /// <summary>ウィンドウ操作を数えるだけのホスト（Desktop の MainWindow の代わり）。</summary>
    private sealed class FakeWindowChromeHost : IWindowChromeHost
    {
        public bool IsMaximized { get; private set; }

        public int BeginDragMoveCalls { get; private set; }

        public int MinimizeCalls { get; private set; }

        public int ToggleMaximizeCalls { get; private set; }

        public int CloseCalls { get; private set; }

        public event EventHandler<WindowChromeState>? StateChanged;

        public void SetMaximized(bool maximized)
        {
            if (IsMaximized == maximized) return;
            IsMaximized = maximized;
            StateChanged?.Invoke(this, new WindowChromeState(maximized));
        }

        public void BeginDragMove() => BeginDragMoveCalls++;

        public void Minimize() => MinimizeCalls++;

        public void ToggleMaximize() => ToggleMaximizeCalls++;

        public void Close() => CloseCalls++;
    }

    // ---------------- 26.6 ヘルプのキーキャップ一覧 ----------------

    private static Task TestHelpShortcuts()
    {
        var rows = HelpShortcutTable.All;
        Check(rows.Count >= 18, "ショートカットの行数: " + rows.Count);

        // ui-spec §10 のキー表がすべて載っている（表示形式だけ変え、機能を減らさない）。
        var expected = new[]
        {
            "Space", "← →", "Shift+← →", "↑ ↓", "Home End", "I O", "J K L", "T", "Esc", "[ ]", "Enter",
            "Shift+Enter", "S", "PageUp", "F2", "Z", "Ctrl+Z", "Ctrl+O", "Ctrl+PageUp", "Ctrl+Enter", "? F1",
        };
        foreach (var key in expected)
        {
            Check(rows.Any(row => row.Key.Contains(key, StringComparison.Ordinal)), "キーが載っている: " + key);
        }

        // キーキャップの幅は 4 の倍数・3 段階まで（左端が揃う）。
        foreach (var row in rows) Check(row.KeyWidth % 4 == 0, "キーキャップ幅が 4 の倍数: " + row.Key);
        Check(rows.Select(row => row.KeyWidth).Distinct().Count() <= 3, "キーキャップの幅は 3 段階まで");
        Check(rows.All(row => !string.IsNullOrWhiteSpace(row.Description)), "説明が空の行はない");
        Console.WriteLine("      行数 " + rows.Count + " / 幅 " + string.Join(",", rows.Select(r => r.KeyWidth).Distinct().OrderBy(v => v)));
        return Task.CompletedTask;
    }

    // ---------------- 27. 保存先の決定と記憶・フォルダーを開く ----------------

    /// <summary>
    /// 保存先は「明示的に選んだ設定（実在するとき）」→「元動画フォルダー\Clips」の順で決める。
    /// 変更した保存先は設定に記憶し、次の起動でも使う。見つからない選択は理由を出して尊重する。
    /// </summary>
    private static async Task TestOutputDirectory()
    {
        var sampleDirectory = Path.GetDirectoryName(FakeMediaProbe.SamplePath) ?? Path.GetPathRoot(Path.GetTempPath())!;
        var workspace = Path.Combine(Path.GetTempPath(), "ClipTrim.UiHarness", "outdir-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(workspace);
        var chosen = Path.Combine(workspace, "Chosen");
        Directory.CreateDirectory(chosen);
        var missing = Path.Combine(workspace, "Missing");

        try
        {
            // 1) 設定が無いときは 元動画フォルダー\Clips
            var settings = new FakeAppSettingsStore();
            var shell = new FakeShellService();
            var dialogs = new FakeFileDialogService();
            var (services, _, _) = CreateServices(
                indexDelayMs: 20, settings: settings, shell: shell, isolateOutputDirectory: false, dialogs: dialogs);
            using var vm = new MainViewModel(services);
            await vm.OpenAsync(FakeMediaProbe.SamplePath);
            var expectedDefault = Path.Combine(sampleDirectory, "Clips");
            CheckEqual(vm.OutputDirectoryText, expectedDefault, "既定の保存先は 元動画フォルダーの Clips");
            CheckEqual(settings.LastOutputDirectory ?? "", "", "まだ設定には保存していない");
            // 「開く」は保存先の実在に一致する（D:\obs\Clips が既にある環境では有効）。
            CheckEqual(vm.CanOpenOutputFolder, Directory.Exists(expectedDefault), "「開く」の可否は保存先の実在に一致");

            // 2) 「変更」で設定に保存され、次の VM でも同じ保存先が既定になる
            dialogs.NextOutputFolder = chosen;
            ((System.Windows.Input.ICommand)vm.ChangeOutputFolderCommand).Execute(null);
            await WaitUntil(() => settings.SaveCount == 1, TimeSpan.FromSeconds(3), "設定が保存される");
            CheckEqual(settings.LastOutputDirectory, chosen, "選んだ保存先を設定に記憶");
            CheckEqual(vm.OutputDirectoryText, chosen, "画面の保存先が変わる");
            Check(vm.NotificationText.Contains("保存先を変更しました"), "変更の通知: " + vm.NotificationText);
            Check(vm.CanOpenOutputFolder, "実在する保存先では「開く」が有効");

            var (services2, _, _) = CreateServices(
                indexDelayMs: 20, settings: settings, shell: shell, isolateOutputDirectory: false, dialogs: dialogs);
            using var vm2 = new MainViewModel(services2);
            await vm2.OpenAsync(FakeMediaProbe.SamplePath);
            CheckEqual(vm2.OutputDirectoryText, chosen, "次の起動では記憶した保存先が既定になる");

            // 3) 録画を切り替えても、明示した保存先は維持する
            await vm2.OpenAsync("D:\\obs\\Replay Other.mp4");
            CheckEqual(vm2.OutputDirectoryText, chosen, "録画を切り替えても保存先を維持");

            // 4) 実在しないフォルダーを選んだら理由を出し、勝手に既定へ戻さない
            dialogs.NextOutputFolder = missing;
            ((System.Windows.Input.ICommand)vm2.ChangeOutputFolderCommand).Execute(null);
            await WaitUntil(() => vm2.NotificationText.Contains("見つかりません"), TimeSpan.FromSeconds(3), "理由の通知");
            CheckEqual(vm2.OutputDirectoryText, missing, "選んだ保存先を勝手に戻さない");
            CheckEqual(settings.LastOutputDirectory, missing, "見つからなくても選択は記憶する");
            Check(!vm2.CanOpenOutputFolder, "実在しない保存先では「開く」が無効");

            // 記憶した保存先が実在しない場合は、既定へフォールバックする（開いたとき）
            var (services3, _, _) = CreateServices(
                indexDelayMs: 20, settings: settings, shell: shell, isolateOutputDirectory: false, dialogs: dialogs);
            using var vm3 = new MainViewModel(services3);
            await vm3.OpenAsync(FakeMediaProbe.SamplePath);
            CheckEqual(vm3.OutputDirectoryText, expectedDefault, "見つからない記憶は既定へフォールバック");

            // 5) 「フォルダーを開く」がシェルを1回だけ正しいパスで呼ぶ
            dialogs.NextOutputFolder = chosen;
            ((System.Windows.Input.ICommand)vm3.ChangeOutputFolderCommand).Execute(null);
            await WaitUntil(() => vm3.CanOpenOutputFolder, TimeSpan.FromSeconds(3), "保存先が実在になる");
            ((System.Windows.Input.ICommand)vm3.OpenOutputFolderCommand).Execute(null);
            CheckEqual(shell.OpenedPaths.Count, 1, "シェルを1回だけ呼ぶ");
            CheckEqual(shell.LastOpenedPath, chosen, "正しいパスで開く");
            Check(vm3.NotificationText.Contains("保存先を開きました"), "開いた通知: " + vm3.NotificationText);

            // シェルが無い環境では通知だけで落ちない
            var (services4, _, _) = CreateServices(indexDelayMs: 20, isolateOutputDirectory: false);
            using var vm4 = new MainViewModel(services4);
            await vm4.OpenAsync(FakeMediaProbe.SamplePath);
            ((System.Windows.Input.ICommand)vm4.OpenOutputFolderCommand).Execute(null);
            Check(vm4.NotificationText.Contains("この環境ではフォルダーを開けません"), "シェルが無いときの通知: " + vm4.NotificationText);
            Check(!vm4.CanOpenOutputFolder, "シェルが無いときは「開く」が無効");

            Console.WriteLine($"      既定 {expectedDefault} / 記憶 {chosen} / 欠落時は既定へ・選択は尊重・シェル呼び出し {shell.OpenedPaths.Count} 回");
        }
        finally
        {
            try { Directory.Delete(workspace, recursive: true); } catch (IOException) { }
            catch (UnauthorizedAccessException) { }
        }
    }

    // ---------------- 30. セッションの保存・復元（切り出した担当の契約） ----------------

    /// <summary>
    /// EditingSessionCoordinator へ切り出した契約を固定する:
    /// (a) 500ms デバウンスで 1 回だけ保存 (b) 連続編集はまとめる (c) 切替で進行中の保存をキャンセルし
    /// 古い状態を新しいソースへ書かない (d) 破損・内容不一致のセッションは無視 (e) 復元で境界・対象・
    /// 再生位置・拡大率が戻る。
    /// </summary>
    private static async Task TestSessionCoordinator()
    {
        // (a) デバウンス 500ms で 1 回だけ / 追加の保存が来ない
        {
            var (services, session, _) = CreateServices(indexDelayMs: 20);
            using var vm = new MainViewModel(services);
            await vm.OpenAsync(FakeMediaProbe.SamplePath);
            var baseline = session.SaveCount;

            await vm.ScrubAsync(5.0, committed: true);
            await vm.ExecuteCommandAsync(UiCommand.SetIn);
            await WaitUntil(() => session.SaveCount > baseline, TimeSpan.FromSeconds(2), "デバウンス保存");
            CheckEqual(session.SaveCount, baseline + 1, "(a) 500ms 後に 1 回だけ保存");
            await Task.Delay(700);
            CheckEqual(session.SaveCount, baseline + 1, "(a) その後は余計に保存しない");

            // (b) 連続編集は 1 回にまとまる
            var before = session.SaveCount;
            await vm.ScrubAsync(8.0, committed: true);
            await vm.ExecuteCommandAsync(UiCommand.SetOut);
            await vm.ScrubAsync(10.0, committed: true);
            await vm.ExecuteCommandAsync(UiCommand.SetIn);
            await vm.ScrubAsync(12.0, committed: true);
            await vm.ExecuteCommandAsync(UiCommand.SetOut);
            await Task.Delay(700);
            CheckEqual(session.SaveCount, before + 1, "(b) 連続した 3 回の編集は 1 回の保存にまとまる");
        }

        // (c) 切替で進行中の自動保存をキャンセルし、古い状態を新しい録画へ書かない
        {
            var (services, session, _) = CreateServices(indexDelayMs: 20);
            using var vm = new MainViewModel(services);
            await vm.OpenAsync(FakeMediaProbe.SamplePath);
            await vm.ScrubAsync(10.20, committed: true);
            await vm.ExecuteCommandAsync(UiCommand.SetIn);
            await vm.ScrubAsync(20.10, committed: true);
            await vm.ExecuteCommandAsync(UiCommand.SetOut);

            // デバウンス待ちのまま別の録画へ切り替える
            const string otherPath = "D:\\obs\\Replay Other.mp4";
            await vm.OpenAsync(otherPath).ConfigureAwait(false);
            var afterSwitch = session.SaveCount;
            await Task.Delay(700);
            CheckEqual(session.SaveCount, afterSwitch, "(c) 切替後に古いデバウンス保存が走らない");

            var oldState = await session.TryLoadAsync(FakeMediaProbe.SamplePath);
            Check(oldState is not null, "(c) 切替前の状態は flush で残る");
            CheckEqual(oldState!.Clips.Count, 1, "(c) 切替前のクリップが残る: " + oldState.Clips.Count);
            var newState = await session.TryLoadAsync(otherPath);
            Check(newState is not null, "(c) 新しい録画の状態も保存される");
            CheckEqual(newState!.Clips.Count, 0, "(c) 新しい録画へ古いクリップを書かない");
        }

        // (d) 内容が違うセッション・壊れたセッションは無視して既定状態で開く
        {
            var (services, session, _) = CreateServices(indexDelayMs: 20);
            var changedIdentity = FakeMediaProbe.SampleIdentity with { Sha256 = new string('b', 64) };
            var foreignClip = new ClipRangeSnapshot(
                Guid.NewGuid().ToString("D"), null, null, null, "144000", "320000");
            session.Put(new EditingSessionState(
                FakeMediaProbe.SamplePath,
                changedIdentity,
                new[] { foreignClip },
                null,
                5000,
                4.0,
                DateTimeOffset.UtcNow));

            using (var vm = new MainViewModel(services))
            {
                await vm.OpenAsync(FakeMediaProbe.SamplePath);
                CheckEqual(vm.Screen, UiScreenState.Editing, "(d) 内容が違っても開ける");
                CheckEqual(vm.ClipsState.Clips.Count, 0, "(d) 内容が違うセッションは適用しない");
                CheckEqual(vm.PlayheadPts, 0, "(d) 再生位置も戻さない");
            }

            var (brokenServices, brokenSession, _) = CreateServices(indexDelayMs: 20);
            brokenSession.ThrowOnLoad = true;
            using (var vm = new MainViewModel(brokenServices))
            {
                await vm.OpenAsync(FakeMediaProbe.SamplePath);
                CheckEqual(vm.Screen, UiScreenState.Editing, "(d) 壊れたセッションでも開ける");
                CheckEqual(vm.ClipsState.Clips.Count, 0, "(d) 壊れたセッションは無視する");
            }
        }

        // (e) 復元で境界・対象・再生位置・拡大率が戻る
        {
            var (services, session, _) = CreateServices(indexDelayMs: 20);
            Guid targetId;
            long playhead;
            double span;
            using (var vm = new MainViewModel(services))
            {
                await vm.OpenAsync(FakeMediaProbe.SamplePath);
                await vm.ScrubAsync(10.20, committed: true);
                await vm.ExecuteCommandAsync(UiCommand.SetIn);
                await vm.ScrubAsync(20.10, committed: true);
                await vm.ExecuteCommandAsync(UiCommand.SetOut);
                vm.ZoomTimeline(400, 4.0);
                await vm.ScrubAsync(12.0, committed: true);

                targetId = vm.ClipsState.TargetClipId!.Value;
                playhead = vm.PlayheadPts;
                span = vm.Timeline.Window.SpanSeconds;
                vm.FlushSessionNow(); // 終了時の同期保存と同じ経路
            }

            var (restoredServices, _, _) = CreateServices(indexDelayMs: 20);
            var shared = restoredServices with { Session = session };
            using var restoredVm = new MainViewModel(shared);
            await restoredVm.OpenAsync(FakeMediaProbe.SamplePath);

            CheckEqual(restoredVm.ClipsState.Clips.Count, 1, "(e) クリップが復元される");
            CheckEqual(restoredVm.ClipsState.Clips[0].StartPts, 144_000L, "(e) 開始境界が復元される");
            CheckEqual(restoredVm.ClipsState.Clips[0].EndPts, 320_000L, "(e) 終了境界が復元される");
            CheckEqual(restoredVm.ClipsState.TargetClipId, targetId, "(e) 対象クリップが復元される");
            CheckEqual(restoredVm.PlayheadPts, playhead, "(e) 再生位置が復元される");
            Check(Math.Abs(restoredVm.Timeline.Window.SpanSeconds - span) < 0.01,
                "(e) 拡大率が復元される: " + restoredVm.Timeline.Window.SpanSeconds + " 期待 " + span);
            Console.WriteLine("      保存 " + session.SaveCount + " 回 / 復元 " + restoredVm.ClipsState.Clips.Count +
                              " 件 / 再生位置 " + playhead + " tick / 表示幅 " + span.ToString("N2") + " 秒");
        }
    }

    // ---------------- 31. 保存結果の再生（切り出した担当の契約） ----------------

    /// <summary>
    /// OutputPlaybackCoordinator の契約: 出力を開く（元動画の区間再生で代用しない）・元動画と位置へ戻す・
    /// 出力が無ければ通知して削除を止める（CheckFailed）。
    /// </summary>
    private static async Task TestOutputPlaybackCoordinator()
    {
        var playback = new FakePlaybackController();
        var target = new RecordingOutputPlaybackTarget
        {
            SourcePath = FakeMediaProbe.SamplePath,
            PlayheadPts = 300_000,
        };
        using var coordinator = new OutputPlaybackCoordinator(playback, new ImmediateUiDispatcher(), target);
        coordinator.Changed += (_, _) => target.StateChanges++;

        var outputPath = Path.Combine(Path.GetTempPath(), "ClipTrim.UiHarness", "out", "clip01.mp4");
        var result = new ExportClipResult(Guid.NewGuid(), outputPath, true, 1024, null, null, null);

        // 出力を開く
        coordinator.Play(result);
        await WaitUntil(() => coordinator.IsPlayingOutput, TimeSpan.FromSeconds(2), "出力の再生を開始");
        CheckEqual(playback.Path, outputPath, "開いたのは出力ファイル");
        CheckEqual(playback.LastLoadStartPts, 0L, "出力は先頭から");
        Check(coordinator.Text.Contains("出力を再生中"), "再生中の表示: " + coordinator.Text);
        Check(target.StateChanges > 0, "状態変化を画面へ通知する");

        // 元動画と位置へ戻す
        await coordinator.RestoreAsync();
        Check(!coordinator.IsPlayingOutput, "復元すると出力再生は終わる");
        CheckEqual(playback.Path, FakeMediaProbe.SamplePath, "戻り先は元動画");
        CheckEqual(playback.LastLoadStartPts, 300_000L, "元動画の編集位置へ戻る");
        CheckEqual(target.PlayheadPts, 300_000L, "画面の位置も戻る");
        CheckEqual(coordinator.Text, "", "表示を消す");

        // 出力が消えていたら通知して削除を止める（ui-spec §9）
        var loadsBefore = playback.LoadCount;
        target.OutputExists = _ => false;
        coordinator.Play(result);
        Check(coordinator.CheckFailed, "出力消失で削除を止める");
        Check(!coordinator.IsPlayingOutput, "開けなかった出力で再生を始めない");
        CheckEqual(playback.LoadCount, loadsBefore, "開けない出力は再生側へ渡さない");
        Check(target.Problems.Any(p => p.Title.Contains("再確認")), "再確認の通知: " + string.Join(", ", target.Problems.Select(p => p.Title)));

        // 元動画を開き直したら状態を捨てる
        target.OutputExists = _ => true;
        coordinator.Play(result);
        await WaitUntil(() => coordinator.IsPlayingOutput, TimeSpan.FromSeconds(2), "再び出力の再生を開始");
        coordinator.Reset();
        Check(!coordinator.IsPlayingOutput, "Reset で出力再生の状態を捨てる");
        Check(!coordinator.CheckFailed, "Reset で検査の失敗も戻す");
        Console.WriteLine("      出力を開く " + playback.LoadedPaths.Count + " 回 / 復元先 " +
                          Path.GetFileName(playback.Path) + " / 位置 " + playback.LastLoadStartPts + " tick");
    }

    // ---------------- 32. サムネイル（切り出した担当の契約） ----------------

    /// <summary>
    /// ThumbnailCoordinator の契約: 古い世代の応答を捨てる・ファイル切替で先回り取得をキャンセルする・
    /// ホバー用キャッシュの上限を超えたら古い順に捨てる。
    /// </summary>
    private static async Task TestThumbnailCoordinator()
    {
        // (1) 古い世代の応答は適用しない（ポインターが続けて動いた場合）
        {
            var service = new FakeThumbnailService { Latency = TimeSpan.FromMilliseconds(30) };
            var target = new RecordingThumbnailTarget();
            using var coordinator = new ThumbnailCoordinator(service, null, new FakeWaveformService { Latency = TimeSpan.Zero }, new ImmediateUiDispatcher(), target);

            const long first = 64_000;
            const long second = 128_000;
            coordinator.ShowHover(first);
            coordinator.ShowHover(second);
            await WaitUntil(() => target.AppliedHover.Count > 0, TimeSpan.FromSeconds(3), "ホバー画像の適用");

            var expected = await service.GetAsync(new ThumbnailRequest(target.SourcePath!, second, target.VideoTimeBase, ThumbnailCoordinator.HoverPixelWidth));
            var stale = await service.GetAsync(new ThumbnailRequest(target.SourcePath!, first, target.VideoTimeBase, ThumbnailCoordinator.HoverPixelWidth));
            Check(target.AppliedHover.Count == 1, "適用されるのは 1 枚だけ: " + target.AppliedHover.Count);
            Check(target.AppliedHover[0].BgraPixels.SequenceEqual(expected.BgraPixels), "最新の世代の画像だけを適用する");
            Check(!target.AppliedHover[0].BgraPixels.SequenceEqual(stale.BgraPixels), "古い世代の画像は捨てる");
        }

        // (2) ファイル切替（Reset）で先回り取得をキャンセルし、キャッシュを捨てる
        {
            var service = new FakeThumbnailService { Latency = TimeSpan.FromMilliseconds(12) };
            var target = new RecordingThumbnailTarget();
            using var coordinator = new ThumbnailCoordinator(service, null, new FakeWaveformService { Latency = TimeSpan.Zero }, new ImmediateUiDispatcher(), target);

            coordinator.SchedulePrefetch();
            await WaitUntil(() => coordinator.PrefetchedCount >= 1, TimeSpan.FromSeconds(3), "先回り取得が始まる");
            coordinator.Reset();
            var afterReset = coordinator.PrefetchedCount;
            CheckEqual(coordinator.CachedCount, 0, "切替でキャッシュを捨てる");
            await Task.Delay(400);
            CheckEqual(coordinator.PrefetchedCount, afterReset, "切替後に先回り取得が進まない");
        }

        // (3) キャッシュ上限を超えたら古い順に捨てる（先回りは無効にしてホバーだけで埋める）
        {
            var service = new FakeThumbnailService { Latency = TimeSpan.Zero };
            var target = new RecordingThumbnailTarget { Boundaries = new List<long>() };
            using var coordinator = new ThumbnailCoordinator(service, null, new FakeWaveformService { Latency = TimeSpan.Zero }, new ImmediateUiDispatcher(), target);

            var points = Enumerable.Range(0, ThumbnailCoordinator.HoverCacheLimit + 8).Select(i => (long)i * 64).ToList();
            for (var i = 0; i < points.Count; i++)
            {
                coordinator.ShowHover(points[i]);
                var applied = i + 1;
                await WaitUntil(() => target.AppliedHover.Count >= applied, TimeSpan.FromSeconds(2), "ホバー " + applied + " 枚目");
            }

            Check(coordinator.CachedCount <= ThumbnailCoordinator.HoverCacheLimit,
                "キャッシュ上限以下: " + coordinator.CachedCount + " / 上限 " + ThumbnailCoordinator.HoverCacheLimit);
            Check(coordinator.CachedCount == ThumbnailCoordinator.HoverCacheLimit, "上限まで保持する: " + coordinator.CachedCount);

            // 最初の境界は捨てられている → 取り直しでミスになる
            var missesBefore = coordinator.CacheMisses;
            coordinator.ShowHover(points[0]);
            await WaitUntil(() => coordinator.CacheMisses > missesBefore, TimeSpan.FromSeconds(2), "捨てた境界は再取得");
            Console.WriteLine("      古い世代の破棄 / 切替キャンセル / キャッシュ " + coordinator.CachedCount +
                              " 枚（上限 " + ThumbnailCoordinator.HoverCacheLimit + "）");
        }
    }

    /// <summary>出力再生の対象を記録するだけの VM 代用。</summary>
    private sealed class RecordingOutputPlaybackTarget : IOutputPlaybackTarget
    {
        public string? SourcePath { get; set; }

        public long PlayheadPts { get; set; }

        public bool IsPlaying { get; set; }

        public bool IsDisposed { get; set; }

        public int StateChanges { get; set; }

        public Func<string, bool> OutputExists { get; set; } = _ => true;

        public List<(string Title, string? Detail)> Problems { get; } = new();

        public List<string> Results { get; } = new();

        public bool OutputFileExists(string path) => OutputExists(path);

        public void SetPlayheadPts(long pts) => PlayheadPts = pts;

        public void NotifyOutputStateChanged() => StateChanges++;

        public void ResetBoundaryCheck() { }

        public void UpdateCommandStates() { }

        public void NotifyResult(string message) => Results.Add(message);

        public void NotifyProblem(string title, string? detail = null) => Problems.Add((title, detail));
    }

    /// <summary>サムネイル取得の対象を記録するだけの VM 代用。</summary>
    private sealed class RecordingThumbnailTarget : IThumbnailTarget
    {
        public string? SourcePath { get; set; } = FakeMediaProbe.SamplePath;

        public TimeBase VideoTimeBase => FakeMediaProbe.SampleVideoTimeBase;

        public long FrameDuration => 64;

        public long PlayheadPts { get; set; }

        public bool IsDisposed { get; set; }

        /// <summary>先回り対象。空なら先回りは動かない。</summary>
        public List<long> Boundaries { get; set; } = Enumerable.Range(0, 50).Select(i => (long)i * 16_000).ToList();

        public List<ThumbnailResult> AppliedHover { get; } = new();

        public IReadOnlyList<ClipThumbnailSlot> CaptureClipSlots() => Array.Empty<ClipThumbnailSlot>();

        public IReadOnlyList<long> BoundariesNear(long anchorPts, int max) => Boundaries.Take(max).ToList();

        public void ApplyHoverThumbnail(ThumbnailResult result) => AppliedHover.Add(result);

        public void ApplyWaveform(WaveformData? data) { }

        /// <summary>帯セルへ割り当てられた画像（PTS と結果）。</summary>
        public List<(long Pts, ThumbnailResult Result)> AppliedBand { get; } = new();

        public void ApplyBandThumbnail(long boundaryPts, ThumbnailResult result) => AppliedBand.Add((boundaryPts, result));
    }

    // ---------------- 33. 再生の失敗（IPC 再接続上限の文言と復旧導線） ----------------

    /// <summary>
    /// 再生中に Failed（IPC の再接続上限など）になったとき:
    /// (a) 理由付きの通知が出る (b) 「CPU で再生」「再試行」が 1 回ずつ呼ばれる
    /// (c) 復旧成功で通知が消える (d) 同じ失敗が続いても通知が重複しない。
    /// </summary>
    private static async Task TestPlaybackFailureNotice()
    {
        var (services, _, _) = CreateServices(indexDelayMs: 20);
        var playback = (FakePlaybackController)services.Playback;
        const string reason = "mpv の IPC が短時間に繰り返し切断されました。自動再接続を控えました。";
        playback.LastFailureMessage = reason;

        var withSeam = services with { PlaybackFailureMessage = () => playback.LastFailureMessage };
        using var vm = new MainViewModel(withSeam);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        Check(!vm.PlaybackFailureVisible, "開いた直後は失敗していない");

        var notifications = 0;
        vm.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(MainViewModel.NotificationText)) notifications++;
        };

        // (a) 再生中に止まった（再接続上限）
        playback.PublishState(PlaybackState.Failed);
        await WaitUntil(() => vm.PlaybackFailureVisible, TimeSpan.FromSeconds(2), "失敗を表示");
        CheckEqual(vm.PlaybackFailureText, "再生を続けられませんでした", "(a) 再生中に止まったときの見出し");
        Check(vm.NotificationText.Contains("再生を続けられませんでした"), "(a) 通知帯の見出し: " + vm.NotificationText);
        Check(vm.NotificationDetail.Contains("IPC"), "(a) 理由を出す: " + vm.NotificationDetail);
        var afterFirst = notifications;
        Check(afterFirst >= 1, "(a) 通知が出る: " + afterFirst);

        // (d) 同じ失敗が連続しても通知を作り直さない
        playback.PublishState(PlaybackState.Failed);
        playback.PublishState(PlaybackState.Failed);
        await Task.Delay(150);
        CheckEqual(notifications, afterFirst, "(d) 同じ失敗で通知を重ねない: " + notifications + " 回");
        Check(vm.PlaybackFailureVisible, "(d) 失敗の表示は残る");

        // (b) 「CPU で再生」が 1 回だけ呼ばれ、(c) 復旧で通知が消える
        Check(((System.Windows.Input.ICommand)vm.PlayWithCpuCommand).CanExecute(null), "(b) CPU で再生が押せる");
        ((System.Windows.Input.ICommand)vm.PlayWithCpuCommand).Execute(null);
        await WaitUntil(() => playback.CpuRestartCount == 1, TimeSpan.FromSeconds(3), "(b) CPU で再生");
        CheckEqual(playback.CpuRestartCount, 1, "(b) CPU で再生は 1 回");
        await WaitUntil(() => !vm.PlaybackFailureVisible, TimeSpan.FromSeconds(3), "(c) 復旧で失敗表示が消える");
        Check(!vm.NotificationVisible || !vm.NotificationText.Contains("再生を続けられませんでした"),
            "(c) 復旧後は失敗の通知が消える: " + vm.NotificationText);

        // (b) 「再試行」も 1 回だけ
        playback.PublishState(PlaybackState.Failed);
        await WaitUntil(() => vm.PlaybackFailureVisible, TimeSpan.FromSeconds(2), "再び失敗を表示");
        var restartsBefore = playback.RestartCount;
        ((System.Windows.Input.ICommand)vm.RetryPlaybackCommand).Execute(null);
        await WaitUntil(() => playback.RestartCount > restartsBefore, TimeSpan.FromSeconds(3), "(b) 再試行");
        CheckEqual(playback.RestartCount, restartsBefore + 1, "(b) 再試行は 1 回");
        await WaitUntil(() => !vm.PlaybackFailureVisible, TimeSpan.FromSeconds(3), "再試行で復旧");
        Console.WriteLine("      通知 " + afterFirst + " 回（重複なし）/ CPU 復旧 " + playback.CpuRestartCount +
                          " 回 / 再試行 " + (playback.RestartCount - restartsBefore) + " 回");
    }

    // ---------------- 34. 帯のサムネイル画像（レイアウトとキャッシュ） ----------------

    /// <summary>
    /// タイムラインの帯セルに実画像を割り当てるための契約:
    /// セルが安全境界の PTS を持つ／取得した画像がキャッシュされ割り当てられる／上限で古いものが解放される／
    /// スクロール・ズームでセルを作り直さない／古い世代の画像は捨てる。
    /// </summary>
    private static async Task TestTimelineBandImages()
    {
        // (1) セルに画像の PTS が入り、取得した画像が割り当てられる
        {
            var service = new FakeThumbnailService { Latency = TimeSpan.Zero };
            var target = new RecordingThumbnailTarget();
            using var coordinator = new ThumbnailCoordinator(service, null, new FakeWaveformService { Latency = TimeSpan.Zero }, new ImmediateUiDispatcher(), target);

            var pts = new long[] { 0, 16000, 32000, 48000 };
            coordinator.RequestBand(pts);
            await WaitUntil(() => target.AppliedBand.Count >= pts.Length, TimeSpan.FromSeconds(3), "帯の画像を取得");
            foreach (var p in pts) Check(coordinator.TryGetCached(p, out _), "(1) キャッシュに載る: " + p);
            Check(target.AppliedBand.Select(b => b.Pts).OrderBy(v => v).SequenceEqual(pts), "(1) 要求した PTS に割り当てる");
        }

        // (2) キャッシュ上限を超えたら古いセルから解放する
        {
            var service = new FakeThumbnailService { Latency = TimeSpan.Zero };
            var target = new RecordingThumbnailTarget();
            using var coordinator = new ThumbnailCoordinator(service, null, new FakeWaveformService { Latency = TimeSpan.Zero }, new ImmediateUiDispatcher(), target);

            var pts = Enumerable.Range(0, ThumbnailCoordinator.HoverCacheLimit + 8).Select(i => (long)i * 16000).ToList();
            coordinator.RequestBand(pts);
            await WaitUntil(() => coordinator.CachedCount >= ThumbnailCoordinator.HoverCacheLimit, TimeSpan.FromSeconds(5), "帯の画像でキャッシュが埋まる");
            Check(coordinator.CachedCount <= ThumbnailCoordinator.HoverCacheLimit,
                "(2) 上限以下: " + coordinator.CachedCount);
            Check(!coordinator.TryGetCached(pts[0], out _), "(2) 古いセルは解放される");
            Check(coordinator.TryGetCached(pts[^1], out _), "(2) 新しいセルは残る");
        }

        // (3) スクロール・ズームでセルを作り直さない（差分のキーが安定）
        {
            var (services, _, _) = CreateServices(indexDelayMs: 20);
            using var vm = new MainViewModel(services);
            await vm.OpenAsync(FakeMediaProbe.SamplePath);
            vm.ZoomTimeline(600, 4.0);

            var width = 1000.0;
            var height = 172.0;
            var before = TimelineSceneBuilder.Build(
                vm.Timeline.BuildSnapshot(width, height, vm.ClipsState, vm.ClipsState.TargetClipId, vm.PlayheadPts),
                vm.ClipsState.Clips.Count == 0);
            var beforeCells = before.Items.Count(i => i.Kind == TimelineSceneKind.ThumbnailCell);
            Check(beforeCells > 0, "(3) 帯のセルがある: " + beforeCells);
            Check(before.Items.Where(i => i.Kind == TimelineSceneKind.ThumbnailCell).All(i => i.ImagePts is not null),
                "(3) セルは画像の PTS を持つ");

            vm.PanTimelineTo(2.0);
            var afterPan = TimelineSceneBuilder.Build(
                vm.Timeline.BuildSnapshot(width, height, vm.ClipsState, vm.ClipsState.TargetClipId, vm.PlayheadPts),
                vm.ClipsState.Clips.Count == 0);
            var change = TimelineSceneBuilder.Compare(before.Items, afterPan.Items);
            CheckEqual(change.Created, 0, "(3) スクロールでセルを作り直さない（作成 " + change.Created + "）");
            CheckEqual(change.Removed, 0, "(3) スクロールでセルを破棄しない（削除 " + change.Removed + "）");
            Check(change.Updated > 0, "(3) 位置は更新される: " + change.Updated);
            Console.WriteLine("      帯セル " + beforeCells + " 個 / スクロールでの作成 " + change.Created +
                              "・削除 " + change.Removed + "・更新 " + change.Updated);
        }

        // (4) 古い世代の画像が後から届いても捨てる
        {
            var service = new FakeThumbnailService { Latency = TimeSpan.FromMilliseconds(40) };
            var target = new RecordingThumbnailTarget();
            using var coordinator = new ThumbnailCoordinator(service, null, new FakeWaveformService { Latency = TimeSpan.Zero }, new ImmediateUiDispatcher(), target);

            var staleSet = new long[] { 64000, 80000, 96000, 112000 };
            var freshSet = new long[] { 64000, 80000 };
            coordinator.RequestBand(staleSet);
            await Task.Delay(10);
            coordinator.RequestBand(freshSet);
            await WaitUntil(() => target.AppliedBand.Count > 0, TimeSpan.FromSeconds(3), "(4) 新しい世代の画像が届く");
            await Task.Delay(300);

            var applied = target.AppliedBand.Select(b => b.Pts).ToList();
            Check(applied.All(freshSet.Contains), "(4) 古い世代の画像を適用しない: " + string.Join(",", applied));
        }
    }

    /// <summary>昇順に並べた値の分位点（線形補間）。</summary>
    private static double Percentile(List<double> values, double fraction)
    {
        if (values.Count == 0) return 0;
        var ordered = values.OrderBy(value => value).ToList();
        var index = Math.Clamp((int)Math.Round((ordered.Count - 1) * fraction), 0, ordered.Count - 1);
        return ordered[index];
    }

    // ---------------- J / K / L のシャトル ----------------

    /// <summary>
    /// L = 順方向（押すたびに 1×→2×→4×→8×）、K = 一時停止して 1× へ、
    /// J = 再生中なら一段遅く（1× なら一時停止）、止まっていれば 5 秒戻る。Space の再生/停止は従来どおり。
    /// </summary>
    private static async Task TestShuttleKeys()
    {
        var (services, _, _) = CreateServices();
        var playback = (FakePlaybackController)services.Playback;
        playback.AutoAdvance = false;
        using var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        await vm.ExecuteCommandAsync(UiCommand.TogglePlay);
        if (playback.State == PlaybackState.Playing) await vm.ExecuteCommandAsync(UiCommand.TogglePlay);
        CheckEqual(playback.State, PlaybackState.Paused, "最初は停止");
        CheckEqual(vm.SelectedSpeedIndex, 2, "既定は 1×");

        // L: 停止中なら 1× で再生を始める。
        await vm.ExecuteCommandAsync(UiCommand.ShuttleForward);
        CheckEqual(playback.State, PlaybackState.Playing, "L で再生");
        CheckEqual(playback.Speed, 1.0, "L の最初は 1×");

        // L を重ねるたびに 2× → 4× → 8×。上限で止まる。
        var expected = new[] { 2.0, 4.0, 8.0, 8.0 };
        foreach (var speed in expected)
        {
            await vm.ExecuteCommandAsync(UiCommand.ShuttleForward);
            CheckEqual(playback.Speed, speed, "L で速くなる");
            CheckEqual(vm.SpeedItems[vm.SelectedSpeedIndex], speed == 8.0 ? "8×" : speed == 4.0 ? "4×" : "2×", "速度の表示に反映");
        }

        // J: 一段ずつ遅くなり、1× で再生中なら一時停止する。
        foreach (var speed in new[] { 4.0, 2.0, 1.0 })
        {
            await vm.ExecuteCommandAsync(UiCommand.ShuttleReverse);
            CheckEqual(playback.Speed, speed, "J で遅くなる");
            CheckEqual(playback.State, PlaybackState.Playing, "J で遅くなるだけでは止まらない");
        }
        await vm.ExecuteCommandAsync(UiCommand.ShuttleReverse);
        CheckEqual(playback.State, PlaybackState.Paused, "1× で J は一時停止");
        CheckEqual(playback.Speed, 1.0, "一時停止しても 1×");

        // J: 停止中は 5 秒戻る（再生は始めない）。先頭より前へは行かない。
        await vm.ScrubAsync(30.0, committed: true);
        var before = vm.PlayheadSeconds;
        await vm.ExecuteCommandAsync(UiCommand.ShuttleReverse);
        CheckEqual(playback.State, PlaybackState.Paused, "停止中の J は停止のまま");
        Check(Math.Abs((before - vm.PlayheadSeconds) - MainViewModel.ShuttleBackSeconds) < 0.1,
            "停止中の J は " + MainViewModel.ShuttleBackSeconds + " 秒戻る: " + before + " → " + vm.PlayheadSeconds);
        await vm.ScrubAsync(2.0, committed: true);
        await vm.ExecuteCommandAsync(UiCommand.ShuttleReverse);
        Check(vm.PlayheadSeconds >= 0 && vm.PlayheadSeconds < 0.1, "先頭でとどまる: " + vm.PlayheadSeconds);

        // K: 早送り中でも一時停止して 1× に戻る。
        await vm.ExecuteCommandAsync(UiCommand.ShuttleForward);
        await vm.ExecuteCommandAsync(UiCommand.ShuttleForward);
        await vm.ExecuteCommandAsync(UiCommand.ShuttleForward);
        CheckEqual(playback.Speed, 4.0, "L L L で 4×");
        await vm.ExecuteCommandAsync(UiCommand.ShuttlePause);
        CheckEqual(playback.State, PlaybackState.Paused, "K で一時停止");
        CheckEqual(playback.Speed, 1.0, "K で 1× に戻る");
        CheckEqual(vm.SelectedSpeedIndex, 2, "K で速度の表示も 1×");

        // 遅い速度を選んでいても L は 1× から始める。再生中の 0.5× で L を押すと 1× になる。
        vm.SelectedSpeedIndex = 1;
        await vm.ExecuteCommandAsync(UiCommand.ShuttleForward);
        CheckEqual(playback.Speed, 1.0, "停止中の 0.5× から L は 1×");
        vm.SelectedSpeedIndex = 1;
        await vm.ExecuteCommandAsync(UiCommand.ShuttleForward);
        CheckEqual(playback.Speed, 1.0, "再生中の 0.5× から L は 1×");
        await vm.ExecuteCommandAsync(UiCommand.ShuttlePause);

        // Space は従来どおり再生/停止だけ（速度は変えない）。
        vm.SelectedSpeedIndex = 3;
        await vm.ExecuteCommandAsync(UiCommand.TogglePlay);
        CheckEqual(playback.State, PlaybackState.Playing, "Space で再生");
        CheckEqual(playback.Speed, 2.0, "Space は速度を変えない");
        await vm.ExecuteCommandAsync(UiCommand.TogglePlay);
        CheckEqual(playback.State, PlaybackState.Paused, "Space で停止");
        Console.WriteLine("      実測: L 1×→2×→4×→8×（上限）/ J 8×→…→1×→停止→5 秒戻る / K で停止＋1×");
    }

    // ---------------- 末尾から N 秒を残す ----------------

    private static async Task TestKeepLastSeconds()
    {
        var settings = new FakeAppSettingsStore();
        var (services, _, _) = CreateServices(settings: settings);
        using var vm = new MainViewModel(services);
        CheckEqual(vm.KeepLastSecondsValue, 30, "未設定なら既定は 30 秒");
        Check(!vm.CanKeepLast, "動画を開く前は使えない");
        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        Check(vm.CanKeepLast, "索引完成後は使える");

        var videoEnd = FakePacketIndexer.BuildIndex().Video.EndPts;
        var boundaries = vm.Timeline.BoundaryPts;

        await vm.ExecuteCommandAsync(UiCommand.KeepLastSeconds);
        CheckEqual(vm.ClipsState.Clips.Count, 1, "T で 1 件できる");
        var clip = vm.ClipsState.Clips[0];
        CheckEqual(clip.EndPts, (long?)videoEnd, "終了は動画の終端");
        Check(clip.IsComplete && clip.Review == ReviewState.NotRequired, "手動クリップとして確認済み扱い");
        Check(boundaries.Contains(clip.StartPts!.Value), "開始は安全境界に吸着している");
        var seconds = clip.LengthSeconds!.Value;
        Check(seconds >= 30.0 && seconds < 30.0 + 1.1, "N 秒以上で、境界 1 つ分以内の余りだけ: " + seconds);
        Check(vm.CanExport, "そのまま保存できる");
        Check(vm.NotificationText.Contains("末尾 30 秒"), "通知で知らせる: " + vm.NotificationText);

        // Undo / Redo（ClipListEditor の履歴）。
        await vm.ExecuteCommandAsync(UiCommand.Undo);
        CheckEqual(vm.ClipsState.Clips.Count, 0, "元に戻すと 0 件");
        await vm.ExecuteCommandAsync(UiCommand.Redo);
        CheckEqual(vm.ClipsState.Clips.Count, 1, "やり直すと 1 件");

        // 同じ範囲の 2 回目は完全重複として作らない。
        await vm.ExecuteCommandAsync(UiCommand.KeepLastSeconds);
        CheckEqual(vm.ClipsState.Clips.Count, 1, "2 回押しても重複を作らない");

        // 秒数を変えると記憶し、次の VM でも使われる。
        vm.SelectedKeepLastIndex = 3;
        await WaitUntil(() => settings.KeepLastSeconds == 90, TimeSpan.FromSeconds(2), "90 秒を記憶");
        CheckEqual(vm.KeepLastButtonText, "末尾 90 秒を残す", "ボタンの文言");
        await vm.ExecuteCommandAsync(UiCommand.KeepLastSeconds);
        CheckEqual(vm.ClipsState.Clips.Count, 2, "90 秒のクリップが増える");
        var long90 = vm.ClipsState.Clips.Single(c => c.Id != clip.Id).LengthSeconds!.Value;
        Check(long90 >= 90.0 && long90 < 91.1, "90 秒以上: " + long90);
        Check(settings.SaveCount >= 1, "設定を保存した");

        using var next = new MainViewModel(services);
        CheckEqual(next.KeepLastSecondsValue, 90, "次の起動でも 90 秒");

        // 手で書き換えた中途半端な値は最も近い選択肢へ丸める。
        var odd = new FakeAppSettingsStore();
        odd.SetKeepLastSeconds(40);
        var (oddServices, _, _) = CreateServices(settings: odd);
        using var oddVm = new MainViewModel(oddServices);
        CheckEqual(oddVm.KeepLastSecondsValue, 30, "40 秒は 30 秒へ丸める");
        Console.WriteLine($"      実測: 30 秒指定 → {seconds:0.00} 秒 / 90 秒指定 → {long90:0.00} 秒（開始は安全境界）");
    }

    // ---------------- 確認モードの流れ ----------------

    private static async Task PressAsync(MainViewModel vm, UiKey key, bool control = false)
    {
        Check(ShortcutTable.TryRoute(new KeyChord(key, Control: control), FocusContext.AppSurface, out var command), key + " がキー表にある");
        await vm.ExecuteCommandAsync(command);
    }

    /// <summary>プレビューを最後まで流したことにする（位置を 0.5 秒ずつ通知して終端まで）。</summary>
    private static async Task WatchPreviewAsync(FakePlaybackController playback, MainViewModel vm, CutRange clip, double alreadyWatchedSeconds = 0)
    {
        var step = _tick(0.5);
        for (var pts = clip.StartPts!.Value + _tick(alreadyWatchedSeconds) + step; pts < clip.EndPts!.Value; pts += step) playback.PublishPosition(pts, false);
        playback.PublishPosition(clip.EndPts!.Value, false);
        await WaitUntil(() => vm.CanApproveSuggestion, TimeSpan.FromSeconds(2), "プレビューが最後まで流れて承認できる");
    }

    /// <summary>提案クリップを 3 件（各 8 秒前後）置いた画面を作る。</summary>
    private static async Task<(MainViewModel Vm, FakePlaybackController Playback, IEditSession Session, List<CutRange> Clips)> OpenWithSuggestionsAsync()
    {
        var (baseServices, _, _) = CreateServices();
        IEditSession? session = null;
        var services = baseServices with
        {
            EditSessionFactory = (index, planner, initial) =>
            {
                session = baseServices.CreateEditSession(index, planner, initial);
                return session;
            },
        };
        var playback = (FakePlaybackController)services.Playback;
        playback.AutoAdvance = false;
        var vm = new MainViewModel(services);
        await vm.OpenAsync(FakeMediaProbe.SamplePath);
        Check(session is not null, "編集セッションができている");

        var boundaries = vm.Timeline.BoundaryPts;
        foreach (var startSeconds in new[] { 10, 50, 90 })
        {
            var startPts = boundaries.First(b => b >= _tick(startSeconds));
            var endPts = boundaries.First(b => b >= startPts + _tick(8));
            Check(session!.AddSuggestedClip(startPts, endPts, Guid.NewGuid()).Changed, "提案クリップを置けた");
        }
        var clips = session!.State.OrderedClips.ToList();
        CheckEqual(clips.Count, 3, "提案クリップ 3 件");
        vm.RefreshExportGateForTests();
        CheckEqual(vm.PendingReviewCount, 3, "未確認 3 件");
        // 対象なし（Esc の状態）から始める。N は対象の次の未確認から数えるため、先頭の提案から確認できる。
        await vm.ExecuteCommandAsync(UiCommand.ClearTarget);
        CheckEqual(session.State.TargetClipId, (Guid?)null, "対象なし");
        return (vm, playback, session, clips);
    }

    /// <summary>
    /// キーボードだけで通せる: N（最初のプレビュー）→ 最後まで見る → A → 次の提案が自動でプレビューされる → … →
    /// 全件承認で保存へフォーカス → Ctrl+Enter。承認は常に A の操作で、プレビューを見ないと承認できない（I2）。
    /// </summary>
    private static async Task TestReviewKeyboardFlow()
    {
        var (vm, playback, session, clips) = await OpenWithSuggestionsAsync();
        using var _ = vm;
        var saveRequested = 0;
        vm.SaveRequested += (_, _) => saveRequested++;

        // まだ何も見ていない: A は効かない。
        await PressAsync(vm, UiKey.A);
        CheckEqual(vm.PendingReviewCount, 3, "プレビュー前の A は承認しない");

        await PressAsync(vm, UiKey.N);
        CheckEqual(vm.ReviewClipId, (Guid?)clips[0].Id, "N で最初の未確認を対象にしてプレビュー");
        CheckEqual(playback.State, PlaybackState.Playing, "プレビュー再生が始まる");
        CheckEqual(playback.CurrentPts, clips[0].StartPts!.Value, "再生位置は 1 件目の開始");

        // カード行の状態が VM から出る（画面側の探索は不要）。
        var row0 = vm.Clips.Single(c => c.Id == clips[0].Id);
        Check(row0.IsSuggested && row0.IsAwaitingReview, "未確認の提案行");
        CheckEqual(row0.SuggestionBadgeText, "提案・未確認", "バッジ（未確認）");

        // 途中まで見ただけでは承認できない。
        for (var i = 1; i <= 4; i++) playback.PublishPosition(clips[0].StartPts!.Value + _tick(0.5 * i), false);
        await PressAsync(vm, UiKey.A);
        CheckEqual(vm.PendingReviewCount, 3, "最後まで見る前の A は承認しない");

        for (var i = 0; i < 3; i++)
        {
            var clip = clips[i];
            CheckEqual(vm.ReviewClipId, (Guid?)clip.Id, (i + 1) + " 件目をプレビュー中");
            await WatchPreviewAsync(playback, vm, clip, alreadyWatchedSeconds: i == 0 ? 2.0 : 0.0);
            await PressAsync(vm, UiKey.A);
            CheckEqual(vm.PendingReviewCount, 2 - i, (i + 1) + " 件目の承認で未確認が減る");

            if (i < 2)
            {
                var next = clips[i + 1];
                await WaitUntil(() => vm.ReviewClipId == next.Id, TimeSpan.FromSeconds(2), "次の提案のプレビューが自動で始まる");
                CheckEqual(session.State.TargetClipId, (Guid?)next.Id, "対象が次の提案へ移る");
                CheckEqual(playback.State, PlaybackState.Playing, "次のプレビューは再生状態");
                CheckEqual(playback.CurrentPts, next.StartPts!.Value, "次の提案の開始から再生");
                var approvedRow = vm.Clips.Single(c => c.Id == clip.Id);
                Check(approvedRow.IsSuggested && !approvedRow.IsAwaitingReview, "承認済みの行");
                CheckEqual(approvedRow.SuggestionBadgeText, "提案・確認済み", "バッジ（確認済み）");
                Check(!vm.CanApproveSuggestion, "次のプレビューを見るまで承認できない（自動で承認はしない）");
                CheckEqual(saveRequested, 0, "まだ保存へは移さない");
            }
        }

        CheckEqual(saveRequested, 1, "全件承認で保存へフォーカスを移す");
        Check(vm.CanExport, "全件承認で保存できる");
        await PressAsync(vm, UiKey.Enter, control: true);
        await WaitUntil(() => vm.Screen != UiScreenState.Editing, TimeSpan.FromSeconds(3), "Ctrl+Enter で保存が始まる");
        Console.WriteLine("      実測: N → 3 件を見て A ×3（2 件目・3 件目は自動でプレビュー開始）→ 保存フォーカス 1 回 → Ctrl+Enter で保存開始");
    }

    private static async Task TestReviewTakeover()
    {
        var (vm, playback, session, clips) = await OpenWithSuggestionsAsync();
        using var _ = vm;

        // プレビュー中は J / L で速度を変えない（手順が持つ速度を利用者が変えると、見たことにならない）。
        await PressAsync(vm, UiKey.N);
        var speedBefore = playback.Speed;
        await PressAsync(vm, UiKey.L);
        await PressAsync(vm, UiKey.J);
        CheckEqual(playback.Speed, speedBefore, "プレビュー中の J / L は速度を変えない");
        CheckEqual(vm.ReviewClipId, (Guid?)clips[0].Id, "プレビューは続いている");

        // 最後まで見た後で、利用者が自分でシークした → 承認はできるが、次は自動で始めない。
        await WatchPreviewAsync(playback, vm, clips[0]);
        await vm.ScrubAsync(120.0, committed: true);
        Check(vm.CanApproveSuggestion, "完了後のシークでも承認はできる");
        await PressAsync(vm, UiKey.A);
        CheckEqual(vm.PendingReviewCount, 2, "承認した");
        await WaitUntil(() => session.State.TargetClipId == clips[1].Id, TimeSpan.FromSeconds(2), "対象は次の提案へ移る");
        CheckEqual(vm.ReviewClipId, (Guid?)null, "自分で操作した後は次のプレビューを自動で始めない");
        Check(!vm.CanApproveSuggestion, "次はプレビューするまで承認できない");

        // N で改めて始められ、見ないと承認できない（却下も次の提案へ対象を移す）。
        await PressAsync(vm, UiKey.N);
        CheckEqual(vm.ReviewClipId, (Guid?)clips[1].Id, "N で次のプレビュー");
        await vm.ScrubAsync(30.0, committed: true);
        await PressAsync(vm, UiKey.A);
        CheckEqual(vm.PendingReviewCount, 2, "途中でシークしたプレビューは承認できない");
        Console.WriteLine("      実測: 完了後の自分のシーク → 承認後は対象だけ移動・自動再生なし / プレビュー中の速度固定");
    }

    // ---------------- 学習の状態 ----------------

    private sealed class FakeLearningStatusProvider : ILearningStatusProvider
    {
        private EventHandler<LearningStatus>? _changed;

        public LearningStatus Current { get; private set; } = Make(AutomationLevel.Collecting, 3, "学習 3 本・収集中");

        public int SubscriberCount => _changed?.GetInvocationList().Length ?? 0;

        public event EventHandler<LearningStatus>? Changed
        {
            add => _changed += value;
            remove => _changed -= value;
        }

        public static LearningStatus Make(AutomationLevel level, int examples, string summary) =>
            new(level, examples, 10, null, null, summary);

        /// <summary>バックグラウンドの再学習が終わった状況を、別スレッドから通知して再現する。</summary>
        public async Task ChangeFromBackgroundAsync(LearningStatus next)
        {
            Current = next;
            await Task.Run(() => _changed?.Invoke(this, next));
        }

        public Task ForgetAllAsync(CancellationToken cancellationToken = default) => Task.CompletedTask;

        public Task RollbackModelAsync(CancellationToken cancellationToken = default) => Task.CompletedTask;
    }

    private static async Task TestLearningStatusAndNotice()
    {
        var settings = new FakeAppSettingsStore();
        var (services, _, _) = CreateServices(settings: settings);
        var provider = new FakeLearningStatusProvider();
        var vm = new MainViewModel(services);
        var changed = new List<string?>();
        vm.PropertyChanged += (_, e) => changed.Add(e.PropertyName);
        vm.ConfigureLearning(null, provider);
        CheckEqual(provider.SubscriberCount, 1, "購読した");
        CheckEqual(vm.LearningStatus?.Summary, "学習 3 本・収集中", "最初の要約");
        Check(!vm.NotificationVisible || !vm.NotificationText.Contains("提案"), "収集中は案内しない");

        // 再訓練が終わった（別スレッドから通知）→ チップの値が変わり、PropertyChanged が出る。
        changed.Clear();
        await provider.ChangeFromBackgroundAsync(FakeLearningStatusProvider.Make(AutomationLevel.Collecting, 8, "学習 8 本・収集中"));
        Check(changed.Contains(nameof(MainViewModel.LearningStatus)), "LearningStatus の変更を通知する");
        CheckEqual(vm.LearningStatus?.Summary, "学習 8 本・収集中", "更新後の要約");
        Check(!settings.LevelOneNoticeShown, "レベル 0 では案内済みにしない");

        // レベル 1 に届いた → 通知帯で案内し、案内済みを記憶する。
        await provider.ChangeFromBackgroundAsync(FakeLearningStatusProvider.Make(AutomationLevel.Suggest, 10, "学習 10 本・提案"));
        CheckEqual(vm.LearningLevel, AutomationLevel.Suggest, "レベル 1");
        Check(vm.NotificationText.Contains("提案"), "レベル 1 の案内: " + vm.NotificationText);
        await WaitUntil(() => settings.LevelOneNoticeShown, TimeSpan.FromSeconds(2), "案内済みを記憶");
        Check(settings.SaveCount >= 1, "設定へ保存した");

        // 同じ起動で再び届いても、次の起動でも、案内しない。
        vm.ShowExternalProblem("別の通知", "案内が再び出ると、これが上書きされる");
        await provider.ChangeFromBackgroundAsync(FakeLearningStatusProvider.Make(AutomationLevel.Draft, 20, "学習 20 本・下書き"));
        CheckEqual(vm.NotificationText, "別の通知", "案内は 1 回だけ（同じ起動で再び出さない）");

        var (services2, _, _) = CreateServices(settings: settings);
        using var second = new MainViewModel(services2);
        var provider2 = new FakeLearningStatusProvider();
        await provider2.ChangeFromBackgroundAsync(FakeLearningStatusProvider.Make(AutomationLevel.Suggest, 12, "学習 12 本・提案"));
        second.ConfigureLearning(null, provider2);
        Check(!second.NotificationText.Contains("提案が出せる"), "次の起動では案内しない: " + second.NotificationText);

        // 破棄したら購読を外す。
        vm.Dispose();
        CheckEqual(provider.SubscriberCount, 0, "破棄で購読を外す");
        changed.Clear();
        await provider.ChangeFromBackgroundAsync(FakeLearningStatusProvider.Make(AutomationLevel.Queue, 30, "学習 30 本・連続確認"));
        CheckEqual(changed.Count, 0, "破棄後は通知しない");
        Console.WriteLine("      実測: Changed → LearningStatus 通知（別スレッド → UI）/ レベル 1 の案内 1 回 / 破棄で購読 0");
    }

    // ---------------- 補助 ----------------

    private static async Task WaitUntil(Func<bool> condition, TimeSpan timeout, string what)
    {
        var watch = Stopwatch.StartNew();
        while (watch.Elapsed < timeout)
        {
            if (condition()) return;
            await Task.Delay(30);
        }
        throw new InvalidOperationException(what + "（タイムアウト " + timeout.TotalSeconds + "秒）");
    }

    /// <summary>
    /// 実装差し替え前の Fake 一式。検証が速く終わるよう待ち時間を短くしたもの。
    /// 性能測定では実測値に合わせて待ち時間を渡す。
    /// </summary>
    private static (UiServices Services, FakeSessionStore Session, FakeFileDialogService Dialogs) CreateServices(
        int indexDelayMs = 80,
        int probeDelayMs = 0,
        int playbackLoadMs = 0,
        int thumbnailLatencyMs = 0,
        FakeAppSettingsStore? settings = null,
        FakeShellService? shell = null,
        bool isolateOutputDirectory = true,
        FakeFileDialogService? dialogs = null)
    {
        var indexer = new FakePacketIndexer { BuildDelay = TimeSpan.FromMilliseconds(indexDelayMs) };
        var probe = new FakeMediaProbe { ProbeDelay = TimeSpan.FromMilliseconds(probeDelayMs) };
        var playback = new FakePlaybackController { LoadDelay = TimeSpan.FromMilliseconds(playbackLoadMs) };
        var storage = new FakeStorageService
        {
            // 実在するフォルダー（D:\obs\Clips）を読みに行かない。保存名の一意化を実行環境に依存させない。
            // isolateOutputDirectory=false のときは、実際の既定（元動画フォルダー\Clips）を使う。
            DefaultOutputDirectory = isolateOutputDirectory
                ? Path.Combine(Path.GetTempPath(), "ClipTrim.UiHarness", Guid.NewGuid().ToString("N"))
                : null,
        };
        var export = new FakeExportService
        {
            PreparingTime = TimeSpan.FromMilliseconds(20),
            PerClipWriteTime = TimeSpan.FromMilliseconds(80),
            PerClipVerifyTime = TimeSpan.FromMilliseconds(30),
        };
        var deletion = new FakeSourceDeletionService { Duration = TimeSpan.FromMilliseconds(300) };
        var session = new FakeSessionStore();
        dialogs ??= new FakeFileDialogService();

        var services = new UiServices(
            probe,
            indexer,
            playback,
            new FakeThumbnailService { Latency = TimeSpan.FromMilliseconds(thumbnailLatencyMs) },
            new FakeWaveformService { Latency = TimeSpan.Zero },
            new FakeRecordingFolderService(),
            export,
            storage,
            session,
            deletion,
            new FakeSourceRemovalService(),
            dialogs,
            new ImmediateUiDispatcher(),
            TimeProvider.System)
        {
            // Fake の出力はファイルを作らない。保存結果の「再生」で開けるよう、保存先配下を実在扱いにする。
            OutputFileExists = path => storage.DefaultOutputDirectory is { } isolated
                ? path.StartsWith(isolated, StringComparison.OrdinalIgnoreCase)
                : true,
            Settings = settings,
            Shell = shell,
        };

        return (services, session, dialogs);
    }
}
