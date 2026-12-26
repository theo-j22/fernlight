using System.Runtime.InteropServices;
using Fernlight.Core;

namespace Fernlight.App.Services;

/// <summary>Titles to go on with, in the menu that Windows shows for the icon on the taskbar.</summary>
internal static unsafe class JumpList
{
    private const int MaxTitles = 6;
    private static readonly Guid DestinationList = new("77f10cf0-3db5-4966-b520-b7c54fd35ed6"), CustomDestinationList = new("6332debf-87b5-4670-90c0-5e57b408a49e");
    private static readonly Guid ObjectCollection = new("2d3468c1-36a7-43b6-ac24-d3f02fd9607a"), Collection = new("5632b1a4-e38a-400a-928a-d4cd63230295");
    private static readonly Guid ObjectArray = new("92ca9dcd-5622-4bba-a805-5e9f541bd8c9");
    private static readonly Guid ShellLink = new("00021401-0000-0000-c000-000000000046"), ShellLinkFace = new("000214f9-0000-0000-c000-000000000046");
    private static readonly Guid PropertyStore = new("886d8eeb-8cf2-4446-8d02-cdba1dbdcf99");
    private static readonly PropertyKey Title = new() { Format = new("f29f85e0-4ff9-1068-ab91-08002b27b3d9"), Id = 2 };

    private static string? _shown;

    /// <summary>Call this on the UI thread. It does nothing while the titles are the same.</summary>
    public static void Update()
    {
        // Nothing from a test may end up in the user's taskbar.
        if (Environment.GetEnvironmentVariable("FERNLIGHT_DATA") is { Length: > 0 }) return;
        IReadOnlyList<ProgressEntry> entries = App.Services.Settings.Current.JumpList
            ? [.. App.Services.Progress.ContinueWatching().Where(p => p.Item.Type != "file").Take(MaxTitles)] : [];
        var signature = string.Join('\n', entries.Select(e => $"{e.Key} {Name(e)}"));
        if (signature == _shown) return;
        try
        {
            Write(entries);
            _shown = signature;
        }
        catch (COMException error) { Log.Write(error); }
    }

    private static string Name(ProgressEntry entry) => entry.Number is null ? entry.Item.Name : $"{entry.Item.Name}, S{entry.Season ?? 1} E{entry.Number}";

    private static void Write(IReadOnlyList<ProgressEntry> entries)
    {
        var list = Com.Create(DestinationList, CustomDestinationList);
        try
        {
            uint slots;
            nint removed = 0, links = 0;
            var array = ObjectArray;
            // ICustomDestinationList::BeginList
            Check(((delegate* unmanaged[Stdcall]<nint, uint*, Guid*, nint*, int>)Com.Method(list, 4))(list, &slots, &array, &removed));
            try
            {
                // Windows refuses a list with something that the user has just taken out of it.
                var unwanted = Arguments(removed);
                links = Com.Create(ObjectCollection, Collection);
                var count = 0;
                foreach (var entry in entries)
                {
                    var arguments = $"{OpenRequest.Resume} {OpenRequest.Quote(entry.Key)}";
                    if (unwanted.Contains(arguments)) continue;
                    var link = Link(Name(entry), arguments);
                    try { Check(((delegate* unmanaged[Stdcall]<nint, nint, int>)Com.Method(links, 5))(links, link)); } // IObjectCollection::AddObject
                    finally { Com.Release(link); }
                    count++;
                }
                if (count > 0)
                {
                    fixed (char* name = "Continue watching")
                        Check(((delegate* unmanaged[Stdcall]<nint, char*, nint, int>)Com.Method(list, 5))(list, name, links)); // AppendCategory
                }
                Check(((delegate* unmanaged[Stdcall]<nint, int>)Com.Method(list, 8))(list)); // CommitList
            }
            finally
            {
                Com.Release(links);
                Com.Release(removed);
            }
        }
        finally { Com.Release(list); }
    }

    private static HashSet<string> Arguments(nint links)
    {
        HashSet<string> found = [];
        uint count;
        // IObjectArray::GetCount
        if (((delegate* unmanaged[Stdcall]<nint, uint*, int>)Com.Method(links, 3))(links, &count) < 0) return found;
        var face = ShellLinkFace;
        var text = stackalloc char[1024];
        for (var i = 0u; i < count; i++)
        {
            nint link = 0;
            // IObjectArray::GetAt, then IShellLinkW::GetArguments
            if (((delegate* unmanaged[Stdcall]<nint, uint, Guid*, nint*, int>)Com.Method(links, 4))(links, i, &face, &link) < 0) continue;
            if (((delegate* unmanaged[Stdcall]<nint, char*, int, int>)Com.Method(link, 10))(link, text, 1024) >= 0) found.Add(new string(text));
            Com.Release(link);
        }
        return found;
    }

    private static nint Link(string name, string arguments)
    {
        var link = Com.Create(ShellLink, ShellLinkFace);
        nint store = 0;
        try
        {
            var program = Environment.ProcessPath!;
            fixed (char* path = program, words = arguments)
            {
                Check(((delegate* unmanaged[Stdcall]<nint, char*, int>)Com.Method(link, 20))(link, path)); // SetPath
                Check(((delegate* unmanaged[Stdcall]<nint, char*, int>)Com.Method(link, 11))(link, words)); // SetArguments
                Check(((delegate* unmanaged[Stdcall]<nint, char*, int, int>)Com.Method(link, 17))(link, path, 0)); // SetIconLocation
            }
            var face = PropertyStore;
            Check(((delegate* unmanaged[Stdcall]<nint, Guid*, nint*, int>)Com.Method(link, 0))(link, &face, &store)); // QueryInterface
            fixed (char* title = name)
            {
                var key = Title;
                var value = new Property { Type = 31, Text = (nint)title }; // VT_LPWSTR
                Check(((delegate* unmanaged[Stdcall]<nint, PropertyKey*, Property*, int>)Com.Method(store, 6))(store, &key, &value)); // SetValue copies the text.
            }
            Check(((delegate* unmanaged[Stdcall]<nint, int>)Com.Method(store, 7))(store)); // Commit
            return link;
        }
        catch
        {
            Com.Release(link);
            throw;
        }
        finally { Com.Release(store); }
    }

    private static void Check(int result) => Marshal.ThrowExceptionForHR(result);

    [StructLayout(LayoutKind.Sequential)]
    private struct PropertyKey
    {
        public Guid Format;
        public uint Id;
    }

    /// <summary>A PROPVARIANT, which is 24 bytes long.</summary>
    [StructLayout(LayoutKind.Sequential, Size = 24)]
    private struct Property
    {
        public ushort Type, Reserved1, Reserved2, Reserved3;
        public nint Text;
    }
}
