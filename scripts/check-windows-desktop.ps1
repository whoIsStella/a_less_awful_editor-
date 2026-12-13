#Requires -Version 7.3
# Exercise the native window and file loader without sending global keystrokes.
[CmdletBinding()]
param(
    [string]$Binary = (Join-Path $PSScriptRoot '..\target\debug\a-less-awful-editor.exe')
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) {
    throw 'The native desktop check requires Windows.'
}

$start = [System.Diagnostics.ProcessStartInfo]::new()
$start.FileName = (Resolve-Path -LiteralPath $Binary).ProviderPath
$start.UseShellExecute = $false
$start.CreateNoWindow = $true # Suppress the console so only the GPUI window can match.
$start.RedirectStandardError = $true
$start.Environment['RUST_BACKTRACE'] = '1'

$folder = [System.IO.Directory]::CreateTempSubdirectory('ale-window-')
$editor = $null
$errors = $null
try {
    $name = 'native window λ.txt'
    $file = Join-Path $folder.FullName $name
    [System.IO.File]::WriteAllText($file, "first line`r`n你好 🦀`r`n")
    $before = (Get-FileHash -LiteralPath $file).Hash
    $start.WorkingDirectory = $folder.FullName
    $start.ArgumentList.Add('--text')
    $start.ArgumentList.Add($file)
    $editor = [System.Diagnostics.Process]::Start($start)
    $errors = $editor.StandardError.ReadToEndAsync()
    Write-Output "Started editor PID $($editor.Id) in Windows session $($editor.SessionId)"

    # MainWindowHandle identifies a visible, unowned top-level window of this
    # process. The title changes from Untitled only after a successful load.
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    $expected = "A Less Awful Editor - $name"
    while ($true) {
        $editor.Refresh()
        if ($editor.HasExited) {
            throw "Editor exited during startup with code $($editor.ExitCode)."
        }
        if ($editor.MainWindowHandle -ne [IntPtr]::Zero -and $editor.MainWindowTitle -ceq $expected) {
            break
        }
        if ($clock.Elapsed.TotalSeconds -ge 45) {
            throw "Expected '$expected' within 45 seconds. Last title was '$($editor.MainWindowTitle)' on handle $($editor.MainWindowHandle)."
        }
        Start-Sleep -Milliseconds 200
    }

    Write-Output "Loaded '$expected' on handle $($editor.MainWindowHandle)"
    if (-not $editor.CloseMainWindow() -or -not $editor.WaitForExit(15000)) {
        throw 'Editor failed to close the clean document after WM_CLOSE.'
    }
    if ($editor.ExitCode -ne 0) {
        throw "Editor exited with code $($editor.ExitCode) after WM_CLOSE."
    }
    if ((Get-FileHash -LiteralPath $file).Hash -ne $before) {
        throw 'The editor changed the fixture during open or close.'
    }
    Write-Output 'Editor shut down cleanly and preserved the UTF-8 file.'
}
finally {
    if ($null -ne $editor) {
        if (-not $editor.HasExited) {
            $editor.Kill($true)
            $null = $editor.WaitForExit(5000)
        }
        if ($null -ne $errors -and $errors.Wait(2000) -and $errors.Result) {
            [Console]::Error.WriteLine($errors.Result)
        }
        $editor.Dispose()
    }
    Remove-Item -LiteralPath $folder.FullName -Recurse -Force
}
