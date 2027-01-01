#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#include <dlfcn.h>
#include <math.h>

// Do not link the application against private classes. Selectors vary by OS release.
@protocol VNTVirtualDescriptor
@property(copy) NSString *name;
@property uint32_t vendorID, productID, serialNum, maxPixelsWide, maxPixelsHigh;
@property CGSize sizeInMillimeters;
@property(strong) dispatch_queue_t queue;
@end
@protocol VNTVirtualMode
- (instancetype)initWithWidth:(NSUInteger)width height:(NSUInteger)height refreshRate:(double)hz;
@end
@protocol VNTVirtualSettings
@property NSUInteger hiDPI;
@property(copy) NSArray *modes;
@end
@protocol VNTVirtualScreen
- (instancetype)initWithDescriptor:(id)descriptor;
- (BOOL)applySettings:(id)settings;
@property(readonly) CGDirectDisplayID displayID;
@end

typedef int (*ReadBrightness)(CGDirectDisplayID, float *);
typedef int (*WriteBrightness)(CGDirectDisplayID, float);

// A disconnected ID can return -1 from CGDisplayIsOnline. Check the live list
// before restoring a saved physical display or reusing a virtual display ID.
static bool online(CGDirectDisplayID display) {
    CGDirectDisplayID ids[128];
    uint32_t count = 0;
    if (CGGetOnlineDisplayList(128, ids, &count) != kCGErrorSuccess) return false;
    for (uint32_t i = 0; i < count; i++) {
        if (ids[i] == display) return true;
    }
    return false;
}

bool vnt_virtual_fallback_only(CGDirectDisplayID display) {
    // WindowServer publishes a synthetic 'unkn' / 'virt' display on a headless
    // Mac. Recheck the online set in case a monitor arrived after enumeration.
    CGDirectDisplayID ids[2];
    uint32_t count = 0;
    return display != kCGNullDirectDisplay &&
        CGGetOnlineDisplayList(2, ids, &count) == kCGErrorSuccess &&
        count == 1 && ids[0] == display && CGDisplayIsMain(display) &&
        !CGDisplayIsBuiltin(display) && !CGDisplayIsInMirrorSet(display) &&
        CGDisplayVendorNumber(display) == 0x756e6b6e &&
        CGDisplayModelNumber(display) == 0x76697274 &&
        CGDisplaySerialNumber(display) == 0;
}

// WindowServer may dissolve the entire mirror set when just one output leaves.
// Read only display IDs here: a concurrent disconnect can release the lease.
bool vnt_virtual_exclusive_valid(CGDirectDisplayID display) {
    CGDirectDisplayID ids[128];
    uint32_t count = 0;
    if (CGGetOnlineDisplayList(128, ids, &count) != kCGErrorSuccess) return false;
    bool found = false;
    for (uint32_t i = 0; i < count; i++) {
        if (ids[i] == display) {
            found = true;
            continue;
        }
        if (CGDisplayMirrorsDisplay(ids[i]) != display) return false;
        uint32_t capacity = CGDisplayGammaTableCapacity(ids[i]), actual = 0;
        if (!capacity || capacity > 65536) return false;
        CGGammaValue *rgb = calloc(3 * capacity, sizeof(*rgb));
        if (!rgb) return false;
        bool black = CGGetDisplayTransferByTable(ids[i], capacity, rgb, rgb + capacity,
                                                rgb + 2 * capacity, &actual) == kCGErrorSuccess &&
                     actual >= 2 && actual <= capacity;
        for (uint32_t j = 0; black && j < actual; j++) {
            black = rgb[j] == 0 && rgb[capacity + j] == 0 && rgb[2 * capacity + j] == 0;
        }
        free(rgb);
        if (!black) return false;
    }
    return found;
}

@interface VNTDisplaySnapshot : NSObject
@property CGDirectDisplayID display, mirror;
@property CGPoint position;
@property CGDisplayModeRef mode;
@property float brightness;
@property BOOL hasBrightness, dimmed;
@property(strong) NSMutableData *table;
@property uint32_t count;
@end
@implementation VNTDisplaySnapshot
- (void)dealloc { if (_mode) CGDisplayModeRelease(_mode); }
@end

