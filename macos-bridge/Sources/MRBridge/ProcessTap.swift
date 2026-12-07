import CoreAudio
import Foundation

/// Which audio a `ProcessTapCapture` records.
public enum TapTarget {
    /// Only these process objects (e.g. every Teams audio client), mixed to stereo.
    case processes([AudioObjectID])
    /// Everything the system plays except these processes (e.g. our own app).
    case systemExcluding([AudioObjectID])
}

/// Receives interleaved Float32 frames from the real-time IO thread.
/// Must not block or allocate: copy into a ring buffer and return.
public typealias TapFrameHandler = (_ samples: UnsafeBufferPointer<Float>, _ channels: Int, _ hostTime: UInt64) -> Void

/// Captures audio with a Core Audio process tap (macOS 14.2+) through a private aggregate device.
/// Needs `NSAudioCaptureUsageDescription` in the app's Info.plist and the user's
/// "System Audio Recording" permission; without it the tap delivers silence.
public final class ProcessTapCapture {
    public private(set) var format = AudioStreamBasicDescription()
    /// UID of the output device being tapped (set by `start`).
    public private(set) var deviceUID = ""
    private var tapID = AudioObjectID(kAudioObjectUnknown)
    private var aggregateID = AudioObjectID(kAudioObjectUnknown)
    private var ioProcID: AudioDeviceIOProcID?
    private let queue = DispatchQueue(label: "mr.process-tap", qos: .userInteractive)

    public init() {}

    public var sampleRate: Double { format.mSampleRate }
    public var channels: Int { Int(format.mChannelsPerFrame) }

    /// - Parameter preferredDeviceUID: output device to tap; if nil, the device the target
    ///   processes play to (for `.processes`), else the system default output.
    public func start(target: TapTarget, preferredDeviceUID: String? = nil,
                      handler: @escaping TapFrameHandler) throws {
        let description: CATapDescription
        switch target {
        case let .processes(ids):
            guard !ids.isEmpty else { throw CoreAudioError.message("no processes to tap") }
            description = CATapDescription(stereoMixdownOfProcesses: ids)
        case let .systemExcluding(ids):
            description = CATapDescription(stereoGlobalTapButExcludeProcesses: ids)
        }
        // A tap listens on ONE output device (nil = system default). The default output is not
        // necessarily where Teams plays: e.g. Teams installs a virtual "Microsoft Teams Audio"
        // device that can become the default while Teams itself plays to the speakers.
        // So tap the device the target processes actually output to.
        let outputUID: String
        if let preferredDeviceUID {
            outputUID = preferredDeviceUID
        } else if case let .processes(ids) = target,
           let used = ids.lazy.flatMap({ deviceUIDs(ofProcess: $0, scope: kAudioObjectPropertyScopeOutput) }).first {
            outputUID = used
        } else {
            outputUID = try defaultOutputDeviceUID()
        }
        deviceUID = outputUID

        description.uuid = UUID()
        description.muteBehavior = .unmuted
        description.isPrivate = true
        description.name = "MeeRe tap"
        description.deviceUID = outputUID

        try check(AudioHardwareCreateProcessTap(description, &tapID), "AudioHardwareCreateProcessTap")

        var addr = address(kAudioTapPropertyFormat)
        var size = UInt32(MemoryLayout<AudioStreamBasicDescription>.size)
        try check(AudioObjectGetPropertyData(tapID, &addr, 0, nil, &size, &format), "Read tap format")

        let aggregate: [String: Any] = [
            kAudioAggregateDeviceNameKey: "MeeRe Aggregate",
            kAudioAggregateDeviceUIDKey: "mr-aggregate-\(UUID().uuidString)",
            kAudioAggregateDeviceMainSubDeviceKey: outputUID,
            kAudioAggregateDeviceIsPrivateKey: true,
            kAudioAggregateDeviceIsStackedKey: false,
            kAudioAggregateDeviceTapAutoStartKey: true,
            kAudioAggregateDeviceSubDeviceListKey: [[kAudioSubDeviceUIDKey: outputUID]],
            kAudioAggregateDeviceTapListKey: [[
                kAudioSubTapDriftCompensationKey: true,
                kAudioSubTapUIDKey: description.uuid.uuidString,
            ]],
        ]
        try check(AudioHardwareCreateAggregateDevice(aggregate as CFDictionary, &aggregateID),
                  "AudioHardwareCreateAggregateDevice")
        // The IO proc delivers frames at the aggregate's (= the output device's) rate, which is
        // not always the tap format's: a Bluetooth headset in a call runs at 16 kHz while the
        // tap still reports 48 kHz. Trusting the tap made system.wav 3x too fast (unusable).
        if let rate = nominalSampleRate(ofDevice: aggregateID) ?? nominalSampleRate(ofDeviceUID: outputUID),
           abs(rate - format.mSampleRate) > 1 {
            format.mSampleRate = rate
        }

        try check(AudioDeviceCreateIOProcIDWithBlock(&ioProcID, aggregateID, queue) { _, input, inputTime, _, _ in
            // The aggregate's input = the sub-device's own input streams (e.g. the mic of
            // AirPods / a USB headset), THEN the tap. Measured on a 1-in/1-out device:
            // buffers [1 ch (device mic), 2 ch (tap)]. Only the last buffer is the tap; mixing
            // in the others would put the headset mic into system.wav and break the timing.
            let buffers = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: input))
            guard let tapBuffer = buffers.last, let data = tapBuffer.mData else { return }
            let count = Int(tapBuffer.mDataByteSize) / MemoryLayout<Float>.size
            handler(UnsafeBufferPointer(start: data.assumingMemoryBound(to: Float.self), count: count),
                    max(Int(tapBuffer.mNumberChannels), 1), inputTime.pointee.mHostTime)
        }, "AudioDeviceCreateIOProcIDWithBlock")

        try check(AudioDeviceStart(aggregateID, ioProcID), "AudioDeviceStart")
    }

    public func stop() {
        if aggregateID != kAudioObjectUnknown {
            if let proc = ioProcID {
                AudioDeviceStop(aggregateID, proc)
                AudioDeviceDestroyIOProcID(aggregateID, proc)
                // wait for a callback already queued, so the handler never runs after stop()
                queue.sync {}
                ioProcID = nil
            }
            AudioHardwareDestroyAggregateDevice(aggregateID)
            aggregateID = AudioObjectID(kAudioObjectUnknown)
        }
        if tapID != kAudioObjectUnknown {
            AudioHardwareDestroyProcessTap(tapID)
            tapID = AudioObjectID(kAudioObjectUnknown)
        }
    }

    deinit { stop() }
}
