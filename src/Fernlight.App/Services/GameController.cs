using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Windows.Gaming.Input;
using VirtualKey = Windows.System.VirtualKey;

namespace Fernlight.App.Services;

/// <summary>Tells the window in front what is pressed on a game controller.</summary>
/// <remarks>Windows has no events for this, so it is asked many times a second, but only while a controller is there.</remarks>
internal static partial class GameController
{
    private static readonly TimeSpan Interval = TimeSpan.FromMilliseconds(40), FirstRepeat = TimeSpan.FromMilliseconds(400), Repeat = TimeSpan.FromMilliseconds(120);
    private const GamepadButtons Directions = GamepadButtons.DPadUp | GamepadButtons.DPadDown | GamepadButtons.DPadLeft | GamepadButtons.DPadRight;
    private const double StickLimit = 0.6;

    private static readonly Dictionary<nint, Action<GamepadButtons>> Windows = [];
    private static DispatcherQueueTimer? _timer;
    private static GamepadButtons _before;
    private static DateTimeOffset _repeatAt;

    /// <param name="pressed">Called with one button at a time. Directions repeat while they are held.</param>
    public static void Attach(Window window, Action<GamepadButtons> pressed)
    {
        var handle = WinRT.Interop.WindowNative.GetWindowHandle(window);
        Windows[handle] = pressed;
        window.Closed += (_, _) => Windows.Remove(handle);
        if (_timer is not null) return;
        _timer = window.DispatcherQueue.CreateTimer();
        _timer.Interval = Interval;
        _timer.Tick += (_, _) => Look();
        try
        {
            var queue = window.DispatcherQueue;
            Gamepad.GamepadAdded += (_, _) => queue.TryEnqueue(_timer.Start);
            Gamepad.GamepadRemoved += (_, _) => queue.TryEnqueue(() => { if (Gamepad.Gamepads.Count == 0) _timer.Stop(); });
            if (Gamepad.Gamepads.Count > 0) _timer.Start();
        }
        catch (COMException error) { Log.Write(error); }
    }

    /// <summary>WinUI may turn the same press into a key, which would count twice.</summary>
    public static bool IsPadKey(VirtualKey key) => key is >= VirtualKey.GamepadA and <= VirtualKey.GamepadRightThumbstickLeft;

    private static void Look()
    {
        if (!App.Services.Settings.Current.Gamepad || !Windows.TryGetValue(GetForegroundWindow(), out var pressed))
        {
            // What is held while another window is in front is not for this one afterwards.
            _before = (GamepadButtons)uint.MaxValue;
            return;
        }
        var held = GamepadButtons.None;
        foreach (var pad in Gamepad.Gamepads)
        {
            var now = pad.GetCurrentReading();
            held |= now.Buttons;
            if (now.LeftThumbstickY > StickLimit) held |= GamepadButtons.DPadUp;
            if (now.LeftThumbstickY < -StickLimit) held |= GamepadButtons.DPadDown;
            if (now.LeftThumbstickX < -StickLimit) held |= GamepadButtons.DPadLeft;
            if (now.LeftThumbstickX > StickLimit) held |= GamepadButtons.DPadRight;
        }
        var fresh = held & ~_before;
        var time = DateTimeOffset.Now;
        if ((fresh & Directions) != 0) _repeatAt = time + FirstRepeat;
        else if ((held & Directions) != 0 && time >= _repeatAt)
        {
            fresh |= held & Directions;
            _repeatAt = time + Repeat;
        }
        _before = held;
        for (var bit = 1u; bit != 0 && bit <= (uint)fresh; bit <<= 1)
            if ((fresh & (GamepadButtons)bit) != 0) pressed((GamepadButtons)bit);
    }

    /// <summary>Presses a key for the window in front, for menus and other controls that know what to do with it.</summary>
    public static unsafe void Press(VirtualKey key)
    {
        var inputs = stackalloc KeyInput[2];
        inputs[0] = new KeyInput { Type = 1, Key = (ushort)key };
        inputs[1] = new KeyInput { Type = 1, Key = (ushort)key, Flags = 2 }; // Up again.
        _ = SendInput(2, inputs, sizeof(KeyInput));
    }

    /// <summary>An INPUT for the keyboard. Windows wants the size of the largest kind, which is for the mouse.</summary>
    [StructLayout(LayoutKind.Explicit, Size = 40)]
    private struct KeyInput
    {
        [FieldOffset(0)] public uint Type;
        [FieldOffset(8)] public ushort Key;
        [FieldOffset(10)] public ushort Scan;
        [FieldOffset(12)] public uint Flags;
    }

    [LibraryImport("user32.dll")] private static partial nint GetForegroundWindow();
    [LibraryImport("user32.dll")] private static unsafe partial uint SendInput(uint count, KeyInput* inputs, int size);
}