@interface VNTVirtualLease : NSObject
@property(strong) id<VNTVirtualScreen> screen;
@property(strong) NSMutableArray<VNTDisplaySnapshot *> *saved;
@property WriteBrightness writeBrightness;
@property BOOL changed;
- (BOOL)snapshot;
- (BOOL)exclusive;
- (void)restore;
@end
@implementation VNTVirtualLease
- (BOOL)snapshot {
    CGDirectDisplayID displays[128]; uint32_t count = 0;
    if (CGGetOnlineDisplayList(128, displays, &count) != kCGErrorSuccess) return NO;
    static void *services;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ services = dlopen("/System/Library/PrivateFrameworks/DisplayServices.framework/DisplayServices", RTLD_LOCAL|RTLD_LAZY); });
    ReadBrightness read = services ? (ReadBrightness)dlsym(services,"DisplayServicesGetBrightness") : NULL;
    _writeBrightness = services ? (WriteBrightness)dlsym(services,"DisplayServicesSetBrightness") : NULL;
    _saved = [NSMutableArray array];
    for (uint32_t i=0; i<count; i++) {
        CGDirectDisplayID display=displays[i];
        VNTDisplaySnapshot *entry = [VNTDisplaySnapshot new];
        entry.display=display;
        entry.mirror=CGDisplayMirrorsDisplay(display);
        entry.position=CGDisplayBounds(display).origin;
        entry.mode=CGDisplayCopyDisplayMode(display);
        // The fallback display is published before its mode after a release.
        // Never start mirroring without a restorable snapshot.
        for (int attempt = 0; !entry.mode && attempt < 40; attempt++) {
            if (!online(display)) return NO;
            [NSThread sleepForTimeInterval:0.05];
            entry.mode = CGDisplayCopyDisplayMode(display);
        }
        if (!entry.mode) return NO;
        float brightness=0;
        if (read && _writeBrightness && read(display,&brightness)==0) {
            entry.hasBrightness=YES;
            entry.brightness=brightness;
        }
        uint32_t capacity=CGDisplayGammaTableCapacity(display), actual=0;
        if (!capacity || capacity>65536) return NO;
        entry.table=[NSMutableData dataWithLength:capacity*3*sizeof(CGGammaValue)];
        CGGammaValue *rgb=entry.table.mutableBytes;
        if (CGGetDisplayTransferByTable(display,capacity,rgb,rgb+capacity,rgb+2*capacity,&actual)!=kCGErrorSuccess || actual<2) return NO;
        entry.count=actual;
        [_saved addObject:entry];
    }
    return YES;
}
- (BOOL)exclusive {
    // A headless Mac removes its fallback monitor when the virtual one starts.
    if (!online(_screen.displayID)) return NO;
    BOOL hasPhysical = NO;
    for (VNTDisplaySnapshot *entry in _saved) {
        if (online(entry.display)) { hasPhysical = YES; break; }
    }
    if (!hasPhysical) return YES;
    CGDisplayConfigRef config=NULL;
    if (CGBeginDisplayConfiguration(&config)!=kCGErrorSuccess) return NO;
    for (VNTDisplaySnapshot *entry in _saved) {
        if (!online(entry.display)) continue;
        if (CGConfigureDisplayMirrorOfDisplay(config,entry.display,_screen.displayID)!=kCGErrorSuccess) {
            CGCancelDisplayConfiguration(config); return NO;
        }
    }
    if (CGCompleteDisplayConfiguration(config,kCGConfigureForSession)!=kCGErrorSuccess) return NO;
    _changed=YES;
    CGGammaValue black[2]={0,0};
    for (VNTDisplaySnapshot *entry in _saved) {
        if (!online(entry.display)) continue;
        if (CGDisplayMirrorsDisplay(entry.display)!=_screen.displayID) return NO;
        if (CGSetDisplayTransferByTable(entry.display,2,black,black,black)!=kCGErrorSuccess) return NO;
        if (entry.hasBrightness) entry.dimmed=_writeBrightness(entry.display,0)==0;
    }
    return YES;
}
- (void)restore {
    if (!_changed) { _screen=nil; return; }
    CGDisplayConfigRef config=NULL;
    if (CGBeginDisplayConfiguration(&config)==kCGErrorSuccess) {
        for (VNTDisplaySnapshot *entry in _saved) {
            if (!online(entry.display)) continue;
            CGConfigureDisplayMirrorOfDisplay(config,entry.display,kCGNullDirectDisplay);
            CGConfigureDisplayWithDisplayMode(config,entry.display,entry.mode,NULL);
            CGConfigureDisplayOrigin(config,entry.display,(int32_t)entry.position.x,(int32_t)entry.position.y);
        }
        for (VNTDisplaySnapshot *entry in _saved) {
            if (entry.mirror && online(entry.display) && online(entry.mirror))
                CGConfigureDisplayMirrorOfDisplay(config,entry.display,entry.mirror);
        }
        CGCompleteDisplayConfiguration(config,kCGConfigureForSession);
    }
    _screen=nil;
    for (VNTDisplaySnapshot *entry in _saved) {
        if (!online(entry.display)) continue;
        CGGammaValue *rgb=entry.table.mutableBytes;
        size_t stride=entry.table.length/(3*sizeof(CGGammaValue));
        CGSetDisplayTransferByTable(entry.display,entry.count,rgb,rgb+stride,rgb+2*stride);
        if (entry.dimmed) _writeBrightness(entry.display,entry.brightness);
    }
    _changed=NO;
}
@end

