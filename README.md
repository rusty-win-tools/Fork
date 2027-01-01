<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Fork: Work in a folder copy and merge the changes you choose"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Fork</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Fork/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Fork/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Fork/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Fork/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#create-and-compare">Create and compare</a> &middot; <a href="#explorer-and-shortcuts">Shortcuts</a> &middot; <a href="#scope-and-privacy">Privacy</a> &middot; <a href="#build">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Fork/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Fork makes an **independent working copy** of a local folder, then compares it with the original and a saved base. It is not a synchronizer. Nothing is merged, discarded or registered with Explorer on startup.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Fork/releases/latest/download/Fork-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Fork/releases/latest/download/Fork-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Fork/releases/latest/download/Fork-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Fork/releases/latest/download/Fork-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Fork** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Fork.exe`. Keep `rusty-fork-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Fork.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Fork-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Fork/releases/latest/download/SHA256SUMS.txt) from the same release.

## Create and compare

1. In **Projects**, choose or drop an existing folder. You can also launch `Fork.exe "original folder" ["new copy folder"]`. The arguments prefill the form; review the locations before clicking **Create full copy**.
2. Choose a **new** folder name in an existing parent. The default is a sibling ending in ` - Fork`. Allow enough free space for all files. Fork copies the files, including hidden files and empty folders, into a fresh staging directory, verifies identities and hashes, then renames it into place without replacing anything. It does not create hardlinks, even when the original contains them.
3. Open the working copy with its folder button, edit in your usual tools, then **Rescan**. Reopen a saved project from **Projects** after restarting. Right-click a project for folder and backup actions.
4. **Changes** compares both sides with the saved per-path base. **Copy changed** means only the copy diverged. **Original changed** means an external change to the original. **Conflict** means both sides diverged differently, including delete/edit and add/add cases. Identical contents are **Same**. File/folder conflicts and case-only renames require manual resolution.
5. Click a row to **Inspect** both sides, including sizes and hashes. Hover over a summary for the base digest. UTF-8 and BOM-marked UTF-16 files have an aligned text preview; binary or oversized files show a hex preview. Right-click a row to copy paths or a line to copy displayed text.

## Review a merge

Choose **Copy → Original** to bring work back, or **Original → Copy** to update the copy. Switching direction clears the selection. Check individual paths, or use **Select incoming** to select visible sending-side changes, **including removals** but excluding conflicts and destination-only edits. A folder checkbox does not recursively select its contents.

**Review** shows the destination, each action, required missing parents, removals and overrides. Hover over a row for before/after digests. Read the whole list, then type `MERGE` or, if overriding destination changes, `OVERRIDE`. The chosen side wins for the entire file. There is no automatic line-level conflict resolution.

- Live Windows change notifications flag stale results when available. Rescanning clears the selection. Both trees, the project record and root identities are rechecked before writing, including a second check after staging. A changed or locked input can stop the operation. Close editors that hold write locks.
- Incoming files are copied and verified before use. Existing destination files are moved by handle to a fresh **`Rusty Fork backup <id>`** beside the destination. Installation never replaces an unexpected existing path. Directory removal requires explicit selection of every child and an empty directory at execution.
- Only a completed merge advances the selected base entries. A batch is **not transactional**: an interruption or error can leave some changes applied. Rescan before continuing. The error identifies the recovery location; **Last backup** opens the most recent successful one.

### Recovery and discard

Backups are never automatically purged. `Review.txt` records the plan, **not** proof of completion. Look under `previous` for prior files by relative path, `folders` for removed empty directories by action number and `staged` for any pending incoming copies. To recover, compare with the live destination, preserve any newer work and copy back only the versions you want. A stopped initial copy may leave a `Rusty Fork pending <id>` folder; inspect it before removing it yourself.

**Discard…** requires a fresh scan and the word `DISCARD`. It retires the project and renames only the verified working copy to **`Rusty Fork discarded <id>`** in the same parent. The original and backups remain untouched. The retained folder is a normal folder you can reopen or rename; discard does **not** recover disk space. There is no permanent-delete command.

## Explorer and shortcuts

The **Explorer** page can optionally add or remove **Create a Rusty Fork…** under `HKCU\Software\Classes\Directory\shell\RustyFork`, with separate typed confirmation. No administrator access is needed. Look under **Show more options** on Windows 11. The command passes the selected folder as a quoted argument. Remove the command before moving the executable. Existing or modified registrations are not overwritten. Only one Fork window runs at once; drop a folder into the open window instead of launching a second instance.

| Keys | Action |
| --- | --- |
| Ctrl+O / F5 | Choose an original / rescan the open project or reload the projects list |
| Ctrl+F / Ctrl+Enter | Filter paths / review selected actions |
| F7 / Shift+F7 | Next / previous changed text block |
| Esc / Ctrl+B | Go back or cancel a dialog / toggle the sidebar |

## Scope and privacy

Use ordinary Unicode file names on local Windows drives. Source, copy and app data must be separate. A destination must not exist. Nested projects, parent traversal, named-stream paths, device and network paths, junctions, symbolic links and other reparse points (including some cloud placeholders) are rejected. The same original can have multiple separate copies. Cross-linked original/copy files are rejected and multiply linked destination files cannot be moved into a backup. Root identity changes block operations; do not move the folders while tracking them.

The base records **names, types, byte counts and BLAKE3 hashes of primary file streams**, not historic contents, ACLs, timestamps or alternate-stream differences. A rename appears as removal plus addition. This is a content workflow, not an archival backup or a defense against another process deliberately tampering with local state. Limits per tree: 100,000 entries, 127 nested folder levels. Text preview: 4 MiB and 100,000 lines per side; hex preview: first 64 KiB. Full files are still hashed.

Records, including paths and digests (`.fork`, or `.retired` after discard), appearance and the session lock live under `%LOCALAPPDATA%\Rusty\Fork.WinUI`. These local records are not encrypted. Backups and retained copies contain real user data. There is no telemetry, upload, background service or automatic merge.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Fork.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyFork.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Fork.exe` in the build output. Keep `rusty-fork-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build

Use stable Rust with MSVC, Visual Studio C++ build tools and the Windows SDK resource compiler. Run `.\release.ps1` for a native release or `cargo test --locked` for tests. Dependencies include the vendored `pulse_ui` (egui/eframe), `rfd`, `blake3`, `similar`, `serde`/`serde_json`, `uuid`, `winreg` and Windows APIs. No other Rusty app is required. Tests use isolated fixtures under the checkout's `target` directory and never change Explorer settings.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
