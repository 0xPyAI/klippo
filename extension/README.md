# Klippo browser extension

The extension sends downloads and videos from the browser to Klippo through
the native messaging host `org.klippo.downloader`.

![Klippo popup with sample media in light and dark themes and the offline state](../docs/images/klippo-browser.png)

Klippo is an independent project. The extension gives the cookies, referrer
and user agent of a download only to the Klippo program on the same PC, which
uses them only to fetch that file from its own server; there is no tracking
and nothing goes to anyone else.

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

With the 1.9.3 desktop app and extension, select **Test connection** in
Klippo and open the **Klippo Integration** popup in the browser you want
to check. Each browser reports its extension version and capture status.
**Connected** indicates a reply in the last minute. If the version differs
after a desktop update, replace the files in your unpacked folder with
the new extension and reload it. **Repair** refreshes Windows registration.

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

Firefox has no way to hold a download until Klippo decides, so the extension
sees each download when it starts: a file that Klippo takes is removed from
the browser's folder if the browser finished it first. Firefox can also
report a form's download before the form's own request, so the extension
holds page requests (`webRequestBlocking`) for the moment it takes to note a
form's fields.

## Use

- **Downloads:** the browser's downloads of every file type go to Klippo
  (Options > File types > "Take browser downloads of all file types"; turn
  it off to take only the types in the list). Klippo opens only its
  "Download File Info" dialog, in front of the browser (the main window
  stays in the notification area). Sites in the exception list and web
  pages that the browser saves stay in the browser.
- **Forms that answer with a file** (POST, for example "Export to CSV"): the
  extension keeps the form's fields for two minutes, and Klippo sends the
  same POST again for the file.
- **Files that a page makes** (`blob:` and `data:` addresses, for example a
  file that a web app builds in the page): only the browser can save them.
  When the browser has saved one, Klippo moves it to the folder of its
  category and lists it as complete; the browser's list keeps no entry.
- The updated extension marks downloads from private windows as
  **Private download**. Klippo keeps them out of saved history and exports.
  Resume information lasts until Klippo exits. Saved files and partial
  media can remain on disk.
- A download in a private window uses that window's cookies (allow the
  extension in private windows first: "Allow in Incognito" in Chromium, "Run
  in Private Windows" in Firefox). When Chromium asks where to save a file in
  a private window ("Save As"), a file that a page makes goes to Klippo after
  you answer that dialog.
- **Videos:** when a page plays a video, a **Download this video** button
  shows above the video's top-right corner, as soon as the first stream is
  found. A video that waits for a click on play gets the button too. Move
  the pointer over the video to show it again. With more than one stream
  (for example 1080p, 720p and 360p of an HLS video), the button opens a
  list. The **×** hides the button for that video.
- The **toolbar popup** shows whether the desktop app is connected. Use
  **Capture downloads** to turn browser capture on or off. Enable **Show
  media** to see the current tab's video and audio choices. This list is
  hidden by default and updates while the popup is open. Choose **Download**
  next to a stream. If Klippo cannot take it, the row shows an error and a
  **Retry** button.
- Right-click a link, video, audio or image and pick **Download with Klippo**
  to send it in all cases.
- **Magnet links:** a click on a magnet link goes to Klippo when Options >
  Downloads > BitTorrent > "Take over magnet links in the browser" is on
  (Klippo shows the torrent's files in "Download File Info"). An older Klippo
  does not ask for magnet links: they stay with the browser. When Klippo
  does not answer, the browser opens the link as before. A .torrent download
  goes to Klippo like any other download.
- When Klippo cannot be reached, the browser keeps the download.

## What the video button finds

Sizes marked with `~` estimate how much data Klippo will download. For HLS,
Klippo uses complete byte ranges or the playlist's average bitrate and
duration. A peak bitrate alone leaves the size unknown. When tracks are
separate, the estimate includes both video and audio. Joining tracks or
saving the stream as MP4 can change the size. Klippo shows the saved file's
actual size when the download finishes.

- Direct files (MP4, WebM, MKV, MOV, FLV, MP3, M4A, ...) that a page plays,
  with the picture height, codec, file size and length, for example
  "720p · H.264 · MP4 · 45.30 MB · 3:12". The extension reads these details
  from the first 64 KB of the file (`media_head.js`: MP4, also with the
  index at the end or fragmented, and WebM). A file without a sound track
  says "no sound in this video"; a file with only sound is "Audio only".
- Files that a player loads in parts named in the address (Facebook and
  Instagram: `bytestart`/`byteend`; `range=0-1048575`) are one entry, and
  Klippo downloads the whole file.
- HLS streams (`.m3u8`): each quality of a master playlist (with its codec),
  the length and an estimated size. When the quality has its sound in a
  separate audio playlist (`#EXT-X-MEDIA:TYPE=AUDIO`, as Reddit, X and many
  players do), the entry says "with audio" and Klippo downloads both and
  joins them. The qualities of a video come first and its best
  audio rendition last ("Audio only"). A quality whose playlist names no
  audio at all says "no sound in this video": the site's own file is silent,
  so the download is silent too. Fragmented-MP4 (CMAF) streams become one `.mp4`;
  MPEG-TS streams become one `.ts` (separate TS audio, or packed AAC, AC-3
  or E-AC-3 audio, is merged in time order).
- DASH manifests (`.mpd`): one entry per video height, "with audio"; Klippo
  reads the manifest (SegmentTemplate, SegmentTimeline, SegmentList or one
  file per stream), downloads the chosen MP4 video and the AAC audio, and
  joins them into one MP4. A WebM-only manifest gives WebM video with Opus
  (or Vorbis) audio, joined into one WebM (`core/mkvmux.rs`).
- Split files: a video-only MP4 and an audio-only file from the same folder
  (DASH-style files such as `DASH_720.mp4` and `DASH_AUDIO_128.mp4`) are
  offered together as "with audio" and joined into one MP4. A video that has
  its own sound track is not joined with other audio.
- YouTube videos (watch pages, Shorts, YouTube Music): every quality with
  the size of video plus audio, and "Audio only · M4A". A quality is H.264
  or AV1 in MP4 (joined with AAC audio into one MP4), or VP9 in WebM where
  YouTube has nothing else (joined with Opus audio into one WebM).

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

Limits:

- **LIVE · Record** opens a supported HLS broadcast in the desktop app.
  Choose **Record live**, then **Stop & save** to finish early. Live video
  has no fixed size. YouTube broadcasts need an accessible HLS playlist.
  Live DASH and live SABR are unsupported.
- YouTube qualities show a chapter count when the player supplies chapter
  markers or a timestamped description. In **Download File Info**, expand
  **Choose chapters** to select MP4 video or M4A audio clips. This needs
  FFmpeg on the desktop. Klippo transfers the whole source once and keeps
  only the selected clips. The Chrome Web Store package omits YouTube support.
- DRM-protected HLS (SAMPLE-AES, FairPlay), DRM-protected DASH streams and
  encrypted MP4 or WebM files are not supported; they are listed but
  marked.
  AES-128 HLS streams are decrypted.
- Klippo prefers a stream's AAC audio; AC-3 and E-AC-3 audio (TS or packed)
  is joined too.

## Tests

The tests run `background.js` and `media_head.js` in Node with a fake
extension API (Node 20 or later):

```
node --test extension/tests/
```

`KLIPPO_BACKGROUND=<file>` runs them on another copy of `background.js`.
`chromium/` and `firefox/` must have the same script files; a test checks this.
