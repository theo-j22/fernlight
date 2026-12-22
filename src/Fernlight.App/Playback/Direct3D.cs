using System.Runtime.InteropServices;

namespace Fernlight.App.Playback;

/// <summary>The few Direct3D calls that showing video takes, made directly so that they work in native code.</summary>
internal static unsafe partial class Direct3D
{
    private const uint BgraSupport = 0x20, VideoSupport = 0x800, SdkVersion = 7;
    private const int Hardware = 1, Warp = 5;

    private static readonly Guid Factory2 = new("50c83a1c-e072-4c48-87b0-3630fa36a6d0");
    private static readonly Guid Device1 = new("77db970f-6276-48ba-ba28-070143b4392c");
    private static readonly Guid SwapChain2 = new("a8be2ac4-199f-4946-b331-79599fb98de7");

    // Where LibVLC looks for the size to draw at.
    private static readonly Guid VlcWidth = new("f1b59347-1643-411a-ad6b-c780177a06b6");
    private static readonly Guid VlcHeight = new("6ea976a0-9d60-4bb7-a5a9-7dd1187fc9bd");

    [StructLayout(LayoutKind.Sequential)]
    private struct SwapChainDescription
    {
        public uint Width, Height, Format;
        public int Stereo;
        public uint SampleCount, SampleQuality, Usage, BufferCount, Scaling, SwapEffect, AlphaMode, Flags;
    }

    [LibraryImport("d3d11.dll")]
    private static partial int D3D11CreateDevice(nint adapter, int driver, nint software, uint flags, nint levels, uint levelCount, uint sdk,
        out nint device, out int level, out nint context);

    [LibraryImport("dxgi.dll")]
    private static partial int CreateDXGIFactory2(uint flags, in Guid id, out nint factory);

    /// <summary>A device and a swap chain for a XAML panel. The caller releases all three.</summary>
    public static (nint Device, nint Context, nint SwapChain) Create(int width, int height)
    {
        nint device = 0, context = 0, dxgi = 0, factory = 0, swapChain = 0;
        try
        {
            const uint flags = BgraSupport | VideoSupport;
            if (D3D11CreateDevice(0, Hardware, 0, flags, 0, 0, SdkVersion, out device, out _, out context) < 0)
                Check(D3D11CreateDevice(0, Warp, 0, BgraSupport, 0, 0, SdkVersion, out device, out _, out context));
            Check(CreateDXGIFactory2(0, Factory2, out factory));

            var description = new SwapChainDescription
            {
                Width = (uint)width, Height = (uint)height,
                Format = 87, // B8G8R8A8
                SampleCount = 1,
                Usage = 0x20, // Render target
                BufferCount = 2,
                SwapEffect = 3, // Flip, keeping the order of the pictures
                AlphaMode = 3, // Ignore
            };
            // IDXGIFactory2::CreateSwapChainForComposition
            Check(((delegate* unmanaged[Stdcall]<nint, nint, SwapChainDescription*, nint, nint*, int>)Method(factory, 24))(factory, device, &description, 0, &swapChain));

            // IDXGIDevice1::SetMaximumFrameLatency
            if (Marshal.QueryInterface(device, Device1, out dxgi) >= 0)
                _ = ((delegate* unmanaged[Stdcall]<nint, uint, int>)Method(dxgi, 12))(dxgi, 1);
            return (device, context, swapChain);
        }
        catch
        {
            Release(swapChain);
            Release(context);
            Release(device);
            throw;
        }
        finally
        {
            Release(dxgi);
            Release(factory);
        }
    }

    /// <summary>Tells LibVLC how large to draw.</summary>
    public static void SetVlcSize(nint swapChain, int width, int height)
    {
        Set(VlcWidth, width);
        Set(VlcHeight, height);

        // IDXGIObject::SetPrivateData
        void Set(Guid name, int value) =>
            _ = ((delegate* unmanaged[Stdcall]<nint, Guid*, uint, void*, int>)Method(swapChain, 3))(swapChain, &name, sizeof(int), &value);
    }

    /// <summary>Swap chains are in physical pixels, and XAML would otherwise enlarge them on a scaled display.</summary>
    public static void SetScale(nint swapChain, float x, float y)
    {
        if (Marshal.QueryInterface(swapChain, SwapChain2, out var second) < 0) return;
        var matrix = stackalloc float[6] { 1 / x, 0, 0, 1 / y, 0, 0 };
        _ = ((delegate* unmanaged[Stdcall]<nint, float*, int>)Method(second, 34))(second, matrix); // SetMatrixTransform
        Release(second);
    }

    public static nint Method(nint instance, int index) => (*(nint**)instance)[index];

    public static void Release(nint instance)
    {
        if (instance != 0) Marshal.Release(instance);
    }

    public static void Check(int result) => Marshal.ThrowExceptionForHR(result);
}
