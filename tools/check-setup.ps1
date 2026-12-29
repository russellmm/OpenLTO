# The part of tools/check-setup.sh that runs in PowerShell. It starts itself a second time as administrator, once: that one installs
# and removes, and this one opens the program as a person would.
param([string]$At, [switch]$Start, [switch]$Rights, [string]$Id = $PID)
$ErrorActionPreference = 'Stop'
$name = 'OpenLTO Try'
$program = "$env:ProgramFiles\$name\OpenLTO.exe"
$listed = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall'
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
# Its own for each run, so that one that was broken off can't get in the way.
$steps = "$At\run-$Id"; $said = "$steps\said.txt"
function Set-Step($n) { New-Item -ItemType File "$steps\$n" -Force | Out-Null }
function Wait-Step($n, $seconds = 60) { $until = (Get-Date).AddSeconds($seconds); while (-not (Test-Path "$steps\$n")) { if ((Get-Date) -gt $until) { throw "Nothing came of step $n" }; Start-Sleep -Milliseconds 200 } }
function Test-Entry($n) { [bool](Get-ScheduledTask -TaskName $n -ErrorAction SilentlyContinue) }

if ($Start) {
    # Through the Explorer: whatever is started from an app from the Store sees and changes its own copy of parts of the registry.
    $l = (New-Object -ComObject WScript.Shell).CreateShortcut("$At\check.lnk")
    $l.TargetPath = 'powershell.exe'; $l.WindowStyle = 7
    $l.Arguments = "-NoProfile -ExecutionPolicy Bypass -Command `"& '$PSCommandPath' -At '$At' *>&1 | Out-File -Encoding utf8 -Width 250 '$At\check.txt'`""
    $l.Save(); explorer.exe "$At\check.lnk"
    exit
}

if ($Rights) {
    try {
        # What an earlier try that didn't get to its end left behind.
        if (Test-Path "$env:ProgramFiles\$name\unins000.exe") { Start-Process "$env:ProgramFiles\$name\unins000.exe" "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART" -Wait; Start-Sleep 2 }
        # What 1.3.13 left behind.
        New-Item "$listed\$name" -Force | Set-ItemProperty -Name DisplayName -Value $name
        $ErrorActionPreference = 'Continue'
        schtasks.exe /create /f /tn "$name at sign-in" /tr where.exe /sc once /st 00:00 /sd 01/01/2020 2>&1 | Out-Null
        $ErrorActionPreference = 'Stop'
        foreach ($n in 'install', 'update') {
            $p = Start-Process "$At\OpenLTO-Try-Setup.exe" "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=`"$At\$n.log`"" -Wait -PassThru
            Set-Content "$env:ProgramFiles\$name\say.txt" $said
            Set-Content "$steps\$n.code" $p.ExitCode; Set-Step $n; Wait-Step "$n seen"
        }
        Remove-Item "$env:ProgramFiles\$name\say.txt"
        Set-Content "$steps\run before" "$((Get-ItemProperty $run).$name)"
        $p = Start-Process "$env:ProgramFiles\$name\unins000.exe" "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=`"$At\remove.log`"" -Wait -PassThru
        Start-Sleep 2
        Set-Content "$steps\run after" "$((Get-ItemProperty $run).$name)"
        Set-Content "$steps\remove.code" $p.ExitCode; Set-Step 'remove'
    } catch { Set-Content "$steps\trouble" "$_"; exit 1 }
    exit
}

$bad = 0
function Say($what, $ok, $more = '') { "$(if ($ok) { 'ok    ' } else { 'WRONG ' }) $what  $more"; if (-not $ok) { $script:bad++ } }
function Open-It($arguments) {
    # Through the Explorer, so it's started the way a person starts it.
    $before = if (Test-Path $said) { @(Get-Content $said).Count } else { 0 }
    $want = if ($arguments -like '--at*') { 1 } else { 2 }
    $link = "$At\try.lnk"; $l = (New-Object -ComObject WScript.Shell).CreateShortcut($link); $l.TargetPath = $program; $l.Arguments = $arguments; $l.Save()
    explorer.exe $link
    $until = (Get-Date).AddSeconds(15)
    do { Start-Sleep -Milliseconds 200; $now = if (Test-Path $said) { @(Get-Content $said) } else { @() } } while ($now.Count -lt $before + $want -and (Get-Date) -lt $until)
    @($now | Select-Object -Skip $before)
}
New-Item -ItemType Directory $steps | Out-Null
$other = Start-Process powershell -Verb RunAs -WindowStyle Hidden -PassThru "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -At `"$At`" -Id $Id -Rights"
foreach ($n in 'install', 'update') {
    Wait-Step $n
    "--- $n"
    Say 'setup ends without an error' ((Get-Content "$steps\$n.code") -eq 0)
    $l = Get-ItemProperty "$listed\${name}_is1"
    $l | Format-List DisplayName, DisplayVersion, Publisher, InstallDate, EstimatedSize, InstallLocation, UninstallString, QuietUninstallString, URLInfoAbout | Out-String | ForEach-Object Trim
    Say 'in the list of installed apps' ($l.DisplayName -eq $name -and $l.Publisher -and $l.EstimatedSize -gt 0 -and (Test-Path $l.DisplayIcon))
    Say 'old line in the list is gone' (-not (Test-Path "$listed\$name"))
    Say 'old entry for signing in is gone' (-not (Test-Entry "$name at sign-in"))
    Say 'in the Start menu' (Test-Path "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\$name.lnk")
    $x = [xml](Export-ScheduledTask -TaskName $name)
    Say 'starts only when asked to, with rights, for this person' (-not $x.Task.Triggers.HasChildNodes -and $x.Task.Principals.Principal.RunLevel -eq 'HighestAvailable') $x.Task.Principals.Principal.UserId
    $a = Open-It ''
    Say 'opens with rights and without a question' ($a.Count -eq 2 -and ($a -match 'administrator false Leave') -and ($a -match 'administrator true Open')) ($a -join ' | ')
    $a = Open-It '--quietly'
    Say 'opens quietly, too' ($a.Count -eq 2 -and ($a -match '"--started", "--quietly"\] administrator true Open')) ($a -join ' | ')
    if ($n -eq 'install') {
        foreach ($i in 1..5) {
            $a = Open-It '--at-sign-in=off'; Say 'turns off starting at sign-in' ($a -match 'Ok.*now None') "$a"
            $a = Open-It '--at-sign-in=on'; Say 'and on' ($a -match 'Ok.*now Some.*OpenLTO.exe.*--quietly') "$a"
        }
    }
    Say "Defender found nothing" (-not (Get-MpThreatDetection | Where-Object { "$($_.Resources)" -match $name }))
    Set-Step "$n seen"
}
Wait-Step 'remove'
'--- remove'
Say 'ends without an error' ((Get-Content "$steps\remove.code") -eq 0)
Say 'folder is gone' (-not (Test-Path "$env:ProgramFiles\$name"))
Say 'line in the list is gone' (-not (Test-Path "$listed\${name}_is1"))
Say 'shortcut is gone' (-not (Test-Path "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\$name.lnk"))
Say 'entry in the Task Scheduler is gone' (-not (Test-Entry $name))
Say 'it would have started at sign-in until then' ("$(Get-Content "$steps\run before")" -eq "`"$program`" --quietly") "$(Get-Content "$steps\run before")"
Say 'and not anymore' (-not "$(Get-Content "$steps\run after")".Trim())
Remove-Item $steps -Recurse
"$bad wrong"
