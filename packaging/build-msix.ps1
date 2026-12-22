# Build the unsigned Microsoft Store submission from the repository root with the Windows SDK.
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $BinDir,
    [Parameter(Mandatory)] [string] $Notices,
    [Parameter(Mandatory)] [string] $Out
)
$ErrorActionPreference = 'Stop'

# The Store reserves the fourth field and requires a positive major. Reserve minor zero
# for each major's release candidates, so 1.0.0-rc3 (1.0.3.0) precedes 1.0.0 (1.1.0.0).
if ($Version -cmatch '^([1-9][0-9]*)\.0\.0-rc([1-9][0-9]*)$') {
    $packageVersion = "$($Matches[1]).0.$($Matches[2]).0"
} elseif ($Version -cmatch '^([1-9][0-9]*)\.([0-9]+)\.([0-9]+)$') {
    $packageVersion = "$($Matches[1]).$([int]$Matches[2] + 1).$($Matches[3]).0"
} else {
    throw "Unsupported MSIX version: $Version"
}
foreach ($field in $packageVersion.Split('.')) {
    if ([int]$field -gt 65535) { throw "MSIX version out of range: $Version" }
}

$exe = Get-Item -LiteralPath (Join-Path $BinDir 'komando.exe')
if ($exe.VersionInfo.ProductVersion -cne $Version) {
    throw "Expected Komando $Version, found $($exe.VersionInfo.ProductVersion) in $($exe.FullName)"
}
$sdk = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots').KitsRoot10
$makeAppx = Get-ChildItem "$sdk\bin\10.*\x64\makeappx.exe" |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending | Select-Object -First 1
if (!$makeAppx) { throw 'Install the Windows SDK with MakeAppx.exe.' }

# Use a fresh directory so the package contains only the intended release files.
$root = (New-Item -ItemType Directory -Force -Path 'target\msix').FullName
$stage = (New-Item -ItemType Directory -Path (Join-Path $root ([guid]::NewGuid().ToString()))).FullName
try {
    Copy-Item -LiteralPath $exe.FullName -Destination "$stage\komando.exe"
    Copy-Item -LiteralPath 'LICENSE' -Destination "$stage\LICENSE.txt"
    Copy-Item -LiteralPath $Notices -Destination "$stage\THIRD-PARTY-NOTICES.txt"
    $manifest = Get-Content -Raw -LiteralPath "$PSScriptRoot\AppxManifest.xml"
    $manifest.Replace('$PackageVersion', $packageVersion) | Set-Content -LiteralPath "$stage\AppxManifest.xml" -Encoding utf8

    Add-Type -AssemblyName System.Drawing
    $assets = New-Item -ItemType Directory -Path "$stage\Assets"
    $icon = [System.Drawing.Image]::FromFile((Resolve-Path 'assets\icon.png').Path)
    try {
        $logos = @{ StoreLogo = 50; Square44x44Logo = 44; Square150x150Logo = 150 }
        foreach ($name in $logos.Keys) {
            $size = $logos[$name]
            $bitmap = [System.Drawing.Bitmap]::new($size, $size)
            try {
                $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
                try {
                    $graphics.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
                    $graphics.DrawImage($icon, 0, 0, $size, $size)
                } finally { $graphics.Dispose() }
                $bitmap.Save((Join-Path $assets.FullName "$name.png"), [System.Drawing.Imaging.ImageFormat]::Png)
            } finally { $bitmap.Dispose() }
        }
    } finally { $icon.Dispose() }

    & $makeAppx.FullName pack /o /h SHA256 /d $stage /p $Out
    if ($LASTEXITCODE -ne 0) { throw 'MakeAppx failed' }
} finally {
    if ([IO.Path]::GetDirectoryName($stage) -eq $root) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
