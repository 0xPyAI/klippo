<#
.SYNOPSIS
Makes the store packages of the Klippo extension (see STORE.md).

.DESCRIPTION
Writes three ZIP files into the output folder (default: dist next to the
extension folder):

  klippo-chrome-webstore-<version>.zip  Chrome Web Store. No "key" field and
                                        no YouTube part: the store does not
                                        allow YouTube downloads.
  klippo-edge-addons-<version>.zip      Microsoft Edge Add-ons. No "key" field.
  klippo-firefox-<version>.zip          addons.mozilla.org (Manifest V2).

The YouTube part of a script is the lines from "// klippo:youtube-start" to
"// klippo:youtube-end". The folders "chromium" and "firefox" do not change.

.EXAMPLE
powershell -ExecutionPolicy Bypass -File extension\package.ps1
#>
param([string]$OutDir = "")
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem

$root = $PSScriptRoot
if ($OutDir -eq "") { $OutDir = Join-Path (Split-Path $root -Parent) "dist" }
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
$utf8 = New-Object System.Text.UTF8Encoding($false)

function Read-Text([string]$path) { [System.IO.File]::ReadAllText($path, $utf8) }
function Write-Text([string]$path, [string]$text) { [System.IO.File]::WriteAllText($path, $text, $utf8) }

# Removes the lines from a start marker to the next end marker (both included).
function Remove-YoutubePart([string]$text, [string]$name) {
  $out = New-Object System.Collections.Generic.List[string]
  $skip = $false
  foreach ($line in ($text -split "`r?`n")) {
    $t = $line.Trim()
    if ($t.StartsWith("// klippo:youtube-start")) {
      if ($skip) { throw "$name has two start markers in a row" }
      $skip = $true
      continue
    }
    if ($t.StartsWith("// klippo:youtube-end")) {
      if (-not $skip) { throw "$name has an end marker without a start marker" }
      $skip = $false
      continue
    }
    if (-not $skip) { $out.Add($line) }
  }
  if ($skip) { throw "$name has a start marker without an end marker" }
  return ($out -join "`n")
}

# The files that the manifest names (they must be in the package).
function Get-ManifestFiles($m) {
  $files = New-Object System.Collections.Generic.List[string]
  if ($m.background) {
    if ($m.background.service_worker) { $files.Add($m.background.service_worker) }
    foreach ($s in @($m.background.scripts)) { if ($s) { $files.Add($s) } }
  }
  foreach ($cs in @($m.content_scripts)) { foreach ($s in @($cs.js)) { if ($s) { $files.Add($s) } } }
  foreach ($p in @($m.icons.PSObject.Properties)) { $files.Add($p.Value) }
  foreach ($action in @($m.action, $m.browser_action)) {
    if (-not $action) { continue }
    if ($action.default_popup) { $files.Add($action.default_popup) }
    foreach ($p in @($action.default_icon.PSObject.Properties)) { $files.Add($p.Value) }
  }
  foreach ($r in @($m.web_accessible_resources)) { if ($r -is [string]) { $files.Add($r) } }
  return $files
}

