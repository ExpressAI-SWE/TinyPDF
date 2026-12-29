#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <Vision/Vision.h>

extern void tp_open(const char *);
extern void tp_line(void *, const char *, double, double, double, double);
extern const uint8_t *tp_page(void *, uint32_t, uint32_t *, uint32_t *);

#import <objc/runtime.h>

// Keep winit's lifecycle and event loop delegate. Add only the optional document
// callback it lacks, before AppKit processes the first Launch Services event.
static void openDocuments(id delegate, SEL selector, NSApplication *app, NSArray<NSURL *> *urls) {
    for (NSURL *url in urls) {
        if (url.isFileURL) tp_open(url.path.UTF8String);
    }
    [app.mainWindow makeKeyAndOrderFront:nil];
}

void tp_install(void) {
    id<NSApplicationDelegate> delegate = NSApp.delegate;
    SEL selector = @selector(application:openURLs:);
    if (delegate && ![delegate respondsToSelector:selector]) {
        struct objc_method_description method = protocol_getMethodDescription(
            @protocol(NSApplicationDelegate), selector, NO, YES);
        if (class_addMethod(object_getClass(delegate), selector, (IMP)openDocuments,
                            method.types ?: "v@:@@")) {
            // Refresh AppKit's cached optional delegate selectors.
            NSApp.delegate = nil;
            NSApp.delegate = delegate;
        }
    }
}

bool tp_speak(const char *text) {
    @autoreleasepool {
        NSString *message = [NSString stringWithUTF8String:text];
        if (message.length && !AVSpeechSynthesisVoice.speechVoices.count) return false;
        dispatch_async(dispatch_get_main_queue(), ^{
            static AVSpeechSynthesizer *voice;
            [voice stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
            if (message.length) {
                if (!voice) voice = [AVSpeechSynthesizer new];
                [voice speakUtterance:[AVSpeechUtterance speechUtteranceWithString:message]];
            }
        });
        return true;
    }
}

static CGImageRef image(const uint8_t *bytes, uint32_t w, uint32_t h) {
    CGColorSpaceRef colors = CGColorSpaceCreateDeviceRGB();
    // A print context may retain an image after drawRect returns.
    CFDataRef copy = CFDataCreate(NULL, bytes, (size_t)w*h*4);
    CGDataProviderRef provider = CGDataProviderCreateWithCFData(copy);
    CFRelease(copy);
    CGImageRef result = CGImageCreate(w,h,8,32,w*4,colors,kCGImageAlphaNoneSkipLast,
                                      provider,NULL,true,kCGRenderingIntentDefault);
    CGDataProviderRelease(provider);
    CGColorSpaceRelease(colors);
    return result;
}

bool tp_ocr(const uint8_t *data, uint32_t w, uint32_t h, void *lines) {
    @autoreleasepool {
        CGImageRef input = image(data,w,h);
        if (!input) return false;
        VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithCGImage:input options:@{}];
        CGImageRelease(input);
        VNRecognizeTextRequest *request = [VNRecognizeTextRequest new];
        request.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
        if (@available(macOS 13, *)) request.automaticallyDetectsLanguage = YES;
        if (![handler performRequests:@[request] error:nil]) return false;
        for (VNRecognizedTextObservation *item in request.results) {
            NSString *text = [item topCandidates:1].firstObject.string;
            CGRect b = item.boundingBox;
            if (text.length) tp_line(lines,text.UTF8String,b.origin.x,b.origin.y,b.size.width,b.size.height);
        }
        return true;
    }
}

@interface TPPrintView : NSView
@property void *port;
@property NSUInteger pages;
@property BOOL failed;
@end
@implementation TPPrintView
- (BOOL)knowsPageRange:(NSRangePointer)range {
    *range = NSMakeRange(1,self.pages);
    return YES;
}
- (NSRect)rectForPage:(NSInteger)page { return self.bounds; }
- (void)drawRect:(NSRect)dirty {
    NSPrintOperation *job = NSPrintOperation.currentOperation;
    if (!job || !self.port || self.failed) return;
    uint32_t w,h;
    const uint8_t *bytes = tp_page(self.port, (uint32_t)job.currentPage-1, &w, &h);
    CGImageRef page = bytes ? image(bytes,w,h) : NULL;
    if (!page) {
        self.failed = YES;
        job.printInfo.jobDisposition = NSPrintCancelJob;
        return;
    }
    CGContextRef ctx = NSGraphicsContext.currentContext.CGContext;
    CGFloat width = NSWidth(self.bounds), height = NSHeight(self.bounds);
    CGContextSaveGState(ctx);
    CGContextTranslateCTM(ctx,width/2,height/2);
    if ((w > h) != (width > height)) {
        CGContextRotateCTM(ctx,M_PI_2);
        CGFloat tmp = width; width = height; height = tmp;
    }
    CGFloat scale = MIN(width/w,height/h);
    CGContextDrawImage(ctx,CGRectMake(-scale*w/2,-scale*h/2,w*scale,h*scale),page);
    CGContextRestoreGState(ctx);
    CGImageRelease(page);
}
@end

static int printPages(void *port, uint32_t pages, const char *title, NSPrintInfo *settings) {
    @autoreleasepool {
        NSPrintInfo *info = [settings ?: NSPrintInfo.sharedPrintInfo copy];
        info.horizontalPagination = NSFitPagination;
        info.verticalPagination = NSFitPagination;
        info.horizontallyCentered = YES;
        info.verticallyCentered = YES;
        TPPrintView *view = [[TPPrintView alloc] initWithFrame:NSMakeRect(0,0,
            info.paperSize.width-info.leftMargin-info.rightMargin,
            info.paperSize.height-info.topMargin-info.bottomMargin)];
        view.port = port;
        view.pages = pages;
        NSPrintOperation *op = [NSPrintOperation printOperationWithView:view printInfo:info];
        op.jobTitle = [NSString stringWithUTF8String:title];
        op.canSpawnSeparateThread = NO;
        op.printPanel.options |= NSPrintPanelShowsPageRange | NSPrintPanelShowsOrientation |
                                 NSPrintPanelShowsScaling | NSPrintPanelShowsPreview;
        op.showsPrintPanel = settings == nil;
        op.showsProgressPanel = settings == nil;
        BOOL ok = [op runOperation];
        view.port = NULL;
        return view.failed || !op ? -1 : ok;
    }
}

int tp_print(void *port, uint32_t pages, const char *title) {
    return printPages(port, pages, title, nil);
}

void tp_theme(bool dark) {
    // Let the existing Slint close handler protect unsaved annotations on Command-Q.
    for (NSMenuItem *item in NSApp.mainMenu.itemArray.firstObject.submenu.itemArray) {
        if (item.action == @selector(terminate:)) {
            item.target = NSApp.mainWindow;
            item.action = @selector(performClose:);
        }
    }
    NSApp.appearance = [NSAppearance appearanceNamed:dark ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
}
