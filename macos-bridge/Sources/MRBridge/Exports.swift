// C ABI used by the Rust crate `mr-platform` (see crates/mr-platform/src/macos/ffi.rs).
// Keep signatures in sync with that file.
import CoreAudio
import Foundation

/// Called on the real-time IO thread with interleaved Float32 frames. Must not block.
public typealias MRFramesCallback = @convention(c) (
    _ ctx: UnsafeMutableRawPointer?, _ samples: UnsafePointer<Float>?, _ count: Int,
    _ channels: UInt32, _ hostTime: UInt64
) -> Void

/// Tap mode passed to `mr_tap_start`.
private let modeTeams: Int32 = 0
private let modeSystem: Int32 = 1

private func writeError(_ message: String, _ buf: UnsafeMutablePointer<CChar>?, _ len: Int) {
    guard let buf, len > 0 else { return }
    let bytes = Array(message.utf8.prefix(len - 1))
    for (i, b) in bytes.enumerated() { buf[i] = CChar(bitPattern: b) }
    buf[bytes.count] = 0
}

/// Starts a process tap. mode 0 = Teams processes only, 1 = whole system except this process.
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
        switch mode {
        case modeTeams:
            let teams = processes.filter { isTeamsBundle($0.bundleID) }.map(\.objectID)
            guard !teams.isEmpty else { throw CoreAudioError.message("Teams is not running an audio client") }
            target = .processes(teams)
        case modeSystem:
            target = .systemExcluding(processes.filter { $0.pid == getpid() }.map(\.objectID))
        default:
            throw CoreAudioError.message("unknown tap mode \(mode)")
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

/// Teams activity snapshot for meeting detection. Bit flags:
/// 1 = a Teams audio client exists, 2 = Teams is capturing input (mic), 4 = Teams is playing output.
/// Returns -1 if Core Audio could not be queried.
@_cdecl("mr_teams_activity")
public func mr_teams_activity() -> Int32 {
    guard let processes = try? listAudioProcesses() else { return -1 }
    var flags: Int32 = 0
    for p in processes where isTeamsBundle(p.bundleID) {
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
@_cdecl("mr_tap_signature")
public func mr_tap_signature(_ mode: Int32, _ buf: UnsafeMutablePointer<CChar>?, _ len: Int) -> Int {
    do {
        let signature: String
        switch mode {
        case modeTeams:
            let teams = try listAudioProcesses().filter { isTeamsBundle($0.bundleID) }.map(\.objectID)
            // Same device choice as ProcessTapCapture.start.
            guard let device = teams.lazy.flatMap({ deviceUIDs(ofProcess: $0, scope: kAudioObjectPropertyScopeOutput) }).first
            else { return 0 }
            signature = "teams:\(teams.sorted())@\(device)"
        case modeSystem:
            signature = "system@\(try defaultOutputDeviceUID())"
        default:
            return -1
        }
        writeError(signature, buf, len)
        return min(signature.utf8.count, max(len - 1, 0))
    } catch {
        return -1
    }
}
