using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

namespace Fernlight.App.Services;

/// <summary>The icon next to the clock while the app's window is closed. WinUI has none of its own.</summary>
internal sealed unsafe partial class TrayIcon
{
    private const uint Clicked = 0x8001; // A message for the use of this app.
    private const uint LeftUp = 0x0202, RightUp = 0x0205, Destroyed = 0x0082;
    private const uint Add = 0, Modify = 1, Delete = 2, HasMessage = 1, HasIcon = 2, HasTip = 4, HasInfo = 16;
    private const int OpenId = 1, QuitId = 2;

    private readonly nint _window, _icon;
    private readonly Action _open, _quit;
    private bool _shown;

    public TrayIcon(nint window, string icon, Action open, Action quit)
    {
        (_window, _open, _quit) = (window, open, quit);
        var size = GetSystemMetrics(49);
        _icon = LoadImage(0, icon, 1, size, size, 0x10);
        SetWindowSubclass(window, &Window_Message, 2, GCHandle.ToIntPtr(GCHandle.Alloc(this)));
    }

    /// <summary>Returns false if Windows did not take the icon, so the window must stay.</summary>
    public bool Show()
    {
        var data = Data();
        return _shown = _shown || ShellNotifyIcon(Add, &data);
    }

    public void Hide()
    {
        if (!_shown) return;
        var data = Data();
        ShellNotifyIcon(Delete, &data);
        _shown = false;
    }

    /// <summary>Shows a Windows notification, if the icon is there.</summary>
    public void Tell(string title, string text)
    {
        if (!_shown) return;
        var data = Data();
        data.Flags |= HasInfo;
        data.InfoFlags = 1;
        Copy(title, new Span<char>(data.InfoTitle, 64));
        Copy(text, new Span<char>(data.Info, 256));
        ShellNotifyIcon(Modify, &data);

        // The last character stays zero.
        static void Copy(string text, Span<char> to) => text.AsSpan(0, Math.Min(text.Length, to.Length - 1)).CopyTo(to);
    }

    private IconData Data()
    {
        var data = new IconData { Size = (uint)sizeof(IconData), Window = _window, Id = 1, Flags = HasMessage | HasIcon | HasTip, Message = Clicked, Icon = _icon };
        "Fernlight".CopyTo(new Span<char>(data.Tip, 128));
        return data;
    }

    private void ShowMenu()
    {
        var menu = CreatePopupMenu();
        AppendMenu(menu, 0, OpenId, "Open Fernlight");
        AppendMenu(menu, 0, QuitId, "Quit");
        GetCursorPos(out var at);
        SetForegroundWindow(_window); // Without this the menu stays when the user clicks elsewhere.
        var chosen = TrackPopupMenu(menu, 0x0100, at.X, at.Y, 0, _window, 0); // Returns the choice instead of sending it.
        DestroyMenu(menu);
        if (chosen == OpenId) _open();
        else if (chosen == QuitId) _quit();
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static nint Window_Message(nint handle, uint message, nint wParam, nint lParam, nuint id, nint data)
    {
        var self = GCHandle.FromIntPtr(data);
        try
        {
            if (message == Clicked && self.Target is TrayIcon icon)
            {
                if ((uint)lParam == LeftUp) icon._open();
                else if ((uint)lParam == RightUp) icon.ShowMenu();
                return 0;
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

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct IconData
    {
        public uint Size;
        public nint Window;
        public uint Id, Flags, Message;
        public nint Icon;
        public fixed char Tip[128];
        public uint State, StateMask;
        public fixed char Info[256];
        public uint Version;
        public fixed char InfoTitle[64];
        public uint InfoFlags;
        public Guid Guid;
        public nint BalloonIcon;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Place { public int X, Y; }

    [LibraryImport("shell32.dll", EntryPoint = "Shell_NotifyIconW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool ShellNotifyIcon(uint action, IconData* data);

    [LibraryImport("user32.dll", EntryPoint = "LoadImageW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint LoadImage(nint module, string name, uint kind, int width, int height, uint flags);

    [LibraryImport("user32.dll")] private static partial int GetSystemMetrics(int which);
    [LibraryImport("user32.dll")] private static partial nint CreatePopupMenu();
    [LibraryImport("user32.dll")] private static partial int DestroyMenu(nint menu);
    [LibraryImport("user32.dll")] private static partial int GetCursorPos(out Place place);
    [LibraryImport("user32.dll")] private static partial int SetForegroundWindow(nint window);
    [LibraryImport("user32.dll")] private static partial int TrackPopupMenu(nint menu, uint flags, int x, int y, int reserved, nint window, nint area);

    [LibraryImport("user32.dll", EntryPoint = "AppendMenuW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial int AppendMenu(nint menu, uint flags, nint id, string text);

    [LibraryImport("comctl32.dll")]
    private static partial int SetWindowSubclass(nint window, delegate* unmanaged[Stdcall]<nint, uint, nint, nint, nuint, nint, nint> procedure, nuint id, nint data);

    [LibraryImport("comctl32.dll")]
    private static partial int RemoveWindowSubclass(nint window, delegate* unmanaged[Stdcall]<nint, uint, nint, nint, nuint, nint, nint> procedure, nuint id);

    [LibraryImport("comctl32.dll")] private static partial nint DefSubclassProc(nint window, uint message, nint wParam, nint lParam);
}
