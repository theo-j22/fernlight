using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Fernlight.App.Controls;
using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Input;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Windows.Foundation;
using Windows.Graphics;

namespace Fernlight.App;

/// <summary>The window a video plays in. It keeps the shape of the video, so the picture reaches every edge.</summary>
/// <remarks>
/// The mini player and picture in picture are this same window made small, because a video cannot move to another
/// window without starting again.
/// </remarks>
public sealed partial class PlayerWindow : Window
{
    private const int MinimumWidth = 640, MinimumHeight = 340, MinimumSmallWidth = 256, Gap = 24;

    private readonly MainWindow _app;
    private readonly PlayerView _view;
    private readonly OverlappedPresenter _frame = OverlappedPresenter.Create();
    private readonly nint _handle;
    private double _shape = 16.0 / 9;
    private RectInt32 _before;
    private bool _wasMaximized, _shapeWaits, _closed;

    public PlayerRequest Request { get; }

    public PlayerWindow(MainWindow app, PlayerRequest request)
    {
        (_app, Request) = (app, request);
        _handle = WinRT.Interop.WindowNative.GetWindowHandle(this);
        Title = $"{request.Target.Title} - Fernlight";
        AppWindow.SetPresenter(_frame);
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "Fernlight.ico"));
        ExtendsContentIntoTitleBar = true;
        AppWindow.TitleBar.PreferredHeightOption = TitleBarHeightOption.Tall;
        ColorButtons();

        Content = _view = new PlayerView(this, request);
        _view.DragAreaMoved += SetCaption;
        _view.ControlsShown += ShowButtons;
        HandPointer.Attach(_view);
        MouseKeys.Attach(_view, _view.GoBack);
        WatchSizing();

        // On the screen the app is on, as large as last time.
        var area = Area(_app.AppWindow);
        var width = App.Services.Settings.Current.PlayerWidth is >= MinimumWidth and var last ? (int)(last * Scale) : area.Width * 7 / 10;
        width = Math.Min(width, area.Width);
        MoveTo(WindowShape.Around(new Box(area.Left + (area.Width - width) / 2, area.Top, area.Left + (area.Width + width) / 2, area.Bottom), area, _shape, Edge, SmallestWidth));

        AppWindow.Changed += AppWindow_Changed;
        Closed += (_, _) =>
        {
            _closed = true;
            ScreenRate.Restore();
            // An upright video says nothing about the width that suits others.
            if (_shape >= 1 && _view.Mode == PlayerMode.Full && !IsFullScreen && _frame.State == OverlappedPresenterState.Restored) SaveWidth();
            _view.Leave();
        };
        _view.Mode = PlayerMode.Full;
        _view.Loaded += (_, _) => _view.Focus(FocusState.Programmatic);
    }

    /// <summary>Appears where another player window is and closes that one.</summary>
    public void TakeOver(PlayerWindow before)
    {
        var (mode, fullScreen, place) = (before._view.Mode, before.IsFullScreen, before.Place);
        if (mode == PlayerMode.Full && !fullScreen) MoveTo(place);
        // The mini player and picture in picture must not take the keyboard from what the user is doing.
        if (mode == PlayerMode.Full) Activate();
        else AppWindow.Show(activateWindow: false);
        SetFullScreen(fullScreen);
        SetMode(mode);
        before.Close();
    }

    /// <summary>Raised when the window shrinks and the user goes back to the app.</summary>
    public event Action? Left;

    public bool IsFullScreen => AppWindow.Presenter.Kind == AppWindowPresenterKind.FullScreen;

    private double Scale => GetDpiForWindow(_handle) / 96.0;

    /// <summary>Makes an upright video as tall as others are wide.</summary>
    private double Narrow => Math.Min(1, _shape);

    /// <summary>Leaves room for the controls, whatever the shape.</summary>
    private int SmallestWidth
    {
        get
        {
            var width = _view.Mode != PlayerMode.Full ? MinimumSmallWidth * Narrow
                : _shape < 1 ? MinimumWidth * _shape
                : Math.Max(MinimumWidth, MinimumHeight * _shape);
            return (int)(width * Scale);
        }
    }

    /// <summary>The part of the window around its contents. Most of it is the invisible border for resizing.</summary>
    private (int Width, int Height) Edge =>
        (AppWindow.Size.Width - AppWindow.ClientSize.Width, AppWindow.Size.Height - AppWindow.ClientSize.Height);

    public void SetFullScreen(bool fullScreen)
    {
        if (fullScreen == IsFullScreen) return;
        if (fullScreen) AppWindow.SetPresenter(AppWindowPresenterKind.FullScreen);
        else
        {
            ScreenRate.Restore();
            AppWindow.SetPresenter(_frame);
            FitShape();
        }
    }

    /// <summary>Called once the video is open, and again if its shape changes.</summary>
    public void SetShape(double shape)
    {
        if (_closed || shape is < 0.2 or > 5 || Math.Abs(shape - _shape) < 0.005) return;
        _shape = shape;
        _shapeWaits = true;
        FitShape();
    }

    /// <summary>A maximised or full screen window gets its shape when it goes back to its ordinary size.</summary>
    private void FitShape()
    {
        if (!_shapeWaits || IsFullScreen || _frame.State != OverlappedPresenterState.Restored) return;
        _shapeWaits = false;
        if (_view.Mode == PlayerMode.Mini) Dock();
        else MoveTo(WindowShape.Around(Place, Area(AppWindow), _shape, Edge, SmallestWidth));
    }

    public void SetMode(PlayerMode mode)
    {
        if (_closed || mode == _view.Mode) return;
        if (_view.Mode == PlayerMode.Full)
        {
            SetFullScreen(false);
            _wasMaximized = _frame.State == OverlappedPresenterState.Maximized;
            if (_wasMaximized) _frame.Restore();
            _before = new RectInt32(AppWindow.Position.X, AppWindow.Position.Y, AppWindow.Size.Width, AppWindow.Size.Height);
        }

        var full = mode == PlayerMode.Full;
        _view.Mode = mode;
        _frame.IsMaximizable = _frame.IsMinimizable = full;
        _frame.IsAlwaysOnTop = mode == PlayerMode.PictureInPicture;
        // The small windows have their own buttons. The mini player belongs to the app: above it, and minimised with it.
        AppWindow.TitleBar.PreferredHeightOption = full ? TitleBarHeightOption.Tall : TitleBarHeightOption.Collapsed;
        AppWindow.IsShownInSwitchers = mode != PlayerMode.Mini;
        SetWindowLongPtr(_handle, OwnerIndex, mode == PlayerMode.Mini ? WinRT.Interop.WindowNative.GetWindowHandle(_app) : 0);

        switch (mode)
        {
            case PlayerMode.Full:
                AppWindow.MoveAndResize(_before);
                _shapeWaits = true;
                FitShape();
                if (_wasMaximized) _frame.Maximize();
                _view.Focus(FocusState.Programmatic);
                break;
            case PlayerMode.PictureInPicture:
                MoveTo(WindowShape.Corner(Area(AppWindow), (int)(480 * Narrow * Scale), (int)(16 * Scale), _shape, Edge));
                break;
            case PlayerMode.Mini:
                _app.ComeForward();
                Dock();
                break;
        }
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, SetCaption);
        if (!full) Left?.Invoke();
    }

    /// <summary>Keeps the mini player in the corner of the app when that moves or changes size.</summary>
    public void Dock()
    {
        if (_closed || _view.Mode != PlayerMode.Mini || _app.AppWindow.Size.Width < 100) return;
        var (at, size, edge) = (_app.AppWindow.Position, _app.AppWindow.Size, (_app.AppWindow.Size.Width - _app.AppWindow.ClientSize.Width) / 2);
        var app = new Box(at.X + edge, at.Y, at.X + size.Width - edge, at.Y + size.Height - edge);
        // An earlier version could store 0.
        var width = App.Services.Settings.Current.MiniWidth is > 0 and var last ? last : new AppSettings().MiniWidth;
        MoveTo(WindowShape.Corner(app, (int)(width * Narrow * Scale), (int)(Gap * Scale), _shape, Edge));
    }

    private Box Place => new(AppWindow.Position.X, AppWindow.Position.Y,
        AppWindow.Position.X + AppWindow.Size.Width, AppWindow.Position.Y + AppWindow.Size.Height);

    private static Box Area(AppWindow window)
    {
        var area = DisplayArea.GetFromWindowId(window.Id, DisplayAreaFallback.Nearest).WorkArea;
        return new Box(area.X, area.Y, area.X + area.Width, area.Y + area.Height);
    }

    private void MoveTo(Box box) => AppWindow.MoveAndResize(new RectInt32(box.Left, box.Top, box.Width, box.Height));

    private void SaveWidth()
    {
        var width = (int)Math.Round(AppWindow.Size.Width / Scale);
        App.Services.Settings.Update(s => s with { PlayerWidth = width });
    }

    private void AppWindow_Changed(AppWindow sender, AppWindowChangedEventArgs args)
    {
        if (args.DidSizeChange || args.DidPresenterChange) FitShape();
    }

    /// <summary>Windows' own buttons come and go with the controls. Windows ignores transparency in their colour.</summary>
    private void ShowButtons(bool show)
    {
        if (_closed || _view.Mode != PlayerMode.Full) return;
        AppWindow.TitleBar.PreferredHeightOption = show ? TitleBarHeightOption.Tall : TitleBarHeightOption.Collapsed;
        if (show) DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, SetCaption);
    }

    private void ColorButtons()
    {
        var bar = AppWindow.TitleBar;
        bar.ButtonBackgroundColor = bar.ButtonInactiveBackgroundColor = Colors.Transparent;
        bar.ButtonForegroundColor = Colors.White;
        bar.ButtonHoverForegroundColor = bar.ButtonPressedForegroundColor = Colors.White;
        bar.ButtonInactiveForegroundColor = Colors.LightGray;
        bar.ButtonHoverBackgroundColor = Windows.UI.Color.FromArgb(0x33, 255, 255, 255);
        bar.ButtonPressedBackgroundColor = Windows.UI.Color.FromArgb(0x22, 255, 255, 255);
    }

    /// <summary>Tells Windows which part of the window moves it. The mini player stays in its corner.</summary>
    private void SetCaption()
    {
        if (_closed) return;
        var area = _view.DragArea;
        SetTitleBar(area);
        var input = InputNonClientPointerSource.GetForWindowId(AppWindow.Id);
        if (_view.Mode == PlayerMode.Mini)
        {
            input.ClearRegionRects(NonClientRegionKind.Caption);
            return;
        }
        if (area.XamlRoot is null || area.ActualWidth <= 0) return;
        var (place, scale) = (area.TransformToVisual(null).TransformBounds(new Rect(0, 0, area.ActualWidth, area.ActualHeight)), area.XamlRoot.RasterizationScale);
        // The window's own buttons have to stay outside, or they stop working.
        var left = (int)(place.X * scale);
        var right = Math.Min((int)(place.Right * scale), AppWindow.ClientSize.Width - AppWindow.TitleBar.RightInset);
        if (right > left) input.SetRegionRects(NonClientRegionKind.Caption, [new RectInt32(left, (int)(place.Y * scale), right - left, (int)(place.Height * scale))]);
    }

    // Windows asks about every step while the user drags an edge, which is the only way to keep a shape without flicker.

    private const uint Sizing = 0x0214, SizingEnded = 0x0232, Destroyed = 0x0082;
    private const int OwnerIndex = -8;

    private unsafe void WatchSizing() =>
        SetWindowSubclass(_handle, &Window_Message, 1, GCHandle.ToIntPtr(GCHandle.Alloc(this)));

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static unsafe nint Window_Message(nint handle, uint message, nint wParam, nint lParam, nuint id, nint data)
    {
        var self = GCHandle.FromIntPtr(data);
        try
        {
            if (self.Target is PlayerWindow { _closed: false } window)
            {
                if (message == Sizing)
                {
                    *(Box*)lParam = WindowShape.Drag(*(Box*)lParam, (int)wParam, window._shape, window.Edge, window.SmallestWidth, Area(window.AppWindow));
                    return 1;
                }
                if (message == SizingEnded && window._view.Mode == PlayerMode.Mini) window.MiniResized();
            }
        }
        catch (Exception error) { Log.Write(error); } // Nothing may escape into Windows.
        if (message == Destroyed)
        {
            RemoveWindowSubclass(handle, &Window_Message, id);
            self.Free();
        }
        return DefSubclassProc(handle, message, wParam, lParam);
    }

    private void MiniResized()
    {
        var width = (int)Math.Round(AppWindow.ClientSize.Width / Scale / Narrow);
        App.Services.Settings.Update(s => s with { MiniWidth = width });
        Dock();
    }

    [LibraryImport("comctl32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static unsafe partial bool SetWindowSubclass(nint handle, delegate* unmanaged[Stdcall]<nint, uint, nint, nint, nuint, nint, nint> procedure, nuint id, nint data);

    [LibraryImport("comctl32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static unsafe partial bool RemoveWindowSubclass(nint handle, delegate* unmanaged[Stdcall]<nint, uint, nint, nint, nuint, nint, nint> procedure, nuint id);

    [LibraryImport("comctl32.dll")]
    private static partial nint DefSubclassProc(nint handle, uint message, nint wParam, nint lParam);

    [LibraryImport("user32.dll", EntryPoint = "SetWindowLongPtrW")]
    private static partial nint SetWindowLongPtr(nint handle, int index, nint value);

    [LibraryImport("user32.dll")]
    private static partial uint GetDpiForWindow(nint handle);
}
