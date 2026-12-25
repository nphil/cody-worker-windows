# Installs, updates or removes Cody Worker on this PC (docs/windows.md). Run in Windows PowerShell as administrator,
# from the folder deploy/windows/package.sh made:
#
#   powershell -ExecutionPolicy Bypass -File setup.ps1 -Url https://page.example -Token THE-TOKEN
#   powershell -ExecutionPolicy Bypass -File setup.ps1              (an update: address and token are kept)
#   powershell -ExecutionPolicy Bypass -File "C:\Program Files\Cody Worker\setup.ps1" -Remove
#
# The program never installs, copies or updates itself: this script does, and it never adds a Defender exclusion.
param(
    [string]$Url,
    [string]$Token,
    [switch]$Remove,
    [string]$From = $PSScriptRoot
)
$ErrorActionPreference = 'Stop'

$Service = 'CodyWorker'
$App = Join-Path $env:ProgramFiles 'Cody Worker'
$Data = Join-Path $env:ProgramData 'Cody Worker'
$Exe = Join-Path $App 'cody-worker.exe'
$Settings = Join-Path $Data 'settings.json'
$OldTask = 'Cody Worker guard'
$OldTaskKept = Join-Path $Data 'old-task.xml'
$OldScriptKept = Join-Path $Data 'old-script.txt'
$Menu = Join-Path $env:ProgramData 'Microsoft\Windows\Start Menu\Programs\Cody Worker.lnk'
$Run = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run'
$Machine = 'Cody Worker'
$Files = 'cody-worker.exe', 'WebView2Loader.dll', 'setup.ps1', 'control.ps1'
$Started = Get-Date

function Say([string]$Text) { Write-Host $Text }

function Ask-Program {
    $said = & $Exe @args | Out-String
    [pscustomobject]@{ Code = $LASTEXITCODE; Said = $said.Trim() }
}

# What Defender has taken or blocked of ours since this run began, or nothing.
function Get-Taken {
    Get-MpThreatDetection -ErrorAction SilentlyContinue |
        Where-Object { $_.LastThreatStatusChangeTime -ge $Started -and "$($_.Resources)" -match 'cody-worker|Cody Worker|WebView2Loader' } |
        ForEach-Object { (Get-MpThreat -ThreatID $_.ThreatID -ErrorAction SilentlyContinue).ThreatName } |
        Select-Object -First 1
}

function Stop-Ours {
    if (Get-Service $Service -ErrorAction SilentlyContinue) { Stop-Service $Service -Force -ErrorAction SilentlyContinue }
    Get-Process 'cody-worker' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    for ($try = 0; (Get-Process 'cody-worker' -ErrorAction SilentlyContinue) -and $try -lt 50; $try++) { Start-Sleep -Milliseconds 200 }
}

function Remove-Folder([string]$Folder) {
    for ($try = 0; (Test-Path $Folder) -and $try -lt 50; $try++) {
        Remove-Item $Folder -Recurse -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 200
    }
    if (Test-Path $Folder) { Say "Left behind, in use: $Folder" }
}

# Puts back the task and the script that did this work before.
function Restore-Old {
    if (Test-Path $OldScriptKept) {
        $script = (Get-Content $OldScriptKept -Raw).Trim()
        if (Test-Path "$script.before") { Move-Item "$script.before" $script -Force; Say "The old control.ps1 is back: $script" }
        Remove-Item $OldScriptKept -Force
    }
    if (Test-Path $OldTaskKept) {
        Register-ScheduledTask -TaskName $OldTask -Xml (Get-Content $OldTaskKept -Raw) -Force | Out-Null
        Remove-Item $OldTaskKept -Force
        Say "The old task '$OldTask' is back."
    }
}

function Remove-All {
    # A running machine would go on with nobody to save it.
    if ((Test-Path $Exe) -and (Get-Service $Service -ErrorAction SilentlyContinue | Where-Object Status -eq 'Running')) {
        $asked = Ask-Program sleep
        Say "The machine: $($asked.Said)"
    }
    Restore-Old
    Stop-Ours
    if (Get-Service $Service -ErrorAction SilentlyContinue) { sc.exe delete $Service | Out-Null }
    Remove-ItemProperty $Run -Name 'CodyWorkerTray' -ErrorAction SilentlyContinue
    Unregister-ScheduledTask 'CodyWorkerTrayNow' -Confirm:$false -ErrorAction SilentlyContinue
    Remove-Item $Menu -Force -ErrorAction SilentlyContinue
    foreach ($user in Get-ChildItem "$env:SystemDrive\Users" -Directory -ErrorAction SilentlyContinue) {
        $kept = Join-Path $user.FullName 'AppData\Local\Cody Worker'
        if (Test-Path $kept) { Remove-Folder $kept }
    }
    Set-Location $env:SystemRoot
    Remove-Folder $App
    Remove-Folder $Data
}

