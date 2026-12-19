# Tests, builds and publishes a release on GitHub.
#   pwsh scripts/release.ps1 nightly            # a pre-release, only offered to Clipdat Nightly
#   pwsh scripts/release.ps1 stable -Notes notes.md   # offered to everyone
#   ... -DryRun                                 # everything up to the upload, from any state
#   A nightly without -Notes lists the commits since the last release.
#
# Nobody sees anything until the last step: the files go into a draft, GitHub's checksums are compared
# with the files here, and only then it's published.
param(
  [Parameter(Mandatory, Position = 0)][ValidateSet('stable', 'nightly')][string]$Channel,
  [string]$Notes,
  [switch]$DryRun,
  [switch]$SkipTests,   # not for stable
  [switch]$Yes          # don't ask before publishing
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
. "$PSScriptRoot/version.ps1"
$repo = 'ItsTatsuya/clipdat'
$nightly = $Channel -eq 'nightly'

function Invoke-Checked([string]$what, [scriptblock]$do) {
  $out = & $do
  if ($LASTEXITCODE -ne 0) { throw "$what failed" }
  $out
}
# Something a real release can't do without. A dry run only mentions it.
function Assert-Ready([bool]$ok, [string]$why) {
  if ($ok) { return }
  if ($DryRun) { Write-Warning $why } else { throw $why }
}
# The tag of what everyone is offered right now.
function Get-LatestTag { Invoke-Checked 'asking GitHub' { gh api "repos/$repo/releases/latest" --jq .tag_name } }

# ---- What is released has to be what is on GitHub.
Invoke-Checked 'git fetch' { git fetch --quiet --tags origin } | Out-Null
$commit = git rev-parse HEAD
Assert-Ready (-not (git status --porcelain)) 'there are changes that are not committed'
Assert-Ready ([bool](git branch -r --contains $commit)) 'this commit is not on GitHub yet: push it first'
if ($nightly) {
  $version = New-NightlyVersion
} else {
  Assert-Ready (-not $SkipTests) 'a stable release needs its tests'
  Assert-Ready ($commit -eq (git rev-parse origin/main)) 'a stable release is made from main, as it is on GitHub'
  Assert-Ready ([bool]$Notes) 'write what is new for everyone, and pass it with -Notes'
  $version = Get-PackageVersion
  if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "$version in Cargo.toml isn't like 1.2.3: installed copies would never take it" }
  $latest = Get-LatestTag
  Assert-Ready ([version]$version -gt [version]$latest.TrimStart('v')) "$version in Cargo.toml isn't newer than $latest, so nobody would get it: raise it"
}
$tag = "v$version"
Assert-Ready (-not (git tag --list $tag)) "$tag exists already"
Write-Host "Releasing $tag ($Channel) from $($commit.Substring(0, 7))"

# ---- Tests, as the build they are for. Exports are only tested with CLIPDAT_SAMPLE (docs/DEVELOPMENT.md).
if (-not $SkipTests) {
  if (-not $env:CLIPDAT_SAMPLE) {
    $why = 'CLIPDAT_SAMPLE is not set, so the video exports are not tested (docs/DEVELOPMENT.md)'
    if ($nightly) { Write-Warning $why } else { Assert-Ready $false $why }
  }
  $env:CLIPDAT_CHANNEL = $Channel
  $env:CLIPDAT_VERSION = if ($nightly) { $version } else { '' }
  $bin = $env:CLIPDAT_BIN_DIR
  $env:CLIPDAT_BIN_DIR = "$root\bin"
  try { cargo +stable-x86_64-pc-windows-msvc test --release -- --test-threads=1; $failed = $LASTEXITCODE -ne 0 }
  finally {
    Remove-Item Env:CLIPDAT_CHANNEL, Env:CLIPDAT_VERSION -ErrorAction SilentlyContinue
    $env:CLIPDAT_BIN_DIR = $bin
  }
  if ($failed) { throw 'the tests failed' }
}

# ---- Build
$package = @{ Channel = $Channel }
if ($nightly) { $package.Version = $version }
& "$PSScriptRoot/package.ps1" @package
$file, $exe = if ($nightly) { 'Clipdat-Nightly', 'clipdat-nightly.exe' } else { 'Clipdat', 'clipdat.exe' }
$setup = "dist/$file-Setup-$version.exe"
$zip = "dist/$file-portable.zip"

