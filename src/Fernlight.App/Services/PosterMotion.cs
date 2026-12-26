using Fernlight.App.Controls;
using Fernlight.App.Pages;
using Fernlight.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media.Animation;
using Windows.UI.ViewManagement;

namespace Fernlight.App.Services;

/// <summary>Carries a poster from the card that was clicked to the details page, and back again.</summary>
internal static class PosterMotion
{
    private const string Opening = "poster-opening";
    private const string Returning = "poster-returning";

    private static readonly UISettings Windows = new();
    private static WeakReference<PosterCard>? _opened;
    private static string? _returningKey;
    private static bool _returningKept;

    /// <summary>Follows the Windows setting for animation effects.</summary>
    public static bool Enabled => Windows.AnimationsEnabled;

    public static void Leave(PosterCard card, UIElement art)
    {
        _opened = new(card);
        if (Enabled) ConnectedAnimationService.GetForCurrentView().PrepareToAnimate(Opening, art);
    }

    /// <summary>Returns false if the page was not opened from a card, which then cannot take the poster back.</summary>
    public static bool Arrive(UIElement poster) =>
        ConnectedAnimationService.GetForCurrentView().GetAnimation(Opening)?.TryStart(poster) == true;

    public static void Return(MediaItem item, UIElement poster, Type destination)
    {
        if (!Enabled) return;
        (_returningKey, _returningKept) = (item.Key, destination == typeof(HomePage) || destination == typeof(SearchPage));
        var animation = ConnectedAnimationService.GetForCurrentView().PrepareToAnimate(Returning, poster);
        animation.Configuration = new DirectConnectedAnimationConfiguration();
        _ = GiveUpAsync();
    }

    /// <summary>A poster without a card to land on would hang over the page.</summary>
    private static async Task GiveUpAsync()
    {
        await Task.Delay(400);
        _returningKey = null;
        ConnectedAnimationService.GetForCurrentView().GetAnimation(Returning)?.Cancel();
    }

    /// <summary>Called by each card as it appears. The one that was opened receives the poster.</summary>
    public static void Land(PosterCard card, MediaItem item, UIElement art)
    {
        if (_returningKey != item.Key) return;
        // Home and the search keep their cards, and may show a title in several rows. Other pages make new cards.
        if (_returningKept && !(_opened?.TryGetTarget(out var opened) == true && ReferenceEquals(opened, card))) return;
        _returningKey = null;
        ConnectedAnimationService.GetForCurrentView().GetAnimation(Returning)?.TryStart(art);
    }
}
