// Exercise the real print view on the AppKit main thread without a physical printer.
#import "../src/macos.m"

void tp_open(const char *path) {}
void tp_line(void *lines, const char *text, double x, double y, double w, double h) {}

const uint8_t *tp_page(void *port, uint32_t index, uint32_t *w, uint32_t *h) {
    static uint8_t pixels[64 * 128 * 4];
    if (index >= 3) return NULL;
    *(unsigned *)port |= 1u << index;
    *w = index == 1 ? 128 : 64;
    *h = index == 1 ? 64 : 128;
    for (size_t offset = 0; offset < sizeof(pixels); offset += 4)
        pixels[offset + index] = 255;
    return pixels;
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        for (int first = 1; first <= 2; first++) {
            NSURL *file = [NSURL fileURLWithPath:[NSTemporaryDirectory()
                stringByAppendingPathComponent:[NSUUID.UUID.UUIDString stringByAppendingString:@".pdf"]]];
            NSPrintInfo *settings = [NSPrintInfo.sharedPrintInfo copy];
            settings.jobDisposition = NSPrintSaveJob;
            settings.dictionary[NSPrintJobSavingURL] = file;
            settings.dictionary[NSPrintAllPages] = @(first == 1);
            settings.dictionary[NSPrintFirstPage] = @(first);
            settings.dictionary[NSPrintLastPage] = @3;
            unsigned seen = 0;
            int result = printPages(&seen, 3, "TinyPDF fixture", settings);
            CGPDFDocumentRef pdf = CGPDFDocumentCreateWithURL((__bridge CFURLRef)file);
            size_t count = pdf ? CGPDFDocumentGetNumberOfPages(pdf) : 0;
            if (pdf) CGPDFDocumentRelease(pdf);
            [[NSFileManager defaultManager] removeItemAtURL:file error:nil];
            NSLog(@"Print result %d, page mask %u, output pages %zu",result,seen,count);
            if (result != 1 || count != 4 - first || seen != (first == 1 ? 7 : 6)) return 1;
        }
        if (!tp_speak("TinyPDF speech test")) return 2;
        [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.3]];
        if (!tp_speak("")) return 3;
        [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.3]];
    }
    return 0;
}
