#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>
#import <Vision/Vision.h>
#include <sys/mman.h>

// Vision can retain its provider past performRequests. Never lend a Rust
// slice to CoreGraphics after the call or pin a full frame on the heap.
static void releasePixels(void *info, const void *data, size_t size) {
    (void)info;
    munmap((void *)data, size);
}

static CGImageRef makeImage(const uint8_t *pixels, size_t width, size_t height, size_t stride) {
    // The Rust entry point checks stride, multiplication and mapping length.
    size_t size = height * stride;
    void *copy = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_ANON | MAP_PRIVATE, -1, 0);
    if (copy == MAP_FAILED) return NULL;
    memcpy(copy, pixels, size);
    CGDataProviderRef provider = CGDataProviderCreateWithData(NULL, copy, size, releasePixels);
    if (!provider) {
        munmap(copy, size);
        return NULL;
    }
    CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
    CGImageRef image = CGImageCreate(width, height, 8, 32, stride, space,
                                     kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst,
                                     provider, NULL, false, kCGRenderingIntentDefault);
    CGColorSpaceRelease(space);
    CGDataProviderRelease(provider);
    return image;
}

// A NULL symbology identifies OCR. The callback consumes both strings inline.
// Length is explicit because a barcode payload can contain embedded NULs.
typedef void (*Emit)(void *, const char *, size_t, const char *, double, double, double, double, float, const void *);

static void emitResult(Emit emit, void *context, NSString *text, NSString *symbology,
                       CGRect bounds, float confidence, VNRecognizedText *candidate) {
    if (!text || !text.UTF8String) return;
    emit(context, text.UTF8String, [text lengthOfBytesUsingEncoding:NSUTF8StringEncoding],
         symbology.UTF8String, bounds.origin.x, bounds.origin.y,
         bounds.size.width, bounds.size.height, confidence, (__bridge const void *)candidate);
}

// Only valid during emitResult. NSString ranges count UTF-16 code units.
// Contain exceptions here so none can unwind through the Rust callback.
bool crisp_vision_range(const void *candidate, size_t start, size_t length, double bounds[4]) {
    @try {
        VNRecognizedText *text = (__bridge VNRecognizedText *)candidate;
        if (!text || start >= text.string.length || length > text.string.length - start) return false;
        VNRectangleObservation *box = [text boundingBoxForRange:NSMakeRange(start, length) error:NULL];
        if (!box) return false;
        CGRect rect = box.boundingBox;
        bounds[0] = rect.origin.x;
        bounds[1] = rect.origin.y;
        bounds[2] = rect.size.width;
        bounds[3] = rect.size.height;
        return true;
    } @catch (NSException *exception) {
        return false;
    }
}

static bool fail(char *message, size_t capacity, NSString *description) {
    snprintf(message, capacity, "%s", description.UTF8String ?: "Vision request failed");
    return false;
}

bool crisp_vision_run(const uint8_t *pixels, uint32_t width, uint32_t height, uint32_t stride,
                      bool barcodes, const char *const *languages, size_t count,
                      void *context, Emit emit, char *message, size_t capacity) {
    @autoreleasepool {
        CGImageRef image = makeImage(pixels, width, height, stride);
        if (!image) return fail(message, capacity, @"Failed to create BGRA image");
        @try {
            VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithCGImage:image
                                                                                  options:@{}];
            NSError *error = nil;
            if (barcodes) {
                VNDetectBarcodesRequest *request = [VNDetectBarcodesRequest new];
                // Rust handles standard QR on every platform. Keep Micro QR and other codes.
                NSMutableArray *extra = [request.symbologies mutableCopy];
                [extra removeObject:VNBarcodeSymbologyQR];
                request.symbologies = extra;
                if (![handler performRequests:@[request] error:&error])
                    return fail(message, capacity, error.localizedDescription);
                for (VNBarcodeObservation *code in request.results) {
                    emitResult(emit, context, code.payloadStringValue, code.symbology,
                               code.boundingBox, code.confidence, nil);
                }
            } else {
                VNRecognizeTextRequest *request = [VNRecognizeTextRequest new];
                request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
                request.usesLanguageCorrection = YES;
                if (count) {
                    NSMutableArray<NSString *> *tags = [NSMutableArray arrayWithCapacity:count];
                    for (size_t i = 0; i < count; i++)
                        [tags addObject:[NSString stringWithUTF8String:languages[i]]];
                    request.recognitionLanguages = tags;
                } else if (@available(macOS 14.0, *)) {
                    request.automaticallyDetectsLanguage = YES;
                } else {
                    request.recognitionLanguages = @[@"zh-Hans", @"zh-Hant", @"en-US"];
                }
                if (![handler performRequests:@[request] error:&error])
                    return fail(message, capacity, error.localizedDescription);
                for (VNRecognizedTextObservation *line in request.results) {
                    VNRecognizedText *best = [line topCandidates:1].firstObject;
                    emitResult(emit, context, best.string, nil, line.boundingBox, best.confidence, best);
                }
            }
            return true;
        } @catch (NSException *exception) {
            return fail(message, capacity, exception.reason);
        } @finally {
            CGImageRelease(image);
        }
    }
}
