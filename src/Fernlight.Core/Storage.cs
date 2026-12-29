using System.Globalization;
using System.Text.Json;

namespace Fernlight.Core;

/// <summary>One JSON file, written so that a crash part-way cannot lose the previous contents.</summary>
public sealed class JsonFile<T>(string path) where T : class, new()
{
    public T Load()
    {
        if (!File.Exists(path)) return new T();
        try
        {
            return JsonSerializer.Deserialize(File.ReadAllText(path), StoredJson.For<T>()) ?? new T();
        }
        catch (JsonException)
        {
            // Keep the unreadable file for recovery instead of overwriting it on the next save.
            File.Move(path, path + ".unreadable", overwrite: true);
            return new T();
        }
    }

    public void Save(T value)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        var temporary = path + ".tmp";
        File.WriteAllText(temporary, JsonSerializer.Serialize(value, StoredJson.For<T>()));
        File.Move(temporary, path, overwrite: true);
    }
}

public sealed record LibraryEntry(MediaItem Item, DateTimeOffset SavedAt)
{
    /// <summary>Which list it is in. Null means that nobody has said, which counts as planned.</summary>
    public WatchStatus? Status { get; init; }
    public DateTimeOffset? StatusAt { get; init; }

    [System.Text.Json.Serialization.JsonIgnore]
    public WatchStatus List => Status ?? WatchStatus.Planned;
}

public sealed class LibraryStore
{
    private readonly Lock _gate = new();
    private JsonFile<List<LibraryEntry>> _file = null!;
    private List<LibraryEntry> _entries = [];

    public LibraryStore(string folder) => Open(folder);

    public event Action? Changed;

    /// <summary>The user saved (true) or removed (false) a title. Not raised for changes that came from an account.</summary>
    public event Action<LibraryEntry, bool>? Edited;

    public IReadOnlyList<LibraryEntry> Entries
    {
        get { lock (_gate) return [.. _entries.OrderByDescending(e => e.SavedAt)]; }
    }

    /// <summary>Switches to the library in another folder.</summary>
    public void Open(string folder)
    {
        lock (_gate)
        {
            _file = new(Path.Combine(folder, "library.json"));
            _entries = _file.Load();
        }
        Changed?.Invoke();
    }

    public LibraryEntry? Find(MediaItem item)
    {
        lock (_gate) return _entries.Find(e => e.Item.Key == item.Key);
    }

    /// <summary>Moves a title to a list, and saves it first if it is not in the library.</summary>
    public void SetStatus(MediaItem item, WatchStatus status, DateTimeOffset now)
    {
        LibraryEntry entry;
        lock (_gate)
        {
            var index = _entries.FindIndex(e => e.Item.Key == item.Key);
            if (index >= 0 && _entries[index].Status == status) return;
            entry = (index >= 0 ? _entries[index] : new LibraryEntry(item, now)) with { Status = status, StatusAt = now };
            if (index >= 0) _entries[index] = entry;
            else _entries.Add(entry);
            _file.Save(_entries);
        }
        Edited?.Invoke(entry, true);
        Changed?.Invoke();
    }

    public bool Contains(MediaItem item)
    {
        lock (_gate) return _entries.Any(e => e.Item.Key == item.Key);
    }

    /// <summary>Adds or removes the title and returns whether it is now saved.</summary>
    public bool Toggle(MediaItem item, DateTimeOffset now)
    {
        var entry = new LibraryEntry(item, now);
        bool added;
        lock (_gate)
        {
            added = _entries.RemoveAll(e => e.Item.Key == item.Key) == 0;
            if (added) _entries.Add(entry);
            _file.Save(_entries);
        }
        Edited?.Invoke(entry, added);
        Changed?.Invoke();
        return added;
    }

