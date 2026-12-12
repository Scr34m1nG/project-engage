#Requires -Version 7.0
<#
.SYNOPSIS
M8 end-to-end install verification for Project Engage v2.0.0.

.DESCRIPTION
Run this in M8 WITH the user's confirmation. It is designed to run
NON-elevated: every admin action goes through Start-Process -Verb RunAs
(installer, uninstaller, sc stop), which is exactly the surface where UAC is
allowed to appear. The repair trigger and the UI launch run directly in this
non-elevated shell, which is the proof that they need no elevation.

Sections:
  0. Pre-state snapshot (service, tasks, HKCU Run, ARP, install dir, config)
  1. Install (one UAC, approved by the operator)
  2. Verify service RUNNING + bin path, legacy task gone, repair task exists
     with the fixed highest/interactive action, HKCU Run, ARP 2.0.0
  3. Launch the installed UI non-elevated: zero console children, UI process
     token not elevated, tray/flyout window present
  4. sc stop completes within 5 s (AC-4); hidden schtasks /run triggers the
     repair task with no consent.exe (no UAC); service returns to RUNNING
  5. Uninstall (one UAC; answer the two dialogs, default keeps settings)
  6. Verify full cleanup

The uninstaller shows two interactive MessageBoxes (confirm, then settings).
Answer them when they appear; "keep settings" preserves
C:\ProgramData\ProjectEngage.

.PARAMETER InstallerPath
Single-file installer (default: dist\ProjectEngage-Setup.exe).
.PARAMETER InstallDir
Expected install directory (default: %ProgramFiles%\ProjectEngage).
.PARAMETER SkipUninstall
Stop after the repair section (keeps the app installed).
#>
param(
    [string]$InstallerPath = '',
    [string]$InstallDir = '',
    [switch]$SkipUninstall
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$ServiceName = 'ProjectEngage'
$LegacyTask = 'ProjectEngageUI'
$RepairTask = 'ProjectEngageServiceRepair'
$RunValue = 'ProjectEngage'
$RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$ArpKey = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\ProjectEngage'
$ProgramDataDir = 'C:\ProgramData\ProjectEngage'

$root = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($InstallerPath)) {
    $InstallerPath = Join-Path $root 'dist\ProjectEngage-Setup.exe'
}
if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    $InstallDir = Join-Path $env:ProgramFiles 'ProjectEngage'
}
$UninstallerPath = Join-Path $InstallDir 'Uninstall.exe'

$failures = [System.Collections.Generic.List[string]]::new()
$denyList = @('conhost.exe', 'sc.exe', 'schtasks.exe', 'cmd.exe', 'taskkill.exe', 'powershell.exe', 'pwsh.exe')

function Assert-Step {
    param([string]$Name, [bool]$Ok, [string]$Detail)
    if ($Ok) {
        Write-Host "PASS: $Name" -ForegroundColor Green
    }
    else {
        Write-Host "FAIL: $Name - $Detail" -ForegroundColor Red
        $failures.Add("${Name}: $Detail")
    }
}

function Get-ServiceState {
    $out = & sc.exe query $ServiceName 2>&1 | Out-String
    if ($out -match 'STATE\s*:\s*\d+\s+(\w+)') {
        return $Matches[1].ToUpperInvariant()
    }
    return 'ABSENT'
}

function Get-ServiceBinPath {
    $out = & sc.exe qc $ServiceName 2>&1 | Out-String
    if ($out -match 'BINARY_PATH_NAME\s*:\s*(.+)') {
        return $Matches[1].Trim()
    }
    return ''
}

function Get-ConsentCount {
    return @(Get-Process -Name consent -ErrorAction SilentlyContinue).Count
}

function Get-ProcessElevation {
    # True when the process token is elevated.
    param([int]$ProcessId)
    $code = @'
using System;
using System.Runtime.InteropServices;
public static class TokenQuery {
    [DllImport("advapi32.dll", SetLastError = true)]
    private static extern bool OpenProcessToken(IntPtr h, uint access, out IntPtr token);
    [DllImport("advapi32.dll", SetLastError = true)]
    private static extern bool GetTokenInformation(IntPtr token, int cls, IntPtr buf, uint len, out uint ret);
    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr h);
    public static int Elevated(IntPtr handle) {
        IntPtr token;
        if (!OpenProcessToken(handle, 0x0008 /* TOKEN_QUERY */, out token)) return -1;
        try {
            uint ret = 0;
            GetTokenInformation(token, 20 /* TokenElevation */, IntPtr.Zero, 0, out ret);
            IntPtr buf = Marshal.AllocHGlobal((int)ret);
            try {
                if (!GetTokenInformation(token, 20, buf, ret, out ret)) return -1;
                return Marshal.ReadInt32(buf);
            } finally { Marshal.FreeHGlobal(buf); }
        } finally { CloseHandle(token); }
    }
}
'@
    Add-Type -TypeDefinition $code -ErrorAction SilentlyContinue
    $proc = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
    if ($null -eq $proc) { return $null }
    $r = [TokenQuery]::Elevated($proc.Handle)
    return $(if ($r -eq 1) { $true } elseif ($r -eq 0) { $false } else { $null })
}