$me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Run this as administrator.' }

if ($Remove) {
    Remove-All
    Say 'Cody Worker is removed. The Linux machine itself is untouched.'
    exit 0
}

# --- What is needed --------------------------------------------------------------------------------------------------

foreach ($file in $Files) {
    if (-not (Test-Path (Join-Path $From $file))) { throw "Not here: $(Join-Path $From $file). Build the folder with deploy/windows/package.sh." }
}
$kept = $null
if (Test-Path $Settings) { $kept = Get-Content $Settings -Raw | ConvertFrom-Json }
if (-not $Url -and $kept) { $Url = $kept.url }
if (-not $Token -and $kept) { $Token = $kept.token }
if (-not $Url -or -not $Token) { throw 'The first time, give the page''s address and the token: -Url https://... -Token ...' }
if ($Url -notmatch '^(https://|http://127\.0\.0\.1[:/])') { throw 'The page''s address must begin with https://.' }

# --- The program and its settings ------------------------------------------------------------------------------------

Stop-Ours
# Only Windows and administrators read or write here: the token is in it.
New-Item -ItemType Directory -Force $Data | Out-Null
icacls.exe $Data /setowner '*S-1-5-32-544' /T /C /Q | Out-Null
icacls.exe $Data /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' /Q | Out-Null
if ($LASTEXITCODE) { throw "The rights of $Data cannot be set." }
$json = [ordered]@{ url = $Url.TrimEnd('/'); token = $Token; vm = $Machine } | ConvertTo-Json
[IO.File]::WriteAllText($Settings, $json, (New-Object Text.UTF8Encoding($false)))

New-Item -ItemType Directory -Force $App | Out-Null
if ((Resolve-Path $From).Path.TrimEnd('\') -ne $App) {
    foreach ($file in $Files) { Copy-Item (Join-Path $From $file) (Join-Path $App $file) -Force }
}

# --- The service -----------------------------------------------------------------------------------------------------

$command = "`"$Exe`" service"
if (Get-Service $Service -ErrorAction SilentlyContinue) {
    Set-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\$Service" -Name ImagePath -Value $command
    Set-Service $Service -StartupType Automatic
}
else {
    New-Service -Name $Service -BinaryPathName $command -DisplayName 'Cody Worker' -StartupType Automatic `
        -Description 'Runs the Linux machine for Cody and the forge, and steps aside for games and streams.' | Out-Null
}
# Hyper-V's management first, where it is there.
if (Get-Service vmms -ErrorAction SilentlyContinue) { sc.exe config $Service depend= vmms | Out-Null }
sc.exe failure $Service reset= 86400 actions= restart/5000/restart/5000/restart/60000 | Out-Null
sc.exe failureflag $Service 1 | Out-Null
Start-Service $Service

$status = $null
for ($try = 0; $try -lt 40; $try++) {
    $status = Ask-Program status
    if ($status.Code -eq 0) { break }
    Start-Sleep -Milliseconds 500
}
if ($status.Code -ne 0) {
    $taken = Get-Taken
    if ($taken) { Remove-All; throw "Windows Defender took it away as $taken; nothing of it is left." }
    throw "The service does not answer: $($status.Said). Its log is $Data\log.txt."
}
Say 'The service runs.'

# --- The icon by the clock -------------------------------------------------------------------------------------------

