using System.Runtime.InteropServices;
using Fernlight.Core;

namespace Fernlight.App.Services;

/// <summary>Changes the refresh rate of a screen for as long as a video fills it. Windows undoes it if the app ends.</summary>
internal static unsafe partial class ScreenRate
{
    private const uint HasRate = 0x400000, HasSize = 0x180000, HasDepth = 0x40000, Interlaced = 2, WhileRunning = 4;
    private static string? _changed;

    /// <summary>Does nothing if the present rate suits the video, or the screen has no better one.</summary>
    public static void Match(nint window, double framesPerSecond)
    {
        if (_changed is not null) return;
        var screen = new ScreenInfo { Size = (uint)sizeof(ScreenInfo) };
        if (GetMonitorInfo(MonitorFromWindow(window, 2), &screen) == 0) return;
        var name = new string(screen.Name);
        if (Read(name, uint.MaxValue) is not { } present) return;

        List<int> rates = [];
        for (var i = 0u; Read(name, i) is { } mode; i++)
            if ((mode.Width, mode.Height, mode.Depth) == (present.Width, present.Height, present.Depth) && (mode.Flags & Interlaced) == 0) rates.Add((int)mode.Rate);
        if (RefreshRates.Choose(framesPerSecond, (int)present.Rate, rates) is not { } best) return;

        present.Rate = (uint)best;
        present.Fields = HasRate | HasSize | HasDepth;
        if (ChangeDisplaySettings(name, &present, 0, WhileRunning, 0) == 0) _changed = name;
    }

    public static void Restore()
    {
        if (_changed is not { } name) return;
        _changed = null;
        _ = ChangeDisplaySettings(name, null, 0, 0, 0);
    }

    /// <param name="index">The highest number asks for the present one.</param>
    private static ScreenMode? Read(string name, uint index)
    {
        var mode = new ScreenMode { Size = (ushort)sizeof(ScreenMode) };
        return EnumDisplaySettings(name, index, &mode) != 0 ? mode : null;
    }

    /// <summary>A DEVMODEW, which is 220 bytes long.</summary>
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ScreenMode
    {
        public fixed char Name[32];
        public ushort Version, DriverVersion, Size, Extra;
        public uint Fields;
        public int X, Y;
        public uint Turned, Stretched;
        public short Color, Duplex, Resolution, Option, Collate;
        public fixed char Form[32];
        public ushort PerInch;
        public uint Depth, Width, Height, Flags, Rate;
        public fixed uint Others[8];
    }

    /// <summary>A MONITORINFOEXW.</summary>
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ScreenInfo
    {
        public uint Size;
        public Box All, Work;
        public uint Flags;
        public fixed char Name[32];
    }

    [LibraryImport("user32.dll")] private static partial nint MonitorFromWindow(nint window, uint otherwise);
    [LibraryImport("user32.dll", EntryPoint = "GetMonitorInfoW")] private static partial int GetMonitorInfo(nint monitor, ScreenInfo* info);

    [LibraryImport("user32.dll", EntryPoint = "EnumDisplaySettingsW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial int EnumDisplaySettings(string name, uint index, ScreenMode* mode);

    [LibraryImport("user32.dll", EntryPoint = "ChangeDisplaySettingsExW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial int ChangeDisplaySettings(string name, ScreenMode* mode, nint window, uint flags, nint more);
}
