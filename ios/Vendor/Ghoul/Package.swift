// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Ghoul",
    platforms: [.iOS(.v18)],
    products: [.library(name: "Ghoul", targets: ["Ghoul"])],
    targets: [.target(name: "Ghoul")],
    swiftLanguageModes: [.v5]
)