# ---- It has to start: with settings of its own, so it touches nobody's.
$built = (Get-Item "dist/$file/$exe").VersionInfo
if ($built.ProductVersion -ne $version) { throw "the app says it is $($built.ProductVersion), not $version" }
$data = Join-Path ([IO.Path]::GetTempPath()) "clipdat-release-$([guid]::NewGuid())"
New-Item -ItemType Directory $data | Out-Null
'{"checkUpdates": false}' | Set-Content "$data/settings.json"
$env:CLIPDAT_DATA_DIR = $data
try { $app = Start-Process "dist/$file/$exe" -PassThru } finally { Remove-Item Env:CLIPDAT_DATA_DIR }
$ended = $app.WaitForExit(6000)
if (-not $ended) { $app.CloseMainWindow() | Out-Null; if (-not $app.WaitForExit(5000)) { $app.Kill(); $app.WaitForExit() } }
Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue
if ($ended) { throw "the app ended right after it started (exit code $($app.ExitCode)). If it's open already, close it first" }
Write-Host 'It starts.'

# ---- Notes
if ($Notes) { $text = Get-Content $Notes -Raw }
else {
  $range = if ($nightly) { 'v*' } else { 'v[0-9]*' }
  $skip = if ($nightly) { @() } else { @('--exclude', '*-nightly.*') }
  $last = git describe --tags --abbrev=0 --match $range @skip 2>$null
  $commits = @(git log --format='- %s' $(if ($last) { "$last..HEAD" } else { 'HEAD' }))
  $text = if ($commits) { $commits -join "`n" } else { 'The same code as the version before.' }
}
if ($nightly) {
  $text = "**A test build, which may have bugs.** It installs next to Clipdat as *Clipdat Nightly*, with its own settings. For everyday use, take the [latest stable version](https://github.com/$repo/releases/latest).`n`n$text"
}
$notesFile = "dist/notes-$version.md"
Set-Content $notesFile $text

if ($DryRun) { Write-Host "`nDry run, nothing was published. It would be $tag with:`n  $setup`n  $zip`n`n$text"; return }
if (-not $Yes -and (Read-Host "`n$text`n`nPublish $tag to $(if ($nightly) { 'Clipdat Nightly' } else { 'EVERYONE' })? (y/n)") -ne 'y') { Write-Host 'Nothing was published.'; return }

# ---- Draft, check, publish
$before = Get-LatestTag
$title = if ($nightly) { "Clipdat Nightly $version" } else { "Clipdat $version" }
Invoke-Checked 'making the draft' {
  gh release create $tag $setup $zip --repo $repo --draft --target $commit --title $title --notes-file $notesFile $(if ($nightly) { '--prerelease' })
} | Out-Null
$assets = (Invoke-Checked 'reading the draft' { gh release view $tag --repo $repo --json assets } | ConvertFrom-Json).assets
foreach ($f in $setup, $zip) {
  $there = ($assets | Where-Object name -EQ (Split-Path -Leaf $f)).digest
  if ($there -ne "sha256:$((Get-FileHash $f -Algorithm SHA256).Hash.ToLower())") { throw "$f didn't arrive whole. The draft is still there: gh release delete $tag" }
}
$publish = if ($nightly) { '--prerelease', '--latest=false' } else { '--prerelease=false', '--latest' }
Invoke-Checked 'publishing' { gh release edit $tag --repo $repo --draft=false @publish } | Out-Null

# ---- What everyone is offered now
$want = if ($nightly) { $before } else { $tag }
$now = Get-LatestTag
for ($i = 0; $now -ne $want -and $i -lt 10; $i++) { Start-Sleep 3; $now = Get-LatestTag }
if ($now -ne $want) {
  if ($nightly) { gh release edit $tag --repo $repo --draft | Out-Null }
  throw "stable copies are offered $now, not $want$(if ($nightly) { '. The nightly was taken back' })"
}
Write-Host "Published $tag. Stable copies are offered $now."
