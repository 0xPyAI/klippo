# Publishing the extension in the browser stores

A store copy of the extension is signed by the store, updates itself and
stays installed (an unpacked or temporary copy does not). Each store needs an
account of the publisher; the steps below are done in the store's dashboard.

## 1. Make the packages

```
powershell -ExecutionPolicy Bypass -File extension\package.ps1
```

This writes three ZIP files into `dist\` (the version comes from the
manifests, which must be equal):

| File | Store | Notes |
|---|---|---|
| `klippo-chrome-webstore-<version>.zip` | Chrome Web Store | No `key` field. No YouTube part: the store does not allow YouTube downloads, so the lines between `// klippo:youtube-start` and `// klippo:youtube-end`, `youtube_main.js` and "(YouTube too)" are left out. |
| `klippo-edge-addons-<version>.zip` | Microsoft Edge Add-ons | No `key` field; with YouTube. |
| `klippo-firefox-<version>.zip` | Firefox Add-ons (addons.mozilla.org) | Manifest V2, ID `klippo@klippo.local`. |

The script stops when a manifest names a missing file, when the Chrome copy
still has YouTube code, or when `chromium` and `firefox` have different
scripts. Increase `version` in both manifests before each new upload.

## 2. Chrome Web Store

1. Register in the Chrome Web Store developer dashboard, add a new item and
   upload `klippo-chrome-webstore-<version>.zip`.
2. Store listing: the description below, the icon `icons/icon128.png`, and
   at least one screenshot (1280x800 or 640x400).
3. Privacy tab:
   - Single purpose: "Saves browser downloads, videos and user-selected
     player, canvas and tab recordings locally with Klippo."
   - Permission justifications: see the table below.
   - Remote code: "No, I am not using remote code."
   - Data usage: Authentication information (site cookies), Web history (page
     and download addresses), User activity (it reads network responses,
     link clicks with special keys, and clicks on magnet links), Website
     content (links, video addresses, page titles, video metadata and playlist
     fields). Describe player and canvas recording, optional browser tab preview,
     audio, direct disk writes and temporary extension storage in the
     privacy disclosure. Verify the
     responses against the exact package being submitted.
   - Privacy policy: https://github.com/0xPyAI/klippo/blob/master/PRIVACY.md
4. Choose the visibility (public, or unlisted for people with the link) and
   submit for review.
5. After the first upload the dashboard shows the item ID (32 letters a-p).
   Add it to `STORE_EXTENSION_IDS` in `src/native_host/host.rs` and release
   Klippo: its host manifest then allows the store copy. (On one PC you can
   also add the ID in Klippo: Options > General > "Add browser...", then the
   "Install" or "Restart" button at the top of the page.)

## 3. Microsoft Edge Add-ons

1. Register in Microsoft Partner Center (Edge program), create a new
   extension and upload `klippo-edge-addons-<version>.zip`.
2. Use the same description, privacy policy and justifications as for Chrome.
3. After the upload, add the extension's ID to `STORE_EXTENSION_IDS` as in
   step 2.5.

## 4. Firefox Add-ons

1. Sign in to the Add-on Developer Hub and submit a new add-on with
   `klippo-firefox-<version>.zip`. Choose "On this site" for a public listing,
   or "On your own" to get a signed `.xpi` file without a listing (Klippo can
   then ship that file, and Firefox keeps it installed).
2. Source code: not needed (the scripts are not minified or built).
3. Data collection: the manifest declares it
   (`browser_specific_settings.gecko.data_collection_permissions`). Firefox
   140 and later show it when the add-on is installed. Mozilla's add-on
   policies also apply to data sent to a native program, so the declaration
   names what the extension gives Klippo.
4. The ID stays `klippo@klippo.local`, which Klippo's host manifest already
   allows.

## Listing text

Short description (manifest): "Sends browser downloads and the videos you
watch to the Klippo download manager."

Long description:

> Klippo Integration connects your browser to Klippo, a free download manager
> for Windows. Downloads that the browser starts go to Klippo, which downloads
> them with several connections, resumes them after a break and sorts them
> into folders. The Klippo button lists the videos and streams on a page
> (MP4, WebM, HLS and DASH) with quality and size when available. You can
> record supported live HLS and DASH broadcasts with a compatible desktop
> build. For permitted content, record one player, a selected canvas or a
> browser tab. Save the WebM locally. Player and tab recordings can include
> sound. Canvas recordings are silent. Supported browsers
> can write long recordings to disk. Browser recording of protected
> playback can use DRM capture assist where the browser allows it. When the
> desktop app has content keys or a Widevine device, protected HLS and DASH
> streams can be sent to it for local decryption; otherwise protected
> streams stay disabled.
>
> The extension needs the Klippo program: https://github.com/0xPyAI/klippo
> Klippo can inspect playlists and check a video link you select on its
> media host. Downloads go to Klippo on your computer. The extension has
> no advertising or analytics.

## Permission justifications

| Permission | Justification |
|---|---|
| `downloads` | Tracks browser transfers, saves user-selected WebM recordings and hands eligible finished files to the desktop app. |
| `nativeMessaging` | Talks to the Klippo program on the same computer: the purpose of the extension. |
| `cookies` | Gives Klippo the cookies of the download's site, so that files behind a sign-in download as in the browser. |
| `contextMenus` | Adds "Download with Klippo" items to the page's context menu. |
| `storage` | Keeps the extension's settings and the list of videos found in each tab. |
| `webRequest` | Reads the responses of pages to find video and audio streams and file downloads to offer in Klippo. |
| `proxy` | Reads the browser's proxy setting, so that Klippo downloads through the same proxy. |
| Host permission `<all_urls>` and the content scripts | Show the video button on embedded players, match observed media requests, identify media headers, reuse player configuration and playlist details from eligible page responses, and check video links you select from page or iframe metadata. |
