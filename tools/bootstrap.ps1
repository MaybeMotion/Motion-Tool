# MotionTool bootstrap: downloads the latest MotionTool.exe from GitHub,
# checks its SHA-256 against the release's SHA256SUMS.txt, and starts it.
#
#   irm https://github.com/MaybeMotion/Motion-Tool/releases/latest/download/bootstrap.ps1 | iex
#
# Start straight into Fresh Install with a profile (a path, gist:<id>, a gist link or an https link):
#   $env:MOTIONTOOL_PROFILE = 'gist:0123abcd'; irm https://github.com/MaybeMotion/Motion-Tool/releases/latest/download/bootstrap.ps1 | iex
#   & ([scriptblock]::Create((irm https://github.com/MaybeMotion/Motion-Tool/releases/latest/download/bootstrap.ps1))) -UseProfile gist:0123abcd
#
# It installs nothing system-wide and needs no admin rights: MotionTool.exe is
# copied to %LOCALAPPDATA%\Programs\MotionTool and asks for admin itself when it starts.
# Nothing in here closes your PowerShell window, even when something fails.

param(
    # A profile to open in Fresh Install. ($Profile is taken: PowerShell uses it for your profile script.)
    [string]$UseProfile = $env:MOTIONTOOL_PROFILE,
    # Where to keep MotionTool.exe.
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\MotionTool'),
    # Download and check only; don't start MotionTool.
    [switch]$NoStart
)

function Install-MotionTool {
    param([string]$UseProfile, [string]$InstallDir, [bool]$NoStart)
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'   # Windows PowerShell 5.1 downloads far slower with the progress bar
    try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12 } catch { }

    $base = 'https://github.com/MaybeMotion/Motion-Tool/releases/latest/download'
    if ($env:MOTIONTOOL_BOOTSTRAP_BASE) { $base = $env:MOTIONTOOL_BOOTSTRAP_BASE.TrimEnd('/', '\') }   # for testing a release before it's published

    Write-Host 'MotionTool: getting the latest release...' -ForegroundColor Cyan
    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('MotionTool-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
    New-Item -ItemType Directory -Force $tmp | Out-Null
    try {
        $get = {
            param($name)
            $out = Join-Path $tmp $name
            if ($base -match '^https://') { Invoke-WebRequest -UseBasicParsing -Uri "$base/$name" -OutFile $out }
            else { Copy-Item (Join-Path $base $name) $out }
            $out
        }
        $sums = Get-Content (& $get 'SHA256SUMS.txt')
        $line = $sums | Where-Object { $_ -match '^([0-9A-Fa-f]{64})\s+\*?MotionTool\.exe$' } | Select-Object -First 1
        if (-not $line) { Write-Host 'The release has no checksum for MotionTool.exe, so it was not downloaded.' -ForegroundColor Red; return }
        $want = ([regex]::Match($line, '^[0-9A-Fa-f]{64}')).Value.ToUpper()

        $target = Join-Path $InstallDir 'MotionTool.exe'
        $same = (Test-Path $target) -and ((Get-FileHash $target -Algorithm SHA256).Hash -eq $want)
        if ($same) {
            Write-Host "Already up to date: $target"
        } else {
            $exe = & $get 'MotionTool.exe'
            $got = (Get-FileHash $exe -Algorithm SHA256).Hash
            if ($got -ne $want) { Write-Host "MotionTool.exe didn't match its checksum (got $got), so it was thrown away. Try again later." -ForegroundColor Red; return }
            $running = Get-Process MotionTool -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $target }
            if ($running) { Write-Host 'MotionTool is open: close it, then run this again to update.' -ForegroundColor Yellow; return }
            New-Item -ItemType Directory -Force $InstallDir | Out-Null
            Move-Item $exe $target -Force
            Unblock-File $target
            Write-Host "Saved and checked: $target ($want)"
        }

        if ($NoStart) { return }
        $argList = @()
        if ($UseProfile) { $argList = @('--profile', ('"' + $UseProfile.Replace('"', '') + '"')) }
        Write-Host $(if ($UseProfile) { "Starting MotionTool with profile $UseProfile..." } else { 'Starting MotionTool...' })
        if ($argList) { Start-Process -FilePath $target -ArgumentList $argList } else { Start-Process -FilePath $target }
    } catch {
        Write-Host "MotionTool bootstrap failed: $($_.Exception.Message)" -ForegroundColor Red
    } finally {
        Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Install-MotionTool -UseProfile $UseProfile -InstallDir $InstallDir -NoStart $NoStart.IsPresent
