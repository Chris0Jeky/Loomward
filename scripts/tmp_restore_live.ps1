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
function DiskPart2($name, $what) {
    Set-Content "$env:RUNNER_TEMP\dp.txt" @("select vdisk file=`"$env:RUNNER_TEMP\$name.vhdx`"", $what) -Encoding ascii
    $out = & diskpart /s "$env:RUNNER_TEMP\dp.txt"
    if ($LASTEXITCODE) { throw ($out -join ' ') }
}
$letters = @{ small = 'S'; second = 'T'; away = 'U' }
$sizes = @{ small = 1200MB; second = 3000MB; away = 3000MB }
$sub = Get-StorageSubSystem | Select-Object -First 1
foreach ($n in $letters.Keys) {
    # A storage space on a virtual disk: Loomward refuses a bare virtual disk, and this one can be taken away.
    $file = "$env:RUNNER_TEMP\$n.vhdx"; $l = $letters[$n]
    Set-Content "$env:RUNNER_TEMP\dp.txt" @("create vdisk file=`"$file`" maximum=20000 type=expandable", "select vdisk file=`"$file`"", 'attach vdisk') -Encoding ascii
    & diskpart /s "$env:RUNNER_TEMP\dp.txt" | Out-Null
    if ($LASTEXITCODE) { throw "no virtual disk for $n" }
    for ($i = 0; $i -lt 40; $i++) { $disk = Get-PhysicalDisk -CanPool $true -ErrorAction SilentlyContinue | Where-Object BusType -eq 'File Backed Virtual' | Select-Object -First 1; if ($disk) { break }; Start-Sleep -Milliseconds 250 }
    $pool = New-StoragePool -FriendlyName "p$n" -StorageSubSystemUniqueId $sub.UniqueId -PhysicalDisks $disk
    $space = New-VirtualDisk -StoragePoolUniqueId $pool.UniqueId -FriendlyName $n -ResiliencySettingName Simple -Size 4GB -ProvisioningType Fixed
    $number = ($space | Get-Disk).Number
    Initialize-Disk -Number $number -PartitionStyle GPT
    $null = New-Partition -DiskNumber $number -Size $sizes[$n] -DriveLetter $l
    $null = Format-Volume -DriveLetter $l -FileSystem NTFS -NewFileSystemLabel $n
    Write-Host "$n cloud filter: $([QualificationCloudInstance]::Ensure("${l}:\"))"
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
& '$python' scripts/$(if ($Extra -match '--big') { 'tmp_big.py' } else { 'test_app_restore_live.py' }) --browser '$Browser' --keep-going --shots '$work\shots' $Extra 2>&1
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
        $l = $letters[$n]
        $said = 'ok'
        try {
            switch ($what) {
                'remove' { $null = Dismount-DiskImage -ImagePath "$env:RUNNER_TEMP\$n.vhdx"; for ($i = 0; $i -lt 60 -and (Test-Path "${l}:\"); $i++) { Start-Sleep -Milliseconds 100 }; if (Test-Path "${l}:\") { Get-PhysicalDisk | Out-Host; throw "drive $l is still there" } }
                'attach' {
                    $null = Mount-DiskImage -ImagePath "$env:RUNNER_TEMP\$n.vhdx" -NoDriveLetter
                    for ($i = 0; $i -lt 40 -and -not (Test-Path "${l}:\"); $i++) {
                        Start-Sleep -Milliseconds 500
                        try {
                            $d = Get-VirtualDisk -FriendlyName $n -ErrorAction Stop | Get-Disk -ErrorAction Stop
                            if ($d.IsOffline) { $d | Set-Disk -IsOffline $false }
                            Get-StoragePool -FriendlyName "p$n" | Where-Object IsReadOnly | Set-StoragePool -IsReadOnly $false
                            if ((Get-Disk -Number $d.Number).IsReadOnly) { Set-Disk -Number $d.Number -IsReadOnly $false }
                            $q = Get-Partition -DiskNumber $d.Number | Where-Object Type -eq 'Basic'
                            if ($q.DriveLetter -ne $l) { $q | Set-Partition -NewDriveLetter $l }
                        } catch { $why = "$_"; try { Connect-VirtualDisk -FriendlyName $n -ErrorAction Stop } catch { $why += " / $_" } }
                    }
                    if (-not (Test-Path "${l}:\")) { throw "no drive ${l}: $why $(Get-VirtualDisk -FriendlyName $n | Format-List | Out-String) $(Get-Disk | Out-String)" }
                }
                'readonly' { Get-VirtualDisk -FriendlyName $n | Get-Disk | Set-Disk -IsReadOnly $true }
                'writable' { Get-VirtualDisk -FriendlyName $n | Get-Disk | Set-Disk -IsReadOnly $false }
            }
            if ($what -ne 'remove') {
                for ($i = 0; $i -lt 100 -and -not (Test-Path "${l}:\"); $i++) { Start-Sleep -Milliseconds 100 }
                if (-not (Test-Path "${l}:\")) { throw "no drive $l" }
                $null = [QualificationCloudInstance]::Ensure("${l}:\")
            }
        } catch { $said = "$_" }
        Remove-Item $ask -Force
        Set-Content "$work\disks\$($ask.BaseName).tmp" $said -Encoding utf8NoBOM
        Move-Item "$work\disks\$($ask.BaseName).tmp" "$work\disks\$($ask.BaseName).done" -Force
    }
}
foreach ($f in 'U:\lab-away\Many far\00\0000.bin','U:\lab-away\Many far, one lost\00\0001.bin','U:\lab-away\Far\one.raw') { if (Test-Path $f) { icacls $f; attrib $f; (Get-Acl $f).Owner; try { Remove-Item $f -ErrorAction Stop; 'gone' } catch { "$_" } } else { "no $f" } }
Get-Content "$work\out.log" -Encoding utf8; Get-Content "$work\err.log" -Encoding utf8
exit $p.ExitCode
