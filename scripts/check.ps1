param(
    [switch]$Fast,
    [switch]$Gpu
)

if ($Fast -and $Gpu) {
    Write-Error '-Fast and -Gpu cannot be used together'
    exit 2
}

function Invoke-Step([scriptblock]$Command) {
    & $Command
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
}

if ($Gpu) {
    # Run ignored GPU tests (e.g. headless offscreen rendering); CPU gate skips them.
    Invoke-Step { cargo test --workspace --all-features -- --ignored --nocapture }
    exit 0
}

Invoke-Step { cargo fmt --all -- --check }

if ($Fast) {
    # Fast development check: no clippy / full feature test suite.
    Invoke-Step { cargo check --workspace --all-targets }
    Invoke-Step { cargo test --workspace --lib }
    exit 0
}

# Default full CPU gate: clippy --all-targets --all-features already type-checks all targets.
Invoke-Step { cargo clippy --workspace --all-targets --all-features -- -D warnings }
Invoke-Step { cargo test --workspace --all-features }
