using System.Collections.ObjectModel;
using Fernlight.App.Controls;
using Fernlight.Core;
using WinRT;

[assembly: GeneratedWinRTExposedExternalType(typeof(List<object>))]
[assembly: GeneratedWinRTExposedExternalType(typeof(ObservableCollection<RowModel>))]
[assembly: GeneratedWinRTExposedExternalType(typeof(ObservableCollection<MediaItem>))]
[assembly: GeneratedWinRTExposedExternalType(typeof(ObservableCollection<SourceRow>))]
[assembly: GeneratedWinRTExposedExternalType(typeof(ObservableCollection<YouTubeItem>))]

namespace Fernlight.App.Services;

/// <summary>Lists that WinUI can show in native code.</summary>
/// <remarks>
/// WinUI is not written in .NET, so the build has to prepare every kind of list it will be given. Only the kinds named
/// above are sure to be. Any other, such as an array or what a collection expression makes, can crash the app.
/// </remarks>
internal static class Items
{
    /// <summary>What to set as an ItemsSource.</summary>
    public static List<object> From(IEnumerable<object> items) => [.. items];
}
