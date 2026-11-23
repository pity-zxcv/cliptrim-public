namespace ClipTrim.Cli;

/// <summary>使い方の誤り。終了コード 1 として扱う。</summary>
internal sealed class CliUsageException : Exception
{
    public CliUsageException(string message)
        : base(message)
    {
    }
}

/// <summary>コマンドライン引数。--key value / --key=value / フラグに対応する。</summary>
internal sealed class CommandLine
{
    private static readonly HashSet<string> ValueOptions = new(StringComparer.Ordinal)
    {
        "source", "out", "range", "name", "verify", "plan", "plan-out", "data-dir", "level",
    };

    private static readonly HashSet<string> FlagOptions = new(StringComparer.Ordinal)
    {
        "no-sha256", "sha256", "include-priming", "help", "force",
    };

    private readonly Dictionary<string, List<string>> _values = new(StringComparer.Ordinal);
    private readonly HashSet<string> _flags = new(StringComparer.Ordinal);

    private CommandLine(IReadOnlyList<string> positionals)
    {
        Positionals = positionals;
    }

    public IReadOnlyList<string> Positionals { get; }

    public static CommandLine Parse(IEnumerable<string> arguments)
    {
        var positionals = new List<string>();
        var values = new Dictionary<string, List<string>>(StringComparer.Ordinal);
        var flags = new HashSet<string>(StringComparer.Ordinal);
        string? pendingValueOption = null;

        foreach (var argument in arguments)
        {
            if (pendingValueOption is not null)
            {
                AddValue(values, pendingValueOption, argument);
                pendingValueOption = null;
                continue;
            }

            if (argument == "--")
            {
                continue;
            }

            if (argument.StartsWith("--", StringComparison.Ordinal))
            {
                var body = argument[2..];
                var separator = body.IndexOf('=');
                if (separator >= 0)
                {
                    var name = body[..separator];
                    var value = body[(separator + 1)..];
                    if (!ValueOptions.Contains(name)) throw new CliUsageException($"オプション {name} は値を受け取れません。");
                    AddValue(values, name, value);
                    continue;
                }

                if (ValueOptions.Contains(body))
                {
                    pendingValueOption = body;
                    continue;
                }

                if (FlagOptions.Contains(body))
                {
                    flags.Add(body);
                    continue;
                }

                throw new CliUsageException($"未知のオプションです: {argument}");
            }

            if (argument.StartsWith('-') && argument.Length > 1 && !char.IsDigit(argument[1]) && argument[1] != '.')
            {
                throw new CliUsageException($"未知のオプションです: {argument}");
            }

            positionals.Add(argument);
        }

        if (pendingValueOption is not null)
        {
            throw new CliUsageException($"オプション --{pendingValueOption} の値がありません。");
        }

        var line = new CommandLine(positionals);
        foreach (var pair in values) line._values[pair.Key] = pair.Value;
        foreach (var flag in flags) line._flags.Add(flag);
        return line;
    }

    public string? Value(string name) => _values.TryGetValue(name, out var list) ? list[^1] : null;

    public IReadOnlyList<string> Values(string name) => _values.TryGetValue(name, out var list) ? list : Array.Empty<string>();

    public bool Flag(string name) => _flags.Contains(name);

    private static void AddValue(Dictionary<string, List<string>> values, string name, string value)
    {
        if (!values.TryGetValue(name, out var list))
        {
            list = new List<string>();
            values.Add(name, list);
        }

        list.Add(value);
    }
}
