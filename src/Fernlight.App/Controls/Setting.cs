using Microsoft.UI.Xaml.Controls;

namespace Fernlight.App.Controls;

/// <summary>A setting with its explanation, which the search on the Settings page can find.</summary>
public sealed partial class Setting : StackPanel
{
    public Setting() => Spacing = 8;

    /// <summary>What a user may type to find it.</summary>
    public string Words { get; set; } = "";

    public bool Fits(IEnumerable<string> words) => words.All(w => Words.Contains(w, StringComparison.CurrentCultureIgnoreCase));
}
