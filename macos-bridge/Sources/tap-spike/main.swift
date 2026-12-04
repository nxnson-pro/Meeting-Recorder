// Spike CLI: validate capturing Microsoft Teams audio with a Core Audio process tap.
//   tap-spike list                       -> audio clients (pid, bundle id, in/out activity)
//   tap-spike record <seconds> <out.wav> [--system]
// --system taps all system audio except this process (fallback mode).
import AVFoundation
import CoreAudio
import Foundation
import MRBridge

func fail(_ msg: String) -> Never {
    FileHandle.standardError.write((msg + "\n").data(using: .utf8)!)
    exit(1)
}

let args = CommandLine.arguments
guard args.count >= 2 else { fail("usage: tap-spike list | record <seconds> <out.wav> [--system]") }

switch args[1] {
case "list":
    do {
        for p in try listAudioProcesses() {
            let teams = isTeamsBundle(p.bundleID) ? "TEAMS" : "     "
            let outs = deviceUIDs(ofProcess: p.objectID, scope: kAudioObjectPropertyScopeOutput).map { deviceName(uid: $0) }
            let ins = deviceUIDs(ofProcess: p.objectID, scope: kAudioObjectPropertyScopeInput).map { deviceName(uid: $0) }
            let devs = (outs.isEmpty && ins.isEmpty) ? "" : " outDev=\(outs) inDev=\(ins)"
            print("\(teams) obj=\(p.objectID) pid=\(p.pid) in=\(p.isRunningInput ? 1 : 0) out=\(p.isRunningOutput ? 1 : 0) \(p.bundleID)\(devs)")
        }
    } catch { fail("\(error)") }

case "record":
    guard args.count >= 4, let seconds = Double(args[2]) else { fail("usage: tap-spike record <seconds> <out.wav> [--system]") }
    let outURL = URL(fileURLWithPath: args[3])
    let systemMode = args.contains("--system")

    let target: TapTarget
    var preferredDevice: String?
    if let i = args.firstIndex(of: "--device"), i + 1 < args.count {
        let wanted = args[i + 1]
        preferredDevice = allOutputDevices().first { $0.name == wanted || $0.uid == wanted }?.uid
        if preferredDevice == nil { fail("unknown device \(wanted); have \(allOutputDevices().map(\.name))") }
    }
    do {
        if systemMode {
            let own = try listAudioProcesses().filter { $0.pid == getpid() }.map(\.objectID)
            target = .systemExcluding(own)
        } else {
            let teams = try listAudioProcesses().filter { isTeamsBundle($0.bundleID) }
            guard !teams.isEmpty else { fail("no Teams audio client found (is a call or audio playing in Teams?)") }
            print("tapping Teams objects: \(teams.map { "\($0.objectID):\($0.bundleID)" })")
            target = .processes(teams.map(\.objectID))
        }
    } catch { fail("\(error)") }

    // Collect samples off the IO thread (spike only: a lock + array is fine here).
    let lock = NSLock()
    var collected: [Float] = []
    var peak: Float = 0
    var channelCount = 2

    let capture = ProcessTapCapture()
    do {
        try capture.start(target: target, preferredDeviceUID: preferredDevice) { samples, channels, _ in
            lock.lock()
            channelCount = channels
            collected.append(contentsOf: samples)
            for s in samples where abs(s) > peak { peak = abs(s) }
            lock.unlock()
        }
    } catch { fail("start failed: \(error)") }

    print(String(format: "recording %.0f s at %.0f Hz, %d ch from %@ ...", seconds, capture.sampleRate,
                 capture.channels, deviceName(uid: capture.deviceUID)))
    RunLoop.main.run(until: Date().addingTimeInterval(seconds))
    capture.stop()

    lock.lock()
    let samples = collected
    let channels = max(channelCount, 1)
    let maxPeak = peak
    lock.unlock()

    let frames = samples.count / channels
    guard let fmt = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: capture.sampleRate,
                                  channels: AVAudioChannelCount(channels), interleaved: false),
          let buffer = AVAudioPCMBuffer(pcmFormat: fmt, frameCapacity: AVAudioFrameCount(max(frames, 1)))
    else { fail("cannot create buffer") }
    buffer.frameLength = AVAudioFrameCount(frames)
    for c in 0..<channels {
        let dst = buffer.floatChannelData![c]
        for f in 0..<frames { dst[f] = samples[f * channels + c] }
    }
    do {
        let settings: [String: Any] = [AVFormatIDKey: kAudioFormatLinearPCM, AVSampleRateKey: capture.sampleRate,
                                       AVNumberOfChannelsKey: channels, AVLinearPCMBitDepthKey: 16,
                                       AVLinearPCMIsFloatKey: false]
        let file = try AVAudioFile(forWriting: outURL, settings: settings)
        try file.write(from: buffer)
    } catch { fail("write failed: \(error)") }

    print(String(format: "wrote %@: %d frames (%.1f s), peak %.4f %@", outURL.path, frames,
                 Double(frames) / capture.sampleRate, maxPeak,
                 maxPeak == 0 ? "(SILENT: permission missing or nothing playing)" : ""))

default:
    fail("unknown command \(args[1])")
}
