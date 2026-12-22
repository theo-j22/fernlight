using Fernlight.App.Services;
using System.Runtime.InteropServices;
using Microsoft.UI.Xaml;

namespace Fernlight.App;

public partial class App : Application
{
    private static MainWindow? _window;

    public App()
    {
        NativeTypes.Keep();
        InitializeComponent();
        UnhandledException += (_, e) => Log.Write(e.Exception);
    }

    public static AppServices Services { get; } = new();

    public static MainWindow Shell => _window ?? throw new InvalidOperationException("The window has not been created yet.");

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        // A second copy would overwrite the files of the first, so it only brings that one forward.
        _opened = new EventWaitHandle(false, EventResetMode.AutoReset, @"Local\Fernlight.Opened", out var first);
        if (!first)
        {
            AllowSetForegroundWindow(AnyProcess);
            _opened.Set();
            Environment.Exit(0);
        }
        Accent.Apply(Resources, Services.Settings.Current.Accent);
        _window = new MainWindow();
        _window.Activate();
        Services.Downloads.Start();
        var (window, queue) = (_window, _window.DispatcherQueue);
        ThreadPool.RegisterWaitForSingleObject(_opened, (_, _) => queue.TryEnqueue(window.ComeForward), null, Timeout.Infinite, executeOnlyOnce: false);
    }

    private const uint AnyProcess = uint.MaxValue;
    private static EventWaitHandle? _opened;

    [LibraryImport("user32.dll")]
    private static partial int AllowSetForegroundWindow(uint process);
}