function Get-TaskSpec {
    param([string]$TaskName)
    try {
        $task = Get-ScheduledTask -TaskName $TaskName -ErrorAction Stop
        $action = $task.Actions | Select-Object -First 1
        return @{
            Exists   = $true
            Execute  = $action.Execute
            Arguments = $action.Arguments
            RunLevel = [string]$task.Principal.RunLevel
            LogonType = [string]$task.Principal.LogonType
        }
    }
    catch {
        return @{ Exists = $false }
    }
}

function Wait-ServiceState {
    param([string]$State, [int]$TimeoutSeconds)
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        if ((Get-ServiceState) -eq $State) { return $true }
        Start-Sleep -Milliseconds 500
    }
    return $(Get-ServiceState) -eq $State
}

function Stop-Service {
    # sc stop needs admin; RunAs is allowed here (M8 operator action).
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    Start-Process -FilePath 'sc.exe' -ArgumentList "stop $ServiceName" -Verb RunAs -Wait -WindowStyle Hidden
    $stopped = Wait-ServiceState -State 'STOPPED' -TimeoutSeconds 10
    return @{ Stopped = $stopped; Elapsed = $sw.Elapsed }
}

function Sample-ConsoleChildren {
    # Polls for console/deny-list processes whose parent chain includes $pid.
    param([int]$RootPid, [int]$Seconds)
    $hits = [System.Collections.Generic.List[string]]::new()
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        $procs = @(Get-CimInstance -ClassName Win32_Process -Property ProcessId, ParentProcessId, Name -ErrorAction SilentlyContinue)
        $parentOf = @{}
        foreach ($p in $procs) { $parentOf[[uint32]$p.ProcessId] = [uint32]$p.ParentProcessId }
        foreach ($p in $procs) {
            if ($denyList -notcontains $p.Name) { continue }
            $cur = [uint32]$p.ProcessId
            $guard = 0
            while ($parentOf.ContainsKey($cur) -and $guard -lt 64) {
                if ($cur -eq $RootPid) { $hits.Add($p.Name); break }
                $cur = $parentOf[$cur]
                $guard++
            }
        }
        Start-Sleep -Milliseconds 250
    }
    return ,$hits
}

$swTotal = [System.Diagnostics.Stopwatch]::StartNew()
Write-Host 'Project Engage v2.0.0 install verification (M8)' -ForegroundColor Cyan

# ---------------------------------------------------------------- 0. pre-state
Write-Host "`n[0] Pre-state snapshot"
$preState = [ordered]@{
    serviceState   = Get-ServiceState
    serviceBinPath = Get-ServiceBinPath
    legacyTask     = (Get-TaskSpec $LegacyTask).Exists
    repairTask     = (Get-TaskSpec $RepairTask).Exists
    runValue       = $(if (Test-Path $RunKey) { (Get-ItemProperty -Path $RunKey -Name $RunValue -ErrorAction SilentlyContinue).$RunValue } else { $null })
    arpVersion     = $(if (Test-Path $ArpKey) { (Get-ItemProperty -Path $ArpKey -Name DisplayVersion -ErrorAction SilentlyContinue).DisplayVersion } else { $null })
    installDir     = $(Test-Path $InstallDir)
    configJson     = $(Test-Path (Join-Path $ProgramDataDir 'config.json'))
    configV1Bak    = $(Test-Path (Join-Path $ProgramDataDir 'config.v1.bak.json'))
}
$preState.GetEnumerator() | ForEach-Object { Write-Host ("  {0,-16} {1}" -f $_.Name, $_.Value) }
$hadConfig = [bool]$preState.configJson

# ---------------------------------------------------------------- 1. install
Write-Host "`n[1] Running installer (approving one UAC is expected here)"
$consentBefore = Get-ConsentCount
$installSw = [System.Diagnostics.Stopwatch]::StartNew()
$installerProc = Start-Process -FilePath $InstallerPath -Verb RunAs -PassThru -ErrorAction Stop
$null = $installerProc.WaitForExit(600000)
$installSw.Stop()
Write-Host "  installer finished in $([math]::Round($installSw.Elapsed.TotalSeconds, 1)) s"

