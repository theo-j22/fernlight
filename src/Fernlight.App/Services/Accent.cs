using Microsoft.UI.Xaml;
using Windows.UI;

namespace Fernlight.App.Services;

/// <summary>The colour of buttons, switches and progress. Without a choice it is the one from Windows.</summary>
internal static class Accent
{
    public static readonly IReadOnlyList<(string Name, int Color)> Choices =
        [("Red", 0xD13438), ("Orange", 0xCA5010), ("Green", 0x10893E), ("Teal", 0x038387), ("Blue", 0x0078D4), ("Violet", 0x744DA9), ("Pink", 0xC239B3)];

    /// <summary>WinUI reads these when it creates its brushes, so this has to run before the first window.</summary>
    public static void Apply(ResourceDictionary resources, string name)
    {
        if (Choices.FirstOrDefault(c => c.Name == name) is not { Name: not null } choice) return;
        resources["SystemAccentColor"] = Mix(choice.Color, 0, 0);
        for (var step = 1; step <= 3; step++)
        {
            resources[$"SystemAccentColorLight{step}"] = Mix(choice.Color, 255, step * 0.2);
            resources[$"SystemAccentColorDark{step}"] = Mix(choice.Color, 0, step * 0.2);
        }
    }

    private static Color Mix(int color, int with, double share)
    {
        return Color.FromArgb(255, Part(color >> 16), Part(color >> 8), Part(color));
        byte Part(int value) => (byte)((value & 255) * (1 - share) + with * share);
    }
}
