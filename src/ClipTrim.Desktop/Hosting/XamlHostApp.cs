using System.Reflection;
using ClipTrim.Desktop.Interop;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Markup;
using Microsoft.UI.Xaml.XamlTypeInfo;

namespace ClipTrim.Desktop.Hosting;

/// <summary>
/// XAML Island ホスト用の Application。WindowsXamlManager とメタデータプロバイダを登録する（technical-spec §2）。
/// </summary>
internal sealed class XamlHostApp : Application, IXamlMetadataProvider
{
    private readonly WindowsXamlManager _windowsXamlManager;
    private readonly List<IXamlMetadataProvider> _providers = new();

    public XamlHostApp()
    {
        AddProvider(new XamlControlsXamlMetaDataProvider());
        _windowsXamlManager = WindowsXamlManager.InitializeForCurrentThread();
        try
        {
            Resources.MergedDictionaries.Add(new XamlControlsResources());
            // アプリ独自のトークンはアプリ Resources に置く（ClipCard など単独で生成する
            // コントロールも親の Resources ではなくアプリの Resources を見るため）。
            ClipTrim.WinUI.Themes.ClipTrimTheme.EnsureRegistered(this);
            Log.Write("theme: ClipTrimTheme registered at application level");
        }
        catch (Exception ex)
        {
            // リソース辞書は OnLaunched でも登録する。ここでの失敗は致命的ではない。
            Log.WriteException("theme: 登録に失敗", ex);
        }
    }

    public void AddProvider(IXamlMetadataProvider provider) => _providers.Add(provider);

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        if (Resources.MergedDictionaries.Count == 0)
        {
            Resources.MergedDictionaries.Add(new XamlControlsResources());
        }
    }

    IXamlType? IXamlMetadataProvider.GetXamlType(string fullName)
    {
        foreach (var provider in _providers)
        {
            var type = provider.GetXamlType(fullName);
            if (type is not null) return type;
        }
        return null;
    }

    IXamlType? IXamlMetadataProvider.GetXamlType(Type type)
    {
        foreach (var provider in _providers)
        {
            var xamlType = provider.GetXamlType(type);
            if (xamlType is not null) return xamlType;
        }
        return null;
    }

    XmlnsDefinition[] IXamlMetadataProvider.GetXmlnsDefinitions()
    {
        var definitions = new List<XmlnsDefinition>();
        foreach (var provider in _providers)
        {
            definitions.AddRange(provider.GetXmlnsDefinitions());
        }
        return definitions.ToArray();
    }
}

/// <summary>
/// WinUI クラスライブラリが生成する XamlMetaDataProvider を名前で探す。
/// ライブラリ側の XAML が無い段階でも起動できるようにするため、存在しない場合は null を返す。
/// </summary>
internal static class XamlMetadataProviderLocator
{
    public static IXamlMetadataProvider? TryCreateFor(string assemblyPath)
    {
        try
        {
            var assemblyName = AssemblyName.GetAssemblyName(assemblyPath);
            var assembly = AppDomain.CurrentDomain.GetAssemblies()
                .FirstOrDefault(a => string.Equals(a.GetName().Name, assemblyName.Name, StringComparison.OrdinalIgnoreCase));
            if (assembly is null)
            {
                assembly = Assembly.Load(assemblyName);
            }

            var providerType = assembly.GetTypes().FirstOrDefault(t =>
                typeof(IXamlMetadataProvider).IsAssignableFrom(t)
                && t is { IsAbstract: false, IsInterface: false }
                && t.Name.Contains("XamlMetaDataProvider", StringComparison.Ordinal));
            return providerType is null ? null : (IXamlMetadataProvider?)Activator.CreateInstance(providerType);
        }
        catch (Exception)
        {
            return null;
        }
    }
}