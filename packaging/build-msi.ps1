# Builds the Komando MSI from packaging/komando.wxs with WiX v5. Run from the repository root,
# with the WiX tool installed (dotnet tool install --global wix --version 5.0.2):
#   ./packaging/build-msi.ps1 -Version 1.2.3 -BinDir target\release -Notices THIRD-PARTY-NOTICES.txt -Out Komando.msi
# Used by the CI workflow (to catch installer mistakes on every push) and the Release workflow.
# The notices come from packaging/third-party-notices.sh.
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $BinDir,
    [Parameter(Mandatory)] [string] $Notices,
    [Parameter(Mandatory)] [string] $Out
)
$ErrorActionPreference = 'Stop'
$wixVersion = '5.0.2'

# Windows Installer compares three numeric fields. Place major release candidates at
# the end of the previous major so the final release can upgrade them normally.
if ($Version -cmatch '^([1-9][0-9]*)\.0\.0-rc([1-9][0-9]*)$') {
    $major = [int]$Matches[1]
    $candidate = [int]$Matches[2]
    if ($major -gt 255 -or $candidate -gt 65535) { throw "MSI version out of range: $Version" }
    $msiVersion = "$($major - 1).255.$candidate"
} else {
    $msiVersion = $Version
}

# The setup pages come from the UI extension, opening Komando at the end from the Util one.
foreach ($ext in 'WixToolset.UI.wixext', 'WixToolset.Util.wixext') {
    wix extension add -g "$ext/$wixVersion"
    if ($LASTEXITCODE -ne 0) { throw "Couldn't add the WiX extension $ext" }
}

wix build packaging/komando.wxs -arch x64 `
    -ext WixToolset.UI.wixext -ext WixToolset.Util.wixext `
    -culture en-US -loc packaging/komando.en-us.wxl `
    -d "Version=$msiVersion" -d "BinDir=$BinDir" -d "Notices=$Notices" -o $Out
if ($LASTEXITCODE -ne 0) { throw "wix build failed" }
