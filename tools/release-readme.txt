MotionTool {VERSION}
Set up, tune and clean Windows, part of the Motion suite.
Windows 10 and 11 (x64). It asks for administrator rights as it starts: say
No and the scanning views still work; changes need admin.

GET IT
  Unzip anywhere and run MotionTool.exe (nothing to install), or in PowerShell:
    irm https://github.com/MaybeMotion/Motion-Tool/releases/latest/download/bootstrap.ps1 | iex
  which downloads MotionTool.exe, checks it against SHA256SUMS.txt and starts it.

FRESH INSTALL (a new PC in one go)
  Restore point > runtimes (Visual C++ 2005-2015+, DirectX, .NET 8/9/10,
  WebView2) > your apps through winget > tweaks, power plan, DNS, services >
  a safe clean > summary and restart. It also opens the right graphics driver
  page for NVIDIA, AMD or Intel. "Rehearse" shows everything without changing
  anything.

PROFILES
  Your apps, tweaks and settings in one *.motiontool.toml file. Capture this
  PC's setup, save it to a USB stick (MotionTool finds profiles next to the
  exe and on USB sticks), or paste it into a GitHub gist and load it with the
  gist link. To start straight into a profile:
    MotionTool.exe --profile gist:<id>
    MotionTool.exe --profile E:\gaming.motiontool.toml
    $env:MOTIONTOOL_PROFILE = 'gist:<id>'; irm .../bootstrap.ps1 | iex

UNDO
  Every change is in History with what it changed; undo any entry there.

YOUR DATA
  %APPDATA%\Motion\MotionTool\ holds settings, History, saved profiles and
  the log.

COMMAND LINE
  motiontool-cli.exe does everything from a terminal, e.g.
    motiontool-cli apply --profile gaming.motiontool.toml --dry-run
    motiontool-cli profile capture --name "My PC"
    motiontool-cli gpu
  motiontool-cli --help lists the rest.

motion-app.json describes the app for MotionHub.
