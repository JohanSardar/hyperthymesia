#!/usr/bin/env swift
// Read a one-time pairing link from stdin so it never appears in process arguments.
import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import ImageIO
import UniformTypeIdentifiers

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(EXIT_FAILURE)
}

let options = Array(CommandLine.arguments.dropFirst())
guard options.isEmpty || (options.count == 2 && options[0] == "--png") else {
    fail("Usage: swift ios/pair-qr.swift [--png output.png] < link.txt")
}

guard let input = readLine()?.trimmingCharacters(in: .whitespacesAndNewlines),
      let link = URLComponents(string: input), link.scheme == "hyperthymesia", link.host == "pair",
      let items = link.queryItems, items.count == 2,
      let code = items.first(where: { $0.name == "code" })?.value,
      code.utf8.count == 64, code.allSatisfy(\.isHexDigit),
      let address = items.first(where: { $0.name == "server" })?.value,
      let url = URL(string: address), let host = url.host, !host.isEmpty,
      url.user == nil, url.password == nil, url.query == nil, url.fragment == nil,
      url.scheme == "https" || (url.scheme == "http" && ["127.0.0.1", "[::1]", "localhost"].contains(host))
else { fail("Expected a Hyperthymesia phone pairing link on stdin.") }

let generator = CIFilter.qrCodeGenerator()
generator.message = Data(input.utf8)
generator.correctionLevel = "M"
guard let codeImage = generator.outputImage else { fail("Unable to encode the pairing link.") }
let context = CIContext(options: [.useSoftwareRenderer: true])
// Four quiet modules on every side, as specified for QR symbols.
let background = CIImage(color: .white).cropped(to: codeImage.extent.insetBy(dx: -4, dy: -4))
let image = codeImage.composited(over: background)
if options.isEmpty {
    let side = Int(image.extent.width)
    var pixels = [UInt8](repeating: 255, count: side * (side + 1))
    context.render(image, toBitmap: &pixels, rowBytes: side, bounds: image.extent,
                   format: .L8, colorSpace: CGColorSpaceCreateDeviceGray())
    for y in stride(from: 0, to: side, by: 2) {
        var row = "\u{1B}[30;107m"
        for x in 0..<side {
            let upper = pixels[y * side + x] == 0
            let lower = pixels[(y + 1) * side + x] == 0
            row += upper ? (lower ? "█" : "▀") : (lower ? "▄" : " ")
        }
        print(row + "\u{1B}[0m")
    }
} else {
    let enlarged = image.transformed(by: .init(scaleX: 12, y: 12))
    let output = URL(fileURLWithPath: options[1])
    let data = NSMutableData()
    guard let cg = context.createCGImage(enlarged, from: enlarged.extent),
          let destination = CGImageDestinationCreateWithData(data, UTType.png.identifier as CFString, 1, nil)
    else { fail("Cannot create the QR image.") }
    CGImageDestinationAddImage(destination, cg, nil)
    guard CGImageDestinationFinalize(destination) else { fail("Cannot finish the QR image.") }
    umask(0o077)
    do { try (data as Data).write(to: output, options: [.withoutOverwriting]) }
    catch { fail(error.localizedDescription) }
}
