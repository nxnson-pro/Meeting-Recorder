// swift-tools-version:5.9
// macOS audio bridge for Meeting Recorder.
// - MRBridge: Core Audio process-tap capture (macOS 14.2+), later exported to Rust via @_cdecl.
// - tap-spike: small CLI used to validate that Teams audio can be captured.
import PackageDescription

let package = Package(
    name: "MRBridge",
    platforms: [.macOS("14.2")],
    products: [
        .library(name: "MRBridge", type: .static, targets: ["MRBridge"]),
        .executable(name: "tap-spike", targets: ["tap-spike"]),
    ],
    targets: [
        .target(name: "MRBridge"),
        .executableTarget(name: "tap-spike", dependencies: ["MRBridge"]),
    ],
    swiftLanguageVersions: [.v5]
)
