using System.Runtime.InteropServices;
using Fernlight.Core;
using Microsoft.Graphics.Display;
using Microsoft.UI;

namespace Fernlight.App.Services;

/// <summary>Knows whether the screen a window is on shows HDR, also after the window moves or Windows is set differently.</summary>
internal sealed partial class HdrWatch : IDisposable
{
    private readonly DisplayInformation? _display;

    public HdrWatch(WindowId window)
    {
        try
        {
            _display = DisplayInformation.CreateForWindowId(window);
            _display.AdvancedColorInfoChanged += Display_Changed;
        }
        catch (COMException error) { Log.Write(error); }
        Read();
    }

    /// <summary>Null while the screen does not show HDR.</summary>
    public HdrScreen? Screen { get; private set; }

    /// <summary>Raised on the thread that made this.</summary>
    public event Action? Changed;

    private void Display_Changed(DisplayInformation sender, object args)
    {
        var before = Screen;
        Read();
        if (Screen != before) Changed?.Invoke();
    }

    private void Read()
    {
        try
        {
            Screen = _display?.GetAdvancedColorInfo() is { CurrentAdvancedColorKind: DisplayAdvancedColorKind.HighDynamicRange } info
                ? new(info.MaxLuminanceInNits, info.SdrWhiteLevelInNits) : null;
        }
        catch (COMException error)
        {
            Log.Write(error);
            Screen = null;
        }
    }

    public void Dispose()
    {
        if (_display is null) return;
        _display.AdvancedColorInfoChanged -= Display_Changed;
        _display.Dispose();
    }
}
