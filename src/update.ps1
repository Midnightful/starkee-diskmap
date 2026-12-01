$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$repo = 'Midnightful/starkee-diskmap'
$prefix = "https://github.com/$repo/releases/download/"

if ($env:DISKMAP_UPDATE_ACTION -eq 'check') {
    try {
        $release = Invoke-RestMethod "https://api.github.com/repos/$repo/releases/latest" -UserAgent 'Starkee-DiskMap' -TimeoutSec 12
    } catch {
        if ($_.Exception.Response -and [int]$_.Exception.Response.StatusCode -eq 404) { return }
        throw
    }
    if ($release.tag_name -cnotmatch '^v?(\d+)\.(\d+)\.(\d+)$') { return }
    $version = [version]($release.tag_name.TrimStart('v'))
    if ($version -le [version]$env:DISKMAP_UPDATE_VERSION) { return }
    $asset = $release.assets | Where-Object name -CEQ 'starkee-diskmap.exe' | Select-Object -First 1
    if (!$asset -or $asset.digest -cnotmatch '^sha256:([a-fA-F0-9]{64})$') { return }
    $release.tag_name
    $Matches[1]
    return
}

$exe = $env:DISKMAP_UPDATE_EXE
$stage = $env:DISKMAP_UPDATE_STAGE
$hash = $env:DISKMAP_UPDATE_HASH
function Assert-Digest {
    if ((Get-FileHash -LiteralPath $stage -Algorithm SHA256).Hash -ine $hash) {
        throw 'Release checksum mismatch.'
    }
}

if ($env:DISKMAP_UPDATE_ACTION -eq 'download') {
    $tag = $env:DISKMAP_UPDATE_TAG
    if ($tag -cnotmatch '^v?\d+\.\d+\.\d+$') { throw 'Invalid release tag.' }
    Invoke-WebRequest -UseBasicParsing -Uri "$prefix$tag/starkee-diskmap.exe" -OutFile $stage -TimeoutSec 120
    Assert-Digest
    return
}

if ($env:DISKMAP_UPDATE_ACTION -ne 'install') { throw 'Unknown update action.' }
$original = Get-Process -Id ([int]$env:DISKMAP_UPDATE_PID) -ErrorAction SilentlyContinue
if ($original -and !$original.WaitForExit(30000)) { throw 'The old application is still running.' }
Assert-Digest
$backup = "$stage.bak"
$replaced = $false
try {
    [System.IO.File]::Replace($stage, $exe, $backup)
    $replaced = $true
    Start-Process -FilePath $exe -ErrorAction Stop
} catch {
    if ($replaced) { [System.IO.File]::Replace($backup, $exe, $stage) }
    Start-Process -FilePath $exe -ErrorAction SilentlyContinue
    throw
}
Remove-Item -LiteralPath $backup -ErrorAction SilentlyContinue
Remove-Item -LiteralPath ([System.IO.Path]::GetDirectoryName($stage)) -ErrorAction SilentlyContinue
