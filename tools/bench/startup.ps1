<#
.SYNOPSIS
  Spike A/B: measures ox-shell startup, IPC throughput and process-tree RAM.

.DESCRIPTION
  Each run launches the app with OX_BENCH_OUT set. The UI marks js_start/first_frame, runs the
  IPC bench and writes a JSON report. Once the report appears, this script waits for memory to
  settle, then sums private working sets over the whole process tree (ox-shell plus its
  msedgewebview2 children) and kills the tree.

  Run 1 is reported as "first" (closest to cold, without a reboot); the rest are "warm". A true
  cold start needs a reboot or flushed file cache, so measure that by hand occasionally.

.EXAMPLE
  pwsh tools/bench/startup.ps1 -Runs 10
#>
param(
    [string]$Exe = "$PSScriptRoot\..\..\target\release\ox-shell.exe",
    [int]$Runs = 10,
    [double]$SettleSeconds = 2.0,
    [string]$History = "$PSScriptRoot\..\..\bench\history.json",
    # Experiments: WebView2 reads this env var and it overrides the app's own browser args, so
    # include Tauri's defaults (--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection).
    [string]$BrowserArgs = "",
    [string]$Label = ""
)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
if ($BrowserArgs) { $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $BrowserArgs }

function Get-TreePids([int]$Root) {
    $children = @{}
    foreach ($p in Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId) {
        $children[[int]$p.ParentProcessId] += @([int]$p.ProcessId)
    }
    $out = [System.Collections.Generic.List[int]]::new()
    $queue = [System.Collections.Generic.Queue[int]]::new()
    $queue.Enqueue($Root)
    while ($queue.Count) {
        $id = $queue.Dequeue(); $out.Add($id)
        foreach ($c in $children[$id]) { if ($c -and $c -ne $id) { $queue.Enqueue($c) } }
    }
    $out
}

function Get-TreeMemoryMB([int]$Root) {
    $ids = Get-TreePids $Root
    $perf = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Property IDProcess, WorkingSetPrivate, Name |
        Where-Object { $ids -contains [int]$_.IDProcess }
    [pscustomobject]@{
        private_ws_mb = [math]::Round(($perf | Measure-Object WorkingSetPrivate -Sum).Sum / 1MB, 1)
        processes     = @($perf | ForEach-Object { "$($_.Name)=$([math]::Round($_.WorkingSetPrivate / 1MB, 1))" })
    }
}

$results = @()
for ($i = 1; $i -le $Runs; $i++) {
    $report = Join-Path ([IO.Path]::GetTempPath()) "ox-bench-$i.json"
    Remove-Item $report -ErrorAction SilentlyContinue
    $env:OX_BENCH_OUT = $report
    $proc = Start-Process $Exe -PassThru
    $deadline = (Get-Date).AddSeconds(30)
    while (-not (Test-Path $report) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 50 }
    if (-not (Test-Path $report)) { Stop-Process -Id $proc.Id -Force; throw "run ${i}: no report after 30s" }
    Start-Sleep -Seconds $SettleSeconds
    $mem = Get-TreeMemoryMB $proc.Id
    Get-TreePids $proc.Id | ForEach-Object { Stop-Process -Id $_ -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 500

    $r = Get-Content $report -Raw | ConvertFrom-Json
    $m = $r.marks_ms_since_main
    $results += [pscustomobject]@{
        run                  = $i
        pre_main_ms          = [math]::Round($r.pre_main_ms, 1)
        setup_ms             = [math]::Round($m.setup, 1)
        js_start_ms          = [math]::Round($m.js_start, 1)
        first_frame_ms       = [math]::Round($m.first_frame, 1)
        process_to_frame_ms  = [math]::Round($r.pre_main_ms + $m.first_frame, 1)
        private_ws_mb        = $mem.private_ws_mb
        processes            = $mem.processes -join ' '
        ui                   = $r.ui
    }
    Remove-Item $report
}
Remove-Item Env:\OX_BENCH_OUT
Remove-Item Env:\WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue

$warm = $results | Select-Object -Skip 1
function Median($xs) { $s = @($xs | Sort-Object); if ($s.Count) { $s[[int][math]::Floor($s.Count / 2)] } }
$summary = [ordered]@{
    first_process_to_frame_ms = $results[0].process_to_frame_ms
    warm_median_process_to_frame_ms = Median ($warm.process_to_frame_ms)
    warm_median_private_ws_mb = Median ($warm.private_ws_mb)
    ping_p50_ms = $results[-1].ui.ping_ms.p50
    ping_p99_ms = $results[-1].ui.ping_ms.p99
    blob_1m_p50_ms = $results[-1].ui.blob_1m_ms.p50
    blob_8m_mb_per_s = $results[-1].ui.blob_8m_ms.mb_per_s_p50
    stream_64x64k_ms = $results[-1].ui.stream_64x64k_total_ms
    image_bmp_p50_ms = $results[-1].ui.image_1024sq_bmp_ms.p50
}
$results | Format-Table run, pre_main_ms, setup_ms, js_start_ms, first_frame_ms, process_to_frame_ms, private_ws_mb -AutoSize | Out-String | Write-Host
$results[0].processes | Write-Host
[pscustomobject]$summary | Format-List | Out-String | Write-Host

$rev = (git -C $PSScriptRoot rev-parse --short HEAD 2>$null) ?? 'uncommitted'
$entry = [ordered]@{
    date = (Get-Date).ToString('s'); rev = $rev; exe = 'release'; label = $Label; browser_args = $BrowserArgs
    summary = $summary; runs = $results
}
$all = @()
if (Test-Path $History) { $all = @(Get-Content $History -Raw | ConvertFrom-Json) }
New-Item -ItemType Directory -Force (Split-Path $History) | Out-Null
ConvertTo-Json -InputObject @($all + $entry) -Depth 8 | Set-Content $History
Write-Host "appended to $History"
