# Build environment for this machine: all Rust output and caches live in the shared Rust root
# (RUST_SHARED_ROOT, default Z:\RUST), never in the repo or on C:. Dot-source it before cargo:
#   . .\scripts\cargo-env.ps1
# Process scope only. Does nothing on Linux, in CI, or when the shared root is missing,
# so the repository stays portable (no machine paths in .cargo/config.toml).
$project = 'tenancy-pro'
$root = if ($env:RUST_SHARED_ROOT) { $env:RUST_SHARED_ROOT } else { 'Z:\RUST' }
$notWindows = ($PSVersionTable.PSVersion.Major -ge 6) -and (-not $IsWindows)
if (($env:CI) -or $notWindows -or (-not (Test-Path -LiteralPath "$root\tools\rust-root\env.ps1"))) {
    Write-Host "cargo-env: shared Rust root not used (CI, non-Windows or $root missing)."
    return
}
. "$root\tools\rust-root\env.ps1" -Project $project -Root $root
# Always incremental while developing and testing. sccache skips incremental crates on its own
# and still caches every dependency build.
$env:CARGO_INCREMENTAL = '1'
$env:RUSTC_WRAPPER = ''   # sccache refuses incremental builds on this host (its shared server ignores SCCACHE_ALLOW_INCREMENTAL); incremental in the Z: target dir wins during dev
Write-Host "cargo-env: target=$env:CARGO_TARGET_DIR incremental=1 wrapper=$env:RUSTC_WRAPPER"
