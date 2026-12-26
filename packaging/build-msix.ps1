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
$makePri = Join-Path $makeAppx.DirectoryName 'makepri.exe'
if (!(Test-Path -LiteralPath $makePri)) { throw 'Install the Windows SDK with MakePri.exe.' }

function New-ScaledBitmap($Source, [int] $Size, $Attrs) {
    $bitmap = [System.Drawing.Bitmap]::new($Size, $Size)
    try {
        $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
        try {
            $graphics.CompositingMode = [System.Drawing.Drawing2D.CompositingMode]::SourceCopy
            $graphics.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
            $graphics.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            $graphics.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
            $graphics.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
            $dest = [System.Drawing.Rectangle]::new(0, 0, $Size, $Size)
            $graphics.DrawImage($Source, $dest, 0, 0, $Source.Width, $Source.Height, [System.Drawing.GraphicsUnit]::Pixel, $Attrs)
        } finally { $graphics.Dispose() }
        return $bitmap
    } catch {
        $bitmap.Dispose()
        throw
    }
}

# Use a fresh directory so the package contains only the intended release files.
$root = (New-Item -ItemType Directory -Force -Path 'target\msix').FullName
$stage = (New-Item -ItemType Directory -Path (Join-Path $root ([guid]::NewGuid().ToString()))).FullName
$priConfig = "$stage.priconfig.xml"
try {
    Copy-Item -LiteralPath $exe.FullName -Destination "$stage\komando.exe"
    Copy-Item -LiteralPath 'LICENSE' -Destination "$stage\LICENSE.txt"
    Copy-Item -LiteralPath $Notices -Destination "$stage\THIRD-PARTY-NOTICES.txt"
    $manifest = Get-Content -Raw -LiteralPath "$PSScriptRoot\AppxManifest.xml"
    $manifest.Replace('$PackageVersion', $packageVersion) | Set-Content -LiteralPath "$stage\AppxManifest.xml" -Encoding utf8

    Add-Type -AssemblyName System.Drawing
    $assets = New-Item -ItemType Directory -Path "$stage\Assets"
    $icon = [System.Drawing.Image]::FromFile((Resolve-Path 'assets\icon.png').Path)
    $attrs = [System.Drawing.Imaging.ImageAttributes]::new()
    $mip256 = $null
    try {
        $attrs.SetWrapMode([System.Drawing.Drawing2D.WrapMode]::TileFlipXY)
        # Render a 256 px mip once from the 1024 px source so sizes <= 128 px sample 16x fewer pixels.
        $mip256 = New-ScaledBitmap $icon 256 $attrs
        $renderedBySize = @{}
        $saveSized = {
            param([int] $Size, [string] $Path)
            if ($renderedBySize.ContainsKey($Size)) {
                Copy-Item -LiteralPath $renderedBySize[$Size] -Destination $Path
                return
            }
            if ($Size -eq 256) {
                $mip256.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
            } else {
                $src = if ($Size -le 128) { $mip256 } else { $icon }
                $bmp = New-ScaledBitmap $src $Size $attrs
                try { $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png) }
                finally { $bmp.Dispose() }
            }
            $renderedBySize[$Size] = $Path
        }
        # Scale-qualified logos for crisp rendering at 100%-400% DPI (no unqualified duplicates
        # alongside scale-100, which MakePri rejects).
        $logos = @{ StoreLogo = 50; Square44x44Logo = 44; Square150x150Logo = 150 }
        $scales = @(100, 125, 150, 200, 400)
        foreach ($name in $logos.Keys) {
            $base = $logos[$name]
            foreach ($scale in $scales) {
                $size = [int][Math]::Ceiling($base * $scale / 100.0)
                & $saveSized $size (Join-Path $assets.FullName "$name.scale-$scale.png")
            }
        }
        # Target-size and unplated taskbar/Start icons so Windows does not place Komando's
        # rounded icon on an accent-colored backplate or scale a 44 px bitmap up at high DPI.
        $targetSizes = @(16, 20, 24, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256)
        foreach ($size in $targetSizes) {
            $plated = Join-Path $assets.FullName "Square44x44Logo.targetsize-$size.png"
            & $saveSized $size $plated
            Copy-Item -LiteralPath $plated -Destination (Join-Path $assets.FullName "Square44x44Logo.altform-unplated_targetsize-$size.png")
            Copy-Item -LiteralPath $plated -Destination (Join-Path $assets.FullName "Square44x44Logo.altform-lightunplated_targetsize-$size.png")
        }
    } finally {
        if ($mip256) { $mip256.Dispose() }
        $attrs.Dispose()
        $icon.Dispose()
    }

    # Index the qualified icon assets into a single resources.pri (no split scale packages).
    & $makePri createconfig /cf $priConfig /dq lang-en-US /pv 10.0.0 /o
    if ($LASTEXITCODE -ne 0) { throw 'MakePri createconfig failed' }
    [xml]$cfg = Get-Content -Raw -LiteralPath $priConfig
    foreach ($node in @($cfg.SelectNodes('//packaging'))) {
        [void]$node.ParentNode.RemoveChild($node)
    }
    $cfg.Save($priConfig)
    & $makePri new /pr $stage /cf $priConfig /mn "$stage\AppxManifest.xml" /of "$stage\resources.pri" /o
    if ($LASTEXITCODE -ne 0) { throw 'MakePri new failed' }

    & $makeAppx.FullName pack /o /h SHA256 /d $stage /p $Out
    if ($LASTEXITCODE -ne 0) { throw 'MakeAppx failed' }
} finally {
    if (Test-Path -LiteralPath $priConfig) {
        Remove-Item -LiteralPath $priConfig -Force
    }
    if ([IO.Path]::GetDirectoryName($stage) -eq $root) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
