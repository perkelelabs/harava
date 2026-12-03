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

# Make a draft GitHub release, for example `just release patch` (docs/building.md).
release version *args:
    bin/release-github {{version}} {{args}}

# Run harava with arguments, for example `just run status`.
run *args:
    cargo run --quiet -- {{args}}

# Install the release binary to ~/.local/bin and the systemd user units. The timer stays off.
install: build
    install -D -m 0755 "${CARGO_TARGET_DIR:-target}/release/harava" "$HOME/.local/bin/harava"
    install -D -m 0644 systemd/harava.service "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/harava.service"
    install -D -m 0644 systemd/harava.timer "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/harava.timer"
    systemctl --user daemon-reload

# Install as `install` and `ext-install` do, and replace the running extension with no logout.
install-replace: install ext-pack
    scripts/ext-replace.sh target/harava@repo.pet.zip "{{data_directory()}}/gnome-shell/extensions"

# Start the daily timer that runs harava clean.
enable-timer:
    systemctl --user enable --now harava.timer

# Stop the timer, and remove the units, the binary and the desktop entry. The config and the state stay.
uninstall:
    -systemctl --user disable --now harava.timer
    rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/harava.service"
    rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/harava.timer"
    systemctl --user daemon-reload
    rm -f "$HOME/.local/bin/harava"
    rm -f "{{data_directory()}}/applications/pet.repo.harava.desktop"

# Run the unit tests of the extension helpers. Needs gjs, not GNOME Shell.
ext-unit:
    gjs -m extension/test/unit.js

# Make the extension package target/harava@repo.pet.zip, with no test files.
ext-pack:
    scripts/ext-pack.sh extension target/harava@repo.pet.zip

# Run the extension tests in an isolated headless GNOME Shell (docs/extension.md).
ext-test only="": ext-unit ext-pack
    extension/test/run-shell-test.sh target/harava@repo.pet.zip "{{only}}"

# Install the extension to DIR, by default $XDG_DATA_HOME/gnome-shell/extensions. It does not enable it.
ext-install dir=(data_directory() / "gnome-shell/extensions"): ext-pack
    scripts/ext-install.sh target/harava@repo.pet.zip "{{dir}}"
    @echo "Log out and log in, then run: gnome-extensions enable harava@repo.pet"
