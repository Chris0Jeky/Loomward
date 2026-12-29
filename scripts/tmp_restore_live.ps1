# Throwaway: runs the live restore test as a standard user on a disposable hosted machine, with three small
# virtual disks of its own.
param([string]$Browser, [string]$Extra = '')
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'hosted only' }
$ws = $env:GITHUB_WORKSPACE
$work = Join-Path $env:RUNNER_TEMP 'lwlive'
New-Item -ItemType Directory -Force "$work\disks", "$ws\target\test-roots", "$work\temp", "$work\shots" | Out-Null
# The cloud filter as the native job attaches it.
$source = Get-Content "$ws\scripts\test_windows_standard_user.ps1" -Raw
$m = [regex]::Match($source, "(?s)Add-Type -TypeDefinition @'\r?\n((?:(?!'@).)*?public static class QualificationCloudInstance.*?)\r?\n'@")
Add-Type -TypeDefinition $m.Groups[1].Value
$null = [QualificationCloudInstance]::Ensure([IO.Path]::GetPathRoot($ws))
$user = 'lwlive'
$plain = 'Lw1!' + [Guid]::NewGuid().ToString('N')
$password = ConvertTo-SecureString $plain -AsPlainText -Force
$account = New-LocalUser -Name $user -Password $password
Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $account
function Grant($path, $rights) { & icacls.exe $path /grant "*$($account.SID.Value):(OI)(CI)$rights" /Q | Out-Null }
Grant $ws 'RX'; Grant "$ws\target\test-roots" 'M'; Grant $work 'M'
function Invoke-DiskPart([string[]]$lines) {
    $file = Join-Path $env:RUNNER_TEMP 'dp.txt'
    Set-Content $file $lines -Encoding ascii
    $out = & diskpart /s $file
    if ($LASTEXITCODE) { throw ($out -join ' ') }
    $out
}
$letters = @{ small = 'S'; second = 'T'; away = 'U' }
$sizes = @{ small = 48; second = 400; away = 400 }
foreach ($n in $letters.Keys) {
    $file = "$env:RUNNER_TEMP\$n.vhdx"; $l = $letters[$n]
    Invoke-DiskPart @("create vdisk file=`"$file`" maximum=$($sizes[$n]) type=expandable", "select vdisk file=`"$file`"", 'attach vdisk', 'create partition primary', "format fs=ntfs label=$n quick", "assign letter=$l") | Out-Null
    try { Write-Host "$n cloud filter: $([QualificationCloudInstance]::Ensure("${l}:\"))" } catch { Write-Host "$n cloud filter: $_" }
    & icacls.exe "${l}:\" /grant "*$($account.SID.Value):(OI)(CI)M" /Q | Out-Null
    Set-Content "$work\disks\$n.path" "${l}:\lab-$n" -Encoding utf8NoBOM
}
Get-Volume | Format-Table DriveLetter, FileSystemLabel, DriveType, SizeRemaining, Size | Out-Host
$python = (Get-Command python).Source
$run = "$work\run.ps1"
@"
`$env:TEMP = '$work\temp'; `$env:TMP = '$work\temp'
`$env:USERPROFILE = [Environment]::GetFolderPath('UserProfile'); `$env:USERNAME = '$user'; `$env:USERDOMAIN = '$env:COMPUTERNAME'
`$env:LOCALAPPDATA = [Environment]::GetFolderPath('LocalApplicationData'); `$env:APPDATA = [Environment]::GetFolderPath('ApplicationData')
`$env:PYTHONUTF8 = '1'; `$env:PYTHONUNBUFFERED = '1'; `$env:PYTHONDONTWRITEBYTECODE = '1'
`$env:LOOMWARD_RESTORE_DISKS = '$work\disks'
Set-Location '$ws'
& '$python' scripts/test_app_restore_live.py --browser '$Browser' --keep-going --shots '$work\shots' $Extra 2>&1
exit `$LASTEXITCODE
"@ | Set-Content $run -Encoding utf8
$credential = [PSCredential]::new("$env:COMPUTERNAME\$user", $password)
$p = Start-Process (Join-Path $PSHOME 'pwsh.exe') -Credential $credential -LoadUserProfile -UseNewEnvironment -NoNewWindow -PassThru -WorkingDirectory $work -ArgumentList "-NoProfile -NonInteractive -File `"$run`"" -RedirectStandardOutput "$work\out.log" -RedirectStandardError "$work\err.log"
$null = $p.Handle
$until = (Get-Date).AddMinutes(25)
while (-not $p.WaitForExit(50)) {
    if ((Get-Date) -gt $until) { $p.Kill($true); break }
    foreach ($ask in Get-ChildItem "$work\disks\*.ask") {
        $what, $n = $ask.BaseName -split '-', 2
        $file = "$env:RUNNER_TEMP\$n.vhdx"; $l = $letters[$n]
        $said = 'ok'
        try {
            switch ($what) {
                'remove' { Invoke-DiskPart @("select vdisk file=`"$file`"", 'detach vdisk') | Out-Null }
                'attach' { Invoke-DiskPart @("select vdisk file=`"$file`"", 'attach vdisk') | Out-Null; $null = [QualificationCloudInstance]::Ensure("${l}:\") }
                'readonly' { Invoke-DiskPart @("select vdisk file=`"$file`"", 'detach vdisk', "select vdisk file=`"$file`"", 'attach vdisk readonly') | Out-Null; $null = [QualificationCloudInstance]::Ensure("${l}:\") }
                'writable' { Invoke-DiskPart @("select vdisk file=`"$file`"", 'detach vdisk', "select vdisk file=`"$file`"", 'attach vdisk') | Out-Null; $null = [QualificationCloudInstance]::Ensure("${l}:\") }
            }
            if ($what -ne 'remove') { for ($i = 0; $i -lt 100 -and -not (Test-Path "${l}:\"); $i++) { Start-Sleep -Milliseconds 100 }; if (-not (Test-Path "${l}:\")) { throw "no drive $l" } }
        } catch { $said = "$_" }
        Remove-Item $ask -Force
        Set-Content "$work\disks\$($ask.BaseName).tmp" $said -Encoding utf8NoBOM
        Move-Item "$work\disks\$($ask.BaseName).tmp" "$work\disks\$($ask.BaseName).done" -Force
    }
}
Get-Content "$work\out.log" -Encoding utf8; Get-Content "$work\err.log" -Encoding utf8
exit $p.ExitCode
