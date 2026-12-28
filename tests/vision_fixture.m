// Reuse the Vision crate's generated samples without linking test drawing
// frameworks into the agent or requiring screen recording permission.
#import <ImageIO/ImageIO.h>
#import "../crates/crisp-vision/tests/fixtures.m"

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc != 3) return 1;
        CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
        CGContextRef bitmap = CGBitmapContextCreate(NULL, 1400, 820, 8, 5600, space,
            kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst);
        CGColorSpaceRelease(space);
        if (!bitmap) return 1;
        for (int n = 1; n <= 2; n++) {
            if (!crisp_vision_fixture(CGBitmapContextGetData(bitmap), 1400, 820, 5600, n == 2)) return 1;
            NSURL *url = [NSURL fileURLWithPath:[NSString stringWithUTF8String:argv[n]]];
            CGImageDestinationRef file = CGImageDestinationCreateWithURL(
                (__bridge CFURLRef)url, CFSTR("public.png"), 1, NULL);
            CGImageRef image = CGBitmapContextCreateImage(bitmap);
            if (!file || !image) return 1;
            CGImageDestinationAddImage(file, image, NULL);
            bool ok = CGImageDestinationFinalize(file);
            CGImageRelease(image);
            CFRelease(file);
            if (!ok) return 1;
        }
        CGContextRelease(bitmap);
        return 0;
    }
}
