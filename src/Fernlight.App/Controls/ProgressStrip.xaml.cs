using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Xaml.Controls;

namespace Fernlight.App.Controls;

/// <summary>How far along something is, across the lower edge of its picture.</summary>
public sealed partial class ProgressStrip : UserControl
{
    public ProgressStrip() => InitializeComponent();

    /// <param name="width">Of the picture.</param>
    public void Show(ProgressEntry entry, double width)
    {
        EpisodeText.Text = entry.Number is null ? "" : $"S{entry.Season ?? 1} E{entry.Number}";
        LeftText.Text = Ui.IsNext(entry) ? "Up next" : Ui.Left(entry);
        Track.Visibility = Ui.When(entry.Fraction > 0);
        Watched.Width = Math.Max(Watched.MinWidth, (width - Area.Padding.Left - Area.Padding.Right) * entry.Fraction);
    }
}
