# Privacy policy

This policy covers the Klippo download manager (`klippo.exe`) and its browser
extension "Klippo Integration" (Chrome Web Store, Microsoft Edge Add-ons,
Firefox Add-ons, and the unpacked folders in `extension/`).

## What the extension reads

To hand a download or a video from the browser to Klippo, the extension reads:

- the address of the download, link or video, and the address and title of
  the page it is on (the referrer). Video downloads can include the channel,
  duration, quality, estimated size, poster address and live status.
- the cookies of the site that serves the file, the browser's user agent and
  its proxy setting, so that Klippo can fetch the file like the browser;
- the method, origin and path of form navigations, browser-managed
  attachments and redirects. In version 1.9.5, up to 64 recent
  routes can match for two minutes in memory. These matches exclude
  query strings, fragments and form fields. The extension checks response
  headers for private caching and cookie or authorization dependencies.
  Form downloads stay in the browser without sending form fields to Klippo.
- the responses of the pages you visit, to find video and audio streams and
  file downloads to offer.
- video and audio elements, their source addresses and playback events,
  including videos inside open and browser-accessible closed shadow roots
  and frames created by a web page. Klippo uses browser frame IDs and
  references to media sources created by web workers to match a player
  to its stream. Automatic detection never starts tab sharing or recording.
  The extension can match a Blob or media buffer to a player request using
  local object references and the player's selected source. This includes
  cloned Fetch responses, XHR response getters, FileReader, transferred
  buffers, Blobs and Files assembled from known parts, byte-array copies,
  slices, stream pipelines and Response objects created from a recognized
  source. The matching step uses weak references to these objects.
  When a video SourceBuffer opens, Klippo can follow transfers through
  new MessageChannels in that frame. It tracks the sequence, named field
  paths and media addresses for up to 32 pending transfers per direction
  on at most 24 channels. The matching listeners detach after 30 seconds
  without a media transfer or when the page is hidden. Klippo does not
  save message bodies or transfer video buffers to another process for
  matching. It can check a
  local Blob or inline Base64 video's header and index to see whether
  the browser can save it as a complete file. Base64 video is decoded
  locally in the frame. These bytes do not go through page events or
  to the desktop app during detection.
  Temporary and inline frames use a web page address as the referrer.
- browser resource timing entries. The extension watches new entries and
  checks recently buffered ones for late or preloaded playlists. It keeps
  up to 32 candidate records per frame, using addresses, request types,
  content types, timing and available status codes. It drops records older
  than two minutes on the next check and clears them on page hide.
  The desktop app does not receive a history of resource entries.
- eligible GET responses made by a page through Fetch and XMLHttpRequest.
  A page script checks up to 512 KiB for playlist data. It passes selected
  HLS, DASH or Smooth Streaming fields, including media addresses,
  through a local page
  event that other scripts on that page can observe. Klippo excludes key
  URLs and license data from this event. It stores the resulting media
  entries in browser session storage when available. It does not save
  raw playlist bodies. For DASH XML documents, camera labels and
  viewpoint identifiers, codecs, frame rates and HDR information can
  cross this event. Network manifest mirror URLs remain in the page.
  To suppress identical bursts the page can hold up to eight compact
  DASH descriptions of at most 16,384 characters each until replacement
  or page hide. Smooth Streaming quality information omits codec initialization
  data and media templates. For low-latency HLS the page event reports part
  durations without the part addresses. Private initialization queries
  stay in the page. For up to 32 playlists, the page reader can compare
  consecutive initialization declarations to detect a header change.
- samples from eligible binary GET responses, including unnamed addresses
  and endpoints such as `.php`, `.bin`, `.dat`, `.blob`, `.raw`, `.file`,
  `.asset`, `.media`, `.data` and `.srv`. The page reader inspects
  up to 64 KiB at the start and at a trailing MP4 index. When a leading
  MP4 index or padding box declares a larger size, the reader can extend
  its initial sample up to 4 MiB. For a fragmented MP4 already read
  by a player, Klippo can inspect up to 4 MiB of box headers and index
  data in that buffer, Blob or stream, skipping media payloads. A stream
  check follows chunks the player reads, including through a pipe or
  wrapped response. At most four such checks run per frame for up to
  30 seconds each. They make no extra network requests. It can match
  separate ranges by address, size and an available ETag or modification
  time. Up to eight pending entries per frame can hold an offset or
  64 KiB of a suffix in memory. Entries expire on the next range check
  after 30 seconds or on page hide. The event reports only addresses
  and media type. The worker requires a matching browser response within
  30 seconds and keeps at most 32 recent candidates per tab.
