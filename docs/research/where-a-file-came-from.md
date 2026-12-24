# Can Windows say that a file could be fetched again?

No. It can say, for some files, where they came from. *If it were gone* shows that and nothing more, and only when
asked. Decided 2026-12-23.

## The note beside a downloaded file

A browser writes a small stream, `:Zone.Identifier`, beside the file it saves. Its `HostUrl` is the address the file
came from. Measured in a clean virtual machine (Windows Server 2025, build 26100) with Edge, on NTFS:

| What was done | What is left |
|---|---|
| Saved from an https address | the full address |
| Copied, copied with robocopy, renamed | the same address |
| Edited afterwards | the same address, though the file is no longer what was fetched |
| Made inside a web page and saved | `HostUrl=about:internet`: no address |
| Unpacked from a downloaded zip by Explorer | the path of the local zip, no web address |
| Packed and unpacked by other tools | nothing |
| Fetched with PowerShell or curl | nothing |

So an address is good evidence of one thing: where the file was saved from. It is no evidence that

- the address still answers, or answers without the login it had then;
- it still serves the same file;
- the file is still what was fetched. The note survives editing.

And no address says nothing at all: a file out of a zip has none.

Checking the address would mean a network request, which this product does not make by itself (AGENTS.md, invariant 2).

**What was built.** `gone.web_notes` counts, among the files that are only here, those with such an address, and names the hosts.
The full address can hold private tokens, so it never leaves the reader. The page says "Windows noted a web address when
they were saved" and "Nobody has checked that they are still there, and you may have changed them since". A file with an
address still counts as lost.

## Installer records

Not used. This part is judged from what the records are, not measured.

- The uninstall list names a program, its folder and often its maker's home page. The place it was installed from is
  mostly a temporary folder on the same PC.
- They speak about program folders. The question here is about folders of one's own files, where they say nothing.
- "Installed from a package manager" would be the best case, and even there the old version is often no longer offered.

It is worth another look if people start asking about program folders.
