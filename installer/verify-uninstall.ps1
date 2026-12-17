# Exercise the conditions in the finished MSI without running installer actions.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Path)

$ErrorActionPreference = 'Stop'
$installer = New-Object -ComObject WindowsInstaller.Installer
$database = $installer.OpenDatabase($Path, 0)
# The second argument creates a safe session that ignores the machine's installed products.
$session = $installer.OpenPackage($Path, 1)

function Get-KlippoRows([string]$Query) {
    $view = $database.OpenView($Query)
    [void]$view.Execute()
    try {
        while ($null -ne ($row = $view.Fetch())) { ,$row }
    } finally { [void]$view.Close() }
}

$conditions = @{}
$sequence = @{}
foreach ($row in Get-KlippoRows 'SELECT `Action`, `Condition`, `Sequence` FROM `InstallUISequence`') {
    $conditions[$row.StringData(1)] = $row.StringData(2)
    $sequence[$row.StringData(1)] = $row.IntegerData(3)
}
if (!$sequence.KlippoRemove -or $sequence.KlippoRemove -ge $sequence.ExecuteAction -or
    $sequence.ClearKlippoProfile -le $sequence.ExecuteAction -or
    $sequence.KlippoCleanupWarning -le $sequence.ClearKlippoProfile) {
    throw 'Removal must ask before ExecuteAction and clean up only after success.'
}
if (Get-KlippoRows 'SELECT `Action` FROM `InstallExecuteSequence` WHERE `Action`=''ClearKlippoProfile''') {
    throw 'Profile cleanup cannot run from the background installation sequence.'
}
$box = Get-KlippoRows 'SELECT `Property` FROM `Control` WHERE `Dialog_`=''KlippoRemove'' AND `Type`=''CheckBox'''
if ($box.StringData(1) -cne 'KlippoDeleteData' -or $session.Property('KlippoDeleteData') -or
    $session.Property('KlippoCleanupApproved') -or $session.Property('KlippoProfileReady')) {
    throw 'The delete option must start unchecked without any previous consent.'
}
$button = Get-KlippoRows 'SELECT `Argument` FROM `ControlEvent` WHERE `Dialog_`=''MaintenanceTypeDlg'' AND `Control_`=''RemoveButton'' AND `Event`=''NewDialog'''
if ($button.StringData(1) -cne 'KlippoRemove') { throw 'Maintenance mode must show the same removal dialog.' }

$entries = @{}
foreach ($row in Get-KlippoRows 'SELECT `Name`, `Value` FROM `Registry` WHERE `Component_`=''InstalledApps''') {
    $entries[$row.StringData(1)] = $row.StringData(2)
}
if ($session.Property('ARPSYSTEMCOMPONENT') -ne '1' -or
    $entries.UninstallString -notlike '* /x * /qf /norestart' -or
    $entries.QuietUninstallString -notlike '* /x * /qn /norestart') {
    throw 'Windows Settings must start the full uninstall dialog. Quiet uninstall must remain silent.'
}

function Test-KlippoRemoval([string]$Case, [bool]$Prompt, [bool]$Cleanup) {
    foreach ($action in 'KlippoRemove', 'ClearKlippoProfile') {
        $expected = if ($action -eq 'KlippoRemove') { $Prompt } else { $Cleanup }
        if ($session.EvaluateCondition($conditions[$action]) -ne [int]$expected) {
            throw "Unexpected $action result in $Case"
        }
    }
}
$session.Property('UILevel') = '5'
Test-KlippoRemoval 'new installation' $false $false
$session.Property('Installed') = '1'
Test-KlippoRemoval 'maintenance' $false $false
$session.Property('REMOVE') = 'ALL'
Test-KlippoRemoval 'keep data' $true $false
$session.Property('KlippoDeleteData') = '1'
Test-KlippoRemoval 'checkbox alone' $true $false
$session.Property('KlippoProfileReady') = '1'
Test-KlippoRemoval 'cancel before approval' $true $false
$session.Property('KlippoCleanupApproved') = '1'
Test-KlippoRemoval 'approved uninstall' $true $true
foreach ($name in 'KlippoDeleteData', 'KlippoProfileReady') {
    $session.Property($name) = ''
    Test-KlippoRemoval "missing $name" $true $false
    $session.Property($name) = '1'
}
foreach ($name in 'UPGRADINGPRODUCTCODE', 'REINSTALL', 'PATCH', 'RESUME') {
    $session.Property($name) = '1'
    Test-KlippoRemoval $name $false $false
    $session.Property($name) = ''
}
foreach ($level in '2', '3', '4') {
    $session.Property('UILevel') = $level
    Test-KlippoRemoval "UI level $level" $false $false
}
Write-Host 'Verified uninstall prompts, default retention and cleanup conditions.'
