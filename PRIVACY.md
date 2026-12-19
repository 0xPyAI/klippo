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
- the fields of a form when sending that form starts a download (the form's
  request is repeated by Klippo);
- the responses of the pages you visit, to find video and audio streams and
  file downloads to offer;
- link clicks with the special keys that you set in Klippo (to force or
  prevent a Klippo download);
- clicks on magnet links, when you let Klippo take them (Options >
  Downloads > BitTorrent);
- on YouTube, the player's list of streams, live playlist address when
  available, chapter titles and times, stream request and subtitle token.
  These let you choose the quality, audio language, chapters and subtitles
  or record a live broadcast. The Chrome Web Store version omits YouTube support.

## Where it goes

For connection checks the extension reports its browser family, extension
version and capture switch to the local app. Klippo keeps this information
in memory and displays the time of the most recent reply.

All of this goes only to the Klippo program on the same computer, through
the browser's native messaging. The extension sends nothing to the developer
or to any other server, and it has no analytics or advertising.

Klippo uses these details to inspect the media you selected, download it
and resume it when possible. Klippo keeps its download list and settings
on your computer (`%APPDATA%\Klippo`).

Starting with 1.9.3 on Windows, Klippo protects its settings, download
history and rotating backups with the current user's Windows Data
Protection API. On the first start it migrates the old files in place.
Use the same Windows account to read them. Earlier Klippo versions cannot
read the protected format. Separate copies you made before upgrading and
explicit EF2 exports can still contain unprotected logins and cookies.

**Private download** keeps a download visible for this session and excludes
it from saved history and list exports. The updated extension selects it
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
- **Find videos** can contact the page, media hosts and playlist URLs to
  find titles, formats, durations and sizes. Inspection uses the configured
  proxy and user agent without sending saved site passwords or browser
  cookies. The download itself can use credentials for the original site.
- When you inspect or add a video, Klippo may fetch a poster from the
  page's image host. Selecting **Private download** disables new poster
  requests. The list can also generate thumbnails from local media.
  Klippo keeps thumbnails in memory.
- If yt-dlp is available, Klippo may pass it the page URL, including any
  query parameters, to look up supported videos or playlists. The helper
  makes its own network requests. Klippo disables its saved configuration,
  plugins, remote components and cache for these lookups.
- FFmpeg and FFprobe, when available, process local media for thumbnails,
  previews, duration and conversion. A configured antivirus scanner also
  receives the downloaded file path. Its own privacy settings apply.
- `api.github.com` for manual and optional weekly update checks. Selecting
  **Download update** retrieves the Windows installer from `github.com` and
  GitHub's release asset servers. GitHub sees your IP address and Klippo
  version. These requests exclude browser cookies, saved site logins and
  your download list. The weekly check never downloads or installs updates.
  Verified installers are staged in Klippo's temporary data folder. Choosing
  **Discard** removes the staged copy. After Windows Installer takes over,
  Klippo removes leftover update files older than one day on a later start.
- For a torrent (a magnet link or a .torrent file that you download): its
  trackers, the other computers that share it (peers), and, when DHT is on
  in Options > Downloads > BitTorrent, the nodes of the DHT network. They
  see your IP address and the torrent's info hash, as with every BitTorrent
  program. While a torrent downloads, Klippo sends pieces of it to peers;
  it stops when the download is complete.

## Contact

Questions and requests: https://github.com/0xPyAI/klippo/issues
