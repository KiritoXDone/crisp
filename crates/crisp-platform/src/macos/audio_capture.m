// ScreenCaptureKit system output only. No microphone, display image output,
// raw Rust pointer or pathname ever enters the callback queue.
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <CoreMedia/CoreMedia.h>
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <unistd.h>

extern int crisp_preflight(void);

static const int32_t rate = 48000;

static int16_t pcm(float value) {
    if (!isfinite(value)) return 0;
    return (int16_t)lrintf(fmaxf(-32768.f, fminf(32767.f, value * 32768.f)));
}

// ScreenCaptureKit may supply planar or packed floats.
static bool write_pcm(int fd, const float *left, const float *right,
                      size_t frames, int64_t first) {
    if (first > INT64_MAX / 4 - (int64_t)frames) return false;
    size_t cursor = 0;
    int16_t output[1024 * 2];
    while (cursor < frames) {
        size_t count = MIN(frames - cursor, 1024);
        for (size_t i = 0; i < count; ++i) {
            size_t n = cursor + i;
            output[i * 2] = pcm(right ? left[n] : left[2 * n]);
            output[i * 2 + 1] = pcm(right ? right[n] : left[2 * n + 1]);
        }
        off_t offset = (first + (int64_t)cursor) * 4;
        size_t bytes = count * 4;
        for (size_t written = 0; written < bytes;) {
            ssize_t n = pwrite(fd, (const char *)output + written, bytes - written, offset + written);
            if (n < 0 && errno == EINTR) continue;
            if (n <= 0) return false;
            written += n;
        }
        cursor += count;
    }
    return true;
}

API_AVAILABLE(macos(14.0))
@interface CrispAudio : NSObject <SCStreamOutput, SCStreamDelegate> {
@public
    int fd;
    int64_t firstFrame;
    CMTime origin;
    dispatch_queue_t queue;
    SCStream *capture;
}
@property(atomic) BOOL failed;
- (void)stop;
@end

@implementation CrispAudio
- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    self.failed = YES;
}

- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sample
        ofType:(SCStreamOutputType)type {
    if (type == SCStreamOutputTypeAudio) [self receive:sample];
}

- (void)receive:(CMSampleBufferRef)sample {
    if (fd < 0 || self.failed || !CMTIME_IS_NUMERIC(origin)) return;
    CMFormatDescriptionRef desc = CMSampleBufferGetFormatDescription(sample);
    const AudioStreamBasicDescription *asbd = desc ?
        CMAudioFormatDescriptionGetStreamBasicDescription(desc) : NULL;
    CMTime pts = CMSampleBufferGetPresentationTimeStamp(sample);
    CMItemCount count = CMSampleBufferGetNumSamples(sample);
    if (!count || !CMSampleBufferDataIsReady(sample)) return;
    bool planar = asbd && (asbd->mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0;
    if (!asbd || count < 0 || (asbd->mFormatFlags & kAudioFormatFlagIsBigEndian) ||
        asbd->mFormatID != kAudioFormatLinearPCM || !(asbd->mFormatFlags & kAudioFormatFlagIsFloat) ||
        asbd->mBytesPerFrame != (planar ? 4 : 8) ||
        asbd->mBitsPerChannel != 32 || asbd->mSampleRate != rate || asbd->mChannelsPerFrame != 2 ||
        !CMTIME_IS_NUMERIC(pts) || count > rate) {
        self.failed = YES;
        return;
    }
    // PTS uses the host clock. Keep genuine gaps, without baking callback
    // scheduling delays into the soundtrack or admitting pre-roll on resume.
    CMTime elapsed = CMTimeConvertScale(CMTimeSubtract(pts, origin), rate, kCMTimeRoundingMethod_Default);
    CMTime now = CMClockGetTime(CMClockGetHostTimeClock());
    if (!CMTIME_IS_NUMERIC(elapsed) || CMTimeGetSeconds(CMTimeSubtract(pts, now)) > 1 ||
        elapsed.value > INT64_MAX - firstFrame) {
        self.failed = YES;
        return;
    }
    if (elapsed.value <= -count) return;
    struct { UInt32 n; AudioBuffer channels[2]; } buffers = {0};
    CMBlockBufferRef backing = NULL;
    // CoreMedia can reject a two-buffer capacity for a packed, single-buffer
    // packet (kCMSampleBufferError_ArrayTooSmall). Pass the exact list size.
    size_t bytes = planar ? sizeof(buffers) : sizeof(AudioBufferList);
    OSStatus status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sample, NULL, (AudioBufferList *)&buffers, bytes, NULL, NULL,
        kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment, &backing);
    bool valid = status == 0 && buffers.n == (planar ? 2 : 1);
    for (unsigned i = 0; valid && i < buffers.n; ++i) {
        AudioBuffer b = buffers.channels[i];
        valid = b.mData && b.mNumberChannels == (planar ? 1 : 2) &&
                b.mDataByteSize >= count * sizeof(float) * b.mNumberChannels;
    }
    size_t skip = elapsed.value < 0 ? (size_t)-elapsed.value : 0;
    if (!valid || !write_pcm(fd,
            (const float *)buffers.channels[0].mData + skip * (planar ? 1 : 2),
            planar ? (const float *)buffers.channels[1].mData + skip : NULL,
            count - skip, firstFrame + (elapsed.value < 0 ? 0 : elapsed.value))) {
        self.failed = YES;
    }
    if (backing) CFRelease(backing);
}