    public void Replace(IEnumerable<LibraryEntry> entries)
    {
        lock (_gate)
        {
            // An older app on another device sends no list, which must not undo the choice made here.
            var lists = _entries.Where(e => e.Status is not null).ToDictionary(e => e.Item.Key);
            _entries = [.. entries.DistinctBy(e => e.Item.Key).Select(e =>
                e.Status is null && lists.TryGetValue(e.Item.Key, out var here) ? e with { Status = here.Status, StatusAt = here.StatusAt } : e)];
            _file.Save(_entries);
        }
        Changed?.Invoke();
    }
}

/// <summary>How text subtitles are drawn. Styled (ASS) and picture subtitles keep their own look.</summary>
public sealed record SubtitleStyle
{
    public int SizePercent { get; set; } = 100;
    public string Font { get; set; } = "";
    public bool Bold { get; init; }
    public int Color { get; set; } = 0xFFFFFF;
    /// <summary>How solid the text is. Zero would hide it, so the app offers 20 and up.</summary>
    public int OpacityPercent { get; set; } = 100;
    public int OutlineColor { get; init; }
    public int OutlinePercent { get; set; } = 4;
    public int BackgroundPercent { get; init; }
    public int BackgroundColor { get; init; }
    /// <summary>How round the background is, in percent of the text size. Only mpv can draw this.</summary>
    public int CornerPercent { get; set; } = 30;
    public bool Shadow { get; set; } = true;
    public int ShadowPercent { get; set; } = 50;
    public int Raise { get; init; }
    /// <summary>Leaves out sound descriptions and speaker names. Only mpv can do this.</summary>
    public bool HideDescriptions { get; init; }

    private static int Alpha(int percent) => Math.Clamp(percent * 255 / 100, 0, 255);

    /// <summary>LibVLC reads these only when it starts.</summary>
    public IReadOnlyList<string> VlcOptions()
    {
        List<string> options =
        [
            $"--sub-text-scale={SizePercent}",
            $"--freetype-color={Color}",
            $"--freetype-opacity={Alpha(OpacityPercent)}",
            $"--freetype-outline-color={OutlineColor}",
            $"--freetype-outline-thickness={OutlinePercent}",
            $"--freetype-outline-opacity={(OutlinePercent > 0 ? Alpha(OpacityPercent) : 0)}",
            $"--freetype-background-opacity={Alpha(BackgroundPercent)}",
            $"--freetype-background-color={BackgroundColor}",
            $"--freetype-shadow-opacity={(Shadow ? Alpha(ShadowPercent) : 0)}",
            $"--sub-margin={Raise}",
            Bold ? "--freetype-bold" : "--no-freetype-bold",
        ];
        if (Font.Length > 0) options.Add($"--freetype-font={Font}");
        return options;
    }

    /// <summary>The same look for mpv, which can change it while the video plays.</summary>
    public IReadOnlyList<(string Name, string Value)> MpvOptions()
    {
        var boxed = BackgroundPercent > 0;
        return
        [
            ("sub-scale", Number(SizePercent / 100.0)),
            ("sub-font", Font.Length > 0 ? Font : "sans-serif"),
            ("sub-bold", Bold ? "yes" : "no"),
            ("sub-color", $"#{Alpha(OpacityPercent):X2}{Color:X6}"),
            ("sub-outline-color", $"#{Alpha(OpacityPercent):X2}{OutlineColor:X6}"),
            // LibVLC counts in percent of the text size, mpv in units of which its text is 38 high.
            ("sub-outline-size", Number(OutlinePercent * 0.38)),
            ("sub-border-style", boxed ? "background-box" : "outline-and-shadow"),
            ("sub-back-color", $"#{Alpha(boxed ? BackgroundPercent : ShadowPercent):X2}{(boxed ? BackgroundColor : 0):X6}"),
            ("sub-shadow-offset", boxed ? "4" : Shadow ? "1.5" : "0"),
            ("sub-margin-y", Number(34 + Raise)),
            ("sub-filter-sdh", HideDescriptions ? "yes" : "no"),
            ("sub-filter-sdh-harder", HideDescriptions ? "yes" : "no"),
        ];

        static string Number(double value) => value.ToString("0.###", CultureInfo.InvariantCulture);
    }
}

