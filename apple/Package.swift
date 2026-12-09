// swift-tools-version: 6.0
import PackageDescription

// Swift packages of the Symaira Media apps (ADR 0012, M3). The app targets in project.yml stay
// thin; logic lives here and is tested without a simulator.
let package = Package(
    name: "SymairaMediaPackages",
    defaultLocalization: "en",
    platforms: [
        .macOS(.v15),
        .iOS(.v18),
        // tvOS (M5): the Apple TV target; the book reader stays out (spike S8).
        .tvOS(.v18)
    ],
    products: [
        .library(name: "SymmediaKit", targets: ["SymmediaKit"]),
        .library(name: "VideoPlayback", targets: ["VideoPlayback"]),
        .library(name: "MediaApp", targets: ["MediaApp"]),
        // Shared with the Apple TV Top Shelf extension: no dependencies, no resources.
        .library(name: "TopShelfKit", targets: ["TopShelfKit"]),
        .library(name: "ServerApp", targets: ["ServerApp"]),
        // Self-build app only (ADR 0007, D42): never linked by the App Store app.
        .library(name: "ProviderHistory", targets: ["ProviderHistory"]),
        // S1 measurement for s1b-probe and the Apple TV device test (G-S1).
        .library(name: "S1Measure", targets: ["S1Measure"]),
        .executable(name: "s1b-probe", targets: ["S1BProbe"])
    ],
    dependencies: [
        .package(url: "https://github.com/danieljustus/symaira-corekit.git", exact: "0.31.2")
    ],
    targets: [
        .target(
            name: "SymmediaKit",
            dependencies: [.product(name: "SymairaKeychain", package: "symaira-corekit")],
            // Demo clips (D39), built by tests/apple/demo_clips.sh.
            resources: [.copy("DemoClips"), .copy("DemoBook")]
        ),
        .target(
            name: "VideoPlayback",
            dependencies: ["SymmediaKit", .product(name: "SymairaTheme", package: "symaira-corekit")],
            resources: [.process("Resources")]
        ),
        .target(name: "TopShelfKit"),
        .target(
            name: "MediaApp",
            dependencies: ["SymmediaKit", "VideoPlayback", "TopShelfKit", .product(name: "SymairaTheme", package: "symaira-corekit")],
            resources: [.process("Resources")]
        ),
        // Provider history from WatchCore (M4 phase 6, ADR 0005, D77).
        .target(
            name: "ProviderHistory",
            dependencies: ["MediaApp", "SymmediaKit", .product(name: "SymairaTheme", package: "symaira-corekit")],
            resources: [.process("Resources")]
        ),
        // macOS server app (ADR 0008): supervises the embedded `symmedia serve`.
        .target(
            name: "ServerApp",
            dependencies: [
                .product(name: "SymairaDaemonKit", package: "symaira-corekit"),
                .product(name: "SymairaUpdateCheck", package: "symaira-corekit"),
                .product(name: "SymairaKeychain", package: "symaira-corekit"),
                .product(name: "SymairaTheme", package: "symaira-corekit"),
            ],
            resources: [.process("Resources")]
        ),
        .target(
            name: "S1Measure",
            dependencies: ["SymmediaKit", "VideoPlayback"]
        ),
        .executableTarget(
            name: "S1BProbe",
            dependencies: ["S1Measure", "SymmediaKit", "VideoPlayback"]
        ),
        .testTarget(
            name: "SymmediaKitTests",
            dependencies: ["SymmediaKit"],
            resources: [.copy("Fixtures")]
        ),
        .testTarget(
            name: "MediaAppTests",
            dependencies: ["MediaApp", "SymmediaKit", "TopShelfKit", "VideoPlayback"]
        ),
        .testTarget(
            name: "ProviderHistoryTests",
            dependencies: ["ProviderHistory", "SymmediaKit"]
        ),
        .testTarget(
            name: "ServerAppTests",
            dependencies: ["ServerApp"]
        ),
        .testTarget(
            name: "VideoPlaybackTests",
            dependencies: ["VideoPlayback", "SymmediaKit"]
        )
    ]
)
