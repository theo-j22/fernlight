using System.Runtime.InteropServices;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using WinRT;

namespace Fernlight.App.Playback;

/// <summary>The part of the window that a video engine draws on.</summary>
public sealed partial class VideoSurface : Grid
{
    private static readonly Guid PanelNative = new("63aad0b8-7c24-40ff-85a8-640d944cc325");

    private readonly SwapChainPanel _panel = new();
    private nint _swapChain;

    public VideoSurface()
    {
        Children.Add(_panel);
        _panel.SizeChanged += (_, _) => Update();
        _panel.CompositionScaleChanged += (_, _) => Update();
    }

    /// <summary>Raised when the size in pixels has changed, first when there is one.</summary>
    public event Action? Resized;

    public int PixelWidth { get; private set; }
    public int PixelHeight { get; private set; }

    /// <summary>Shows a swap chain, or nothing for zero. The panel keeps its own reference.</summary>
    public unsafe void Show(nint swapChain)
    {
        if (swapChain == _swapChain) return;
        _swapChain = swapChain;
        Direct3D.Check(Marshal.QueryInterface(((IWinRTObject)_panel).NativeObject.ThisPtr, PanelNative, out var native));
        try { Direct3D.Check(((delegate* unmanaged[Stdcall]<nint, nint, int>)Direct3D.Method(native, 3))(native, swapChain)); }
        finally { Direct3D.Release(native); }
        FitScale();
    }

    private void Update()
    {
        var (width, height) = ((int)(_panel.ActualWidth * _panel.CompositionScaleX), (int)(_panel.ActualHeight * _panel.CompositionScaleY));
        FitScale();
        if (width <= 0 || height <= 0 || (width, height) == (PixelWidth, PixelHeight)) return;
        (PixelWidth, PixelHeight) = (width, height);
        Resized?.Invoke();
    }

    private void FitScale()
    {
        if (_swapChain != 0 && _panel.CompositionScaleX > 0) Direct3D.SetScale(_swapChain, _panel.CompositionScaleX, _panel.CompositionScaleY);
    }
}
