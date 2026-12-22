using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Fernlight.App.Controls;

/// <summary>Moves subtitles or sound in steps of a tenth of a second.</summary>
public sealed partial class DelayBox : UserControl
{
    private const int StepMs = 100, LimitMs = 60_000;

    public DelayBox()
    {
        InitializeComponent();
        Set(0);
    }

    public int Milliseconds { get; private set; }

    public event Action? Changed;

    private void Set(int milliseconds)
    {
        Milliseconds = Math.Clamp(milliseconds, -LimitMs, LimitMs);
        Amount.Content = $"{Milliseconds / 1000.0:+0.0;−0.0;0.0} s";
        Changed?.Invoke();
    }

    private void Earlier_Click(object sender, RoutedEventArgs e) => Set(Milliseconds - StepMs);
    private void Later_Click(object sender, RoutedEventArgs e) => Set(Milliseconds + StepMs);
    private void Reset_Click(object sender, RoutedEventArgs e) => Set(0);
}