static bool matchesMode(CGDisplayModeRef mode, uint32_t width, uint32_t height,
                        uint32_t hz, NSUInteger scale) {
    return mode && CGDisplayModeGetPixelWidth(mode) == width &&
        CGDisplayModeGetPixelHeight(mode) == height &&
        CGDisplayModeGetWidth(mode) * scale == width &&
        CGDisplayModeGetHeight(mode) * scale == height &&
        llround(CGDisplayModeGetRefreshRate(mode)) == hz;
}

// WindowServer may select the 1x mode even after applySettings succeeds. Both
// modes have identical pixel dimensions, but only one has the requested scale.
static bool selectMode(CGDirectDisplayID display, uint32_t width, uint32_t height,
                       uint32_t hz, NSUInteger scale) {
    CGDisplayModeRef current = CGDisplayCopyDisplayMode(display);
    bool matches = matchesMode(current, width, height, hz, scale);
    if (current) CGDisplayModeRelease(current);
    if (matches) return true;

    NSDictionary *options = @{(__bridge NSString *)kCGDisplayShowDuplicateLowResolutionModes: @YES};
    NSArray *modes = CFBridgingRelease(CGDisplayCopyAllDisplayModes(display, (__bridge CFDictionaryRef)options));
    for (id value in modes) {
        CGDisplayModeRef mode = (__bridge CGDisplayModeRef)value;
        if (!matchesMode(mode, width, height, hz, scale)) continue;
        CGDisplayConfigRef config = NULL;
        if (CGBeginDisplayConfiguration(&config) != kCGErrorSuccess) return false;
        if (CGConfigureDisplayWithDisplayMode(config, display, mode, NULL) != kCGErrorSuccess) {
            CGCancelDisplayConfiguration(config);
            return false;
        }
        if (CGCompleteDisplayConfiguration(config, kCGConfigureForSession) != kCGErrorSuccess) return false;
        current = CGDisplayCopyDisplayMode(display);
        matches = matchesMode(current, width, height, hz, scale);
        if (current) CGDisplayModeRelease(current);
        return matches;
    }
    return false;
}

void *vnt_virtual_create(uint32_t width,uint32_t height,uint32_t hz,bool hidpi,bool exclusive,uint32_t *display,uint32_t *actualHz) {
    @autoreleasepool {
        VNTVirtualLease *lease=[VNTVirtualLease new];
        @try {
            Class descriptorClass=NSClassFromString(@"CGVirtualDisplayDescriptor");
            Class settingsClass=NSClassFromString(@"CGVirtualDisplaySettings");
            Class modeClass=NSClassFromString(@"CGVirtualDisplayMode");
            Class screenClass=NSClassFromString(@"CGVirtualDisplay");
            if (!descriptorClass || !settingsClass || !modeClass || !screenClass) return NULL;
            if (exclusive && ![lease snapshot]) return NULL;
            id<VNTVirtualDescriptor> descriptor=[descriptorClass new];
            descriptor.name=@"VNT Remote";
            descriptor.vendorID=0x564e; descriptor.productID=0x5452; descriptor.serialNum=hidpi ? 2 : 1;
            descriptor.maxPixelsWide=width; descriptor.maxPixelsHigh=height;
            descriptor.sizeInMillimeters=CGSizeMake(width*25.4/110.0,height*25.4/110.0);
            descriptor.queue=dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0);
            lease.screen=[(id<VNTVirtualScreen>)[screenClass alloc] initWithDescriptor:descriptor];
            if (!lease.screen) return NULL;
            NSUInteger scale=hidpi?2:1;
            id<VNTVirtualMode> mode=[(id<VNTVirtualMode>)[modeClass alloc] initWithWidth:width/scale height:height/scale refreshRate:hz];
            id<VNTVirtualSettings> settings=[settingsClass new];
            settings.hiDPI=hidpi;settings.modes=@[mode];
            if (![lease.screen applySettings:settings]) return NULL;
            *display=lease.screen.displayID;
            // AppKit delivers WindowServer's display change on the main event
            // loop. The Rust caller runs on a blocking worker while the new ID
            // can already be online but its mode list is still unavailable.
            for (int attempt = 0; ; attempt++) {
                if (selectMode(*display, width, height, hz, scale)) break;
                if (attempt == 40) return NULL;
                [NSThread sleepForTimeInterval:0.05];
            }
            *actualHz=hz;
            return (__bridge_retained void *)lease;
        } @catch (NSException *exception) { [lease restore]; return NULL; }
    }
}
bool vnt_virtual_exclusive(void *handle) {
    @autoreleasepool {
        VNTVirtualLease *lease=(__bridge VNTVirtualLease *)handle;
        if (![lease exclusive]) { [lease restore]; return false; }
        return true;
    }
}
void vnt_virtual_release(void *handle) {
    CGDirectDisplayID display;
    @autoreleasepool {
        VNTVirtualLease *lease = CFBridgingRelease(handle);
        display = lease.screen.displayID;
        [lease restore];
    }
    // The fallback monitor can replace the virtual one without changing count.
    for (int attempt = 0; attempt < 40 && display && online(display); attempt++) {
        [NSThread sleepForTimeInterval:0.05];
    }
}
