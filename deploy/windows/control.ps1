# Cody Worker, the commands scripts know, passed to the program's service (docs/windows.md). The Simulator's
# script on the server calls this: what it asks, it asks under the name `sim`.
#
#   control.ps1 status             what the machine is doing
#   control.ps1 start [minutes]    hold it: start or go on, for a time that ends by itself (default 60)
#   control.ps1 keep [minutes]     renew the hold, only while the machine runs
#   control.ps1 stop               let go of this hold; the machine is saved when nobody else holds it
#   control.ps1 off                shut Linux down properly
#   control.ps1 remove             delete the machine and its folder
#
# Exit codes: 0 done, 3 a game or a stream goes first, 4 Windows needs its memory itself, 1 anything else.
param(
    [ValidateSet('status', 'start', 'keep', 'stop', 'off', 'remove', 'guard')][string]$Do = 'status',
    [ValidateRange(1, 720)][int]$Minutes = 60
)
$ErrorActionPreference = 'Stop'
$Exe = Join-Path $env:ProgramFiles 'Cody Worker\cody-worker.exe'
$Who = 'sim'

# Prints what the program says and ends with its exit code.
function Pass {
    & $Exe @args | Out-String -Stream
    exit $LASTEXITCODE
}

switch ($Do) {
    'status' { Pass status }
    'start' { Pass hold $Who $Minutes }
    'keep' {
        # Renewing never starts a machine that somebody stopped.
        $now = & $Exe status | Out-String
        if ($LASTEXITCODE) { $now.Trim(); exit $LASTEXITCODE }
        if ($now -notmatch '(?m)^state: Running\s*$') {
            "not running: $(if ($now -match '(?m)^state: (\w+)') { $Matches[1] })"
            exit 1
        }
        Pass hold $Who $Minutes
    }
    'stop' { Pass release $Who }
    'off' { Pass off }
    'guard' { exit 0 }
    'remove' {
        $name = 'Cody Worker'
        $vm = Get-VM $name
        if ($vm.State -ne 'Off') { Stop-VM $name -TurnOff -Force }
        $folder = Get-VMHardDiskDrive -VMName $name | ForEach-Object { Split-Path (Split-Path $_.Path) } |
            Where-Object { (Split-Path $_ -Leaf) -eq $name } | Select-Object -First 1
        Remove-VM $name -Force
        if ($folder) {
            Set-Location $env:SystemRoot
            Remove-Item $folder -Recurse -Force
        }
        'removed: the machine and its folder'
    }
}
