# MotionTool

A Windows 10/11 optimiser, drive cleaner and app installer in one portable exe, part of the Motion suite.
Think Chris Titus Tool + WizTree + a proper uninstaller + Ninite.

**Status: all 7 milestones built** (M7 not yet tried by hand): workspace, themed UI shell, elevation, restore points, history/undo engine, protected paths, safe deletion; App Installer (catalogue, winget + vendor-download fallback, install queue, Apps page with icons, `apps` CLI); tweaks engine (`tweaks.toml`, Optimise page, `tweaks` CLI); Optimise extras (recommended selections, Gaming tab, power plans, DNS with latency test, Windows Update modes, Windows features, fixes, before/after benchmark). 124 apps in the catalogue; Space Explorer (MFT or parallel scan, treemap, folder tree, largest files, suggestions, duplicates, move/recycle/delete); Cleaner (sized cache and temp cleanup, DISM, Windows.old); Uninstaller (sizes, last used, quiet batch uninstalls, leftover scan with .reg backups); Startup & Services (Task Manager-style on/off with undo, impact estimates, curated service advice); Fresh Install wizard (restore point, runtimes, apps, optimise, clean, summary and restart), profiles (`*.motiontool.toml` on USB sticks or gists), GPU driver helper, one-line PowerShell bootstrap, MotionHub manifest and release packaging.

One line on a fresh PC (once a release is published):

```powershell
irm https://github.com/MaybeMotion/Motion-Tool/releases/latest/download/bootstrap.ps1 | iex
```

## Layout

```
MotionTool/
├─ motiontool-core/   all logic, no UI, unit-tested
│  ├─ apps.toml       the app catalogue (built into the exe; every winget id verified)
│  ├─ apps/           catalogue, winget, vendor downloads, detection, install queue
│  ├─ tweaks.toml     the tweak catalogue (built into the exe)
│  ├─ tweaks.rs       tweak loading, validation, presets, live state, apply/undo per tweak
│  ├─ power.rs        power plans: list, add Ultimate / MotionTool Gaming, switch, remove
│  ├─ dns.rs          adapters, DNS providers, raw-UDP latency test
│  ├─ bench.rs        before/after checks (boot log, DPC/ISR, startup, RAM, processes, DNS)
│  ├─ fixes.rs        repairs (Windows Update, network, DISM + SFC, winget) and legacy panels
│  ├─ space/          Space Explorer: tree, mft (raw NTFS reader), walk, treemap, find, dupes, actions
│  ├─ cleaner.rs      cleaner rules, scan, clean (temp, update, browser, GPU, app and dev caches, Windows.old, DISM)
│  ├─ uninstall/      installed-app list (mod.rs), uninstaller plans and runs (run.rs), leftover scan and removal (leftovers.rs)
│  ├─ services.toml   curated service recommendations (built into the exe)
│  ├─ startup.rs      startup apps (Run keys, Startup folders, tasks), StartupApproved on/off, services advice
│  ├─ profile.rs      profiles: TOML format, checks, capture this PC, files / USB sticks / gists
│  ├─ fresh.rs        Fresh Install: runtimes, prepare (what's on this PC), plan, run the steps, report
│  ├─ desktop/        desktop icons: read and place through the shell (win.rs), sort modes, grid plans, colour, snapshots, saved layouts
│  ├─ gpu.rs          graphics cards, driver versions, the maker's driver page
│  ├─ shellicon.rs, procs.rs   program icons as RGBA; running processes
│  ├─ history.rs      apply/undo engine: records the original value before every change
│  ├─ system/         registry, services, tasks and other settings (knob.rs: powercfg, bcdedit, DISM features, DNS) behind a trait (real Windows, or in-memory for tests)
│  ├─ restore.rs      System Restore points (create, list, turn on protection)
│  ├─ safety.rs       paths that can never be touched
│  ├─ delete.rs       preview, then Recycle Bin (default) or permanent delete
│  ├─ elevation.rs    admin check and elevated relaunch
│  ├─ task.rs         background jobs with progress and cancel
│  ├─ meta.rs         risk level / reversible / lowers security / evidence, on every item
│  └─ settings.rs, cmd.rs, paths.rs, format.rs, logging.rs
├─ motiontool-ui/     MotionTool.exe (egui + the suite's MotionShared look)
│  ├─ src/pages/      one file per page (desktop.rs: the Desktop page and its live preview)
│  ├─ assets/icons/   96 px app icons, built into the exe
│  └─ examples/icon_png.rs   exports the app icon as a PNG (for MotionHub)
├─ motiontool-cli/    motiontool-cli.exe
├─ motion-app.json    describes MotionTool for MotionHub (version must match Cargo.toml: tested)
└─ tools/
   ├─ bootstrap.ps1   the one-line installer: download, check SHA-256, start
   ├─ package.ps1     tests, release build, dist\ with zip, checksums and catalogue entry
   └─ release-readme.txt
```

