// Draws the application's icon. Usage: swift icon.swift SIZE FILE
import AppKit

let size = Int(CommandLine.arguments[1])!
let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8, samplesPerPixel: 4,
    hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
let context = NSGraphicsContext.current!.cgContext
let scale = CGFloat(size) / 1024
context.scaleBy(x: scale, y: scale)

func colour(_ hex: Int, _ alpha: CGFloat = 1) -> NSColor {
    NSColor(srgbRed: CGFloat(hex >> 16 & 255) / 255, green: CGFloat(hex >> 8 & 255) / 255,
            blue: CGFloat(hex & 255) / 255, alpha: alpha)
}
func circle(_ x: CGFloat, _ y: CGFloat, _ r: CGFloat) -> NSBezierPath {
    NSBezierPath(ovalIn: NSRect(x: x - r, y: y - r, width: 2 * r, height: 2 * r))
}

let body = NSBezierPath(roundedRect: NSRect(x: 100, y: 100, width: 824, height: 824), xRadius: 186, yRadius: 186)
context.saveGState()
context.setShadow(offset: CGSize(width: 0, height: -10 * scale), blur: 24 * scale, color: colour(0, 0.45).cgColor)
colour(0x13161C).setFill()
body.fill()
context.restoreGState()
NSGradient(starting: colour(0x2A3344), ending: colour(0x0B0D10))!.draw(in: body, angle: -90)

// Four views, one of them the lens.
context.saveGState()
body.addClip()
let tiles: [(CGFloat, CGFloat, Int)] = [(204, 524, 0x1C212B), (524, 524, 0x1C212B), (204, 204, 0x1C212B), (524, 204, 0x1C212B)]
for (x, y, fill) in tiles {
    let tile = NSBezierPath(roundedRect: NSRect(x: x, y: y, width: 296, height: 296), xRadius: 56, yRadius: 56)
    colour(fill).setFill()
    tile.fill()
    colour(0xFFFFFF, 0.10).setStroke()
    tile.lineWidth = 4
    tile.stroke()
}
context.restoreGState()

colour(0x0B0D10).setFill()
circle(512, 512, 262).fill()
NSGradient(starting: colour(0x6AA5FF), ending: colour(0x1D5FD6))!.draw(in: circle(512, 512, 226), angle: -70)
colour(0x0B0D10).setFill()
circle(512, 512, 158).fill()
NSGradient(starting: colour(0x27406E), ending: colour(0x0E1626))!.draw(in: circle(512, 512, 126), angle: -60)
colour(0xFFFFFF, 0.85).setFill()
circle(464, 566, 30).fill()
colour(0xFFFFFF, 0.35).setFill()
circle(556, 462, 15).fill()
colour(0x0B0D10).setFill()
circle(736, 736, 66).fill()
colour(0xEF4444).setFill()
circle(736, 736, 44).fill()

try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[2]))