/// <summary>Whose driver makes small videos sharper. Only mpv can use it.</summary>
public enum Upscaling { Off, Nvidia, Intel }

public sealed record AppSettings
{
    public string Theme { get; set; } = "System";
    public bool HardwareDecoding { get; set; } = true;

    /// <summary>Play with mpv instead of LibVLC.</summary>
    public bool UseMpv { get; init; }
    /// <summary>Mix surround sound down to two channels. Only mpv can do this.</summary>
    public bool Stereo { get; init; }
    /// <summary>Show the title and description when a video has been paused for a while.</summary>
    public bool PauseInfo { get; set; } = true;
    /// <summary>The speed while the mouse button is held on the picture. Zero turns this off.</summary>
    public double HoldSpeed { get; set; } = 2;
    public string AudioLanguage { get; set; } = "";
    public string SubtitleLanguage { get; set; } = "";
    public int Volume { get; set; } = 100;
    /// <summary>Width of the mini player, which the user can drag.</summary>
    public int MiniWidth { get; set; } = 400;
    /// <summary>Width of the player window. Zero until the user has changed it.</summary>
    public int PlayerWidth { get; init; }
    public SubtitleStyle Subtitles { get; set; } = new();

    public int PosterPercent { get; set; } = 100;
    public int PosterCorner { get; set; } = 8;
    public bool HidePosterText { get; init; }
    public bool ShowContinue { get; set; } = true;
    /// <summary>Large pictures of some titles on top of Home.</summary>
    public bool ShowSlides { get; set; } = true;
    /// <summary>A click in Continue watching asks for a source, instead of showing the details.</summary>
    public bool ContinuePlays { get; init; }
    public bool HideUnwatched { get; init; }
    /// <summary>Continue watching goes on with the next episode of a series.</summary>
    public bool ShowNext { get; set; } = true;
    /// <summary>Next episodes that the user has removed, by their keys.</summary>
    public IReadOnlyList<string> HiddenNext { get; set; } = [];
    public IReadOnlyList<HomeRow> HomeRows { get; set; } = [];
    /// <summary>The name of a colour. Empty means the one from Windows.</summary>
    public string Accent { get; set; } = "";
    /// <summary>Closing the window leaves an icon next to the clock.</summary>
    public bool CloseToTray { get; init; }
    /// <summary>The path of another player, and whether everything it can play should go there.</summary>
    public string OtherPlayer { get; set; } = "";
    public bool UseOtherPlayer { get; init; }
    public Upscaling Upscaling { get; init; }
    /// <summary>Use HDR on a screen that has it turned on. Only mpv can do this.</summary>
    public bool Hdr { get; set; } = true;

