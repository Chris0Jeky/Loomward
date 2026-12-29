$ErrorActionPreference = 'Continue'
Get-Disk | Format-Table Number, FriendlyName, BusType, PartitionStyle, Size, IsReadOnly -AutoSize | Out-String -Width 200
Get-Partition | Format-Table DiskNumber, PartitionNumber, DriveLetter, Size, Type -AutoSize | Out-String -Width 200
"--- spaces"
$i = 0
foreach ($n in 'small','second','away') {
  $f = "$env:RUNNER_TEMP\$n.vhdx"
  Set-Content "$env:RUNNER_TEMP\dp.txt" @("create vdisk file=`"$f`" maximum=6000 type=expandable", "select vdisk file=`"$f`"", 'attach vdisk') -Encoding ascii
  diskpart /s "$env:RUNNER_TEMP\dp.txt" | Out-Null
}
Start-Sleep 2
Get-PhysicalDisk | Format-Table DeviceId, FriendlyName, BusType, CanPool, CannotPoolReason, Size -AutoSize | Out-String -Width 200
$letters = 'S','T','U'
$sub = Get-StorageSubSystem | Select-Object -First 1
foreach ($p in @(Get-PhysicalDisk -CanPool $true)) {
  $l = $letters[$i]; $i++
  try {
    $pool = New-StoragePool -FriendlyName "p$l" -StorageSubSystemUniqueId $sub.UniqueId -PhysicalDisks $p -ErrorAction Stop
    $vd = New-VirtualDisk -StoragePoolUniqueId $pool.UniqueId -FriendlyName "v$l" -ResiliencySettingName Simple -Size 1GB -ProvisioningType Fixed -ErrorAction Stop
    $d = $vd | Get-Disk; Initialize-Disk -Number $d.Number -PartitionStyle GPT -ErrorAction Stop
    $null = New-Partition -DiskNumber $d.Number -Size 60MB -DriveLetter $l -ErrorAction Stop
    $null = Format-Volume -DriveLetter $l -FileSystem NTFS -ErrorAction Stop
    "$l made on disk $($d.Number), bus $((Get-Disk -Number $d.Number).BusType)"
  } catch { "$l $_" }
}
Get-Disk | Format-Table Number, FriendlyName, BusType, PartitionStyle, Size, IsReadOnly -AutoSize | Out-String -Width 200
$n = (Get-Partition -DriveLetter S).DiskNumber
$open = [IO.File]::Open('S:\open.txt', 'Create'); $open.WriteByte(1); $open.Flush($true)
try { Set-Disk -Number $n -IsReadOnly $true -ErrorAction Stop; 'readonly set' } catch { "readonly: $_" }
try { Set-Content S:\x.txt hi -ErrorAction Stop; 'could write' } catch { "write while read-only: $_" }
try { $open.WriteByte(1); $open.Flush($true); 'open handle could write' } catch { "open handle: $_" }
try { Set-Disk -Number $n -IsReadOnly $false -ErrorAction Stop; 'writable set' } catch { "writable: $_" }
Start-Sleep 1
try { Set-Content S:\y.txt hi -ErrorAction Stop; 'could write again' } catch { "write after: $_" }
$n = (Get-Partition -DriveLetter T).DiskNumber
$open = [IO.File]::Open('T:\open.txt', 'Create'); $open.WriteByte(1); $open.Flush($true)
$g = (Get-Volume -DriveLetter T).UniqueId; "T is $g"
Measure-Command { Get-VirtualDisk -FriendlyName vT | Disconnect-VirtualDisk } | ForEach-Object { "disconnect took $($_.TotalMilliseconds) ms" }
try { $open.WriteByte(1); $open.Flush($true); 'open handle could write' } catch { "open handle: $_" }
"T there: $(Test-Path T:\)"
Get-VirtualDisk -FriendlyName vT | Connect-VirtualDisk
Start-Sleep 2
"T there again: $(Test-Path T:\) $((Get-Volume -DriveLetter T).UniqueId)"
exit 0