- (void)stop {
    SCStream *stream = capture;
    capture = nil;
    [stream removeStreamOutput:self type:SCStreamOutputTypeAudio error:nil];
    [stream stopCaptureWithCompletionHandler:nil];
    // No further sample handler may use the descriptor after this barrier.
    dispatch_sync(queue, ^{
        if (self->fd >= 0) close(self->fd);
        self->fd = -1;
    });
}
@end

static bool denied(NSError *error) {
    return [error.domain isEqualToString:SCStreamErrorDomain] && error.code == SCStreamErrorUserDeclined;
}

int crisp_audio_start(uint32_t display, int fd, uint64_t first, void **out) {
    @autoreleasepool {
        if (@available(macOS 14.0, *)) {
            if (crisp_preflight() != 1) return -1;
            if (first > INT64_MAX / 4) return -3;
            dispatch_semaphore_t done = dispatch_semaphore_create(0);
            __block SCDisplay *target = nil;
            __block NSError *failure = nil;
            [SCShareableContent getShareableContentExcludingDesktopWindows:NO onScreenWindowsOnly:YES
                completionHandler:^(SCShareableContent *content, NSError *error) {
                    failure = error;
                    for (SCDisplay *d in content.displays) {
                        if (d.displayID == display) { target = d; break; }
                    }
                    dispatch_semaphore_signal(done);
                }];
            if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 4 * NSEC_PER_SEC))) return -2;
            if (failure || !target) return denied(failure) ? -1 : -3;
            SCStreamConfiguration *config = [SCStreamConfiguration new];
            config.capturesAudio = YES;
            config.excludesCurrentProcessAudio = YES;
            config.sampleRate = rate;
            config.channelCount = 2;
            config.width = config.height = 2;
            config.minimumFrameInterval = CMTimeMake(1, 1);
            SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:target excludingWindows:@[]];
            CrispAudio *session = [CrispAudio new];
            session->fd = fcntl(fd, F_DUPFD_CLOEXEC, 0);
            if (session->fd < 0) return -3;
            session->firstFrame = (int64_t)first;
            session->queue = dispatch_queue_create("crisp.system-audio", DISPATCH_QUEUE_SERIAL);
            session->capture = [[SCStream alloc] initWithFilter:filter configuration:config delegate:session];
            if (![session->capture addStreamOutput:session type:SCStreamOutputTypeAudio
                              sampleHandlerQueue:session->queue error:&failure]) {
                [session stop];
                return denied(failure) ? -1 : -3;
            }
            [session->capture startCaptureWithCompletionHandler:^(NSError *error) {
                failure = error;
                dispatch_semaphore_signal(done);
            }];
            bool timeout = dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 4 * NSEC_PER_SEC));
            if (timeout || failure) {
                [session stop];
                return timeout ? -2 : denied(failure) ? -1 : -3;
            }
            dispatch_sync(session->queue, ^{
                session->origin = CMClockGetTime(CMClockGetHostTimeClock());
            });
            *out = (void *)CFBridgingRetain(session);
            return 0;
        }
        return -3;
    }
}

bool crisp_audio_failed(void *handle) {
    if (@available(macOS 14.0, *)) return ((__bridge CrispAudio *)handle).failed;
    return true;
}

bool crisp_audio_stop(void *handle) {
    @autoreleasepool {
        if (@available(macOS 14.0, *)) {
            CrispAudio *session = CFBridgingRelease(handle);
            [session stop];
            return !session.failed;
        }
        return false;
    }
}
