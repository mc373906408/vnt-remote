#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>

extern void *vnt_virtual_create(uint32_t, uint32_t, uint32_t, bool, bool, uint32_t *, uint32_t *);
extern bool vnt_virtual_fallback_only(CGDirectDisplayID);
extern bool vnt_virtual_exclusive(void *);
extern bool vnt_virtual_exclusive_valid(CGDirectDisplayID);
extern void vnt_virtual_release(void *);

static int cycle(bool hidpi, bool exclusive) {
    CGDirectDisplayID original = CGMainDisplayID();
    bool fallback = getenv("VNT_TEST_FALLBACK") != NULL;
    if (fallback && !vnt_virtual_fallback_only(original)) return 5;
    uint32_t display = 0, hz = 0;
    uint32_t width = hidpi ? 1920 : 1600;
    uint32_t height = hidpi ? 1080 : 900;
    void *lease = vnt_virtual_create(width, height, 60, hidpi, exclusive, &display, &hz);
    if (!lease) return 1;
    bool valid = !exclusive || (vnt_virtual_exclusive(lease) && vnt_virtual_exclusive_valid(display));
    valid = valid && !vnt_virtual_fallback_only(display) && !vnt_virtual_fallback_only(original);
    CGDisplayModeRef mode = CGDisplayCopyDisplayMode(display);
    size_t scale = hidpi ? 2 : 1;
    valid = valid && mode && CGDisplayModeGetPixelWidth(mode) == width &&
        CGDisplayModeGetPixelHeight(mode) == height && CGDisplayModeGetWidth(mode) * scale == width &&
        CGDisplayModeGetHeight(mode) * scale == height && hz == 60;
    if (mode) CGDisplayModeRelease(mode);
    vnt_virtual_release(lease);
    if (vnt_virtual_exclusive_valid(display)) return 7;
    printf("display %u %ux%u scale=%zu hz=%u exclusive=%d valid=%d\n",
           display, width, height, scale, hz, exclusive, valid);
    if (!valid) return 2;
    CGDirectDisplayID ids[128];
    uint32_t count = 0;
    if (CGGetOnlineDisplayList(128, ids, &count) != kCGErrorSuccess) return 3;
    for (uint32_t i = 0; i < count; i++) if (ids[i] == display) return 4;
    if (fallback) {
        for (int i = 0; i < 40; i++) {
            if (vnt_virtual_fallback_only(CGMainDisplayID())) return 0;
            [NSThread sleepForTimeInterval:0.05];
        }
        return 6;
    }
    return 0;
}

int main(void) {
    [NSApplication sharedApplication];
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        for (int i = 0; i < 4; i++) {
            int result = cycle(i % 2, i >= 2 && getenv("VNT_TEST_EXCLUSIVE"));
            if (result) exit(result);
        }
        exit(0);
    });
    [NSApp run];
    return 1;
}
