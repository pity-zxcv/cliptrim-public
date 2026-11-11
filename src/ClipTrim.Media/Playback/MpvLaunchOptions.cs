using System.Globalization;

namespace ClipTrim.Media.Playback;

/// <summary>
/// mpv の起動条件。technical-spec §2 の推奨引数を既定値にしている。
/// </summary>
public sealed record MpvLaunchOptions
{
    /// <summary>mpv の描画先にする子ウィンドウのハンドル。0 のときは --vo=null のヘッドレスになる。</summary>
    public IntPtr VideoWindowHandle { get; init; } = IntPtr.Zero;

    /// <summary>既定のハードウェアデコード方式。</summary>
    public string HwdecMode { get; init; } = "d3d11va";

    /// <summary>
    /// D3D11 アダプター名。null なら D3D11 の既定選択（一般に高性能 GPU）を使う。
    /// 機種名を固定すると、別の GPU を積んだ環境で mpv 自体が起動できなくなる。
    /// </summary>
    public string? D3D11AdapterName { get; init; }

    /// <summary>音声出力を使うか。ヘッドレス検証では false にして --ao=null にする。</summary>
    public bool UseAudioOutput { get; init; } = true;

    /// <summary>mpv.exe の明示パス。未指定なら <see cref="Tools.MediaToolLocator"/> で解決する。</summary>
    public string? ExecutablePath { get; init; }

    /// <summary>プロセス起動と IPC 接続の上限。設計値は 10 秒。</summary>
    public TimeSpan StartupTimeout { get; init; } = TimeSpan.FromSeconds(10);

    /// <summary>IPC の1要求あたりの応答上限。設計提案は 2 秒。</summary>
    public TimeSpan RequestTimeout { get; init; } = TimeSpan.FromSeconds(2);

    /// <summary>終了要求（quit）後に待つ上限。これを超えたら Kill する。</summary>
    public TimeSpan ShutdownTimeout { get; init; } = TimeSpan.FromSeconds(5);

    /// <summary>mpv のログをファイルへ出す場合のパス。起動失敗の原因調査用。</summary>
    public string? LogFilePath { get; init; }

    /// <summary>追加の引数。テストや将来の実験用。</summary>
    public IReadOnlyList<string> AdditionalArguments { get; init; } = Array.Empty<string>();

    /// <summary>画面も音声も使わない検証用の既定値。</summary>
    public static MpvLaunchOptions Headless() => new()
    {
        VideoWindowHandle = IntPtr.Zero,
        UseAudioOutput = false,
    };

    /// <summary>
    /// 起動引数を組み立てる。1要素を1引数として <c>ProcessStartInfo.ArgumentList</c> に渡す前提で、
    /// 空白や日本語を含むパスでも壊れない形にする。
    /// </summary>
    public static IReadOnlyList<string> BuildArguments(MpvLaunchOptions options, string ipcPipePath, IntPtr videoWindowHandle)
    {
        ArgumentNullException.ThrowIfNull(options);
        if (string.IsNullOrWhiteSpace(ipcPipePath)) throw new ArgumentException("IPC パイプのパスが空です", nameof(ipcPipePath));

        var arguments = new List<string>
        {
            "--no-config",
            "--idle=yes",
            "--pause=yes",
            "--osc=no",
            "--input-default-bindings=no",
            // 動画 HWND の上には Lead 作成の透明オーバーレイがあり、クリックはそちらが受ける。
            // mpv 側はウィンドウのキーボード入力も取りに行かない。
            "--input-vo-keyboard=no",
            "--terminal=no",
            "--msg-level=all=warn",
            "--input-ipc-server=" + ipcPipePath,
        };

        if (videoWindowHandle != IntPtr.Zero)
        {
            // --wid は符号なし 32bit として渡す。C# 側の HWND はポインターサイズを維持したまま保持し、
            // ここでだけ 32bit へ切り詰める（負値になる符号拡張を避けるため uint を経由する）。
            var handleValue = unchecked((uint)videoWindowHandle.ToInt64());
            arguments.Add("--wid=" + handleValue.ToString(CultureInfo.InvariantCulture));
            arguments.Add("--vo=gpu");
            arguments.Add("--gpu-api=d3d11");
            arguments.Add("--gpu-context=d3d11");
            arguments.Add("--d3d11-output-mode=window");
            if (!string.IsNullOrWhiteSpace(options.HwdecMode)) arguments.Add("--hwdec=" + options.HwdecMode);
            if (!string.IsNullOrWhiteSpace(options.D3D11AdapterName)) arguments.Add("--d3d11-adapter=" + options.D3D11AdapterName);
        }
        else
        {
            // ウィンドウが無い場合のヘッドレス。IPC の往復だけを検証できる。
            arguments.Add("--vo=null");
            arguments.Add("--hwdec=no");
        }

        if (!options.UseAudioOutput) arguments.Add("--ao=null");
        if (!string.IsNullOrWhiteSpace(options.LogFilePath)) arguments.Add("--log-file=" + options.LogFilePath);
        foreach (var extra in options.AdditionalArguments)
        {
            arguments.Add(extra);
        }

        return arguments;
    }
}

/// <summary>
/// 動画の描画先 HWND を後から渡すための契約。
/// <para>
/// Desktop ホストが Win32 の VideoHost 子ウィンドウを作り、そのハンドルを渡す。
/// 使う順序は「AttachVideoHost → LoadAsync → Play/Seek/Step」。
/// </para>
/// </summary>
public interface IVideoHostAttacher
{
    /// <summary>mpv の描画先を設定する。0 を渡すとヘッドレス（IPC 検証用）に切り替わる。</summary>
    void AttachVideoHost(IntPtr videoHostHandle);

    /// <summary>現在設定されている描画先。0 はヘッドレス。</summary>
    IntPtr VideoHostHandle { get; }
}
