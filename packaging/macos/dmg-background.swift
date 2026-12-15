import AppKit

// The icon centers are 130 and 382 in the 512-point Finder layout.
let size = CGSize(width: 512, height: 170)
let scale = 2
let bitmap = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: Int(size.width) * scale,
    pixelsHigh: Int(size.height) * scale,
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
)!
let context = NSGraphicsContext(bitmapImageRep: bitmap)!.cgContext
context.scaleBy(x: CGFloat(scale), y: CGFloat(scale))
context.clear(CGRect(origin: .zero, size: size))

let midX = size.width / 2
let midY: CGFloat = 62
context.move(to: CGPoint(x: midX - 23, y: midY))
context.addLine(to: CGPoint(x: midX + 23, y: midY))
context.move(to: CGPoint(x: midX + 12, y: midY + 10))
context.addLine(to: CGPoint(x: midX + 23, y: midY))
context.addLine(to: CGPoint(x: midX + 12, y: midY - 10))
context.setLineWidth(3)
context.setLineCap(.round)
context.setLineJoin(.round)
context.setStrokeColor(red: 0.36, green: 0.40, blue: 0.70, alpha: 1)
context.strokePath()

bitmap.size = size
let png = bitmap.representation(using: .png, properties: [:])!
try png.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
