# Default recipe to display help
default:
    @just --list

# Run clippy lints
clippy:
    cargo clippy --all-targets -- -D warnings

# Run clippy and fix warnings automatically
clippy-fix:
    cargo clippy --all-targets --fix --allow-dirty -- -D warnings

# Run all tests
test:
    cargo test --all-targets

# Run tests with output
test-verbose:
    cargo test --all-targets -- --nocapture

# Check code formatting
fmt-check:
    cargo fmt --all -- --check

# Format code
fmt:
    cargo fmt --all

# Build debug version
build:
    cargo build

# Build release version
build-release:
    cargo build --release

# Run all checks (clippy, fmt, test)
check: fmt-check clippy test

# Clean build artifacts
clean:
    cargo clean

# Update dependencies
update:
    cargo update

# Run the tool (debug)
run *ARGS:
    cargo run -- {{ ARGS }}

# Run the tool (release)
run-release *ARGS:
    cargo run --release -- {{ ARGS }}

# Install locally
install:
    cargo install --path .

# Prepare for publishing (check everything)
prepublish: fmt-check clippy test
    cargo publish --dry-run
