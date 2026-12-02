// Runs the harava binary. The shell and the preferences window both use it.
// Each call is an asynchronous Gio.Subprocess, so that a slow command does
// not block the main loop (ADR 0001).
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

Gio._promisify(Gio.Subprocess.prototype, 'communicate_utf8_async');

// The highest version of the JSON format (docs/status.md) that this code
// knows.
export const FORMAT_VERSION = 1;

export class HaravaMissingError extends Error {
    constructor() {
        super('Harava is not installed. Put the harava binary in PATH or in ~/.local/bin.');
        this.name = 'HaravaMissingError';
    }
}

export class HaravaError extends Error {
    constructor(args, message) {
        super(`harava ${args.join(' ')}: ${message}`);
        this.name = 'HaravaError';
        // The message with no arguments, which can be a long list of IDs.
        this.reason = message;
    }
}

// The binary in PATH, else ~/.local/bin/harava. The GNOME session often has
// no ~/.local/bin in PATH. Each call looks again, so that a binary that the
// user installs later is found without a restart.
export function findHarava() {
    const inPath = GLib.find_program_in_path('harava');
    if (inPath)
        return inPath;
    const local = GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'harava']);
    return GLib.file_test(local, GLib.FileTest.IS_EXECUTABLE) ? local : null;
}

export function isCancelled(error) {
    return error instanceof GLib.Error &&
        error.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.CANCELLED);
}

// Runs `harava ARGS` and gives its standard output. Throws
// HaravaMissingError, HaravaError (exit code not 0, with the message from
// standard error), or a cancel error from Gio.
//
// Give a cancellable only to a command that changes nothing. A cancel closes
// the pipes, and a command that writes after that gets EPIPE in the middle
// of its work. A command that changes state gets null and runs to its end.
export async function runHarava(args, cancellable) {
    // After a cancel, no new command starts.
    cancellable?.set_error_if_cancelled();
    const binary = findHarava();
    if (binary === null)
        throw new HaravaMissingError();
    const proc = Gio.Subprocess.new([binary, ...args],
        Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_PIPE);
    const [stdout, stderr] = await proc.communicate_utf8_async(null, cancellable);
    if (!proc.get_successful()) {
        const message = stderr.trim() || `exit status ${proc.get_exit_status()}`;
        throw new HaravaError(args, message);
    }
    return stdout;
}

function parseJson(args, stdout) {
    try {
        return JSON.parse(stdout);
    } catch (error) {
        throw new HaravaError(args, `the output is not JSON: ${error.message}`);
    }
}

// Runs a command with one of the JSON outputs of docs/status.md: an object
// with a format version that this code knows.
export async function runHaravaJson(args, cancellable) {
    const value = parseJson(args, await runHarava(args, cancellable));
    if (typeof value !== 'object' || value === null || typeof value.version !== 'number')
        throw new HaravaError(args, 'the output is not a JSON object with a format version');
    if (value.version > FORMAT_VERSION) {
        throw new HaravaError(args, `the output has format version ${value.version}, ` +
            `but this extension knows version ${FORMAT_VERSION}. Update the extension.`);
    }
    return value;
}

// Runs `harava config get [KEY]`. Its output is a config value with no
// format version (docs/config.md).
export async function runHaravaConfig(args, cancellable) {
    return parseJson(args, await runHarava(args, cancellable));
}
