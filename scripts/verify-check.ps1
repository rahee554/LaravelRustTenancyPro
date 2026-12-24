# Verifier check for AxonLoop verify-code: type-checks every Rust target with the MySQL feature.
# Uses the shared build environment (scripts/cargo-env.ps1), so no build output lands in the repo.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\cargo-env.ps1"
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
cargo check --all-targets --features mysql
exit $LASTEXITCODE
