# The rehearsal (.github/workflows/windows.yml), on a disposable Windows Server 2025: Windows Defender with its
# real-time and cloud protection switched on and proven, then the program as it ships: set up as on the PC, used,
# looked at, updated and removed. NEVER run it on a PC anybody uses.
param(
    [Parameter(Mandatory)][string]$From,   # the folder package.sh made
    [Parameter(Mandatory)][string]$Next,   # the same with a newer version
    [string]$Out = "$PWD\rehearsal"
)
$ErrorActionPreference = 'Stop'
$From = (Resolve-Path $From).Path
$Next = (Resolve-Path $Next).Path
# Whole, because the stand-in page runs as a job in another folder.
$Out = (New-Item -ItemType Directory -Force $Out).FullName
$App = "$env:ProgramFiles\Cody Worker"
$Exe = "$App\cody-worker.exe"
$Data = "$env:ProgramData\Cody Worker"
$Task = 'Cody Worker guard'
$Vm = 'Cody Worker'
$Old = "$env:SystemDrive\rehearsal-old"
$Mp = "$env:ProgramFiles\Windows Defender\MpCmdRun.exe"

# Whatever goes wrong: what the service and Hyper-V have to say about it.
trap {
    Write-Host '--- the service''s log'
    Get-Content "$Data\log.txt" -ErrorAction SilentlyContinue | Tee-Object "$Out\service-log.txt" | Write-Host
    Write-Host '--- the stand-in page'
    if ($page) { $page.State; Receive-Job $page -Keep -ErrorAction SilentlyContinue | Out-String | Write-Host }
    Write-Host '--- the machine'
    Get-VM -ErrorAction SilentlyContinue | Format-List Name, State, Status | Out-String | Write-Host
    Get-WinEvent -LogName 'Microsoft-Windows-Hyper-V-VMMS-Admin', 'Microsoft-Windows-Hyper-V-Worker-Admin' -MaxEvents 20 -ErrorAction SilentlyContinue |
        ForEach-Object { "$($_.TimeCreated.ToString('HH:mm:ss')) $($_.Id) $($_.Message)" } | Write-Host
    break
}

function So([string]$Text) {
    Write-Host "so: $Text"
    Add-Content "$Out\report.txt" $Text
}
function Must($Is, [string]$What) {
    if (-not $Is) { throw "NOT SO: $What" }
    So $What
}
function Wait-For([scriptblock]$Is, [int]$Seconds) {
    for ($tick = 0; $tick -lt $Seconds * 2; $tick++) {
        if (& $Is) { return $true }
        Start-Sleep -Milliseconds 500
    }
    $false
}

# Hyper-V's cmdlets keep what they read for a moment, so a state is waited for.
function Is-Vm([string]$State) { Wait-For { (Get-VM $Vm).State -eq $State } 15 }

# --- Defender, as a PC at home has it ----------------------------------------------------------------------------

Remove-ItemProperty 'HKLM:\SOFTWARE\Policies\Microsoft\Windows Advanced Threat Protection' ForceDefenderPassiveMode -ErrorAction SilentlyContinue
foreach ($path in @((Get-MpPreference).ExclusionPath | Where-Object { $_ })) { Remove-MpPreference -ExclusionPath $path }
Set-MpPreference -DisableRealtimeMonitoring $false -DisableBehaviorMonitoring $false -DisableIOAVProtection $false -DisableScriptScanning $false -DisableBlockAtFirstSeen $false -DisableArchiveScanning $false -DisableIntrusionPreventionSystem $false
Set-MpPreference -MAPSReporting Advanced -SubmitSamplesConsent SendSafeSamples -PUAProtection Enabled
Start-Service WinDefend
& $Mp -SignatureUpdate
& $Mp -ValidateMapsConnection
if ($LASTEXITCODE) { throw 'NOT SO: the cloud protection is reached' }
# The industry's harmless test file, in two halves so that this script is not it. Written anew until it is found: the
# first may come before the protection is up, which then looks at new files only.
for ($tick = 0; -not @(Get-MpThreatDetection | Where-Object { "$($_.Resources)" -match 'eicar' }); $tick++) {
    if ($tick -ge 60) { throw 'NOT SO: the real-time protection finds the test file' }
    try { [IO.File]::WriteAllText("$env:TEMP\eicar$tick.com", ('X5O!P%@AP[4\PZX54(P^)7CC)7}$' + 'EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*')) } catch { }
    Start-Sleep 1
}
So 'Defender watches, with its cloud'

