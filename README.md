<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/klippo-logo-dark.png">
    <img src="docs/images/klippo-logo.png" width="300" alt="Klippo logo: a K with a download arrow and a play button, the name klippo and the line Video download helper">
  </picture>
</p>

# Klippo (Rust)

Klippo is a video download helper and multi-connection download manager for
Windows, written in Rust. Capture videos from your browser, paste a link or
grab an HLS or DASH stream. The library keeps video streams, audio, files and
torrents together, with queues, scheduling and speed limits.

Klippo is an independent, free project.

**[Install or update Klippo 1.9.5 for Windows x64 (MSI)](https://github.com/0xPyAI/klippo/releases/download/v1.9.5/Klippo-1.9.5-windows-x64.msi)** · [MSI checksum](https://github.com/0xPyAI/klippo/releases/download/v1.9.5/Klippo-1.9.5-windows-x64.msi.sha256)

[Standalone EXE](https://github.com/0xPyAI/klippo/releases/download/v1.9.5/Klippo-1.9.5-windows-x64.exe) · [EXE checksum](https://github.com/0xPyAI/klippo/releases/download/v1.9.5/Klippo-1.9.5-windows-x64.exe.sha256) · [Browser extensions](extension/README.md) · [Release notes](https://github.com/0xPyAI/klippo/releases/tag/v1.9.5)

[Install on Windows](#install-on-windows) · [Connect your browser](#browser-integration) · [Find videos](#find-a-video-or-playlist) · [File sizes](#how-klippo-reports-file-sizes) · [Save chapters](#save-individual-chapters) · [Record live](#record-a-live-stream) · [Record a player](#record-one-player) · [Record a tab](#record-a-browser-tab)

## What's new in Klippo 1.9.5

Install the **1.9.5 MSI** over your existing version, then
[reload Klippo Integration](#browser-integration) and refresh your video
tabs. If you unpacked the extension in a separate folder, replace its
contents with the matching [browser ZIP](extension/README.md) first.
The EXE, MSI and extension ZIPs all include build `2027010202`.

- **Find a lesson.** Open **Show media** for titles, previews and
  resolutions. Use **Show more** to browse up to 32 page suggestions.
  The list refreshes while open and drops results from previous lessons.
  **Video detection** explains what to try if the video is missing.
- **Choose a soundtrack.** Use **Audio track** in the floating bar
  or toolbar for HLS and DASH. The estimate follows the selected mix.
  For example, set `ta` to prefer Tamil or `en:description` for English
  audio description. For inline playlists, choose the track before **Check**.
- **Check a link before downloading.** Klippo recognizes complete HTTP
  206 responses and rejects common error pages disguised as videos.
  It explains when to sign in, reload a link or wait before retrying.
- **Capture more players.** Klippo recognizes more embedded players and
  [video feeds](#video-capture-and-browser-downloads-in-195). With permission,
  you can also [record one player or canvas](#record-one-player) or
  [record a browser tab](#record-a-browser-tab) in real time.
- **Save streams.** Choose a camera or encoding, [record live HLS or
  DASH](#record-a-live-stream) and save supported Smooth Streaming video.
  Some combinations need FFmpeg. [DRM-protected streams](#drm-protected-streams)
  can be saved with content keys or a Widevine device.
- **Keep one-use downloads working.** The browser can finish temporary
  links and [Flaticon icons](#flaticon-icons-and-http-403) before Klippo
  imports the completed file.

## Download management

### Keep downloads moving

In **Settings > Downloads**, both recovery options start enabled. You can
turn either one off independently.

- **Resume interrupted downloads when the connection returns** keeps a
  transfer waiting while Windows reports an outage. When you reconnect,
  Klippo retries eligible transfers and checks saved parts before resuming.
  If the server is still unreachable, retries back off from 5 to 80 seconds
  and stop after five attempts. **Pause** or **Stop** cancels recovery.
  Keep Klippo open or in the tray. Live recordings, submitted forms and
  partial files that cannot resume need a manual start.
- **Refresh expiring video links automatically** checks a known public
  source page when a queued or scheduled video starts with an expired or
  nearly expired link. It can also recover a signed link after an expiry
  error. Klippo requires one matching video and format. If the match or
  saved file version is uncertain, right-click **Refresh download address**.
  Private downloads, signed-in pages and browser-only sessions still need
  a manual refresh.

Choose **Priority** in **Download File Info** or when adding a playlist.
You can also select several downloads, right-click and choose **Priority**.
Each queue starts **High**, **Normal**, then **Low** as slots open. Existing
downloads default to **Normal**. A change leaves active transfers running.
In **Scheduler > Files in the queue**, select a row to change its priority
or use **Move up** and **Move down** within the same priority. Scheduled
files still wait for their chosen times.

### Find duplicates and organize playlists

**Find videos** and **Download File Info** recognize signed links with new
expiry parameters, alternate YouTube and Vimeo links, and matching video
IDs from an extractor. Different known resolutions, formats, audio languages,
audio-only versions, chapter selections and live recordings stay separate.
Matching titles, channels and durations alone produce a **Possible
duplicate** warning.
Only stronger matches are skipped when adding a playlist.

**Number playlist files** adds positions to yt-dlp and M3U playlist
filenames by default. If you select entries 1 and 3, you get
`01 - Introduction.mp4` and `03 - Practice.mp4`. The numbers keep the
original order through unavailable entries and duplicate skips. Large
playlists use extra digits. Clear the checkbox in **Find videos** for one
selection or in **Settings > Downloads > Video streams** to change the
default. Single videos outside playlists and existing files keep their names.

Choose **Tasks > Find duplicate videos** to compare completed local videos,
including copies from different websites. Klippo compares sizes first,
then reads files of the same size to compare their SHA-256 checksums.
**Show in folder** opens a match for review. The scan excludes private
downloads and never deletes files.

In **Settings > Downloads > Video streams > Group videos by**, choose
**Playlist** or **Channel / Playlist**. For example, a video from Studio
in the Lessons playlist goes under `Video\Studio\Lessons`. A missing
channel falls back to the website, and a missing playlist adds no folder.
You can search the library by playlist name. Manually chosen folders
take priority. Existing files stay where they are.

Klippo uses the playlist title from yt-dlp. The Chromium and Firefox
extensions also supply it when the YouTube page identifies both the
current video and its playlist.

### Schedule one download

Choose **Schedule** in **Download File Info**, enter a local date and
24-hour time, then choose **Schedule download**. Video captures wait for
your selection even when early start is enabled for regular files.
Right-click a paused or queued file to set a start time, or use
**Tasks > Scheduled downloads** to edit, clear or start it immediately.

- A one-time start takes the file out of its queue. Moving it to a queue
  clears the individual start. Download limits still apply.
- Keep Klippo running, including in the tray. **Wake PC if possible**
  uses the existing Windows wake timer when the computer supports it.
  A missed start runs when Klippo reopens. Private schedules end when
  Klippo exits. Live recordings must begin while the stream is playing.
- Klippo can [refresh temporary video links](#keep-downloads-moving)
  before the transfer starts. **Refresh download address** remains
  available when a site requires you to capture a new link yourself.

### Save several subtitle languages

In **Download File Info > Subtitles**, check the tracks you want or
choose **All**, **None** or **Use settings**. For playlist batches,
enable **Save subtitles as SRT files next to the video** under **Settings >
Downloads > Video streams** and enter languages such as `en, ta, hi`.
An empty language list selects all available languages.

Klippo also reads captions that yt-dlp lists for direct videos. Supported
WebVTT, SRT and TTML tracks become separate files such as `Lesson.en.srt`
and `Lesson.ta.srt`. An existing file is preserved by numbering the new
one. An unavailable track leaves the video intact. Klippo uses available
captions and skips generated translations, live recordings and chapter clips.

### View download speed and statistics

Click the small graph or choose **Tasks > Download statistics**. Hover
over the last 60 seconds to read a speed. The window shows current,
average and peak speed, bytes received this session and totals from the
download list. The average includes idle time. **Reset session** clears
the samples and counters. Open a download's **Speed graph** tab for its
own chart. Samples stay in memory and exclude private and browser-managed
downloads.

### Back up and restore Klippo

Use **Tasks > Backup and restore > Create backup** to save a protected
`.klippobackup` file. Pick a location outside the Klippo profile if
you plan to remove all app data. Restore under the same Windows account
on this PC. The backup includes settings, saved logins and non-private
download history. Media files, partial file data and private entries are
excluded. Keep a separate copy of the actual files.

To restore, pause downloads and stop running queues. Select **Choose
backup**, review the date and counts, confirm replacement and choose
**Restore backup**. Klippo first saves a recovery copy in
`%APPDATA%\Klippo\Backups`. Active transfers in the snapshot return
paused. Individual starts and automatic queue timers are disabled by
default. Opt in to restore them if you want missed starts to run.
Restoring leaves your Windows startup setting and existing files alone.

### Website presets and playback checks

In **Find videos**, enter a page address, choose quality, format and audio
languages in order of preference (for example `ta, en`), then choose **Save
for this site**. You can also use **Site preset** in the extension popup.
The one-click **Download** button names the actual stream it will send.
Preferences rank the available tracks. They do not convert the result.
Choose **Reset** for one site or manage **Website presets** under
**Settings > Downloads > Video streams**.

In the same settings, **Check videos** defaults to **Quick playback check**.
With FFmpeg and FFprobe installed, Klippo checks the video and expected
audio tracks, compares known durations and samples the start and end when
possible. **Full playback check** decodes the first video and audio tracks
throughout the file and can take longer. **Off** skips automatic checks.
If the helpers are missing, Quick reports that playback was skipped.
Full requires both tools.

Check results appear in **Properties**. Right-click a completed video and
choose **Check video** to run the check again. A failed check keeps the file
closed and on disk. Use **Check file again** after correcting the issue.
Checks apply to individual video files, excluding torrents, audio-only
downloads and folders of chapter clips. A quick sample can miss damage
between the samples.

**Auto repair** defaults to **Remux, then re-encode**. When playback
fails, Klippo asks FFmpeg to rebuild the container and timestamps. If
that fails, it can re-encode video and audio. Re-encoding uses extra
time and space, can affect quality and may omit embedded subtitles.
Choose **Remux only** to avoid re-encoding, or **Off** to skip repair.

A repair must pass a full playback and duration check and any configured
antivirus scan. Klippo saves a separate `- Repaired.mkv`, keeps the
original and shows its location in **Properties**. Files with expected
checksums are excluded. Missing audio or an incomplete source may require
a fresh download. To run this manually, right-click a finished video
and choose **Check and repair video**. Choose **Stop repair** from the
progress window or right-click menu to discard an unfinished repair.

## Video tools in Klippo 1.9.5

The installer includes the desktop app and both [browser extensions](extension/README.md).
The standalone EXE can save the same extension ZIPs from **Browser integration**.

**Upgrading from 1.9.2 or earlier** and might need to go back? Before the
first launch, exit Klippo and back up `%APPDATA%\Klippo`. Starting with
1.9.3, Klippo protects settings, history and backups using the current
Windows account. Older versions cannot read the protected files. Keep
the backup private because it may contain cookies or passwords.

### Find a video or playlist

For YouTube playlists, install **yt-dlp** and check its location in
**Settings > Downloads > Video streams**. [See how Klippo finds yt-dlp](#how-klippo-finds-ffmpeg-and-yt-dlp).

1. Choose **Find videos** and paste an HTTP or HTTPS link. You can also
   press **Ctrl+V** in the main window, drop a link, or use **Add link >
   Continue**. Pasting multiple file links, one per line, opens the batch
   dialog for review. Choose **File info** for a regular file.
2. Pick the videos you want. Klippo reads up to 200 entries and shows the
   title, thumbnail, duration, available qualities and estimated file size
   when the source supplies them. For a playlist that lists only pages,
   select the entries first and choose **Load formats**.
3. For one item, choose **Continue** and review the name, destination and
   estimated space for both the final file and temporary tracks. For a
   selection, choose a queue and priority, then **Add to queue** or **Add and start
   queue**. A selection skips matching downloads already in the list.
4. Use **Video library** in the sidebar to search and browse videos.
   Progress distinguishes downloading, merging, converting and verifying.
   When the same video has a different signed link, Klippo can suggest a
   match. Overwriting a match at another address requires your choice.

In **Settings > Downloads > Video streams**, choose **Best available**,
4K, 1080p, 720p or **Audio only**. Klippo prefers the highest available
quality within the limit, then the nearest higher one. If an audio-only
track is unavailable, the picker warns you before you proceed with video.
Use **Group videos by** to create folders by website, channel, date added
or resolution. The default keeps your existing category folders.

### How Klippo reports file sizes

The browser shows how much data Klippo expects to download. When the
download finishes, the desktop app shows the size of the saved file.

| Browser label | What it means |
| --- | --- |
| `45.30 MB` | The server reported the full size of a direct file. |
| `~45.30 MB to download` | An estimate for the selected tracks, including any separate audio. Joining tracks or changing the container can change the final size. |
| `Size unknown` or no size | The source supplies too little information for a reliable total. For example, a peak HLS bitrate alone is insufficient. |
| **LIVE · Record** | The broadcast has no fixed total. During recording, Klippo shows elapsed media time and bytes received. |

If you [save chapters](#save-individual-chapters), the transfer covers the
full source. The finished size counts only the clips you kept.

### Supported sources, previews and conversion

- Klippo can read direct media links, video sources embedded in HTML,
  M3U lists, live and finished HLS and DASH streams, and selected
  [Smooth Streaming manifests](#video-capture-and-browser-downloads-in-195).
  It supports HLS variables and DASH videos spanning multiple periods.
  Dynamic or signed-in pages may require the browser extension.
  [DRM-protected streams](#drm-protected-streams) need content keys or a
  Widevine device.
- Optional **yt-dlp** can inspect additional video pages and playlists.
  **FFmpeg** provides local thumbnails, previews, chapter export and
  conversion. Keep **FFprobe** beside FFmpeg so Klippo can read the
  duration for conversion progress.
- Choose **Preview video** for up to six seconds of muted playback. Preview
  can work during a transfer once the first frames are readable. Some
  formats need the complete file.
- Choose **Convert media** on a finished video or audio file. Select MP4,
  WebM, MP3, M4A or WAV and a destination. Klippo keeps the original,
  refuses to replace an existing output and lets you cancel the conversion.

### DRM-protected streams

Klippo can save DRM-protected HLS and DASH streams, live or finished, when
you provide content keys or a Widevine device file. It also decrypts direct
encrypted MP4 files when their DRM metadata is known. New in extension build
`2027010204`.

- In **Settings > Downloads > Video streams**, enter **DRM content keys**
  as `KID:KEY` or a bare `KEY` (hex, one per line), or choose a **Widevine
  device** `.wvd` file. Klippo also reads `%APPDATA%\Klippo\drm-keys.txt`
  and `%APPDATA%\Klippo\widevine\device.wvd` automatically.
- In the console, use `--drm-key KID:KEY` (repeatable) or a bare key, and
  `--widevine-device C:\path\device.wvd`, for example with `--hls` or
  `--record-live`.
- The browser extension reads DRM metadata from the manifest
  (`ContentProtection`, `cenc:pssh`, `Laurl`, `#EXT-X-KEY` /
  `#EXT-X-SESSION-KEY`) and from the page's EME session: key system,
  PSSH and a raw Widevine license request URL with its headers. When Klippo
  reports that keys or a Widevine device are available, protected HLS and
  DASH rows become downloadable and encrypted **LIVE · Record** entries work.
- Klippo asks the site's license server for content keys with your Widevine
  device, using the page's cookies, referer and captured license headers.
  **FFmpeg** is required for decryption; install it under **Tasks > Video
  tools**. Keys and license metadata stay in memory and settings; DRM
  metadata is not saved to the download history.

Limits: you need keys that decrypt the stream or a device identity that the
license server accepts. DRM systems other than Widevine need manual content
keys. Sites with custom-wrapped license requests, or license servers that
require a hardware-backed device or reject the offered privacy certificate,
may need manual keys too. Klippo encrypts its client ID to the server's
privacy certificate when the plain license request is refused.
Encrypted MPEG-TS segments and YouTube DRM films are not decrypted by the
stream downloader; record protected playback from the browser instead.
Playback capture prefers software Widevine on Chromium so the
[DRM capture assist](extension/README.md#drm-protected-playback) can see
protected frames; sites that only accept PlayReady keep PlayReady.

### Install or update video tools

On Windows x64, choose **Tasks > Video tools** or
**Settings > Downloads > Video streams > Install or update video tools**.

1. Choose **Find latest version** for yt-dlp or FFmpeg. Review the version
   and download size, then choose **Install**. FFmpeg includes FFprobe.
2. For an existing Klippo copy, choose **Check for updates** and **Update**.
   The window can close while a download continues. **Cancel** keeps the
   current copy.
3. Optionally enable **Automatically update Klippo copies weekly**.
   This setting starts off. It updates only tools installed here with
   automatic path selection. It never installs a missing tool on its own.

Klippo checks stable releases from [https://github.com/yt-dlp/yt-dlp/releases](https://github.com/yt-dlp/yt-dlp/releases)
and [https://github.com/GyanD/codexffmpeg/releases](https://github.com/GyanD/codexffmpeg/releases).
It verifies the published size and SHA-256 checksum before preparing a
new copy under `%APPDATA%\Klippo\Tools`. The previous copy stays available
while an active job finishes. Other installations and Windows `PATH` stay
unchanged. Klippo's own installer updates are managed separately in **Help**.

### How Klippo finds FFmpeg and yt-dlp

Open **Settings > Downloads > Video streams**. FFmpeg and yt-dlp each
have an **Auto** button and a **Browse…** button.
Leave the field empty or choose **Auto** to clear that program's manual
path and see which copy Klippo found. You can select and copy the path.
If you have just installed a program, choose **Auto** to check again.

With automatic selection, Klippo checks its own installed copy first,
then `PATH` and the Windows folders below in order.

| Program | Additional locations |
| --- | --- |
| FFmpeg | `%LOCALAPPDATA%\Programs\FFmpeg\bin`, its parent folder, `%LOCALAPPDATA%\Microsoft\WinGet\Links`, `%ProgramFiles%\FFmpeg\bin`, its parent folder and `%ProgramFiles%\WinGet\Links` |
| yt-dlp | `%LOCALAPPDATA%\Programs\yt-dlp`, `%LOCALAPPDATA%\Microsoft\WinGet\Links` and `%ProgramFiles%\yt-dlp` |
| Both | `%USERPROFILE%\.local\bin`, `%USERPROFILE%\scoop\shims` and `%ProgramData%\chocolatey\bin` |

If FFmpeg is still missing, Klippo checks the WinGet **Gyan.FFmpeg**
package under `%LOCALAPPDATA%\Microsoft\WinGet\Packages` and then
`%ProgramFiles%\WinGet\Packages`. It uses the newest numbered full build
with an installed `bin\ffmpeg.exe` in the first matching package.

A path you enter or choose with **Browse…** takes priority. If that copy
moves, select it again or choose **Auto**. Klippo checks the location
when a job needs the program. Choosing **Auto** only changes the search
path. Use [Video tools](#install-or-update-video-tools) to install a copy.

### Save individual chapters

Chapter export requires **FFmpeg**. [Check its location](#how-klippo-finds-ffmpeg-and-yt-dlp)
in **Settings > Downloads > Video streams**.

1. Play a YouTube video with chapters and use **Download this video** in
   the bundled extension to choose a quality or **Audio only**. You can
   also use **Find videos** with yt-dlp, select one video with chapters
   and click **Continue**.
2. In **Download File Info**, expand **Choose chapters** and check the
   sections you want. **Save all separately** selects every chapter.
   **Full video** or **Full audio** clears the selection.
3. Click **Save chapter** or **Save chapters**. During export, progress
   shows which clip Klippo is saving, for example **Chapter 1 of 3**.

One chapter produces a numbered file such as `Lesson - 02 - Setup.mp4`.
Multiple chapters go in a folder such as `Lesson - Chapters`, each with its
original number and title. Video clips use MP4 and audio clips use M4A.
Clips omit subtitles.

Allow space for both the source and the clips. Klippo downloads the full
source once, uses FFmpeg to cut and encode the clips, then removes the
temporary source. Stopping a direct HTTP chapter job or cancelling the
conversion requires downloading the source again.

### Record a live stream

Choose **LIVE · Record** in the browser or open a live HLS playlist
(`.m3u8`) or DASH manifest (`.mpd`) in Klippo. Select one broadcast
and click **Record live**
in **Download File Info**. Recording starts near the current broadcast
position. Progress shows elapsed media time and bytes received. Click
**Stop & save** to finish early, or let the broadcast end automatically.
For a direct playlist, **Tasks > Grab video stream** also has a **Record live**
button. If Klippo is still checking a playlist you know is live, you can
select **Record live stream** in **Download File Info**.

A live HLS recording can follow
a renewed video or audio link. Open the master playlist or select a quality
from it in the browser. If a track expires, Klippo can ask that master for
a unique replacement with the same address path and track identifiers.
Klippo can also follow a changed path or host when
the master declares a matching `STABLE-VARIANT-ID` or
`STABLE-RENDITION-ID`. A previously confirmed backup can help if the
master stops responding. Without an unambiguous match, Klippo keeps
the completed media and reports the interruption.

Klippo skips full segments explicitly marked `#EXT-X-GAP` in finished and
live HLS playlists and reports the missing segments. The saved file will
lack that material. If the playlist jumps ahead without marking a gap,
Klippo keeps the complete segments it received and shows a warning.
If the audio and video cannot be joined, Klippo tries to keep the original
tracks as separate files.

Recordings start immediately and cannot be queued or resumed. **Record again**
starts a new recording near the current broadcast position. YouTube live
recording through the bundled player integration requires an accessible
HLS playlist. Live SABR is unsupported. DRM-protected HLS and DASH
broadcasts can be recorded with [content keys or a Widevine
device](#drm-protected-streams); FFmpeg decrypts the saved stream.

With **low-latency HLS**, Klippo can record completed
parts before a full segment arrives. Klippo skips preload hints. If parts
are missing, it can use the full segment when published. **Stop & save**
keeps completed parts. AES-128 streams wait for complete segments.
For a copied HLS link, Klippo drops the specific update number and skip
instructions so it can request the full playlist on each refresh.

**Live DASH** needs a segment timeline, a timed list or numbered segments
with a duration and an availability start time. Klippo reads one manifest
update for both video and audio. Klippo can follow consecutive
periods even when the segment numbers, timestamps or track IDs restart.
The periods need clear boundaries, compatible codecs and resolution, and
a consistent audio language and role. **FFmpeg** joins the local sections.
A finished manifest ends the recording. A gap or incompatible change can
end it early with a warning.

### Record one player

With Klippo Integration 1.9.5, play a video you have permission to save.
Hover over it and select the red circle beside **Download this video**.
If there is no download link, the bar can show **Record this player**.
Choose **Start recording** to save only that player's video and sound.
The surrounding page, other players and browser notifications stay out
of the WebM. Recording happens in real time. This also works with a
worker-backed video player when your browser exposes its capture tracks.

**Canvas playback** has a separate control. Choose **Klippo Integration >
Select a canvas** and point to it within 30 seconds, or hold **Shift** and
move the pointer over it. Select **Record this canvas > Start recording**.
Canvas recordings are video only, up to 30 frames per second. For sound,
use [Record a tab](#record-a-browser-tab). Browser restrictions can prevent
capture. Klippo excludes device or call streams. Protected playback does not
block canvas selection, but EME-protected frames cannot be drawn to a canvas.

Keep the page open. Playback pauses also pause the recording. **Pause**
lets you skip a portion manually. Select **Stop and save** to finish.
If the player ends or changes source, Klippo finishes the current clip.
For a silent clip, clear **Include player audio** before starting.
If the browser blocks player capture, try [recording the tab](#record-a-browser-tab)
for permitted content. Extension build `2027010204` can record protected
playback through the tab with DRM capture assist; see
[DRM-protected playback](extension/README.md#drm-protected-playback).

### Record a browser tab

Open **Klippo Integration > Record a tab** for a video you have permission
to record. The browser must support sharing a single tab and encoding WebM.

1. Click **Choose a tab**, select the video tab and enable tab audio in
   the browser picker. Clear **Include tab audio** first for a silent file.
2. Check the preview, click **Start recording** and play the video.
   Everything visible in the shared tab is recorded, including notifications.
3. Return to the recorder to pause, resume, discard or **Stop and save**.
   Keep it open until saving finishes. If you cancel the browser download,
   choose **Save again** to retry.

The tab recorder rejects window and desktop shares and never uses the
microphone. It stops when sharing ends or a required track ends.

**DRM-protected playback** works with DRM capture assist in extension build
`2027010204`. Open the popup on the tab that plays the video, choose
**Record a tab**, then share that tab. While sharing, Klippo puts protected
video on the normal page surface with an invisible style that it removes
when recording stops. This captures software-protected Widevine (L3)
playback in Chromium browsers. On multi-DRM pages the extension prefers
software Widevine over hardware PlayReady so the assist can see the picture;
sites that only accept PlayReady keep PlayReady and still record black. See
[DRM-protected playback](extension/README.md#drm-protected-playback) for
details and limits. To save a protected stream without re-encoding, add
[content keys or a Widevine device](#drm-protected-streams).

**For long recordings**, select **Write to disk while recording** before
starting either recorder, where available. Choose a WebM file when prompted.
The tab recorder can also use temporary browser storage and ask where to
save at the end. Disk mode goes beyond the **512 MiB** memory limit.
Available storage, browser quotas and drive speed still matter. Stop and
save before leaving the page. See [recording limits](extension/README.md#recording-storage).

### Private downloads

**Private download** keeps the item out of saved history and exports.
You can pause and resume supported transfers within the same Klippo session.
Closing Klippo ends the session. Saved files and unfinished media parts can
remain on disk.

## Install on Windows

Choose a [Windows x64 download](https://github.com/0xPyAI/klippo/releases/tag/v1.9.5).

- **MSI installer** installs Klippo for your Windows account, adds a Start
  menu shortcut and supports upgrades in place. If you already installed
  Klippo, follow the [upgrade steps](#update-an-existing-installation).
- **Standalone EXE** runs directly. Keep it in a stable folder, especially
  if you enable browser integration. It uses the same Windows profile and
  download history as an installed copy. To update just the standalone
  file, exit Klippo and replace it. The in-app installer uses the MSI.

Both downloads are unsigned. Compare the SHA-256 result for your download
with the matching `.sha256` file on the release page. Run the corresponding
command in PowerShell from your download folder.

```powershell
Get-FileHash -Algorithm SHA256 -LiteralPath .\Klippo-1.9.5-windows-x64.msi
Get-FileHash -Algorithm SHA256 -LiteralPath .\Klippo-1.9.5-windows-x64.exe
```

### Update an existing installation

Starting with Klippo 1.9.3 on Windows x64, you can get future versions
without opening a browser. Updates preserve your history, settings and
browser integration.

1. Choose **Help > Check for updates**. If a newer stable version is
   available, select **Download update**. You can close the About window
   while the download continues. Use **Cancel** to stop downloading.
2. Klippo checks the installer size and SHA-256 against the GitHub release
   and checks the package name, version and upgrade identifier. These
   checks do not provide a publisher signature.
3. Select **Update ready** in the main window. Finish or pause downloads
   and stop any running queues or Site Grabber jobs. Finish or cancel any
   conversion. Choose **Install update** when ready.
   Klippo saves your list and exits before Windows Installer
   takes over. Leave **Launch Klippo** selected and choose **Finish** to
   reopen the app.

**Updating from 1.9.2 or earlier** requires the 1.9.5 MSI once. You can
upgrade in place without uninstalling. Finish or pause active downloads.
Choose **Tasks > Exit** or right-click the tray icon and choose **Exit**.
Closing the window can leave Klippo running. Run the MSI over your existing
version and choose **Update**. If setup still detects Klippo, exit it and
select **Retry** or **Cancel** to update later. Silent updates stop if
Klippo is running.

### Browser integration

For browser capture, open **Settings > General > Browser integration**.
Select your browsers and click **Install** to register Klippo with Windows.
Choose **Download extension** to save a ZIP for your browser, or **Open folder**
to use the unpacked files. Follow the [browser instructions](extension/README.md)
to load the extension. Click **Test connection**, then open the **Klippo
Integration** popup in Brave or the browser you want to check. Klippo
reports the browser name, extension version and capture status. If the
version differs after an update, reload the bundled extension or extract
the new ZIP into the folder your browser uses. Reload the extension and
refresh any video tabs that were already open.

Klippo also compares **extension build numbers** automatically.
**Update extension** can appear even when the version labels match.
**Newer extension** means the browser already has a later build. Klippo
leaves your unpacked extension folder alone.

### Browser-managed downloads

The extension lets the browser finish detected form downloads, common
temporary links, files generated by a page and TorUpload downloads. If
another site saves a web page or fails on a second request, turn on
**Always finish in browser** in the popup on that site and start a fresh
download there. This switch applies to the selected hostname in that browser.

Keep capture on until the browser finishes. Klippo checks the saved file,
uses a free destination name and confirms the import before the extension
clears the browser entry. If import fails, check **Capture activity** and
the browser's Downloads page. **Retry import** uses the existing file.
If you still use the 1.9.3 desktop app, check Klippo before trying again.
That version can accept the file but cannot confirm the completed move.

### Video capture and browser downloads in 1.9.5

Use the [matching extension](extension/README.md#browser-transfers-and-recovery)
and desktop app for the features below. If a choice says **Update Klippo**,
update the desktop app as well as the extension. For example, the desktop
app handles imported HLS variables, new initialization files and live or
multi-period DASH. Both parts prefer the main soundtrack over commentary
or audio description in the same language. A specific choice such as
`en:commentary` still wins.

- **Find a particular lesson.** Open **Klippo Integration > Show media**.
  The list shows eight rows at a time. Use **Show more** to
  browse up to 32 page suggestions alongside detected streams. Look for
  titles, resolutions and previews from video frames or images already
  loaded by the page. The player may block a preview. The list refreshes
  every four seconds while open. Use **Refresh** for an immediate scan
  or expand **Video detection** for playback, site access and protection
  hints. Switching lessons drops late replies from the previous page.
- **Choose the soundtrack.** In **Download this video**, choose an
  **Audio track** before clicking a quality. HLS and DASH streams with
  distinct tracks also have a picker in the toolbar. Your choice affects
  that download and its size estimate. For audio in an inline playlist,
  choose a language under **Show media**, then use **Check**. Changing
  the language requires another check. HLS now respects the site language
  (for example, `ta` for Tamil) and favors ordinary sound over narration
  in that language. Choose audio description explicitly to hear it.
- **Check a suggested link.** A complete HTTP 206 response can pass
  when its byte range covers the whole resource. Klippo rejects partial
  ranges and text presented as a video. Messages distinguish expired
  links, sign-in pages, rate limits and temporary server failures.
  The desktop app also checks for common error messages if the link
  stops working after verification. See the
  [extension instructions](extension/README.md#finding-a-video-and-choosing-a-soundtrack)
  for browser and version limits.
- **Choose the right stream.** A DASH player can replace a playlist at
  the same address. Klippo refreshes the menu and removes old qualities.
  If a selection expires, choose again. HLS and DASH rows show the frame
  rate and SDR or HDR range when supplied. Two 1080p encodes can have
  different codecs, frame rates or color ranges. The desktop app keeps those DASH choices distinct through download and
  can identify video by codec when a manifest omits its type and height.
  An older desktop may offer only the highest bitrate at that height.
- **HLS quality and sound.** Seek previews and image playlists are hidden.
  A higher-bitrate audio-only stream stays behind the video choices.
  An original soundtrack inside the video can remain the default even
  when the master also lists a separate dub. **Download File Info** lets
  you change the language before queueing.
- **Backup HLS servers.** If a playlist request fails, Klippo can try
  up to seven other paths named by that master for the same stable track.
  For a failed part of a finished video it also checks sequence, duration,
  initialization and byte ranges. This part recovery requires a clear,
  single-section playlist with a matching timeline and no declared gaps.
- **DASH audio.** Klippo ignores seek and thumbnail tracks and can recognize
  sound from a codec, a content component or an audio sample rate when the
  MIME type is missing. If the compatible soundtrack is in a different
  container, **FFmpeg** can combine MP4 and WebM tracks in an MKV file.
- **Smooth Streaming.** Use **Tasks > Grab video stream** with a link such
  as `https://media.example.org/lesson.ism/Manifest`, or choose a quality
  in the extension. Clear H.264 video with compatible AAC-LC audio can
  be saved as MP4, including live broadcasts with explicit chunk times.
  Protected streams, unsupported codecs and inconsistent timelines are
  unavailable. The desktop reads the manifest again to assemble the file.
- **Video feeds and playlists.** Paste an RSS, Media RSS, Atom, ASX,
  SMIL or XSPF link into **Find videos** in the desktop app.
  Klippo lists video enclosures and groups alternate qualities from
  the same entry or SMIL switch. XSPF can supply titles and durations.
  Artwork, podcast audio and links to article pages are skipped.
  The media must be accessible over HTTP or HTTPS.

- When an HLS master offers multiple camera angles, choose the camera by
  name and quality. Klippo keeps the associated audio group. If the player
  renews a signed master or media link, the extension updates matching
  choices and rejects obsolete ones. Two direct clips with different
  tokens and no stable asset ID stay separate, even at the same size
  and quality. Play the video again if the site has not issued a replacement.
- HLS playlists can define names and values, read query parameters and
  import values into child playlists. Signed addresses use the final
  playlist location after redirects. When the initialization file changes
  during a lesson or live broadcast, Klippo keeps each header with the
  segments it describes and uses **FFmpeg** to join compatible sections.
  Range estimates count each header used by the transfer. If joining a
  live recording fails, Klippo tries to keep the sections separately.
- For a multi-camera DASH video, choose the camera name as well as the
  quality. A board and a presenter can both be 720p. Klippo matches
  the selected viewpoint across periods. For streams with alternate
  `BaseURL` locations, Klippo can try up to eight locations and reuse a
  working one for the same track. A numbered template with
  `startNumber="7"` and `endNumber="8"` stops after segments 7 and 8.
- For a finished DASH video split across periods, Klippo selects compatible
  tracks for the whole video. It calculates transfer estimates using the
  duration and bitrate of each period. **FFmpeg** joins the local periods
  without re-encoding. A quality or language that cannot continue through
  the entire file may be unavailable. Separate subtitle files spanning
  multiple periods are unsupported.

- **Download this video** follows [Chart Academy lessons](extension/README.md#chart-academy-and-hls-video-players)
  and [other embedded players](extension/README.md#embedded-video-detection),
  including players added after page load, frames created by a website
  and nested open or closed components where the browser allows access.
  For players that run in a web worker, Klippo can match the video to a
  playlist the browser detected. Reload the updated extension and refresh
  open video tabs.
- **Before playback**, open **Klippo Integration** and enable **Show media**.
  Klippo can find video links in page and iframe metadata, JSON player
  settings and eligible GET or POST player responses. It recognizes
  nested lessons and incremental or multipart GraphQL results from
  operations such as `getLesson`, `getVideo` and `lessonById`. A player
  can declare a video type for a link such as `/watch.php?id=42`.
  **Find videos** and the extension also read nested JSON-LD video
  encodings, references within the same JSON-LD graph, VideoObject
  microdata, lazy player attributes, quality maps and video preloads.
  Look for sources declared on video players, typed objects, embeds
  and video download links. The extension reads standalone video tags
  in oEmbed replies and decodes nested settings before extracting the
  signed media URL.
  The extension also recognizes incoming WebSocket and Socket.IO player
  events, EventSource updates, newline-delimited JSON, JSON text sequences
  and messages exchanged by a page and a direct same-origin iframe.
  It can suggest sources from same-origin Cache API lookups made by
  the player. It never searches the browser cache on its own.
  It can suggest HTTP links from the video feeds above and inline HLS or DASH
  playlists supplied as text, encoded data or a Blob. An inline DASH
  manifest can point to another manifest or to whole MP4 or WebM files
  in one static period. Signed links in CDATA and typed files without
  a standard extension are supported. A **Video + audio** suggestion
  checks both same-origin tracks before offering the download.
  For finished single-file HLS, Klippo can
  confirm an MP4 when the initialization and media ranges cover the
  file from byte zero to its reported end. Separate fragments without
  a retrievable playlist or complete file may need [player recording](#record-one-player).
  The extension never replays a form or sends its body to the desktop
  app. Choose **Check** beside
  **From page** or **Embedded player**, review the result and choose
  **Download**. Checks omit cookies and refuse redirects. A check
  may fail if the site requires a session. Try playing the video instead.
- Klippo checks for late and preloaded playlists. It recognizes HLS in
  `.m3u` responses and can identify HLS and DASH by their contents even
  when the filename or server type gives no clue. It can reuse the
  playlist the page read to find qualities without requesting a one-use
  link again. This includes DASH manifests that a player reads as XML
  documents. The chosen media still needs a working download address.
- On pages with several videos, hover over the one you want. The bar
  matches observed segments to HLS variables and DASH templates or lists.
  It can follow cloned Fetch responses, early XHR reads, FileReader,
  explicit buffer slices and transfers, a Blob or File rebuilt from a
  single source, stream pipelines and a new `Response` made from a known
  stream. The extension also tracks full byte-array copies, structured
  clones in player messages and transfers through a local MessageChannel.
  Mixed or independently rebuilt bytes can still require a manual choice.
  A shared intro or advertisement cannot decide which playlist to save.
  If several players could own a stream, review the choice or play a
  little longer. **Show media** lists the whole tab.
- The extension checks player responses at unnamed addresses and
  endpoints such as `.php`, `.bin`, `.dat`, `.blob`, `.raw`, `.file`,
  `.asset`, `.media`, `.data` and `.srv`. It recognizes video in MP4, MOV,
  WebM, Matroska, AVI, FLV, WMV and MPEG program streams. With a known
  length, it can recognize complete 188-byte TS and 192-byte M2TS files.
  Klippo checks a complete fragmented MP4 as the player reads a buffer,
  Blob or stream, including readers, iterators, split streams, pipes
  and wrapped responses. It checks the video track and fragment order
  without downloading another copy.
  An isolated initialization file or media fragment is excluded.
  Other MP4 layouts include
  leading padding, large indexes and a final media box that runs to
  the end of an unknown-length response. It checks up to 4 MiB at the start
  and can combine header and index observations for the same file.
  Audio matching checks the frame, name, duration, container and any
  conflicting lesson, recording, course, file or asset IDs.
- Choose **Save local video** for a complete, unprotected MP4 or WebM held
  in a page's `blob:` URL or embedded as a Base64 `data:` URL (up to 64 MiB
  decoded for inline files). Streaming buffers still require a matching
  playlist or [player recording](#record-one-player).
- Confirmed short clips use the minimum size set in **Web players**.
  The extension also recognizes playlists without a filename extension,
  resolves HLS quality and audio links after redirects and rechecks the
  stream when you return to a saved page with Back or Forward.
- The browser now finishes more temporary links and attachments that a
  site marks private, non-storable or dependent on cookies or authorization.
  The extension follows the selected site through observed redirects.
  Ordinary direct files can still use Klippo's download engine.
- If a direct handoff races a completed download or cancellation fails,
  check **Capture activity** and the browser's Downloads page. Klippo may
  already have accepted the link. Check both copies before starting again.
- Switching **Capture downloads** off releases pending browser transfers
  and clears retry actions. Turning it back on applies to new downloads.
  A file already handed to the desktop app can still finish importing.

The **Add URL** dialog avoids preview requests for recognized temporary links, browser
captures, forms and files already downloading. The size may stay unknown
until the transfer starts. Explicit **Find videos** still checks the link.

The engine uses a full response immediately when the server ignores a
range request. It validates partial responses and changes in file size
or version, and recognizes more HTML sign-in pages saved with image or
archive names. Only an explicit zero total makes an HTTP 416 response
an empty file. Otherwise Klippo tries a plain GET once. Ordinary retries
remain limited even when a non-resumable connection keeps dropping.
The queue skips automatic retries for form submissions, explicit one-time
tickets and direct files that need browser recovery. If a file is still
marked **Failed**, Klippo asks for attention and skips the queue's
completion actions, including disconnecting or exiting.

For **HTTP 401, 403 or 410**, return to the original site, sign in there
if required, enable **Always finish in browser** and use its download button.
A browser import creates a new entry. To recover saved parts of a direct
file, use **Refresh download address** with a fresh link that supports
resuming. A one-time ticket cannot be checked safely in advance. Klippo
asks before starting over with it. The site must allow the download.

### Flaticon icons and HTTP 403

Use **Download** on the original Flaticon icon page. A copied
`/download/icon/<number>` address can return **403 Forbidden** or an
error page when Klippo requests it again.

With [Klippo Integration 1.9.5](extension/README.md#flaticon-icons), leave
**Capture downloads** on. The browser automatically finishes numbered
icon downloads and Klippo imports the file once. If you still use the
1.9.4 extension, enable **Always finish in browser** on Flaticon first.

The desktop app also recognizes pasted Flaticon icon links.
For a public icon page, choose **Open in browser**. For an earlier failed
download, choose **Refresh download address** and **Open source page**
when Klippo knows the matching page. In private mode, copy the page
link into a private window. If only the numbered address is available,
return to the icon on Flaticon.

### TorUpload downloads

Use the [1.9.5 browser extension](extension/README.md#torupload-downloads)
with **Capture downloads** on. Open the file page in your browser, complete
the site's checks and start the download there. Watch progress in the
browser or in **Browser downloads** with Klippo open. Klippo imports the
completed file into its category folder. The browser handles the transfer,
so Klippo's connection count, speed limit and queue controls do not apply.

When you paste a TorUpload file page into Klippo, choose **Open in browser**,
or **Copy link for private window** in private mode.

### Uninstall or start fresh

Finish active downloads and exit Klippo from the system tray. In Windows
**Settings > Apps > Installed apps**, choose **Klippo > Uninstall**. You can
also open the installed version's MSI and choose **Remove**.

Starting with 1.9.2, **Delete all Klippo app data** is unchecked by default.
Leave it clear to keep your list and settings for a reinstall. To start
fresh, check it and click **Uninstall**. After removal succeeds, Klippo
clears its download history, settings, saved logins, backups, temporary
data, and matching startup and browser registrations for your Windows account.
Completed downloads and folders you chose outside the app profile are kept.
You can remove the extension itself in your browser.

Upgrades, repairs and silent uninstalls preserve the profile. If you have an
older version, upgrade first to use this option.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/klippo-main-dark.png">
  <img src="docs/images/klippo-main.png" alt="Klippo download library with inline search, status filters, progress and speed">
</picture>

## What's new since 1.8.0

- The **download library** combines inline search, status filters, live progress
  and quick actions. Switch to the detailed table to customize columns.
- **Browser controls** follow your system theme. The popup shows connection
  status and offers a retry if the desktop app cannot take a download.
- **BitTorrent**: magnet links, .torrent addresses and .torrent files.
  "Download File Info" lists the files of a torrent; clear the files that you
  do not want ([Download engine](#download-engine)).
- **Audio language and subtitles**: choose the audio language of an HLS, DASH
  or YouTube video, and save its subtitles next to it as SRT files.
- **TS to MP4**: a TS video stream with H.264 and AAC becomes a regular MP4
  file.
- **Refresh download address**: when a link expired, the download gets a new
  address from its web page and continues where it stopped
  ([Window](#window-egui)).
- **Speed limit by time of day**: rules such as "Mon-Fri 09:00-18:00:
  2048 KB/s".
- **Sleep and wake**: Windows does not go to sleep while files download, and
  the Scheduler can wake the computer for a queue.
- **Periodic synchronization**: a queue asks the server about its finished
  files and downloads the files that changed.
- **In-app updates** from Help > Check for updates, with an optional weekly check.
- The [browser extension](#browser-integration) shows available qualities,
  codecs, durations and [download sizes](#how-klippo-reports-file-sizes).
  It also handles magnet links and uses the private window's cookies for
  private downloads.
- **[Klippo 1.9.5](#whats-new-in-klippo-195)** adds player and tab recording,
  audio selection, more embedded video detection and live DASH support.
- **Klippo 1.9.4** added Instagram audio matching,
  browser transfer recovery, queue priorities, scheduled downloads,
  playback checks, repair and protected backups.
- **Klippo 1.9.3** added [chapter export](#save-individual-chapters) and
  [live recording](#record-a-live-stream).
- **Engine**: no write stall in large files, progress records that a power
  failure cannot spoil, a pause that works for streams and FTP, FTP with
  `--cli`, and settings and a download list that survive a damaged file.
- **New logo** in the program, its windows, the tray and the extension.

<table>
  <tr>
    <td align="center"><b>BitTorrent: choose the files</b><br><img src="docs/images/klippo-torrent.png" width="420" alt="Download File Info with the three files of a torrent, one of them cleared"></td>
    <td align="center"><b>Audio language and subtitles</b><br><img src="docs/images/klippo-tracks.png" width="420" alt="Download File Info for a video stream with audio language and subtitle choices"></td>
  </tr>
  <tr>
    <td align="center"><b>Speed limit by time of day</b><br><img src="docs/images/klippo-speed.png" width="420" alt="Speed Limiter settings with two time-of-day rules"></td>
    <td align="center"><b>Refresh download address</b><br><img src="docs/images/klippo-refresh.png" width="420" alt="Refresh download address dialog for an expired link"></td>
  </tr>
  <tr>
    <td align="center"><b>BitTorrent settings</b><br><img src="docs/images/klippo-options-torrent.png" width="420" alt="BitTorrent options"></td>
    <td align="center"><b>Video stream settings</b><br><img src="docs/images/klippo-options-streams.png" width="420" alt="Video streams options: MP4, audio languages and subtitles"></td>
  </tr>
</table>

## Screenshots

<table>
  <tr>
    <td align="center"><b>Grab a video stream</b><br><img src="docs/images/klippo-grab-stream.png" width="420" alt="Grab a video stream from an HLS playlist"></td>
    <td align="center"><b>Browser popup</b><br><img src="docs/images/klippo-browser.png" width="420" alt="Extension popup with sample media in light and dark themes and an offline message"></td>
  </tr>
  <tr>
    <td align="center"><b>Download File Info</b><br><img src="docs/images/klippo-download-info.png" width="420" alt="Download File Info showing the file size, resume support and save location"></td>
    <td align="center"><b>Download progress</b><br><img src="docs/images/klippo-progress.png" width="420" alt="Per-connection download progress"></td>
  </tr>
  <tr>
    <td align="center"><b>Settings</b><br><img src="docs/images/klippo-options.png" width="420" alt="Options dialog, General tab"></td>
    <td align="center"><b>Download settings</b><br><img src="docs/images/klippo-options-downloads.png" width="420" alt="Options dialog, Downloads tab with Keep the computer awake"></td>
  </tr>
  <tr>
    <td align="center"><b>Scheduler and queues</b><br><img src="docs/images/klippo-scheduler.png" width="420" alt="Scheduler with the main queue and a synchronization queue"></td>
    <td align="center"><b>File properties and checksum</b><br><img src="docs/images/klippo-properties.png" width="420" alt="File properties with checksum verify"></td>
  </tr>
  <tr>
    <td align="center"><b>Site Grabber</b><br><img src="docs/images/klippo-sitegrabber.png" width="420" alt="Site Grabber"></td>
    <td align="center"><b>About Klippo</b><br><img src="docs/images/klippo-about.png" width="420" alt="About Klippo with update preferences"></td>
  </tr>
</table>

---

## Features

### Download engine
- Up to **32 connections per file**. Small files use fewer parts; when a
  connection finishes early it takes half of the largest remaining part
  (dynamic segmentation).
- **Pause / resume** that keeps progress: segment state is saved atomically
  every second and on stop (`<file>.klippo.state`). Workers are awaited
  before the file closes, so the saved state always matches the bytes on disk.
- **Automatic retries** with back-off for timeouts, cut connections, HTTP 5xx,
  408 and 429, including a busy server at the first request. Klippo
  skips automatic retries for form submissions and explicit
  one-time tickets. Failed browser-only requests need user action.
- Klippo validates response offsets, lengths and totals.
  A server that supplies a smaller valid range can continue from the
  next byte without using a retry. An interrupted, non-resumable file
  keeps only the written prefix. Resumable files retain their parts.
- Works with servers **without range support** (one stream, restarts after a
  cut) and with **unknown sizes** (chunked / close-delimited responses).
- The file name comes from `Content-Disposition` (including RFC 5987
  `filename*`), then the redirected URL, then the MIME type. Names are
  sanitized against path traversal and Windows-reserved names.
- If the remote file changed (size or ETag; optionally Last-Modified) the
  download restarts instead of mixing two versions.
- **Drag a link** from the browser onto the window to download it.
- **File checks** compare CRC32, MD5, SHA-1 or SHA-256 against the expected
  value in File Properties and run your configured virus scanner when
  enabled. Automatic opening waits for all requested checks to succeed.
  If a check fails, the file stays closed. Review the error and choose
  **Check again** in the progress window.
- **Speed limiter**: one shared limit for all downloads, plus a per-file limit
  from the progress window. Both change while the download runs. "Remember
  the speed limit for this server" gives new downloads from that server the
  same limit; turning the limiter off forgets the server.
- **Proxies**: HTTP / HTTPS proxies with authentication and a bypass list,
  **SOCKS5** (host names resolved by the proxy), Windows system settings, and
  **PAC scripts** ("Use automatic configuration script", resolved per address
  with WinHTTP). A download taken from the browser can retry through the
  browser's own proxy after an error.
- **Site logins** (basic auth per host, address prefix or `*.pattern`),
  cookies, referrer and user agent from the browser.
- **FTP** (`ftp://` links, `core/ftp.rs`): passive or active mode (Options >
  Proxy / Socks > "Use FTP in PASV mode"), logins from the address, "Use
  authorization" or Site Logins, resume with `REST`, and SOCKS5 for the
  control and data connections. Every address of the server is tried in
  turn (an IPv6 address that the network does not route falls back to IPv4).
- **BitTorrent** (`core/torrent.rs`, with librqbit, Apache-2.0): magnet
  links, .torrent addresses and .torrent files. "Download File Info" shows
  the files of the torrent (a magnet link gets them from the peers first);
  clear the files that you do not want. The pieces go into a work folder
  (`<name>.torrent_parts`, or the temporary directory), never on top of a
  file that is already there; when all pieces are in, the file or folder
  moves to its place with a free name. Stop and start again: the pieces on
  disk are checked and kept, and the metadata of a magnet link is kept, so
  the peers are not asked for it again. Trackers and the DHT find the peers.
  Klippo accepts no incoming peer connections and stops sharing a torrent
  when it is complete. Options > Downloads > BitTorrent: take .torrent links
  or save the .torrent file, take magnet links in the browser, DHT, and an
  upload limit. The speed limit for all downloads applies to torrents too.
- **Temporary directory** (Options > Save to): the parts of video streams
  are kept there until they are joined (`core/parts.rs`).
- **Dial Up / VPN**: connects the chosen Windows dial-up or VPN entry before
  downloads start (`rasdial`), with redial attempts and the time between them.
  The connection list comes from Windows (`RasEnumEntries`), the same list
  that `rasdial` uses.
- **HLS / M3U8 grabber**: picks the best variant of a master playlist,
  supports `#EXT-X-MAP` and `#EXT-X-BYTERANGE`, downloads parts in parallel,
  resumes by part and joins them into one file. AES-128 streams are
  decrypted. For an ongoing broadcast, choose **Record live** in the
  desktop app. Klippo follows the playlist as segments arrive. DRM-protected
  streams (SAMPLE-AES, Widevine, PlayReady) are decrypted with
  [content keys or a Widevine device](#drm-protected-streams).
- **TS to MP4**: an MPEG-TS stream with H.264 video and AAC audio is saved
  as a regular MP4 file (an M4A file when it has only audio). The frames are
  copied, not encoded again: the index goes at the start of the file, B-frame
  times and the gap between audio and video are kept, and a time jump in the
  stream (`#EXT-X-DISCONTINUITY`) continues without a gap. Other codecs
  (H.265, AC-3, MP3) stay `.ts`. Off in Options > Downloads > Video streams,
  or `--keep-ts` on the command line.
- **Audio language and subtitles** (`core/tracks.rs`): "Download File Info"
  shows the audio languages and subtitles of an HLS or DASH stream and of a
  YouTube video (original and dubbed audio). Options > Downloads > Video
  streams sets the audio languages to choose first ("en, ta") and the
  subtitle languages to save. Subtitles (WebVTT, also in parts, and TTML) are
  saved next to the video as SRT files (`Video.en.srt`), timed to the video:
  `X-TIMESTAMP-MAP` and the start time of the stream are taken into account.
  On the command line: `--audio-lang es --sub-lang all`. YouTube subtitles
  need the player's token: turn on subtitles (CC) in the player first, then
  choose the quality.
- **Site Grabber** (`core/site_grabber.rs`, Tasks > Run
  site grabber): a project template (images, audio, video, documents,
  archives, all files, or your own file types) and a start page, then how far
  to explore: link levels, only the start page's server or folder, files from
  other servers, a page limit and a login. The pages are read one after the
  other; the files found are listed with check boxes and go to a queue, each
  with the page that links to it as the Referer.

### Window (egui)
- Use **Add link** (Ctrl+N) for a file, video, playlist or magnet link.
  **Grab stream** opens the HLS playlist dialog. The sidebar shows counts
  for each category and queue. On narrow windows, open it with the sidebar
  button at the top left.
- The media list shows the filename, source, file type, size, transfer status,
  speed and time remaining. Use the buttons at the end of a row to pause,
  resume, retry, open the destination folder or see more actions.
- **Search downloads** filters the current group by name, description, URL
  or referring site as you type. Combine it with **Filter** to see active,
  queued, paused, completed, failed or stopped downloads. Ctrl+F still opens
  the advanced Find dialog and F3 selects the next match.
- The button beside **Filter** switches between the media list and a
  **Detailed table** with resizable columns. Choose **View > Customize URL
  List...** to select columns. Klippo remembers the chosen view.
- Switch light and dark themes with the sun or moon button. To use the
  Windows setting again, enable **View > Follow Windows theme**. The status
  bar is optional under **View > Status bar**.
- The sidebar, toolbar, file rows, text fields and combo boxes have labels
  for screen readers and Windows UI Automation. Each dialog opens in a
  separate native window and scrolls if enlarged text exceeds the display.
  The download info, progress, completion and batch list windows can be
  minimized.
- **Settings** (Ctrl+O or **Downloads > Options...**) groups nine pages in a
  sidebar. The shared dialog controls are in `src/gui/views/dialog_ui.rs`.
  For screenshots and checks, `KLIPPO_SHOW=options:3` opens the Downloads
  page at startup. Other choices include `scheduler`, `dfi`, `progress` and
  `sitegrabber`.
- **Your own categories**: "Add new category" (Options > Save to > New, the
  "+" in Download File Info, or the Categories tree's menu: right-click, or
  Shift+F10 on the selected item) takes a name, file types and a folder. A new
  category comes before the fixed ones when a file type is in both. Delete
  removes it (Save to > Delete, or the tree's menu); its files go back to the
  category of their type. The tree's menu also opens Properties (Options >
  Save to for that category).
- Click a header to sort. Use Ctrl or Shift to select multiple files, Ctrl+A
  to select all visible rows and Ctrl+C to copy links. Double-click or press
  Enter to open a file or see its progress. Delete opens a confirmation.
- **Enter new address** dialog checks the address while you type and shows
  the size, the server's file name and resume capability (the "Download File
  Info" dialog). Duplicate links are flagged and saved with a numbered name.
- The **Download progress** window keeps the filename, status, transferred
  bytes and progress visible while you set a speed limit or choose what to do
  on completion. Expand the details to see individual connections.
- **Download complete** dialog: Open, Open with..., Open folder (file selected
  in Explorer), "Don't show this dialog again".
- **Settings** has pages for General, File types, Save to, Downloads,
  Connection, Proxy / SOCKS, Site logins, Dial-up / VPN and Sounds. Choose
  OK to save changes or Cancel to discard them. The Downloads page has
  buttons for Video streams, BitTorrent, Progress window and Virus scan.
  Other settings include
  "Using special keys", the browser context-menu items, advanced proxy
  settings (HTTPS proxy, exceptions, SOCKS), file types per category,
  addresses not to capture, progress-dialog and virus-check settings.
- "Start downloading immediately while displaying Download File Info": a
  file from the browser or the clipboard starts at once; Cancel removes it,
  and a new name or folder chosen in the dialog is applied when it is done.
- **Queues and Scheduler**: the Main download queue plus your own queues (New
  queue / Delete). Each queue has its own schedule: start once on a date,
  daily or on chosen days, "start again every" N hours/minutes, stop time,
  start on Klippo startup, files at the same
  time, retries for failed files, reorder; when done: stop the queue, open
  a file, hang up, or exit. (Klippo does not turn the computer off.)
  "Download Later" lets you pick the queue.
- **Periodic synchronization** (a queue's Schedule tab): finished files stay
  in the queue, and each start of the queue (at its time, "start again
  every", or Start now) asks the server for each file's size, date and ETag.
  A file that changed on the server, or that is not on this computer any
  more, downloads again from the start; the other files stay as they are.
  The status line gives the count of changed and unchanged files. Finished
  files can also be put into a synchronization queue later.
- **Sleep and wake**: Windows does not go to sleep while files download
  (Options > Downloads > "Keep the computer awake while files download", on
  by default; the screen can still turn off). In the Scheduler, "Wake the
  computer" sets a Windows wake timer one minute before a queue's start time,
  and Klippo keeps the computer awake until the queue starts. Klippo must
  run (it can wait in the notification area), the computer must be asleep or
  hibernated (not shut down), and Windows must allow wake timers (Power
  Options > Sleep > Allow wake timers: Enable); the Scheduler shows a warning
  when the power plan does not allow them.
- **Refresh download address** in the context menu can recover an expired
  file or video link. Paste a replacement, use **Check source again** when
  available, or reopen the original page and capture the same video and
  quality in your browser. Use a private window for a private item.
  For a partial file, Klippo checks the size, resume support and available
  server version information. For a stream it checks the saved segment
  order, ranges or track identity before reusing parts. If they do not
  match, choose the original format or confirm **Start over** to discard
  the old parts. Older partial streams may need this one-time restart.
- **Duplicate download link**: add with a numbered name, overwrite the
  existing file, or show/resume the existing download; "remember my selection".
- **Connecting to the site**: an HTTP 401 opens a login prompt with the
  server's realm; the login can be saved to Site Logins.
- **Download limits**: "Download no more than N MB every M hours", with
  an optional warning before stopping.
- **Max. connections number for a server** exceptions with wildcards.
- **Proxy / Socks**: none, Windows system settings, automatic configuration
  script (PAC) or manual, with the protocols (http, https, ftp) that use it.
- **Export / import download-list files (.ef2)** with referrer, cookies and
  logins, or plain text lists; export the queue, the selection or everything.
- **Batch download**: pattern mode (`http://site/file*.zip`, numbers with
  zero padding or letters) or a list of addresses; "Add batch download from
  clipboard".
- **Properties**: rename or move to another folder with "Browse..." (also the
  partial data of a stopped download, also to another drive), change an
  expired address, description, and a checksum (CRC32 / MD5 / SHA-1 / SHA-256)
  computed in the background and checked against an expected value.
- **Clipboard monitor** that uses the File types list and ignores links that
  Klippo copies itself.
- Confirmation before deleting downloads (unfinished data is cleaned up;
  completed files are deleted only if you tick the box) and before exiting
  while downloads run.
- **Notification-area (tray) icon**: closing the window keeps Klippo running
  in the tray; left-click shows it, right-click opens Show / Add / Start queue /
  Stop queue / Speed Limiter / Exit. A balloon appears when a download finishes
  or fails while Klippo runs in the background.
- **A download from the browser shows only its dialog**: "Download File Info"
  (or "Download all links with Klippo", or the progress window when the dialog
  is turned off) comes in front of the browser and takes the keyboard, and the
  main window stays in the notification area or wherever it is. When Klippo is
  not running, the browser starts it in the notification area. The same goes
  for links from the clipboard and for `/d <address>`; starting Klippo without
  a download shows the main window.
- Sounds (Windows sounds or your own WAV files), virus scan after download,
  open file when done, start with Windows (registry Run key), dark mode.
- View menu: show/hide columns (Referer column available), large or small
  toolbar buttons, tray icon on/off, font size; Downloads menu: Pause All (only
  downloads that can resume), Stop All, Find (Ctrl+F) and Find next (F3).
- Speed Limiter "always turn on at startup", "Set file date as provided by the
  server", User-Agent for manually added downloads, "only add captured links
  to the queue".
- **Speed limit by time of day** (Downloads > Speed Limiter > Settings...):
  rules such as "Mon-Fri 09:00-18:00: 200 KB/s" or "every day 22:00-06:00:
  no limit". While a rule applies, its limit replaces the Speed Limiter's
  (also when the limiter is off); the first rule that applies wins, a rule
  can go past midnight, and the status bar shows the limit now.
- Progress window "<< Hide details".
- **Single instance**: a second launch (command line, browser) hands its
  request to the running window.
- **Check for updates every week** in Help > About Klippo is off by default.
  When enabled, Klippo checks GitHub and notifies you about new versions.
  Downloads and installations each require your approval.
- Settings and the list are saved to `%APPDATA%\Klippo\`. New settings fields
  get defaults, so updating never resets your settings.

### Browser capture and media detection

- **Download extension** works offline. Choose the first option for Brave,
  Chrome, Edge, Opera or Vivaldi, or choose **Firefox**. Both ZIPs match the
  installed version of Klippo. **Show in folder** selects the saved ZIP.
- **Windows registration ready** means Windows knows where to find Klippo.
  **Repair** refreshes this registration. Each browser shows **Connected**
  for one minute after the extension replies. **Connected · capture off**
  means the extension can communicate with Klippo and capture is disabled.
- Native messaging host `org.klippo.downloader` for Chrome, Edge, Brave,
  Chromium-based browsers and Firefox.
- Extension in `extension/` (Chromium MV3 and Firefox): takes over the
  browser's downloads (sites in the exception list stay in the browser),
  sends cookies (of the private window for a private download), referrer and
  user agent, and adds **Download with Klippo** to the right-click menu. If
  Klippo cannot be reached, the browser keeps the download. See
  `extension/README.md`. Store packages (Chrome Web Store, Edge Add-ons,
  Firefox Add-ons) come from `extension/package.ps1`, see
  `extension/STORE.md`; the privacy policy is `PRIVACY.md`. The kinds of
  download it takes:
  - **every file type** ("Take browser downloads of all file types" in
    Options > File types, on by default); without it, only the types in the
    list. Web pages that the browser saves stay in the browser.
  - files named only by the server (`download.php?id=7` with
    Content-Disposition) and redirected addresses;
  - [**TorUpload**](#torupload-downloads) files finish in the browser and
    enter Klippo without a second request to the file server.
  - [**Form downloads and temporary links**](#browser-managed-downloads)
    can finish in the browser. Klippo imports the saved file without
    resubmitting the form.
  - **files that a page makes itself** (`blob:` and `data:` addresses), which
    no download manager can fetch: the browser saves them, then Klippo moves
    the file to the folder of its category and lists it as complete.
- Hold **Alt** while clicking a link to let the browser download it, or
  **Insert** to send it to Klippo. Change these keys in **Settings >
  General > Shortcuts**.
- In **Settings > General > Context menus**, choose which browser menu
  items to show. They include Download with Klippo, Download last requested video,
  Download videos from 10 last requested, and **Download all links** (all
  links of the page, or the selected ones, go to the batch dialog).
- Captured downloads carry the browser's proxy, so Klippo can retry through
  it after an error (Options > Proxy / Socks).
- **Magnet links and .torrent files**: a click on a magnet link goes to
  Klippo ("Take over magnet links in the browser" in Options > Downloads >
  BitTorrent), and a .torrent download becomes a torrent download (TORRENT
  is in the default file types). Download with Klippo works on a magnet
  link too. With an older Klippo, magnet links stay with the browser.
- The **Download this video** bar sits near the player's top-right corner.
  The bar is 26 pixels tall at normal zoom. Click it to send a
  single stream to **Download File Info** or choose from the available
  qualities. The [extension guide](extension/README.md#use) covers the controls.
- Open **Settings > General > Download panels > Web players**. Choose
  **Full mode** for the label and close button or **Mini mode** to hide
  both and keep the Klippo icon. You can also filter file types, set a
  minimum size, exclude sites and adjust automatic capture.
- The **Selected links** tab controls a separate bar. Highlight links on a
  page and click **Download N links with Klippo** to review them together.
- The toolbar popup shows connection status and the capture switch. Enable
  **Show media** to see the tab's video and audio choices. It is off by default.
- **Instagram Reels with audio** work with the 1.9.5 extension. Play the
  Reel with sound, then choose the video marked **with audio**. If you
  see **video only · audio not matched**, [check the Instagram steps](extension/README.md#instagram-reels).
- **Separate audio**: HLS qualities with their own audio playlist,
  DASH manifests (`.mpd`) and split DASH-style files are downloaded together
  with their audio and joined into one file (`core/hls.rs`, `core/dash.rs`,
  `core/mp4mux.rs`, `core/ts.rs`). Every joined MP4 is a regular MP4 with
  full sample tables, so VLC plays the sound and seeks correctly. WebM
  streams (VP9 with Opus) are joined into one WebM with cues
  (`core/mkvmux.rs`).
- For **YouTube**, the bundled extension lists supported qualities and an
  audio-only option. Klippo joins H.264 or AV1 video and AAC audio into MP4,
  or VP9 video and Opus audio into WebM. Finished videos support pause and
  resume. The extension also sends available chapter times and offers live
  recording when the player provides an HLS playlist. See the
  [extension guide](extension/README.md#how-youtube-works) for details.

---

## Build

```powershell
cd klippo
cargo build --release
```

The program is `target\release\klippo.exe` (no console window).

`vendor/eframe` and `vendor/egui` are eframe and egui 0.30.0 with small
accessibility patches (see their `KLIPPO-PATCH.md`): every dialog window gets
an accessibility tree, a click opens a submenu, and text boxes accept "set
value". Screen readers, voice control and Windows UI Automation can then use
every window, menu and field.

### Windows installer

With the x64 Rust toolchain and .NET SDK 9 installed, run this from the
repository root in Windows PowerShell.

```powershell
.\installer\build.ps1
```

The script builds Klippo and the cleanup DLL, restores the pinned WiX
packages, checks the uninstall conditions in a read-only MSI session
and verifies the packaged files by extracting them into a temporary folder.
It places the installer and a SHA-256 checksum in `dist\`. The .NET SDK
is only needed to build the installer. To use a separate Cargo build folder,
pass `-TargetDir target\installer-cargo`.

## Command line

Classic Windows-style switches and Unix-style flags both work.

```powershell
# Open the window (or bring the running one to the front)
klippo.exe

# Add a link (shows the "Enter new address" dialog)
klippo.exe /d "https://example.com/file.zip"

# Folder and file name; /n = start without asking
klippo.exe /d "https://example.com/file.zip" /p "D:\Downloads" /f "my.zip" /n

# /a = add to the main queue only, /s = start the queue, /q = exit when done
klippo.exe /d "https://example.com/a.iso" /a
klippo.exe /s

# Stop a file download with Ctrl+C and run the command again to resume.
klippo.exe --cli -d "https://example.com/large.iso" -c 16 -l 2M

# H.264 and AAC streams become video.mp4 by default. Add --keep-ts to keep video.ts.
klippo.exe --cli -d "https://example.com/stream/master.m3u8" -f video.ts --hls

# Prefer Spanish audio, then English. Save all available subtitles as video.<language>.srt.
klippo.exe --cli -d "https://example.com/stream/master.m3u8" -f video.ts --hls --audio-lang "es,en" --sub-lang all

# Record live HLS. Press Ctrl+C to save the complete segments.
klippo.exe --cli --record-live -d "https://example.com/live/master.m3u8" -f broadcast.ts

# Save a supported 720p Smooth Streaming video.
klippo.exe --cli -d "https://media.example.org/lesson.ism/Manifest#height=720" -f lesson.mp4 --hls

# Record a live DASH broadcast at 720p.
klippo.exe --cli --record-live -d "https://example.com/live/stream.mpd#height=720" -f broadcast.mp4

# A magnet link or a .torrent file (the torrent names the file or folder; Ctrl+C stops, run again to resume)
klippo.exe --cli -d "magnet:?xt=urn:btih:..." -p "D:\Downloads"
klippo.exe "D:\Downloads\linux.torrent"

# Extra request headers (also in window mode)
klippo.exe --cli -d URL --referer https://example.com/ --cookie "sid=1" --user-agent "..."

# Browser integration
klippo.exe install-host [--extension-id <id>]
klippo.exe uninstall-host
```

`-l` takes `2M` (MB/s), `500K` (KB/s) or a plain number (KB/s).

## Tests

```powershell
cargo test --workspace
```

For tests of the whole program, `KLIPPO_TEST_LOG=<file>` makes Klippo write
the actions that reach outside it (sounds, opening files and folders, hanging
up, dialing, a dialog taking the keyboard from another program) to that file
instead of doing them.

- `tests/integration_tests.rs`: segment math, direct storage writes, resume
  state, token bucket, 8-connection download with SHA-256 check, dynamic
  resegmentation.
- `tests/engine_edge_cases.rs`: tiny and empty files, unknown size, servers
  without ranges, retries after 503 and cut connections (also a busy server
  at the first request), 404 message,
  Content-Disposition naming, explicit name priority, pause + resume with
  state check, fresh start, changed remote file, live speed-limit change,
   shared global limiter, oversized chunks in the limiter, private resume
   without a sidecar, HLS renewal after a rejected request and explicit
   opt-in before fetching any live segments. Local fixtures check HTML
   error pages, misleading media types and intentional web page downloads.
- The local server in `tests/http_handoff.rs` checks single-use links,
  form submissions, 403 and 416 responses, capped and inconsistent byte
  ranges, interrupted transfers and disguised HTML sign-in pages.
- [Extension tests](extension/README.md#tests) exercise browser transfers,
  retry and resume, popup controls, presets, player matching, local files,
  multipart and streamed lesson responses, inline HLS pairs, video feeds,
  iframe messages, Socket.IO, Cache API hits and DASH soundtrack selection,
  camera selection, signed link renewal, legacy containers, split MP4 ranges,
  worker, canvas and tab recording,
  canceled saves and disk writes beyond the memory limit.
- The Rust media tests serve local HLS and DASH fixtures. With FFmpeg
  and FFprobe available, they verify audio and video across separate DASH
  periods, across HLS initialization changes and after the final live
  manifest update. Tests compare the saved bytes when HLS parts repeat,
  expire or get replaced by a complete segment. Local fixtures also
  exercise HLS renewal after HTTP 403, backup server failures, declared
  gaps, DASH fallback, mixed-container audio and inclusive segment
  numbering. A local Smooth Streaming test decodes finished and live
  recordings and verifies frame count and audio duration.
- `tests/manager_bridge.rs`: the window's download supervisor without a
  window: live speed, pause, resume, delete, restart of the same item, probe,
  HLS, live recording and chapter export. The media tests use local synthetic
  video when FFmpeg is available.
- `tests/torrent_e2e.rs`: BitTorrent against a local tracker and a local
  seeder (127.0.0.1 only): a .torrent file with a file of the same name in
  the way, a magnet link (metadata from the peer), one file of three, and a
  stop and resume that keeps the pieces and the metadata.
- `tests/net_options.rs` (ignored by default; they need real servers): a
  download through a SOCKS5 proxy, a PAC script lookup, and an FTP download
  (optionally through SOCKS5). The file header shows the environment
  variables to set.
- Unit tests for header parsing, file names, wildcards, playlists, batch
  patterns, settings compatibility, capture rules, site logins, command-line
  switches and native-message framing.
- Tests cover priority order, reconnect timing, expired links, playlist
  numbering, package checksums, archive selection and tool update failures.
- Video tests cover inspection against a local web server, playlist and
  format selection, duplicate matching, stream recovery and file checks.
  When Klippo finds FFmpeg, they also generate a sample video and exercise
  all five conversion formats and previews of incomplete media.
- Run the browser extension tests with Node.js as described in the
  [extension test guide](extension/README.md#tests).

## Project layout

```
src/
  main.rs                 command line, switches, --cli mode, native-host detection
  core/
    engine.rs             segmented HTTP engine (probe, workers, retries, resume)
    http.rs               client/proxy setup, Content-Disposition, file names, wildcards
    segment.rs            byte ranges and work-stealing split
    storage.rs            pre-allocated file with positional writes
    resume.rs             atomic .klippo.state files (older ones from earlier versions are renamed)
    rate_limiter.rs       token bucket (per file and shared)
    hls.rs                M3U8 grabber
    hls/live.rs           live HLS and DASH recording
    hls/partial.rs        low-latency HLS parts and byte ranges
    hls/periods.rs        local assembly of DASH periods and HLS sections
    hls/variables.rs      HLS definitions and imports
    video/                link inspection, format selection, stream revisions and local media processing
    video/chapters.rs     chapter selection and clip export with FFmpeg
    ftp.rs                FTP download (passive/active, REST resume, SOCKS5)
    torrent.rs            BitTorrent (librqbit): magnet links, .torrent files, work folder, resume
    parts.rs              temporary directory for stream parts
    dash.rs               DASH representations and segments
    dash/smooth.rs        Smooth Streaming track and chunk reader
    video/xml.rs          SMIL, XSPF, ASX and video feed links
    ts.rs                 joins TS video with separate TS or packed AAC/AC-3/E-AC-3 audio
    youtube.rs            YouTube SABR stream download (UMP parts, resume)
    mkvmux.rs             joins WebM / Matroska streams (VP9, Opus) into one WebM with cues
    mp4mux.rs             joins MP4 streams (fragmented or not) into one regular MP4
    protobuf.rs           minimal protobuf reader/writer for SABR messages
    site_grabber.rs       Site Grabber: reads pages, follows links, collects files
  gui/
    mod.rs                main loop, shortcuts, tray, close handling, window icon
    state.rs              data model, settings, queue, scheduler, events, persistence
    manager.rs            download supervisor thread (start/stop/remove/probe/hash)
    ipc.rs                single-instance hand-off over loopback TCP
    video/                video picker, thumbnails, disk estimates, preview and conversion
    refresh.rs            replacement link checks and session renewal
    privacy.rs            Windows profile protection and migration
    safety.rs             completion checks before automatic file opening
    tray.rs               notification-area icon and menu
    system.rs             sounds, Explorer, autostart, virus scan,
                          Windows theme, PAC lookup, dial-up
    clipboard.rs          clipboard monitor
    torrents.rs           torrent files in "Download File Info", torrent settings
    dnd.rs                accepts a link dragged onto the window
    views/                menu bar, toolbar, sidebar, table and all dialogs
  native_host/host.rs     browser native messaging host and registration
  ui/visualizer.rs        console progress display
extension/                browser extension (Chromium and Firefox)
tests/                    integration tests
```

## Known limits

- SOCKS4 is used only for a proxy that comes from the browser; Options set
  SOCKS5.
- DRM-protected streams need content keys or a Widevine device that the
  license server accepts; [FFmpeg](#drm-protected-streams) performs the
  decryption. FairPlay and PlayReady license requests are not built in:
  supply content keys instead. Browser recording of protected playback uses
  [DRM capture assist](extension/README.md#drm-protected-playback) and
  works only where the browser's software DRM path permits capture.
- YouTube videos saved by the first YouTube builds (1.3.0 before the
  regular-MP4 joiner) were fragmented MP4: VLC played them without sound and
  froze after a seek. Download them again.
- A YouTube download captured with the extension needs a fresh browser
  session. If it expires, use **Refresh download address**, play the video
  again and choose the original quality and audio in the video button.
- FTP downloads use one connection, and FTPS (FTP over TLS) is not
  supported.
- BitTorrent: Klippo does not seed a complete torrent and accepts no
  incoming peer connections, so some peers cannot reach it. A change of the
  DHT setting takes effect when Klippo starts again, and a speed limit for
  one torrent applies from its next start. With DHT on, Windows can ask once
  about network access for Klippo (the DHT uses a UDP port); the downloads
  work with either answer. A magnet link without trackers needs the DHT.
  After a restart, a stopped torrent checks its pieces on disk again before
  it continues.
- The Firefox extension is unsigned: load it as a temporary add-on.
- The Site Grabber reads pages one after the other, does not run their
  scripts (links that only a script makes are not found) and does not save
  the pages themselves. The stream grabber is in Tasks > Grab video stream.
- The app has no "turn off computer when done" option.
- Not applicable: registration (Klippo is free and needs no serial number)
  and Internet Explorer integration (Windows 11 has no Internet Explorer;
  Chrome, Edge, Brave and Firefox use the Klippo extension).