# For everybody who signs in, except the account the TV's games run in.
New-ItemProperty $Run -Name 'CodyWorkerTray' -Value "`"$Exe`" tray --not Game" -PropertyType String -Force | Out-Null
$link = (New-Object -ComObject WScript.Shell).CreateShortcut($Menu)
$link.TargetPath = $Exe
$link.Arguments = 'tray --show'
$link.IconLocation = "$Exe,0"
$link.Description = 'This PC in Cody'
$link.Save()

# Now, too, for whoever sits at the PC: as himself and without an administrator's rights.
$user = (Get-CimInstance Win32_ComputerSystem).UserName
if ($user -and ($user -split '\\')[-1] -ne 'Game') {
    try {
        $action = New-ScheduledTaskAction -Execute $Exe -Argument 'tray --not Game'
        $principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
        $forever = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([timespan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
        Register-ScheduledTask 'CodyWorkerTrayNow' -Action $action -Principal $principal -Settings $forever -Force | Out-Null
        Start-ScheduledTask 'CodyWorkerTrayNow'
        Start-Sleep 2
        Unregister-ScheduledTask 'CodyWorkerTrayNow' -Confirm:$false
    }
    catch { Say "The icon appears at the next sign-in ($($_.Exception.Message))." }
}

# --- Taking over from the old task -----------------------------------------------------------------------------------

# Hyper-V's cmdlets keep what they read for a moment, so a state is waited for and never read once.
function Wait-State([string]$State) {
    for ($try = 0; $try -lt 120; $try++) {
        if ((Get-VM $Machine).State -eq $State) { return $true }
        Start-Sleep 1
    }
    $false
}

# The old task is removed only after the service has shown that it moves the machine itself.
function Test-Control($WasGuarded, $LeaseMinutes) {
    $vm = Get-VM $Machine -ErrorAction Stop
    if ($vm.State -eq 'Running') {
        if ($WasGuarded) {
            $held = Ask-Program hold sim $LeaseMinutes
            if ($held.Code) { return $held.Said }
        }
        # A limit the service never sets: it has to put its own back.
        Set-VMProcessor $Machine -Maximum 77
        Start-Sleep 2
        for ($try = 0; $try -lt 60; $try++) {
            if ((Get-VMProcessor $Machine).Maximum -in 50, 100) { return }
            Start-Sleep -Milliseconds 500
        }
        return 'the service did not set the processor limit'
    }
    $held = Ask-Program hold setup 5
    if ($held.Code) { return $held.Said }
    if (-not (Wait-State 'Running')) { return "the machine did not start (the service said: $($held.Said))" }
    $released = Ask-Program release setup
    if ($released.Code) { return $released.Said }
    if (-not (Wait-State 'Saved')) { return 'the machine was not saved' }
}

$task = Get-ScheduledTask $OldTask -ErrorAction SilentlyContinue
if ($task) {
    $script = $null
    if ("$($task.Actions[0].Arguments)" -match '-File\s+"([^"]+)"') { $script = $Matches[1] }
    $guarded = $task.State -eq 'Running'
    $minutes = 60
    if ($script) {
        $lease = Join-Path (Split-Path $script) 'lease.txt'
        if (Test-Path $lease) {
            try {
                $until = [datetime]::Parse((Get-Content $lease -Raw).Trim(), $null, 'RoundtripKind')
                $minutes = [int][math]::Min(720, [math]::Max(1, [math]::Ceiling(($until - (Get-Date)).TotalMinutes)))
            }
            catch { }
        }
    }
    # Two must not watch one machine.
    Stop-ScheduledTask $OldTask -ErrorAction SilentlyContinue
    try { $why = Test-Control $guarded $minutes } catch { $why = $_.Exception.Message }
    if ($why) {
        Stop-Service $Service -Force
        Set-Service $Service -StartupType Manual
        if ($guarded) { Start-ScheduledTask $OldTask }
        throw "Cody Worker is installed but not in charge: $why. The old task stays as it was. Run setup.ps1 again when that is put right."
    }
    Export-ScheduledTask $OldTask | Set-Content $OldTaskKept -Encoding Unicode
    Unregister-ScheduledTask $OldTask -Confirm:$false
    Say "The service is in charge of the machine; the old task '$OldTask' is gone."
    # Scripts that call the old control.ps1 reach the service from now on.
    if ($script -and (Test-Path $script) -and $script -ne (Join-Path $App 'control.ps1')) {
        if (-not (Test-Path "$script.before")) { Copy-Item $script "$script.before" }
        Copy-Item (Join-Path $App 'control.ps1') $script -Force
        Set-Content $OldScriptKept $script
        Say "The old control.ps1 now passes its commands to the service: $script"
    }
}
else {
    $held = Ask-Program status
    Say $held.Said
}

# --- Still there? ----------------------------------------------------------------------------------------------------

Start-Sleep 20
$taken = Get-Taken
if ($taken -or -not (Test-Path $Exe)) {
    Remove-All
    throw "Windows Defender took the program away$(if ($taken) { " as $taken" }). Everything is as it was before."
}
if ((Get-Service $Service).Status -ne 'Running') { throw "The service stopped again. Its log is $Data\log.txt." }
Say "Cody Worker $((& $Exe --version | Out-String).Trim()) is set up."
