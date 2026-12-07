import CoreAudio
import Foundation

/// One Core Audio "process object" (macOS 14.2+): a process that has an audio client.
public struct AudioProcessInfo {
    public let objectID: AudioObjectID
    public let pid: pid_t
    public let bundleID: String
    public let isRunningInput: Bool
    public let isRunningOutput: Bool
}

public enum CoreAudioError: Error, CustomStringConvertible {
    case status(String, OSStatus)
    case message(String)

    public var description: String {
        switch self {
        case let .status(what, code): return "\(what) failed (OSStatus \(code) '\(fourCC(code))')"
        case let .message(msg): return msg
        }
    }
}

func fourCC(_ code: OSStatus) -> String {
    let n = UInt32(bitPattern: code)
    let bytes = [24, 16, 8, 0].map { UInt8((n >> UInt32($0)) & 0xFF) }
    if bytes.allSatisfy({ $0 >= 32 && $0 < 127 }) {
        return String(bytes: bytes, encoding: .ascii) ?? "\(code)"
    }
    return "\(code)"
}

@inline(__always)
func check(_ status: OSStatus, _ what: String) throws {
    if status != noErr { throw CoreAudioError.status(what, status) }
}

func address(_ selector: AudioObjectPropertySelector,
             scope: AudioObjectPropertyScope = kAudioObjectPropertyScopeGlobal) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress(mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain)
}

func readUInt32(_ obj: AudioObjectID, _ selector: AudioObjectPropertySelector) -> UInt32? {
    var addr = address(selector)
    var value: UInt32 = 0
    var size = UInt32(MemoryLayout<UInt32>.size)
    return AudioObjectGetPropertyData(obj, &addr, 0, nil, &size, &value) == noErr ? value : nil
}

func readString(_ obj: AudioObjectID, _ selector: AudioObjectPropertySelector) -> String? {
    var addr = address(selector)
    var value: Unmanaged<CFString>?
    var size = UInt32(MemoryLayout<Unmanaged<CFString>?>.size)
    guard AudioObjectGetPropertyData(obj, &addr, 0, nil, &size, &value) == noErr,
          let cf = value?.takeRetainedValue() else { return nil }
    return cf as String
}

func readObjectList(_ obj: AudioObjectID, _ selector: AudioObjectPropertySelector) throws -> [AudioObjectID] {
    var addr = address(selector)
    var size: UInt32 = 0
    try check(AudioObjectGetPropertyDataSize(obj, &addr, 0, nil, &size), "GetPropertyDataSize")
    var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
    try check(AudioObjectGetPropertyData(obj, &addr, 0, nil, &size, &ids), "GetPropertyData")
    return ids
}

/// All processes that currently have a Core Audio client.
public func listAudioProcesses() throws -> [AudioProcessInfo] {
    let ids = try readObjectList(AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyProcessObjectList)
    return ids.map { id in
        AudioProcessInfo(
            objectID: id,
            pid: pid_t(bitPattern: readUInt32(id, kAudioProcessPropertyPID) ?? 0),
            bundleID: readString(id, kAudioProcessPropertyBundleID) ?? "",
            isRunningInput: (readUInt32(id, kAudioProcessPropertyIsRunningInput) ?? 0) != 0,
            isRunningOutput: (readUInt32(id, kAudioProcessPropertyIsRunningOutput) ?? 0) != 0
        )
    }
}

/// Teams audio clients: the new Teams uses `com.microsoft.teams2` and its WebView helpers
/// (Edge WebView2) may play the meeting audio, so match a prefix list.
public let teamsBundlePrefixes = ["com.microsoft.teams", "com.microsoft.edgemac.wdgExtension", "com.microsoft.edgemac.webview2"]

public func isTeamsBundle(_ bundleID: String) -> Bool {
    teamsBundlePrefixes.contains { bundleID.hasPrefix($0) }
}

