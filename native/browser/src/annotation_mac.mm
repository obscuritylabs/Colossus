#include "annotation_win.h"
#import <Cocoa/Cocoa.h>
#include <algorithm>
#include <cmath>

namespace colossus {
// Draw into the same bounded BGRA copy used by both the presentation channel
// and the annotated PNG encoder. Never change the page or its input surface.
void AnnotationOverlay::Paint(std::vector<uint8_t>& pixels, uint32_t width, uint32_t height,
                              double scale, Clock::time_point now) const {
  if (marks_.empty() || now >= deadline_ || !width || !height || width > 4096 || height > 4096 ||
      !std::isfinite(scale) || scale < .5 || scale > 4 ||
      pixels.size() != uint64_t(width) * height * 4 || pixels.size() > 16 * 1024 * 1024) return;
  @autoreleasepool {
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    if (!space) return;
    const auto flags = static_cast<CGBitmapInfo>(kCGImageAlphaPremultipliedFirst) |
                       static_cast<CGBitmapInfo>(kCGBitmapByteOrder32Little);
    CGContextRef image = CGBitmapContextCreate(pixels.data(), width, height, 8,
                                                width * 4, space, flags);
    CGColorSpaceRelease(space);
    if (!image) return;
    [NSGraphicsContext saveGraphicsState];
    [NSGraphicsContext setCurrentContext:[NSGraphicsContext graphicsContextWithCGContext:image flipped:NO]];
    CGContextScaleCTM(image, scale, scale);
    NSArray<NSColor*>* colors = @[NSColor.systemBlueColor, NSColor.systemRedColor,
                                  NSColor.systemGreenColor, NSColor.systemOrangeColor];
    NSDictionary* style = @{NSFontAttributeName:[NSFont boldSystemFontOfSize:13],
                            NSForegroundColorAttributeName:NSColor.whiteColor};
    for (const auto& mark : marks_) {
      const CGFloat top = height / scale - mark.top;
      [colors[mark.color] set];
      NSFrameRectWithWidth(NSMakeRect(mark.left, top-mark.height, mark.width, mark.height), 3);
      if (!mark.label_units) continue;
      NSString* label = [NSString stringWithCharacters:mark.label length:mark.label_units];
      const NSSize size = [label sizeWithAttributes:style];
      const NSRect box = NSMakeRect(mark.left, std::min(top, height/scale-size.height-4),
          size.width+8, size.height+4);
      NSRectFill(box);
      [label drawInRect:NSInsetRect(box,4,2) withAttributes:style];
    }
    [NSGraphicsContext restoreGraphicsState];
    CGContextRelease(image);
  }
}
}
