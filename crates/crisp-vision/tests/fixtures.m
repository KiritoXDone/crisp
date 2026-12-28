// Test-only synthetic screenshots. No files, display server or capture permissions.
#import <CoreImage/CoreImage.h>
#import <CoreText/CoreText.h>
#import <Foundation/Foundation.h>

static void drawLine(CGContextRef canvas, NSString *text, CGFloat x, CGFloat baseline) {
    CTFontRef font = CTFontCreateWithName(CFSTR("PingFangSC-Regular"), 52, NULL);
    NSAttributedString *line = [[NSAttributedString alloc]
        initWithString:text
        attributes:@{(__bridge NSString *)kCTFontAttributeName: (__bridge id)font}];
    CTLineRef shaped = CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)line);
    CGContextSetTextPosition(canvas, x, baseline);
    CTLineDraw(shaped, canvas);
    CFRelease(shaped);
    CFRelease(font);
}

static bool drawCode(CGContextRef canvas, CIContext *context, NSString *payload, CGRect rect) {
    CIFilter *filter = [CIFilter filterWithName:@"CIQRCodeGenerator"];
    [filter setValue:[payload dataUsingEncoding:NSUTF8StringEncoding] forKey:@"inputMessage"];
    CIImage *image = filter.outputImage;
    if (!image) return false;
    CGImageRef code = [context createCGImage:image fromRect:image.extent];
    if (!code) return false;
    CGContextSetInterpolationQuality(canvas, kCGInterpolationNone);
    CGContextDrawImage(canvas, rect, code);
    CGImageRelease(code);
    return true;
}

bool crisp_vision_fixture(uint8_t *pixels, size_t width, size_t height, size_t stride, bool qr) {
    @autoreleasepool {
        CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
        CGContextRef canvas = CGBitmapContextCreate(pixels, width, height, 8, stride, space,
            kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst);
        CGColorSpaceRelease(space);
        if (!canvas) return false;
        CGContextSetRGBFillColor(canvas, 1, 1, 1, 1);
        CGContextFillRect(canvas, CGRectMake(0, 0, width, height));
        CGContextSetRGBFillColor(canvas, 0, 0, 0, 1);
        bool ok = true;
        if (qr) {
            CIContext *context = [CIContext contextWithOptions:@{kCIContextUseSoftwareRenderer:@YES}];
            ok = drawCode(canvas, context, @"WIFI:T:WPA;S:CrispNet;P:s3cret99;;",
                          CGRectMake(100, 350, 390, 390))
              && drawCode(canvas, context, @"https://example.com/crisp",
                          CGRectMake(850, 70, 390, 390));
        } else {
            drawLine(canvas, @"Project", 80, height - 95);
            drawLine(canvas, @"城市名称", 700, height - 95);
            drawLine(canvas, @"Email", 80, height - 390);
            drawLine(canvas, @"alice@example.com", 700, height - 390);
            drawLine(canvas, @"Status", 80, height - 740);
            drawLine(canvas, @"Ready", 700, height - 740);
        }
        CGContextRelease(canvas);
        return ok;
    }
}
