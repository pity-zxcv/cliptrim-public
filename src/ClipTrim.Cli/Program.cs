using System.Text;

namespace ClipTrim.Cli;

/// <summary>
/// cliptrim コマンドライン。人間向けの進捗は stderr、機械向けの結果 JSON は stdout に出す。
/// 終了コード: 0=成功、2=検証失敗、1=実行エラー（ui-spec/technical-spec の検証必須方針に合わせる）。
/// </summary>
internal static class Program
{
    public const int ExitSuccess = 0;
    public const int ExitError = 1;
    public const int ExitVerificationFailed = 2;

    public static async Task<int> Main(string[] args)
    {
        Console.OutputEncoding = new UTF8Encoding(encoderShouldEmitUTF8Identifier: false);
        if (args.Length == 0)
        {
            PrintHelp();
            return ExitError;
        }

        var command = args[0];
        if (command is "-h" or "--help" or "help")
        {
            PrintHelp();
            return ExitSuccess;
        }

        CommandLine line;
        try
        {
            line = CommandLine.Parse(args.Skip(1));
        }
        catch (CliUsageException exception)
        {
            Console.Error.WriteLine("エラー: " + exception.Message);
            return ExitError;
        }

        try
        {
            return command switch
            {
                "probe" => await ProbeCommand.RunAsync(line).ConfigureAwait(false),
                "index" => await IndexCommand.RunAsync(line).ConfigureAwait(false),
                "export" => await ExportCommand.RunAsync(line).ConfigureAwait(false),
                "verify" => await VerifyCommand.RunAsync(line).ConfigureAwait(false),
                "learn" => await LearnCommand.RunAsync(line).ConfigureAwait(false),
                _ => UnknownCommand(command),
            };
        }
        catch (CliUsageException exception)
        {
            Console.Error.WriteLine("エラー: " + exception.Message);
            PrintUsageHint(command);
            return ExitError;
        }
        catch (OperationCanceledException)
        {
            Console.Error.WriteLine("キャンセルされました。");
            return ExitError;
        }
        catch (Exception exception)
        {
            Console.Error.WriteLine("エラー: " + exception.Message);
            return ExitError;
        }
    }

    private static int UnknownCommand(string command)
    {
        Console.Error.WriteLine($"エラー: 未知のコマンドです: {command}");
        PrintHelp();
        return ExitError;
    }

    private static void PrintUsageHint(string command) => Console.Error.WriteLine($"使い方: cliptrim {command} --help");

    private static void PrintHelp()
    {
        Console.Error.WriteLine("ClipTrim CLI — OBS 録画 MP4 から必要な区間だけを無劣化で保存します。");
        Console.Error.WriteLine();
        Console.Error.WriteLine("使い方:");
        Console.Error.WriteLine("  cliptrim probe <元動画> [--no-sha256]");
        Console.Error.WriteLine("      入力の形式・ストリーム・同一性を JSON で表示します。");
        Console.Error.WriteLine("  cliptrim index <元動画> [--sha256]");
        Console.Error.WriteLine("      パケット索引（安全境界・フレーム数・容量）の概要を JSON で表示します。");
        Console.Error.WriteLine("  cliptrim export --source <元動画> --out <保存先> --range <開始秒>-<終了秒> [--range ...]");
        Console.Error.WriteLine("                   [--name <名前> ...] [--verify strong] [--plan-out <plan.json>] [--data-dir <dir>]");
        Console.Error.WriteLine("      区間を1本ずつ無劣化保存し、全パケット照合・時刻・境界復号を検証します。");
        Console.Error.WriteLine("  cliptrim verify <plan.json|出力フォルダー> [--verify strong] [--out <出力フォルダー>]");
        Console.Error.WriteLine("      保存済み出力を再検証します。plan が無いフォルダーは構造検証のみ（合格にしません）。");
        Console.Error.WriteLine("  cliptrim learn status [--data-dir <dir>]");
        Console.Error.WriteLine("      学習例・特徴量・使用量を表示します（人間向けの要約は stderr）。");
        Console.Error.WriteLine("  cliptrim learn import [--data-dir <dir>]");
        Console.Error.WriteLine("      既存のセッションと検証済み receipt から学習例を取り込みます（元動画が必要）。");
        Console.Error.WriteLine("  cliptrim learn eval [--data-dir <dir>]");
        Console.Error.WriteLine("      学習例で交差検証を回し、基準と候補モデルごとの指標を表示します。");
        Console.Error.WriteLine("  cliptrim learn train [--data-dir <dir>] [--force]");
        Console.Error.WriteLine("      学習を実行し、採用されたモデルを保存します（--force で採否を飛ばして保存）。");
        Console.Error.WriteLine("  cliptrim learn suggest <元動画> [--data-dir <dir>]");
        Console.Error.WriteLine("      採用中のモデルで保存範囲の提案を JSON で表示します（モデルが無ければ提案しません）。");
        Console.Error.WriteLine();
        Console.Error.WriteLine("終了コード: 0=成功 / 2=検証失敗 / 1=実行エラー");
    }
}
