# Klippo browser extension

The extension sends downloads and videos from the browser to Klippo through
the native messaging host `org.klippo.downloader`.

The [Klippo 1.9.5 Windows installer](https://github.com/0xPyAI/klippo/releases/download/v1.9.5/Klippo-1.9.5-windows-x64.msi)
includes both extensions. For a separate download, choose the
[Chromium ZIP for Brave, Chrome, Edge, Opera and Vivaldi](https://github.com/0xPyAI/klippo/releases/download/v1.9.5/Klippo-Chromium-1.9.5.zip)
or the [Firefox ZIP](https://github.com/0xPyAI/klippo/releases/download/v1.9.5/Klippo-Firefox-1.9.5.zip).

![Klippo popup with sample media in light and dark themes and the offline state](../docs/images/klippo-browser.png)

Klippo is an independent project. The extension communicates with the
desktop app on the same PC. It can check media on the original server
and pass the cookies, referrer and user agent needed for a download to
Klippo. See the [privacy policy](../PRIVACY.md) for details.

Store packages (Chrome Web Store, Edge Add-ons, Firefox Add-ons) come from
`package.ps1`; see [STORE.md](STORE.md). The Chrome Web Store package has no
YouTube downloads (the store does not allow them).

## Set up the Windows connection

In Klippo, open **Settings > General > Browser integration**. Select the
browsers you use and click **Install**. If Windows registration is ready,
continue below. Use **Repair** after moving Klippo or if registration is
incomplete. You can also run `klippo.exe install-host` for all browsers.

Under **Browser extension**, choose your browser group. **Download extension**
saves a ZIP from this copy of Klippo, even offline. Click **Show in folder**
to find it. If you already have the bundled files, **Open folder** and
**Copy path** take you straight to the unpacked extension.

With the 1.9.5 desktop app and extension, select **Test connection** in
Klippo and open the **Klippo Integration** popup in the browser you want
to check. Each browser reports its extension version and capture status.
**Connected** indicates a reply in the last minute. If the version differs
after a desktop update, replace the files in your unpacked folder with
the new extension and reload it. Refresh open video tabs to load the new
bar. **Repair** refreshes Windows registration.

The extension has a separate build number. The desktop connection
check and the extension popup compare it with the bundled build, even if
the version labels match. When Klippo says **Update extension**, extract
the matching ZIP into the folder your browser uses and reload. When the
popup says to update Klippo, keep your newer extension. Klippo leaves
your installed browser files untouched.

Use the **1.9.5 desktop app and extension** for live browser progress,
shared presets and confirmation that imports finished. If you use the
standalone EXE, keep it in the folder where you registered it. Both the
EXE and MSI include the same extension ZIPs in **Browser integration**.

## Brave, Chrome, Edge, Opera and Vivaldi

1. Use the bundled `chromium` folder or extract the ZIP to a folder you can
   keep. The browser will continue to use that folder.
2. Open your browser's Extensions page, such as `brave://extensions/`,
   `chrome://extensions/` or `edge://extensions/`. Turn on **Developer mode**
   and click **Load unpacked**. Choose the folder containing `manifest.json`.
3. Open **Klippo Integration** from the browser toolbar and check for
   **Connected**. Reload any video tabs you already had open.

The extension ID is `hkfpllhmbmikkeobmbnggbjloggpibef`. The manifest key
preserves it in both the ZIP and the bundled folder. After updating the
files, click the reload icon on the extension's card.

## Firefox

1. Select **Firefox** in Klippo and save the ZIP or open the bundled folder.
2. Open `about:debugging#/runtime/this-firefox`, click **Load Temporary
   Add-on** and select the ZIP or the bundled `firefox/manifest.json`.
3. Open **Klippo Integration** and check for **Connected**. Repeat step 2
   after restarting Firefox because the add-on is temporary.

The `firefox` folder has the same scripts as `chromium`; only the manifest
differs (Manifest V2). Copy the scripts again after you change them.

Firefox reports a download when it starts. If a direct download finishes
during handoff, its browser copy stays available. For forms, the extension
uses `webRequestBlocking` to note the request route before Firefox announces
the download. The form fields stay in the browser.

## Use

- **Downloads:** the browser's downloads of every file type go to Klippo
  (Options > File types > "Take browser downloads of all file types"; turn
  it off to take only the types in the list). Klippo opens only its
  "Download File Info" dialog, in front of the browser (the main window
  stays in the notification area). Sites in the exception list and web
  pages that the browser saves stay in the browser.
- **[Flaticon icons](#flaticon-icons)** finish in the browser automatically
  in 1.9.5. The 1.9.4 extension needs a site setting.
- **TorUpload** files [finish in the browser](#torupload-downloads) before Klippo imports them.
- **Forms and temporary links** can be single-use. Klippo recognizes
  navigation POSTs, their redirects and common signed or expiring links.
  The browser finishes the transfer and Klippo imports the saved file.
- **Files that a page makes** (`blob:` and `data:` addresses, for example a
  file that a web app builds in the page): only the browser can save them.
  When the browser has saved one, Klippo moves it to the folder of its
  category. The extension removes the browser entry only after Klippo
  confirms a successful import.
- The extension marks downloads from private windows as
  **Private download**. Klippo keeps them out of saved history and exports.
  Resume information lasts until Klippo exits. Saved files and partial
  media can remain on disk.
- A download in a private window uses that window's cookies (allow the
  extension in private windows first: "Allow in Incognito" in Chromium, "Run
  in Private Windows" in Firefox). When Chromium asks where to save a file in
  a private window ("Save As"), a file that a page makes goes to Klippo after
  you answer that dialog.
- The **Download this video** bar appears near the top-right corner as
  soon as Klippo finds a stream, even before playback starts. Move the
  pointer over the video to bring it back. Click the bar to send a single
  stream to Klippo. When several qualities are available, click the bar to
  open the list and press **Esc** to close it.
- The bar is 26 pixels tall at normal zoom. **Full mode** shows
  the label and a close button (**×**) to hide the bar for that video.
  To save more space, open **Settings > General > Download panels > Web players**
  in Klippo and choose **Mini mode**. Click the icon to use the same controls.
- The **toolbar popup** shows whether the desktop app is connected. Use
  **Capture downloads** to turn browser capture on or off. Enable **Show
  media** to see the current tab's video and audio choices. This list is
  hidden by default and updates while the popup is open. Choose **Download**
  next to a stream. If Klippo cannot take it, the row shows an error and a
  **Retry** button.
- Right-click a link, video, audio or image and pick **Download with Klippo**
  to send it. For a TorUpload file page, this opens the page in your browser.
- **Magnet links:** a click on a magnet link goes to Klippo when Options >
  Downloads > BitTorrent > "Take over magnet links in the browser" is on
  (Klippo shows the torrent's files in "Download File Info"). An older Klippo
  does not ask for magnet links: they stay with the browser. When Klippo
  does not answer, the browser opens the link as before. A .torrent download
  goes to Klippo like any other download.
- When Klippo cannot be reached, the browser keeps the download.

### Chart Academy and HLS video players

Klippo Integration 1.9.5 supports players that put their video
inside the open shadow root of an `<hls-video>` element. The bar follows
the current lesson's playlist, even when the inner video uses a temporary
`blob:` address. If the lesson changes while the menu is open, reopen the
bar to choose a quality for the new lesson.

1. In Brave, open `brave://extensions/` and reload **Klippo Integration**
   after updating its files. Refresh the lesson tab.
2. Sign in to the site if needed, play the lesson and hover over the video.
   Choose **Download this video** near the top-right of the player.
3. If the bar is missing, turn on **Show media** in the toolbar popup
   to check all streams detected in that tab. In Klippo, check that
   **Web players** allows M3U8 and that the site is not excluded.

The site must make the playlist accessible. Refresh the lesson to renew
an expired address. The extension skips sign-in pages and JSON errors
returned in place of a playlist. It also supports closed components when the browser exposes them to the extension.
DRM-protected streams can be downloaded with content keys or a Widevine
device in Klippo; recording protected playback in the browser uses
[DRM capture assist](#drm-protected-playback). See
[DRM-protected streams](#drm-protected-streams).

### Finding a video and choosing a soundtrack

The 1.9.5 downloads include extension build `2027010202`. The current
source is build `2027010204`, which adds
[DRM capture assist](#drm-protected-playback) and
[protected stream downloads](#drm-protected-streams). After an MSI upgrade, reload
**Klippo Integration** and refresh the video tab. If you loaded the
extension from a separate folder, extract the new ZIP into that folder
before reloading.

1. Turn on **Show media** in the toolbar. The list starts with eight rows.
   Use **Show more** for the next group. Klippo can show up to 32 page
   suggestions in addition to network streams and their qualities.
   Titles and resolutions come from the player where available.
   **Check** can replace a claimed resolution with the measured one.
   A preview appears only when the browser allows Klippo to read a
   loaded frame or a matching image. Other rows use the media icon.
2. The list rescans the page every four seconds while the popup is open
   and visible. **Refresh** scans immediately. Neither action tests
   suggested links or starts downloads. New player settings take priority
   over a long static list. Klippo discards late lesson responses and
   groups renewed signed links when a stable video ID identifies the
   same resource. A numbered `?revision=10` can replace `?revision=9`
   on the same video path. Two links with only different opaque tokens
   can belong to separate videos and remain separate.
3. For a missing video, expand **Video detection**. It reports player
   and suggestion counts, site exclusions, protected playback, unavailable
   frames or a player waiting for playback. Start playing the video and
   try changing quality if the player has only loaded stream fragments.
   Klippo downloads protected streams when it has content keys or a
   Widevine device ([DRM-protected streams](#drm-protected-streams)).
   **Record a tab** can capture protected playback with
   [DRM capture assist](#drm-protected-playback).
4. For a **From page** or **Embedded player** suggestion, click **Check**
   and review the result before choosing **Download**. The check rejects
   login pages and error text labeled as video. HTTP 206 is accepted
   only for a full range starting at byte zero with a consistent total
   and length. Refresh expired links, sign in on the site if required,
   or wait for the indicated retry time after HTTP 429. A server error
   may clear on a later attempt. Check samples the start of a file and
   cannot guarantee that the entire download will play.
5. For a detected HLS or DASH stream with multiple compatible tracks,
   open **Download this video**, choose **Audio track**, then click
   a quality. The same choice is available in the toolbar. The estimate
   follows the chosen track when byte counts or bitrates are known.
   Changing a soundtrack here leaves the saved site preset unchanged.
   For inline HLS or DASH suggestions, select the soundtrack in the
   toolbar before **Check**. Switching to an unchecked track requires
   another **Check**. Only the chosen pair is requested.

HLS uses site preferences first, then the desktop language list when
there is no site override. For example, `ta` requests Tamil and
`en:description` requests English audio description. Regular audio wins
over commentary or description in the same language unless you choose
a specific mix. A single in-band source cannot expose independent
soundtracks without separate renditions.

Klippo 1.9.5 also respects the manual HLS choice when
loading subtitles and checks for error text delivered as a video.
For manual HLS choices on older builds the extension passes the selected
pair directly. The desktop may then lack the master playlist needed
for subtitles or imported variables.

### Embedded video detection

Klippo 1.9.5 detects more embedded video, video feeds and streamed
MP4 files. It prefers the main DASH soundtrack when multiple mixes match
your language. It also distinguishes cameras, frame rates and color ranges
at the same resolution.
It includes [player recording](#record-one-player) for worker-backed
videos and [selected canvases](#record-a-canvas).
Update the entire extension folder, including `recording.js`,
`drm_capture.js` and `player_recorder.js`. Update the desktop app to 1.9.5 as well to use
low-latency HLS parts, changing initialization files, imported variables,
backup servers, camera angles, multi-period DASH and Smooth Streaming.
The desktop app can also read video feeds in **Find videos** and applies
your audio preferences to links you open directly. With an older desktop
app, the extension disables choices that could save the wrong track or file.
In Brave, visit `brave://extensions/`, reload **Klippo Integration**
and refresh any video tabs you had open.

- **Choose a video.** Start playback and hover over the player. The bar
  follows direct files, HLS, DASH and Smooth Streaming, including
  players in nested open or closed shadow roots. Closed components need
  browser support. Klippo also checks players inserted later, restored
  tabs and pages revisited with Back or Forward.
- **Videos listed before playback.** Open **Klippo Integration** and turn on
  **Show media**. Klippo can list up to 32 suggestions from the main page
  and responding embedded players. It checks Open Graph, Twitter stream
  tags, VideoObject microdata, explicit video preloads, JSON-LD
  `contentUrl`, nested encodings and references within one JSON-LD graph.
  Klippo checks lazy sources on video players, `data-hls`, `data-dash`,
  `data-mp4`, `data-stream-url`, `data-file`, `data-source` and quality
  maps such as `720p`. It checks typed objects, embeds, video download
  links, alternate links and fetch preloads. A player can declare
  `video/mp4` for an address ending in `.php`.
  Klippo reads JSON player settings in `data-config`, `data-options`
  and `data-sources` and eligible GET and POST replies. It can decode
  nested JSON strings, common anti-XSSI prefixes and settings served as
  plain text. Recognized fields include `request.files.progressive`,
  `playbackSources`, `video_versions` and `sourcesByQuality`. For an
  oEmbed video response, Klippo can read a standalone video tag and its
  source links without running or inserting the supplied HTML.
  This includes lesson fields, GraphQL edges, nodes, `videoPlayer`,
  `getLesson`, `getVideo`, `lessonById` and incremental results.
  Fetch can supply multipart GraphQL, server-sent events (SSE), NDJSON
  and JSON text sequences. Klippo checks up to 24 parts or records and
  256 KiB on a Fetch copy for up to ten seconds. It also recognizes
  completed XHR responses, additional JSON Lines types and clip, reel,
  asset and playback API routes. For native EventSource and WebSocket
  connections it samples up to 24 incoming text messages, 262,144
  characters or ten seconds, whichever comes first, across at most
  four active player connections per frame. WebSocket detection uses
  structured video fields from a channel opened by the player, including
  Socket.IO text events such as `playback` and `video:source`. It skips
  outgoing messages, binary frames and chat or notification routes.
  A long response, an unknown field or a missing part can leave a video
  undetected until playback.
  Only known media fields produce suggestions. Klippo never resubmits
  the POST request. Select **Check** next to **From page** or
  **Embedded player**. Klippo rechecks the source frame and tests the
  address without cookies, a referrer or redirects. Then choose
  **Download** beside a confirmed video or quality.
  If the site requires sign-in, play the video to let Klippo detect it.
  Suggestions do not start downloads or appear in one-click presets.
- **Embedded messages and cached videos.** The extension recognizes
  player settings sent by `postMessage` between a parent and its direct
  same-origin frame. It also checks the results of named same-origin
  Cache API lookups the page makes for player settings and playlists.
  It never searches or changes cache contents. Open **Show media** and
  select **Check**. A cache-only address can fail if the server no
  longer serves the file.
- **Video feeds.** In an RSS, Media RSS, Atom or ASX reply, Klippo looks
  for video enclosures, media entries and ASX file references. It skips
  article links, artwork and audio-only items. The desktop app also
  accepts these playlist links in **Find videos**.
- **Inline playlists.** Klippo can suggest video links from SMIL and
  XSPF responses and from HLS masters in player settings, a script,
  a `data:` address or a playlist Blob. A **Video + audio** suggestion
  includes the selected audio track on the same origin as the video.
  **Check** makes one request per track and requires two clear media
  playlists. If the pair cannot be confirmed, start playback. An inline
  playlist can also point to a complete MP4 with byte ranges. Klippo
  checks that the ranges cover one file from byte zero to the reported
  length and verifies a video track. Individual segments and key
  addresses are never offered as inline video links.
- **Inline DASH.** An MPD in a script, a player setting, a `data:` URL or a
  playlist Blob can supply a manifest address through `Location`. For
  a single static period, Klippo can also list whole MP4 or WebM files
  declared with `BaseURL`. Addresses can use CDATA or point to a
  typed file at an extensionless, `.php` or binary endpoint. When several
  tracks match a language, the main soundtrack takes priority over
  commentary or audio description, even if its bitrate is lower.
  You can request a specific mix with `en:commentary` or `en:description`.
  Select **Check** to verify the video header
  and media payload. For separate sound it checks a matching same-origin
  audio file of the same container family. A protected, missing or
  mismatched track prevents the pair from being offered. A segmented
  or changing inline MPD needs a retrievable playlist to download.
  If the player has no accessible file or playlist, try
  [Record one player](#record-one-player).
- **Several players.** The bar checks the frame and the selected source.
  It can associate a player's Blob or media buffer with observed requests,
  read an existing player's source and compare duration and resolution
  across groups of qualities. It can follow HLS variable references,
  DASH mirrors, segment lists and common numbered or timed templates.
  Klippo can follow cloned Fetch responses, early XHR reads, FileReader,
  direct buffer transfers, a rebuilt Blob with a single known source,
  explicit slices, File objects, stream readers, split streams, async
  iterators, `pipeThrough()`, `pipeTo()` with common options such as
  `signal` or `preventClose`, and a new `Response` from an observed stream.
  After a video SourceBuffer opens, Klippo can follow explicit
  `Uint8Array` copies, whole-buffer `set()` writes, and new local
  MessageChannels. It also follows named data fields in structured
  clones. A worker that creates the channel itself, a partial copy or
  data assembled from multiple sources may require confirmation. A shared
  intro or ad is ambiguous. Play into the main video for a unique match
  or check the choices before sending one. For the whole tab, turn on
  **Show media** in the toolbar popup.
- **Renewed links.** When the player refreshes a master playlist, Klippo
  replaces expired qualities, audio links and camera choices. DASH
  updates at the same address replace the previous list, including
  after a browser extension worker restarts. A new signed
  URL with a matching asset ID in the same frame can supersede an old one.
  Clips with different tokens and no reliable ID stay separate, even when
  the name, quality and size match. Klippo keeps the original signature.
  If a selection changes before you click, choose the current stream again.
- **Temporary addresses.** If the browser offers a video context menu,
  right-click the actual video and select **Download with Klippo**.
  For a `blob:` video the command asks that player for the detected stream.
  For a complete MP4 or WebM Blob or a Base64 `data:` video, choose
  **Save local video** before leaving the page. Klippo checks the file
  header and saves in the owning frame. Inline video is limited to
  64 MiB decoded. The browser saves the original bytes. Your capture
  settings determine whether Klippo imports the finished file.
- **Short clips.** Check the file types and minimum size under **Settings >
  General > Download panels > Web players**. Small background requests and
  individual stream segments are filtered separately.

Klippo can identify a playlist by its response type, filename or a
matching player source. It checks the video, its wrapper and their
`<source>` tags. A lazy-loaded `data-src` address can appear as a
suggestion before playback. The floating bar waits for matching player
activity. Captions and stream segments do not
become extra videos just because their links mention a playlist.

A resource observer watches for playlists that arrive after playback
starts, including preloaded links. For a player that has no declared
source, Klippo looks for one unambiguous playlist in the same frame.
A video can use a `MediaSourceHandle` from a dedicated worker. That handle
identifies a player but carries no download URL. Downloading needs a
matching HLS or DASH stream. If the browser supports player capture,
[record the player](#record-one-player) directly even without a manifest.

For eligible GET responses from Fetch or XMLHttpRequest, the extension
can identify playlist contents even on an unnamed endpoint. It checks for
HLS tags before offering a generic `.m3u` list as video. It can reuse
qualities, audio choices and timing from the player's original response.
After redirects it resolves relative links from the final playlist address.
It also recognizes an XMLHttpRequest that returns a DASH XML document.
The page passes the camera labels and the presence of alternate locations
to the extension. Network playlist updates omit the contents of DASH
`BaseURL` elements. A manually checked inline manifest can instead supply
a complete file address as a suggestion.

For generic binary GET responses, Klippo checks unnamed addresses and
common endpoints such as `.php`, `.bin`, `.dat`, `.blob`, `.raw`, `.file`,
`.asset`, `.media`, `.data` and `.srv`. It starts with up to
64 KiB of the header. For a declared leading MP4 index or padding box,
it can inspect up to 4 MiB in at most five extensions of that sample.
It can also read a trailing MP4 index from a player-owned buffer,
Blob or matching byte range. This includes padding before `ftyp`,
classic MOV without `ftyp`, extended 64-bit MP4 boxes and a final
zero-size `mdat` following a video index when the total size is unknown.
It distinguishes WebM from Matroska and looks for video in AVI, FLV,
MPEG program streams, WMV, 188-byte TS and 192-byte M2TS. The transport
stream check requires a complete response with a known length, a program
map and video packets. WMV needs a matching ASF file header, video stream
and data object. A complete fragmented MP4 in a player-owned buffer,
Blob or stream needs a video index, matching track IDs and ordered
media fragments. This includes readers, async iterators, pipes, split
streams and new responses wrapped around those streams. Klippo skips
the media payload while checking up to 4 MiB of headers and indexes.
The stream must finish within the 30-second browser response window
and match the declared length when one is available. Klippo requires
multiple video fragments or a closing fragment index. Partial responses,
standalone initialization files and known playlist fragments are excluded
from this fragmented MP4 check.
Separate observations must match the signed address, file size and
available validator in the same document. An
initial browser response is required. No extra download is made.
Missing ranges, inaccessible indexes and isolated fragments can leave
a file unidentified.

The page reader accepts up to 512 KiB of playlist data and stops reading
a Fetch copy after 2.5 seconds. If the page reader cannot see a response,
such as a native player or a request made inside a worker, Klippo can
inspect a known playlist separately. That fallback stops at 8 MiB or 15
seconds. A site can still refuse a second request. Reusing a playlist
for detection cannot renew an expired link on its own. Refresh the
player to get a replacement from the site.
A stream can still appear without individual qualities.

A `MediaSource` buffer, a camera and a WebRTC feed are not complete
downloadable files. Some sites use short-lived links, inaccessible frames
or private APIs. Protected media is unsupported.

The panel can run in blank, inline and blob frames created by matching
web pages when the browser permits it. For the browser rules, see
[Chromium content scripts](https://developer.chrome.com/docs/extensions/develop/concepts/content-scripts#inject-into-related-frames)
and [Firefox content scripts](https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts#match_origin_as_fallback).

### Browser transfers and recovery

The [Chromium](chromium/) and [Firefox](firefox/) extensions in Klippo
1.9.5 can let the browser finish downloads that require the original
session. Klippo imports the file after the browser finishes.

1. Open **Klippo Integration** on a site that needs the browser to save
   its files. Enable **Always finish in browser** for that hostname.
   Leave it off to use automatic detection. Start the download from the
   site and keep the browser open with capture enabled.
2. With Klippo open, **Browser downloads** shows the
   filename, received bytes, speed and pause state. A known total enables
   a percentage and an estimated time remaining. Pause and resume in the
   browser. Private transfers display a generic name.
3. Open **Capture activity** to see the last six decisions, including
   skipped file types, exceptions, web pages and connection failures.
   **Resume in browser** uses the same interrupted browser job when it can
   resume. **Retry import** reuses an existing completed file. The popup
   keeps up to eight recovery options in the current browser session.
   Private downloads have no activity log or recovery buttons.
4. If the desktop is offline, reconnect it before retrying. If an older
   host accepted the request without confirming the import, check Klippo
   and the destination folder first. The browser entry can remain after
   the file has moved. For a web page or expired link, return to the
   original site and start a fresh download.

**How Klippo handles temporary links**

- The extension recognizes more temporary query names, including
  `token`, `expire`, `access_token`, `auth_key` and `X-Amz-Credential`.
  It also lets the browser save explicit attachments with private
  or no-store caching, or with responses that vary by cookie or
  authorization. Inline video playback keeps its normal media detection.
- **Always finish in browser** follows the chosen site through observed
  clicks, right-click downloads and redirects, even if the final file
  comes from a different host. It does not add that host to your settings.
  Some sites hide the source entirely. If a direct request fails, enable
  the setting on the page where you click Download and try again.
- The popup checks the current browser job before offering recovery.
  A completed job can show **Retry import** even after a missed event.
  Turning **Capture downloads** off clears pending imports and recovery
  actions. The browser keeps saving its files. Already submitted imports
  can finish.
- If the browser finishes a direct download during handoff, or Klippo
  cannot confirm cancellation, the browser entry stays visible.
  Check both Downloads and Klippo before starting another copy.

### One-click video presets

Open **Site preset** on a regular website. Choose the quality, preferred
format and optional audio languages such as `ta, en`, then click **Save**.
Klippo uses the page hostname and treats its `www.` form as the same site.
Other subdomains can have separate preferences. Presets are shared with
**Find videos** in the desktop app.

When an eligible stream is available, the **Download** button shows the
actual choice. It works even with **Show media** off. Enable **Show media**
to pick another quality. Available formats and language tracks vary by
source. **Reset** restores your desktop defaults. Preset editing and the
per-site browser switch are hidden on private tabs.

### Instagram Reels

Use the 1.9.5 extension. If you just upgraded, reload the extension and
refresh the Instagram tab.

1. Play the Reel with sound for a few seconds.
2. Open **Download this video** or turn on **Show media** in the popup.
   Choose a video marked **with audio**. **Audio only** saves just the sound.
3. Start the download in Klippo. For separate tracks, the estimate covers
   both transfers. Klippo joins them into one MP4.

Klippo checks the video for embedded sound and matches separate MP4 tracks
by the Instagram asset or video ID in the same tab. Small soundtracks can
arrive as video files on another server. A shared folder or similar length
alone cannot identify the right Reel.

**Video only · audio not matched** means Klippo could not identify a
soundtrack for that video. Open the Reel in its own tab and play it with
sound again. If the browser never loads a matching track or the identifying
information is missing, choosing that row saves only the picture. The
one-click video preset waits for a choice with sound.

### Flaticon icons

Flaticon can reject a second request for a numbered icon download with
**HTTP 403 Forbidden**. Use the site's **Download** button on the icon
page and choose the format there. Keep **Capture downloads** on until the
file finishes.

- **Klippo 1.9.5** lets the browser finish numbered icon downloads
  automatically. Reload the extension and refresh the Flaticon tab
  after upgrading.
- **Klippo 1.9.4** users can enable **Always finish in browser** in
  the popup on Flaticon before trying again.

The extension sends Klippo the completed file for import. It keeps the
matching public icon page without its search parameters when available.
Site exceptions and file type filters still apply. Check the browser's
Downloads list if the icon stays there. For a previous failure, start a
fresh download from the site. Retrying the old numbered URL can fail again.

### TorUpload downloads

Use the 1.9.5 [Chromium](chromium/) or [Firefox](firefox/) extension.
In Brave, load the Chromium folder from `brave://extensions/` or reload
the extension if it already uses that folder.

1. Check that the popup shows **Connected** and **Capture downloads** is on.
2. Open the TorUpload file page and follow the site's prompts. Complete
   any CAPTCHA and wait for the final download button.
3. Start the download and follow progress in the browser or in Klippo.
   Klippo skips the initial **Download File Info** dialog for this transfer.
4. Once the browser finishes saving the file, Klippo imports it under its
   final filename. If Klippo is offline or declines the file, check your
   browser's downloads list. Interrupted downloads stay in the browser.

This preserves the original request without repeating the form or
fetching a temporary link twice. The extension remembers pending imports
in browser session memory so they survive a background worker restart.
Keep the browser running and capture enabled until the file finishes.

### Playlist folders

In Klippo, open **Settings > Downloads > Video
streams > Group videos by** and choose **Playlist** or **Channel / Playlist**.
When a YouTube page identifies the current playlist and video, the bundled
extension passes the playlist title along with the channel. It keeps the
download address specific to the selected video. If the playlist title
is missing or belongs to a previous page, Klippo skips the playlist folder.

### Chapters and live recording

Use the 1.9.5 desktop app and its matching extension. If a control is
missing after an update, [check the connection and extension version](#set-up-the-windows-connection).

- **Save chapters.** When a YouTube video supplies chapter markers or a
  timestamped description, look for the chapter count next to a quality.
  Choose a quality or **Audio only**, then expand **Choose chapters** in
  **Download File Info**. Klippo downloads the full source once and uses
  FFmpeg to save the selected MP4 or M4A clips. Use the bundled extension
  for YouTube support. See [how to save individual chapters](../README.md#save-individual-chapters).
- **Record a live stream.** Choose **LIVE · Record** in the browser, then
  **Record live** in Klippo. Click **Stop & save** to finish early.
  [Live recordings](../README.md#record-a-live-stream) have no fixed size
  and cannot be resumed.

### Record one player

For a video you have permission to record, start playback and hover over
the video. Select the red circle labeled **Record this player** beside
the download button. If there is no downloadable stream, **Record this
player** can appear directly on the bar.

1. Leave **Include player audio** checked for sound. A missing track
   prevents recording until you choose a silent recording or restore audio.
2. For long videos, enable [disk mode](#recording-storage) when offered.
   Choose **Start recording**. Only the selected player's video and
   optional audio are encoded into a new WebM.
3. **Pause** skips part of the video. **Resume** continues. Pausing
   playback pauses the recorder automatically. A manual pause stays
   paused when playback restarts.
4. Choose **Stop and save** before navigating away. An ended player or a
   change of source also ends the clip. With memory recording, check
   your browser downloads and use **Save again** if needed before closing.

The browser must allow capture from that player. Cross-origin restrictions,
some embedded players and browser settings can prevent it. For permitted
content you can try [recording the tab](#record-a-tab). The player recorder
excludes device and call streams and sites excluded in the panel settings.
For protected playback, build `2027010204` asks to share the current tab and
crops it to the player; see [DRM-protected playback](#drm-protected-playback).
It never starts tab sharing without your click.

### Record a canvas

For permitted video rendered on an HTML canvas, open **Klippo Integration >
Select a canvas**. Point to the canvas within 30 seconds. You can also
hold **Shift** while moving the pointer over the canvas. Press **Esc** to
cancel selection. No recording starts when you move the pointer.

1. Select **Record this canvas**, then **Start recording**. For longer
   clips, choose [disk mode](#recording-storage) before starting.
2. Use **Pause**, **Resume** and **Stop and save** as for a video player.
   The WebM contains only the selected canvas at up to 30 frames per
   second. It has no audio. To include sound, use [Record a tab](#record-a-tab).

The canvas must be visible and WebM must be enabled in **Web players**.
Camera or call streams in the same frame prevent selection. Protected
playback does not block selection, but EME-protected frames cannot be drawn
to a canvas, so the canvas recording never contains DRM video. Browsers can
block capture of cross-origin content. Replacing the canvas ends the clip.

### Record a tab

For video you have permission to record, open **Klippo Integration >
Record a tab**. This opens a visible recorder. The extension does not
start sharing automatically.

1. Leave **Include tab audio** on for sound. Click **Choose a tab**, select
   the browser tab playing the video and enable tab audio in the browser
   picker. A silent recording requires clearing **Include tab audio** first.
2. Confirm the preview. For long sessions, enable [disk mode](#recording-storage)
   if available. Choose **Start recording**. The preview stays muted
   to prevent echo. Everything shown in the shared tab is captured.
3. Use **Pause**, **Resume** or **Stop and save**. **Discard** asks before
   deleting unsaved video. Ending sharing also stops an active recording.
4. Keep the recorder open until it says **Saved**. If the browser
   download is canceled or interrupted, **Save again** retries it.

The browser must provide a verifiable tab share and a WebM encoder.
Some Firefox versions or system configurations only offer windows or
screens. Klippo rejects these and never requests microphone input. The
sound option requires a live tab audio track. A muted player can still
produce silence. Sharing ends if a required track stops. Protected
playback is captured with [DRM capture assist](#drm-protected-playback).

### DRM-protected playback

Extension build `2027010204` adds **DRM capture assist** to **Record a tab**
and **Record this player**, and helps Klippo save protected streams with
[content keys or a Widevine device](#drm-protected-streams). It lets you
record or save protected playback that you have permission to keep.

- **Record a tab.** Open the popup on the tab that plays the video and
  choose **Record a tab**. Share that same tab in the browser picker. While
  the tab is shared, Klippo applies inert styles to protected video elements
  in that tab (`filter: blur(0px)`, `backdrop-filter: blur(0px)` and
  `transform: translateZ(0)`) and restores their earlier style when sharing
  or recording ends. The popup tells the recorder which tab it was opened
  on, and only that tab receives the assist. With these styles, Chromium
  composites software-protected Widevine (L3) video on the normal page
  surface, so tab capture includes the picture instead of black.
- **Record this player.** On a protected player, **Start recording** asks
  for the current tab with **preferCurrentTab**, crops the tab capture to
  the player with Region Capture (`CropTarget`) and records tab audio.
  Chromium desktop is required for this crop. If the browser lacks Region
  Capture, the page is in a restricted embedded frame, or you choose another
  tab, Klippo keeps the panel in Preview and asks you to share this tab or
  use **Record a tab**. Players that attach a `MediaSource` or
  `MediaSourceHandle` through `srcObject` are supported. **Include tab
  audio** controls the sound; clear it for a silent recording.
- **Software Widevine first.** A main-world hook reports the EME key system
  and PSSH and rewrites hardware robustness requests (`HW_*`) to software
  `SW_SECURE_CRYPTO`. When a player asks for PlayReady or FairPlay, Klippo
  checks whether the browser can play software Widevine and offers it
  instead, so multi-DRM players choose Widevine L3 where capture works.
  Sites that only accept PlayReady keep PlayReady. The hook does not change
  pages that do not use EME, and a browser without Widevine probe support
  keeps the original key system.
- **Downloads and live streams.** With DRM credentials in Klippo, protected
  HLS and DASH rows (live or finished) are no longer disabled. The extension
  attaches DRM metadata from the manifest and from the page's EME/license
  requests and passes it to the desktop app. See
  [DRM-protected streams](#drm-protected-streams).
- **Limits.** Hardware-protected playback (for example PlayReady SL3000 or
  Widevine L1, and PlayReady-only sites) stays black in captures; the
  assist cannot help there. The assist and key-system preference rely on
  Chromium behavior that browser updates can change. Recording is real-time
  WebM, so it re-encodes the picture and can lose quality compared with the
  source. Firefox's content scripts do not provide Region Capture, so
  protected **Record this player** is Chromium-only. Canvas recordings never
  contain EME-protected frames, but a canvas on a protected page can still
  be selected.

### DRM-protected streams

Extension build `2027010204` enables protected stream downloads when Klippo
reports **DRM: true** in its configuration (content keys or a Widevine
device are configured). Extension build `2027010204` and desktop source
require FFmpeg for decryption and the desktop changes in this repository.

- The extension reads DRM metadata from DASH `ContentProtection` (system
  UUIDs, `cenc:pssh`, `Laurl`, protection scheme) and from HLS
  `#EXT-X-KEY` / `#EXT-X-SESSION-KEY` (system key format, PSSH data URI,
  `SAMPLE-AES` scheme). A `drm_main.js` hook reports
  `requestMediaKeySystemAccess` key systems and
  `MediaKeySession.generateRequest` PSSH data. A page hook reports POST/PUT
  requests whose body is a raw Widevine `SignedMessage` license request
  (`08 01 12` protobuf start or `CAES` base64) with the URL and request
  headers. Each hint is kept in memory for the tab for up to 30 minutes and
  cleared with the tab.
- When Klippo has credentials, protected HLS/DASH rows show **DRM-protected
  · Klippo decrypts with your content keys or Widevine device** instead of
  being disabled. Clicking **Download** passes `drm` (system, PSSH,
  license URL and headers, scheme) to Klippo. **Record live** works for
  encrypted HLS/DASH too. Without credentials the rows stay disabled as
  before, and **Record a tab** still captures protected playback.
- Captured license headers stay in the extension until the download is
  sent. Klippo uses them, the page cookies and referer for its own license
  request with your device. Klippo retries with privacy mode (encrypted
  client ID using the server's service certificate) when the plain request
  is refused. Sites that wrap the Widevine challenge in a custom JSON or
  proprietary protocol, or license servers that require a hardware-backed
  device, may need manual content keys in Klippo. Encrypted MPEG-TS
  segments and YouTube DRM films are not decrypted by the stream
  downloader.

### Recording storage

- **Memory mode** is the default. It stops at about 512 MiB, including
  the last chunk, and saves through your browser.
- **Write to disk while recording** removes that file size limit.
  With a supported file picker, choose the output WebM at Start.
  Klippo writes chunks in order and finalizes the file when you stop.
  Direct writes bypass browser downloads and the desktop import queue.
- If the picker is unavailable, **Record a tab** can use temporary
  extension storage where supported. Save the WebM through the browser
  when you stop. Leave enough free space for the temporary file and
  final copy. This option never writes to the website's own storage.
- Disk space, storage quotas and drive speed still apply. If more than
  32 MiB of writes are waiting, recording stops to finish the queue.
  A disk error can prevent saving. Keep the page open until saving
  finishes. Closing it early can lose the recording.

## What the video button finds

The [size labels](../README.md#how-klippo-reports-file-sizes) distinguish
direct file sizes from transfer estimates such as `~45.30 MB to download`.
For HLS, Klippo uses complete byte ranges or the playlist's average bitrate
and duration. A peak bitrate alone gives **Size unknown**. When tracks are
separate, the estimate includes both video and audio. Joining tracks or
saving the stream as MP4 can change the final size.

- Direct files (MP4, WebM, MKV, MOV, FLV, MP3, M4A, ...) that a page plays,
  with the picture height, codec, file size and length, for example
  "720p · H.264 · MP4 · 45.30 MB · 3:12". The extension reads these details
  from the first 64 KB of the file (`media_head.js`: MP4, also with the
  index at the end or fragmented, and WebM). A file without a sound track
  says "no sound in this video"; a file with only sound is "Audio only".
- Files that a player loads in parts named in the address (Facebook and
  Instagram: `bytestart`/`byteend`; `range=0-1048575`) are one entry, and
  Klippo downloads the whole file.
- HLS and DASH rows show the frame rate and SDR, HDR or Dolby Vision
  when declared. A DASH menu can list both **1080p · H.264 · 30 fps**
  and **1080p · HEVC · 60 fps**. The desktop app keeps that
  choice through download. If the encoding disappears, choose again.
  An older app may only support the highest bitrate at that height.
- For HLS streams (`.m3u8` or a confirmed HLS `.m3u`), the button lists each quality and its codec.
  Finished streams show duration and an estimated size when available.
  Supported broadcasts show **LIVE · Record**. If the quality has a separate
  audio playlist (`#EXT-X-MEDIA:TYPE=AUDIO`), the entry says **with audio**
  and Klippo joins the tracks. Audio already carried in the video
  participates in language selection, so an optional dub can remain
  unselected. **Audio only** follows the video qualities even at a higher
  bitrate. Seek-only HLS playlists and image storyboards are hidden. **No sound in this video** means the source is silent.
  Klippo joins fragmented MP4 (CMAF) into one MP4. By default, MPEG-TS
  streams with H.264 video and AAC audio become MP4, and AAC-only streams
  become M4A. Other MPEG-TS codecs stay in `.ts`. Klippo expands
  `#EXT-X-DEFINE` names, values and query parameters, including parent
  variables explicitly imported by a quality or audio playlist.
  For `TYPE=VIDEO` groups, choose a named camera angle in the extension
  or the desktop picker. Each camera keeps its associated audio.
  A new `#EXT-X-MAP` or an
  initialization section following a discontinuity can start a new
  section. Each used header contributes to the byte-range estimate.
  **FFmpeg** joins compatible sections on disk. A recording that cannot
  be joined can leave separate files. Update the desktop app when the
  extension marks a stream unavailable.
- Low-latency HLS recording follows
  completed `#EXT-X-PART` entries and byte ranges. Klippo ignores preload
  hints, waits for full segments for AES-128 streams and uses the full
  parent when parts are missing. **Stop & save** retains complete parts.
  A playlist that ends with completed parts can include them in the saved
  video. Klippo requests a full playlist without the changing `_HLS_msn`,
  `_HLS_part` and `_HLS_skip` delivery parameters.
- Klippo skips HLS segments marked `#EXT-X-GAP`.
  Missing material is reported and excluded from the byte-range total.
  If a live track expires, Klippo can reread its master and continue from
  a unique replacement that preserves the track. A standalone child URL
  without a usable master cannot renew itself. An unmarked timeline jump
  or an ambiguous match can still end the recording early.
- Klippo can follow a moved HLS track or try a
  backup declared by its master. It requires a matching stable variant
  or rendition ID for different paths. Up to seven alternatives are
  considered. For failed segments in a finished video the timelines,
  initialization layout and byte ranges must agree. This recovery is limited to clear
  playlists without gaps or section changes.
- DASH manifests (`.mpd`) can offer both MP4 and WebM for a given height.
  Klippo lists named viewpoints separately at the same
  resolution. The chosen camera must remain available across periods.
  The desktop app can try up to eight locations per track, including
  the primary. It respects the inclusive `endNumber` limit.
  Klippo pairs MP4 with compatible MP4 audio and WebM with WebM audio.
  The picker skips preview tracks and recognizes audio by its codec,
  sample rate or content component when the MIME type is missing.
  If the only audio requires a different container, **MKV (FFmpeg)**
  identifies the output. Compatible tracks are joined without
  re-encoding. Language changes update the transfer estimate.
  Klippo supports SegmentTemplate, SegmentTimeline, SegmentList and single
  files per stream. For finished multi-period DASH, the desktop app
  needs FFmpeg. Klippo matches tracks across periods and weights
  bitrate by duration when estimating the transfer. The extension
  disables live and multi-period DASH on an older desktop build.
- **Smooth Streaming** links such as `.ism/Manifest`, `.isml/Manifest`
  and `.ismc` use the quality menu and the live record action. Klippo
  supports clear H.264 video and compatible AAC-LC
  audio with a chunk timeline. It generates MP4 headers locally.
  Other codecs, protection and incomplete timelines can prevent saving.
- [Instagram Reels](#instagram-reels) can pair video and sound from different
  folders or servers when the tracks share a matching identifier.
- For other split files, Klippo checks compatible containers, frame,
  folder, track names, duration and lesson, recording, file, course or
  asset identifiers.
  Rotating signatures are ignored when comparing IDs. For example, `lesson-video.mp4`
  and `lesson-audio.m4a` can match. Conflicting names, a duration
  difference over a second or several ambiguous tracks prevent an
  automatic match. A video with its own sound keeps it.
- For YouTube videos, Shorts and YouTube Music, the bundled extension
  lists supported qualities, estimated transfer sizes when available and
  **Audio only · M4A**. Klippo joins H.264 or AV1 video and AAC audio into
  MP4, or VP9 video and Opus audio into WebM.

### How YouTube works

YouTube's web player gets no plain file addresses: it streams with SABR, a
protocol where it POSTs a protobuf request to `googlevideo.com/videoplayback`
and receives a UMP stream. A direct `videoplayback` address serves only its
first megabyte to other programs. So the extension records the player's own
SABR request (`background.js`, `webRequest.onBeforeRequest` with the request
body); that request already carries the player's `n` value, the stream
configuration and the proof-of-origin token. `youtube_main.js` reads the
format list from the player in the page. Klippo (`src/core/youtube.rs`) then
sends the request again with the chosen formats and the playback position
moved forward until all segments have arrived, and `src/core/mp4mux.rs`
joins the two streams into a regular MP4 (full sample tables, so VLC and
other players seek and play the sound correctly).

- Start playing the video (a second is enough) before you choose a quality;
  until then the qualities are listed but marked.
- The recorded session expires after some hours. If a paused YouTube
  download fails with "session has expired", open the video page again and
  start the download from the video button.
- Dubbed audio and subtitles: `youtube_main.js` also reads the audio tracks
  (`audioTrack` of each format) and the caption tracks. YouTube can ask for a
  token (`pot`) for subtitles that only the player makes; the token is bound
  to the video. When subtitles are on in the player, `background.js` sees the
  player's own `api/timedtext` request and keeps its token for that video.
  Klippo then saves the chosen languages as SRT files. Without the token,
  "Download File Info" asks you to turn on subtitles (CC) in the player and
  choose the quality again.

## Stream limits

- Live recording needs an accessible HLS playlist, a Smooth Streaming
  manifest with explicit chunk times, or DASH with a timed segment list,
  timeline or duration-based template and availability start time. Consecutive live DASH periods require clear time boundaries and
  compatible codecs, resolution, language and audio role. **FFmpeg** joins
  their local files. If the stream skips a period or changes format,
  Klippo keeps what it has recorded and warns you. The bundled YouTube
  integration uses HLS for live streams. Live SABR is unsupported.
- Klippo supports AES-128 HLS. DRM-protected HLS (SAMPLE-AES, Widevine,
  PlayReady) and DASH streams can be saved with content keys or a Widevine
  device; see [DRM-protected streams](#drm-protected-streams). Other DRM
  systems need manual content keys. Recording protected playback in the
  browser uses [DRM capture assist](#drm-protected-playback).
- Klippo prefers AAC audio. It can also join AC-3 and E-AC-3 audio in
  MPEG-TS or packed audio streams.

## Tests

From the repository root, run the tests with Node 20 or later. They use a
simulated browser API to check media detection, HLS players in open shadow
roots, lesson changes, quality selection, Instagram audio matching,
size estimates, chapter markers, live streams, the popup, site preferences,
redirects, session-bound attachments, failed cancellation, reused download IDs,
progress reporting, confirmed imports, interrupted transfers and update warnings.

```powershell
node --test extension/tests/
```

The [player tests](tests/player-coverage.test.js) use sample media and a
simulated desktop connection. They check the selected stream, referrer,
quality and separate audio, including when the player or tab changes.
The [capture tests](tests/capture-methods.test.js) exercise closed
components, worker playback, late resources, playlist reuse and page
suggestions without contacting a real video host. The [additional tests](tests/additional-capture.test.js)
cover binary video signatures and audio-only controls, padded MP4 and MOV,
byte ranges, streaming JSON, iframe messages, WebSocket and Socket.IO
events, Cache API hits, video feeds, paired HLS and inline DASH soundtracks,
fragmented MP4, WMV, M2TS, buffer transfers, cloned responses, Blob and
stream readers, DASH quality changes, previews, mirrors and shared intros. The [player recorder tests](tests/player-recording.test.js)
and [tab recorder tests](tests/recorder.test.js) simulate canvas selection,
worker-backed players, player tracks, file pickers, disk writes and interrupted saves without sharing real tabs.
The [DRM capture tests](tests/drm-capture.test.js), [DRM stream tests](tests/drm-stream.test.js) and recorder tests check
the assist lifecycle, tab targeting, Region Capture errors, tab audio,
style restoration, manifest DRM metadata, EME hook reports, license request
detection, DRM-capability gating and DRM metadata in download messages. As
with recording itself, these tests simulate browser capture APIs and cannot
prove that a particular browser or license server will accept a device.

The default is Chromium. To exercise the Firefox background script, set
`KLIPPO_BACKGROUND` to `extension/firefox/background.js` before running
the same command. A separate test checks that the shared scripts match.
Before distributing an extension change, increase `EXTENSION_BUILD` in
both copies of `background.js`. The desktop build checks that the two
values agree and embeds the revision alongside the extension ZIPs.