function New-Package([string]$source, [string]$zipName, [bool]$noYoutube, [bool]$noKey) {
  $stage = Join-Path ([System.IO.Path]::GetTempPath()) ("klippo-pkg-" + [guid]::NewGuid().ToString("N"))
  New-Item -ItemType Directory $stage | Out-Null
  try {
    foreach ($file in Get-ChildItem -LiteralPath $source -Recurse -File) {
      $rel = $file.FullName.Substring($source.Length).TrimStart('\', '/')
      if ($noYoutube -and $rel -eq "youtube_main.js") { continue }
      $target = Join-Path $stage $rel
      New-Item -ItemType Directory -Force (Split-Path $target -Parent) | Out-Null
      if ($noYoutube -and $file.Extension -eq ".js") {
        Write-Text $target (Remove-YoutubePart (Read-Text $file.FullName) $rel)
      } else {
        Copy-Item -LiteralPath $file.FullName $target
      }
    }

    $manifestPath = Join-Path $stage "manifest.json"
    $m = (Read-Text $manifestPath) | ConvertFrom-Json
    if ($noKey -or $noYoutube) {
      if ($noKey) { $m.PSObject.Properties.Remove("key") }
      if ($noYoutube) {
        $m.description = $m.description -replace '\s*\(YouTube too\)', ''
        $m.content_scripts = @($m.content_scripts | Where-Object { @($_.js) -notcontains "youtube_main.js" })
        if ($m.web_accessible_resources) {
          $m.web_accessible_resources = @($m.web_accessible_resources | Where-Object { $_ -ne "youtube_main.js" })
        }
      }
      Write-Text $manifestPath ($m | ConvertTo-Json -Depth 32)
      $m = (Read-Text $manifestPath) | ConvertFrom-Json
    }

    foreach ($f in Get-ManifestFiles $m) {
      if (-not (Test-Path -LiteralPath (Join-Path $stage $f))) { throw "$zipName : the manifest names $f, but the package has no such file" }
    }
    if ($noYoutube) {
      if ((Read-Text $manifestPath) -match "YouTube") { throw "$zipName : the manifest still names YouTube" }
      foreach ($file in Get-ChildItem -LiteralPath $stage -Recurse -File -Include *.js, *.json, *.html) {
        $text = Read-Text $file.FullName
        foreach ($word in @("youtube_main", "downloadYoutube", "sabr", "timedtext", "youtube-info")) {
          if ($text.Contains($word)) { throw "$zipName : $($file.Name) still has YouTube code ($word)" }
        }
      }
    }
    if ($noKey -and $m.PSObject.Properties["key"]) { throw "$zipName : the manifest still has a key" }

    $zipPath = Join-Path $OutDir $zipName
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    $zip = [System.IO.Compression.ZipFile]::Open($zipPath, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
      foreach ($file in Get-ChildItem -LiteralPath $stage -Recurse -File | Sort-Object FullName) {
        # The stores need "/" in entry names (Compress-Archive in Windows PowerShell writes "\").
        $entry = $file.FullName.Substring($stage.Length).TrimStart('\', '/').Replace('\', '/')
        [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $file.FullName, $entry, [System.IO.Compression.CompressionLevel]::Optimal) | Out-Null
      }
    } finally {
      $zip.Dispose()
    }
    $hash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLower()
    "{0}  {1,7:N0} bytes  sha256 {2}" -f $zipPath, (Get-Item -LiteralPath $zipPath).Length, $hash
  } finally {
    Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
  }
}

$chromium = Join-Path $root "chromium"
$firefox = Join-Path $root "firefox"
$version = ((Read-Text (Join-Path $chromium "manifest.json")) | ConvertFrom-Json).version
$ffVersion = ((Read-Text (Join-Path $firefox "manifest.json")) | ConvertFrom-Json).version
if ($version -ne $ffVersion) { throw "The versions differ: chromium $version, firefox $ffVersion" }
foreach ($name in @("background.js", "transfers.js", "media_urls.js", "playlist_worker.js", "playlist_main.js", "player_capture.js", "recording.js", "drm_capture.js", "drm_main.js", "player_recorder.js", "content.js", "media_head.js", "popup.html", "popup.js", "recorder.html", "recorder.js", "youtube_main.js")) {
  if ((Read-Text (Join-Path $chromium $name)) -ne (Read-Text (Join-Path $firefox $name))) { throw "$name differs between chromium and firefox: copy it again" }
}

"Klippo extension $version"
New-Package $chromium "klippo-chrome-webstore-$version.zip" $true $true
New-Package $chromium "klippo-edge-addons-$version.zip" $false $true
New-Package $firefox "klippo-firefox-$version.zip" $false $false
