# Asks whether this Windows has a newer sandbox call, and what a network-denied grant still lets
# a program do (DNS, WebDAV, saved user variables).  Delete once CI has answered.
param([string]$Ral = 'target\debug\ral.exe')
$ErrorActionPreference = 'Stop'
$Ral = (Resolve-Path $Ral -ErrorAction SilentlyContinue).Path
# A folder that a sandboxed program may use as its working directory.
Set-Location "$env:SystemRoot\System32"

function Answer($question, [scriptblock]$ask) {
    try { $answer = & $ask } catch { $answer = "cannot tell: $_" }
    $line = "${question}: $answer" -replace '\s+', ' '
    Write-Host $line
    "- $line" | Add-Content $env:GITHUB_STEP_SUMMARY
}

# Runs one ral command, under the grant if $confined, until it exits or $seen is true.
function Run($command, $confined, [scriptblock]$seen = { $false }) {
    if (-not $Ral) { throw 'ral was not built' }
    if ($confined) { $command = 'grant [deny: [net: [`any]]] { ' + $command + ' }' }
    $base = Join-Path $env:RUNNER_TEMP ([guid]::NewGuid())
    Set-Content "$base.ral" $command
    $p = Start-Process $Ral "$base.ral" -NoNewWindow -PassThru `
        -RedirectStandardOutput "$base.out" -RedirectStandardError "$base.err"
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while (-not $p.HasExited -and -not (& $seen) -and $clock.Elapsed.TotalSeconds -lt 90) {
        Start-Sleep -Milliseconds 100
    }
    $found = & $seen
    if (-not $found -and -not $p.HasExited) { $p.Kill($true); throw 'ral did not finish in 90s' }
    [pscustomobject]@{ Found = $found; Text = "$(Get-Content "$base.out", "$base.err" -Raw)"; Process = $p }
}

# The control runs outside the grant; a "no" counts only if the program ran inside it.
function Verdict($inside, $control, [scriptblock]$worked) {
    if (-not (& $worked $control)) { return "cannot tell: fails outside the sandbox too: $($control.Text)" }
    if (& $worked $inside) { return 'yes' }
    if ($inside.Text -notmatch '(?m)^ran') { return "cannot tell: the program did not run: $($inside.Text)" }
    "no ($($inside.Text))"
}

$v = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
Answer "CreateProcessSecurityEnvironment in processmodel.dll, Windows build $($v.CurrentBuild).$($v.UBR)" {
    $dll = [IntPtr]::Zero
    $export = [IntPtr]::Zero
    $loaded = [Runtime.InteropServices.NativeLibrary]::TryLoad("$env:SystemRoot\System32\processmodel.dll", [ref]$dll)
    if (-not ($loaded -and [Runtime.InteropServices.NativeLibrary]::TryGetExport(
                $dll, 'CreateProcessSecurityEnvironment', [ref]$export))) { return 'no (processmodel.dll does not load or does not export it)' }
    # An export can be present while its feature is off.
    $query = Add-Type -Namespace Probe -Name ApiSet -PassThru -MemberDefinition (
        '[DllImport("api-ms-win-core-apiquery-l2-1-0.dll")] public static extern bool IsApiSetImplemented(string name);')
    if ($query::IsApiSetImplemented('api-win-appmodel-processmodel~securityenvironment')) { 'yes' }
    else { 'no (exported, but its API set is not implemented)' }
}

Answer 'DNS lookup through the system resolver with the network denied' {
    $lookup = "powershell -NoProfile -NonInteractive -Command " +
        "#'echo ran; [System.Net.Dns]::GetHostAddresses('example.com') | % { 'resolved ' + `$_ }'#"
    # A cached name would prove only that the cache can be read.
    Clear-DnsClientCache
    $inside = Run $lookup $true
    Verdict $inside (Run $lookup $false) { param($r) $r.Text -match '(?m)^resolved ' }
}

Answer 'WebDAV path to a listener on this machine with the network denied' {
    # A fresh port each time: WebClient remembers a server it could not reach.
    $reach = {
        param($confined)
        $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
        $listener.Start()
        try {
            $path = "\\127.0.0.1@$($listener.LocalEndpoint.Port)\probe"
            $r = Run "cmd /c 'echo ran& dir $path'" $confined { $listener.Pending() }
        }
        finally { $listener.Stop() }
        if (-not $r.Process.WaitForExit(30000)) { $r.Process.Kill($true) }
        $r
    }
    $control = & $reach $false
    $service = Get-Service WebClient -ErrorAction SilentlyContinue
    $state = if ($service) { $service.Status } else { 'absent' }
    "$(Verdict (& $reach $true) $control { param($r) $r.Found }) [WebClient service: $state]"
}

Answer 'user variable saved with setx, read with the network denied' {
    $name = 'RAL_PROBE_DUMMY'
    $value = "dummy-$(Get-Random)"
    setx $name $value | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'setx failed' }
    try {
        $read = "cmd /c 'echo ran& reg query HKCU\Environment /v $name'"
        Verdict (Run $read $true) (Run $read $false) { param($r) $r.Text.Contains($value) }
    }
    finally { reg delete HKCU\Environment /v $name /f | Out-Null }
}
exit 0