function Judge([string]$When) {
    $found = @(Get-MpThreatDetection | Where-Object { "$($_.Resources)" -match 'cody-worker|Cody Worker|WebView2Loader' } |
            ForEach-Object { "$((Get-MpThreat -ThreatID $_.ThreatID).ThreatName): $($_.Resources -join ' ')" })
    if ($found) { throw "NOT SO: Defender leaves it alone, after $When. It found $($found -join '; ')" }
    Must ((Test-Path $Exe) -and (Get-Service CodyWorker).Status -eq 'Running') "it is there, runs and Defender has nothing against it, after $When"
}

# The runner's image runs on "High performance", which on the PC means a game: back to "Balanced".
powercfg.exe /setactive 381b4222-f694-41f0-9685-ff5bb260df2e

# --- A tiny empty machine, where this Windows can run one ---------------------------------------------------------

$hyper = $false
try {
    New-Item -ItemType Directory -Force "$Old\Disks", "$Old\Control" | Out-Null
    New-VM $Vm -Generation 2 -MemoryStartupBytes 512MB -NoVHD -Path $Old | Out-Null
    New-VHD "$Old\Disks\Work.vhdx" -SizeBytes 1GB -Dynamic | Out-Null
    Add-VMHardDiskDrive -VMName $Vm -Path "$Old\Disks\Work.vhdx"
    Set-VM $Vm -AutomaticStartAction Nothing -CheckpointType Disabled
    Start-VM $Vm
    Stop-VM $Vm -TurnOff -Force
    $hyper = $true
    So 'Hyper-V runs a tiny empty machine here'
}
catch { So "Hyper-V cannot run a machine here: $($_.Exception.Message)" }

# --- What did this work before: the task and its script -----------------------------------------------------------

Set-Content "$Old\Control\control.ps1" 'param($Do) "old: $Do"'
Set-Content "$Old\Control\lease.txt" (Get-Date).AddMinutes(30).ToString('o')
$action = New-ScheduledTaskAction -Execute powershell.exe -Argument "-NoProfile -File `"$Old\Control\control.ps1`" guard"
Register-ScheduledTask $Task -Action $action -User SYSTEM -RunLevel Highest | Out-Null

# --- A stand-in for the page -------------------------------------------------------------------------------------

$state = (Get-Content "$PSScriptRoot\..\..\contract\orders-pc.json" -Raw | ConvertFrom-Json).state
$state.now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
$answer = @{ next = 2; orders = @(); state = $state } | ConvertTo-Json -Depth 8 -Compress
Set-Content "$Out\answer.json" $answer -Encoding ascii
$page = Start-Job -ArgumentList "$Out\answer.json", "$Out\report-received.json" -ScriptBlock {
    param($answer, $received)
    $listener = New-Object Net.HttpListener
    $listener.Prefixes.Add('http://127.0.0.1:8765/')
    $listener.Start()
    while ($true) {
        $asked = $listener.GetContext()
        $reader = New-Object IO.StreamReader($asked.Request.InputStream)
        $body = $reader.ReadToEnd()
        if ($asked.Request.Url.AbsolutePath -eq '/api/report/pc' -and $asked.Request.Headers['Authorization'] -eq 'Bearer rehearsal-token') {
            Set-Content $received $body
            $bytes = [IO.File]::ReadAllBytes($answer)
            $asked.Response.ContentType = 'application/json'
        }
        else {
            $asked.Response.StatusCode = 403
            $bytes = [byte[]]@()
        }
        $asked.Response.OutputStream.Write($bytes, 0, $bytes.Length)
        $asked.Response.Close()
    }
}

# --- Setting up --------------------------------------------------------------------------------------------------

$setup = { param($folder) powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$folder\setup.ps1" -Url 'http://127.0.0.1:8765' -Token 'rehearsal-token' | Out-String }
$ErrorActionPreference = 'Continue'
$said = & $setup $From 2>&1 | Out-String
$code = $LASTEXITCODE
$ErrorActionPreference = 'Stop'
Write-Host $said
if ($hyper) {
    Must ($code -eq 0) 'setup ends well'
    Must (-not (Get-ScheduledTask $Task -ErrorAction SilentlyContinue)) 'the old task is gone after the service showed that it moves the machine'
    Must ((Is-Vm 'Saved')) 'the machine was started and saved by the service as its proof'
    Must ((Get-Content "$Old\Control\control.ps1" -Raw) -match 'passed to the program') 'the old script''s place holds the new one'
}
else {
    Must ($code -ne 0 -and $said -match 'not in charge') 'without a machine it can move, setup says so and ends'
    Must ([bool](Get-ScheduledTask $Task -ErrorAction SilentlyContinue)) 'and the old task stays'
    Unregister-ScheduledTask $Task -Confirm:$false
    $said = & $setup $From
    Write-Host $said
    Must ($LASTEXITCODE -eq 0) 'a setup with no old task ends well'
}
Judge 'the setup'
$rights = (icacls $Data | Out-String)
Must ($rights -notmatch 'Users|Everyone|Authenticated') 'only the system and administrators read the settings'
Must (Wait-For { Test-Path "$Out\report-received.json" } 20) 'the service reports to the page with its token'
Must (Wait-For { (& $Exe status | Out-String) -match 'page: connected' } 20) 'and says it is connected'
Get-Content "$Out\report-received.json" -Raw | Write-Host
Must (-not (Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | Where-Object OwningProcess -in (Get-Process cody-worker).Id)) 'it opens no port'

# --- The commands, on the machine --------------------------------------------------------------------------------

function Control {
    $said = powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$App\control.ps1" @args | Out-String
    Write-Host "control.ps1 $args -> $LASTEXITCODE`: $($said.Trim())"
    [pscustomobject]@{ Code = $LASTEXITCODE; Said = $said.Trim() }
}
# Steam's own sign that a game runs, in this account.
function Steam([int]$Game) {
    New-Item 'HKCU:\Software\Valve\Steam' -Force | Out-Null
    Set-ItemProperty 'HKCU:\Software\Valve\Steam' RunningAppID $Game -Type DWord
}

