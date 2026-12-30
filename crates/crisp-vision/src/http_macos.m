#import <Foundation/Foundation.h>

// A completion-handler data task would buffer the entire response before
// checking the cap. Keep all asynchronous state in the serial delegate.
@interface CrispTranslationTask : NSObject <NSURLSessionDataDelegate>
@property(nonatomic, strong) NSMutableData *body;
@property(nonatomic, strong) dispatch_semaphore_t done;
@property(nonatomic) NSUInteger limit;
@property(nonatomic) int status;
@end

@implementation CrispTranslationTask
- (void)URLSession:(NSURLSession *)session task:(NSURLSessionTask *)task
    willPerformHTTPRedirection:(NSHTTPURLResponse *)response
    newRequest:(NSURLRequest *)request
    completionHandler:(void (^)(NSURLRequest *))completionHandler {
    completionHandler(nil);
}

- (void)URLSession:(NSURLSession *)session dataTask:(NSURLSessionDataTask *)task
    didReceiveData:(NSData *)data {
    if (data.length > self.limit - self.body.length) {
        [task cancel];
        return;
    }
    [self.body appendData:data];
}

- (void)URLSession:(NSURLSession *)session task:(NSURLSessionTask *)task
    didCompleteWithError:(NSError *)error {
    self.status = error ? (error.code == NSURLErrorTimedOut ? -2 : -1)
                        : (int)((NSHTTPURLResponse *)task.response).statusCode;
    dispatch_semaphore_signal(self.done);
}
@end

int crisp_translate_https(const char *url, const char *const *headers, size_t header_count, const char *body,
                          double seconds, uint8_t *out, size_t capacity, size_t *length) {
    @autoreleasepool {
        NSURL *endpoint = [NSURL URLWithString:@(url)];
        if (!endpoint || ![endpoint.scheme isEqualToString:@"https"]) return -1;
        NSMutableURLRequest *request = [NSMutableURLRequest requestWithURL:endpoint];
        if (body) {
            request.HTTPMethod = @"POST";
            request.HTTPBody = [NSData dataWithBytes:body length:strlen(body)];
            [request setValue:@"application/json" forHTTPHeaderField:@"Content-Type"];
        } else {
            request.HTTPMethod = @"GET";
        }
        for (size_t i = 0; i < header_count; i++) {
            [request setValue:@(headers[2*i + 1]) forHTTPHeaderField:@(headers[2*i])];
        }
        CrispTranslationTask *delegate = [CrispTranslationTask new];
        delegate.body = [NSMutableData data];
        delegate.limit = capacity;
        delegate.done = dispatch_semaphore_create(0);
        NSURLSessionConfiguration *config = NSURLSessionConfiguration.ephemeralSessionConfiguration;
        config.URLCache = nil;
        config.HTTPCookieStorage = nil;
        config.URLCredentialStorage = nil;
        config.timeoutIntervalForResource = seconds;
        NSURLSession *session = [NSURLSession sessionWithConfiguration:config
                                                             delegate:delegate delegateQueue:nil];
        [[session dataTaskWithRequest:request] resume];
        long timeout = dispatch_semaphore_wait(delegate.done,
            dispatch_time(DISPATCH_TIME_NOW, (int64_t)(seconds * NSEC_PER_SEC)));
        [session invalidateAndCancel];
        if (timeout) return -2;
        *length = delegate.body.length;
        [delegate.body getBytes:out length:*length];
        return delegate.status;
    }
}
