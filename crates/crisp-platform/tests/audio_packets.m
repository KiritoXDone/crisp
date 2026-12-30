// Deliver actual CoreMedia sample buffers to the production callback without
// opening any user device. The two layouts require different buffer-list sizes.
#import "../src/macos/audio_capture.m"
#include <assert.h>
int crisp_preflight(void) { abort(); }

static void deliver(CrispAudio *sink, int64_t first, bool planar) API_AVAILABLE(macos(14.0));
static void deliver(CrispAudio *sink, int64_t first, bool planar) {
    AudioStreamBasicDescription asbd = {
        .mSampleRate = 48000, .mFormatID = kAudioFormatLinearPCM,
        .mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked | (planar ? kAudioFormatFlagIsNonInterleaved : 0),
        .mBitsPerChannel = 32, .mChannelsPerFrame = 2, .mFramesPerPacket = 1,
        .mBytesPerPacket = planar ? 4 : 8, .mBytesPerFrame = planar ? 4 : 8
    };
    CMAudioFormatDescriptionRef format = NULL;
    assert(!CMAudioFormatDescriptionCreate(NULL, &asbd, 0, NULL, 0, NULL, NULL, &format));
    CMBlockBufferRef block = NULL;
    float data[] = {1.f, 0.25f, -2.f, 0.5f, -0.25f, NAN};
    assert(!CMBlockBufferCreateWithMemoryBlock(NULL, data, sizeof(data), kCFAllocatorNull, NULL, 0, sizeof(data), 0, &block));
    CMSampleTimingInfo timing = { CMTimeMake(1, 48000), CMTimeAdd(sink->origin, CMTimeMake(first, 48000)), kCMTimeInvalid };
    CMSampleBufferRef sample = NULL;
    size_t bytes = 8;
    assert(!CMSampleBufferCreateReady(NULL, block, format, 3, 1, &timing, planar ? 0 : 1, planar ? NULL : &bytes, &sample));
    [sink receive:sample];
    assert(!sink.failed);
    CFRelease(sample);
    CFRelease(block);
    CFRelease(format);
}
int main(void) {
    @autoreleasepool {
        if (@available(macOS 14.0, *)) {
            FILE *f = tmpfile();
            assert(f);
            CrispAudio *s = [CrispAudio new];
            s->fd = fileno(f);
            s->firstFrame = 1;
            s->origin = CMTimeConvertScale(CMClockGetTime(CMClockGetHostTimeClock()), 48000, kCMTimeRoundingMethod_Default);
            // Skip the first (pre-resume) sample and preserve a one-frame gap.
            deliver(s, -1, true);
            deliver(s, 3, false);
            int16_t expected[] = {0,0, 8192,-8192, -32768,0, 0,0, 32767,8192, -32768,16384, -8192,0};
            int16_t actual[14] = {};
            assert(pread(fileno(f),actual,sizeof(actual),0)==sizeof(actual));
            assert(memcmp(actual,expected,sizeof(actual))==0);
            fclose(f);
        }
    }
    return 0;
}
