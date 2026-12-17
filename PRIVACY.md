# Privacy policy

This policy covers the Klippo download manager (`klippo.exe`) and its browser
extension "Klippo Integration" (Chrome Web Store, Microsoft Edge Add-ons,
Firefox Add-ons, and the unpacked folders in `extension/`).

## What the extension reads

To hand a download or a video from the browser to Klippo, the extension reads:

- the address of the download, link or video, and the address and title of
  the page it is on (the referrer);
- the cookies of the site that serves the file, the browser's user agent and
  its proxy setting, so that Klippo can fetch the file like the browser;
- the fields of a form when sending that form starts a download (the form's
  request is repeated by Klippo);
- the responses of the pages you visit, to find video and audio streams and
  file downloads to offer;
- link clicks with the special keys that you set in Klippo (to force or
  prevent a Klippo download);
- on YouTube (not in the Chrome Web Store version): the player's list of
  streams, its stream request and its subtitle token, to download the
  quality, audio language and subtitles that you choose.

## Where it goes

All of this goes only to the Klippo program on the same computer, through
the browser's native messaging. The extension sends nothing to the developer
or to any other server, and it has no analytics or advertising.

Klippo uses the data only to download the file that you chose, from the
server that serves it. Klippo keeps its download list and settings on your
computer (`%APPDATA%\Klippo`). Nothing is sold or given to anyone.

## Connections that Klippo makes

- The servers of the files that you download (and of the sites that you give
  to the Site Grabber).
- `api.github.com`, only when you click "Check for updates" or turn on the
  weekly check. GitHub sees your IP address.

## Contact

Questions and requests: https://github.com/0xPyAI/klippo/issues
