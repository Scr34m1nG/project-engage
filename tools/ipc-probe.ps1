#Requires -Version 7.0

[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)]
    [string]$Command,
    [Parameter(Position = 1, ValueFromRemainingArguments)]
    [string[]]$Rest,
    [int]$TimeoutMs = 5000
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$pipeName = 'ProjectEngageIPC'
$defaults = @{
    start_minutes  = 1320
    end_minutes    = 420
    target_limit   = 80
    restore_limit  = 100
    days_mask      = 127
}

function ConvertTo-Minutes {
    param([string]$Text)

    if ($Text -notmatch '^(\d{1,2}):(\d{2})$') {
        throw "Invalid time '$Text', expected HH:mm"
    }
    $hours = [int]$Matches[1]
    $minutes = [int]$Matches[2]
    if ($hours -gt 23 -or $minutes -gt 59) {
        throw "Invalid time '$Text', expected HH:mm in 00:00-23:59"
    }
    return ($hours * 60) + $minutes
}

function ConvertTo-Bool {
    param([string]$Text)

    switch ($Text.ToLowerInvariant()) {
        'on' { return $true }
        'off' { return $false }
        default { throw "Expected 'on' or 'off', got '$Text'" }
    }
}

function Invoke-PipeExchange {
    param([hashtable]$Request)

    $json = $Request | ConvertTo-Json -Compress -Depth 8
    $client = [System.IO.Pipes.NamedPipeClientStream]::new('.', $pipeName, [System.IO.Pipes.PipeDirection]::InOut)
    try {
        $client.Connect($TimeoutMs)
        $writer = [System.IO.StreamWriter]::new($client, [System.Text.UTF8Encoding]::new($false))
        $writer.NewLine = "`n"
        $writer.AutoFlush = $true
        $writer.WriteLine($json)

        $reader = [System.IO.StreamReader]::new(
            $client,
            [System.Text.UTF8Encoding]::new($false),
            $false,
            65536
        )
        $pending = $reader.ReadLineAsync()
        if (-not $pending.Wait($TimeoutMs)) {
            throw "Timed out after $TimeoutMs ms waiting for a reply to $json"
        }
        return [string]$pending.Result
    }
    finally {
        $client.Dispose()
    }
}

function Send-Request {
    param([hashtable]$Request, [switch]$ReadOnly)

    # shortcut: the service sometimes closes a connection without replying
    # (see ipc_server accept loop), so read-only requests are retried; a
    # mutation is never repeated because it may already have been applied.
    $attempts = if ($ReadOnly) { 5 } else { 1 }
    for ($attempt = 1; $attempt -le $attempts; $attempt++) {
        $reply = Invoke-PipeExchange $Request
        if (-not [string]::IsNullOrWhiteSpace($reply)) {
            return $reply
        }
        if ($attempt -lt $attempts) {
            Start-Sleep -Milliseconds 300
        }
    }

    $hint = if ($ReadOnly) { '' } else { ' The command may or may not have been applied — check with status.' }
    throw "Service closed the pipe without a reply to $($Request.type).$hint"
}

function Get-StatusPayload {
    $raw = Send-Request -Request @{ type = 'GetStatus' } -ReadOnly
    $status = $raw | ConvertFrom-Json
    if (-not $status.success) {
        throw "GetStatus failed: $($status.message)"
    }
    return $status
}

$argv = @(((@($Command) + @($Rest)) -join ' ').Trim() -split '\s+' | Where-Object { $_ })
$verb = $argv[0].ToLowerInvariant()

switch ($verb) {
    'status' {
        $request = @{ type = 'GetStatus' }
    }
    'set-limit' {
        if ($argv.Count -ne 2) { throw 'Usage: set-limit <n>' }
        $request = @{ type = 'SetLimit'; payload = @{ percent = [int]$argv[1] } }
    }
    'one-shot' {
        if ($argv.Count -ne 2) { throw 'Usage: one-shot <on|off>' }
        $request = @{ type = 'SetOneShotFull'; payload = @{ enabled = (ConvertTo-Bool $argv[1]) } }
    }
    'schedule-disable' {
        # Keep whatever target/restore is stored; only flip `enabled`.
        $status = Get-StatusPayload
        $config = $defaults
        if ($null -ne $status.schedule -and $null -ne $status.schedule.config) {
            $saved = $status.schedule.config
            $config = @{
                start_minutes = $saved.start_minutes
                end_minutes   = $saved.end_minutes
                target_limit  = $saved.target_limit
                restore_limit = $saved.restore_limit
                days_mask     = $saved.days_mask
            }
        }
        $request = @{
            type    = 'SetSchedule'
            payload = @{
                config = @{
                    enabled       = $false
                    start_minutes = $config.start_minutes
                    end_minutes   = $config.end_minutes
                    target_limit  = $config.target_limit
                    restore_limit = $config.restore_limit
                    days_mask     = $config.days_mask
                }
            }
        }
    }
    'schedule-set' {
        if ($argv.Count -ne 5) { throw 'Usage: schedule-set <startHH:mm> <endHH:mm> <target> <restore>' }
        $daysMask = $defaults.days_mask
        $status = Get-StatusPayload
        if ($null -ne $status.schedule -and $null -ne $status.schedule.config) {
            $daysMask = $status.schedule.config.days_mask
        }
        $request = @{
            type    = 'SetSchedule'
            payload = @{
                config = @{
                    enabled       = $true
                    start_minutes = (ConvertTo-Minutes $argv[1])
                    end_minutes   = (ConvertTo-Minutes $argv[2])
                    target_limit  = [int]$argv[3]
                    restore_limit = [int]$argv[4]
                    days_mask     = $daysMask
                }
            }
        }
    }
    'diagnostics' {
        $request = @{ type = 'GetDiagnostics' }
    }
    'telemetry' {
        $request = @{ type = 'GetTelemetry' }
    }
    'experimental' {
        if ($argv.Count -ne 2) { throw 'Usage: experimental <on|off>' }
        $request = @{ type = 'SetExperimentalVendors'; payload = @{ enabled = (ConvertTo-Bool $argv[1]) } }
    }
    default {
        throw "Unknown command '$Command'. Use: status | set-limit <n> | one-shot <on|off> | schedule-disable | schedule-set <startHH:mm> <endHH:mm> <target> <restore> | diagnostics | telemetry | experimental <on|off>"
    }
}

Send-Request -Request $request -ReadOnly:($verb -in @('status', 'diagnostics', 'telemetry'))
