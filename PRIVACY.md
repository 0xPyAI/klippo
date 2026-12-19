# Privacy policy

This policy covers the Klippo download manager (`klippo.exe`) and its browser
extension "Klippo Integration" (Chrome Web Store, Microsoft Edge Add-ons,
Firefox Add-ons, and the unpacked folders in `extension/`).

## What the extension reads

To hand a download or a video from the browser to Klippo, the extension reads:

- the address of the download, link or video, and the address and title of
  the page it is on (the referrer). Video downloads can include the channel,
  duration, quality, estimated size and poster address;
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
- on YouTube (not in the Chrome Web Store version): the player's list of
  streams, its stream request and its subtitle token, to download the
  quality, audio language and subtitles that you choose.

## Where it goes

For connection checks the extension reports its browser family, extension
version and capture switch to the local app. Klippo keeps this information
in memory and displays the time of the most recent reply.

All of this goes only to the Klippo program on the same computer, through
the browser's native messaging. The extension sends nothing to the developer
or to any other server, and it has no analytics or advertising.

Klippo uses the data only to download the file that you chose, from the
server that serves it. Klippo keeps its download list and settings on your
computer (`%APPDATA%\Klippo`). Nothing is sold or given to anyone.

Starting with 1.9.3 on Windows, Klippo protects its settings, download
history and rotating backups with the current user's Windows Data
Protection API. On the first start it migrates the old files in place.
Use the same Windows account to read them. Earlier Klippo versions cannot
read the protected format. Separate copies you made before upgrading and
explicit EF2 exports can still contain unprotected logins and cookies.

**Private download** keeps a download visible for this session and excludes
it from saved history and list exports. The updated extension selects it
for downloads from private windows. Private downloads cannot resume after
Klippo exits. Files you save, partial media, torrent metadata and activity
recorded by your browser, operating system or network can remain.

Uninstalling keeps this profile by default. Select **Delete all Klippo app
data** during an interactive uninstall to clear your history, settings,
saved logins, backups and temporary data for this Windows account. Downloaded
files are kept. Manage the extension itself in your browser.

## Connections that Klippo makes

- The servers of the files that you download (and of the sites that you give
  to the Site Grabber).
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
