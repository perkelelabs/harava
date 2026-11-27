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

# Install the release binary to ~/.local/bin and the systemd user units. The timer stays off.
install: build
    install -D -m 0755 "${CARGO_TARGET_DIR:-target}/release/harava" "$HOME/.local/bin/harava"
    install -D -m 0644 systemd/harava.service "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/harava.service"
    install -D -m 0644 systemd/harava.timer "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/harava.timer"
    systemctl --user daemon-reload

# Start the daily timer that runs harava clean.
enable-timer:
    systemctl --user enable --now harava.timer

# Stop the timer, and remove the units and the binary. The config and the state stay.
uninstall:
    -systemctl --user disable --now harava.timer
    rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/harava.service"
    rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/harava.timer"
    systemctl --user daemon-reload
    rm -f "$HOME/.local/bin/harava"

# Run the unit tests of the extension helpers. Needs gjs, not GNOME Shell.
ext-unit:
    gjs -m extension/test/unit.js

# Make the extension package target/harava@repo.pet.zip, with no test files.
ext-pack:
    mkdir -p target
    rm -f target/harava@repo.pet.zip
    cd extension && zip -q -r ../target/harava@repo.pet.zip . -x 'test/*'

# Run the extension tests in an isolated headless GNOME Shell (docs/extension.md).
ext-test only="": ext-unit ext-pack
    extension/test/run-shell-test.sh target/harava@repo.pet.zip "{{only}}"

# Install the extension to DIR, by default $XDG_DATA_HOME/gnome-shell/extensions. It does not enable it.
ext-install dir=(data_directory() / "gnome-shell/extensions"): ext-pack
    rm -rf "{{dir}}/harava@repo.pet"
    mkdir -p "{{dir}}/harava@repo.pet"
    unzip -q target/harava@repo.pet.zip -d "{{dir}}/harava@repo.pet"
    @echo "Log out and log in, then run: gnome-extensions enable harava@repo.pet"
