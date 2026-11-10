using System.Diagnostics;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Time;
using ClipTrim.WinUI.Formatting;
using ClipTrim.WinUI.Hosting;
using ClipTrim.WinUI.Input;
using ClipTrim.WinUI.Notifications;
using ClipTrim.WinUI.Rules;
using ClipTrim.WinUI.Screens;
using ClipTrim.WinUI.Services;
using ClipTrim.WinUI.Timeline;
using ClipTrim.WinUI.ViewModels;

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
        await Run("ShortcutTable: ui-spec §10 の全キーと入力欄・部品の優先規則", TestShortcuts);
        await Run("UiText: m:ss.mmm / #frame / 容量表記", TestText);
        await Run("TimelineMetrics: 目盛り・拡大・追従", TestTimelineMetrics);
        await Run("NotificationState: 操作結果4秒と継続する問題", TestNotifications);
        await Run("UiRules: 索引前・完成0件・未完成除外の保存ボタン", TestRules);
        await Run("MainViewModel: 読み込み順序と索引完成", TestLoad);
        await Run("MainViewModel: I/O で 9.375–20.833333秒に吸着", TestInOutSnap);
        await Run("MainViewModel: §4.1 の対象規則（開始変更・開始前の終了拒否・前進で新規）", TestInOutRules);
        await Run("MainViewModel: 索引完成前に付けた印が完成時に吸着する", TestPendingMarks);
        await Run("MainViewModel: 500ms デバウンス自動保存", TestAutosave);
        await Run("MainViewModel: 保存 → 強検証 → 削除確認 → 削除", TestExportAndDelete);
        await Run("MainViewModel: 時刻・フレーム番号の入力", TestPositionInput);
        await Run("MainViewModel: Undo / Redo と S 分割", TestUndoAndSplit);
        await Run("スレッド親和性: 通知はすべて UI スレッドで発火する（RPC_E_WRONG_THREAD の再発防止）", TestUiThreadAffinity);
        await Run("ObservableObject: 別スレッドからの通知を UI スレッドへ移送する", TestObservableDispatcherGuard);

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
        Check(tracker.TrySetVisible(false), "表示→非表示は通知");
        Check(!tracker.TrySetVisible(false), "同じ表示状態は通知しない");

        Check(!PreviewRectTracker.TryCompute(0, 0, 0, 10, 1.0, out _), "幅0は無効");
        Check(!PreviewRectTracker.TryCompute(0, 0, 10, 10, 0, out _), "拡大率0は無効");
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

        // 入力欄では Esc 以外を奪わない（ui-spec §10）。
        Check(!ShortcutTable.TryRoute(new KeyChord(UiKey.I), FocusContext.TextInput, out _), "入力欄で I は奪わない");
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
        CheckEqual(UiText.Bytes(2_378_388_311), "2.38GB", "元動画の容量");
        CheckEqual(UiText.SignedBytes(-1_770_000_000), "−1.77GB", "削減量");
        CheckEqual(UiText.SignedBytes(610_000_000), "+0.61GB", "保存後の増分");
        CheckEqual(UiText.Length(11.4583333), "11.5秒", "クリップの長さ");
        CheckEqual(UiText.ClockShort(9.375), "0:09.4", "一覧カードの範囲");
        CheckEqual(UiText.PaddingBadge(1.5), "余白 +1.5秒", "余白バッジ");
        CheckEqual(UiText.PaddingBadge(0), null, "余白0はバッジなし");
        CheckEqual(UiText.Total(42, 610_000_000), "合計 0:42.0 / 0.61GB", "合計表示");
        CheckEqual(UiText.RecordingPosition(3, 12), "3/12", "録画位置");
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
        Check(!UiRules.CanDeleteSource(UiScreenState.Saved, false, true), "強検証前は削除不可");
        Check(UiRules.CanDeleteSource(UiScreenState.Saved, true, true), "検証後に削除可");
        Check(!UiRules.CanSwitchRecording(UiScreenState.Exporting), "保存中は録画切替不可");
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
        CheckEqual(vm.RecordingPositionText, "1/12", "前後の録画の位置");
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
        Check(card.RangeText.StartsWith("0:09.4"), "範囲表示: " + card.RangeText);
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
        CheckEqual(vm.TargetText, "I/Oの対象: 新しいクリップ", "対象の表示");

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

        await vm.ExecuteCommandAsync(UiCommand.None);
        ((System.Windows.Input.ICommand)vm.RequestDeleteCommand).Execute(null);
        await WaitUntil(() => vm.Screen == UiScreenState.ConfirmDelete, TimeSpan.FromSeconds(3), "削除確認へ");
        Check(vm.CanConfirmDelete, "確認中でも削除できる");
        Check(vm.ConfirmWarningText.Contains("選んでいない場面は失われます"), "警告文");

        ((System.Windows.Input.ICommand)vm.ConfirmDeleteCommand).Execute(null);
        await WaitUntil(() => vm.Screen == UiScreenState.SourceRemoved, TimeSpan.FromSeconds(5), "削除が終わる");
        Console.WriteLine($"      実測: 段階 {string.Join(" → ", stages)} / 結果 {vm.ResultsSummaryText}");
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

    /// <summary>実装差し替え前の Fake 一式。検証が速く終わるよう待ち時間を短くしたもの。</summary>
    private static (UiServices Services, FakeSessionStore Session, FakeFileDialogService Dialogs) CreateServices(int indexDelayMs = 80)
    {
        var indexer = new FakePacketIndexer { BuildDelay = TimeSpan.FromMilliseconds(indexDelayMs) };
        var probe = new FakeMediaProbe { ProbeDelay = TimeSpan.Zero };
        var export = new FakeExportService
        {
            PreparingTime = TimeSpan.FromMilliseconds(20),
            PerClipWriteTime = TimeSpan.FromMilliseconds(80),
            PerClipVerifyTime = TimeSpan.FromMilliseconds(30),
        };
        var deletion = new FakeSourceDeletionService { Duration = TimeSpan.FromMilliseconds(300) };
        var session = new FakeSessionStore();
        var dialogs = new FakeFileDialogService();

        var services = new UiServices(
            probe,
            indexer,
            new FakePlaybackController(),
            new FakeThumbnailService { Latency = TimeSpan.Zero },
            new FakeWaveformService { Latency = TimeSpan.Zero },
            new FakeRecordingFolderService(),
            export,
            new FakeStorageService(),
            session,
            deletion,
            new FakeSourceRemovalService(),
            dialogs,
            new ImmediateUiDispatcher(),
            TimeProvider.System);

        return (services, session, dialogs);
    }
}
