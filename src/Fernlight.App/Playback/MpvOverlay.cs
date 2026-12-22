using System.Globalization;
using System.Runtime.InteropServices;
using Fernlight.Core;

namespace Fernlight.App.Playback;

/// <summary>Shows a <see cref="Caption"/> over mpv's picture, in place of mpv's own subtitle.</summary>
internal static unsafe partial class MpvOverlay
{
    private const string Name = "libmpv-2";

    [StructLayout(LayoutKind.Explicit, Size = 16)]
    private struct Node
    {
        [FieldOffset(0)] public NodeList* List;
        [FieldOffset(0)] public double Double;
        [FieldOffset(8)] public int Format;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct NodeList
    {
        public int Count;
        public Node* Values;
        public nint* Keys;
    }

    private const int FormatDouble = 5, FormatMap = 8;

    [LibraryImport(Name, StringMarshalling = StringMarshalling.Utf8)] private static partial int mpv_command_ret(nint handle, string?[] arguments, Node* result);
    [LibraryImport(Name)] private static partial void mpv_free_node_contents(Node* node);

    /// <summary>Waits for mpv, so not for the UI thread. Returns false if mpv could not measure the text.</summary>
    public static bool Show(nint mpv, Caption caption, int width)
    {
        Node bounds = default;
        var (left, top, bottom) = ((double)width, 0.0, 0.0);
        if (Command(mpv, caption.ToMeasure, width, measure: true, &bounds) < 0) return false;
        try
        {
            if (bounds.Format != FormatMap) return false;
            for (var i = 0; i < bounds.List->Count; i++)
            {
                if (bounds.List->Values[i].Format != FormatDouble) continue;
                var value = bounds.List->Values[i].Double;
                switch (Marshal.PtrToStringUTF8(bounds.List->Keys[i]))
                {
                    case "x0": left = value; break;
                    case "y0": top = value; break;
                    case "y1": bottom = value; break;
                }
            }
        }
        finally { mpv_free_node_contents(&bounds); }
        return left < width / 2.0 && Command(mpv, caption.WithBackground(left, top, bottom), width, measure: false, null) >= 0;
    }

    public static void Hide(nint mpv) => mpv_command_ret(mpv, ["osd-overlay", "1", "none", "", null], null);

    private static int Command(nint mpv, string events, int width, bool measure, Node* result) => mpv_command_ret(mpv,
        ["osd-overlay", "1", "ass-events", events, width.ToString(CultureInfo.InvariantCulture), Caption.Height.ToString(CultureInfo.InvariantCulture),
            "0", measure ? "yes" : "no", measure ? "yes" : "no", null], result);
}
