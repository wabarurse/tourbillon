import AppKit
func render(_ px: Int) -> Data {
  let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
  NSGraphicsContext.saveGraphicsState()
  NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
  let s = CGFloat(px) / 1024
  let body = NSRect(x: 100*s, y: 100*s, width: 824*s, height: 824*s)
  let g = NSGradient(starting: NSColor(white: 0.16, alpha: 1), ending: NSColor(white: 0.04, alpha: 1))!
  let bp = NSBezierPath(roundedRect: body, xRadius: 185*s, yRadius: 185*s)
  g.draw(in: bp, angle: -90)
  NSColor(white: 1, alpha: 0.08).setStroke(); bp.lineWidth = 4*s; bp.stroke()
  // the island: black shape hanging from the top edge with a white search row
  NSGraphicsContext.current?.saveGraphicsState()
  bp.addClip()
  let island = NSBezierPath(roundedRect: NSRect(x: 232*s, y: 560*s, width: 560*s, height: 420*s), xRadius: 90*s, yRadius: 90*s)
  NSColor.black.setFill(); island.fill()
  NSColor(white: 1, alpha: 0.9).setFill()
  NSBezierPath(roundedRect: NSRect(x: 300*s, y: 640*s, width: 300*s, height: 34*s), xRadius: 17*s, yRadius: 17*s).fill()
  NSColor(white: 1, alpha: 0.35).setFill()
  NSBezierPath(roundedRect: NSRect(x: 620*s, y: 640*s, width: 100*s, height: 34*s), xRadius: 17*s, yRadius: 17*s).fill()
  NSGraphicsContext.current?.restoreGraphicsState()
  // ✦
  let star = "✦" as NSString
  let attrs: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: 300*s, weight: .bold), .foregroundColor: NSColor.white]
  let sz = star.size(withAttributes: attrs)
  star.draw(at: NSPoint(x: 512*s - sz.width/2, y: 330*s - sz.height/2), withAttributes: attrs)
  NSGraphicsContext.restoreGraphicsState()
  return rep.representation(using: .png, properties: [:])!
}
let dir = "AppIcon.iconset"
try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
for (n, px) in [("16x16",16),("16x16@2x",32),("32x32",32),("32x32@2x",64),("128x128",128),("128x128@2x",256),("256x256",256),("256x256@2x",512),("512x512",512),("512x512@2x",1024)] {
  try! render(px).write(to: URL(fileURLWithPath: "\(dir)/icon_\(n).png"))
}