- video fields from eligible player JSON responses to GET and POST,
  including nested lesson and incremental GraphQL responses. The page
  reader can match a pending GraphQL path to a later result within
  the same response. The extension also inspects player updates in event
  streams, newline-delimited JSON and JSON text sequences. It reads up to
  24 records or multipart sections. It samples a Fetch copy for at most
  ten seconds and attaches temporary listeners to at most four native
  EventSource or WebSocket connections per frame for up to ten seconds.
  Player, GraphQL, lesson and similar WebSocket routes can supply
  incoming text messages, including named Socket.IO video events.
  The reader skips outgoing and binary messages
  and excludes chat, inbox, notification and account routes. It never
  opens another player connection or reads or replays POST bodies. Text and
  Fetch responses have a 256 KiB limit. Native event messages have a
  combined limit of 262,144 characters per stream. Structured XHR replies
  and nested JSON settings are inspected using a bounded set of player fields.
  Standalone video tags in oEmbed responses are read as text only.
- incoming player settings sent by `postMessage` between same-origin
  parents and direct child frames. Each frame processes up to 24 eligible
  messages per ten seconds, with a combined text limit of 262,144
  characters. The reader keeps only recognized media hints.
- named same-origin Cache API matches already requested by the page.
  Klippo examines copies of eligible responses up to 256 KiB for player
  settings and video feeds or 512 KiB for playlists. It never opens,
  enumerates, reads unrelated entries from or writes to a cache.
  A cache hit can only supply a suggestion for manual checking.

  Up to 32 source hints per frame can be reused for two minutes.
  Opening **Show media** also checks main-page and
  embedded player metadata, including Open Graph, Twitter stream, JSON-LD,
  VideoObject microdata, lazy player attributes, video preloads and embedded
  JSON settings. Video enclosures in RSS, Media RSS, Atom and ASX, as
  well as SMIL, XSPF, inline HLS and inline DASH can supply media
  links, including complete video and audio file addresses.
  Selected addresses, media types, the byte count of a single-file
  playlist and separate HLS or DASH audio links can pass through local
  page events visible to scripts in that frame. Display fields can
  include titles, height and poster addresses. Inline HLS and DASH
  suggestions can include up to 16 audio choices with their names,
  languages, roles, default and accessibility flags, container, codecs
  and bitrates. The worker applies your saved preference or explicit
  choice and only checks the chosen pair.

  While the toolbar popup is visible with **Show media** on, Klippo
  rescans the tab every four seconds or when you choose **Refresh**.
  The popup receives up to 32 page suggestions, player counts and
  detection information such as a site exclusion or protected playback.
  A preview can use a frame from the corresponding video or an image
  already loaded on the page. Klippo draws a 144 × 81 JPEG in memory
  when permitted, reuses it for up to 30 seconds and never requests a
  remote poster for these previews. These images stay in the browser
  and are excluded from session storage and desktop download messages.
  To ignore late responses after navigation, the extension tracks up
  to 1,024 active browser request IDs with their tab and navigation
  state in memory.

  Checked media entries can include the video title, quality and source
  page in the browser session alongside the selected media address.
  Raw JSON bodies are not stored. **Check** verifies a suggestion without
  cookies, a referrer or redirects. A **Video + audio** check requests
  both tracks on the same origin. A check may read up to 4 MiB of a media response
  with a leading MOV or padding box. **Download** sends a selected stream
  to Klippo. During a download the app can try alternate DASH or HLS
  locations listed by the manifest. It may reread an HLS master playlist
  to confirm the selected live track or recover a failed segment.
- for DRM-protected media, the manifest's DRM fields (ContentProtection
  system IDs, PSSH data, Laurl and protection scheme, and HLS key method,
  key format, PSSH data URI and scheme), the page's EME key system and PSSH
  from `generateRequest`, and the URL and headers of a raw Widevine license
  request (`SignedMessage` POST or PUT). These hints stay in memory for the
  tab for up to 30 minutes and are sent to Klippo only when you start a
  download. They are not saved in the download history. A small main-world
  hook can prefer software Widevine over PlayReady/FairPlay when Widevine
  is available and replaces hardware robustness requests with
  `SW_SECURE_CRYPTO`; it also reports the key system and PSSH above.
- link clicks with the special keys that you set in Klippo (to force or
  prevent a Klippo download);
- clicks on magnet links, when you let Klippo take them (Options >
  Downloads > BitTorrent);
- on YouTube, the player's list of streams, channel name, current playlist
  title when available, live playlist address, chapter titles and times,
  stream request and subtitle token.
  These let you choose the quality, audio language, chapters and subtitles
  or record a live broadcast. The Chrome Web Store version omits YouTube support.

