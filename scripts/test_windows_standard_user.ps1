# Run the native Windows gates as a real standard user on a disposable hosted runner.
# No UAC, production capability, fixture guard, or machine policy is changed.
[CmdletBinding()]
param([switch]$Child, [string]$Configuration)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'This qualification requires Windows.' }

if ($Child) {
    $config = Get-Content -LiteralPath $Configuration -Raw | ConvertFrom-Json
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if ($identity.User.Value -ne $config.sid -or
        $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'The qualification child is not the expected standard user.'
    }
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class QualificationToken {
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool GetTokenInformation(IntPtr token, int kind, out uint value,
        uint length, out uint returned);
    public static bool IsElevated() {
        IntPtr token;
        if (!OpenProcessToken(GetCurrentProcess(), 8, out token))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        try {
            uint value, returned;
            if (!GetTokenInformation(token, 20, out value, 4, out returned))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            if (returned != 4) throw new InvalidOperationException("Invalid elevation result");
            return value != 0;
        } finally { CloseHandle(token); }
    }
}
'@
    if ([QualificationToken]::IsElevated()) { throw 'The qualification child is elevated.' }
    # Read-only Cloud Files probes diagnose whether the existing filter supports each volume.
    # They never classify an API failure as "not synced" or change the actual fixture location.
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class QualificationCloudProbe {
    [StructLayout(LayoutKind.Sequential)]
    struct PlatformInfo { public uint Build, Revision, Integration; }
    [DllImport("cldapi.dll")]
    static extern int CfGetPlatformInfo(out PlatformInfo info);
    [DllImport("cldapi.dll")]
    static extern int CfGetSyncRootInfoByHandle(IntPtr file, int kind, out long info,
        uint length, out uint returned);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr CreateFileW(string path, uint access, uint share, IntPtr security,
        uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    public static string Platform() {
        PlatformInfo info;
        int result = CfGetPlatformInfo(out info);
        return String.Format("CfGetPlatformInfo HRESULT=0x{0:x8}; build={1}; revision={2}; integration={3}",
            result, info.Build, info.Revision, info.Integration);
    }
    public static string SyncRoot(string path) {
        // FILE_READ_ATTRIBUTES, share read/write/delete, OPEN_EXISTING, backup/reparse semantics.
        IntPtr file = CreateFileW(path, 0x80, 7, IntPtr.Zero, 3, 0x02200000, IntPtr.Zero);
        if (file == new IntPtr(-1))
            return "CreateFileW error=" + Marshal.GetLastWin32Error();
        try {
            long info;
            uint returned;
            int result = CfGetSyncRootInfoByHandle(file, 0, out info, 8, out returned);
            return String.Format("CfGetSyncRootInfoByHandle HRESULT=0x{0:x8}; returned={1}",
                result, returned);
        } finally { CloseHandle(file); }
    }
}
'@
    $childProfile = [Environment]::GetFolderPath([Environment+SpecialFolder]::UserProfile)
    if (-not $childProfile -or -not (Test-Path -LiteralPath $childProfile -PathType Container)) {
        throw 'The standard-user profile was not loaded.'
    }
    # Start-Process -UseNewEnvironment supplies Machine scope only. Set the real child's
    # profile fields and task-owned writable paths, never the runner administrator's home.
    $env:USERPROFILE = $childProfile
    $identityParts = $identity.Name -split '\\', 2
    if ($identityParts.Count -ne 2) { throw 'The Windows identity has no account domain.' }
    $env:USERDOMAIN = $identityParts[0]
    $env:USERNAME = $identityParts[1]
    $env:APPDATA = [Environment]::GetFolderPath([Environment+SpecialFolder]::ApplicationData)
    $env:LOCALAPPDATA = [Environment]::GetFolderPath([Environment+SpecialFolder]::LocalApplicationData)
    $env:TEMP = $config.temp
    $env:TMP = $config.temp
    $env:CARGO_HOME = $config.cargoHome
    $env:CARGO_TARGET_DIR = $config.target
    $env:RUSTC = $config.rustc
    # The parent's build settings: a different profile would rebuild everything the elevated step built.
    foreach ($setting in $config.cargoSettings.PSObject.Properties) {
        [Environment]::SetEnvironmentVariable($setting.Name, $setting.Value)
    }
    $env:PATH = (Split-Path $config.cargo) + ';' + $env:PATH
    # Source remains owned by checkout's account. This exception is confined to this process
    # tree and this one known checkout; no global Git configuration is written.
    $env:GIT_CONFIG_COUNT = '1'
    $env:GIT_CONFIG_KEY_0 = 'safe.directory'
    $env:GIT_CONFIG_VALUE_0 = $config.workspace
    $drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($config.temp))
    if ($drive.DriveFormat -ne 'NTFS') { throw 'The synthetic fixture volume is not NTFS.' }
    Set-Location -LiteralPath $config.workspace
    Write-Host "Qualification identity: $($identity.Name); SID: $($identity.User.Value)"
    Write-Host 'Administrator membership: false; TokenElevation: 0; fixture filesystem: NTFS'
    Write-Host "Windows: $([Environment]::OSVersion.VersionString)"
    Write-Host '::group::Read-only Cloud Files prerequisite diagnostics'
    Write-Host ([QualificationCloudProbe]::Platform())
    Write-Host "Fixture temp $($config.temp): $([QualificationCloudProbe]::SyncRoot($config.temp))"
    $profileProbe = Join-Path $childProfile ('LoomwardCloudProbe-' + [Guid]::NewGuid().ToString('N'))
    $createdProfileProbe = $false
    try {
        New-Item -ItemType Directory -Path $profileProbe | Out-Null
        $createdProfileProbe = $true
        Write-Host "Profile temp ${profileProbe}: $([QualificationCloudProbe]::SyncRoot($profileProbe))"
    } finally {
        if ($createdProfileProbe) { Remove-Item -LiteralPath $profileProbe }
    }
    Write-Host '::endgroup::'
    & $config.rustc --version
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & $config.cargo --version
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    function Invoke-QualificationCargo {
        param([string[]]$CargoArguments, [int]$MinimumPassed = 0, [switch]$NoSetupSkip, [switch]$NoElevatedSkip)
        Write-Host "::group::pinned cargo $($CargoArguments -join ' ')"
        & $config.cargo @CargoArguments 2>&1 | Tee-Object -Variable cargoOutput
        $cargoExit = $LASTEXITCODE
        Write-Host '::endgroup::'
        if ($cargoExit -ne 0) { exit $cargoExit }
        $outputText = $cargoOutput -join "`n"
        if ($NoSetupSkip -and $outputText -match '(?i)\bskipped(?: \(elevated\))?:') {
            throw 'A required native fixture refused setup.'
        }
        # libtest hides passing tests' output without --show-output; callers pass it with this switch.
        # Both spellings: the shared `SKIPPED (elevated): ` marker and the per-fixture `skipped: elevated token`.
        # The child proves a non-elevated token first, so either is defence in depth.
        if ($NoElevatedSkip -and ($outputText.Contains('SKIPPED (elevated): ') -or
            $outputText -match '(?i)\bskipped: elevated token')) {
            throw 'A native test returned early for elevation under the standard user.'
        }
        if ($MinimumPassed -gt 0) {
            $results = [regex]::Matches($outputText,
                'test result: ok\. (\d+) passed; 0 failed; 0 ignored;')
            $qualifying = @($results | Where-Object { [int]$_.Groups[1].Value -ge $MinimumPassed })
            if ($qualifying.Count -eq 0) { throw 'The required focused tests did not execute.' }
        }
    }

    # The resolved binaries are the rust-toolchain.toml toolchain installed by the workflow, copied below.
    # Every call names the whole workspace with all features, the feature set the elevated step built: a
    # `-p` call resolves other features and rebuilds its dependencies (8 of 26 minutes before this).
    $unit = @('test', '--locked', '--workspace', '--all-features', '--lib')
    # Preserve the existing tests and add exact native witnesses; do not turn setup refusal green.
    # Final Coverage identity queries must stop between calls and preserve uncertainty.
    Invoke-QualificationCargo -CargoArguments ($unit + @('coverage_owns_the_identity_query_return_until_cancellation_drains', '--', '--show-output', '--test-threads=1')) -MinimumPassed 1 -NoSetupSkip
    Invoke-QualificationCargo -CargoArguments ($unit + @('directory_recheck_', '--', '--show-output', '--test-threads=1')) -MinimumPassed 4 -NoSetupSkip
    # loomward-windows holds 18 of these, loomward-service 5.
    Invoke-QualificationCargo -CargoArguments ($unit + @('pending_fence_tests')) -MinimumPassed 18
    Invoke-QualificationCargo -CargoArguments ($unit + @('copy::pending_fence_tests')) -MinimumPassed 5
    # Exercise the inherited-only ACL guard for every source selection shape; setup refusal is red.
    Invoke-QualificationCargo -CargoArguments ($unit + @('acl_refusal_is_named_and_survives_restart', '--', '--show-output', '--test-threads=1')) -MinimumPassed 4 -NoSetupSkip
    Invoke-QualificationCargo -CargoArguments ($unit + @('grant_regrant_', '--', '--show-output', '--test-threads=1')) -MinimumPassed 4 -NoSetupSkip
    Invoke-QualificationCargo -CargoArguments ($unit + @('--', '--exact', '--nocapture', '--test-threads=1',
        'effects::exec::tests::another_store_committing_a_pending_rename_keeps_the_annotation',
        'effects::exec::tests::a_pending_fence_during_rename_commits_annotated',
        'effects::exec::tests::a_process_dying_with_a_pending_fence_reopens_without_effects')) -MinimumPassed 3 -NoSetupSkip
    Invoke-QualificationCargo -CargoArguments ($unit + @('--', '--exact', '--nocapture', 'tests::volumes_list_observes_space_through_a_second_root_when_the_first_is_unobservable')) -MinimumPassed 1 -NoSetupSkip
    Invoke-QualificationCargo -CargoArguments ($unit + @('scan::pipeline::publication_tests')) -MinimumPassed 2
    Invoke-QualificationCargo -CargoArguments ($unit + @('scan::pipeline::w2_tests::native::', '--', '--nocapture', '--test-threads=1')) -MinimumPassed 4 -NoSetupSkip
    # Every test, loomward-windows with all its features included. The windows-catalog job runs loomward-catalog.
    Invoke-QualificationCargo -CargoArguments @('test', '--locked', '--workspace', '--exclude', 'loomward-catalog', '--all-features', '--', '--show-output') -NoElevatedSkip
    exit 0
}

