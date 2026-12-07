// C ABI used by the Rust crate `mr-platform` (see crates/mr-platform/src/macos/ffi.rs).
// Keep signatures in sync with that file.
import CoreAudio
import Foundation

/// Called on the real-time IO thread with interleaved Float32 frames. Must not block.
public typealias MRFramesCallback = @convention(c) (
    _ ctx: UnsafeMutableRawPointer?, _ samples: UnsafePointer<Float>?, _ count: Int,
    _ channels: UInt32, _ hostTime: UInt64
) -> Void

/// Tap mode passed to `mr_tap_start`: 0 Teams, 1 whole system except this process,
/// 2 Zoom, 3 Zalo, 4 browsers (Google Meet…). Apps are matched by `belongsTo(mode:)`.
private let modeSystem: Int32 = 1

private func writeError(_ message: String, _ buf: UnsafeMutablePointer<CChar>?, _ len: Int) {
    guard let buf, len > 0 else { return }
    let bytes = Array(message.utf8.prefix(len - 1))
    for (i, b) in bytes.enumerated() { buf[i] = CChar(bitPattern: b) }
    buf[bytes.count] = 0
}

/// Starts a process tap of one meeting app's processes (or the whole system, mode 1).
/// On success returns an opaque handle (release with `mr_tap_stop`) and fills rate/channels;
/// on failure returns NULL and writes a message into `errBuf`.
@_cdecl("mr_tap_start")
public func mr_tap_start(
    _ mode: Int32, _ callback: MRFramesCallback, _ ctx: UnsafeMutableRawPointer?,
    _ outSampleRate: UnsafeMutablePointer<Double>?, _ outChannels: UnsafeMutablePointer<UInt32>?,
    _ errBuf: UnsafeMutablePointer<CChar>?, _ errLen: Int
) -> UnsafeMutableRawPointer? {
    do {
        let processes = try listAudioProcesses()
        let target: TapTarget
        if mode == modeSystem {
            target = .systemExcluding(processes.filter { $0.pid == getpid() }.map(\.objectID))
        } else {
            let app = processes.filter { belongsTo(mode: mode, $0.bundleID) }.map(\.objectID)
            guard !app.isEmpty else { throw CoreAudioError.message("app (mode \(mode)) is not running an audio client") }
            target = .processes(app)
        }
        let capture = ProcessTapCapture()
        try capture.start(target: target) { samples, channels, hostTime in
            // Host time in nanoseconds, the same clock cpal reports for the mic, so the two
            // tracks can be aligned. 0 = unknown.
            let nanos = hostTime == 0 ? 0 : AudioConvertHostTimeToNanos(hostTime)
            callback(ctx, samples.baseAddress, samples.count, UInt32(channels), nanos)
        }
        outSampleRate?.pointee = capture.sampleRate
        outChannels?.pointee = UInt32(capture.channels)
        return Unmanaged.passRetained(capture).toOpaque()
    } catch {
        writeError("\(error)", errBuf, errLen)
        return nil
    }
}

/// Stops and releases a tap returned by `mr_tap_start`. NULL is ignored.
@_cdecl("mr_tap_stop")
public func mr_tap_stop(_ handle: UnsafeMutableRawPointer?) {
    guard let handle else { return }
    let capture = Unmanaged<ProcessTapCapture>.fromOpaque(handle).takeRetainedValue()
    capture.stop()
}

/// Activity of one meeting app (tap mode 0, 2, 3 or 4) for meeting detection. Bit flags:
/// 1 = an audio client exists, 2 = it is capturing input (mic), 4 = it is playing output.
/// Returns -1 if Core Audio could not be queried.
@_cdecl("mr_app_activity")
public func mr_app_activity(_ mode: Int32) -> Int32 {
    guard let processes = try? listAudioProcesses() else { return -1 }
    var flags: Int32 = 0
    for p in processes where p.pid != getpid() && belongsTo(mode: mode, p.bundleID) {
        flags |= 1
        if p.isRunningInput { flags |= 2 }
        if p.isRunningOutput { flags |= 4 }
    }
    return flags
}

/// What a tap started now in `mode` would capture: the tapped processes and the output device.
/// When it differs from the running tap's (device switched, Teams restarted its audio client)
/// the caller restarts the tap. Writes a NUL-terminated string; returns its length, 0 if
/// there is nothing to tap (e.g. no Teams audio client right now), -1 on error.
/// "#<Hz>" for the device's current sample rate, or "" if unknown.
private func rateSuffix(_ uid: String) -> String {
    nominalSampleRate(ofDeviceUID: uid).map { "#\(Int($0.rounded()))" } ?? ""
}

@_cdecl("mr_tap_signature")
public func mr_tap_signature(_ mode: Int32, _ buf: UnsafeMutablePointer<CChar>?, _ len: Int) -> Int {
    do {
        let signature: String
        if mode == modeSystem {
            let device = try defaultOutputDeviceUID()
            signature = "system@\(device)" + rateSuffix(device)
        } else {
            let app = try listAudioProcesses().filter { belongsTo(mode: mode, $0.bundleID) }.map(\.objectID)
            // Same device choice as ProcessTapCapture.start.
            guard let device = app.lazy.flatMap({ deviceUIDs(ofProcess: $0, scope: kAudioObjectPropertyScopeOutput) }).first
            else { return 0 }
            // the rate is part of it: a headset switching to its call profile (48 -> 16 kHz)
            // must restart the tap so system.wav keeps the right speed
            signature = "app\(mode):\(app.sorted())@\(device)" + rateSuffix(device)
        }
        writeError(signature, buf, len)
        return min(signature.utf8.count, max(len - 1, 0))
    } catch {
        return -1
    }
}