**Optional player recording.** Select **Record this player**, then
**Start recording** to capture the chosen player's video and optional
audio. For normal players this does not share the tab. The player recorder
excludes cameras and calls supplied as live media streams. This includes
supported video players backed by a web worker. A change of player source
ends the clip. For protected playback, only after **Start recording**
does Klippo ask to share the current tab, crop the capture to the player
and use the tab's audio. While that recording runs, Klippo temporarily
adds an invisible style to the protected video and removes it when
recording stops. Nothing is sent anywhere.

**Optional canvas recording.** Choose **Select a canvas** in the extension
and point to a canvas within 30 seconds, or hold Shift while pointing to it.
Only **Record this canvas** followed by **Start recording** starts capture.
The recording contains pixels from that canvas without sound. Klippo never
requests microphone or camera access. The browser can block canvas capture.

**Optional tab recording.** Choosing **Record a tab** opens a separate
extension page. You select a browser tab in the browser's sharing picker.
The preview shows everything visible in that tab. If enabled, tab audio
is included. Only **Start recording** starts the WebM encoder. Klippo
rejects window and screen shares and never requests your microphone or
camera. A shared page can itself display sensitive information or play
a call. Check the preview before recording. To record protected playback,
the recorder tells the extension's background script which tab the popup
was opened on. While that tab is shared, its content script temporarily
adds an invisible style to protected video elements so the browser
compositing includes them in the share, and restores their earlier style
when recording ends. The style stays in that tab only and is removed when
the page unloads.

All recording modes keep unsaved chunks in memory by default and stop at about
512 MiB. If you choose **Write to disk while recording**, Klippo can
write to a file you select at Start. When the browser has no supported
file picker, the tab recorder can use temporary storage private to the
extension until you save or discard the file. It removes the temporary
copy after a successful download or discard. An interrupted session can
leave a temporary file. Where the browser supports exclusive locks, the
next temporary recording cleans up abandoned files.

The desktop app can import a finished browser download according to
your capture settings. Direct writes to a file you choose bypass that
import. Klippo does not upload recordings or store them in settings.
Closing the page before saving finishes can lose the recording.

## Where it goes

For browser-managed downloads, including generated files, TorUpload, matched
forms and temporary links, the browser saves the file. Klippo can check
capture rules using the filename, type, source and capture flags. Live
progress goes to the running desktop app with a temporary instance ID,
browser family, display filename, byte counts, speed and pause state.
Private progress omits the filename. These progress rows expire in memory.

Pending imports and recovery options use the browser download ID, start
time, capture flags, transfer mode and recovery type in browser session
storage. **Capture activity** stores up to six reason codes and times.
The extension looks up filenames in the browser when showing up to eight
recovery actions. Private downloads skip this log and recovery list.
After saving, the extension sends the path, filename, known size, file type
and source information to the local app for import. For temporary links
and form or session-bound downloads it sends a site origin. For TorUpload
it can include the original file page path. For Flaticon it can include
a matching public icon page. These browser-managed imports omit signed
download URLs, cookies, form fields, search queries and fragments.

**Always finish in browser** stores the chosen hostnames in local extension
settings. **Site preset** saves the hostname, quality, format and preferred
audio languages in Klippo's local settings. The extension reads these
preferences through the native host. Reset or remove a preset to forget
it. Playback checks use FFmpeg and FFprobe on the local file. The result
can appear in the saved download history.

For connection checks the extension reports its browser family, extension
version, build number and capture switch to the local app. Klippo keeps this information
in memory and displays the time of the most recent reply.

The extension uses the browser's native messaging to communicate with
Klippo on the same computer. It contacts media servers for the checks
described below. It sends no browsing or download data to the developer
and has no analytics or advertising.

Klippo uses these details to inspect the media you selected, download it
and resume it when possible. Klippo keeps its download list and settings
on your computer (`%APPDATA%\Klippo`).

For DRM-protected streams, Klippo reads the content keys you enter in
settings or `drm-keys.txt`, or a Widevine device file you choose or place
at `%APPDATA%\Klippo\widevine\device.wvd`. The keys are saved in Klippo's
protected settings or in the file you write. To obtain keys from the
site's license server, Klippo sends its own Widevine license request to the
license URL supplied by the page, with the page cookies, referer and the
license request headers captured by the extension. If that request is
refused, Klippo may request the license server's privacy service certificate
from the same URL and retry with an encrypted client ID. The license response
and keys stay in memory for the current download; DRM metadata is not
saved in the download history. Klippo never sends your keys or device file
to the extension or the developer. Decryption runs locally with FFmpeg.

