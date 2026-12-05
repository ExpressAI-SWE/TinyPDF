param(
    [Parameter(Mandatory)] [string] $StaticExecutable,
    [Parameter(Mandatory)] [string] $DynamicExecutable,
    [Parameter(Mandatory)] [string] $Pdf,
    [string] $BaselineExecutable,
    [ValidateRange(1, 20)] [int] $Runs = 5
)

$ErrorActionPreference = 'Stop'
$variants = [ordered]@{
    Static = (Resolve-Path -LiteralPath $StaticExecutable).Path
    Dynamic = (Resolve-Path -LiteralPath $DynamicExecutable).Path
}
if ($BaselineExecutable) { $variants.Baseline = (Resolve-Path -LiteralPath $BaselineExecutable).Path }
$Pdf = (Resolve-Path -LiteralPath $Pdf).Path

function Measure-PrintEntry([string] $Executable) {
    $start = [Diagnostics.ProcessStartInfo]::new($Executable)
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
        if ($process.ExitCode -ne 0 -or $output.Result -notmatch '(?m)^print_first_call_ms=([\d.]+)\s*$') {
            throw "Print entry point failed for $Executable. $($errors.Result)"
        }
        [double]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture)
    } finally {
        $process.Dispose()
    }
}

$benchWindows = Join-Path $PSScriptRoot 'bench-windows.ps1'
$result = for ($run = 1; $run -le $Runs; $run++) {
    $order = @($variants.Keys)
    if ($run % 2 -eq 0) { [array]::Reverse($order) }
    foreach ($name in $order) {
        $exe = $variants[$name]
        $directory = Split-Path -Parent $exe
        $runtime = @($exe, (Join-Path $directory 'pdfium.dll'))
        if ($name -eq 'Dynamic') { $runtime += Join-Path $directory 'tinypdf_printing.dll' }
        $use = if ($name -ne 'Baseline') { Measure-PrintEntry $exe }
        $settings = @{ Executable = $exe; Runs = 1; WarmupSeconds = 1; IdleSeconds = 2; TrackPrintingModule = $true }
        $idle = @((& $benchWindows @settings | ConvertFrom-Json))[0]
        $reading = @((& $benchWindows @settings -Pdf $Pdf | ConvertFrom-Json))[0]
        if ($idle.PrintingModuleLoaded -or $reading.PrintingModuleLoaded) {
            throw "Printing was loaded during normal reader use in the $name build."
        }
        [PSCustomObject]@{
            Run = $run
            Variant = $name
            RuntimeBytes = ($runtime | Get-Item | Measure-Object Length -Sum).Sum
            FirstPrintEntryMs = $use
            Idle = $idle
            Reading = $reading
        }
    }
}
$result | ConvertTo-Json -Depth 4 -AsArray
