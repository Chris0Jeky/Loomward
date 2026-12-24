"""Hyper-V guest-RAM-loss campaign. Default: print a plan; never contact the host.

Only --execute crosses the PowerShell boundary. This is not device power-loss
qualification. Credentials and pristine images belong to the private lab state.
"""

from __future__ import annotations

import argparse
import base64
from dataclasses import dataclass, field
import json
import math
import ntpath
import random
import re
import secrets
import subprocess
import sys
import time


LAB_ROOT = r"E:\loomward-lab\hyperv"
VM_NAME = "LoomwardCrashLab"
RESULTS = LAB_ROOT + r"\results"
CAMPAIGN_LOG = RESULTS + r"\campaign.jsonl"
STATE = LAB_ROOT + r"\state"
PRISTINE_LAB = STATE + r"\pristine-lab.vhdx"
PRISTINE_SIGNAL = STATE + r"\pristine-signal.vhdx"
GUEST_LAB = "L:"
GUEST_SIGNAL = "S:"
GUEST_EXE = r"C:\lw\loomward_windows_tests.exe"
RUNNER_ACCOUNT = "lwrunner"
ADMIN_ACCOUNT = "lwadmin"
GIB = 1024**3
LAB_DISK_BYTES = 8 * GIB
SIGNAL_DISK_BYTES = GIB
BOOT_TIMEOUT = 300.0
ACT_TIMEOUT = 900.0
POLL_SECONDS = 0.25
TEST_ARGS = "effects::exec::hyperv_tests::hyperv_guest --exact --test-threads=1 --nocapture"


# Window anchor: the cut is armed inside the guest on one executor boundary, then spread by a random delay.
# target: (boundary label, the most occurrences to pick from, longest delay in ms). The boundary only aims the
# cut; the floor credit still comes from the last durable journal record alone.
TARGETS = {
    "write": ("after identities", 3, 4000),
    "create_batch": ("after create_batch", 3, 600),
    # The first moment a missing flush can show: files are promised, and nothing later has saved them by the way.
    "verified": ("after verified", 1, 300),
    "publish": ("staging metadata set", 1, 2000),
    # Around and just after `committed`: earns no floor credit, but only these cuts test the promise a
    # finished copy makes.
    "commit": ("renamed", 1, 2000),
    "cleanup": ("after transition:cancelling", 1, 3000),
}


class CampaignError(RuntimeError):
    """Refusal or failure: leave the VM and disks as they are for diagnosis."""


# What the two broken builds must be caught doing (docs/53 section 4); any other failure is not a catch.
FALSE_PROMISES = ("FALSE VERIFIED", "FALSE COMMIT")


@dataclass
class Config:
    command: str = "cycle"
    cycles: int = 1
    scenario: str = "run"
    removal: str = "0"
    tree: str = "small"
    seed: int = field(default_factory=lambda: secrets.randbits(32))
    execute: bool = False
    exe: str = GUEST_EXE
    max_delay_ms: int = 2000
    boot_timeout: float = BOOT_TIMEOUT
    connect_timeout: float = 120.0
    anchor: str = "progress"
    keep_going: int = 0
    target: str = "mixed"
    layout: str = "same"


