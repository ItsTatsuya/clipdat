# Version numbers, for package.ps1 and release.ps1.

# The one in Cargo.toml.
function Get-PackageVersion {
  (Select-String -Path (Join-Path $PSScriptRoot '../Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value
}

# "1.2.4-nightly.202612191430": the version being worked on, and when this was made (UTC). Once 1.2.3
# is released, nightlies lead up to 1.2.4 until Cargo.toml says something else.
function New-NightlyVersion {
  $v = [version](Get-PackageVersion)
  if (git tag --list "v$v") { $v = [version]::new($v.Major, $v.Minor, $v.Build + 1) }
  "$v-nightly.$([DateTime]::UtcNow.ToString('yyyyMMddHHmm'))"
}
