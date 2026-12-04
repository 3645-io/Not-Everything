# Security

## Reporting a problem

Please report security problems privately to **ne@3645.io**, not in a public issue. Say
which version you use (the app's About box or `not-everything -version`), what you found,
and how to reproduce it.

## Supported versions

Fixes go into the latest release. Release candidates (the Not-Everything Preview app) are
test builds and are replaced by the next one. Beta builds are never published.

## What the app does and doesn't do

Not-Everything is read-only: it indexes file names and metadata on local disks and never
changes, moves or deletes a file. It makes no network connections.

The app writes only its own index and settings, in its data folder,
`~/Library/Application Support/Not-Everything/` (`Not-Everything Preview` for the test
builds). The `not-everything` command writes nothing but an export file you name with one of
its `-export-*` options, and it replaces that file if it already exists.

Once you grant Full Disk Access, the index holds the names of files in the folders macOS
protects, such as Desktop, Documents, Downloads and Mail. The app therefore creates its data
folder and the files in it readable only by your user account.

Network folders are the one exception to local disks, and they are opt-in: the app indexes a
folder on a share only after you add it on the Network tab in Settings, only with Full Disk
Access, and only while macOS has the share mounted. It lists the share's folders when you add
one and at each rescan you schedule or ask for, through the connection macOS made when it
mounted the share; it opens no connection of its own for them. It never opens, reads or
downloads a file there, never mounts a share and never asks for or keeps a password.

Releases and release candidates are signed with a Developer ID and notarized by Apple;
`SHA256SUMS.txt` on each lists the files' checksums.
