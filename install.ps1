<#
Saengharness installer wizard (PowerShell 7 or Windows PowerShell 5.1). Double-click
install.cmd (pwsh when installed, else powershell), or:
  pwsh -NoProfile -ExecutionPolicy Bypass -File install.ps1 [-Dir <path>]
    [-Config <file> | -New] [-ReplaceConfig] [-Channel <id>] [-Owner <id>] [-Backend <key>]
    [-NoAutostart] [-AddPath] [-NoStart] [-DryRun] [-NonInteractive] [-StateFile <file>]
    [-LogFile <file>]
Steps: saved answers, prerequisites (missing Git / Rust / VS Build Tools / Node: one confirm, then
winget installs them), folder, config, token, channel, autostart, PATH, summary, install.
A successful install saves its answers (never the token) to -StateFile (default
%LOCALAPPDATA%\Saengharness\install-last.json); the next run offers 1) use them 2) start over
(-NonInteractive uses them), a run with none 1) defaults 2) choose each step; no key in 5 s takes
1 and asks nothing more. A parameter given skips its step; -NonInteractive takes defaults
for the rest (an installed config.toml is
kept unless -ReplaceConfig or the saved answers name a config file or new; the old one is backed up). Relaunches itself elevated
(UAC) unless -NoStart or -DryRun (the exe needs admin to start). Token for -New comes from env
SAENGHARNESS_INSTALL_TOKEN or a hidden prompt; never printed. The work is `cargo xtask install`
(docs/dev-scripts.md#install); target\ stays, so the next install builds only what changed
(saengharness-clean.cmd frees the disk by hand). Exit: 0 installed or cancelled; 1 on any failure (one line).
Debug log: every run appends to -LogFile (default %LOCALAPPDATA%\Saengharness\logs\
install-<yyyyMMdd-HHmmss>.log, newest 20 kept; the UAC copy writes the same file): each console
line, typed answers (token never), decisions, the xtask command and output, exit code.
#>
[CmdletBinding()]
param(
    [string]$Dir,
    [string]$Config,
    [switch]$New,
    [switch]$ReplaceConfig,
    [string]$Channel,
    [string]$Owner,
    [string]$Backend,
    [switch]$NoAutostart,
    [switch]$AddPath,
    [switch]$NoStart,
    [switch]$DryRun,
    [switch]$NonInteractive,
    [string]$StateFile = (Join-Path $env:LOCALAPPDATA 'Saengharness\install-last.json'),
    [string]$LogFile = (Join-Path $env:LOCALAPPDATA ('Saengharness\logs\install-{0:yyyyMMdd-HHmmss}.log' -f (Get-Date)))
)

$ErrorActionPreference = 'Stop'
# Backend keys (Anvil spec, owner 2026-11-05: `harness` -> `anvil`, `gemini` -> `agy`).
$Backends = @('anvil', 'claude', 'agy')

# `<time> <LEVEL> <text>` appended to $LogFile; logging never breaks the install.
function Write-Log([string]$Level, [string]$Text) {
    try {
        $parent = Split-Path -Parent $LogFile
        if ($parent -and -not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
        Add-Content -LiteralPath $LogFile -Value ('{0:yyyy-MM-dd HH:mm:ss.fff} {1} {2}' -f (Get-Date), $Level, $Text) -Encoding UTF8
    } catch { }
}
function Write-Info([string]$Text) { Write-Host "-> $Text" -ForegroundColor Cyan; Write-Log INFO $Text }
function Write-Ok([string]$Text) { Write-Host "[OK] $Text" -ForegroundColor Green; Write-Log OK $Text }
function Write-Warn([string]$Text) { Write-Host "[!] $Text" -ForegroundColor Yellow; Write-Log WARN $Text }
function Write-Fail([string]$Text) { Write-Host "[X] $Text" -ForegroundColor Red; Write-Log ERROR $Text }

# Keeps the newest $Keep install-*.log next to $LogFile.
function Remove-OldLogs([int]$Keep = 20) {
    try {
        Get-ChildItem -LiteralPath (Split-Path -Parent $LogFile) -Filter 'install-*.log' -File |
            Sort-Object LastWriteTime -Descending | Select-Object -Skip $Keep | Remove-Item -Force
    } catch { Write-Log WARN "log prune failed: $($_.Exception.Message)" }
}

# 1-based choice from typed text; empty = $Default; 0 = invalid.
function ConvertTo-Choice([string]$Text, [int]$Count, [int]$Default) {
    $Text = "$Text".Trim()
    if ($Text -eq '') { return $Default }
    $n = 0
    if ([int]::TryParse($Text, [ref]$n) -and $n -ge 1 -and $n -le $Count) { return $n }
    return 0
}

function Test-Digits([string]$Text) { return "$Text".Trim() -match '^\d+$' }

# PATH value with $Entry appended; unchanged when already there (case and trailing \ ignored).
function Add-PathEntry([string]$Current, [string]$Entry) {
    $norm = { param($p) $p.Trim().TrimEnd('\').ToLowerInvariant() }
    $parts = @("$Current".Split(';') | Where-Object { $_.Trim() -ne '' })
    foreach ($p in $parts) { if ((& $norm $p) -eq (& $norm $Entry)) { return $Current } }
    return (@($parts) + $Entry) -join ';'
}

# Top-level `KEY = "value"` (before the first [section]): the value, '' when blank, $null when absent.
function Get-TopKey([string]$Text, [string]$Key) {
    foreach ($line in "$Text" -split "`r?`n") {
        if ($line -match '^\s*\[') { break }
        if ($line -match ('^\s*' + [regex]::Escape($Key) + '\s*=\s*"([^"]*)"')) { return $Matches[1] }
    }
    return $null
}

# Channel id the bot would read from $File.
function Get-Channel([string]$File) {
    if (-not $File -or -not (Test-Path -LiteralPath $File -PathType Leaf)) { return '' }
    $v = Get-TopKey (Get-Content -Raw -LiteralPath $File) 'DISCORD_CHANNEL_ID'
    if ($null -eq $v) { return '' } else { return $v }
}

# Answers saved by the last successful install; $null when none or unreadable. Never the token.
function Read-Saved([string]$File) {
    if (-not (Test-Path -LiteralPath $File -PathType Leaf)) { return $null }
    try { return (Get-Content -Raw -LiteralPath $File | ConvertFrom-Json) }
    catch { Write-Warn "ignoring unreadable saved answers $File"; return $null }
}

function Save-Answers([string]$File, $Answers) {
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $File) | Out-Null
    $Answers | ConvertTo-Json | Set-Content -LiteralPath $File -Encoding UTF8
}

function Read-Choice([string]$Title, [string[]]$Options, [int]$Default = 1) {
    Write-Host ''
    Write-Host $Title -ForegroundColor White
    for ($i = 0; $i -lt $Options.Count; $i++) { Write-Host ("  {0}) {1}" -f ($i + 1), $Options[$i]) }
    while ($true) {
        $n = ConvertTo-Choice (Read-Host "Choose 1-$($Options.Count) [Enter = $Default]") $Options.Count $Default
        if ($n -gt 0) { Write-Log DEBUG "answer: $Title = $n ($($Options[$n - 1]))"; return $n }
        Write-Warn "type a number 1-$($Options.Count)"
    }
}

# One key within $Seconds: its character, '' for Enter, $null on timeout or with no real console
# (redirected stdin: KeyAvailable throws). Prints a countdown on one line.
function Read-KeyWithin([string]$Prompt, [int]$Seconds) {
    $end = (Get-Date).AddSeconds($Seconds)
    try {
        while ($true) {
            $left = [math]::Ceiling(($end - (Get-Date)).TotalSeconds)
            if ($left -le 0) { Write-Host ''; return $null }
            Write-Host ("`r$Prompt [auto in {0} s] " -f $left) -NoNewline
            if ([Console]::KeyAvailable) {
                $k = [Console]::ReadKey($true)
                Write-Host ''
                if ($k.Key -eq 'Enter') { return '' } else { return "$($k.KeyChar)" }
            }
            Start-Sleep -Milliseconds 100
        }
    } catch { Write-Host ''; return $null }
}

# Read-Choice that answers itself: 0 when no key came within $Seconds; a wrong key restarts the wait.
function Read-TimedChoice([string]$Title, [string[]]$Options, [int]$Seconds = 5, [int]$Default = 1) {
    Write-Host ''
    Write-Host $Title -ForegroundColor White
    for ($i = 0; $i -lt $Options.Count; $i++) { Write-Host ("  {0}) {1}" -f ($i + 1), $Options[$i]) }
    while ($true) {
        $key = Read-KeyWithin "Choose 1-$($Options.Count) [Enter = $Default]" $Seconds
        if ($null -eq $key) { Write-Log DEBUG "answer: $Title = timeout ${Seconds}s"; return 0 }
        $n = ConvertTo-Choice $key $Options.Count $Default
        if ($n -gt 0) { Write-Log DEBUG "answer: $Title = $n ($($Options[$n - 1]))"; return $n }
        Write-Warn "type a number 1-$($Options.Count)"
    }
}

# Typed or pasted line; Enter keeps $Default. $Digits: digits only; $Required: no empty result.
function Read-Value([string]$Prompt, [string]$Default = '', [switch]$Digits, [switch]$Required) {
    while ($true) {
        $hint = if ($Default) { " [Enter = $Default]" } else { '' }
        $v = (Read-Host "$Prompt$hint").Trim().Trim('"')
        if ($v -eq '') { $v = $Default }
        if ($v -eq '' -and $Required) { Write-Warn 'a value is required'; continue }
        if ($v -ne '' -and $Digits -and -not (Test-Digits $v)) { Write-Warn 'digits only'; continue }
        Write-Log DEBUG "answer: $Prompt = $v"
        return $v
    }
}

function Find-Cargo {
    if ($env:CARGO -and (Test-Path -LiteralPath $env:CARGO)) { return $env:CARGO }
    $home_cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
    if (Test-Path -LiteralPath $home_cargo) { return $home_cargo }
    $cmd = Get-Command cargo.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    return $null
}

function Invoke-Xtask([string]$Cargo, [string]$Manifest, [string[]]$XArgs) {
    Write-Log DEBUG "xtask: $($XArgs -join ' ') (cargo=$Cargo manifest=$Manifest)"
    $started = Get-Date
    $ErrorActionPreference = 'Continue'
    & $Cargo run --quiet --manifest-path $Manifest -- @XArgs 2>&1 | ForEach-Object {
        $line = "$_"
        Write-Log DEBUG $line
        if ($line -match '^install: debug: ') { return }
        if ($line -match '^install: building') { Write-Info ($line -replace '^install: ', '') }
        elseif ($line -match '^install: warn') { Write-Warn ($line -replace '^install: warn: ', '') }
        elseif ($line -match '^install: ') { Write-Ok ($line -replace '^install: ', '') }
        else { Write-Host "   $line" }
    }
    $code = $LASTEXITCODE
    Write-Log DEBUG "xtask: exit $code after $([int]((Get-Date) - $started).TotalSeconds)s"
    return $code
}

function Test-Msvc {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path -LiteralPath $vswhere)) { Write-Log DEBUG "vswhere missing: $vswhere"; return $false }
    $found = & $vswhere -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    Write-Log DEBUG "vswhere: $(if ($found) { $found -join '; ' } else { '(none)' })"
    return [bool]$found
}

# Step 1 prerequisites, installed with winget after one confirm (docs/dev-scripts.md#install).
# Extra = winget args after the id (VS: the C++ workload through the bootstrapper's --override).
$Prereqs = @(
    @{ Name = 'Git'; Id = 'Git.Git'; Extra = @() }
    @{ Name = 'Rust (rustup)'; Id = 'Rustlang.Rustup'; Extra = @() }
    @{ Name = 'VS Build Tools (C++)'; Id = 'Microsoft.VisualStudio.BuildTools'
       Extra = @('--override', '--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended') }
    @{ Name = 'Node.js LTS'; Id = 'OpenJS.NodeJS.LTS'; Extra = @() }
)

function Test-Prereq([string]$Id) {
    switch ($Id) {
        'Git.Git' { return [bool](Get-Command git.exe -ErrorAction SilentlyContinue) }
        'Rustlang.Rustup' { return [bool](Find-Cargo) }
        'Microsoft.VisualStudio.BuildTools' { return (Test-Msvc) }
        'OpenJS.NodeJS.LTS' { return [bool](Get-Command node.exe -ErrorAction SilentlyContinue) }
    }
    return $false
}

# winget's exit code; its output goes to the log only.
function Invoke-Winget([string[]]$WArgs) {
    Write-Log DEBUG "winget $($WArgs -join ' ')"
    $ErrorActionPreference = 'Continue'
    & winget @WArgs 2>&1 | ForEach-Object { Write-Log DEBUG "winget: $_" }
    return $LASTEXITCODE
}

# A fresh install's PATH entries reach this session (winget writes the registry only).
function Update-SessionPath {
    $env:Path = @([Environment]::GetEnvironmentVariable('Path', 'Machine'), [Environment]::GetEnvironmentVariable('Path', 'User')) -join ';'
}

# Missing prerequisites: ask once, then winget each. 'cancel' when the owner cancelled.
function Install-Prereqs {
    $missing = @($Prereqs | Where-Object { -not (Test-Prereq $_.Id) })
    if (-not $missing) { return 'ok' }
    $names = ($missing | ForEach-Object { $_.Name }) -join ', '
    $cmds = @($missing | ForEach-Object { (@('winget', 'install', '-e', '--id', $_.Id) + $_.Extra) -join ' ' })
    Write-Warn "missing: $names"
    if (-not (Get-Command winget.exe -ErrorAction SilentlyContinue)) {
        Write-Warn 'winget not found (App Installer, Microsoft Store): install them by hand'
        return 'ok'
    }
    if ($NonInteractive) { Write-Warn "-NonInteractive installs nothing; run: $($cmds -join '; ')"; return 'ok' }
    $pick = Read-Choice "step 1/9: install $names with winget?" @('install them', 'skip (continue without)', 'cancel')
    if ($pick -eq 3) { return 'cancel' }
    if ($pick -eq 2) { return 'ok' }
    foreach ($p in $missing) {
        if ($DryRun) { Write-Info "would run: $($cmds[[array]::IndexOf($missing, $p)])"; continue }
        Write-Info "installing $($p.Name) with winget (can take minutes)"
        $code = Invoke-Winget (@('install', '-e', '--id', $p.Id, '--silent', '--disable-interactivity', '--accept-package-agreements', '--accept-source-agreements') + $p.Extra)
        Write-Log DEBUG "winget $($p.Id): exit $code"
    }
    if (-not $DryRun) {
        Update-SessionPath
        foreach ($p in $missing) {
            if (Test-Prereq $p.Id) { Write-Ok "$($p.Name) installed" } else { Write-Warn "$($p.Name) still missing after winget; log: $LogFile" }
        }
    }
    return 'ok'
}

function Test-Admin {
    $id = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    return $id.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

# Relaunches this script elevated with the same parameters (the elevated copy gets a fresh env).
function Invoke-Elevated([hashtable]$Bound) {
    $argv = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"")
    foreach ($k in $Bound.Keys) {
        $v = $Bound[$k]
        if ($v -is [switch]) { if ($v) { $argv += "-$k" } }
        else { $argv += "-$k"; $argv += ('"' + ("$v" -replace '"', '\"') + '"') }
    }
    # The same host: pwsh.exe stays pwsh, powershell.exe stays powershell.
    Write-Log DEBUG "relaunch elevated: $((Get-Process -Id $PID).Path) $($argv -join ' ')"
    Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList ($argv -join ' ') -Verb RunAs | Out-Null
}

# Appends $Entry to the user PATH (raw REG_EXPAND_SZ kept, %VARS% unexpanded). Never the machine PATH.
function Add-UserPath([string]$Entry) {
    $key = Get-Item -LiteralPath 'HKCU:\Environment'
    $current = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    $next = Add-PathEntry $current $Entry
    Write-Log DEBUG "user PATH before: $current"
    if ($next -eq $current) { return $false }
    Set-ItemProperty -LiteralPath 'HKCU:\Environment' -Name Path -Value $next -Type ExpandString
    # Broadcast WM_SETTINGCHANGE so new consoles see it: a dummy user variable set + clear.
    [Environment]::SetEnvironmentVariable('SAENGHARNESS_PATH_REFRESH', '1', 'User')
    [Environment]::SetEnvironmentVariable('SAENGHARNESS_PATH_REFRESH', $null, 'User')
    return $true
}

function Main {
    $ask = -not $NonInteractive
    $bound = @{}
    foreach ($k in $script:Bound.Keys) { $bound[$k] = $script:Bound[$k] }
    $admin = Test-Admin
    Write-Log DEBUG "start: script=$PSCommandPath host=$((Get-Process -Id $PID).Path) ps=$($PSVersionTable.PSVersion) edition=$($PSVersionTable.PSEdition)"
    Write-Log DEBUG "start: user=$env:USERDOMAIN\$env:USERNAME admin=$admin os=$([Environment]::OSVersion.VersionString) cwd=$((Get-Location).Path)"
    Write-Log DEBUG "start: params=$(($bound.Keys | Sort-Object | ForEach-Object { "-$_=$($bound[$_])" }) -join ' ') state=$StateFile"
    if (-not ($NoStart -or $DryRun) -and -not $admin) {
        # The elevated copy appends to this same log file.
        $bound['LogFile'] = $LogFile
        Write-Info 'asking for administrator rights (UAC)'
        try { Invoke-Elevated $bound } catch { Write-Fail "UAC declined or failed: $($_.Exception.Message)"; return 1 }
        $script:Relaunched = $true
        return 0
    }
    $root = $PSScriptRoot
    Write-Host ''
    Write-Host '  Saengharness installer' -ForegroundColor Magenta
    Write-Host "  from $root (PowerShell $($PSVersionTable.PSVersion))" -ForegroundColor DarkGray

    # Saved answers: each one fills its step as if passed as a parameter (parameters still win).
    $saved = Read-Saved $StateFile
    $reuse = $false
    $savedConfig = $false
    if ($saved) {
        Write-Host ''
        Write-Host "Saved answers ($StateFile)" -ForegroundColor White
        Write-Host "  folder     $($saved.Dir)"
        Write-Host "  config     $(if ($saved.New) { 'new' } elseif ($saved.Config) { $saved.Config } else { 'keep installed' })"
        Write-Host "  channel    $(if ($saved.Channel) { $saved.Channel } else { 'keep current' })"
        if ($saved.Owner) { Write-Host "  owner      $($saved.Owner)" }
        if ($saved.Backend) { Write-Host "  backend    $($saved.Backend)" }
        Write-Host "  autostart  $(if ($saved.Autostart) { 'yes' } else { 'no' })"
        Write-Host "  user PATH  $(if ($saved.AddPath) { 'add' } else { 'no' })"
    }
    # 5 s with no key: saved answers, else defaults, and no further question (like -NonInteractive).
    if ($ask) {
        $pick = if ($saved) { Read-TimedChoice 'use the saved answers?' @('use them', 'start over') }
                else { Read-TimedChoice 'no saved answers' @('install with the defaults', 'choose each step') }
        if ($pick -eq 0) {
            Write-Info "no key in 5 s: installing with the $(if ($saved) { 'saved answers' } else { 'defaults' })"
            $ask = $false
        } elseif (-not $saved -and $pick -eq 1) { $ask = $false }
        $reuse = $saved -and $pick -le 1
    } else { $reuse = [bool]$saved }
    if ($reuse) {
        $fill = @{
            Dir = "$($saved.Dir)"; Channel = "$($saved.Channel)"; Owner = "$($saved.Owner)"
            Backend = "$($saved.Backend)"; NoAutostart = [switch](-not $saved.Autostart)
            AddPath = [switch][bool]$saved.AddPath
        }
        foreach ($k in $fill.Keys) { if (-not $bound.ContainsKey($k)) { Set-Variable $k $fill[$k]; $bound[$k] = $fill[$k] } }
        if (-not ($bound.ContainsKey('Config') -or $bound.ContainsKey('New'))) {
            $Config = "$($saved.Config)"; $New = [switch][bool]$saved.New
            # The saved config answer replays exactly: a file or new replaces the installed one
            # (backed up). The file is saved as a full path, so a renamed or moved clone leaves it
            # dangling: then step 3 decides as if no config was saved (an installed one is kept).
            if ($Config -and -not (Test-Path -LiteralPath $Config -PathType Leaf)) {
                Write-Warn "saved config file not found, ignored: $Config"
                $Config = ''
            }
            $savedConfig = [bool]($Config -or $New)
        }
        Write-Ok 'using the saved answers'
    }
    Write-Log DEBUG "saved answers: $(if ($saved) { $saved | ConvertTo-Json -Compress } else { '(none)' }) reuse=$reuse"

    # 1. Prerequisites
    Write-Info 'step 1/9: prerequisites'
    # Asked even after the 5 s timeout: nothing is installed without a yes.
    if ((Install-Prereqs) -eq 'cancel') { Write-Warn 'cancelled'; return 0 }
    $git = Get-Command git.exe -ErrorAction SilentlyContinue
    if (-not $git) { Write-Warn 'git not found: the backends need Git (Git Bash)' }
    if (-not (Get-Command node.exe -ErrorAction SilentlyContinue)) { Write-Warn 'node not found: the exe ships without REA' }
    $cargo = Find-Cargo
    if (-not $cargo) { Write-Fail 'cargo not found: install Rust from https://rustup.rs, then rerun'; return 1 }
    Write-Ok "cargo: $cargo"
    if (-not (Test-Msvc)) {
        Write-Fail 'MSVC C++ build tools not found: install VS Build Tools, workload "Desktop development with C++"'
        return 1
    }
    Write-Ok 'MSVC build tools'

    # 2. Folder
    $default_dir = Join-Path $env:LOCALAPPDATA 'Saengharness'
    if (-not $Dir) {
        if ($ask) { Write-Info 'step 2/9: install folder'; $Dir = Read-Value 'Folder (type or paste)' $default_dir -Required }
        else { $Dir = $default_dir }
    }
    $Dir = [IO.Path]::GetFullPath($Dir)
    Write-Ok "folder: $Dir"

    # Root config.toml first, every run: created from config.example.toml when missing, repaired;
    # the build embeds it even when the installed config is kept (docs/dev-scripts.md#install).
    $manifest = Join-Path $root 'xtask\Cargo.toml'
    $prep = @('install', '--prepare-root')
    if ($DryRun) { $prep += '--dry-run' }
    if ((Invoke-Xtask $cargo $manifest $prep) -ne 0) { Write-Fail "root config.toml prepare failed; log: $LogFile"; return 1 }

    # 3. Config
    $target = Join-Path $Dir 'config.toml'
    $repo_config = Join-Path $root 'config.toml'
    $replace = $false
    $keep = $false
    $token = $env:SAENGHARNESS_INSTALL_TOKEN
    if ((Test-Path -LiteralPath $target -PathType Leaf) -and -not ($ReplaceConfig -or $savedConfig)) {
        $keep = -not $ask -or $reuse -or (Read-Choice "step 3/9: $target exists" @('keep it', 'replace it (old file backed up)')) -eq 1
        if ($keep) { $Config = $null; $New = $false }
    }
    if (-not $keep) {
        $replace = Test-Path -LiteralPath $target -PathType Leaf
        if (-not $Config -and -not $New) {
            $repo_label = if (Test-Path -LiteralPath $repo_config) { "use $repo_config" } else { "use $repo_config (missing)" }
            $pick = if ($ask) { Read-Choice 'step 3/9: config' @($repo_label, 'paste a config.toml path', 'create a new one') }
                    elseif (Test-Path -LiteralPath $repo_config) { 1 } else { 3 }
            switch ($pick) {
                1 { $Config = $repo_config }
                2 { $Config = Read-Value 'config.toml path (type or paste)' -Required }
                3 { $New = $true }
            }
        }
        if ($Config) {
            $Config = [IO.Path]::GetFullPath($Config)
            if (-not (Test-Path -LiteralPath $Config -PathType Leaf)) { Write-Fail "config not found: $Config"; return 1 }
            Write-Ok "config: $Config"
        }
        if ($New) {
            if (-not $bound.ContainsKey('Owner') -and $ask) { $Owner = Read-Value 'Your Discord user id (optional, Enter = skip)' -Digits }
            if (-not $Backend -and -not $bound.ContainsKey('Backend') -and $ask) { $Backend = $Backends[(Read-Choice 'Backend' $Backends) - 1] }
            Write-Ok 'config: new from config.example.toml'
        }
    } else {
        Write-Ok "config: keep $target"
    }
    foreach ($check in @(@('Channel', $Channel), @('Owner', $Owner))) {
        if ($check[1] -and -not (Test-Digits $check[1])) { Write-Fail "-$($check[0]) needs digits only"; return 1 }
    }
    # An old key (a saved answer or -Backend from before the rename) is written as the new one.
    if ($Backend -eq 'harness') { $Backend = 'anvil' } elseif ($Backend -eq 'gemini') { $Backend = 'agy' }
    if ($Backend -and $Backends -notcontains $Backend) { Write-Fail "-Backend must be one of: $($Backends -join ', ')"; return 1 }

    # 4. Token: its own step, so a kept or pasted config also gets one; never saved or logged.
    if (-not $token -and $ask) {
        Write-Info 'step 4/9: Discord bot token'
        $secure = Read-Host 'Discord bot token (paste; hidden; Enter = keep what the config has)' -AsSecureString
        $token = (New-Object Management.Automation.PSCredential 'token', $secure).GetNetworkCredential().Password
        Write-Log DEBUG "answer: Discord bot token = $(if ($token) { '(given, hidden)' } else { '(kept)' })"
    }
    if ($New -and -not $token -and $savedConfig -and -not $ask) {
        Write-Fail 'saved answer "create new" needs the token: set SAENGHARNESS_INSTALL_TOKEN or start over'; return 1
    }
    $landing = if ($keep) { $target } elseif ($Config) { $Config } else { $null }
    $landing_token = if ($landing -and (Test-Path -LiteralPath $landing -PathType Leaf)) { Get-TopKey (Get-Content -Raw -LiteralPath $landing) 'DISCORD_BOT_TOKEN' } else { $null }
    if (-not $token -and -not $landing_token) { Write-Warn 'no token: set DISCORD_BOT_TOKEN in config.toml before the bot can connect' }

    # 5. Channel
    $current = if ($keep) { Get-Channel $target } elseif ($Config) { Get-Channel $Config } else { '' }
    if (-not $Channel -and -not $bound.ContainsKey('Channel') -and $ask) {
        Write-Info "step 5/9: Discord channel id (current: $(if ($current) { $current } else { 'none' }))"
        $typed = Read-Value 'Channel id (paste)' $current -Digits -Required:(-not $current)
        if ($typed -ne $current) { $Channel = $typed }
    }
    $shown_channel = if ($Channel) { $Channel } else { $current }
    Write-Log DEBUG "decided: dir=$Dir keep=$keep replace=$replace config=$Config new=$([bool]$New) token=$(if ($token) { 'set' } else { 'none' }) channel=$Channel current_channel=$current owner=$Owner backend=$Backend"
    if (-not $shown_channel) { Write-Warn 'no channel id: set DISCORD_CHANNEL_ID in config.toml' }

    # 6. Autostart
    $autostart = -not $NoAutostart
    if (-not $bound.ContainsKey('NoAutostart') -and $ask) {
        $autostart = (Read-Choice 'step 6/9: start Saengharness at logon?' @('yes', 'no')) -eq 1
    }

    # 7. PATH
    $add_path = [bool]$AddPath
    if (-not $bound.ContainsKey('AddPath') -and $ask) {
        $add_path = (Read-Choice "step 7/9: add $Dir to your user PATH?" @('yes', 'no') 2) -eq 1
    }

    Write-Log DEBUG "decided: autostart=$autostart add_path=$add_path nostart=$([bool]$NoStart) dryrun=$([bool]$DryRun)"

    # 8. Summary
    $source = if ($keep) { "keep $target" } elseif ($New) { 'new from config.example.toml' } else { $Config }
    Write-Host ''
    Write-Host 'Summary' -ForegroundColor White
    Write-Host "  folder     $Dir"
    Write-Host "  config     $source$(if ($replace) { ' (old backed up)' })"
    Write-Host "  channel    $(if ($shown_channel) { $shown_channel } else { '(none)' })"
    Write-Host "  token      $(if ($token) { '(hidden)' } elseif ($landing_token) { '(kept)' } else { '(none)' })"
    if ($Owner) { Write-Host "  owner      $Owner" }
    if ($Backend) { Write-Host "  backend    $Backend" }
    Write-Host "  autostart  $(if ($autostart) { 'yes' } else { 'no' })"
    Write-Host "  user PATH  $(if ($add_path) { 'add' } else { 'no' })"
    Write-Host "  start now  $(if ($NoStart) { 'no' } else { 'yes' })"
    if ($ask -and (Read-Choice 'step 8/9: go?' @('install', 'cancel')) -ne 1) { Write-Warn 'cancelled'; return 0 }

    # 9. Install
    Write-Info 'step 9/9: installing'
    $xargs = @('install', '--dir', $Dir)
    if ($Config) { $xargs += @('--config', $Config) }
    if ($New) { $xargs += '--new' }
    if ($replace) { $xargs += '--replace-config' }
    if ($Channel) { $xargs += @('--channel', $Channel) }
    if ($Owner) { $xargs += @('--owner', $Owner) }
    if ($Backend) { $xargs += @('--backend', $Backend) }
    if (-not $autostart) { $xargs += '--no-autostart' }
    if ($NoStart) { $xargs += '--no-start' }
    if ($DryRun) { $xargs += '--dry-run' }
    $env:SAENGHARNESS_INSTALL_TOKEN = $token
    try {
        $code = Invoke-Xtask $cargo $manifest $xargs
    } finally {
        Remove-Item Env:\SAENGHARNESS_INSTALL_TOKEN -ErrorAction SilentlyContinue
    }
    if ($code -ne 0) { Write-Fail "install failed (cargo xtask install exit $code); log: $LogFile"; return 1 }
    if ($add_path -and -not $DryRun) {
        if (Add-UserPath $Dir) { Write-Ok "user PATH: added $Dir (new consoles)" } else { Write-Ok 'user PATH: already there' }
    }
    if (-not $DryRun) {
        Save-Answers $StateFile ([ordered]@{
            Dir = $Dir; Config = $Config; New = [bool]$New; Channel = "$Channel"; Owner = "$Owner"
            Backend = "$Backend"; Autostart = $autostart; AddPath = $add_path
        })
        Write-Ok "answers saved: $StateFile"
    }
    Write-Ok 'done'
    return 0
}

if ($MyInvocation.InvocationName -ne '.') {
    $script:Bound = $PSBoundParameters
    $script:Relaunched = $false
    $code = 1
    $begin = Get-Date
    Write-Host "  log: $LogFile" -ForegroundColor DarkGray
    Write-Log INFO "run: $PSCommandPath"
    # Last pipeline value: a stray output inside Main must not become the exit code.
    try { $code = @(Main)[-1] } catch {
        Write-Fail "$($_.Exception.Message); log: $LogFile"
        Write-Log ERROR "at: $($_.InvocationInfo.PositionMessage) stack: $($_.ScriptStackTrace)"
    }
    Write-Log INFO "exit $code after $([int]((Get-Date) - $begin).TotalSeconds)s$(if ($script:Relaunched) { ' (handed to the elevated copy)' })"
    Remove-OldLogs
    if (-not $NonInteractive -and -not $script:Relaunched) {
        $result = if ("$code" -eq '0') { 'finished' } else { 'FAILED' }
        Write-Host ''
        Write-Host "Install $result - press any key to close" -ForegroundColor $(if ($result -eq 'FAILED') { 'Red' } else { 'Green' })
        # No real console (redirected stdin): ReadKey throws.
        try { [void][Console]::ReadKey($true) } catch { Read-Host 'Press Enter to close' | Out-Null }
    }
    exit $code
}