# ---------------------------------------------------------------- 2. verify install
Write-Host "`n[2] Verifying installed state"
$binPath = Get-ServiceBinPath
$expectedBinPath = "`"$InstallDir\engage-service.exe`" --service"
Assert-Step 'service RUNNING' ((Get-ServiceState) -eq 'RUNNING') "state=$((Get-ServiceState))"
Assert-Step 'service bin path' ($binPath -eq $expectedBinPath) "got '$binPath'"
Assert-Step 'legacy ProjectEngageUI task deleted' (-not (Get-TaskSpec $LegacyTask).Exists) 'still present'

$task = Get-TaskSpec $RepairTask
Assert-Step 'repair task exists' $task.Exists 'ProjectEngageServiceRepair missing'
if ($task.Exists) {
    Write-Host "    action: $($task.Execute) $($task.Arguments)"
    Write-Host "    run level: $($task.RunLevel); logon: $($task.LogonType)"
    Assert-Step 'repair task fixed action' (
        $task.Execute.Trim('"') -eq (Join-Path $InstallDir 'ProjectEngage.exe') -and $task.Arguments -eq '--repair'
    ) "action='$($task.Execute) $($task.Arguments)'"
    Assert-Step 'repair task highest + interactive' (
        $task.RunLevel -eq 'Highest' -and $task.LogonType -eq 'Interactive'
    ) "runLevel=$($task.RunLevel) logon=$($task.LogonType)"
}

$runData = $(if (Test-Path $RunKey) { (Get-ItemProperty -Path $RunKey -Name $RunValue -ErrorAction SilentlyContinue).$RunValue } else { $null })
Assert-Step 'HKCU Run autostart' ($runData -eq "`"$InstallDir\ProjectEngage.exe`"") "got '$runData'"

$arp = Get-ItemProperty -Path $ArpKey -ErrorAction SilentlyContinue
Assert-Step 'ARP DisplayVersion 2.0.0' ($arp.DisplayVersion -eq '2.0.0') "got '$($arp.DisplayVersion)'"
Assert-Step 'ARP InstallLocation' ($arp.InstallLocation -eq $InstallDir) "got '$($arp.InstallLocation)'"
Assert-Step 'ARP UninstallString' ($arp.UninstallString -like "*$InstallDir\Uninstall.exe*") "got '$($arp.UninstallString)'"

foreach ($exe in @('ProjectEngage.exe', 'engage-service.exe', 'Uninstall.exe')) {
    Assert-Step "payload $exe" (Test-Path (Join-Path $InstallDir $exe)) 'missing'
}
if ($hadConfig) {
    Assert-Step 'v1 config preserved' (Test-Path (Join-Path $ProgramDataDir 'config.json')) 'config.json gone'
    Assert-Step 'v1 config backed up once' (Test-Path (Join-Path $ProgramDataDir 'config.v1.bak.json')) 'config.v1.bak.json missing'
}

# ---------------------------------------------------------------- 3. silent UI launch
Write-Host "`n[3] Launching installed UI (non-elevated, silent)"
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class FindWindow {
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    public static extern IntPtr FindWindowW(string cls, string title);
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
}
'@ -ErrorAction SilentlyContinue

# The installer already launches the tray UI. Only start a UI if none exists;
# a second instance just signals the first and exits (single-instance mutex).
$trayHwnd = [IntPtr]::Zero
for ($i = 0; $i -lt 20 -and $trayHwnd -eq [IntPtr]::Zero; $i++) {
    $trayHwnd = [FindWindow]::FindWindowW('EngageTrayWindowClass', $null)
    if ($trayHwnd -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 250 }
}
if ($trayHwnd -eq [IntPtr]::Zero) {
    $launchedUi = Start-Process -FilePath (Join-Path $InstallDir 'ProjectEngage.exe') -PassThru
    for ($i = 0; $i -lt 20 -and $trayHwnd -eq [IntPtr]::Zero; $i++) {
        Start-Sleep -Milliseconds 250
        $trayHwnd = [FindWindow]::FindWindowW('EngageTrayWindowClass', $null)
    }
}
Assert-Step 'UI tray window present' ($trayHwnd -ne [IntPtr]::Zero) 'EngageTrayWindowClass not found'

