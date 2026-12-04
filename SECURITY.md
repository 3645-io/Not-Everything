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
changes, moves or deletes a file. Its only network connection is the update check below.

Apart from its updater (below), the app writes only its own index and settings, in its data
folder, `~/Library/Application Support/Not-Everything/` (`Not-Everything Preview` for the
test builds). The `not-everything` command writes nothing but an export file you name with
one of its `-export-*` options, and it replaces that file if it already exists.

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

## Updates

The release app and the Preview app update themselves with Sparkle 2, which the app carries
in `Contents/Frameworks` and loads at launch. Betas have no updater.

- **One request a day.** The app asks its own feed, `https://updates.3645.io/not-everything/appcast.xml`
  (the Preview app: `.../not-everything/preview/appcast.xml`), for a small XML file, once a day
  from the first launch. The request is plain HTTPS. It sends no system profile, no
  identifier and no information about your files; the host sees what any web request shows
  (your address, and Sparkle's user agent with the app's name and version). The switch in
  Settings turns the daily check off.
- **It asks before installing.** An update is never installed silently. Sparkle's standard window
  shows the release notes and installs and relaunches only when you press Install.
- **Two signatures.** The feed carries an EdDSA signature and each update's archive another,
  both made with a key only the project holds; the app holds the public half and checks
  the archive's signature before it unpacks it. Sparkle then also requires the new app to be
  signed with the same Developer ID team as the running one, which is also why Full Disk Access
  carries over. A forged feed or archive is refused.
- **What it writes.** Sparkle keeps the time of its last check in the app's preferences
  (`~/Library/Preferences`, under the app's bundle identifier), downloads the feed and an
  update into the app's caches folder (`~/Library/Caches`), and replaces the app where it
  is when you install an update.
- **No other address.** A shipped app has no setting or option to read another feed (the
  `--update-feed` option exists only in measurement builds). The only host it contacts is
  `updates.3645.io`.

To report a problem with the update mechanism, use the address above.
