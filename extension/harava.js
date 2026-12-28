// Runs the harava binary. The shell and the preferences window both use it.
// Each call is an asynchronous Gio.Subprocess, so that a slow command does
// not block the main loop (ADR 0001).
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

Gio._promisify(Gio.Subprocess.prototype, 'communicate_utf8_async');
Gio._promisify(Gio.Subprocess.prototype, 'wait_async');
Gio._promisify(Gio.InputStream.prototype, 'read_bytes_async');
Gio._promisify(Gio.DataInputStream.prototype, 'read_line_async', 'read_line_finish_utf8');

// The highest version of the JSON format (docs/status.md) that this code
// knows.
export const FORMAT_VERSION = 1;

const SIGTERM = 15;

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

function parseOptions(cancellableOrOptions, terminate) {
    if (cancellableOrOptions !== null && cancellableOrOptions !== undefined &&
        !(cancellableOrOptions instanceof Gio.Cancellable)) {
        return {
            cancellable: cancellableOrOptions.cancellable ?? null,
            terminate: cancellableOrOptions.terminate ?? null,
            stop: cancellableOrOptions.stop ?? null,
            onProgress: cancellableOrOptions.onProgress ?? null,
        };
    }
    return {
        cancellable: cancellableOrOptions ?? null,
        terminate: terminate ?? null,
        stop: null,
        onProgress: null,
    };
}

async function readAllUtf8(stream, cancellable) {
    const chunks = [];
    let total = 0;
    for (;;) {
        const bytes = await stream.read_bytes_async(65536, GLib.PRIORITY_DEFAULT, cancellable);
        const size = bytes.get_size();
        if (size === 0)
            break;
        chunks.push(bytes.toArray());
        total += size;
    }
    const combined = new Uint8Array(total);
    let offset = 0;
    for (const chunk of chunks) {
        combined.set(chunk, offset);
        offset += chunk.length;
    }
    return new TextDecoder('utf-8').decode(combined);
}

async function readProgressStderr(stream, onProgress, cancellable) {
    const data = new Gio.DataInputStream({base_stream: stream});
    const errors = [];
    for (;;) {
        const [line] = await data.read_line_async(GLib.PRIORITY_DEFAULT, cancellable);
        if (line === null)
            break;
        let parsed = null;
        if (line.startsWith('{')) {
            try {
                parsed = JSON.parse(line);
            } catch {
                parsed = null;
            }
        }
        if (parsed !== null && typeof parsed === 'object' && parsed.event === 'progress') {
            try {
                onProgress(parsed);
            } catch {
                // Keep reading so the subprocess finishes cleanly.
            }
        } else {
            errors.push(line);
        }
    }
    return errors.join('\n');
}

// Runs `harava ARGS` and gives its standard output. Throws
// HaravaMissingError, HaravaError (exit code not 0, with the message from
// standard error), or a cancel error from Gio.
//
// Give a cancellable only to a command that changes nothing. A cancel closes
// the pipes, and a command that writes after that gets EPIPE in the middle
// of its work. A command that changes state gets null and runs to its end.
// `terminate` is the application-wide quit cancellable (blocks new commands
// and sends SIGTERM). `stop` is a per-command cancellable that sends SIGTERM
// to this subprocess only and does not block future commands. When
// `onProgress` is provided, stdout and stderr are read concurrently so
// NDJSON progress events on stderr stream live without pipe deadlocks.
export async function runHarava(args, cancellableOrOptions = null, terminateArg = null) {
    const {cancellable, terminate, stop, onProgress} = parseOptions(cancellableOrOptions, terminateArg);
    // After a cancel or application terminate, no new command starts.
    cancellable?.set_error_if_cancelled();
    terminate?.set_error_if_cancelled();
    const binary = findHarava();
    if (binary === null)
        throw new HaravaMissingError();
    const proc = Gio.Subprocess.new([binary, ...args],
        Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_PIPE);
    const terminateId = terminate?.connect(() => proc.send_signal(SIGTERM));
    const stopId = stop?.connect(() => proc.send_signal(SIGTERM));
    let stdout, stderr;
    try {
        if (onProgress !== null) {
            [stdout, stderr] = await Promise.all([
                readAllUtf8(proc.get_stdout_pipe(), cancellable),
                readProgressStderr(proc.get_stderr_pipe(), onProgress, cancellable),
                proc.wait_async(cancellable),
            ]);
        } else {
            [stdout, stderr] = await proc.communicate_utf8_async(null, cancellable);
        }
    } finally {
        if (terminateId)
            terminate.disconnect(terminateId);
        if (stopId)
            stop.disconnect(stopId);
    }
    if (!proc.get_successful()) {
        const message = stderr.trim() || (proc.get_if_signaled()
            ? `stopped by signal ${proc.get_term_sig()}`
            : `exit status ${proc.get_exit_status()}`);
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
export async function runHaravaJson(args, cancellableOrOptions = null, terminate = null) {
    const value = parseJson(args, await runHarava(args, cancellableOrOptions, terminate));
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
