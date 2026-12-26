using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

namespace Fernlight.App.Services;

/// <summary>Progress on a window's icon in the taskbar, and buttons below its small picture.</summary>
internal sealed unsafe partial class Taskbar
{
    private const uint Command = 0x0111, Destroyed = 0x0082, IconAndText = 2 | 4 | 8;
    private const int ButtonClicked = 0x1800, TipLength = 260;
    private const uint Disabled = 1;
    private static readonly Guid List = new("56fdf344-fd6d-11d0-958a-006097c9a090"), List3 = new("ea1afb91-9e28-4b86-90e9-9e9f8a5eefaf");
    private static readonly uint ButtonCreated = RegisterWindowMessage("TaskbarButtonCreated");

    private readonly nint _window;
    private nint _list;
    private bool _hasButtons;
    private int _percent = -1;

    public Taskbar(nint window)
    {
        _window = window;
        SetWindowSubclass(window, &Window_Message, 3, GCHandle.ToIntPtr(GCHandle.Alloc(this)));
    }

    /// <summary>What a button shows and does.</summary>
    /// <param name="Icon">The name of a file in Assets.</param>
    public sealed record Button(string Icon, string Tip, Action Click, bool Enabled = true);

    /// <summary>The buttons, which can change but not in number.</summary>
    public Func<IReadOnlyList<Button>>? Buttons { get; init; }

    /// <summary>Shows how far the downloads are, or nothing for null.</summary>
    public void SetProgress(double? fraction)
    {
        var percent = fraction is { } part ? (int)Math.Round(part * 100) : -1;
        if (percent == _percent) return;
        _percent = percent;
        ShowProgress();
    }

    public void ShowButtons()
    {
        if (_hasButtons) Send(16); // ThumbBarUpdateButtons
    }

    private void ShowProgress()
    {
        if (_list == 0) return;
        // SetProgressState, where 2 is the ordinary green bar, and SetProgressValue
        _ = ((delegate* unmanaged[Stdcall]<nint, nint, int, int>)Com.Method(_list, 10))(_list, _window, _percent < 0 ? 0 : 2);
        if (_percent >= 0) _ = ((delegate* unmanaged[Stdcall]<nint, nint, ulong, ulong, int>)Com.Method(_list, 9))(_list, _window, (ulong)_percent, 100);
    }

    /// <summary>Windows has made the icon. It does so again when Explorer restarts.</summary>
    private void Created()
    {
        if (_list == 0)
        {
            var list = Com.Create(List, List3);
            Marshal.ThrowExceptionForHR(((delegate* unmanaged[Stdcall]<nint, int>)Com.Method(list, 3))(list)); // HrInit
            _list = list;
        }
        if (Buttons is not null)
        {
            Send(15); // ThumbBarAddButtons
            _hasButtons = true;
        }
        ShowProgress();
    }

    private void Send(int method)
    {
        var buttons = Buttons!();
        var data = stackalloc ButtonData[buttons.Count];
        for (var i = 0; i < buttons.Count; i++)
        {
            data[i] = new ButtonData { Mask = IconAndText, Id = (uint)i, Icon = Icon(buttons[i].Icon), Flags = buttons[i].Enabled ? 0 : Disabled };
            var tip = buttons[i].Tip;
            tip.AsSpan(0, Math.Min(tip.Length, TipLength - 1)).CopyTo(new Span<char>(data[i].Tip, TipLength));
        }
        _ = ((delegate* unmanaged[Stdcall]<nint, nint, uint, ButtonData*, int>)Com.Method(_list, method))(_list, _window, (uint)buttons.Count, data);
    }

    private static readonly Dictionary<string, nint> Icons = [];

    private static nint Icon(string name)
    {
        if (Icons.TryGetValue(name, out var icon)) return icon;
        var size = GetSystemMetrics(49);
        return Icons[name] = LoadImage(0, Path.Combine(AppContext.BaseDirectory, "Assets", name), 1, size, size, 0x10);
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static nint Window_Message(nint handle, uint message, nint wParam, nint lParam, nuint id, nint data)
    {
        var self = GCHandle.FromIntPtr(data);
        try
        {
            if (self.Target is Taskbar taskbar)
            {
                if (message == ButtonCreated) taskbar.Created();
                else if (message == Command && (int)((wParam >> 16) & 0xFFFF) == ButtonClicked && taskbar.Buttons?.Invoke() is { } buttons && (int)(wParam & 0xFFFF) is var index && index < buttons.Count)
                {
                    buttons[index].Click();
                    return 0;
                }
                else if (message == Destroyed)
                {
                    Com.Release(taskbar._list);
                    taskbar._list = 0;
                    taskbar._hasButtons = false;
                }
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

    /// <summary>A THUMBBUTTON.</summary>
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ButtonData
    {
        public uint Mask, Id, Bitmap;
        public nint Icon;
        public fixed char Tip[TipLength];
        public uint Flags;
    }

    [LibraryImport("user32.dll", EntryPoint = "RegisterWindowMessageW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial uint RegisterWindowMessage(string name);

    [LibraryImport("user32.dll", EntryPoint = "LoadImageW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint LoadImage(nint module, string name, uint kind, int width, int height, uint flags);

    [LibraryImport("user32.dll")] private static partial int GetSystemMetrics(int which);

    [LibraryImport("comctl32.dll")]
    private static partial int SetWindowSubclass(nint window, delegate* unmanaged[Stdcall]<nint, uint, nint, nint, nuint, nint, nint> procedure, nuint id, nint data);

    [LibraryImport("comctl32.dll")]
    private static partial int RemoveWindowSubclass(nint window, delegate* unmanaged[Stdcall]<nint, uint, nint, nint, nuint, nint, nint> procedure, nuint id);

    [LibraryImport("comctl32.dll")] private static partial nint DefSubclassProc(nint window, uint message, nint wParam, nint lParam);
}
