using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.UI;

namespace Fernlight.App.Controls;

/// <summary>Changes the saved subtitle style. A running player picks it up when the panel closes.</summary>
public sealed partial class SubtitleStylePanel : UserControl
{
    private static readonly (string Name, string Family)[] Fonts =
        [("Default", ""), ("Sans serif", "Segoe UI"), ("Serif", "Georgia"), ("Monospace", "Consolas"), ("Verdana", "Verdana"), ("Trebuchet", "Trebuchet MS")];

    private static readonly (string Name, int Color)[] Colors =
        [("White", 0xFFFFFF), ("Yellow", 0xFFD700), ("Cyan", 0x00E5FF), ("Green", 0x00FF88), ("Orange", 0xF97316), ("Red", 0xFF5C5C), ("Blue", 0x3B82F6), ("Black", 0x000000)];

    private bool _showing;

    public SubtitleStylePanel()
    {
        InitializeComponent();
        _showing = true;
        FontChoice.ItemsSource = Items.From(Fonts.Select(f => f.Name));
        _showing = false;
        Show();
    }

    private static SubtitleStyle Current => App.Services.Settings.Current.Subtitles;

    private void Change(Func<SubtitleStyle, SubtitleStyle> change)
    {
        if (_showing) return;
        App.Services.Settings.Update(s => s with { Subtitles = change(s.Subtitles) });
        Show();
    }

    private void Show()
    {
        var style = Current;
        _showing = true;
        Size.Value = style.SizePercent;
        FontChoice.SelectedIndex = Math.Max(0, Array.FindIndex(Fonts, f => f.Family == style.Font));
        Bold.IsChecked = style.Bold;
        Outline.Value = style.OutlinePercent;
        Backing.Value = style.BackgroundPercent;
        Corners.Value = style.CornerPercent;
        Corners.IsEnabled = style.BackgroundPercent > 0;
        DropShadow.IsChecked = style.Shadow;
        Raise.Value = style.Raise;
        Opaque.Value = style.OpacityPercent;
        ShadowStrength.Value = style.ShadowPercent;
        ShadowStrength.IsEnabled = style.Shadow;
        NoSounds.IsChecked = style.HideDescriptions;
        FillColors(TextColors, style.Color, color => Change(s => s with { Color = color }));
        FillColors(OutlineColors, style.OutlineColor, color => Change(s => s with { OutlineColor = color }));
        FillColors(BackColors, style.BackgroundColor, color => Change(s => s with { BackgroundColor = color }));
        _showing = false;

        // The outline and shadow cannot be previewed with ordinary text.
        Preview.FontSize = Math.Min(40, 18 * style.SizePercent / 100.0);
        Preview.FontFamily = new FontFamily(style.Font.Length > 0 ? style.Font : "Arial");
        Preview.FontWeight = style.Bold ? FontWeights.Bold : FontWeights.Normal;
        Preview.Foreground = Brush(style.Color, style.OpacityPercent / 100.0);
        PreviewBack.Background = Brush(style.BackgroundColor, style.BackgroundPercent / 100.0);
        PreviewBack.CornerRadius = new CornerRadius(Preview.FontSize * style.CornerPercent / 100);
    }

    private static SolidColorBrush Brush(int color, double opacity = 1) =>
        new(Color.FromArgb((byte)(opacity * 255), (byte)(color >> 16), (byte)(color >> 8), (byte)color));

    private static void FillColors(StackPanel panel, int selected, Action<int> choose)
    {
        if (panel.Children.Count == 0)
        {
            foreach (var (name, color) in Colors)
            {
                var button = new Button
                {
                    Style = (Style)Application.Current.Resources["BareButton"],
                    Tag = color,
                    Content = new Ellipse { Width = 26, Height = 26, Fill = Brush(color) },
                };
                AutomationProperties.SetName(button, name);
                ToolTipService.SetToolTip(button, name);
                button.Click += (_, _) => choose(color);
                panel.Children.Add(button);
            }
        }
        foreach (var button in panel.Children.OfType<Button>())
        {
            var chosen = (int)button.Tag == selected;
            var dot = (Ellipse)button.Content;
            dot.Stroke = (Brush)Application.Current.Resources[chosen ? "AccentFillColorDefaultBrush" : "ControlStrongStrokeColorDefaultBrush"];
            dot.StrokeThickness = chosen ? 4 : 1;
        }
    }

    private void Slider_Changed(object sender, RangeBaseValueChangedEventArgs e)
    {
        // Fires while the panel is still being built.
        if (Raise is null || Corners is null || Opaque is null || ShadowStrength is null || Backing is null || Outline is null) return;
        var value = (int)e.NewValue;
        Change(s => ReferenceEquals(sender, Size) ? s with { SizePercent = value }
            : ReferenceEquals(sender, Outline) ? s with { OutlinePercent = value }
            : ReferenceEquals(sender, Backing) ? s with { BackgroundPercent = value }
            : ReferenceEquals(sender, Opaque) ? s with { OpacityPercent = value }
            : ReferenceEquals(sender, ShadowStrength) ? s with { ShadowPercent = value }
            : ReferenceEquals(sender, Corners) ? s with { CornerPercent = value }
            : s with { Raise = value });
    }

    private void Font_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (FontChoice.SelectedIndex is >= 0 and var index) Change(s => s with { Font = Fonts[index].Family });
    }

    private void Check_Click(object sender, RoutedEventArgs e) =>
        Change(s => s with { Bold = Bold.IsChecked == true, Shadow = DropShadow.IsChecked == true, HideDescriptions = NoSounds.IsChecked == true });

    private void Reset_Click(object sender, RoutedEventArgs e) => Change(_ => new SubtitleStyle());
}
