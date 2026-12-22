using System.Runtime.InteropServices;

namespace Fernlight.App.Services;

/// <summary>Stops the screen from turning off during playback, and the PC from sleeping while it saves videos.</summary>
internal static partial class DisplayAwake
{
    private const uint Continuous = 0x80000000, SystemRequired = 0x1, DisplayRequired = 0x2;

    [LibraryImport("kernel32.dll")]
    private static partial uint SetThreadExecutionState(uint flags);

    private static bool _playing, _saving;

    // These must always be called from the same thread, because Windows tracks the request per thread.

    public static void Set(bool playing)
    {
        _playing = playing;
        Apply();
    }

    public static void SetSaving(bool saving)
    {
        if (_saving == saving) return;
        _saving = saving;
        Apply();
    }

    private static void Apply() =>
        _ = SetThreadExecutionState(Continuous | (_playing ? SystemRequired | DisplayRequired : _saving ? SystemRequired : 0));
}
