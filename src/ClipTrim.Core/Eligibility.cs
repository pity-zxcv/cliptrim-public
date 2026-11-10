namespace ClipTrim.Core;

public enum EligibilitySeverity
{
    Info = 0,
    Warning = 1,
    Blocking = 2,
}

public sealed record EligibilityIssue(string Code, EligibilitySeverity Severity, string Message);

/// <summary>
/// 入力適格性。拡張子や K フラグだけで受け入れず、ランダムアクセス構造を確認する（technical-spec §5）。
/// </summary>
public sealed record EligibilityResult(bool IsSupported, IReadOnlyList<EligibilityIssue> Issues)
{
    public IEnumerable<EligibilityIssue> Blocking => Issues.Where(i => i.Severity == EligibilitySeverity.Blocking);

    public IEnumerable<EligibilityIssue> Warnings => Issues.Where(i => i.Severity == EligibilitySeverity.Warning);

    public static EligibilityResult Supported(params EligibilityIssue[] issues) => new(true, issues);

    public static EligibilityResult Unsupported(params EligibilityIssue[] issues) =>
        new(false, issues.Append(new EligibilityIssue("unsupported", EligibilitySeverity.Blocking, "対象外")).ToList());
}
