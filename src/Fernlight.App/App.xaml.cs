using Fernlight.App.Services;
using Fernlight.Core;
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
        var request = OpenRequest.Read(Environment.GetCommandLineArgs()[1..]);
        if (request?.File is { } file && !file.Contains("://")) request = request with { File = Path.GetFullPath(file) };
        if (!first)
        {
            if (request is not null) HandOver(request);
            AllowSetForegroundWindow(AnyProcess);
            _opened.Set();
            Environment.Exit(0);
        }
        Accent.Apply(Resources, Services.Settings.Current.Accent);
        _window = new MainWindow();
        _window.Activate();
        Services.Downloads.Start();
        var (window, queue) = (_window, _window.DispatcherQueue);
        Notifications.Start(queue, window.OpenNotification);
        if (request is not null) _window.Open(request);
        ThreadPool.RegisterWaitForSingleObject(_opened, (_, _) => queue.TryEnqueue(() => Opened(window)), null, Timeout.Infinite, executeOnlyOnce: false);
    }

    private static readonly string RequestFile = Path.Combine(AppServices.DataFolder, "open.txt");

    /// <summary>Leaves what this copy was started with for the one that is running.</summary>
    private static void HandOver(OpenRequest request)
    {
        try
        {
            Directory.CreateDirectory(AppServices.DataFolder);
            File.WriteAllLines(RequestFile, request.File is { } file ? [file] : [OpenRequest.Resume, request.ResumeKey!]);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { Log.Write(error); }
    }

    /// <summary>Another copy was started, perhaps to open something.</summary>
    private static void Opened(MainWindow window)
    {
        OpenRequest? request = null;
        try
        {
            if (File.Exists(RequestFile))
            {
                request = OpenRequest.Read(File.ReadAllLines(RequestFile));
                File.Delete(RequestFile);
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { Log.Write(error); }
        window.ComeForward();
        if (request is not null) window.Open(request);
    }

    private const uint AnyProcess = uint.MaxValue;
    private static EventWaitHandle? _opened;

    [LibraryImport("user32.dll")]
    private static partial int AllowSetForegroundWindow(uint process);
}
