<#
.SYNOPSIS
  Shows the state: engine process, pipes, registration, data files, and the tail of the logs. Read only.
.PARAMETER LogLines
  How many lines of each log to show (default 20).
.NOTES
  Does not open the pipes (listing only), does not change anything.
  The TIP writes its log with OutputDebugString (not a file): watch it with Sysinternals DebugView.
 
#>
param([int]$LogLines = 20)

. "$PSScriptRoot\common.ps1"

Write-Step 'Settings used by these scripts'
Write-Note "DataDir:        $DataDir"
Write-Note "Engine exe:     $DevEngineExe   (copied from $ReleaseDir by start-engine.ps1)"
Write-Note "TIP versions:   $TipVersionsDir\<time>\$TipDllName"
Write-Note "User SID / session: $(Get-CurrentUserSid) / $(Get-CurrentSessionId)"

Write-Step 'Engine process'
$ours = @(Get-OurEngineProcesses)
if ($ours.Count -eq 0) { Write-Note 'Not running (this build).' }
foreach ($p in $ours) {
    Write-Note ("PID {0}  started {1}  working set {2:N0} MB  {3}" -f $p.Id, $p.StartTime, ($p.WorkingSet64 / 1MB), $p.Path)
    if ((Resolve-LongPath $p.Path) -ine (Resolve-LongPath $DevEngineExe)) { Write-Warn "Not the install copy: the TIP does not talk to it (#409). Run .\start-engine.ps1 -Action restart." }
}
$ourIds = @($ours | ForEach-Object { $_.Id })
$others = @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($EngineExeName)), ([IO.Path]::GetFileNameWithoutExtension($EngineHiddenExe)) -ErrorAction SilentlyContinue | Where-Object { $ourIds -notcontains $_.Id })
foreach ($p in $others) { Write-Warn "Another $EngineExeName is running: PID $($p.Id) (not touched by these scripts)" }

Write-Step 'Named pipes (name only; not opened)'
$pipes = @(Get-IkariPipes)
if ($pipes.Count -eq 0) { Write-Note 'No ikari pipe.' }
foreach ($n in $pipes) { Write-Note "\\.\pipe\$n" }
Write-Note "expected engine pipe:   $(Get-PipeName $EnginePipePrefix)"
Write-Note "expected settings pipe: $(Get-PipeName $SettingsPipePrefix)"

Write-Step 'TIP registration (read only)'
$clsidKey = "Registry::HKEY_CLASSES_ROOT\CLSID\$TipClsid\InprocServer32"
if (Test-Path -LiteralPath $clsidKey) {
    $registered = (Get-ItemProperty -LiteralPath $clsidKey).'(default)'
    $model = (Get-ItemProperty -LiteralPath $clsidKey).ThreadingModel
    Write-Note "CLSID registered: $registered   ThreadingModel=$model"
    if (-not (Test-Path -LiteralPath $registered)) { Write-Warn 'The registered DLL file does not exist.' }
    if (-not (Get-TipVersionName $registered)) { Write-Warn "The registered DLL is not in $TipVersionsDir (not made by register.ps1)." }
}
else { Write-Note 'CLSID not registered.' }

Write-Step "TIP version folders in $TipVersionsDir (oldest first)"
$currentVersion = Get-TipVersionName (Get-RegisteredTipDll)
$versionDirs = @(Get-TipVersionDirs)
if ($versionDirs.Count -eq 0) { Write-Note '(none)' }
foreach ($d in $versionDirs) {
    if ($d.Name -eq $currentVersion) { Write-Note "$($d.Name)   <- registered" } else { Write-Note $d.Name }
}
if ($versionDirs.Count -gt 1) { Write-Note 'Delete the older ones with .\clean-tip.ps1 (folders still loaded by an app are kept).' }
if (Test-Path -LiteralPath $LegacyTipDir) {
    Write-Warn "Old fixed-path copy from before ADR 0063: $LegacyTipDir. Delete it with .\clean-tip.ps1."
}

Write-Step 'Data files'
foreach ($rel in @('dict\grammar.bin', 'dict\system.dict', 'dict\vectors.bin', 'dict\emoji.tsv', 'dict\postal.tsv',
        'models\zenz-v3.2-small-Q5_K_M.gguf', 'settings.tsv', 'engine.lock')) {
    $path = Join-Path $DataDir $rel
    if (Test-Path -LiteralPath $path) { Write-Note ("present  {0,-40} {1,14:N0} bytes" -f $rel, (Get-Item -LiteralPath $path).Length) }
    else { Write-Note ("absent   {0}" -f $rel) }
}

foreach ($log in @('logs\start-failure.log', 'logs\engine.log')) {
    $path = Join-Path $DataDir $log
    Write-Step "tail $path"
    if (Test-Path -LiteralPath $path) { Get-Content -LiteralPath $path -Tail $LogLines } else { Write-Note '(none)' }
}
