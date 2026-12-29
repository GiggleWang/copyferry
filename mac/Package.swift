// swift-tools-version: 6.0
import PackageDescription

// Build through scripts/mac.sh, which builds the Rust library first.
let package = Package(
    name: "Copyferry",
    platforms: [.macOS(.v14)],
    targets: [
        .target(name: "CCopyferry"),
        .target(
            name: "CopyferryKit",
            dependencies: ["CCopyferry"],
            linkerSettings: [
                .linkedLibrary("copyferry_ffi"), .linkedFramework("AppKit"),
                .linkedFramework("Security"), .linkedFramework("SystemConfiguration"),
            ]
        ),
        .executableTarget(name: "Copyferry", dependencies: ["CopyferryKit"]),
        .testTarget(name: "CopyferryKitTests", dependencies: ["CopyferryKit"]),
    ]
)
