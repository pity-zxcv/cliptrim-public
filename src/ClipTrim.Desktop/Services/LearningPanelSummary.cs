using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Learning;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 自動化レベルの上限としきい値（設定から読む。docs/auto-cut-learning-plan.md §5.7）。
/// </summary>
/// <param name="Cap">上限レベル。「提案まで」に固定できる。</param>
/// <param name="Thresholds">しきい値。既定は計画書 §5.7 の表。</param>
public sealed record AutomationLevelSettings(AutomationLevel Cap, AutomationThresholds Thresholds)
{
    /// <summary>設定が無いときの値（上限なし・既定のしきい値）。</summary>
    public static AutomationLevelSettings Default { get; } = new(AutomationLevel.Queue, AutomationThresholds.Default);
}

/// <summary>自動化レベルの設定を読む先（学習パネルの上限選択と判定に使う）。</summary>
public interface IAutomationLevelSettings
{
    /// <summary>現在の設定。</summary>
    AutomationLevelSettings Current { get; }
}

/// <summary>
/// <see cref="IAutomationLevelStore"/>（<c>settings.json</c>）を自動化レベルの設定として読む。
/// </summary>
/// <remarks>
/// <para>
/// 設定の保存は <c>AppSettingsStore.SaveAsync</c> がまとめて行う（学習専用の保存は作らない）。
/// </para>
/// <para>
/// 読み（<see cref="IAutomationLevelSettings"/>）だけでなく、上限の変更（<see cref="IAutomationLevelStore"/>）
/// も同じ値を指すようにしてある。どちらの型で受け取っても同じ設定を読み書きできる。
/// </para>
/// </remarks>
public sealed class AppSettingsAutomationLevels : IAutomationLevelSettings, IAutomationLevelStore
{
    private readonly IAutomationLevelStore _settings;

    public AppSettingsAutomationLevels(IAutomationLevelStore settings)
    {
        _settings = settings ?? throw new ArgumentNullException(nameof(settings));
    }

    /// <inheritdoc />
    public AutomationLevelSettings Current => new(_settings.Cap, _settings.Thresholds.Normalized());

    /// <inheritdoc />
    public AutomationLevel Cap => _settings.Cap;

    /// <inheritdoc />
    public AutomationThresholds Thresholds => _settings.Thresholds;

    /// <inheritdoc />
    public void SetCap(AutomationLevel cap) => _settings.SetCap(cap);

    /// <inheritdoc />
    public void SetThresholds(AutomationThresholds? thresholds) => _settings.SetThresholds(thresholds);

    /// <inheritdoc />
    public Task SaveAsync(CancellationToken cancellationToken = default) => _settings.SaveAsync(cancellationToken);
}
