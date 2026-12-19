# Exercise WiX conditions in the Windows Installer expression engine without executing
# any custom actions. -SourceOnly accepts a previous MSI as the read-only session.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Path, [switch]$SourceOnly)
$ErrorActionPreference = 'Stop'
[xml]$source = Get-Content -LiteralPath "$PSScriptRoot\Dialogs.wxs" -Raw -Encoding UTF8
$ui = $source.Wix.Fragment.UI
$uiSequence = $ui.InstallUISequence
$execute = $source.Wix.Fragment.InstallExecuteSequence
$setup = $uiSequence.Show | Where-Object { $_.Dialog -eq 'KlippoSetup' }
$upgrade = $uiSequence.Show | Where-Object { $_.Dialog -eq 'KlippoUpgrade' }
$uiCheck = $uiSequence.Custom | Where-Object { $_.Action -eq 'CheckKlippoRunning' }
$check = $execute.Custom | Where-Object { $_.Action -eq 'CheckKlippoRunning' }
$block = $execute.Custom | Where-Object { $_.Action -eq 'BlockRunningUpgrade' }
$installer = New-Object -ComObject WindowsInstaller.Installer
$path = (Get-Item -LiteralPath $Path).FullName
$session = $installer.OpenPackage($path, 1)

function Assert-KlippoCondition($Node, [bool]$Expected, [string]$Case) {
    if (!$Node.Condition -or $session.EvaluateCondition($Node.Condition) -ne [int]$Expected) {
        throw "Unexpected result for $Case in $($Node.OuterXml)"
    }
}

function Test-KlippoUpgrade([string]$Case, [bool]$ShowSetup, [bool]$ShowUpgrade, [bool]$CheckApp, [bool]$Blocked) {
    Assert-KlippoCondition $setup $ShowSetup $Case
    Assert-KlippoCondition $upgrade $ShowUpgrade $Case
    Assert-KlippoCondition $uiCheck $ShowUpgrade $Case
    Assert-KlippoCondition $check $CheckApp $Case
    Assert-KlippoCondition $block $Blocked $Case
}

$session.Property('UILevel') = '5'
$session.Property('KlippoRunning') = '1'
Test-KlippoUpgrade 'first install' $true $false $false $false
$session.Property('Installed') = '1'
Test-KlippoUpgrade 'maintenance' $false $false $false $false
$session.Property('Installed') = ''
$session.Property('WIX_UPGRADE_DETECTED') = '{D242A925-EA39-4AC3-AFB9-2CCEF1E63D62}'
foreach ($level in '5', '4', '3', '2') {
    $session.Property('UILevel') = $level
    $session.Property('KlippoRunning') = '1'
    Test-KlippoUpgrade "running at UI level $level" $false ($level -eq '5') $true $true
    $session.Property('KlippoRunning') = ''
    Test-KlippoUpgrade "closed at UI level $level" $false ($level -eq '5') $true $false
}
$session.Property('UILevel') = '5'
$session.Property('KLIPPO_FROM_APP') = '1'
Assert-KlippoCondition $uiCheck $true 'in-app preflight still required'
Assert-KlippoCondition $upgrade $false 'in-app confirmation already given'
Assert-KlippoCondition $check $true 'in-app execution still checks the app'
$session.Property('OutOfDiskSpace') = '1'
Assert-KlippoCondition $upgrade $true 'show disk warning after handoff'
$session.Property('OutOfDiskSpace') = ''
$session.Property('KlippoRunning') = '1'
Test-KlippoUpgrade 'reopened during handoff' $false $true $true $true
$session.Property('KLIPPO_FROM_APP') = ''
foreach ($flag in 'Installed', 'REMOVE', 'UPGRADINGPRODUCTCODE', 'REINSTALL', 'RESUME', 'PATCH') {
    $session.Property($flag) = 'ALL'
    Test-KlippoUpgrade $flag $false $false $false $false
    $session.Property($flag) = ''
}

foreach ($name in 'KlippoUpgrade', 'KlippoWaitForExit') {
    $dialog = $ui.Dialog | Where-Object { $_.Id -eq $name }
    $button = $dialog.Control | Where-Object { $_.Default -eq 'yes' }
    $cancel = $dialog.Control | Where-Object { $_.Cancel -eq 'yes' }
    $events = $button.Publish
    if ($cancel.Publish.Event -ne 'EndDialog' -or $cancel.Publish.Value -ne 'Exit' -or
        $events[1].Event -ne 'DoAction' -or $events[1].Value -ne 'CheckKlippoRunning' -or
        $events[-1].Event -ne 'EndDialog' -or $events[-1].Value -ne 'Return' -or
        [int]$events[1].Order -ge [int]$events[-1].Order) {
        throw "$name needs a fresh app check before continuing and a safe Cancel button."
    }
    foreach ($space in '', '1') {
        $session.Property('OutOfDiskSpace') = $space
        foreach ($running in '', '1') {
            $session.Property('KlippoRunning') = $running
            Assert-KlippoCondition $events[0] ([bool]$space) "$name disk warning"
            Assert-KlippoCondition $events[1] (!$space) "$name app check"
            Assert-KlippoCondition $events[-1] (!$space -and !$running) "$name continue"
            if ($name -eq 'KlippoUpgrade') {
                if ($events[2].Value -ne 'KlippoWaitForExit') { throw 'Missing retry dialog.' }
                Assert-KlippoCondition $events[2] (!$space -and $running) 'wait for exit'
            }
        }
    }
}

# Windows Installer permits only one open installation session per client.
[void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($session)
if (!$SourceOnly) {
    $database = $installer.OpenDatabase($path, 0)
    foreach ($table in 'InstallUISequence', 'InstallExecuteSequence') {
        $view = $database.OpenView("SELECT ``Action``, ``Sequence`` FROM ``$table``")
        $view.Execute()
        $sequence = @{}
        while ($null -ne ($row = $view.Fetch())) { $sequence[$row.StringData(1)] = $row.IntegerData(2) }
        $view.Close()
        $steps = if ($table -eq 'InstallUISequence') {
            'FindRelatedProducts', 'CheckKlippoRunning', 'KlippoUpgrade', 'ExecuteAction'
        } else {
            'FindRelatedProducts', 'CheckKlippoRunning', 'BlockRunningUpgrade', 'InstallValidate', 'RemoveExistingProducts'
        }
        $last = 0
        foreach ($step in $steps) {
            if ($sequence[$step] -le $last) { throw "Missing or misplaced $step in $table" }
            $last = $sequence[$step]
        }
    }
}
Write-Host 'Verified upgrade routing, app checks, retry, cancellation and disk space conditions.'
