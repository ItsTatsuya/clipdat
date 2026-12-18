# Fast debug builds for iterating: nightly rustc, Cranelift for the clipdat crate only (the part that
# rebuilds on every edit), and the parallel front end. Dependencies still build with LLVM at opt-level 2,
# so GPUI and the player stay fast to run. Not for releases: use scripts/package.ps1 for those.
#
#   scripts\dev-fast.ps1                 # build
#   scripts\dev-fast.ps1 run -- file.mkv # run
#   scripts\dev-fast.ps1 check
#
# Needs: rustup toolchain install nightly-x86_64-pc-windows-msvc --profile minimal --component rustc-codegen-cranelift-preview
# Builds into target\fast so it doesn't overwrite the stable build in target\debug.
param([Parameter(ValueFromRemainingArguments = $true)][string[]]$CargoArgs)

if (-not $CargoArgs) { $CargoArgs = @("build") }
$sub, $rest = $CargoArgs

& cargo +nightly-x86_64-pc-windows-msvc -Zcodegen-backend $sub `
    --target-dir target/fast `
    --config 'profile.dev.package.clipdat.codegen-backend="cranelift"' `
    --config "target.x86_64-pc-windows-msvc.rustflags=['-Zthreads=8']" `
    @rest
exit $LASTEXITCODE
