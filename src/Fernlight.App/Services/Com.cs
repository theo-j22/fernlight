using System.Runtime.InteropServices;

namespace Fernlight.App.Services;

/// <summary>Windows' own objects, called directly so that they work in native code.</summary>
internal static unsafe partial class Com
{
    private const uint InProcess = 1;

    /// <summary>The caller has to release it.</summary>
    /// <exception cref="COMException"/>
    public static nint Create(Guid kind, Guid face)
    {
        Marshal.ThrowExceptionForHR(CoCreateInstance(kind, 0, InProcess, face, out var instance));
        return instance;
    }

    public static nint Method(nint instance, int index) => (*(nint**)instance)[index];

    public static void Release(nint instance)
    {
        if (instance != 0) Marshal.Release(instance);
    }

    [LibraryImport("ole32.dll")]
    private static partial int CoCreateInstance(in Guid kind, nint outer, uint context, in Guid face, out nint instance);
}
