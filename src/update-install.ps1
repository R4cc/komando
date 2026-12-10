# Runs in a separate, unelevated Windows PowerShell process after an in-app update.
# Paths arrive through the environment; never interpolate them into executable script text.
$ErrorActionPreference = 'Stop'
$canRestart = $false
$msiLock = $null
try {
    $parent = Get-Process -Id ([int]$env:KOMANDO_UPDATE_PARENT) -ErrorAction SilentlyContinue
    # Tell Komando the helper is running before it closes its sessions and exits.
    [IO.File]::WriteAllText($env:KOMANDO_UPDATE_READY, 'ready')
    if ($null -ne $parent -and -not $parent.WaitForExit(120000)) {
        throw 'Komando did not close in time. Please try the update again.'
    }
    $canRestart = $true
    # The installer waited in a folder other programs can write to: check it is still the
    # file Komando downloaded and verified before Windows Installer (perhaps elevated) runs it.
    # It stays open, shared for reading only, until Windows Installer is done: nothing can
    # change, replace or rename it between this check and the install. Resolve the canonical
    # path directly from the open handle so an NTFS directory junction on the original path
    # cannot be re-targeted during UAC elevation.
    $msiLock = [IO.File]::Open($env:KOMANDO_UPDATE_MSI, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    Add-Type -Namespace KomandoUpdate -Name Native -MemberDefinition @'
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        public static extern uint GetFinalPathNameByHandleW(
            Microsoft.Win32.SafeHandles.SafeFileHandle hFile,
            System.Text.StringBuilder lpszFilePath,
            uint cchFilePath,
            uint dwFlags);
'@
    $pathBuf = New-Object System.Text.StringBuilder 32768
    $pathLen = [KomandoUpdate.Native]::GetFinalPathNameByHandleW($msiLock.SafeFileHandle, $pathBuf, $pathBuf.Capacity, 0)
    if ($pathLen -eq 0 -or $pathLen -ge $pathBuf.Capacity) {
        throw 'Could not verify the installer path. Please try the update again.'
    }
    $resolvedMsi = $pathBuf.ToString()
    if ($resolvedMsi.StartsWith('\\?\UNC\', [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Refusing to run an installer from a network location.'
    }
    if ($resolvedMsi.StartsWith('\\?\')) {
        $resolvedMsi = $resolvedMsi.Substring(4)
    }
    if ($resolvedMsi -notmatch '^[A-Za-z]:\\') {
        throw 'Could not verify the installer path. Please try the update again.'
    }
    $sha256 = [Security.Cryptography.SHA256]::Create()
    try {
        $digest = [BitConverter]::ToString($sha256.ComputeHash($msiLock)).Replace('-', '')
    } finally {
        $sha256.Dispose()
    }
    if ($digest -ne $env:KOMANDO_UPDATE_SHA256) {
        throw 'The downloaded installer was changed before it could run. Please try the update again.'
    }
    $arguments = @('/i', ('"{0}"' -f $resolvedMsi), '/passive', '/norestart', 'KOMANDO_UPDATING=1')
    $options = @{
        FilePath = (Join-Path $env:SystemRoot 'System32\msiexec.exe')
        Wait = $true
        PassThru = $true
    }
    if ($env:KOMANDO_UPDATE_ALL_USERS -eq '1') {
        $arguments += @('ALLUSERS=1', 'KOMANDO_SCOPE=perMachine')
        # Elevate only Windows Installer. Komando reopens as the original Windows user.
        $options.Verb = 'RunAs'
    } else {
        $arguments += @('ALLUSERS=2', 'MSIINSTALLPERUSER=1', 'KOMANDO_SCOPE=perUser')
    }
    $options.ArgumentList = $arguments
    $installer = Start-Process @options
    # 3010 means installation succeeded but Windows needs a reboot later. Never reboot here.
    if ($installer.ExitCode -notin @(0, 3010)) {
        throw "Windows Installer couldn't finish the update (code $($installer.ExitCode)). Please try again or run the installer manually."
    }
    Remove-Item -LiteralPath $env:KOMANDO_UPDATE_ERROR -Force -ErrorAction SilentlyContinue
} catch {
    $message = "The update did not finish: $($_.Exception.Message)"
    # Even a full or unwritable disk must not prevent reopening the existing app.
    try { [IO.File]::WriteAllText($env:KOMANDO_UPDATE_ERROR, $message) } catch { }
} finally {
    if ($null -ne $msiLock) { $msiLock.Dispose() }
    Remove-Item -LiteralPath $env:KOMANDO_UPDATE_READY -Force -ErrorAction SilentlyContinue
}
if ($canRestart) {
    try {
        Start-Process -FilePath $env:KOMANDO_UPDATE_EXE
    } catch {
        Add-Type -AssemblyName System.Windows.Forms
        [System.Windows.Forms.MessageBox]::Show(
            'Please open Komando from the Start menu to finish the update.', 'Komando update') | Out-Null
    }
}