if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_OS -ne 'Windows' -or
    $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    $env:GITHUB_REPOSITORY -ne 'Chris0Jeky/Loomward') {
    throw 'Account setup is restricted to this repository on disposable GitHub-hosted Windows.'
}
$workspace = (Resolve-Path -LiteralPath $env:GITHUB_WORKSPACE).Path
$runnerTemp = (Resolve-Path -LiteralPath $env:RUNNER_TEMP).Path
if ($workspace.StartsWith('\\') -or $runnerTemp.StartsWith('\\')) {
    throw 'Qualification paths must be local to the hosted VM.'
}
$parentIdentity = [Security.Principal.WindowsIdentity]::GetCurrent()
$parentPrincipal = [Security.Principal.WindowsPrincipal]::new($parentIdentity)
if (-not $parentPrincipal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'The hosted bootstrap must already have account-management rights; it never elevates.'
}
# Keep only synthetic qualification diagnostics outside the disposable account workspace.
# The workflow uploads these explicit files even when qualification fails. Never upload $work.
$diagnostics = Join-Path $runnerTemp 'loomward-standard-user-diagnostics'
New-Item -ItemType Directory -Path $diagnostics | Out-Null
$stdout = Join-Path $diagnostics 'stdout.log'
$stderr = Join-Path $diagnostics 'stderr.log'
$statusPath = Join-Path $diagnostics 'status.json'
$diagnosticsFailed = $false
$qualificationStatus = [ordered]@{
    schemaVersion = 1
    runId = $env:GITHUB_RUN_ID
    runAttempt = $env:GITHUB_RUN_ATTEMPT
    workflowSha = $env:GITHUB_SHA
    startedUtc = [DateTime]::UtcNow.ToString('o')
    updatedUtc = $null
    phase = 'bootstrap'
    childExitCode = $null
    timedOut = $false
    parentError = $null
    cleanupCompleted = $false
    cleanupFailed = $false
}
function Write-QualificationStatus {
    param([string]$Phase)
    $qualificationStatus.phase = $Phase
    $qualificationStatus.updatedUtc = [DateTime]::UtcNow.ToString('o')
    try {
        $qualificationStatus | ConvertTo-Json | Set-Content -LiteralPath $statusPath -Encoding utf8
    } catch {
        Write-Warning "Cannot preserve qualification status: $_"
        $script:diagnosticsFailed = $true
    }
}
Write-QualificationStatus -Phase 'bootstrap'
if ($diagnosticsFailed) { throw 'Cannot initialize qualification diagnostics.' }
Write-Host '::group::Installed Cloud Files filter diagnostics (read only)'
$cloudDriver = Get-CimInstance Win32_SystemDriver -Filter "Name='CldFlt'" -OperationTimeoutSec 10
if ($null -eq $cloudDriver) { Write-Host 'CldFlt system-driver registration: absent' }
else { $cloudDriver | Select-Object Name, State, StartMode, PathName | Format-List | Out-Host }
& fltmc.exe instances -f CldFlt
Write-Host "fltmc instances exit code: $LASTEXITCODE"
Write-Host '::endgroup::'
# Use the already installed filter's configured default instance, never an altitude override.
# The hosted image can run CldFlt without attaching it to the fixture's NTFS volume.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class QualificationCloudInstance {
    [DllImport("fltlib.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern int FilterInstanceCreate(string filter, string volume, string name, out IntPtr handle);
    [DllImport("fltlib.dll", ExactSpelling=true)]
    static extern int FilterInstanceClose(IntPtr handle);
    [DllImport("fltlib.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern int FilterAttach(string filter, string volume, string name, uint length,
        StringBuilder createdName);
    [DllImport("fltlib.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern int FilterDetach(string filter, string volume, string name);
    static void RequireSuccess(string operation, int result) {
        if (result != 0) throw new COMException(
            String.Format("{0} failed: HRESULT=0x{1:x8}", operation, result), result);
    }
    static bool Exists(string volume) {
        IntPtr handle;
        int result = FilterInstanceCreate("CldFlt", volume, null, out handle);
        if (result == unchecked((int)0x801F0015)) return false; // ERROR_FLT_INSTANCE_NOT_FOUND
        RequireSuccess("FilterInstanceCreate", result);
        RequireSuccess("FilterInstanceClose", FilterInstanceClose(handle));
        return true;
    }
    // Null means a pre-existing instance was reused; only a returned name is ours to detach.
    public static string Ensure(string volume) {
        if (Exists(volume)) return null;
        var name = new StringBuilder(256); // INSTANCE_NAME_MAX_CHARS + terminator
        int result = FilterAttach("CldFlt", volume, null, (uint)(name.Capacity * 2), name);
        // A concurrent attachment is reusable only after confirming this filter on this volume.
        if ((result == unchecked((int)0x801F0011) || result == unchecked((int)0x801F0012))
            && Exists(volume)) return null;
        RequireSuccess("FilterAttach", result);
        return name.ToString();
    }
    public static void DetachCreated(string volume, string name) {
        if (String.IsNullOrWhiteSpace(name))
            throw new InvalidOperationException("Cannot detach an unnamed filter instance");
        RequireSuccess("FilterDetach", FilterDetach("CldFlt", volume, name));
    }
}
'@
# Account-owned brokers can outlive the qualification process without being descendants.
# Recheck the exact created SID through the same stable handle used to stop each candidate.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;
public static class QualificationAccountProcess {
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern IntPtr OpenProcess(uint access, bool inherit, int processId);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool TerminateProcess(IntPtr process, uint exitCode);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool GetTokenInformation(IntPtr token, int kind, IntPtr info,
        uint length, out uint returned);
    static bool HasExited(IntPtr process) {
        uint result = WaitForSingleObject(process, 0);
        if (result == 0) return true; // WAIT_OBJECT_0
        if (result == 258) return false; // WAIT_TIMEOUT
        throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot inspect process exit");
    }
    public static string StopCandidate(int processId, string createdSid, int milliseconds) {
        if (milliseconds <= 0) throw new TimeoutException("Temporary account process cleanup expired");
        var expected = new SecurityIdentifier(createdSid);
        // SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE; no inheritance.
        IntPtr process = OpenProcess(0x00101001, false, processId);
        if (process == IntPtr.Zero) {
            int error = Marshal.GetLastWin32Error();
            if (error == 87) return "already exited"; // ERROR_INVALID_PARAMETER: PID disappeared
            throw new Win32Exception(error, "Cannot open temporary account process " + processId);
        }
        try {
            if (HasExited(process)) return "already exited";
            IntPtr token;
            if (!OpenProcessToken(process, 8, out token)) { // TOKEN_QUERY
                int error = Marshal.GetLastWin32Error();
                if (HasExited(process)) return "already exited";
                throw new Win32Exception(error, "Cannot verify process owner SID");
            }
            bool owned;
            try {
                uint required;
                bool measured = GetTokenInformation(token, 1, IntPtr.Zero, 0, out required);
                int error = Marshal.GetLastWin32Error();
                if (measured || error != 122 || required < IntPtr.Size + 4)
                    throw new Win32Exception(error, "Cannot size TokenUser information");
                IntPtr info = Marshal.AllocHGlobal(checked((int)required));
                try {
                    uint returned;
                    if (!GetTokenInformation(token, 1, info, required, out returned))
                        throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot read TokenUser");
                    if (returned < IntPtr.Size + 4 || returned > required)
                        throw new InvalidOperationException("Invalid TokenUser information length");
                    // TOKEN_USER starts with SID_AND_ATTRIBUTES, whose first field is the SID pointer.
                    owned = new SecurityIdentifier(Marshal.ReadIntPtr(info)).Equals(expected);
                } finally { Marshal.FreeHGlobal(info); }
            } finally { CloseHandle(token); }
            if (!owned) return "different SID; left untouched";
            if (!TerminateProcess(process, 1)) {
                int error = Marshal.GetLastWin32Error();
                if (HasExited(process)) return "already exited";
                throw new Win32Exception(error, "Cannot stop temporary account process " + processId);
            }
            uint wait = WaitForSingleObject(process, (uint)milliseconds);
            if (wait == 0) return "stopped after exact SID verification";
            if (wait == 258) throw new TimeoutException("Temporary account process did not stop: " + processId);
            throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot wait for temporary account process");
        } finally { CloseHandle(process); }
    }
}
'@
$rustc = (& rustup which rustc).Trim()  # the rust-toolchain.toml pin (#1154)
if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve the pinned compiler.' }
$toolchain = Split-Path (Split-Path $rustc)
$accountName = 'lwci' + [Guid]::NewGuid().ToString('N').Substring(0, 12)
$work = Join-Path $runnerTemp $accountName
$target = Join-Path $workspace 'target'
$cargoHome = $env:CARGO_HOME
if (-not $cargoHome -or
    -not [IO.Path]::GetFullPath($cargoHome).StartsWith($runnerTemp + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'CARGO_HOME must be a job-owned directory under RUNNER_TEMP, never a profile directory.'
}
if (Get-ChildItem -LiteralPath $cargoHome -Filter 'credentials*' -Force) {
    throw 'The shared Cargo home holds credentials; refusing to grant access to it.'
}
$createdUser = $null
$createdWork = $false
$process = $null
$grantedPaths = [Collections.Generic.List[string]]::new()
$childExit = 1
$cleanupFailed = $false
$attachedCloudInstance = $null
$fixtureVolume = [IO.Path]::GetPathRoot($runnerTemp)

function Set-QualificationGrant {
    param([string]$Path, [string]$Rights)
    # Recorded before icacls so cleanup also undoes a grant that applied only in part.
    $grantedPaths.Add($Path)
    & icacls.exe $Path /grant "*$($createdUser.SID.Value):$Rights" /Q | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Cannot grant the qualification account access to $Path" }
}

try {
    Write-QualificationStatus -Phase 'setup'
    if ($null -eq $cloudDriver -or $cloudDriver.State -ne 'Running') {
        throw 'The installed Cloud Files filter must already be running.'
    }
    if ([IO.DriveInfo]::new($fixtureVolume).DriveFormat -ne 'NTFS') {
        throw 'Cloud Files qualification requires a local NTFS fixture volume.'
    }
    $attachedCloudInstance = [QualificationCloudInstance]::Ensure($fixtureVolume)
    if ($null -eq $attachedCloudInstance) {
        Write-Host "Reusing an existing CldFlt instance on $fixtureVolume"
    } else {
        if ([string]::IsNullOrWhiteSpace($attachedCloudInstance)) {
            throw 'FilterAttach returned no instance name for cleanup.'
        }
        Write-Host "Attached CldFlt instance '$attachedCloudInstance' to $fixtureVolume"
    }
    New-Item -ItemType Directory -Path $work | Out-Null
    $createdWork = $true
    foreach ($name in @('run', 'run/temp', 'toolchain')) {
        New-Item -ItemType Directory -Path (Join-Path $work $name) | Out-Null
    }
    New-Item -ItemType Directory -Force -Path $target | Out-Null
    # Copy public build inputs. Never grant access to the parent account's profile, rustup
    # configuration, Cargo credentials, Git credentials, or other cached application data. The Cargo home
    # is shared, not copied: cargo fingerprints registry crates by absolute path, so a copy at another
    # path rebuilds every dependency. It must be the job's own directory, which holds no credentials.
    Copy-Item -Path (Join-Path $toolchain '*') -Destination (Join-Path $work 'toolchain') -Recurse
    $password = ConvertTo-SecureString ('Lw1!' + [Guid]::NewGuid().ToString('N')) -AsPlainText -Force
    $createdUser = New-LocalUser -Name $accountName -Password $password -UserMayNotChangePassword -AccountExpires (Get-Date).AddHours(2) -Description 'Disposable Loomward native CI fixture'
    Add-LocalGroupMember -SID 'S-1-5-32-545' -Member $createdUser
    if (@(Get-LocalGroupMember -SID 'S-1-5-32-544' | Where-Object { $_.SID -eq $createdUser.SID }).Count -ne 0) {
        throw 'The qualification account unexpectedly belongs to Administrators.'
    }
    Set-QualificationGrant -Path $workspace -Rights '(OI)(CI)RX'
    Set-QualificationGrant -Path $target -Rights '(OI)(CI)M'
    Set-QualificationGrant -Path $cargoHome -Rights '(OI)(CI)M'
    Set-QualificationGrant -Path $work -Rights '(OI)(CI)RX'
    Set-QualificationGrant -Path (Join-Path $work 'run') -Rights '(OI)(CI)M'
    $childScript = Join-Path $work 'qualification.ps1'
    Copy-Item -LiteralPath $PSCommandPath -Destination $childScript
    $configurationPath = Join-Path $work 'configuration.json'
    @{
        sid = $createdUser.SID.Value
        workspace = $workspace
        target = $target
        temp = Join-Path $work 'run/temp'
        cargoHome = $cargoHome
        cargoSettings = @{
            CARGO_INCREMENTAL = $env:CARGO_INCREMENTAL
            CARGO_PROFILE_DEV_DEBUG = $env:CARGO_PROFILE_DEV_DEBUG
            CARGO_PROFILE_TEST_DEBUG = $env:CARGO_PROFILE_TEST_DEBUG
            LIBSQLITE3_FLAGS = $env:LIBSQLITE3_FLAGS
        }
        rustc = Join-Path $work 'toolchain/bin/rustc.exe'
        cargo = Join-Path $work 'toolchain/bin/cargo.exe'
    } | ConvertTo-Json | Set-Content -LiteralPath $configurationPath -Encoding utf8
    $credential = [PSCredential]::new("$env:COMPUTERNAME\$accountName", $password)
    Write-QualificationStatus -Phase 'launching-child'
    $process = Start-Process -FilePath (Join-Path $PSHOME 'pwsh.exe') -Credential $credential -LoadUserProfile -UseNewEnvironment -NoNewWindow -PassThru -WorkingDirectory $work -ArgumentList "-NoProfile -NonInteractive -File `"$childScript`" -Child -Configuration `"$configurationPath`"" -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    # Force the process handle open so ExitCode cannot depend on the object outliving its wait handle.
    $null = $process.Handle
    # Keep this child bound well below the native job's timeout-minutes in ci.yml so normal
    # failures reach cleanup. A job-level kill can prevent cleanup and the later artifact upload.
    $deadline = [DateTime]::UtcNow.AddMinutes(35)
    Write-QualificationStatus -Phase 'running-child'
    while (-not $process.WaitForExit(1000)) {
        if ([DateTime]::UtcNow -ge $deadline) {
            $qualificationStatus.timedOut = $true
            Write-QualificationStatus -Phase 'child-timeout'
            $process.Kill($true)
            if (-not $process.WaitForExit(10000)) { throw 'The timed-out process tree did not stop.' }
            throw 'Standard-user native qualification exceeded its 35-minute bound.'
        }
    }
    $childExit = $process.ExitCode
    if ($childExit -isnot [int]) { throw 'The qualification child did not provide an integer exit code.' }
    $qualificationStatus.childExitCode = $childExit
    Write-QualificationStatus -Phase 'child-exited'
    Write-Host "Standard-user qualification child exit code: $childExit"
} catch {
    $qualificationStatus.parentError = $_.Exception.Message
    Write-QualificationStatus -Phase 'parent-error'
    throw
} finally {
    Write-QualificationStatus -Phase 'cleanup'
    if ($null -ne $process) {
        try {
            if (-not $process.HasExited) {
                $process.Kill($true)
                if (-not $process.WaitForExit(10000)) { throw 'The owned process tree did not stop.' }
            }
        } catch { Write-Warning "Qualification process cleanup failed: $_"; $cleanupFailed = $true }
    }
    # Diagnostics must never skip the account, profile, ACL and filter cleanup below.
    if ($null -ne $process) {
        try { $process.Dispose() } catch { Write-Warning "Qualification process dispose failed: $_" }
    }
    if ($createdWork) {
        foreach ($name in @('stdout.log', 'stderr.log')) {
            try {
                $log = Join-Path $diagnostics $name
                if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log }
            } catch { Write-Warning "Cannot print ${name}: $_" }
        }
    }
    if ($null -ne $createdUser) {
        # The account was created by this invocation, so its brokers and tool daemons are ours.
        # The name selects candidates only; TokenUser SID verification is the termination authority.
        try {
            $accountCleanupClock = [Diagnostics.Stopwatch]::StartNew()
            while ($true) {
                if ($accountCleanupClock.ElapsedMilliseconds -ge 10000) {
                    throw 'Temporary account processes did not stop within 10 seconds.'
                }
                $cleanupSnapshot = @()
                try {
                    $cleanupSnapshot = @(Get-Process -IncludeUserName)
                    $ownedCandidates = @($cleanupSnapshot | Where-Object { $_.UserName -eq "$env:COMPUTERNAME\$accountName" })
                    if ($ownedCandidates.Count -eq 0) {
                        Write-Host 'No remaining temporary-account processes were observed after cleanup.'
                        break
                    }
                    foreach ($candidate in $ownedCandidates) {
                        $millisecondsLeft = [int](10000 - $accountCleanupClock.ElapsedMilliseconds)
                        $result = [QualificationAccountProcess]::StopCandidate($candidate.Id, $createdUser.SID.Value, $millisecondsLeft)
                        Write-Host "Temporary account process $($candidate.Id): $result"
                    }
                } finally { foreach ($observedProcess in $cleanupSnapshot) { $observedProcess.Dispose() } }
                Start-Sleep -Milliseconds 100
            }
        } catch {
            Write-Warning "Temporary account process cleanup failed: $_"
            $cleanupFailed = $true
        }
        # Remove only this generated SID's profile/account and this invocation's access rules.
        try {
            # Process exit does not prove that Windows has finished releasing the profile.
            $profileCleanupDeadline = [DateTime]::UtcNow.AddSeconds(30)
            $lastProfileRemovalError = $null
            while ($true) {
                $secondsLeft = [int][Math]::Ceiling(($profileCleanupDeadline - [DateTime]::UtcNow).TotalSeconds)
                if ($secondsLeft -le 0) {
                    if ($null -ne $lastProfileRemovalError) { throw $lastProfileRemovalError }
                    throw 'The temporary profile did not become removable within 30 seconds.'
                }
                $temporaryProfile = Get-CimInstance Win32_UserProfile -Filter "SID='$($createdUser.SID.Value)'" -OperationTimeoutSec $secondsLeft
                if ($null -eq $temporaryProfile) { break }
                if (-not $temporaryProfile.Loaded) {
                    $secondsLeft = [int][Math]::Ceiling(($profileCleanupDeadline - [DateTime]::UtcNow).TotalSeconds)
                    if ($secondsLeft -le 0) { continue }
                    try {
                        $temporaryProfile | Remove-CimInstance -OperationTimeoutSec $secondsLeft
                        break
                    } catch { $lastProfileRemovalError = $_ }
                }
                Start-Sleep -Milliseconds 500
            }
        } catch {
            Write-Warning "Temporary profile cleanup failed: $_"
            $cleanupFailed = $true
            Write-Host '::group::Temporary account profile diagnostics (read only)'
            try {
                Get-CimInstance Win32_UserProfile -Filter "SID='$($createdUser.SID.Value)'" -OperationTimeoutSec 5 |
                    Select-Object SID, LocalPath, Loaded, RefCount, Status | Format-List | Out-Host
            } catch { Write-Warning "Profile state diagnostics failed: $_" }
            $processSnapshot = @()
            try {
                $processSnapshot = @(Get-Process -IncludeUserName)
                $accountProcesses = @($processSnapshot | Where-Object { $_.UserName -eq "$env:COMPUTERNAME\$accountName" })
                if ($accountProcesses.Count -eq 0) { Write-Host 'No remaining processes owned by the temporary account were observed.' }
                else { $accountProcesses | Select-Object Id, ProcessName, SessionId, UserName | Format-Table -AutoSize | Out-Host }
            } catch { Write-Warning "Temporary account process diagnostics failed: $_" }
            finally { foreach ($observedProcess in $processSnapshot) { $observedProcess.Dispose() } }
            Write-Host '::endgroup::'
        }
        # Remove only this invocation's explicit Allow rules, in reverse grant order.
        # Use the returned rule objects so their exact rights and inheritance flags are retained.
        for ($grantIndex = $grantedPaths.Count - 1; $grantIndex -ge 0; $grantIndex--) {
            $grantPath = $grantedPaths[$grantIndex]
            try {
                $grantAcl = Get-Acl -LiteralPath $grantPath
                $ownedRules = @($grantAcl.GetAccessRules($true, $false, [Security.Principal.SecurityIdentifier]) | Where-Object {
                    $_.IdentityReference.Value -eq $createdUser.SID.Value -and
                    $_.AccessControlType -eq [Security.AccessControl.AccessControlType]::Allow
                })
                foreach ($rule in $ownedRules) { $grantAcl.RemoveAccessRuleSpecific($rule) }
                if ($ownedRules.Count -ne 0) { Set-Acl -LiteralPath $grantPath -AclObject $grantAcl }
                $verifiedAcl = Get-Acl -LiteralPath $grantPath
                $remainingRules = @($verifiedAcl.GetAccessRules($true, $false, [Security.Principal.SecurityIdentifier]) | Where-Object {
                    $_.IdentityReference.Value -eq $createdUser.SID.Value -and
                    $_.AccessControlType -eq [Security.AccessControl.AccessControlType]::Allow
                })
                if ($remainingRules.Count -ne 0) { throw 'The temporary account still has explicit Allow rules.' }
                Write-Host "Temporary ACL cleanup verified for '$grantPath': removed $($ownedRules.Count) explicit Allow rules."
            } catch {
                Write-Warning "Temporary ACL cleanup failed for '$grantPath': $_"
                $cleanupFailed = $true
            }
        }
        try { Remove-LocalUser -SID $createdUser.SID }
        catch { Write-Warning "Temporary account cleanup failed: $_"; $cleanupFailed = $true }
    }
    if ($createdWork -and (Test-Path -LiteralPath $work)) {
        try { Remove-Item -LiteralPath $work -Recurse -Force }
        catch { Write-Warning "Temporary fixture cleanup failed: $_"; $cleanupFailed = $true }
    }
    if ($null -ne $attachedCloudInstance) {
        try {
            [QualificationCloudInstance]::DetachCreated($fixtureVolume, $attachedCloudInstance)
            Write-Host "Detached owned CldFlt instance '$attachedCloudInstance' from $fixtureVolume"
        } catch { Write-Warning "Temporary filter-instance cleanup failed: $_"; $cleanupFailed = $true }
    }
    # Completion means every cleanup block was attempted; failures remain explicit and fatal.
    $qualificationStatus.cleanupCompleted = $true
    $qualificationStatus.cleanupFailed = $cleanupFailed
    Write-QualificationStatus -Phase 'finished'
}
if ($cleanupFailed) { throw 'Qualification cleanup did not complete.' }
if ($diagnosticsFailed) { throw 'Qualification diagnostics could not be preserved.' }
exit $childExit
