#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <Vision/Vision.h>

extern void tp_open(const char *);
extern void tp_line(void *, const char *, double, double, double, double);
extern const uint8_t *tp_page(void *, uint32_t, uint32_t *, uint32_t *);

// Keep winit's delegate. Launch Services delivers both initial and subsequent opens here.
@interface TPEvents : NSObject
@end
@implementation TPEvents
- (void)open:(NSAppleEventDescriptor *)event reply:(NSAppleEventDescriptor *)reply {
    NSAppleEventDescriptor *files = [event paramDescriptorForKeyword:keyDirectObject];
    for (NSInteger i = 1; i <= files.numberOfItems; ++i) {
        NSURL *url = [[files descriptorAtIndex:i] coerceToDescriptorType:typeFileURL].fileURLValue;
        if (url.isFileURL) tp_open(url.path.UTF8String);
    }
    [NSApp.mainWindow makeKeyAndOrderFront:nil];
}
@end

void tp_install(void) {
    static TPEvents *handler;
    handler = [TPEvents new];
    [[NSAppleEventManager sharedAppleEventManager] setEventHandler:handler
        andSelector:@selector(open:reply:) forEventClass:kCoreEventClass andEventID:kAEOpenDocuments];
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
