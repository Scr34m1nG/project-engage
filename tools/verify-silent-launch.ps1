#Requires -Version 7.0

[CmdletBinding()]
param(
    [string]$Exe,
    [int]$Seconds = 10,
    [switch]$ExpectNoConsole,
    [switch]$RequireWindow,
    [string]$WindowClass = 'EngageCyberFlyoutClass',
    [switch]$StopAfter,
    [switch]$StaticCheck,
    [switch]$Json
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$denyList = @(
    'conhost.exe'
    'sc.exe'
    'schtasks.exe'
    'cmd.exe'
    'taskkill.exe'
    'powershell.exe'
    'pwsh.exe'
)
$denyLookup = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
foreach ($name in $denyList) {
    [void]$denyLookup.Add($name)
}

$windowWaitSeconds = 5
$pollIntervalMs = 200

function Add-DenyHit {
    param(
        [System.Collections.Generic.List[object]]$Hits,
        [System.Collections.Generic.HashSet[string]]$HitKeys,
        [string]$Name,
        [uint32]$ProcessId,
        [uint32]$ParentProcessId,
        [string]$Source
    )

    $key = '{0}|{1}' -f $ProcessId, $Name.ToLowerInvariant()
    if ($HitKeys.Add($key)) {
        $Hits.Add([pscustomobject]@{
                time      = (Get-Date).ToString('o')
                pid       = $ProcessId
                name      = $Name
                parentPid = $ParentProcessId
                source    = $Source
            })
    }
}

function Show-Summary {
    param($Summary)

    if ($Summary.mode -eq 'static') {
        Write-Output 'Project Engage static spawn check'
        Write-Output "Scan root: $($Summary.staticScanRoot)"
        if ($Summary.staticMatchCount -eq 0) {
            Write-Output 'RESULT: PASS - no Command::new sites outside platform/spawn.rs'
        }
        else {
            Write-Output "RESULT: FAIL - $($Summary.staticMatchCount) Command::new site(s) outside platform/spawn.rs"
            foreach ($match in $Summary.staticMatches) {
                Write-Output ('  {0}:{1}: {2}' -f $match.path, $match.line, $match.text)
            }
        }
        Write-Output "Exit code: $($Summary.exitCode)"
        return
    }

    Write-Output 'Project Engage silent-launch verification'
    Write-Output "Target:     $($Summary.target)"
    Write-Output "PID:        $($Summary.pid)"
    Write-Output "Elapsed:    $($Summary.elapsedSeconds) s (sampled $($Summary.secondsRequested) s)"
    if ($Summary.eventTrace) {
        Write-Output 'Confidence: event trace (Win32_ProcessStartTrace)'
    }
    else {
        Write-Output "Confidence: polling only - lower confidence. $($Summary.eventTraceNote)"
    }

    if (-not $Summary.windowRequired) {
        Write-Output "Window:     not checked (-RequireWindow not set; class '$($Summary.windowClass)')"
    }
    elseif ($Summary.windowFound) {
        Write-Output "Window:     class '$($Summary.windowClass)' found after $($Summary.windowTimeSeconds) s"
    }
    else {
        Write-Output "Window:     class '$($Summary.windowClass)' NOT found within $windowWaitSeconds s"
    }

    Write-Output "Deny-list descendants: $(@($Summary.hits).Count)"
    foreach ($hit in $Summary.hits) {
        Write-Output ('  [{0}] pid={1} {2} parent={3} at {4}' -f $hit.source, $hit.pid, $hit.name, $hit.parentPid, $hit.time)
    }

    if ($Summary.stopRequested) {
        if ($Summary.stopped) {
            Write-Output 'Stop:       launched process stopped (PID only)'
        }
        else {
            Write-Output "Stop:       not stopped ($($Summary.stopNote))"
        }
    }

    if ($Summary.error) {
        Write-Output "ERROR:      $($Summary.error)"
    }

    if ($Summary.pass) {
        Write-Output 'RESULT: PASS'
    }
    else {
        Write-Output "RESULT: FAIL - $($Summary.failureReason)"
    }
    Write-Output "Exit code: $($Summary.exitCode)"
}

$summary = [ordered]@{
    mode              = $(if ($StaticCheck) { 'static' } else { 'runtime' })
    target            = $null
    pid               = $null
    elapsedSeconds    = $null
    secondsRequested  = $Seconds
    windowClass       = $WindowClass
    windowRequired    = [bool]$RequireWindow
    windowFound       = $false
    windowTimeSeconds = $null
    confidence        = $null
    eventTrace        = $false
    eventTraceNote    = $null
    denyList          = $denyList
    hits              = @()
    stopRequested     = [bool]$StopAfter
    stopped           = $false
    stopNote          = $null
    pass              = $false
    failureReason     = $null
    exitCode          = 2
    error             = $null
    staticScanRoot    = $null
    staticMatchCount  = $null
    staticMatches     = @()
}

$sourceId = $null
$launchedPid = [uint32]0
$stopwatch = $null

try {
    if ($StaticCheck) {
        $repoRoot = Split-Path -Parent $PSScriptRoot
        $scanRoot = Join-Path $repoRoot 'crates/engage-ui/src'
        if (-not (Test-Path -LiteralPath $scanRoot -PathType Container)) {
            throw "Source directory not found: $scanRoot"
        }

        $files = @(Get-ChildItem -LiteralPath $scanRoot -Recurse -File -Filter '*.rs')
        $rawMatches = @($files | Select-String -Pattern 'Command::new' -SimpleMatch)
        $sites = @($rawMatches | Where-Object { $_.Path -notmatch '(?i)[\\/]platform[\\/]spawn\.rs$' })

        $summary.staticScanRoot = $scanRoot
        $summary.staticMatches = @(foreach ($site in $sites) {
                [pscustomobject]@{
                    path = [System.IO.Path]::GetRelativePath($repoRoot, $site.Path).Replace('\', '/')
                    line = $site.LineNumber
                    text = $site.Line.Trim()
                }
            })
        $summary.staticMatchCount = $summary.staticMatches.Count
        $summary.pass = ($summary.staticMatchCount -eq 0)
        $summary.exitCode = $(if ($summary.pass) { 0 } else { 1 })
    }
    else {
        if ([string]::IsNullOrWhiteSpace($Exe)) {
            throw '-Exe is required unless -StaticCheck is used.'
        }
        if ($Seconds -lt 1) {
            throw '-Seconds must be at least 1.'
        }

        $exePath = (Resolve-Path -LiteralPath $Exe -ErrorAction Stop).Path
        if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
            throw "Executable not found: $exePath"
        }
        $summary.target = $exePath

        if ($RequireWindow -and -not ('EngageVerify.Native' -as [type])) {
            Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace EngageVerify {
    public static class Native {
        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        public static extern IntPtr FindWindowW(string lpClassName, IntPtr lpWindowName);
    }
}
'@
        }

        $principal = [System.Security.Principal.WindowsPrincipal]::new(
            [System.Security.Principal.WindowsIdentity]::GetCurrent())
        $isAdmin = $principal.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)
        $summary.eventTraceNote = 'not elevated; using Win32_Process polling'

        $sourceId = 'EngageVerify_' + [guid]::NewGuid().ToString('N')
        if ($isAdmin) {
            try {
                Register-CimIndicationEvent -Query 'SELECT * FROM Win32_ProcessStartTrace' `
                    -SourceIdentifier $sourceId -ErrorAction Stop | Out-Null
                $summary.eventTrace = $true
                $summary.eventTraceNote = 'elevated; Win32_ProcessStartTrace active'
            }
            catch {
                $summary.eventTraceNote = "elevated but event registration failed: $($_.Exception.Message)"
            }
        }
        $summary.confidence = $(if ($summary.eventTrace) { 'event-trace' } else { 'polling' })

        $hits = [System.Collections.Generic.List[object]]::new()
        $hitKeys = [System.Collections.Generic.HashSet[string]]::new()
        $descendantPids = [System.Collections.Generic.HashSet[uint32]]::new()

        $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
        $process = Start-Process -FilePath $exePath -PassThru -ErrorAction Stop
        $launchedPid = [uint32]$process.Id
        $summary.pid = $launchedPid
        [void]$descendantPids.Add($launchedPid)

        $sampleMs = $Seconds * 1000
        $windowDeadlineMs = $windowWaitSeconds * 1000
        $windowFound = $false

        while ($true) {
            $elapsedMs = $stopwatch.ElapsedMilliseconds
            $samplingDue = $elapsedMs -lt $sampleMs
            $windowDue = $RequireWindow -and -not $windowFound -and $elapsedMs -lt $windowDeadlineMs
            if (-not $samplingDue -and -not $windowDue) {
                break
            }

            if ($samplingDue) {
                if ($summary.eventTrace) {
                    $sliceMs = [Math]::Min($pollIntervalMs, [Math]::Max(10, $sampleMs - $elapsedMs))
                    Wait-Event -SourceIdentifier $sourceId -Timeout ([Math]::Max(0.01, $sliceMs / 1000.0)) `
                        -ErrorAction SilentlyContinue | Out-Null

                    $events = @(Get-Event -SourceIdentifier $sourceId -ErrorAction SilentlyContinue)
                    foreach ($event in $events) {
                        $record = $event.SourceEventArgs.NewEvent
                        $childPid = [uint32]$record.ProcessID
                        $parentPid = [uint32]$record.ParentProcessID
                        $childName = [string]$record.ProcessName

                        if ($descendantPids.Contains($parentPid)) {
                            [void]$descendantPids.Add($childPid)
                            if ($denyLookup.Contains($childName)) {
                                Add-DenyHit -Hits $hits -HitKeys $hitKeys -Name $childName `
                                    -ProcessId $childPid -ParentProcessId $parentPid -Source 'event-trace'
                            }
                        }
                        Remove-Event -EventIdentifier $event.EventIdentifier -ErrorAction SilentlyContinue
                    }
                }
                else {
                    $snapshot = @(Get-CimInstance -ClassName Win32_Process `
                            -Property ProcessId, ParentProcessId, Name -ErrorAction Stop)
                    $parentOf = @{}
                    foreach ($entry in $snapshot) {
                        $parentOf[[uint32]$entry.ProcessId] = [uint32]$entry.ParentProcessId
                    }

                    foreach ($entry in $snapshot) {
                        $childPid = [uint32]$entry.ProcessId
                        if ($descendantPids.Contains($childPid)) {
                            continue
                        }

                        $current = $childPid
                        $guard = 0
                        while ($parentOf.ContainsKey($current) -and $guard -lt 64) {
                            $current = $parentOf[$current]
                            if ($descendantPids.Contains($current)) {
                                [void]$descendantPids.Add($childPid)
                                $childName = [string]$entry.Name
                                if ($denyLookup.Contains($childName)) {
                                    Add-DenyHit -Hits $hits -HitKeys $hitKeys -Name $childName `
                                        -ProcessId $childPid -ParentProcessId ([uint32]$entry.ParentProcessId) -Source 'polling'
                                }
                                break
                            }
                            $guard++
                        }
                    }
                }
            }

            if ($RequireWindow -and -not $windowFound -and $stopwatch.ElapsedMilliseconds -le $windowDeadlineMs) {
                $handle = [EngageVerify.Native]::FindWindowW($WindowClass, [IntPtr]::Zero)
                if ($handle -ne [IntPtr]::Zero) {
                    $windowFound = $true
                    $summary.windowFound = $true
                    $summary.windowTimeSeconds = [Math]::Round($stopwatch.Elapsed.TotalSeconds, 3)
                }
            }

            if (-not $summary.eventTrace) {
                Start-Sleep -Milliseconds $pollIntervalMs
            }
            elseif (-not $samplingDue) {
                Start-Sleep -Milliseconds 50
            }
        }

        $summary.elapsedSeconds = [Math]::Round($stopwatch.Elapsed.TotalSeconds, 3)
        $summary.hits = @($hits)

        $failures = @()
        if ($ExpectNoConsole -and $hits.Count -gt 0) {
            $failures += "observed $($hits.Count) deny-list descendant(s)"
        }
        if ($RequireWindow -and -not $windowFound) {
            $failures += "window '$WindowClass' not found within $windowWaitSeconds s"
        }
        $summary.failureReason = $(if ($failures.Count -gt 0) { $failures -join '; ' } else { $null })
        $summary.pass = ($failures.Count -eq 0)
        $summary.exitCode = $(if ($summary.pass) { 0 } else { 1 })
    }
}
catch {
    $summary.error = $_.Exception.Message
    $summary.failureReason = $_.Exception.Message
    $summary.pass = $false
    $summary.exitCode = 2
    if ($null -ne $stopwatch) {
        $summary.elapsedSeconds = [Math]::Round($stopwatch.Elapsed.TotalSeconds, 3)
    }
}
finally {
    if ($sourceId) {
        try {
            Unregister-Event -SourceIdentifier $sourceId -ErrorAction SilentlyContinue
        }
        catch {
            Write-Verbose "Failed to unregister event subscription: $($_.Exception.Message)"
        }
        $queued = @(Get-Event -SourceIdentifier $sourceId -ErrorAction SilentlyContinue)
        foreach ($event in $queued) {
            Remove-Event -EventIdentifier $event.EventIdentifier -ErrorAction SilentlyContinue
        }
    }

    if ($StopAfter -and $launchedPid -gt 0) {
        try {
            $target = Get-Process -Id $launchedPid -ErrorAction SilentlyContinue
            if ($null -eq $target) {
                $summary.stopNote = 'process already exited'
            }
            else {
                Stop-Process -Id $launchedPid -Force -ErrorAction Stop
                Wait-Process -Id $launchedPid -Timeout 5 -ErrorAction SilentlyContinue
                $summary.stopped = $true
            }
        }
        catch {
            $summary.stopNote = $_.Exception.Message
        }
    }
}

if ($Json) {
    $summary | ConvertTo-Json -Depth 6
}
else {
    Show-Summary -Summary $summary
}
exit $summary.exitCode