if ($hyper) {
    $r = Control keep
    Must ($r.Code -eq 1 -and $r.Said -match 'not running') 'keep does not start a saved machine'
    $r = Control start 30
    Must ($r.Code -eq 0 -and $r.Said -match 'running until' -and (Is-Vm 'Running')) 'start brings the machine and answers when it runs'
    $r = Control keep 30
    Must ($r.Code -eq 0) 'keep renews'
    $r = Control status
    Must ($r.Said -match '(?m)^state: Running' -and $r.Said -match 'held by: Simulator') 'status says it runs and who holds it'
    Must (Wait-For { (Get-VMProcessor $Vm).Maximum -in 50, 100 } 30) "the processor limit is the service's: $((Get-VMProcessor $Vm).Maximum)%"

    Steam 4242
    Must (Wait-For { (Get-VM $Vm).State -eq 'Paused' } 10) 'a Steam game freezes the machine'
    Steam 0
    Must (Wait-For { (Get-VM $Vm).State -eq 'Running' } 20) 'and it goes on when the game is over'

    $tv = New-Object Threading.EventWaitHandle($false, [Threading.EventResetMode]::ManualReset, 'Global\LumaGame TV')
    Must (Wait-For { (Get-VM $Vm).State -eq 'Paused' } 10) 'the TV playing freezes it'
    Must (Wait-For { (Get-VM $Vm).State -eq 'Saved' } 150) 'and after two minutes it is saved to disk'
    $r = Control start
    Must ($r.Code -eq 3) 'start is refused with exit code 3 while the TV plays'
    $tv.Dispose()

    $r = Control start 5
    Must ($r.Code -eq 0) 'after it, the machine starts again'
    Restart-Service CodyWorker
    Must (Wait-For { (& $Exe status | Out-String) -match 'held by: Simulator' } 20) 'a hold outlives a restart of the service'
    $r = Control stop
    Must ($r.Code -eq 0 -and (Is-Vm 'Saved')) 'stop lets go and the machine is saved'
    $r = Control start 5
    $r = Control off
    # An empty machine has no Linux to ask: the answer says so instead of pulling the plug.
    Must ($r.Code -eq 1 -and $r.Said -match 'shut' -and (Get-VM $Vm).State -ne 'Off') 'off asks Linux to shut down and says why when that cannot be done'
}
else {
    Steam 4242
    $r = Control start
    Must ($r.Code -eq 3) 'start is refused with exit code 3 while a game runs'
    Steam 0
}