Builds need `Dev\Motion\MotionShared` beside this folder (the shared `motion-theme` and `motion-ui` crates), like every Motion app.

## Build and run

```powershell
cd $HOME\Desktop\MotionTool
cargo test --workspace
cargo build --release --workspace
.\target\release\MotionTool.exe
```

The CLI:

```powershell
.\target\release\motiontool-cli.exe status
.\target\release\motiontool-cli.exe selftest
.\target\release\motiontool-cli.exe history -v
.\target\release\motiontool-cli.exe undo --all --dry-run
.\target\release\motiontool-cli.exe check-path C:\Windows\System32 $env:USERPROFILE\Downloads\setup.exe
.\target\release\motiontool-cli.exe restore-point list
.\target\release\motiontool-cli.exe apps list
.\target\release\motiontool-cli.exe apps detect
.\target\release\motiontool-cli.exe apps verify
.\target\release\motiontool-cli.exe apps install --bundle louis-essentials --dry-run
.\target\release\motiontool-cli.exe apps install vlc git --yes
.\target\release\motiontool-cli.exe apps upgrade --yes
.\target\release\motiontool-cli.exe tweaks list
.\target\release\motiontool-cli.exe tweaks show telemetry
.\target\release\motiontool-cli.exe tweaks apply --group essential --dry-run
.\target\release\motiontool-cli.exe tweaks apply file-extensions hidden-files --yes
.\target\release\motiontool-cli.exe tweaks undo file-extensions --yes
.\target\release\motiontool-cli.exe tweaks restart-explorer
.\target\release\motiontool-cli.exe tweaks presets
.\target\release\motiontool-cli.exe tweaks apply --preset max-fps --dry-run
.\target\release\motiontool-cli.exe power list
.\target\release\motiontool-cli.exe power add-gaming
.\target\release\motiontool-cli.exe power use gaming --yes
.\target\release\motiontool-cli.exe dns adapters
.\target\release\motiontool-cli.exe dns test
.\target\release\motiontool-cli.exe dns set cloudflare --adapter Ethernet --yes
.\target\release\motiontool-cli.exe updates security --yes
.\target\release\motiontool-cli.exe fix
.\target\release\motiontool-cli.exe fix network --dry-run
.\target\release\motiontool-cli.exe desktop list --positions
.\target\release\motiontool-cli.exe desktop arrange --by colour --gaps --dry-run
.\target\release\motiontool-cli.exe desktop snapshot Work
.\target\release\motiontool-cli.exe desktop restore Work
.\target\release\motiontool-cli.exe bench run --label Before
.\target\release\motiontool-cli.exe bench compare 1 2
.\target\release\motiontool-cli.exe space drives
.\target\release\motiontool-cli.exe space scan C:\
.\target\release\motiontool-cli.exe space dupes $env:USERPROFILE\Desktop --min-mb 10
.\target\release\motiontool-cli.exe space move D:\Old\big.iso --to E:\Archive --dry-run
.\target\release\motiontool-cli.exe clean scan
.\target\release\motiontool-cli.exe clean run --recommended --dry-run
.\target\release\motiontool-cli.exe clean run user-temp thumbnails --yes
.\target\release\motiontool-cli.exe clean analyse-dism
.\target\release\motiontool-cli.exe uninstall list --sort used --top 20
.\target\release\motiontool-cli.exe uninstall plan "7-Zip"
.\target\release\motiontool-cli.exe uninstall run "7-Zip" --dry-run
.\target\release\motiontool-cli.exe uninstall leftovers "7-Zip"
.\target\release\motiontool-cli.exe startup list
.\target\release\motiontool-cli.exe startup disable com.blitz.app --dry-run
.\target\release\motiontool-cli.exe services list
.\target\release\motiontool-cli.exe services apply --dry-run
.\target\release\motiontool-cli.exe gpu
.\target\release\motiontool-cli.exe profile list
.\target\release\motiontool-cli.exe profile new max-fps --out gaming.motiontool.toml
.\target\release\motiontool-cli.exe profile capture --name "My PC"
.\target\release\motiontool-cli.exe profile show gist:0123456789abcdef
.\target\release\motiontool-cli.exe apply --profile gaming.motiontool.toml --dry-run
.\target\release\motiontool-cli.exe apply --profile gaming.motiontool.toml --yes
```

