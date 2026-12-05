param(
    [Parameter(Mandatory)] [string] $Executable,
    [string] $Pdf,
    [switch] $ProbeOnly
)

$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $Executable).Path
$directory = Split-Path -Parent $exe
$module = Join-Path $directory 'tinypdf_printing.dll'
if (-not (Test-Path -LiteralPath $module -PathType Leaf)) { throw 'The packaged print DLL is missing.' }

function Invoke-PrintProbe([string] $Path, [string] $WorkingDirectory) {
    $start = [Diagnostics.ProcessStartInfo]::new($Path)
    $start.WorkingDirectory = $WorkingDirectory
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.ArgumentList.Add('--benchmark-print')
    $process = [Diagnostics.Process]::Start($start)
    try {
        $output = $process.StandardOutput.ReadToEndAsync()
        $errors = $process.StandardError.ReadToEndAsync()
        if (-not $process.WaitForExit(15000)) {
            $process.Kill($true)
            throw 'Timed out waiting for the print entry point.'
        }
        [pscustomobject]@{ Code = $process.ExitCode; Output = $output.Result; Error = $errors.Result }
    } finally {
        $process.Dispose()
    }
}

function Assert-PrintAvailable([string] $Path, [string] $WorkingDirectory) {
    $probe = Invoke-PrintProbe $Path $WorkingDirectory
    if ($probe.Code -ne 0 -or $probe.Output -notmatch '(?m)^print_first_call_ms=([\d.]+)\s*$') {
        throw "Could not activate the shipped printing module. $($probe.Error)"
    }
}

Assert-PrintAvailable $exe $directory
if ($ProbeOnly) { return }
if (-not $Pdf) { throw 'Supply -Pdf to exercise module failures with a real PDF.' }
$Pdf = (Resolve-Path -LiteralPath $Pdf).Path

$work = [IO.Directory]::CreateTempSubdirectory('TinyPDF-module-test-').FullName
$reader = Join-Path $work 'reader'
$isolatedExe = Join-Path $reader 'tinypdf.exe'
$isolatedModule = Join-Path $reader 'tinypdf_printing.dll'
$pdfium = Join-Path $directory 'pdfium.dll'
$verifyReader = Join-Path $PSScriptRoot 'bench-pdfium.ps1'
$fixture = Join-Path $work 'wrong_version.rs'

function Assert-PrintFailure([string] $Expected, [switch] $CheckReading) {
    $probe = Invoke-PrintProbe $isolatedExe $work
    if ($probe.Code -eq 0 -or $probe.Error -notlike "*$Expected*") {
        throw "Expected printing to fail with '$Expected'. $($probe.Error)"
    }
    if ($CheckReading) { & $verifyReader -Executable $isolatedExe -Pdf $Pdf -Runs 1 | Out-Null }
}

try {
    New-Item -Path $reader -ItemType Directory | Out-Null
    Copy-Item -LiteralPath $exe, $pdfium -Destination $reader
    Copy-Item -LiteralPath $module -Destination $work
    Assert-PrintFailure 'Windows printing is unavailable' -CheckReading

    [IO.File]::WriteAllText($isolatedModule, 'This is not a Windows DLL.')
    Assert-PrintFailure 'Windows printing is unavailable' -CheckReading

    Copy-Item -LiteralPath $pdfium -Destination $isolatedModule -Force
    Assert-PrintFailure 'does not expose a compatible ABI version'

    '#[unsafe(no_mangle)] pub extern "C" fn tinypdf_print_abi() -> u32 { 999 }' |
        Set-Content -LiteralPath $fixture -Encoding ascii
    & rustc --edition 2024 --crate-type cdylib -C target-feature=+crt-static -o $isolatedModule $fixture
    if ($LASTEXITCODE) { throw 'Could not compile the incompatible module test fixture.' }
    Assert-PrintFailure 'ABI 999 is incompatible' -CheckReading

    Copy-Item -LiteralPath $module -Destination $isolatedModule -Force
    Assert-PrintAvailable $isolatedExe $work
    Write-Output 'Printing passed valid, missing, working-directory isolation, damaged, incompatible, and restored payload checks.'
} finally {
    # Only remove files in the two directories this script created.
    foreach ($folder in $reader, $work) {
        if (Test-Path -LiteralPath $folder) {
            Get-ChildItem -LiteralPath $folder -File | Remove-Item
            Remove-Item -LiteralPath $folder
        }
    }
}
