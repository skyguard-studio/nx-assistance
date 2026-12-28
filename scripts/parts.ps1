# For the other scripts: runs programs at the same time, each with a time limit
# and with its output in a file. Windows PowerShell 5.1.

$Root = Split-Path -Parent $PSScriptRoot
$Logs = Join-Path $Root 'target\scripts'
$null = New-Item -ItemType Directory -Force $Logs

$RunningParts = New-Object System.Collections.ArrayList

# Each compiler may take some 3 GB, and Cargo starts one for each processor.
function Get-BuildJobs {
    if ($env:CARGO_BUILD_JOBS) { return $env:CARGO_BUILD_JOBS }
    $gigabytes = (Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB
    $jobs = [math]::Min([Environment]::ProcessorCount, [math]::Floor($gigabytes / 3))
    return [string][math]::Max(1, $jobs)
}

# $Command is a line for cmd.exe. Its paths need their own quotes.
function New-Part {
    param(
        [Parameter(Mandatory)] [string] $Name,
        [Parameter(Mandatory)] [int] $Seconds,
        [Parameter(Mandatory)] [string] $Command,
        [string] $Folder = $Root,
        [hashtable] $Variables = @{}
    )
    $log = Join-Path $Logs (($Name -replace '[^\w.-]', '-') + '.log')
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $env:ComSpec
    # With /s it removes the outer quotes and leaves the others alone.
    $info.Arguments = '/d /s /c "({0}) > "{1}" 2>&1"' -f $Command, $log
    $info.WorkingDirectory = $Folder
    $info.UseShellExecute = $false
    $info.EnvironmentVariables['CARGO_BUILD_JOBS'] = Get-BuildJobs
    $info.EnvironmentVariables['CARGO_TARGET_DIR'] = Join-Path $Root 'target'
    $info.EnvironmentVariables['CARGO_TERM_COLOR'] = 'never'
    $info.EnvironmentVariables['NO_COLOR'] = '1'
    foreach ($key in $Variables.Keys) {
        $info.EnvironmentVariables[$key] = $Variables[$key]
    }
    return [pscustomobject]@{
        Name    = $Name
        Seconds = $Seconds
        Log     = $log
        Info    = $info
        Process = $null
        Clock   = $null
        Failure = $null
    }
}

function Start-Part($Part) {
    $Part.Process = [System.Diagnostics.Process]::Start($Part.Info)
    $Part.Clock = [System.Diagnostics.Stopwatch]::StartNew()
    $null = $RunningParts.Add($Part)
}

# With everything that it has started.
function Stop-Part($Part) {
    if (-not $Part.Process.HasExited) {
        $null = & "$env:SystemRoot\System32\taskkill.exe" /PID $Part.Process.Id /T /F
        $null = $Part.Process.WaitForExit(5000)
    }
    $RunningParts.Remove($Part)
}

# For a `finally`: nothing goes on once the script is over.
function Stop-AllParts {
    foreach ($part in @($RunningParts)) { Stop-Part $part }
}

# Runs them in this order, at most $AtOnce at the same time. Tells how each one
# ends, with the end of its output if it is badly, and gives back those that
# failed.
function Invoke-Parts([object[]] $Parts, [int] $AtOnce = 16) {
    $waiting = New-Object System.Collections.Queue (, $Parts)
    while ($waiting.Count + $RunningParts.Count -gt 0) {
        while ($waiting.Count -gt 0 -and $RunningParts.Count -lt $AtOnce) {
            Start-Part $waiting.Dequeue()
        }
        Start-Sleep -Milliseconds 100
        foreach ($part in @($RunningParts)) {
            $took = $part.Clock.Elapsed.TotalSeconds
            if ($part.Process.HasExited) {
                if ($part.Process.ExitCode -ne 0) {
                    $part.Failure = "salió con el código $($part.Process.ExitCode)"
                }
            } elseif ($took -gt $part.Seconds) {
                $part.Failure = "pasó de su límite de $($part.Seconds) s"
            } else {
                continue
            }
            Stop-Part $part
            if ($part.Failure) {
                Write-Host ('  FALLA  {0} ({1:0} s): {2}' -f $part.Name, $took, $part.Failure) -ForegroundColor Red
                Get-Content $part.Log -Encoding UTF8 | Where-Object { -not $_.StartsWith('{"reason":') } |
                    Select-Object -Last 60 | ForEach-Object { Write-Host "         $_" }
                Write-Host "         Completo en $($part.Log)"
            } else {
                Write-Host ('  bien   {0} ({1:0} s)' -f $part.Name, $took)
            }
        }
    }
    return @($Parts | Where-Object { $_.Failure })
}
