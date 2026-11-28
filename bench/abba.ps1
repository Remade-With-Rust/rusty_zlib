# House A/B timing harness (codec-measurement section 13: ONE harness, everything calls it).
# Pinned to one core, High priority, whole processes alternated ABBA, internal
# real-clock timing (each arm reports its own best-of-N via Instant), work parity
# enforced by out_len + fnv. Reports: global min per arm, paired ratio median,
# wins, z, and the cpu/wall validity check per sample.
#
#   .\bench\abba.ps1 -A arms\base.exe -B arms\new.exe -Rounds 20 -BenchArgs 'c','6','5','silesia-small.tar'
param(
    [Parameter(Mandatory)] [string] $A,
    [Parameter(Mandatory)] [string] $B,
    [int] $Rounds = 20,
    [int] $Core = 4,
    [Parameter(Mandatory)] [string[]] $BenchArgs
)
$ErrorActionPreference = 'Stop'
$tmp = [IO.Path]::GetTempFileName()

function Invoke-Arm([string] $exe) {
    $p = Start-Process -FilePath $exe -ArgumentList $BenchArgs -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput $tmp
    $null = $p.Handle
    $p.ProcessorAffinity = [IntPtr](1 -shl $Core)
    $p.PriorityClass = 'High'
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $p.WaitForExit()
    $wall = $sw.Elapsed.TotalMilliseconds
    if ($p.ExitCode -ne 0) { throw "$exe exited $($p.ExitCode)" }
    $line = (Get-Content $tmp -Raw).Trim()
    if ($line -notmatch 'min_ms=([\d.]+) .*out_len=(\d+) fnv=([0-9a-f]+)') { throw "unparsed: $line" }
    [pscustomobject]@{ min = [double]$Matches[1]; work = "$($Matches[2])/$($Matches[3])";
        cpuwall = $p.TotalProcessorTime.TotalMilliseconds / $wall }
}

$ra = @(); $rb = @()
for ($i = 0; $i -lt $Rounds; $i++) {
    if ($i % 2 -eq 0) { $x = Invoke-Arm $A; $y = Invoke-Arm $B }
    else              { $y = Invoke-Arm $B; $x = Invoke-Arm $A }
    $ra += $x; $rb += $y
}
Remove-Item $tmp -ErrorAction SilentlyContinue

$works = @($ra.work + $rb.work | Sort-Object -Unique)
if ($works.Count -ne 1) { Write-Host "WORK PARITY FAILED: $($works -join ', ')"; exit 2 }

$ratios = for ($i = 0; $i -lt $Rounds; $i++) { $ra[$i].min / $rb[$i].min }   # >1 = B faster
$wins = @($ratios | Where-Object { $_ -gt 1 }).Count
$z = ($wins - $Rounds / 2) / (0.5 * [math]::Sqrt($Rounds))
$med = ($ratios | Sort-Object)[[int][math]::Floor($Rounds / 2)]
$minA = ($ra.min | Measure-Object -Minimum).Minimum
$minB = ($rb.min | Measure-Object -Minimum).Minimum
$cw = ($ra.cpuwall + $rb.cpuwall | Measure-Object -Minimum -Maximum)
"method: pinned core $Core, High, ABBA process alternation, internal Instant best-of-N, N=$Rounds pairs, cpu/wall {0:N2}-{1:N2}" -f $cw.Minimum, $cw.Maximum
"work:   $($works[0]) (both arms identical)"
"A min {0:N3} ms | B min {1:N3} ms | global-min ratio A/B {2:N4}" -f $minA, $minB, ($minA / $minB)
"paired median A/B {0:N4} | B wins {1}/{2} | z = {3:N2}" -f $med, $wins, $Rounds, $z
