using Fernlight.App.Services;
using Fernlight.Core;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.UI.ViewManagement;

namespace Fernlight.App.Controls;

/// <summary>Large pictures of some titles, one after the other.</summary>
public sealed partial class Slideshow : UserControl
{
    private const int PictureWidth = 1600, LogoWidth = 380;
    private static readonly TimeSpan Interval = TimeSpan.FromSeconds(8);
    private readonly DispatcherQueueTimer _timer;
    private readonly UISettings _system = new();
    private IReadOnlyList<MediaDetails> _slides = [];
    private int _at = -1;
    private Image _front, _back;
    private bool _hovered, _byKeyboard, _inView = true;

    public Slideshow()
    {
        InitializeComponent();
        (_front, _back) = (First, Second);
        foreach (var picture in (Image[])[First, Second]) picture.RegisterPropertyChangedCallback(Image.SourceProperty, (_, _) => DispatcherQueue.TryEnqueue(() => Picture_Changed(picture)));
        // Changing an image's visibility from inside this callback has failed before.
        Logo.RegisterPropertyChangedCallback(Image.SourceProperty, (_, _) => DispatcherQueue.TryEnqueue(ShowName));
        RegisterPropertyChangedCallback(VisibilityProperty, (_, _) => ShowWaiting());
        _timer = DispatcherQueue.CreateTimer();
        _timer.Interval = Interval;
        _timer.Tick += (_, _) => Advance();
        Loaded += (_, _) => { if (_slides.Count > 1) _timer.Start(); };
        Unloaded += (_, _) => _timer.Stop();
        ActualThemeChanged += (_, _) => ShowName();
        EffectiveViewportChanged += (_, e) => _inView = e.EffectiveViewport.Bottom > ActualHeight / 2 && e.EffectiveViewport.Top < ActualHeight / 2;
    }

    public void Show(IReadOnlyList<MediaDetails> slides)
    {
        // More titles can join while it runs.
        var grows = _at >= 0 && slides.Count > _slides.Count && slides.Take(_slides.Count).SequenceEqual(_slides);
        _slides = slides;
        if (!grows) _at = -1;
        Words.Visibility = Ui.When(slides.Count > 0);
        ShowWaiting();
        Dots.Visibility = Ui.When(slides.Count > 1);
        if (!grows) _timer.Stop();
        if (slides.Count == 0)
        {
            foreach (var picture in (Image[])[First, Second, Logo]) Artwork.Show(picture, null, 0);
            return;
        }
        Dots.NumberOfPages = Dots.MaxVisiblePips = slides.Count;
        if (grows)
        {
            if (_slides.Count == 2) _ = PrepareAsync(_slides[1]);
            return;
        }
        Dots.SelectedPageIndex = 0;
        Go(0);
    }

    /// <summary>Not while the whole slideshow is hidden, because the shapes move.</summary>
    private void ShowWaiting() => Waiting.Visibility = Ui.When(Visibility == Visibility.Visible && _slides.Count == 0);

    /// <summary>Leaves the first row below it partly in view.</summary>
    public void Fit(double width, double height)
    {
        Height = Math.Clamp(Math.Min(width / 2.2, height * 0.72), 360, 640);
        // Only the top is ever cut off, because the picture fades out at the bottom.
        _front.Width = _back.Width = Math.Max(Height * 16 / 9, width * 0.8);
        _front.Height = _back.Height = _front.Width * 9 / 16;
        // In a narrow window the text reaches further across the picture, so both give way a little.
        Pictures.Opacity = Math.Clamp((width + 200) / 1150, 0.7, 1);
        Texts.MaxWidth = Math.Clamp(width * 0.55, 320, 560);
        // Only the left part of a picture is dimmed, so the picture moves right until the text ends inside that part.
        var past = Words.Padding.Left + Texts.MaxWidth - (width - _front.Width * 0.55);
        _front.Margin = _back.Margin = new Thickness(0, 0, -Math.Max(0, past), 0);
    }

    private void Advance()
    {
        // Nothing moves away from someone who is reading or about to click, who has turned animations off in Windows, or who is saving energy.
        if (_hovered || _byKeyboard || !_inView || !_system.AnimationsEnabled || XamlRoot?.IsHostVisible != true || EnergySaver.IsOn || _slides.Count < 2) return;
        Dots.SelectedPageIndex = (_at + 1) % _slides.Count;
    }

    private void Go(int index)
    {
        if (index == _at || index < 0 || index >= _slides.Count) return;
        _at = index;
        var slide = _slides[index];
        var item = slide.Item;
        Heading.Text = item.Name;
        Facts.Text = Ui.Join(item.Type switch { "movie" => "Film", "series" => "Series", _ => null }, slide.Genres.FirstOrDefault(), slide.Runtime, item.ReleaseInfo, item.Rating is { } rating ? $"★ {rating}" : null);
        Description.Text = item.Description ?? "";
        Description.Visibility = Ui.WhenText(item.Description);
        AutomationProperties.SetName(Logo, item.Name);
        Artwork.Show(Logo, slide.Logo, LogoWidth);
        ShowName();

        (_front, _back) = (_back, _front);
        Artwork.Show(_front, item.Background, PictureWidth, fade: true, clear: true);
        if (IsLoaded) _timer.Start();
        if (_slides.Count > 1) _ = PrepareAsync(_slides[(index + 1) % _slides.Count]);
    }

    /// <summary>The old picture stays until the new one can take over.</summary>
    private void Picture_Changed(Image picture)
    {
        if (picture != _front) return;
        picture.Opacity = picture.Source is null ? 0 : 1;
        if (picture.Source is not null) _back.Opacity = 0;
    }

    /// <summary>Logos are mostly white, so a light window shows the name as text.</summary>
    private void ShowName()
    {
        var logo = Logo.Source is not null && ActualTheme == ElementTheme.Dark;
        Logo.Visibility = Ui.When(logo);
        Heading.Visibility = Ui.When(!logo);
    }

    /// <summary>Fetches the pictures, so that they are here when they are needed.</summary>
    public static async Task PrepareAsync(MediaDetails slide)
    {
        try
        {
            foreach (var url in (string?[])[slide.Item.Background, slide.Logo])
                if (url is not null) await App.Services.Images.GetAsync(url, CancellationToken.None);
        }
        catch (OperationCanceledException) { }
    }

    private void Dots_SelectedIndexChanged(PipsPager sender, PipsPagerSelectedIndexChangedEventArgs args) => Go(sender.SelectedPageIndex);

    private void Details_Click(object sender, RoutedEventArgs e)
    {
        if (_at >= 0) App.Shell.ShowDetails(_slides[_at].Item);
    }

    private void Slideshow_PointerEntered(object sender, PointerRoutedEventArgs e) => _hovered = true;

    private void Slideshow_PointerExited(object sender, PointerRoutedEventArgs e) => _hovered = false;

    private void Slideshow_GotFocus(object sender, RoutedEventArgs e) => _byKeyboard = (e.OriginalSource as Control)?.FocusState == FocusState.Keyboard;

    private void Slideshow_LostFocus(object sender, RoutedEventArgs e) => _byKeyboard = false;
}