App options: `--no-elevate` (run read-only, no UAC prompt), `--page history` (open on a page), `--profile <path | gist:<id> | link>` (open Fresh Install with that profile), `--version`.

Release packaging (builds and tests, then fills `dist\`; uploads nothing):

```powershell
.\tools\package.ps1
```

Screenshots of every page, off-screen, with test data (never touches your settings):

```powershell
cargo build -p motiontool-ui --features testhook
$env:MOTIONTOOL_TEST_OFFSCREEN = "1"; $env:MOTIONTOOL_DATA_DIR = "$PWD\target\uitest"; $env:MOTIONTOOL_TEST_SHOTS = "$PWD\target\shots"; $env:MOTIONTOOL_TEST_THEME = "midnight"
.\target\debug\MotionTool.exe
```

`$env:MOTIONTOOL_TEST_ONLY = "m7"` takes only the Fresh Install shots. Build testhook copies with `--target-dir target\hook` so a MotionTool.exe you have open doesn't block the build.

## Design notes

**UI framework.** egui/eframe 0.37 with the glow backend and the suite's `MotionShared` crates, the same as MotionHub, MotionMonitor and MotionHabits, so the themes, accent colours, Mica, fonts and `suite.toml` sharing all match. egui redraws immediately from state, so every animation (page fades, the sliding sidebar highlight, dialog scale-in, toasts, skeleton shimmer, theme crossfade) is a few lines and stays smooth. It also stays light: one static 8 MB exe with no runtime to install (good for a fresh Windows), window in about 0.1 s, 0% CPU when idle, about 77 MB RAM, most of it the GPU driver. WebView-based options (Tauri) would need WebView2 and several times the memory. glow is used rather than wgpu because wgpu costs about 280 MB idle.

**Elevation.** The manifest says `asInvoker`, and MotionTool shows the UAC prompt itself as it starts (Settings › "Ask for admin at start"). With `requireAdministrator`, saying No would stop the app opening at all, and the scanning views are meant to work without admin. Without admin a banner offers "Restart as admin", which relaunches elevated on the same page.

**History and undo.** Every change goes through `Engine::apply`:
1. Read and record what's there now: the old value, or that there was none, plus which registry keys had to be created.
2. Save that to `history.toml` *before* changing anything, so a crash mid-apply still leaves an undoable "Interrupted" entry.
3. Apply each step. If one fails, put back the steps already done and record nothing.

Undo goes newest first, and removes registry keys MotionTool created once they're empty. It refuses to undo an older entry under a newer one that changed the same setting (that would silently wipe the newer change) unless both are selected. If something else changed a value since, undo says so and still puts the original back. Dry run gives the same before → after diff and changes nothing.

**Restore points** are made through WMI `SystemRestore.CreateRestorePoint`, which returns language-independent codes, so "System Protection is off" is recognised and offered a fix. Windows' 24-hour limit is lifted just for the call and put back exactly as it was.

**Protected paths** (`safety.rs`) are checked when a deletion is planned and again right before each delete:
- **Never touched:** drive roots; the Windows folder, including System32, SysWOW64 and WinSxS. The only exceptions are a few caches the cleaner empties: Temp, `SoftwareDistribution\Download`, Minidump, LiveKernelReports, the Delivery Optimisation cache and `MEMORY.DMP`. Also never touched: boot and recovery folders, and pagefile, hiberfil and swapfile.
- **The folder itself is kept, its contents can be cleaned:** Program Files, ProgramData, Users, your profile, AppData, OneDrive.
- **Only files you pick yourself:** Documents, Desktop, Pictures, Videos and Music, found via the shell, so OneDrive redirection is covered. Folders there can't be deleted at all.

Paths are compared after resolving `..`, by whole components, case-insensitively, and also after following links, so a junction pointing into System32 is caught. Deletion removes a link, never what it points at. It skips files in use and keeps going, and reports exactly what was freed. The Recycle Bin is the default; Windows asks before permanently deleting anything too big for the bin.

**App Installer.** `apps.toml` lists each app with a name, category, description, open-source flag, and either a winget id or an official download (`url`, the `domains` it and every redirect must stay on, and a `signer` and/or `sha256`, plus `silent_args`). Apps with neither are marked `needs_url` with a note saying why, and can't be ticked. Your own entries go in `%APPDATA%\Motion\MotionTool\custom-apps.toml` (the Apps page writes it; a winget id must pass `winget show` before it's saved).
- **winget first**, always `--exact --source winget`. If winget is missing on a fresh Windows, MotionTool registers App Installer, or installs the latest release from Microsoft's GitHub after checking it's signed by Microsoft.
- **Vendor downloads** are HTTPS only. Redirects are followed by hand, so every hop is checked against the allowed domains. The file is hashed while it downloads and its Authenticode signer is checked by Windows. Nothing runs unless that passes.
- **Queue:** up to 3 vendor downloads at once in the background. Installs run one at a time (installers clash otherwise), each taking the first ready app in list order. winget downloads as part of each install, so winget apps download and install in turn, with winget's own progress shown per app.
- **Detection:** `winget export` (ids and versions) plus the "Apps & features" names in the registry, for apps installed some other way. Updates come from `winget upgrade`.
- Installed apps are skipped on Install. Uninstall here is winget-only (the Uninstaller page runs each app's own uninstaller) and offers a restore point for batches. Dry run walks the whole queue without touching anything.

**App icons** are 96 px PNGs in `motiontool-ui/assets/icons/<app id>.png`, taken from each project's own repo, the homarr dashboard-icons set or the vendor's site icon. `build.rs` bundles them into the exe and they're decoded only when first shown. Apps without one, and your own entries, get a monogram tile.

**Tweaks.** `tweaks.toml` lists each tweak with its group, category, description, risk, evidence, whether it lowers security, when it takes effect (now, after Explorer restarts, sign-out or restart), an optional minimum Windows build, and its steps: registry values (DWORD, string or delete; paths may use `{interface}` for every network interface with an address, or `{gpu}` for display adapters), service start types, scheduled tasks on/off, hibernation, power-plan settings (`power` + `value`, on the active plan), boot options (`bcd`) and optional Windows features (`feature`). Tweaks with the same `choice` are alternatives: ticking one unticks the others, and they may share settings. The catalogue is checked when it loads: ids unique, every tweak has steps, anything that lowers security must be in Advanced, and no two tweaks may change the same setting.
- **State is read live from the PC**: Applied, Not applied, Partly (n of m), or Not on this PC. Services and tasks that don't exist on this edition of Windows are skipped, not counted.
- **Each tweak is its own History entry** (`tweak:<id>`), so any one can be undone on its own from the Optimise page, History or the CLI. Before applying, the dialog lists every setting that will change with its current and new value; a restore point is offered when admin rights are needed.
- **Groups:** Essential (privacy and clutter, safe on any PC), Advanced (real trade-offs, including Memory Integrity, which lowers security and is badged so), Gaming (latency and frame-time settings, each with its evidence level), Preferences (look and feel), plus Updates and Features, shown in their own sections.
- **Recommended selections** (`[[preset]]` in `tweaks.toml`): Standard, Minimal, Advanced and Max FPS replace the ticks with their list (skipping tweaks not on this PC), so every item is reviewed before Apply. Max FPS leaves out tweaks with weak or mixed evidence. "Select installed tweaks" ticks what's applied now.
- **Power plans:** MotionTool adds plans with fixed GUIDs, so it only ever removes its own, and never the active one. Switching plan is a History entry.
- **DNS** changes IPv4 servers per adapter through History (undo restores the old servers, or automatic). The latency test sends a few A queries straight to each provider and only recommends one that answered at least 75% of them.
- **Windows Update modes:** Default, Security only (deferrals plus no auto-restart while signed in) and Off (big warning; lowers security). Going back to Default undoes what MotionTool set rather than guessing.
- **Fixes** are one-off repairs, not undoable: a restore point is offered first, and the Windows Update reset renames its folders to `.old-<time>` instead of deleting them.
- **Benchmark:** boot time from the Diagnostics-Performance log (needs admin), DPC/ISR share of CPU over 5 s, enabled startup apps, RAM in use, process count and DNS latency, saved in `benchmarks.toml` for before/after comparison.
- Taskbar and File Explorer tweaks offer an Explorer restart afterwards; sign-out and restart tweaks say so.

**Space Explorer.**
- **Scanning only reads.** As admin, an NTFS drive is read straight from its Master File Table (the volume is opened read-only, records parsed in parallel): seconds for a whole drive, exact sizes, and hard links counted once. Without admin, or for a folder, or if anything in the MFT looks wrong, folders are walked in parallel with `FindFirstFileExW` (large fetch); junctions and symlinks are listed but never followed. The tree says which method was used and notes what the walk can't see.
- **The tree** is one flat array with names in a single string arena and children as sorted index ranges, so 1.3 million entries take about 150 MB at peak. Sizes are both logical and on disk (compressed, sparse and OneDrive cloud-only files take less on disk; the views sort by on-disk size).
- **Views:** a squarified treemap (soft cushion shading, folders open in place, click to zoom with an animated transition, right-click to select), a sortable folder tree, the 100 largest files with type/size/age/name filters, suggestions, and duplicates. Everything picked lands in one selection with a floating bar: Show in Explorer, Move to…, Recycle, and Delete (only when permanent delete is allowed in Settings).
- **Suggestions:** old installers in Downloads, disk images and VM disks, videos over 1 GB, Rust `target` folders and `node_modules` untouched for 30 days, plus hiberfil.sys, pagefile.sys and swapfile.sys explained and linked to their settings (they're protected and never deleted).
- **Duplicates:** same size, then first and last 64 KB, then a full BLAKE3 hash in parallel; hard links and cloud-only files are never counted. Keep-one rules (newest, oldest, shortest path, a chosen folder) select the extra copies for review.
- **Removing** goes through the same guard and preview as everything else: the dialog lists every item with its size, protected ones are shown and left alone, and the tree updates in place afterwards. Moving never overwrites, and moving across drives copies then removes the original.

**Cleaner.** Every item is scanned in parallel first and shows its size, file count and biggest entries before anything is cleaned. Items are grouped as Windows, Browsers, GPU shaders, Apps, Developer and Advanced, each with a risk badge, a "needs admin" badge and a note where it matters.
- **What it covers:** your Temp and the Windows Temp folder (anything changed in the last 24 hours is kept), Windows Update downloads, Delivery Optimisation, crash dumps and error reports, the thumbnail cache, the Recycle Bin, Windows.old, browser caches (Chrome, Edge, Brave, Vivaldi, Firefox, Zen), GPU shader caches (NVIDIA, AMD, Intel, DirectX, Steam), Steam, Epic, Discord and Spotify caches, npm, Yarn, pip and Cargo caches, Rust `target` folders untouched for 30 days, and DISM component cleanup.
- **"Recommended" ticks only the always-safe caches.** Left for you to choose: browser cookies and history (they sign you out and forget sites), the Recycle Bin, shader caches (games recompile them, with stutter at first), Spotify (it may hold downloaded songs), developer caches, Windows.old (no way back to your previous Windows) and DISM (old updates can no longer be uninstalled; "Analyse" asks DISM first what it would free).
- **Apps that are running are skipped:** browser and launcher caches say "Close Brave first" instead of half-cleaning a cache in use.
- **Caches are deleted permanently**, not sent to the Recycle Bin, since the point is to free the space and everything here is rebuilt. Every path still goes through the protected-path guard twice, files in use are skipped, and the summary shows exactly what was freed ("Freed 4.6 GB").

**Uninstaller.**
- **The list** comes from the three Uninstall keys (HKLM, WOW6432Node, HKCU), plus Store apps (`Get-AppxPackage`, named via `Get-StartApps`) and winget ids from `winget list`. System components, updates and child entries are hidden.
- **Sizes are measured** from the install folder in parallel, not taken from the often-wrong registry figure (a `~` marks an estimate). Folders inside another app's folder aren't counted twice, so Steam doesn't include its games.
- **"Last used"** comes from Windows' Prefetch records, which need admin to read. Sort by size, last used, newest or name; filter desktop or Store.
- **Uninstalling** runs the app's own uninstaller. Batches run quietly where the installer allows it: `msiexec /x {GUID} /qn` for Windows Installer, the app's own QuietUninstallString, `/VERYSILENT` for Inno Setup, `/S` for NSIS. Anything else opens normally ("Show each uninstaller" forces that for every app). Store apps use `Remove-AppxPackage`. A restore point is offered first. An app counts as removed only once it has left Apps & features.
- **Leftovers** are looked for afterwards: the install folder, folders named after the app or publisher in Program Files, AppData and ProgramData, shortcuts pointing into its folder, Start-menu folders, its `Software` registry keys and a stale Apps & features entry. Each shows its size and why it was found. AppData folders and your own (HKCU) keys aren't ticked by default, since they may hold settings or saves. Files go to the **Recycle Bin**. Registry keys are exported to a `.reg` backup in MotionTool's data folder before they're deleted.

**Startup & Services.**
- **Startup apps** from the Run keys (yours and the machine's, 64- and 32-bit), both Startup folders and scheduled tasks that run at log-on or boot (Microsoft's own tasks are left out). Each has its icon, publisher, command line and an impact estimate from how much its program's folder holds (Low under 15 MB, Medium under 120 MB, High above). It's an estimate, so the page points to the before/after benchmark for the real cost.
- **On/off works like Task Manager:** the entry stays where it is and Windows' `StartupApproved` value says whether to skip it, so the app's own settings aren't touched. Tasks are enabled or disabled. Every change is a History entry that can be undone. Entries whose program is gone can be removed (also undoable).
- **Services** (`services.toml`): 35 curated services, each with what it does, a Keep/Manual/Disabled recommendation and a risk level. Only the ones that differ from the advice can be ticked, and applying goes through History.

**Fresh Install.** One page takes a new PC from bare Windows to set up: pick a profile (found next to the exe or on a USB stick, saved, loaded from a gist or link, captured from this PC, or a starter), review the plan, then Run or Rehearse (a dry run of every step).
- **Prepare first, then plan:** before showing anything, MotionTool reads what's on this PC (installed apps and runtimes, applied tweaks, the power plan, DNS, services, graphics drivers, winget). The plan then skips what's already there, and says so ("already installed", "already set"), so running a profile twice does nothing the second time.
- **Steps, in order:** a restore point (if that fails, nothing else runs); runtimes (every Visual C++ Redistributable 2005–2015+ in x64 and x86, DirectX End-User Runtime, .NET Desktop 8/9/10, WebView2), each detected first and installed through winget; the profile's apps through the normal install queue; the optimisation (tweaks, each its own History entry, power plan, DNS on connected physical adapters, services as one entry); a clean (Recommended unless the profile lists items); a summary with a restart offer (15-second `shutdown /r`, cancellable).
- **Every step can be switched off,** and every app and setting unticked, before running. Unticking a preset's tweak expands the preset, so the saved profile says exactly what was chosen.
- **Graphics drivers** are never downloaded by MotionTool: it shows each card with its driver version (NVIDIA's converted to the familiar 621.24 form), flags "Microsoft Basic Display Adapter" as no driver, and opens the maker's official page (NVIDIA app, AMD drivers, Intel Driver & Support Assistant).

**Profiles** are plain TOML (`*.motiontool.toml`, at most 512 KB): `name`, `description`, `[steps]`, `[runtimes] skip`, `[apps] install` (catalogue ids) and `[[apps.custom]]` (winget ids only: a profile can't carry a download link), `[optimise] preset / tweaks / power / dns / updates / services`, `[clean] items`, `[look] theme / accent`. Unknown ids aren't errors: the review lists them as skipped. "Copy for a gist" puts the TOML on the clipboard and opens gist.github.com. Loading accepts a path, `gist:<id>`, a gist link, a bare gist id or any https link; gists are read through the GitHub API, picking the `.motiontool.toml` file.

**Bootstrap.** `tools/bootstrap.ps1` (TLS 1.2, works in Windows PowerShell 5.1) downloads `MotionTool.exe` and `SHA256SUMS.txt` from the latest GitHub release, refuses a file whose hash doesn't match, unblocks it, keeps it in `%LOCALAPPDATA%\Programs\MotionTool`, and starts it. No admin needed: MotionTool asks itself. It never calls `exit`, so a failure can't close the PowerShell window it was pasted into. A profile comes from `$env:MOTIONTOOL_PROFILE` or `-UseProfile` (the scriptblock form: `& ([scriptblock]::Create((irm <url>))) -UseProfile gist:<id>`); `$Profile` would clash with PowerShell's own variable.

**MotionHub.** `motion-app.json` follows the suite's schema 1 (id `motion-tool`, executable, single instance, process names, settings folder). `tools/package.ps1` turns it into `dist\catalogue-entry.json` with the zip's size and SHA-256, ready to add to the Motion catalogue, and the release gets the zip, `MotionTool.exe`, `bootstrap.ps1` and `SHA256SUMS.txt`.

**Build outputs in personal folders.** Rust `target` folders next to a `Cargo.toml`, and `node_modules` next to a `package.json`, may be removed even inside Documents or Desktop. They're rebuilt by `cargo build` / `npm install`. Everything else there stays "files you pick yourself only".

**Desktop.** Arranges the icons on the Windows desktop and nothing else: no file is moved, renamed or deleted, and it needs no admin.
- **Reading:** goes through the shell itself (`IShellWindows::FindWindowSW(SWC_DESKTOP)` → `IShellBrowser` → `IFolderView2`), so it sees exactly what Explorer shows, including the Public desktop. Positions are in the desktop list view's own coordinates (per-monitor DPI aware), and the grid (spacing, first cell, the primary monitor's work area without the taskbar or MotionBar) is worked out from them.
- **Sorting:**
  - A–Z is natural (`Track 9` before `Track 10`), ignores case and `.lnk`.
  - Colour takes each icon's dominant hue from a 48 px shell image, ignoring transparent and grey pixels. It runs on rayon and is cached by path + modified time, so a re-sort is instant. Grey icons go last.
  - Type groups apps, folders, files by extension, then web links.
  - Date and Size sort newest or biggest first. Size applies to files only; folders and shortcuts follow, A–Z.
  - Custom is the order you drag in the preview.
- **Layout:** columns or rows, from the top-left or top-right corner, an optional gap between groups, and right-click to pin an icon to its cell.
- **Recycle Bin:** always goes top right after every arrangement and restore (Settings toggle, on by default).
- **Other screens:** only the primary monitor is arranged. Icons on other screens stay put unless you choose to bring them over.
- **Applying:**
  - turns "Auto arrange icons" off, or Windows would pile the icons back on the left
  - keeps "Align to grid" on
  - moves everything in one `SelectAndPositionItems` batch
  - records the old layout and flags as one History entry (`desktop:layout`), so Undo puts every icon back; an older entry can't be undone over a newer one
- **Saved layouts** live in `desktop_layouts.toml`. Restoring skips icons that are gone and puts new ones in free cells.
- **Hiding:** "Hide desktop icons" and "Show Recycle Bin" are ordinary History settings.
- **Reading again:** the desktop is read on each visit and with Refresh; there are no watchers or polling.

**Closing.** The X closes MotionTool completely: no tray icon, nothing left running. Background jobs belong to the window and end with it.

## Known differences from the brief

- The CLI is `motiontool-cli.exe`, not `motiontool.exe`. Windows file names ignore case, so `motiontool.exe` and `MotionTool.exe` would be the same file in the same folder.
- The manifest uses `asInvoker`, with the app asking for admin itself (see Elevation above).
- The brief's `motiontune apply --profile gaming.toml` is `motiontool-cli apply --profile gaming.motiontool.toml`.
- The GPU helper opens the official driver page rather than downloading drivers itself.