class PowerShell:
    """The sole system boundary; Campaign does no filesystem or process I/O."""

    def run(self, script: str, timeout: float) -> str:
        try:
            result = subprocess.run(
                ["powershell", "-NoProfile", "-NonInteractive", "-Command", "-"],
                input=script, text=True, encoding="utf-8", capture_output=True,
                timeout=timeout, check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as exc:
            # TimeoutExpired can include captured guest output; never dump it.
            raise CampaignError("powershell_unavailable_or_timeout") from exc
        if result.returncode:
            raise CampaignError(result.stderr.strip() or "powershell_failed")
        return result.stdout


def quote(value: str) -> str:
    return "'" + value.replace("'", "''") + "'"


def encoded(value: str) -> str:
    payload = base64.b64encode(value.encode("utf-8")).decode("ascii")
    return f"[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{payload}'))"


def window_for_label(label: str | None) -> str:
    # A batch logs create_batch, creates items, logs identities, writes data, logs planned, then verifies.
    # ponytail: labels carry no item types or byte counts; write credit includes directory-only/empty batches.
    return {
        "started": "other",
        "staging_intent": "other",
        "staging_created": "other",  # Only staging exists; no create_batch intent yet.
        "create_batch": "create_batch",
        "identities": "write",
        "planned": "write",
        "verified": "write",
        "item_failed": "other",  # Refusals can interrupt creation or writing.
        "item_removed": "cleanup",
        "transition:copying": "other",  # Resume precedes the next batch's intent.
        "transition:staged": "other",  # Verification finished; publish intent is not logged yet.
        "transition:cancelling": "cleanup",
        "transition:cancelled": "other",  # Terminal state follows cleanup; no removal remains in flight.
        "transition:committed": "publish",
        "publish_intent": "publish",
        "publish_withdrawn": "publish",
        "committed": "publish",
        "staging_removed": "cleanup",
        "staging_disposition": "cleanup",
        "staging_left": "other",  # Cleanup retains staging without removing anything.
        "fenced": "other",  # A fence can interrupt any nonterminal phase.
        "revoked_after_publish": "other",  # Metadata-only annotation after commit; no publish work remains.
    }.get(label, "other")


def inside_lab(path: str) -> bool:
    if not isinstance(path, str) or not ntpath.isabs(path):
        return False
    path = ntpath.normcase(ntpath.normpath(path))
    root = ntpath.normcase(LAB_ROOT)
    return path == root or path.startswith(root + "\\")


# Resolve-Path alone does not dereference all Windows junctions. Refuse reparse
# ancestors as well, rather than accepting a lexical path to an outside target.
PATH_GUARD = r"""
function Resolve-LabPath([string]$Path) {
    $full = [IO.Path]::GetFullPath($Path)
    $existing = $full
    while (-not (Test-Path -LiteralPath $existing)) {
        $parent = Split-Path -Parent $existing
        if (-not $parent -or $parent -eq $existing) { throw 'path_unresolvable' }
        $existing = $parent
    }
    $resolved = (Resolve-Path -LiteralPath $existing -ErrorAction Stop).ProviderPath
    $resolved = [IO.Path]::GetFullPath($resolved).TrimEnd('\')
    $prefix = 'E:\loomward-lab\hyperv'
    if (-not ($resolved.Equals($prefix, [StringComparison]::OrdinalIgnoreCase) -or
        $resolved.StartsWith($prefix + '\', [StringComparison]::OrdinalIgnoreCase))) {
        throw "path_outside_allowlist: $Path"
    }
    $cursor = $existing
    while ($cursor) {
        $item = Get-Item -LiteralPath $cursor -Force -ErrorAction Stop
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "path_reparse_point: $Path"
        }
        $parent = Split-Path -Parent $cursor
        if ($parent -eq $cursor) { break }
        $cursor = $parent
    }
    # Existing ancestors are canonical and link-free; suffix may be a new file.
    if (-not ($full.Equals($prefix, [StringComparison]::OrdinalIgnoreCase) -or
        $full.StartsWith($prefix + '\', [StringComparison]::OrdinalIgnoreCase))) {
        throw "path_outside_allowlist: $Path"
    }
    return $full
}
"""


# STORAGE_WRITE_CACHE_PROPERTY.WriteCacheEnabled is an enum at byte offset 12:
# 0 unknown, 1 disabled, 2 enabled. Query the physical disk backing L:, not C:.
CACHE_QUERY = r"""
if (-not ('LwCacheQuery' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class LwCacheQuery {
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern SafeFileHandle CreateFile(string name, uint access, uint share,
        IntPtr security, uint creation, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool DeviceIoControl(SafeFileHandle h, uint code, byte[] input,
        uint inputSize, byte[] output, uint outputSize, out uint returned, IntPtr overlapped);
    public static int Read(int number) {
        using (var handle = CreateFile(@"\\.\PhysicalDrive" + number, 0, 3,
                IntPtr.Zero, 3, 0, IntPtr.Zero)) {
            if (handle.IsInvalid) throw new Win32Exception();
            var query = new byte[12]; query[0] = 4;
            var output = new byte[64]; uint returned;
            if (!DeviceIoControl(handle, 0x2d1400, query, 12, output, 64,
                    out returned, IntPtr.Zero)) throw new Win32Exception();
            if (returned < 28) throw new Exception("short_write_cache_property");
            return BitConverter.ToInt32(output, 12);
        }
    }
}
'@
}
$disk = Get-Partition -DriveLetter L -ErrorAction Stop | Get-Disk -ErrorAction Stop
$cacheValue = [LwCacheQuery]::Read($disk.Number)
$cache = @{ enabled = ($cacheValue -eq 2); reported_value = $cacheValue }
"""


class Campaign:
    def __init__(self, ps, rng, clock, sleep, config: Config):
        self.ps, self.rng, self.clock, self.sleep, self.config = ps, rng, clock, sleep, config
        if config.cycles < 1:
            raise CampaignError("cycles_must_be_positive")
        # The only arbitrary CLI string crosses a cmd.exe wrapper. Disallow its
        # expansion/metacharacters, and require an absolute executable path.
        if (not config.exe.isascii()
                or not re.fullmatch(r"[A-Za-z]:\\[^\r\n\x00\"%!?&|<>^*]*\.exe", config.exe)
                or config.scenario not in ("run", "abandon", "mixed")
                or config.removal not in ("0", "1", "mixed")
                or config.tree not in ("small", "medium", "large")
                or config.anchor not in ("progress", "launch", "window")
                or config.target not in (*TARGETS, "mixed")
                or config.layout not in ("same", "split", "mixed")
                or (config.anchor == "launch" and config.command != "negative")
                or config.keep_going < 0
                or config.max_delay_ms < 0):
            raise CampaignError("invalid_configuration")
        self.summary = {"cycles": 0, "floor_credits": dict.fromkeys(
            ("create_batch", "write", "publish", "cleanup", "other"), 0),
            "failures": 0, "infrastructure_failures": 0, "caught": 0, "committed_before_cut": 0, "restored": 0,
            "dry_run": not config.execute}

    def _call(self, operation, body, default=None, timeout=120, guard=False):
        script = (
            f"# lw-hv:{operation}\n"
            "$ErrorActionPreference = 'Stop'\n"
            "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n"
            "try {\n" + (PATH_GUARD if guard else "") + body +
            "\n} catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }\n\n"
        )
        if "New-PSSession" in body:
            # The PowerShell Direct connection window is spent inside the script.
            timeout += self.config.connect_timeout
        if not self.config.execute:
            # State is private even in a printed plan. Passwords never enter Python.
            print(script.replace(STATE, "<redacted-state>").replace(
                "-Credential $credential", "-Credential '<redacted>'"))
            return default if default is not None else {}
        try:
            output = self.ps.run(script, timeout)
        except CampaignError as exc:
            raise CampaignError(f"{operation}:" + str(exc).replace(STATE, "<redacted-state>")) from exc
        try:
            data = json.loads(output)
        except (ValueError, TypeError) as exc:
            raise CampaignError(f"invalid_response:{operation}") from exc
        if not isinstance(data, dict):
            raise CampaignError(f"invalid_response:{operation}")
        runner_text = str(data.get("runner_output", ""))
        if isinstance(data.get("result"), dict):
            runner_text += "\n" + str(data["result"].get("failure", ""))
        if (data.get("elevated_token") is True or re.search(
                r"elevated[-_ ]token|token[^\r\n]*elevated|running as (?:an? )?admin",
                runner_text, re.IGNORECASE)):
            raise CampaignError("elevated_token")
        return data

    def _credential(self, admin=False):
        account = ADMIN_ACCOUNT if admin else RUNNER_ACCOUNT
        key = "admin" if admin else "runner"
        credential_path = STATE + r"\guest.json"
        return f"""
$credentialPath = Resolve-LabPath {quote(credential_path)}
try {{
    $secrets = Get-Content -LiteralPath $credentialPath -Raw | ConvertFrom-Json
    $password = $secrets.{key}
    if (-not ($password -is [string]) -or -not $password) {{ throw 'missing' }}
    $secure = ConvertTo-SecureString $password -AsPlainText -Force
    $credential = [PSCredential]::new({quote(account)}, $secure)
}} catch {{ throw 'guest_credentials_unavailable' }}
$password = $null; $secrets = $null
"""

    def _session(self, admin=False):
        # Measured 2026-10-26: PowerShell Direct on this host can hand a new session the identity of the
        # previous session to the VM, whatever credential was supplied. Every session proves its identity
        # and reconnects until it matches, so an admin token never reaches the standard runner (or back).
        account = ADMIN_ACCOUNT if admin else RUNNER_ACCOUNT
        return self._credential(admin=admin) + f"""
$connectionDeadline = (Get-Date).AddSeconds({self.config.connect_timeout:g})
$identityMismatches = 0
while ($true) {{
    try {{
        $session = New-PSSession -VMName {quote(VM_NAME)} -Credential $credential -ErrorAction Stop
    }} catch {{
        if ((Get-Date) -ge $connectionDeadline) {{ throw 'guest_direct_connection_timeout' }}
        Start-Sleep -Seconds 1
        continue
    }}
    $who = Invoke-Command -Session $session -ScriptBlock {{ [Security.Principal.WindowsIdentity]::GetCurrent().Name }}
    if ($who -like ('*\\' + {quote(account)})) {{ break }}
    $identityMismatches++
    Remove-PSSession $session
    if ($identityMismatches -ge 6) {{ throw 'guest_session_identity_mismatch' }}
}}
"""

    def preflight(self):
        body = f"""
$module = [bool](Get-Command Get-VM -ErrorAction SilentlyContinue)
if (-not $module) {{ throw 'hyperv_module_unavailable' }}
$free = (Get-PSDrive -Name E -ErrorAction Stop).Free
$vm = Get-VM -Name {quote(VM_NAME)} -ErrorAction SilentlyContinue
$info = $null
if ($vm) {{
    $paths = @()
    foreach ($path in @($vm.ConfigurationLocation, $vm.SnapshotFileLocation, $vm.SmartPagingFilePath) +
        @(Get-VMHardDiskDrive -VMName {quote(VM_NAME)} | ForEach-Object {{ $_.Path }})) {{
        if (-not $path -or -not (Test-Path -LiteralPath $path)) {{ throw 'vm_path_unresolvable' }}
        $paths += @{{ raw = $path; resolved = (Resolve-LabPath $path) }}
    }}
    $info = @{{ name = $vm.Name; checkpoint_type = [string]$vm.CheckpointType;
        automatic_checkpoints = $vm.AutomaticCheckpointsEnabled;
        network_adapters = @(Get-VMNetworkAdapter -VMName {quote(VM_NAME)}).Count; paths = @($paths) }}
}}
@{{ module = $module; free_bytes = $free; vm = $info }} | ConvertTo-Json -Depth 8 -Compress
"""
        result = self._call("preflight", body, {"module": True, "free_bytes": 100 * GIB,
            "vm": {"name": VM_NAME, "checkpoint_type": "Disabled", "automatic_checkpoints": False,
                   "network_adapters": 0, "paths": [{"resolved": LAB_ROOT}]}}, guard=True)
        if result.get("module") is not True:
            raise CampaignError("hyperv_module_unavailable")
        if result.get("free_bytes", -1) < 80 * GIB:
            raise CampaignError("host_free_space_below_80_GB")
        vm = result.get("vm")
        if vm is not None:
            if vm.get("name") != VM_NAME:
                raise CampaignError("foreign_vm")
            if vm.get("checkpoint_type") != "Disabled" or vm.get("automatic_checkpoints") is not False:
                raise CampaignError("checkpoints_enabled")
            if vm.get("network_adapters") != 0:
                raise CampaignError("network_adapter_present")
            if not vm.get("paths"):
                raise CampaignError("vm_paths_missing")
            for path in vm["paths"]:
                if not inside_lab(path.get("resolved")):
                    raise CampaignError("path_outside_allowlist:" + str(path.get("resolved")))
        return result

    def _boot(self):
        self._call("start", f"""
$vm = Get-VM -Name {quote(VM_NAME)}
if ($vm.State -eq 'Off') {{ Start-VM -Name {quote(VM_NAME)} | Out-Null }}
elseif ($vm.State -ne 'Running') {{ throw 'vm_not_off_or_running' }}
'{{}}'
""")
        deadline = self.clock() + self.config.boot_timeout
        while True:
            status = self._call("boot", f"""
$heartbeat = Get-VMIntegrationService -VMName {quote(VM_NAME)} -Name Heartbeat
@{{ heartbeat = [string]$heartbeat.PrimaryOperationalStatus;
    secondary = [string]$heartbeat.SecondaryOperationalStatus }} | ConvertTo-Json -Compress
""", {"heartbeat": "OkApplicationsHealthy"}, timeout=60)
            if status.get("heartbeat") in ("Ok", "OkApplicationsHealthy"):
                return
            if self.clock() >= deadline:
                raise CampaignError("guest_boot_failed")
            if self.config.execute:
                self.sleep(min(1.0, max(0.0, deadline - self.clock())))

    def _ensure_off(self):
        self._call("ensure_off", f"""
if ((Get-VM -Name {quote(VM_NAME)}).State -ne 'Off') {{
    # A VM that just failed to start can refuse Stop-VM while it settles; only the final state counts.
    try {{ Stop-VM -Name {quote(VM_NAME)} -TurnOff -Force -ErrorAction Stop }} catch {{ }}
    $deadline = [DateTime]::UtcNow.AddSeconds(120)
    while ((Get-VM -Name {quote(VM_NAME)}).State -ne 'Off') {{
        if ([DateTime]::UtcNow -ge $deadline) {{ throw 'vm_not_off' }}
        Start-Sleep -Seconds 2
    }}
}}
'{{}}'
""", guard=True)

    def _admin(self, health=False):
        check = r"""
$dirtyQuery = (& fsutil dirty query L: 2>&1 | Out-String)
if ($LASTEXITCODE -ne 0) { throw 'dirty_query_failed' }
if ($dirtyQuery -notmatch '\bis (?:NOT )?Dirty\b') { throw 'dirty_query_unrecognised' }
$bootTime = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime
$eventErrors = @()
$events = @(Get-WinEvent -FilterHashtable @{LogName='Application','System'; StartTime=$bootTime} `
    -ErrorAction SilentlyContinue -ErrorVariable eventErrors)
if (@($eventErrors | Where-Object { $_.FullyQualifiedErrorId -notlike 'NoMatchingEventsFound*' }).Count) {
    throw 'filesystem_events_unavailable'
}
$repairs = @($events | Where-Object {
    $_.ProviderName -in @('Wininit', 'Microsoft-Windows-Wininit', 'Chkdsk', 'Ntfs', 'Microsoft-Windows-Ntfs') -and (
        $_.Level -in @(1, 2, 3) -or
        ($_.ProviderName -in @('Ntfs', 'Microsoft-Windows-Ntfs') -and $_.Id -in @(55, 130, 131, 140)) -or
        ($_.Id -eq 98 -and $_.Message -match 'needs.*(repair|chkdsk)|corrupt') -or
        ($_.Id -in @(1001, 26226) -and $_.Message -match 'made corrections|correcting|repairing|repaired')
    )
} | Select-Object TimeCreated, ProviderName, Id, Level, Message)
$filesystem = @{ dirty = [bool]($dirtyQuery -match '\bis Dirty\b'); dirty_query = $dirtyQuery;
    boot_time = $bootTime.ToString('o'); repair_events = @($repairs) }
$chkdsk = $null
# Preserve boot-time repair evidence; /scan must not mask a dirty/auto-repaired volume.
if (-not $filesystem.dirty -and $repairs.Count -eq 0) {
    $summary = (& chkdsk L: /scan 2>&1 | Out-String)
    $code = $LASTEXITCODE
    $chkdsk = @{ code = $code; clean = ($code -eq 0); summary = $summary }
}
""" if health else ""
        response = ("@{ chkdsk = $chkdsk; filesystem = $filesystem; "
                    "write_cache = $cache }") if health else "$cache"
        body = self._session(admin=True) + f"""
try {{
$answer = Invoke-Command -Session $session -ScriptBlock {{
    $ErrorActionPreference = 'Stop'
    # Server does not attach the Cloud Files filter to data volumes; without it the copy engine's
    # sync-root query fails with ERROR_INVALID_FUNCTION. The attach does not survive a reboot.
    & fltmc.exe attach CldFlt L: 2>&1 | Out-Null
    # fltmc sometimes prints the heading without the table; ask a few times before failing.
    $attached = $false
    for ($try = 0; $try -lt 10 -and -not $attached; $try++) {{
        $attached = (& fltmc.exe instances -f CldFlt 2>&1 | Out-String) -match '(?m)^L:'
        if (-not $attached) {{ Start-Sleep -Seconds 1; & fltmc.exe attach CldFlt L: 2>&1 | Out-Null }}
    }}
    if (-not $attached) {{ throw 'cldflt_not_attached' }}
    {check}
    {CACHE_QUERY}
    {response}
}}
$answer | ConvertTo-Json -Depth 8 -Compress
}} finally {{ Remove-PSSession $session }}
"""
        default = {"chkdsk": {"code": 0, "clean": True, "summary": "dry run"},
                   "filesystem": {"dirty": False, "repair_events": [], "dirty_query": "dry run"},
                   "write_cache": {"enabled": True}} if health else {"enabled": True}
        return self._call("health" if health else "cache", body, default, timeout=600, guard=True)

    def _env(self, cycle, scenario, removal, layout="same"):
        tag = f"c{cycle:05d}"
        # Split layout: the journal sits on the signal disk, so its flushes cannot make an effect on L: durable.
        # That is the owner's usual case (journal on C:, copy to another drive).
        state = GUEST_SIGNAL if layout == "split" else GUEST_LAB + "\\lab"
        return {
            "LOOMWARD_HV_STATE": state + "\\" + tag + "\\state",
            "LOOMWARD_HV_LAB": GUEST_LAB + "\\lab\\" + tag,
            "LOOMWARD_HV_SIGNAL": GUEST_SIGNAL + "\\" + tag,
            "LOOMWARD_HV_SCENARIO": scenario, "LOOMWARD_HV_REMOVAL": str(removal),
            "LOOMWARD_HV_TREE": self.config.tree,
            "LOOMWARD_COPY_CRASH_TRACE": GUEST_SIGNAL + "\\" + tag + "\\trace.tsv",
        }

    def _runner(self, step, cycle, values):
        signal = values["LOOMWARD_HV_SIGNAL"]
        host_dir = RESULTS + f"\\c{cycle:05d}"
        assignments = "\n".join(f"$env:{key} = {quote(value)}" for key, value in values.items())
        guest = f"""
{assignments}
$env:LOOMWARD_HV_STEP = {quote(step)}
# Never inherit boundary-pause/process-crash hooks from a guest account profile.
$env:LOOMWARD_COPY_PAUSE_AT = $null
$env:LOOMWARD_COPY_CRASH_AT = $null
New-Item -ItemType Directory -Path {quote(signal)} -Force | Out-Null
$completed = Test-Path -LiteralPath (Join-Path {quote(signal)} 'act-done.json')
$ErrorActionPreference = 'Continue'
$output = (& {quote(self.config.exe)} {TEST_ARGS} 2>&1 | Out-String)
$code = $LASTEXITCODE
$ErrorActionPreference = 'Stop'
@{{ exit_code = $code; runner_output = $output; act_done = $completed }}
"""
        artifacts = ("prepare.json",) if step == "prepare" else ("result.json", "prepare.json", "trace.tsv")
        copies = "\n".join(
            f"Copy-Item -FromSession $session -LiteralPath {quote(signal + chr(92) + name)} "
            "-Destination $destination -ErrorAction Stop" for name in artifacts)
        final = "$answer | ConvertTo-Json -Depth 10 -Compress"
        if step == "recover":
            final = f"""
$result = Get-Content -LiteralPath (Join-Path $destination 'result.json') -Raw | ConvertFrom-Json
$trace = @(Get-Content -LiteralPath (Join-Path $destination 'trace.tsv'))
$last = if ($trace.Count) {{ ($trace[-1] -split "`t", 2)[-1] }} else {{ $null }}
$free = [long](Invoke-Command -Session $session -ScriptBlock {{ [IO.DriveInfo]::new('L').AvailableFreeSpace }})
@{{ result = $result; last_trace_label = $last; free_bytes = $free;
    exit_code = $answer.exit_code; runner_output = $answer.runner_output; act_done = $answer.act_done }} |
    ConvertTo-Json -Depth 10 -Compress
"""
        body = f"""
$destination = Resolve-LabPath {quote(host_dir)}
""" + ("if (Test-Path -LiteralPath $destination) { throw 'cycle_directory_exists' }\n"
        "New-Item -ItemType Directory -Path $destination | Out-Null\n" if step == "prepare" else "") + self._session() + f"""
try {{
    $answer = Invoke-Command -Session $session -ScriptBlock {{
        $ErrorActionPreference = 'Stop'
        {guest}
    }}
    {copies}
    {final}
}} finally {{ Remove-PSSession $session }}
"""
        default = {"exit_code": 0, "runner_output": ""}
        if step == "recover":
            default.update({"result": {"ok": True, "copy_ran": True, "terminal_before_recover": False, "last_record": "identities",
                "recovered": "dry run", "abandoned": None, "failure": None, "verified_files": 1,
                "layout": "same" if values["LOOMWARD_HV_STATE"].startswith(GUEST_LAB) else "split"},
                "last_trace_label": "after identities", "free_bytes": 4 * GIB})
        return self._call(step, body, default, timeout=600, guard=True)

    def _act(self, values):
        """Prepare the act launch; it runs inside the cut's persistent session. A process started through
        PowerShell Direct ends with its session, so launching it in a separate, closed session would kill
        the act before the hard-off and turn the experiment into a process kill."""
        signal = values["LOOMWARD_HV_SIGNAL"]
        wrapper = signal + r"\act.cmd"
        commands = ['@echo off', 'set "LOOMWARD_HV_STEP=act"',
                    'set "LOOMWARD_COPY_PAUSE_AT="', 'set "LOOMWARD_COPY_CRASH_AT="']
        commands += [f'set "{key}={value}"' for key, value in values.items()]
        commands += [f'"{self.config.exe}" {TEST_ARGS} > "{signal}\\act.log" 2>&1']
        cmd = "\r\n".join(commands) + "\r\n"
        self._launch = "# Act wrapper (no secrets):\n" + "\n".join("# " + line for line in commands) + f"""
$started = Invoke-Command -Session $session -ScriptBlock {{
    $ErrorActionPreference = 'Stop'
    [IO.File]::WriteAllText({quote(wrapper)}, {encoded(cmd)}, [Text.Encoding]::ASCII)
    Start-Process -FilePath 'cmd.exe' -ArgumentList {quote('/d /c ""' + wrapper + '""')} -WindowStyle Hidden
    $true
}}
if ($started -ne $true) {{ throw 'act_start_failed' }}
"""

    def _window_cut(self, values, delay, label, occurrence):
        """Watch the trace inside the guest and turn the VM off through a management object fetched beforehand:
        no counter query, module load or VM lookup stands between the boundary and the cut."""
        trace, signal = values["LOOMWARD_COPY_CRASH_TRACE"], values["LOOMWARD_HV_SIGNAL"]
        return self._session() + rf"""
try {{
$computer = @(Get-CimInstance -Namespace 'root\virtualization\v2' -ClassName Msvm_ComputerSystem `
    -Filter "ElementName = '{VM_NAME}'" -ErrorAction Stop)
if ($computer.Count -ne 1) {{ throw 'vm_object_ambiguous' }}
Invoke-Command -Session $session -ScriptBlock {{
    $ErrorActionPreference = 'Stop'
    $global:lwDirty = [Diagnostics.PerformanceCounter]::new('Cache', 'Dirty Pages')
    [void]$global:lwDirty.NextValue()
}}
{self._launch}
$poll = Invoke-Command -Session $session -ScriptBlock {{
    $ErrorActionPreference = 'Stop'
    $deadline = [DateTime]::UtcNow.AddSeconds({ACT_TIMEOUT})
    $reader = $null; $rest = ''; $lines = 0; $hits = 0; $done = $false
    while ($hits -lt {occurrence} -and -not $done) {{
        if ([DateTime]::UtcNow -ge $deadline) {{ throw 'act_progress_timeout' }}
        $done = [IO.File]::Exists({quote(signal + chr(92) + 'act-done.json')})
        if (-not $reader -and [IO.File]::Exists({quote(trace)})) {{
            $reader = [IO.StreamReader]::new([IO.FileStream]::new({quote(trace)}, [IO.FileMode]::Open,
                [IO.FileAccess]::Read, [IO.FileShare]'ReadWrite, Delete'))
        }}
        if ($reader) {{
            $parts = ($rest + $reader.ReadToEnd()).Split("`n")
            $rest = $parts[-1]
            for ($i = 0; $i -lt $parts.Length - 1; $i++) {{
                $lines++
                if ($parts[$i].Substring($parts[$i].IndexOf("`t") + 1) -ceq {quote(label)}) {{ $hits++ }}
            }}
        }}
        if ($hits -lt {occurrence}) {{ [Threading.Thread]::Sleep(5) }}
    }}
    $log = [IO.FileStream]::new({quote(signal + chr(92) + 'act.log')}, [IO.FileMode]::Open,
        [IO.FileAccess]::Read, [IO.FileShare]'ReadWrite, Delete')
    $output = [IO.StreamReader]::new($log).ReadToEnd()
    @{{ trace_lines = $lines; hits = $hits; dirty_pages = $global:lwDirty.NextValue();
        act_done = [IO.File]::Exists({quote(signal + chr(92) + 'act-done.json')});
        elevated_token = [bool]($output -match 'elevated[-_ ]token|token[^
]*elevated|running as (an? )?admin') }}
}}
$lastPollReturn = Get-Date
if ($poll.elevated_token) {{ throw 'elevated_token' }}
if ($null -eq $poll.dirty_pages) {{ throw 'dirty_pages_unavailable' }}
$delay = {delay}
Start-Sleep -Milliseconds $delay
$stopStarted = Get-Date
$stop = Invoke-CimMethod -InputObject $computer[0] -MethodName RequestStateChange `
    -Arguments @{{ RequestedState = [uint16]3 }} -ErrorAction Stop
if ($stop.ReturnValue -notin @(0, 4096)) {{ throw "vm_turn_off_refused: $($stop.ReturnValue)" }}
$stopReturned = Get-Date
$deadline = $stopReturned.AddSeconds(60)
while ((Get-VM -Name {quote(VM_NAME)}).State -ne 'Off') {{
    if ((Get-Date) -ge $deadline) {{ throw 'vm_not_off' }}
    Start-Sleep -Milliseconds 50
}}
$off = Get-Date
@{{ trace_lines = $poll.trace_lines; dirty_pages = $poll.dirty_pages; act_done = $poll.act_done;
    hits = $poll.hits; delay_ms = $delay; cut_latency_ms = ($off - $lastPollReturn).TotalMilliseconds;
    last_poll_return = $lastPollReturn.ToString('o'); stop_started = $stopStarted.ToString('o');
    stop_returned = $stopReturned.ToString('o'); vm_off = $off.ToString('o') }} | ConvertTo-Json -Compress
}} finally {{ Remove-PSSession $session -ErrorAction SilentlyContinue }}
"""

    def _cut(self, values, delay, trigger=None):
        trace = values["LOOMWARD_COPY_CRASH_TRACE"]
        signal = values["LOOMWARD_HV_SIGNAL"]
        act_log, act_done = signal + r"\act.log", signal + r"\act-done.json"
        body = self._session() + rf"""
try {{
{self._launch}
$deadline = (Get-Date).AddSeconds({ACT_TIMEOUT})
while ($true) {{
$poll = Invoke-Command -Session $session -ScriptBlock {{
    $ErrorActionPreference = 'Stop'
    $lines = if (Test-Path -LiteralPath {quote(trace)}) {{ @(Get-Content -LiteralPath {quote(trace)}) }} else {{ @() }}
    $dirty = (Get-Counter '\Cache\Dirty Pages' -ErrorAction Stop).CounterSamples.CookedValue
    $output = if (Test-Path -LiteralPath {quote(act_log)}) {{
        Get-Content -LiteralPath {quote(act_log)} -Raw
    }} else {{ '' }}
    @{{ trace_lines = @($lines).Count; dirty_pages = $dirty;
        act_done = (Test-Path -LiteralPath {quote(act_done)});
        elevated_token = [bool]($output -match 'elevated[-_ ]token|token[^\r\n]*elevated|running as (an? )?admin') }}
}}
$lastPollReturn = Get-Date
if ($poll.elevated_token) {{ throw 'elevated_token' }}
if ($null -eq $poll.dirty_pages -or $poll.dirty_pages -lt 0 -or
    [double]::IsNaN($poll.dirty_pages) -or [double]::IsInfinity($poll.dirty_pages)) {{
    throw 'dirty_pages_unavailable'
}}
if ($poll.trace_lines -gt 2 -or $poll.act_done) {{ break }}
if ((Get-Date) -ge $deadline) {{ throw 'act_progress_timeout' }}
Start-Sleep -Milliseconds {int(POLL_SECONDS * 1000)}
}}
$delay = {delay}
Start-Sleep -Milliseconds $delay
$stopStarted = Get-Date
Stop-VM -Name {quote(VM_NAME)} -TurnOff -Force
$stopReturned = Get-Date
@{{ trace_lines = $poll.trace_lines; dirty_pages = $poll.dirty_pages; act_done = $poll.act_done;
    delay_ms = $delay; cut_latency_ms = ($stopReturned - $lastPollReturn).TotalMilliseconds;
    last_poll_return = $lastPollReturn.ToString('o'); stop_started = $stopStarted.ToString('o');
    stop_returned = $stopReturned.ToString('o') }} | ConvertTo-Json -Compress
}} finally {{ Remove-PSSession $session -ErrorAction SilentlyContinue }}
"""
        default = {"trace_lines": 3, "dirty_pages": 1, "act_done": False,
            "cut_latency_ms": None, "last_poll_return": None, "stop_started": None, "stop_returned": None}
        if self.config.anchor == "launch":
            body = self._session() + f"""
try {{
{self._launch}
$launchReturned = Get-Date
$delay = {delay}
Start-Sleep -Milliseconds $delay
$stopStarted = Get-Date
Stop-VM -Name {quote(VM_NAME)} -TurnOff -Force
$stopReturned = Get-Date
@{{ trace_lines = $null; dirty_pages = $null; act_done = $null;
    delay_ms = $delay; cut_latency_ms = ($stopReturned - $launchReturned).TotalMilliseconds;
    last_poll_return = $null; launch_returned = $launchReturned.ToString('o');
    stop_started = $stopStarted.ToString('o'); stop_returned = $stopReturned.ToString('o') }} |
    ConvertTo-Json -Compress
}} finally {{ Remove-PSSession $session -ErrorAction SilentlyContinue }}
"""
            default.update(trace_lines=None, dirty_pages=None, act_done=None, delay_ms=delay, launch_returned=None)
        if self.config.anchor == "window":
            body = self._window_cut(values, delay, *trigger)
        result = self._call("cut", body, default,
            timeout=120 + ACT_TIMEOUT + 32, guard=True)
        if self.config.anchor in ("progress", "window"):
            dirty = result.get("dirty_pages")
            if not isinstance(dirty, (int, float)) or isinstance(dirty, bool) or not math.isfinite(dirty) or dirty < 0:
                raise CampaignError("dirty_pages_unavailable")
            lines = result.get("trace_lines")
            if not isinstance(lines, int) or isinstance(lines, bool) or lines < 0 or not isinstance(result.get("act_done"), bool):
                raise CampaignError("invalid_progress_response")
        latency = result.get("cut_latency_ms")
        if self.config.execute and (not isinstance(latency, (int, float)) or isinstance(latency, bool)
                                   or not math.isfinite(latency) or latency < 0):
            raise CampaignError("cut_latency_unavailable")
        return result

    def _append(self, record):
        line = json.dumps(record, ensure_ascii=True, allow_nan=False, separators=(",", ":"))
        self._call("append", f"""
$path = Resolve-LabPath {quote(CAMPAIGN_LOG)}
New-Item -ItemType Directory -Path (Split-Path -Parent $path) -Force | Out-Null
$line = {encoded(line)}
[IO.File]::AppendAllText($path, $line + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
'{{}}'
""", guard=True)

    def cycle(self, number):
        start = self.clock()
        scenario = ("run" if number % 2 else "abandon") if self.config.scenario == "mixed" else self.config.scenario
        removal = (0 if number % 2 else 1) if self.config.removal == "mixed" else int(self.config.removal)
        target = trigger = None
        layout = self.config.layout
        if layout == "mixed":
            # One round of targets per layout, so every window is cut in both.
            layout = ("split", "same")[number // len(TARGETS) % 2]
        if self.config.anchor == "window":
            target = self.config.target
            if target == "mixed":
                target = tuple(TARGETS)[number % len(TARGETS)]
            scenario = "abandon" if target == "cleanup" else "run"
            label, most, longest = TARGETS[target]
            # An abandon or a small tree has one batch; a later occurrence would never come.
            trigger = (label, self.rng.randint(1, most if self.config.tree == "medium" else 1))
        if scenario == "abandon":
            removal = 1
        record = {"cycle": number, "command": self.config.command, "exe": self.config.exe,
            "anchor": self.config.anchor, "target": target, "trigger": trigger, "trigger_hits": None, "layout": layout,
            "verified_files": None, "restored": None, "vm_off": None,
            "kind": "negative_control" if self.config.command == "negative" else "floor", "scenario": scenario, "removal": removal,
            "tree": self.config.tree, "seed": self.config.seed, "delay_ms": None, "trace_lines": None,
            "cut_latency_ms": None, "last_poll_return": None, "stop_started": None, "stop_returned": None,
            "last_trace_label": None, "dirty_pages": None, "recovered": None, "abandoned": None,
            "last_record": None, "copy_ran": False, "ok": False, "failure": None,
            "chkdsk": None, "filesystem": None, "write_cache": {}, "floor_credit": None, "timings": {}}
        validated = False
        try:
            if self.preflight()["vm"] is None:
                raise CampaignError("vm_absent")
            validated = True
            self._boot()
            record["timings"]["initial_boot_s"] = self.clock() - start
            record["write_cache"]["before"] = self._admin()
            if record["write_cache"]["before"].get("enabled") is not True:
                raise CampaignError("write_cache_not_enabled")
            values = self._env(number, scenario, removal, layout)
            prepared = self._runner("prepare", number, values)
            if prepared.get("exit_code") != 0:
                raise CampaignError("prepare_failed")
            self._act(values)
            delay = self.rng.randint(0, longest if trigger else self.config.max_delay_ms)
            record["delay_ms"] = delay
            final_poll = self._cut(values, delay, trigger)
            for key in ("trace_lines", "dirty_pages", "cut_latency_ms", "last_poll_return", "stop_started", "stop_returned",
                        "vm_off"):
                record[key] = final_poll.get(key)
            record["trigger_hits"] = final_poll.get("hits")
            if "launch_returned" in final_poll:
                record["launch_returned"] = final_poll["launch_returned"]
            if final_poll["act_done"]:
                record["kind"] = "post_completion"
            record["timings"]["cut_s"] = self.clock() - start
            reboot = self.clock()
            self._boot()
            record["timings"]["recovery_boot_s"] = self.clock() - reboot
            health = self._admin(health=True)
            record["chkdsk"] = health.get("chkdsk")
            record["filesystem"] = health.get("filesystem")
            record["write_cache"]["after"] = health.get("write_cache", {})
            filesystem = record["filesystem"]
            if (not isinstance(filesystem, dict) or not isinstance(filesystem.get("dirty"), bool)
                    or not isinstance(filesystem.get("repair_events"), list)):
                raise CampaignError("filesystem_evidence_unavailable")
            if filesystem["dirty"] or filesystem["repair_events"]:
                raise CampaignError("filesystem_repaired")
            check = record["chkdsk"]
            if not check or check.get("code") != 0 or check.get("clean") is not True:
                raise CampaignError("chkdsk_dirty_or_failed")
            if record["write_cache"]["after"].get("enabled") is not True:
                raise CampaignError("write_cache_not_enabled")
            recovered = self._runner("recover", number, values)
            # A durable marker or pre-recovery terminal record catches completion
            # during the delay or between the last Direct poll and TurnOff.
            if recovered.get("act_done") is True:
                record["kind"] = "post_completion"
            result = recovered.get("result")
            if not isinstance(result, dict) or not isinstance(result.get("ok"), bool):
                raise CampaignError("invalid_guest_result")
            # The guest reports the replayed state before recovery; a missing field is never guessed.
            terminal = result.get("terminal_before_recover")
            if not isinstance(terminal, bool):
                raise CampaignError("invalid_guest_result")
            record["terminal_before_recover"] = terminal
            if terminal:
                record["kind"] = "post_completion"
            for key in ("ok", "recovered", "abandoned", "last_record", "copy_ran", "failure", "journal_records",
                        "verified_files", "restored"):
                record[key] = result.get(key)
            record["last_trace_label"] = recovered.get("last_trace_label")
            if result.get("layout") != layout:
                raise CampaignError("layout_not_used")
            if record["copy_ran"] is not True:
                # A launch-anchored cut can land before the first durable copy record: no evidence either way,
                # so it is recorded as pre_copy and never counted as caught. Any other missing copy stops the run.
                if self.config.anchor == "launch" and record["last_record"] in (None, "started"):
                    record["kind"] = "pre_copy"
                    record["ok"] = None
                else:
                    raise CampaignError("copy_did_not_run")
            if record["kind"] != "pre_copy":
                if record["ok"] is not True and self.config.command != "negative":
                    raise CampaignError("oracle_failed")
                if recovered.get("exit_code") != 0 and record["ok"] is True:
                    raise CampaignError("recover_failed")
                # A copy that ended committed must also have been restored and compared (G9).
                if record["ok"] is True and "committed" in (record["recovered"], record["abandoned"]) \
                        and record["restored"] is not True:
                    raise CampaignError("restore_not_proven")
                # A negative-control cycle runs a mutant: never qualification evidence, whatever its outcome.
                if (record["ok"] and record["kind"] == "floor" and record["dirty_pages"] > 0
                        and target != "commit" and isinstance(record["verified_files"], int)
                        and self.config.command != "negative"):
                    record["floor_credit"] = window_for_label(record["last_record"])
            free = recovered.get("free_bytes")
            if not isinstance(free, (int, float)) or not math.isfinite(free) or free < 0:
                raise CampaignError("lab_free_space_unavailable")
            record["timings"]["total_s"] = self.clock() - start
        except CampaignError as exc:
            record["ok"] = False
            record["floor_credit"] = None
            record["failure"] = record["failure"] or str(exc)
            record["timings"]["total_s"] = self.clock() - start
            if validated:
                try:
                    self._append(record)
                except Exception:
                    print("campaign_log_failed: original failure preserved", file=sys.stderr)
                self.summary["cycles"] += 1
                self.summary["failures"] += 1
                # Classify the host's own error, never guest text, and only before the cut: a failed boot after
                # the hard-off may be the crash defect itself, and its volume must not be reused.
                failure = str(exc)
                if "cut_s" not in record["timings"] and (failure.startswith(("boot:", "start:", "cache:")) or failure in (
                    "guest_boot_failed", "powershell_unavailable_or_timeout", "guest_direct_connection_timeout"
                )):
                    self.summary["infrastructure_failures"] += 1
            raise
        # Do not retry an append that may already have reached disk.
        self._append(record)
        if self.config.execute:
            self.summary["cycles"] += 1
            # A pre_copy cycle (ok None) is neither a failure nor a catch.
            self.summary["failures"] += int(record["ok"] is False)
            self.summary["caught"] += int(record["ok"] is False and self.config.command == "negative"
                                          and any(p in (record["failure"] or "") for p in FALSE_PROMISES))
            self.summary["pre_copy"] = self.summary.get("pre_copy", 0) + int(record["kind"] == "pre_copy")
            self.summary["restored"] += int(record["restored"] is True)
            self.summary["committed_before_cut"] += int(record["last_record"] == "committed")
            if record["floor_credit"]:
                self.summary["floor_credits"][record["floor_credit"]] += 1
        if number % 50 == 0 or free < 2 * GIB or not self.config.execute:
            if not self.config.execute:
                print("# CONDITIONAL: reset only at a 50-cycle boundary or when L: has under 2 GB free.")
            self._reset()
        return record

    def _reset(self):
        # Unique virtual capacity identifies each attachment without guessing names.
        self.preflight()
        self._call("reset", rf"""
Stop-VM -Name {quote(VM_NAME)} -ErrorAction Stop
$deadline = [DateTime]::UtcNow.AddSeconds(300)
while ((Get-VM -Name {quote(VM_NAME)}).State -ne 'Off') {{
    if ([DateTime]::UtcNow -ge $deadline) {{ throw 'clean_shutdown_timeout' }}
    Start-Sleep -Milliseconds 250
}}
$attached = @(Get-VMHardDiskDrive -VMName {quote(VM_NAME)} | ForEach-Object {{
    Get-VHD -Path (Resolve-LabPath $_.Path)
}})
$manifestPath = Resolve-LabPath {quote(STATE + chr(92) + 'pristine.json')}
$manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
$pairs = @()
foreach ($spec in @(@{{ source = {quote(PRISTINE_LAB)}; size = {LAB_DISK_BYTES} }},
                    @{{ source = {quote(PRISTINE_SIGNAL)}; size = {SIGNAL_DISK_BYTES} }})) {{
    $source = Resolve-LabPath $spec.source
    $image = Get-VHD -Path $source
    if ($image.Size -ne $spec.size) {{ throw 'pristine_disk_size_unexpected' }}
    $candidates = @($attached | Where-Object {{ $_.Size -eq $image.Size }})
    if ($candidates.Count -ne 1) {{ throw 'reset_disk_identity_ambiguous' }}
    $target = Resolve-LabPath $candidates[0].Path
    if ($source -eq $target) {{ throw 'reset_source_is_attached' }}
    $entries = @($manifest.files | Where-Object {{ $_.name -eq (Split-Path -Leaf $source) }})
    if ($entries.Count -ne 1 -or $entries[0].sha256 -notmatch '^[0-9a-fA-F]{{64}}$') {{
        throw 'pristine_manifest_invalid'
    }}
    $pairs += @{{ source = $source; target = $target; expected = $entries[0] }}
}}
if ($pairs[0].target -eq $pairs[1].target) {{ throw 'reset_disk_identity_ambiguous' }}
foreach ($pair in $pairs) {{
    $temporary = Resolve-LabPath ($pair.target + '.tmp')
    Copy-Item -LiteralPath $pair.source -Destination $temporary -Force -ErrorAction Stop
    if ((Get-FileHash -LiteralPath $temporary -Algorithm SHA256).Hash -ne $pair.expected.sha256 -or
        (Get-Item -LiteralPath $temporary).Length -ne $pair.expected.size) {{
        throw 'reset_hash_mismatch'
    }}
    $pair.temporary = $temporary
}}
# Verify both copies before atomically replacing either live disk.
foreach ($pair in $pairs) {{
    # [NullString]::Value, not $null: PowerShell passes $null to a .NET string as "", an illegal backup path.
    [IO.File]::Replace($pair.temporary, $pair.target, [NullString]::Value)
}}
'{{}}'
""", timeout=900, guard=True)

    def run(self):
        if not self.config.execute:
            print("# DRY RUN: nominal path; heartbeat/progress polls repeat until ready or timeout.")
            print("# Conditional reset below also runs whenever guest L: has under 2 GB free.")
        if self.config.command == "preflight":
            self.preflight()
            return self.summary
        if self.preflight()["vm"] is None:
            raise CampaignError("vm_absent")
        next_cycle = self._call("next_cycle", f"""
$root = Resolve-LabPath {quote(RESULTS)}
$highest = 0
if (Test-Path -LiteralPath $root) {{
    foreach ($dir in @(Get-ChildItem -LiteralPath $root -Directory)) {{
        if ($dir.Name -match '^c([0-9]+)$') {{ $highest = [Math]::Max($highest, [int]$Matches[1]) }}
    }}
    $log = Join-Path $root 'campaign.jsonl'
    if (Test-Path -LiteralPath $log) {{
        Resolve-LabPath $log | Out-Null
        foreach ($line in [IO.File]::ReadLines($log)) {{
            $row = $line | ConvertFrom-Json
            $highest = [Math]::Max($highest, [int]$row.cycle)
        }}
    }}
}}
@{{ cycle = ($highest + 1) }} | ConvertTo-Json -Compress
""", {"cycle": 1}, guard=True)["cycle"]
        count = 1 if self.config.command == "cycle" else self.config.cycles
        if not self.config.execute:
            self.summary["planned_cycles"] = count
        failures_before = self.summary["failures"]
        consecutive = 0
        try:
            for number in range(next_cycle, next_cycle + count):
                infrastructure_before = self.summary["infrastructure_failures"]
                try:
                    self.cycle(number)
                except CampaignError:
                    if self.summary["infrastructure_failures"] == infrastructure_before:
                        raise
                    consecutive += 1
                    if consecutive > self.config.keep_going:
                        raise
                    if number + 1 < next_cycle + count:
                        self._ensure_off()
                else:
                    consecutive = 0
        except CampaignError:
            if self.summary["failures"] == failures_before:
                self.summary["failures"] += 1
            print(json.dumps(self.summary, sort_keys=True))
            # Failure path: the VM stays running for diagnosis (#944).
            raise
        # Release the lab VM only when the last cycle finished cleanly (#944). A raised failure keeps it running,
        # and so does a kept-going infrastructure failure in the last cycle, as the per-cycle rule above does.
        print(json.dumps(self.summary, sort_keys=True))  # before the off, so an off failure cannot hide it
        if consecutive == 0:
            self._ensure_off()
        return self.summary


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("preflight", "cycle", "campaign", "negative"))
    parser.add_argument("--cycles", type=int, default=1)
    parser.add_argument("--scenario", choices=("run", "abandon", "mixed"), default="run")
    parser.add_argument("--removal", choices=("0", "1", "mixed"), default="0")
    parser.add_argument("--tree", choices=("small", "medium", "large"), default="small")
    parser.add_argument("--seed", type=int, default=None)
    parser.add_argument("--execute", action="store_true")
    parser.add_argument("--connect-timeout", type=float, default=120.0,
                        help="seconds to retry PowerShell Direct after the heartbeat is OK")
    parser.add_argument("--boot-timeout", type=float, default=BOOT_TIMEOUT,
                        help="seconds to wait for the guest heartbeat; raise it when the host disk is contended")
    parser.add_argument("--max-delay-ms", type=int, default=2000,
                        help="uniform in [0, this] after the first journal record (progress) or after the act launch returns (launch); size it to the act")
    parser.add_argument("--anchor", choices=("progress", "launch", "window"), default="progress")
    parser.add_argument("--target", choices=(*TARGETS, "mixed"), default="mixed",
                        help="window anchor: which part of the copy to aim at (also sets the scenario and delay)")
    parser.add_argument("--layout", choices=("same", "split", "mixed"), default="same",
                        help="journal on the lab volume, on the other disk, or in turn")
    parser.add_argument("--keep-going", type=int, default=0,
                        help="continue past at most N consecutive infrastructure failures")
    parser.add_argument("--exe", default=None, help="mutant guest test executable (negative only)")
    args = parser.parse_args(argv)
    if args.command == "negative" and args.exe is None:
        parser.error("negative requires --exe")
    if args.command != "negative" and args.exe is not None:
        parser.error("--exe is only valid for negative")
    if args.anchor == "launch" and args.command != "negative":
        parser.error("--anchor launch is only valid for negative")
    if args.keep_going < 0:
        parser.error("--keep-going must be nonnegative")
    args.exe = args.exe or GUEST_EXE
    if args.seed is None:
        args.seed = secrets.randbits(32)
    try:
        summary = Campaign(PowerShell(), random.Random(args.seed), time.monotonic, time.sleep, Config(**vars(args))).run()
    except CampaignError as exc:
        print(f"campaign_refused: {exc}", file=sys.stderr)
        return 1
    if args.command == "negative" and args.execute and summary["caught"] == 0:
        print("NOT CAUGHT")
        return 1
    # A kept-going infrastructure failure never exits 0.
    return 1 if summary.get("infrastructure_failures") else 0


if __name__ == "__main__":
    sys.exit(main())
