// Draws AppIcon.icns: a clipboard as a ferry on two waves.
//   swift mac/Resources/icon.swift mac/Resources/AppIcon.icns
import AppKit

func draw(_ pixels: Int) -> Data {
    let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels, bitsPerSample: 8,
        samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
        bytesPerRow: 0, bitsPerPixel: 0)!
    let context = NSGraphicsContext(bitmapImageRep: rep)!
    NSGraphicsContext.current = context
    context.cgContext.scaleBy(x: CGFloat(pixels) / 1024, y: CGFloat(pixels) / 1024)

    func box(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ r: CGFloat) -> NSBezierPath {
        NSBezierPath(roundedRect: NSRect(x: x, y: y, width: w, height: h), xRadius: r, yRadius: r)
    }
    func color(_ hex: Int) -> NSColor {
        NSColor(
            srgbRed: CGFloat(hex >> 16 & 255) / 255, green: CGFloat(hex >> 8 & 255) / 255,
            blue: CGFloat(hex & 255) / 255, alpha: 1)
    }
    let tile = box(100, 100, 824, 824, 186)
    NSGradient(starting: color(0x0B4F6C), ending: color(0x1C8AA8))!.draw(in: tile, angle: 90)
    tile.addClip()

    color(0xF7F3E8).setFill()
    box(342, 330, 340, 430, 40).fill()
    color(0xE2543B).setFill()
    box(432, 712, 160, 84, 30).fill()
    color(0x9FB8BC).setFill()
    for (y, width) in [(620, 220), (550, 220), (480, 140)] as [(CGFloat, CGFloat)] {
        box(402, y, width, 28, 14).fill()
    }

    func wave(_ y: CGFloat, _ shift: CGFloat, _ fill: NSColor) {
        let path = NSBezierPath()
        path.move(to: NSPoint(x: 0, y: 0))
        path.line(to: NSPoint(x: 0, y: y))
        for x in stride(from: CGFloat(0), through: 1024, by: 8) {
            path.line(to: NSPoint(x: x, y: y + 26 * sin((x + shift) / 1024 * 6 * .pi)))
        }
        path.line(to: NSPoint(x: 1024, y: 0))
        path.close()
        fill.setFill()
        path.fill()
    }
    wave(388, 0, color(0x5CC3D6))
    wave(290, 170, color(0xBCE7EC))
    return rep.representation(using: .png, properties: [:])!
}

let set = FileManager.default.temporaryDirectory.appending(path: "AppIcon.iconset")
try? FileManager.default.removeItem(at: set)
try FileManager.default.createDirectory(at: set, withIntermediateDirectories: true)
for size in [16, 32, 128, 256, 512] {
    try draw(size).write(to: set.appending(path: "icon_\(size)x\(size).png"))
    try draw(size * 2).write(to: set.appending(path: "icon_\(size)x\(size)@2x.png"))
}
let tool = try Process.run(
    URL(filePath: "/usr/bin/iconutil"),
    arguments: ["-c", "icns", set.path, "-o", CommandLine.arguments[1]])
tool.waitUntilExit()
exit(tool.terminationStatus)
