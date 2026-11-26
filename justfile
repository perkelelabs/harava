# List the recipes.
default:
    @just --list

# Build the release binary.
build:
    cargo build --release

# Run all tests.
test:
    cargo test

# Format the code.
fmt:
    cargo fmt

# List the files that are not formatted.
fmt-check:
    cargo fmt --check

# Run clippy, with warnings as errors.
lint:
    cargo clippy --all-targets -- -D warnings

# Do all checks of the CI: format, lint and tests.
check: fmt-check lint test

# Run harava with arguments, for example `just run status`.
run *args:
    cargo run --quiet -- {{args}}

# Run the unit tests of the extension helpers. Needs gjs, not GNOME Shell.
ext-unit:
    gjs -m extension/test/unit.js