Starting with 1.9.3 on Windows, Klippo protects its settings, download
history and rotating backups with the current user's Windows Data
Protection API. On the first start it migrates the old files in place.
Use the same Windows account to read them. Earlier Klippo versions cannot
read the protected format. Separate copies you made before upgrading and
explicit EF2 exports can still contain unprotected logins and cookies.

In Klippo 1.9.5, **Backup and restore** saves settings,
saved logins, download links and non-private history in a file protected
for your Windows account. It excludes the downloaded media and temporary
file data. Restoring creates a protected recovery copy in the Klippo
profile. You manage any copies saved outside that profile separately.

Download speed samples stay in memory. The speed history and the local
duplicate scan exclude private downloads. Duplicate detection compares
local file sizes and SHA-256 checksums without uploading them.

**Private download** keeps a download visible for this session and excludes
it from saved history and list exports. The extension selects it
for downloads from private windows. Klippo keeps private resume information
and private torrent metadata in memory. Private downloads cannot resume
after Klippo exits. Saved files, partial media and activity recorded by
your browser, operating system or network can remain. Private mode does
not encrypt the media files or conceal network activity.

Uninstalling keeps this profile by default. Select **Delete all Klippo app
data** during an interactive uninstall to clear your history, settings,
saved logins, backups and temporary data for this Windows account. Downloaded
files are kept. Manage the extension itself in your browser.

## Connections that Klippo makes

- The servers of the files that you download (and of the sites that you give
  to the Site Grabber).
- The browser extension can request media headers or a playlist from the
  original media server to identify quality, format and size. For normal
  tabs these requests can use the browser session. Private checks omit
  cookies. A metadata **Check** contacts the displayed host only after
  you select it and does not follow redirects.
- **Find videos** can contact the page, media hosts and playlist URLs to
  find titles, formats, durations and sizes. Inspection uses the configured
  proxy and user agent without sending saved site passwords or browser
  cookies. The download itself can use credentials for the original site.
- Automatic video link refresh can revisit a public source page and
  check replacement media links. It skips private downloads, browser
  cookies, form submissions and known signed-in sources. Automatic
  reconnection uses Windows connectivity information and retries the
  original transfer. It makes no separate request to a connectivity test
  service. Turn either feature off in **Settings > Downloads**.
- When you inspect or add a video, Klippo may fetch a poster from the
  page's image host. Selecting **Private download** disables new poster
  requests. The list can also generate thumbnails from local media.
  Klippo keeps thumbnails in memory.
- If yt-dlp is available, Klippo may pass it the page URL, including any
  query parameters, to look up supported videos or playlists. The helper
  makes its own network requests. Klippo disables its saved configuration,
  plugins, remote components and cache for these lookups. When you choose
  subtitles, Klippo can contact the caption hosts listed by the helper.
  These requests omit saved site logins and browser cookies.
- FFmpeg and FFprobe, when available, process local media for thumbnails,
  previews, duration, conversion, playback checks and repair. A configured
  antivirus scanner also receives the downloaded file path and the path
  to any repaired copy. Its own privacy settings apply.
- `api.github.com` for manual and optional weekly update checks. Selecting
  **Download update** retrieves the Windows installer from `github.com` and
  GitHub's release asset servers. GitHub sees your IP address and Klippo
  version. These requests exclude browser cookies, saved site logins and
  your download list. The weekly Klippo app check only checks for new versions.
  Verified installers are staged in Klippo's temporary data folder. Choosing
  **Discard** removes the staged copy. After Windows Installer takes over,
  Klippo removes leftover update files older than one day on a later start.
- **Tasks > Video tools** contacts GitHub for yt-dlp and FFmpeg release
  information and downloads. These requests include the Klippo version
  and your IP address. They omit browser cookies, site logins and download
  history. The separate weekly tool update option starts off. If enabled,
  it downloads and updates eligible Klippo copies in the app data folder.
  Binaries are excluded from profile backups. Selecting the uninstall
  option to remove app data also removes those copies.
- For a torrent (a magnet link or a .torrent file that you download): its
  trackers, the other computers that share it (peers), and, when DHT is on
  in Options > Downloads > BitTorrent, the nodes of the DHT network. They
  see your IP address and the torrent's info hash, as with every BitTorrent
  program. While a torrent downloads, Klippo sends pieces of it to peers;
  it stops when the download is complete.

## Contact

Questions and requests: https://github.com/0xPyAI/klippo/issues