$ui = $null
if ($trayHwnd -ne [IntPtr]::Zero) {
    $uiPid = [uint32]0
    [void][FindWindow]::GetWindowThreadProcessId($trayHwnd, [ref]$uiPid)
    $ui = Get-Process -Id $uiPid -ErrorAction SilentlyContinue
}
if ($null -eq $ui) {
    $ui = Get-Process -Name 'ProjectEngage' -ErrorAction SilentlyContinue | Select-Object -First 1
}
if ($null -ne $ui) {
    $consoleHits = Sample-ConsoleChildren -RootPid $ui.Id -Seconds 4
    Assert-Step 'UI has zero console children' ($consoleHits.Count -eq 0) "hits: $($consoleHits -join ', ')"
    $uiElevation = Get-ProcessElevation -ProcessId $ui.Id
    Assert-Step 'UI token not elevated' ($uiElevation -eq $false) "elevated=$uiElevation"
    Stop-Process -Id $ui.Id -Force -ErrorAction SilentlyContinue
}

# ---------------------------------------------------------------- 4. repair without UAC
Write-Host "`n[4] Stop service (AC-4: <= 5 s), then silent repair (no UAC)"
$stop = Stop-Service
Assert-Step 'sc stop reaches STOPPED <= 5 s' ($stop.Stopped -and $stop.Elapsed.TotalSeconds -le 5) "stopped=$($stop.Stopped) elapsed=$([math]::Round($stop.Elapsed.TotalSeconds, 1)) s"
Assert-Step 'no orphan service process' ($null -eq (Get-Process -Name engage-service -ErrorAction SilentlyContinue)) 'engage-service still running'

$consentBeforeRepair = Get-ConsentCount
# Direct, non-elevated trigger: this is the exact call the UI Repair button makes.
$repairOut = & schtasks.exe /run /tn $RepairTask 2>&1 | Out-String
$repairCode = $LASTEXITCODE
Assert-Step 'schtasks /run accepted (no elevation)' ($repairCode -eq 0) "exit=$repairCode out=$repairOut"
$repaired = Wait-ServiceState -State 'RUNNING' -TimeoutSeconds 30
Assert-Step 'service back to RUNNING via repair task' $repaired "state=$((Get-ServiceState))"
$consentAfterRepair = Get-ConsentCount
Assert-Step 'repair showed no UAC (no consent.exe)' ($consentAfterRepair -eq $consentBeforeRepair) "consent $consentBeforeRepair -> $consentAfterRepair"

# ---------------------------------------------------------------- 5. uninstall
if (-not $SkipUninstall) {
    Write-Host "`n[5] Running uninstaller (answer: Yes; settings: keep)"
    $uninstallerProc = Start-Process -FilePath $UninstallerPath -Verb RunAs -PassThru -ErrorAction Stop
    $null = $uninstallerProc.WaitForExit(600000)

    Write-Host "`n[6] Verifying uninstall cleanup"
    Assert-Step 'service removed' ((Get-ServiceState) -eq 'ABSENT') "state=$((Get-ServiceState))"
    Assert-Step 'repair task removed' (-not (Get-TaskSpec $RepairTask).Exists) 'still present'
    Assert-Step 'legacy task absent' (-not (Get-TaskSpec $LegacyTask).Exists) 'still present'
    $runAfter = $(if (Test-Path $RunKey) { (Get-ItemProperty -Path $RunKey -Name $RunValue -ErrorAction SilentlyContinue).$RunValue } else { $null })
    Assert-Step 'HKCU Run removed' ($null -eq $runAfter) "got '$runAfter'"
    Assert-Step 'ARP key removed' (-not (Test-Path $ArpKey)) 'still present'
    $leftovers = @(Get-ChildItem -LiteralPath $InstallDir -ErrorAction SilentlyContinue | Where-Object { $_.Name -ne 'Uninstall.exe' })
    Assert-Step 'install dir emptied (Uninstall.exe may wait for reboot)' ($leftovers.Count -eq 0) "left: $($leftovers.Name -join ', ')"
    Assert-Step 'settings kept (default)' (Test-Path (Join-Path $ProgramDataDir 'config.json')) 'config.json removed although keep was chosen'
}

# ---------------------------------------------------------------- summary
Write-Host ''
if ($failures.Count -eq 0) {
    Write-Host "RESULT: PASS - all install/uninstall checks green in $([math]::Round($swTotal.Elapsed.TotalSeconds, 1)) s" -ForegroundColor Green
    exit 0
}
else {
    Write-Host "RESULT: FAIL - $($failures.Count) check(s) failed" -ForegroundColor Red
    $failures | ForEach-Object { Write-Host "  - $_" -ForegroundColor Red }
    exit 1
}
