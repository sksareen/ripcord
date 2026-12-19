// swift-tools-version:5.9
import PackageDescription

// The Ripcord menu bar app. RipcordKit is everything that needs no screen: the wire protocol,
// the engine process, and the state the windows draw. It builds and is tested on Linux too.
// The Ripcord target is the AppKit shell around it and only does anything on macOS.
let package = Package(
    name: "Ripcord",
    platforms: [.macOS(.v13)],
    products: [
        .library(name: "RipcordKit", targets: ["RipcordKit"]),
        .executable(name: "Ripcord", targets: ["Ripcord"]),
    ],
    targets: [
        .target(name: "RipcordKit"),
        .executableTarget(name: "Ripcord", dependencies: ["RipcordKit"]),
        .testTarget(
            name: "RipcordKitTests",
            dependencies: ["RipcordKit"],
            exclude: ["Fixtures"]
        ),
    ]
)
