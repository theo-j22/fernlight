# Fernlight

A native Windows media app built with WinUI 3 and Rust. It works with the same add-ons as
[Nuvio](https://github.com/NuvioMedia/NuvioDesktop), and has no content of its own.

**Fernlight is an independent app. It is not made, supported or endorsed by the Nuvio project**, so please do not report
its problems there. Its name, icon and look are its own. Its code is written in Rust, with parts based on
[NuvioDesktop](https://github.com/NuvioMedia/NuvioDesktop), see [Licence](#licence).

This branch is the move from C# to Rust with Microsoft's [windows-reactor](https://github.com/microsoft/windows-rs/tree/master/crates/libs/reactor).
The version in C# is on the `main` branch. Both can be installed side by side, and each keeps its own data.

This is an early version. Not tried yet with the real thing: torrents from other people, casting to a TV or Chromecast,
debrid services, media servers, Trakt, and HDR output on an HDR screen. It has
only been tried on one PC, and never on ARM64. See also [What the move to Rust changed](#what-the-move-to-rust-changed).

## Build and run

You need Windows 10 version 1809 or later, [Rust](https://rustup.rs) 1.95 or later, and the "Desktop development with C++"
workload of Visual Studio. The first build downloads WinUI (about 200 MB).

```powershell
cargo test --workspace
cargo build
.\installer\get-libvlc.ps1 target\debug
.\target\debug\fernlight.exe
```

The third line puts the video player next to the program and is only needed once.

To try playback without an add-on, choose **Open media** in the navigation pane.

The installer contains mpv, built from source. On Ubuntu 24.04 or in WSL, run `installer/mpv/build-libmpv.sh` and copy
`libmpv-2.dll` from its `out` folder to `installer/mpv`. Then pack the committed source and run the installer script on
Windows. The result is in `installer/output`:

```powershell
git archive --format=zip --prefix=fernlight/ -o installer/fernlight-source.zip HEAD
.\installer\build-installer.ps1
```

## Layout and choices

| Part | What it holds |
| --- | --- |
| `crates/fernlight-core` | Add-on client, library, watch progress, torrents, plugins, YouTube and settings, with their tests. No windows. |
| `crates/fernlight` | The pages and the player. |
| `installer` | Script for a Windows installer, with the notices and licences of the parts it contains. |

- **windows-reactor** describes the windows as a function of their state and lets WinUI draw them, without XAML files. It
  is young, so all of `windows-rs` comes from one fixed commit. What it lacks is called directly, see `winui.rs`, which
  `windows-bindgen` made from the list in `winui.txt`.
- **LibVLC** plays MKV, HEVC and styled subtitles without codecs from the Store. It draws on a
  WinUI panel, so the controls are ordinary WinUI over the video.
- **mpv** can be chosen in Settings instead. It needs `libmpv-2.dll`, which is not part of the source. Put it in
  an `mpv` folder next to the program, or choose the file in Settings. The
  [builds by shinchiro](https://github.com/shinchiro/mpv-winbuild-cmake/releases) (`mpv-dev-x86_64`) contain it.
- **Unpackaged and self-contained** means the output folder runs without an installer.

Casting looks for TVs only when you open the cast menu. Windows may then ask to allow Fernlight on your network,
because the TV fetches the video from this PC. For UPnP that address is random and answers only the chosen TV.

Torrents are off until you agree to a notice, because everyone sharing a torrent sees your IP address and Fernlight
uploads parts to them while the video plays, at up to 1 MB/s. Fernlight does not wait for incoming connections or open
ports on the router. The video is kept in the `torrents` folder of your data while it plays and then deleted, so it needs
as much free space as the video is large. No separate program is involved.

Your data is stored in `%LOCALAPPDATA%\Fernlight-Rust`, apart from that of the version in C#. Set `FERNLIGHT_DATA` to use another folder, for example for tests. The account session there is encrypted for your Windows user.
Posters are kept in its `images` folder, up to 512 MB, so they are downloaded once.

## Connected services and downloads

Connect debrid services, media servers, TMDB and MDBList on the Account page. They belong to the present profile, are
kept in `services.bin`, encrypted for your Windows user, and are not sent to the Nuvio account. A password for Jellyfin
or Emby is only used to sign in and is not kept. Plex is allowed on its own page in your browser.

Those in the signed-in Nuvio profile are used as well and never changed there. A copy is kept in `connected.bin`, also
encrypted. If a service is in both, the one from the Account page is used. Tokens of media servers are added to an address only
when a video is opened, so they are not in the list of downloads or remembered sources.

Videos saved offline go to `Videos\Fernlight` unless you choose another folder in Settings. The list of them is in
`downloads.json`, with the addresses they came from. Only save what you are allowed to copy.

## Plugins

Plugins are small JavaScript programs that look for sources on websites. Fernlight uses those of the signed-in Nuvio
profile, without changing them there, and others that you add on the Add-ons page. They are written by other people:

- They run in an interpreter without access to files, programs or this app, for at most a minute and with limited memory.
- They can ask any site on the internet, but nothing on this PC or your home network. System proxies are not used.
- They learn which titles you open. Your TMDB key is not given to them. They get a stand-in that is only replaced in
  requests to TMDB itself.

The list is in `plugins.json` and the programs in the `plugins` folder of your data. They are read again after six hours.
Most plugins need a title's number at TMDB. It comes from TMDB if that is connected, or else from an add-on that says it.

## YouTube

The YouTube page searches videos, channels and playlists, and plays videos in Fernlight's own player. It reads YouTube
the way its website does, as learned from [YoutubeExplode](https://github.com/Tyrrrz/YoutubeExplode), because YouTube's
official access does not hand out videos. **YouTube's terms of service do not allow this**, so whether to use it is up to you. It
also stops working whenever YouTube changes something, until Fernlight has followed.

There is no sign-in. The page suggests videos like those you watched, or what is popular in your region while there are
none, and the player goes on with what YouTube suggests after a video (Settings, Playback turns this off). For that,
Fernlight asks YouTube for videos like the ones in your history. Channels you follow here are kept in `youtube.json` for each profile, and what you watched is kept
with the rest of your progress. Neither is sent to YouTube, the Nuvio account or Trakt, but YouTube sees your IP address
and which videos you open. Casting and saving offline are not possible.

While the mouse rests on a card its video plays there, small and without sound (Settings, Playback turns this off). With
"YouTube together with everything else" (Settings, Home and posters) Home shows suggested videos, and Continue watching
and the search at the top include YouTube, so what you search for then also goes there.

## Trakt

Trakt only answers apps that are registered with it, and Fernlight has no registration of its own. Create an app in
[Trakt's settings](https://app.trakt.tv/settings/apps/api) with `urn:ietf:wg:oauth:2.0:oob` as the redirect address, and
paste its Client ID and Client Secret on the Account page. They are kept in `trakt.bin`, encrypted for your Windows
user, with one sign-in for each Nuvio profile.

## Nuvio accounts

Nuvio's server only answers apps that send a publishable key. Nuvio adds that key when it builds its releases and
does not include it in its source, so Fernlight has no key of its own.

- **nuvio.tv account:** ask the Nuvio project for a key, then paste it on the Account page.
- **Your own Nuvio server:** enter its address. The server publishes its key itself.

Signing in switches to the account's add-ons, library and progress. What was on this PC before is kept apart and
comes back when you sign out.

## Compared with Nuvio Desktop

| Feature | Fernlight 0.10 |
| --- | --- |
| Add-ons: install, turn off, remove, refresh | Yes |
| Home rows from add-on catalogues, See all with paging | Yes. Follows an add-on that keeps a catalogue off Home, and rows that fail can be tried again |
| Continue watching | Yes |
| Search across add-ons | Yes, all, films or series |
| Title details, seasons and episodes, watched marks | Yes, for an episode, a season, everything up to an episode, or a whole title |
| Library | Yes, with the lists Watching, Plan to watch, On hold, Completed and Dropped, search and five ways to sort |
| Direct http(s) sources, and links that open in the browser | Yes |
| Resume, audio and subtitle tracks, add-on subtitles, speed, picture fit, full screen | Yes |
| Subtitle size, font, colours, outline, background and position; subtitle and audio delay; volume boost | Yes. Styled (ASS) subtitles keep their own look. Round background corners need mpv |
| Player in its own window, which keeps the shape of the video | Yes |
| Mini player and picture in picture | Yes. Both are the player window made small, so playback does not restart |
| Cast to Chromecast | Yes, through LibVLC |
| Cast to smart TVs over UPnP (DLNA) | Yes, without subtitles. The TV must support the video's format |
| Profile choice at startup, which can be remembered | Yes. A profile with a PIN always asks |
| Next episode | Offered during the credits and at the end. The player also lists all episodes. Can start by itself, and asks after three whether you are still watching |
| Choice between VLC and mpv | Yes. Chromecast always uses VLC |
| Downloaded part shown in the progress bar | Only with mpv, because LibVLC does not report it |
| Sources that need special request headers | All with mpv. Only User-Agent and Referer with VLC |
| Nuvio account: sign in with a browser code or password, choose a profile, PIN | Yes, needs a server key. See above |
| Sync of add-ons, library, watch progress and watched marks | Yes, at startup, on returning to the app and after changes |
| Create an account, edit profiles, sync settings | No |
| Trakt | Yes, with an app you register there. Reports what plays, adds to the history, shows the watchlist and what was begun elsewhere. Does not remove anything at Trakt, and does not bring its watched marks here |
| Simkl; MDBList lists and history | No |
| Torrent sources | Yes, after a notice. See above |
| Debrid: TorBox, Premiumize, Real-Debrid | Yes, with a key from the Account page or the Nuvio account. Only torrents the service has ready. No browsing of the cloud storage |
| YouTube | Yes: search, channels, playlists and new videos of channels you follow, in Fernlight's own player. See [YouTube](#youtube) |
| Usenet sources, and YouTube sources from add-ons | No, listed but disabled |
| Plex, Jellyfin and Emby servers | Yes, connected on the Account page or in the Nuvio account: as sources for titles with a matching IMDb or TMDB id, and as rows on Home. Plays the original file, never a conversion, and does not send progress to the server |
| Silo servers | No |
| TMDB cast pictures, age rating and similar titles; MDBList ratings | Yes, with a key from the Account page or the Nuvio account |
| People pages, trailers | Yes. People need a TMDB key. Trailers open on YouTube in the browser |
| Home rows: hide, rename, reorder. Poster size, corners and titles | Yes |
| Next episodes in Continue watching | Yes |
| Episodes that are still to come | Yes. Those the add-on does not list are looked up at TMDB or Trakt if connected, or else at [TVmaze](https://www.tvmaze.com) (CC BY-SA). Settings turns this off |
| Slideshow at the top of Home | Yes, with titles from your catalogues. Can be turned off. Without trailers, and the catalogues for it cannot be chosen |
| Collections from the Nuvio account | Yes, on Home, to look at only. Trakt lists in them need Trakt to be connected |
| Catalogue genre filters, hero banner | No |
| Filter and sort sources by quality, HDR, size, kind and add-on | Yes, remembered from one title to the next |
| Automatic source choice: the first one or by words, with a time limit; last source again | Yes, if turned on. Words instead of regular expressions |
| Source badges | Quality, HDR and size. Not those of a debrid provider |
| Chapters, and skipping intro, recap and credits | Yes, from IntroDB, which can be turned off, and from the video's own chapters. Intros and recaps can be skipped by themselves. AniSkip and Anime-Skip are not used |
| Hide sound descriptions in subtitles, mix down to stereo | Only with mpv |
| Hold the mouse to speed up, title and description on pause, blurred pictures of unwatched episodes, recent searches | Yes |
| Accent colours and a black theme | Yes |
| Keep running next to the clock | Yes |
| Subtitle auto-sync | Yes, for separate subtitle files, by comparing them with four minutes of the sound |
| Audio auto-sync, imported subtitle fonts | No |
| Pictures and chapter marks on the timeline | Yes. Pictures are read over a second connection, and not for torrents |
| External player | Yes, one of your choice. VLC and mpv report progress while Fernlight runs. Without torrents or special headers |
| Media keys, taskbar buttons, jump list, notifications with buttons | Yes |
| Game controller | Yes, which can be turned off |
| Open videos from Explorer, drop videos and subtitles on the window | Yes. The installer adds Fernlight to Open with |
| Refresh rate of the screen that suits the video | Yes, in full screen, if turned on |
| Surround sound passed on to a receiver | Only with mpv, if turned on |
| Downloads for offline use | Yes, two at a time, with subtitles. Go on after a restart. Not for HLS or DASH streams |
| Calendar of new episodes | Yes, as a list or by month, for series in the library or watched in the last three months. Notifications while Fernlight runs |
| Plugins | Yes, those of the Nuvio profile and others by address. Without their own settings pages. See above |
| Watch party | No |
| RTX or Intel upscaling | Only with mpv, if the driver offers it |
| HDR output | Only with mpv, on a screen with HDR turned on in Windows. Dolby Vision is shown as HDR10 |
| RTX HDR | No |
| App updates | Says when there is a newer release on GitHub, which can be turned off. Does not install it |
| Translations | No |

## What the move to Rust changed

The features are the same. windows-reactor cannot do some things that XAML can, so these differ from the version in C#:

- Menus have no pictures, and a tick in front of the text instead of a check mark.
- The list of TVs is a panel of its own instead of a menu.
- Pictures do not fly from a card to the details page, and the picture at the top does not move while scrolling.
- The navigation pane does not show how many downloads are under way.

## Licence

GNU General Public License, version 3. See `LICENSE`.

Fernlight was written in 2026 with the source of [NuvioDesktop](https://github.com/NuvioMedia/NuvioDesktop) at hand, which
is by the Nuvio project and its contributors and under the same licence. The rules for what counts as watched
(`progress.rs`) follow Nuvio's. Account sync, sign-in, collections, connected services, media servers, debrid and TMDB
(`sync.rs`, `account.rs`, `collections.rs`, `connections.rs`, `signin.rs`, `servers.rs`, `debrid.rs`, `extras.rs`)
were written from reading Nuvio's code and may contain parts based on it, and so was the plugin support in `plugins`.
`plugins/surroundings.js` there is Nuvio's own code. Thank you to its authors.

LibVLC is LGPL 2.1 or later. The mpv
builds named above are GPL version 3. The code that reads YouTube follows YoutubeExplode (MIT licence).
Torrents use librqbit (Apache licence 2.0) and plugins use QuickJS through rquickjs (MIT licence). The installer lists all
other Rust packages with their licences.