# --- The icon and the small window -------------------------------------------------------------------------------

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace Rehearsal -Name Win -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
[DllImport("user32.dll")] public static extern bool PostMessage(IntPtr w, uint m, IntPtr a, IntPtr b);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr w, int[] r);
'@
function Shot([string]$Name) {
    $screen = [Windows.Forms.SystemInformation]::VirtualScreen
    $all = New-Object Drawing.Bitmap($screen.Width, $screen.Height)
    [Drawing.Graphics]::FromImage($all).CopyFromScreen($screen.Location, [Drawing.Point]::Empty, $screen.Size)
    $all.Save("$Out\$Name-screen.png")
    $window = [Rehearsal.Win]::FindWindow('CodyWorkerWindow', [NullString]::Value)
    if ($window -eq [IntPtr]::Zero) { return $false }
    $r = New-Object int[] 4
    [void][Rehearsal.Win]::GetWindowRect($window, $r)
    $part = New-Object Drawing.Rectangle($r[0], $r[1], ($r[2] - $r[0]), ($r[3] - $r[1]))
    $part.Intersect((New-Object Drawing.Rectangle(0, 0, $all.Width, $all.Height)))
    if ($part.Width -gt 0) { $all.Clone($part, $all.PixelFormat).Save("$Out\$Name.png") }
    So "$Name`: the window is $($r[2] - $r[0]) by $($r[3] - $r[1]) pixels"
    $true
}
function Close-Window {
    $window = [Rehearsal.Win]::FindWindow('CodyWorkerWindow', [NullString]::Value)
    if ($window -ne [IntPtr]::Zero) { [void][Rehearsal.Win]::PostMessage($window, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) }
}
function Tray-Process { Get-CimInstance Win32_Process -Filter "Name='cody-worker.exe'" | Where-Object CommandLine -match ' tray' | Select-Object -First 1 }
function Own-Memory([int]$Id) {
    (Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$Id").WorkingSetPrivate
}
# Share of one processor core over a while, in percent.
function Share([int]$Id, [int]$Seconds) {
    $before = (Get-Process -Id $Id).TotalProcessorTime
    $watch = [Diagnostics.Stopwatch]::StartNew()
    Start-Sleep $Seconds
    $spent = (Get-Process -Id $Id).TotalProcessorTime - $before
    100 * $spent.TotalMilliseconds / $watch.Elapsed.TotalMilliseconds
}

Get-Process cody-worker | Where-Object SessionId -ne 0 | Stop-Process -Force
Start-Sleep 1
Start-Process $Exe 'tray --show'
Start-Sleep 8
$tray = Tray-Process
Must ([bool]$tray) 'the icon by the clock runs'
function Views { @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object CommandLine -match 'Cody Worker').Count }
Must (Shot 'window') 'the small window opens'
Must ((Views) -gt 0) 'and WebView2 fills it'
Close-Window
Must (Wait-For { -not (Views) } 15) 'closing the window ends WebView2'
Start-Sleep 20
So ('icon, idle: {0:N1} MB of its own memory' -f ((Own-Memory $tray.ProcessId) / 1MB))
# Without Microsoft's loader the plain window stands in.
Stop-Process -Id $tray.ProcessId -Force
Rename-Item "$App\WebView2Loader.dll" 'WebView2Loader.away'
Start-Process $Exe 'tray --show'
Start-Sleep 5
Must (Shot 'plain-window') 'without the loader the window opens in Windows'' own controls'
Must ((Views) -eq 0) 'with no WebView2'
Close-Window
(Tray-Process) | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
Rename-Item "$App\WebView2Loader.away" 'WebView2Loader.dll'
Start-Process $Exe 'tray'

# --- What it costs -----------------------------------------------------------------------------------------------

$service = (Get-CimInstance Win32_Service -Filter "Name='CodyWorker'").ProcessId
So ('program: {0:N0} KB, loader {1:N0} KB' -f ((Get-Item $Exe).Length / 1KB), ((Get-Item "$App\WebView2Loader.dll").Length / 1KB))
if ($hyper) { [void](Control start 30) }
Start-Sleep 10
So ('service with the machine held: {0:N3} % of one core over two minutes' -f (Share $service 120))
So ('service: {0:N1} MB of its own memory' -f ((Own-Memory $service) / 1MB))
So ('icon: {0:N3} % of one core over a minute, {1:N1} MB of its own memory' -f (Share (Tray-Process).ProcessId 60), ((Own-Memory (Tray-Process).ProcessId) / 1MB))
if ($hyper) { [void](Control stop) }
Start-Sleep 10
So ('service with nothing held: {0:N3} % of one core over a minute' -f (Share $service 60))
Judge 'some minutes'

# --- An update, then removal -------------------------------------------------------------------------------------

$before = (& $Exe --version | Out-String).Trim()
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$Next\setup.ps1"
Must ($LASTEXITCODE -eq 0) 'the second setup, with no address and token given, ends well'
$after = (& $Exe --version | Out-String).Trim()
Must ($after -ne $before) "the program is updated from $before to $after"
Start-Sleep 60
Judge 'an update'
Copy-Item "$Data\log.txt" "$Out\service-log.txt"

powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$App\setup.ps1" -Remove
Must ($LASTEXITCODE -eq 0) 'removing ends well'
Must (-not (Get-Service CodyWorker -ErrorAction SilentlyContinue)) 'no service is left'
Must (-not (Test-Path $App) -and -not (Test-Path $Data)) 'no folder is left'
Must (-not (Get-Process cody-worker -ErrorAction SilentlyContinue)) 'nothing of it runs'
if ($hyper) {
    Must ([bool](Get-ScheduledTask $Task -ErrorAction SilentlyContinue)) 'the old task is back'
    Must ((Get-Content "$Old\Control\control.ps1" -Raw) -match 'old: ') 'and so is the old script'
    Remove-VM $Vm -Force
}
Stop-Job $page
Write-Host 'All of it is so.'
exit 0