/// Zoom (`us.zoom.xos` and its helpers).
public let zoomBundlePrefixes = ["us.zoom."]
/// Zalo PC.
public let zaloBundlePrefixes = ["com.vng.zalo"]
/// Browsers used for Google Meet and other web calls. Teams' own Edge WebView helpers are
/// excluded (they are Teams). Safari is not listed: its audio runs in the shared
/// `com.apple.WebKit.GPU` process, which also plays this app's own webview audio.
public let browserBundlePrefixes = [
    "com.google.Chrome", "com.microsoft.edgemac",
    "org.mozilla.firefox", "company.thebrowser.", "com.brave.Browser", "com.operasoftware.",
    "com.vivaldi.", "com.coccoc.",
]

/// Which meeting app a Core Audio process belongs to, by tap mode (see Exports.swift).
public func belongsTo(mode: Int32, _ bundleID: String) -> Bool {
    switch mode {
    case 0: return isTeamsBundle(bundleID)
    case 2: return zoomBundlePrefixes.contains { bundleID.hasPrefix($0) }
    case 3: return zaloBundlePrefixes.contains { bundleID.hasPrefix($0) }
    case 4: return !isTeamsBundle(bundleID) && browserBundlePrefixes.contains { bundleID.hasPrefix($0) }
    default: return false
    }
}

/// UIDs of the devices a process is currently using in the given scope
/// (`kAudioObjectPropertyScopeOutput` for playback, `...Input` for the mic).
public func deviceUIDs(ofProcess object: AudioObjectID, scope: AudioObjectPropertyScope) -> [String] {
    var addr = address(kAudioProcessPropertyDevices, scope: scope)
    var size: UInt32 = 0
    guard AudioObjectGetPropertyDataSize(object, &addr, 0, nil, &size) == noErr, size > 0 else { return [] }
    var ids = [AudioObjectID](repeating: 0, count: Int(size) / MemoryLayout<AudioObjectID>.size)
    guard AudioObjectGetPropertyData(object, &addr, 0, nil, &size, &ids) == noErr else { return [] }
    return ids.compactMap { readString($0, kAudioDevicePropertyDeviceUID) }
}

/// Human-readable device name for a device UID (for logs/diagnostics only).
public func deviceName(uid: String) -> String {
    for id in (try? readObjectList(AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyDevices)) ?? [] {
        if readString(id, kAudioDevicePropertyDeviceUID) == uid {
            return readString(id, kAudioObjectPropertyName) ?? uid
        }
    }
    return uid
}

/// Every device that has output streams: (uid, name).
public func allOutputDevices() -> [(uid: String, name: String)] {
    let ids = (try? readObjectList(AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyDevices)) ?? []
    return ids.compactMap { id in
        var addr = address(kAudioDevicePropertyStreams, scope: kAudioObjectPropertyScopeOutput)
        var size: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(id, &addr, 0, nil, &size) == noErr, size > 0,
              let uid = readString(id, kAudioDevicePropertyDeviceUID) else { return nil }
        return (uid, readString(id, kAudioObjectPropertyName) ?? uid)
    }
}

/// Sample rate a device is running at now (`nil` if unknown). A Bluetooth headset drops to
/// 16 or 24 kHz while a call uses its microphone (hands-free profile).
public func nominalSampleRate(ofDevice id: AudioObjectID) -> Double? {
    var addr = address(kAudioDevicePropertyNominalSampleRate)
    var rate = Float64(0)
    var size = UInt32(MemoryLayout<Float64>.size)
    guard AudioObjectGetPropertyData(id, &addr, 0, nil, &size, &rate) == noErr, rate > 0 else { return nil }
    return rate
}

/// Sample rate of the device with this UID (`nil` if not found).
public func nominalSampleRate(ofDeviceUID uid: String) -> Double? {
    let ids = (try? readObjectList(AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyDevices)) ?? []
    guard let id = ids.first(where: { readString($0, kAudioDevicePropertyDeviceUID) == uid }) else { return nil }
    return nominalSampleRate(ofDevice: id)
}

public func defaultOutputDeviceUID() throws -> String {
    var addr = address(kAudioHardwarePropertyDefaultOutputDevice)
    var device = AudioObjectID(0)
    var size = UInt32(MemoryLayout<AudioObjectID>.size)
    try check(AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, 0, nil, &size, &device),
              "Get default output device")
    guard let uid = readString(device, kAudioDevicePropertyDeviceUID) else {
        throw CoreAudioError.message("default output device has no UID")
    }
    return uid
}
