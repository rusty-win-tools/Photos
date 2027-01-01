<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Photos: Compare similar shots and keep the best photos"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Photos</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Photos/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Photos/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Photos/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Photos/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#workflow">Workflow</a> &middot; <a href="#shortcuts">Shortcuts</a> &middot; <a href="#privacy">Privacy</a> &middot; <a href="#build">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Photos/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Rusty Photos is a local Windows light table for sorting bursts, inspecting focus and keeping the frames you want. It groups similar pictures without moving, renaming or deleting the originals.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Photos/releases/latest/download/Photos-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Photos/releases/latest/download/Photos-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Photos/releases/latest/download/Photos-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Photos/releases/latest/download/Photos-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Photos** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Photos.exe`. Keep `rusty-photos-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Photos.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Photos-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Photos/releases/latest/download/SHA256SUMS.txt) from the same release.

## Workflow

1. Add files, choose a folder or drop a selection onto the window. Turn off **Subfolders** before adding a folder for a shallow scan.
2. Use **Exact only** for identical files, or **Strict**, **Balanced** or **Broad** for visual neighbors. A stack is a set of matches; a solo is a one-photo stack.
3. Click any card to compare. Mark the current photo **Keep** or **Pass**. Undo mistakes or clear a mark. Passing never deletes a file.
4. In **Keepers**, copy verified originals or make numbered JPEG contact sheets. Choose an existing output folder. Existing names get a numbered suffix, never an overwrite.

## Usage

Filter by path, review state, suspected blur or duplicate status. Sort within the table by stack, score, focus or file name. Right-click a card to mark it or pin a reference. In Compare, A is the photo being marked. B defaults to the best other frame in its stack. Click B to review it, or pin A and move through other stacks. Double-click to zoom and drag to pan both images together.

**Pick top scores** marks one keeper in each *completely unmarked* stack, optionally including solos. Review those suggestions before copying. The 100-point rating gives up to 55 points for the square root of Laplacian RMS relative to 32 (at most 960 pixels on the long side), 20 for unclipped luminance, 15 for contrast and 10 for resolution. Focus below 6 is flagged, not rejected. **Activity** explains the score and shows the latest operation's issues.

To resume later, save a review file from **Keepers**. Add the same pictures again and restore that JSON file. Only matching paths and file fingerprints receive the saved marks. Restore is undoable. Copying keepers does not save your review.

## Shortcuts

| Keys | Action |
| --- | --- |
| Ctrl+O / Ctrl+Shift+O | Add files / folder |
| Ctrl+F / Esc | Search the table / clear focused search |
| Left / Right | Previous / next photo in stack order |
| Up / Down | Previous / next stack |
| K / X / U | Keep / pass / clear in Compare |
| P / Z | Toggle pinned reference / zoom |
| Ctrl+Z / Ctrl+B | Undo marks / toggle sidebar |

## Privacy

No account, uploads or network service. Files are read where you choose them; OS-managed cloud folders can still download or sync. Review data and thumbnails stay in memory unless you export. Review JSON includes full paths and BLAKE3 fingerprints. Original copies retain embedded metadata, including location. Contact sheets contain file names. Appearance and the single-instance lock live under `%LOCALAPPDATA%\Rusty\Photos.WinUI`.

## Limitations

Windows x64 or ARM64. JPEG, PNG, BMP, WebP, GIF and TIFF; only the first image of a sequence is reviewed. No RAW or HEIC. Up to 2,000 photos, 80,000 entries per import, 48 levels, 96 MiB per file, 16,384 pixels per dimension, 48 MP and a 256 MiB decoder budget. Large pictures can require substantial RAM. Compare previews use up to 2,400 pixels; reviews composite transparency against white. Sheets use cached thumbnails and may abbreviate names or lack some glyphs. Color management is not a proofing pipeline.

Exact matches use a whole-file digest. Visual matching compares aspect ratio, average color, edges and coarse luminance against a fixed stack anchor. Different crops can be missed, unrelated photos can match, and noise or deliberate softness can mislead scoring. Manual review matters.

## Troubleshooting

Check **Activity** after a partial import or export. Confirm read/write permissions and disk space. Cancel stops between files; completed outputs stay on disk. For a moved or changed source, save your marks, start a new table, re-import and restore; changed paths or bytes will need another decision. Retry failed Compare previews from Activity. Split large folders into smaller batches.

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

From Hub or a shortcut, `Photos.exe --handoff "C:\Example\Shoot"` uses the same import flow as a drop. Open photos or folders together. Startup includes subfolders. For a shallow scan, open Photos first and turn off **Subfolders** before adding a folder. The originals stay in place.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Photos.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyPhotos.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Photos.exe` in the build output. Keep `rusty-photos-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build

Use stable Rust with the MSVC toolchain, Visual Studio C++ build tools and the Windows SDK. Run `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings`. Run `.\release.ps1 -Architecture x64` or `.\release.ps1 -Architecture arm64` with the matching Rust target and MSVC libraries installed. The Rust engine uses the static CRT.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