    /// <summary>MDBList's names of the rating sites to show, in order. Empty means all of them in the usual order.</summary>
    public IReadOnlyList<string> RatingSites { get; set; } = [];
    /// <summary>Where the main window was, in pixels.</summary>
    public WindowPlace? Window { get; init; }
    /// <summary>Skip intros and recaps without asking.</summary>
    public bool AutoSkip { get; init; }
    /// <summary>Offer the next episode while the credits run.</summary>
    public bool OfferNext { get; set; } = true;
    /// <summary>Show a picture while pointing at the timeline.</summary>
    public bool Previews { get; set; } = true;
    /// <summary>Hand surround sound to the receiver as it is. Only mpv can do this.</summary>
    public bool Passthrough { get; init; }
    /// <summary>Change the refresh rate of the screen to suit the video, in full screen.</summary>
    public bool MatchRefreshRate { get; init; }
    public SourceOrder SourceOrder { get; init; }
    /// <summary>How high the picture of a YouTube video may be, in pixels.</summary>
    public int YouTubeHeight { get; set; } = 1080;
    /// <summary>Go on with what YouTube suggests when a video ends.</summary>
    public bool YouTubeAutoNext { get; set; } = true;
    /// <summary>Play a video without sound while the mouse rests on its picture.</summary>
    public bool YouTubeHoverPlay { get; set; } = true;
    /// <summary>Show YouTube on Home, in Continue watching and in the search, together with everything else.</summary>
    public bool UnifyYouTube { get; init; }
    /// <summary>Look up episodes that the add-on does not list yet.</summary>
    public bool ShowUpcoming { get; set; } = true;
    /// <summary>The tags chosen in the source list, as <see cref="SourceTag.Key"/>.</summary>
    public IReadOnlyList<string> SourceFilters { get; set; } = [];
    /// <summary>Look at GitHub once a day for a newer version.</summary>
    public bool CheckUpdates { get; set; } = true;
    public DateTimeOffset UpdateCheckedAt { get; init; }
    /// <summary>The version the user does not want to hear about again.</summary>
    public string UpdateIgnored { get; set; } = "";
    /// <summary>Tell Windows about new episodes of followed series.</summary>
    public bool NotifyEpisodes { get; set; } = true;
    /// <summary>Episodes that came out after this have not been announced.</summary>
    public DateTimeOffset EpisodesToldAt { get; init; }
    /// <summary>Offer titles to continue in the menu of the taskbar icon.</summary>
    public bool JumpList { get; set; } = true;
    public bool Gamepad { get; set; } = true;

    public bool RememberSearches { get; set; } = true;
    public IReadOnlyList<string> Searches { get; set; } = [];

    public SourceMode SourceMode { get; init; }
    /// <summary>See <see cref="SourceWish"/>.</summary>
    public string SourceWords { get; set; } = "1080p";
    /// <summary>How long the last source of a title is used again. Zero turns this off.</summary>
    public int ReuseHours { get; init; }
    public bool AutoNext { get; init; }

    public SourceWish Wish(StreamSource? like = null) => new(SourceMode, SourceWords, AllowTorrents, like);

    /// <summary>Get torrents from the connected debrid service when it has them ready.</summary>
    public bool UseDebrid { get; set; } = true;
    /// <summary>Ask introdb.app where intros, recaps and credits are.</summary>
    public bool SkipTimes { get; set; } = true;
    /// <summary>Show what is new on the connected media servers.</summary>
    public bool ServerRows { get; set; } = true;
    /// <summary>Where videos are saved. Empty means Fernlight's folder in the user's Videos.</summary>
    public string DownloadFolder { get; set; } = "";

    /// <summary>The user knows that torrents show their IP address to others and upload to them.</summary>
    public bool AllowTorrents { get; init; }

    /// <summary>Ask which profile to use each time the app starts.</summary>
    public bool AskProfile { get; set; } = true;
    public string NuvioKey { get; set; } = "";
    public string OwnServer { get; set; } = "";
}

public sealed class SettingsStore
{
    private const int MaxSearches = 10;
    private readonly JsonFile<AppSettings> _file;

    public SettingsStore(string folder)
    {
        _file = new(Path.Combine(folder, "settings.json"));
        Current = _file.Load();
    }

    public AppSettings Current { get; private set; }

    /// <summary>Puts a search on top of the list, once.</summary>
    public void AddSearch(string query)
    {
        if (Current.RememberSearches && Current.Searches.FirstOrDefault() != query)
            Update(s => s with { Searches = [query, .. s.Searches.Where(q => !q.Equals(query, StringComparison.CurrentCultureIgnoreCase)).Take(MaxSearches - 1)] });
    }

    public void Update(Func<AppSettings, AppSettings> change)
    {
        var next = change(Current);
        if (next == Current) return;
        Current = next;
        _file.Save(next);
    }
}
