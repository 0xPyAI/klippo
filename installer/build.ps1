<#
.SYNOPSIS
Build and verify Klippo's per-user x64 MSI. Run with Windows PowerShell.
#>
[CmdletBinding()]
param([string]$TargetDir = 'target')

$ErrorActionPreference = 'Stop'

function Test-KlippoPackage([string]$Path, [string]$ExpectedVersion) {
    # Read the finished MSI without invoking any install or maintenance actions.
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $database = $installer.OpenDatabase($Path, 0)
    $view = $database.OpenView('SELECT * FROM `Property`')
    $view.Execute()
    $properties = @{}
    while ($null -ne ($row = $view.Fetch())) {
        $properties[$row.StringData(1)] = $row.StringData(2)
    }
    $view.Close()
    # Existing Klippo clients check this product identity before launching an update.
    if ($database.SummaryInformation(0).Property(7) -notlike 'x64;*' -or
        $properties.UpgradeCode -cne '{568DF531-4727-4631-8CE1-E9AC26B6462E}' -or
        $properties.ProductName -ne 'Klippo' -or $properties.ProductVersion -ne $ExpectedVersion -or
        $properties.ALLUSERS) {
        throw 'Expected the matching per-user Klippo x64 package.'
    }
    if ($properties.REBOOT -ne 'ReallySuppress' -or $properties.MSIRESTARTMANAGERCONTROL -ne 'Disable') {
        throw 'The MSI must suppress automatic restarts and use the manual files-in-use prompt.'
    }
}

Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    # Always rebuild before packaging. The Windows resource version comes from Cargo.
    cargo build --release --locked --target-dir $TargetDir -p klippo -p klippo-cleanup
    if ($LASTEXITCODE) { throw 'The Rust build failed.' }
    $exe = Get-Item -LiteralPath (Join-Path $TargetDir 'release\klippo.exe')
    $cleanup = Get-Item -LiteralPath (Join-Path $TargetDir 'release\klippo_cleanup.dll')
    $version = $exe.VersionInfo.ProductVersion
    if ($version -notmatch '^\d+\.\d+\.\d+$') {
        throw 'Missing release version. Build without KLIPPO_NO_RESOURCES.'
    }
    $reader = [IO.BinaryReader]::new($exe.OpenRead())
    try {
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw 'The Windows installer requires an x64 executable.'
        }
    } finally {
        $reader.Dispose()
    }
    foreach ($browser in 'chromium', 'firefox') {
        $manifest = Get-Content -Raw -Encoding UTF8 -LiteralPath "extension\$browser\manifest.json" | ConvertFrom-Json
        if ($manifest.version -ne $version) { throw "$browser version must match Klippo $version." }
    }

    $work = Join-Path (Get-Location).Path 'target\installer'
    $name = "Klippo-$version-windows-x64.msi"
    $msi = Join-Path $work "bin\$name"
    dotnet build "$PSScriptRoot\Klippo.wixproj" -c Release --no-incremental @(
        "-p:BaseIntermediateOutputPath=$work\obj/"
        "-p:KlippoExe=$($exe.FullName)"
        "-p:CleanupDll=$($cleanup.FullName)"
        "-p:AppVersion=$version"
    )
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath $msi -PathType Leaf)) { throw 'MSI build failed.' }
    Test-KlippoPackage $msi $version
    & "$PSScriptRoot\verify-upgrade.ps1" -Path $msi
    & "$PSScriptRoot\verify-uninstall.ps1" -Path $msi

    # An administrative image extracts the embedded cabinet without registering the product.
    $check = Join-Path $work ('check-' + [guid]::NewGuid().ToString('N'))
    $log = Join-Path $work 'extract.log'
    $process = Start-Process -FilePath "$env:SystemRoot\System32\msiexec.exe" -WindowStyle Hidden -PassThru -Wait -ArgumentList @(
        '/a', ('"' + $msi + '"'), '/qn', '/norestart', 'REBOOT=ReallySuppress',
        ('TARGETDIR="' + $check + '"'), '/L*v', ('"' + $log + '"')
    )
    if ($process.ExitCode) { throw "MSI extraction failed with code $($process.ExitCode). See $log" }
    $installed = @(Get-ChildItem -LiteralPath $check -Recurse -File -Filter 'klippo.exe')
    if ($installed.Count -ne 1) { throw 'Expected one Klippo executable in the MSI.' }
    $root = $installed[0].Directory.FullName
    $expected = @('klippo.exe', 'README.md', 'PRIVACY.md', 'extension\README.md', 'extension\STORE.md')
    foreach ($folder in 'extension\chromium', 'extension\firefox', 'docs\images') {
        $expected += Get-ChildItem -LiteralPath $folder -File -Recurse |
            ForEach-Object { $_.FullName.Substring((Get-Location).Path.Length + 1) }
    }
    $files = Get-ChildItem -LiteralPath $check -File -Recurse
    if ($files.Count -ne ($expected.Count + 1)) { throw 'Unexpected files in the administrative image.' }
    foreach ($file in $expected) {
        $source = if ($file -eq 'klippo.exe') { $exe.FullName } else { $file }
        $copy = Join-Path $root $file
        if ((Get-FileHash -LiteralPath $source).Hash -ne (Get-FileHash -LiteralPath $copy).Hash) {
            throw "MSI content differs from the build for $file."
        }
    }
    Write-Host "Verified all $($expected.Count) installed files."
    $image = Get-Item -LiteralPath $check
    if ($image.Parent.FullName -ne $work -or $image.Name -notmatch '^check-[a-f0-9]{32}$' -or $image.LinkType) {
        throw 'Unexpected verification directory.'
    }
    Remove-Item -LiteralPath $image.FullName -Recurse -Force

    $dist = New-Item -ItemType Directory -Force -Path 'dist'
    $output = Join-Path $dist.FullName $name
    Copy-Item -LiteralPath $msi -Destination $output -Force
    $hash = (Get-FileHash -LiteralPath $output -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$output.sha256", "$hash  $name" + [Environment]::NewLine, [Text.Encoding]::ASCII)
    Write-Host "Created $output and $output.sha256"
} finally {
    Pop-Location
}
