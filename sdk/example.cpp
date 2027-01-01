#include "vnt_remote.h"
#include <chrono>
#include <cstdlib>
#include <cstring>
#include <iostream>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>
#ifdef _WIN32
#include <windows.h>
#elif defined(__APPLE__)
#import <Cocoa/Cocoa.h>
#import <QuartzCore/CAMetalLayer.h>
#else
#include <X11/Xlib.h>
#endif
using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;

static void check(int rc) {
    if (rc != VNT_OK) throw std::runtime_error(rc < 0 ? vnt_last_error() : "SDK busy");
}
static void view(VntSession session) {
    VntSurface surface{};
    surface.width=960;
    surface.height=540;
#ifdef _WIN32
    auto window = CreateWindowW(L"STATIC", L"VNT SDK", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                                CW_USEDEFAULT, CW_USEDEFAULT, 976, 579, nullptr, nullptr, GetModuleHandle(nullptr), nullptr);
    surface.kind=VNT_HWND;
    surface.window=reinterpret_cast<uintptr_t>(window);
#elif defined(__APPLE__)
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
    NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,960,540)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable
        backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    window.contentView.layer = [CAMetalLayer layer];
    window.contentView.wantsLayer = YES;
    [window makeKeyAndOrderFront:nil];
    surface.kind=VNT_METAL_LAYER;
    surface.window=(uintptr_t)window.contentView.layer;
#else
    auto display=XOpenDisplay(nullptr);
    if (!display) throw std::runtime_error("X11 unavailable");
    auto window=XCreateSimpleWindow(display,DefaultRootWindow(display),0,0,960,540,0,0,0);
    auto close=XInternAtom(display,"WM_DELETE_WINDOW",False);
    XSetWMProtocols(display,window,&close,1);
    XSelectInput(display,window,StructureNotifyMask);
    XMapWindow(display,window);
    XSync(display,False);
    surface.kind=VNT_XLIB;
    surface.display=display;
    surface.window=window;
#endif
    check(vnt_view_attach(session,&surface));
    bool running=true;
    while (running) {
#ifdef _WIN32
        MSG msg;
        while (PeekMessage(&msg,nullptr,0,0,PM_REMOVE)) {
            if (msg.message==WM_CLOSE) {running=false;break;}
            if (msg.message==WM_SIZE) vnt_view_resize(session,LOWORD(msg.lParam),HIWORD(msg.lParam));
            TranslateMessage(&msg);
            DispatchMessage(&msg);
        }
#elif defined(__APPLE__)
        @autoreleasepool {
            NSEvent *event=[NSApp nextEventMatchingMask:NSEventMaskAny untilDate:[NSDate distantPast] inMode:NSDefaultRunLoopMode dequeue:YES];
            if (event) [NSApp sendEvent:event];
            running=window.isVisible;
            NSRect rect=[window.contentView convertRectToBacking:window.contentView.bounds];
            vnt_view_resize(session,rect.size.width,rect.size.height);
        }
#else
        while (XPending(display)) {
            XEvent event;
            XNextEvent(display,&event);
            if (event.type==ClientMessage && (Atom)event.xclient.data.l[0]==close) running=false;
            if (event.type==ConfigureNotify) vnt_view_resize(session,event.xconfigure.width,event.xconfigure.height);
        }
#endif
        if (running && vnt_view_present(session)<0) {std::cerr<<vnt_last_error()<<std::endl;break;}
        std::this_thread::sleep_for(5ms);
    }
    check(vnt_view_detach(session));
#ifdef _WIN32
    DestroyWindow(window);
#elif defined(__APPLE__)
    [window close];
#else
    XDestroyWindow(display,window);
    XCloseDisplay(display);
#endif
}
// A renderer can upload the leased rows directly. Compare them with the packed
// copy on the first frame to demonstrate where padding and signed strides matter.
static void verify_planes(const VntVideoFrame& frame, const std::vector<uint8_t>& packed) {
    const size_t width = frame.width, height = frame.height;
    const size_t chroma_width = (width + 1) / 2, chroma_height = (height + 1) / 2;
    const bool ten_bit = frame.pixel_format == VNT_PIXEL_P010 || frame.pixel_format == VNT_PIXEL_I44410;
    if (frame.bit_depth != (ten_bit ? 10u : 8u)) throw std::runtime_error("unexpected bit depth");

    size_t offset = 0;
    uint32_t plane = 0;
    auto read_plane = [&](size_t row_bytes, size_t rows) {
        if (plane >= frame.plane_count || !frame.planes[plane]) throw std::runtime_error("missing plane");
        const ptrdiff_t stride = frame.strides[plane];
        if (size_t(std::abs(stride)) < row_bytes || rows * row_bytes > packed.size() - offset) {
            throw std::runtime_error("invalid plane dimensions");
        }
        for (size_t y = 0; y < rows; ++y) {
            const uint8_t* row = frame.planes[plane] + ptrdiff_t(y) * stride;
            if (std::memcmp(row, packed.data() + offset, row_bytes) != 0) {
                throw std::runtime_error("leased pixels differ from vnt_frame_read");
            }
            offset += row_bytes;
        }
        ++plane;
    };
    switch (frame.pixel_format) {
        case VNT_PIXEL_NV12:
            read_plane(width, height);
            read_plane(2 * chroma_width, chroma_height);
            break;
        case VNT_PIXEL_I420:
            read_plane(width, height);
            read_plane(chroma_width, chroma_height);
            read_plane(chroma_width, chroma_height);
            break;
        case VNT_PIXEL_P010:
            read_plane(2 * width, height);
            read_plane(4 * chroma_width, chroma_height);
            break;
        case VNT_PIXEL_I444:
        case VNT_PIXEL_I44410:
            for (int i = 0; i < 3; ++i) read_plane(width * (ten_bit ? 2 : 1), height);
            break;
        case VNT_PIXEL_BGRA:
            read_plane(4 * width, height);
            break;
        default:
            throw std::runtime_error("unknown pixel format");
    }
    if (plane != frame.plane_count || offset != packed.size()) throw std::runtime_error("unexpected plane layout");
}

static void frames(VntSession session,int seconds) {
    std::vector<uint8_t> bytes;
    int count=0;
    size_t total=0;
    auto until=Clock::now()+std::chrono::seconds(seconds);
    while (Clock::now()<until) {
        VntVideoFrame f{};
        f.struct_size=sizeof(f);
        int rc=vnt_frame_acquire(session,&f);
        if (rc==VNT_AGAIN) {std::this_thread::sleep_for(1ms);continue;}
        check(rc);
        try {
            size_t needed = 0;
            if (vnt_frame_read(session, f.frame_id, nullptr, 0, &needed) != VNT_BUFFER_SMALL) {
                throw std::runtime_error("size query failed");
            }
            bytes.resize(needed);
            check(vnt_frame_read(session, f.frame_id, bytes.data(), bytes.size(), nullptr));
            if (!count) {
                verify_planes(f, bytes);
                std::cout << f.width << "x" << f.height << " format=" << f.pixel_format
                          << " bytes=" << needed << " planes=" << f.plane_count
                          << " depth=" << f.bit_depth << std::endl;
            }
        } catch (...) {
            vnt_frame_release(session, &f);
            throw;
        }
        check(vnt_frame_release(session, &f));
        total += bytes.size();
        ++count;
    }
    std::cout<<"frames="<<count<<" copied="<<total<<std::endl;
    if (!count) throw std::runtime_error("no video frames");
}
int main(int argc,char **argv) {
    if (argc==2 && std::string(argv[1])=="--version" && vnt_abi_version()==1) {
        std::cout << vnt_get_version() << std::endl;
        return 0;
    }
    if (argc<2 || vnt_abi_version()!=1) {std::cerr<<"vnt_example host|view|frames|bgra [seconds] < options.json\n";return 2;}
    std::string mode=argv[1],options;
    if (!std::getline(std::cin,options)) return 2;
    VntEngine engine=nullptr;
    VntSession session=nullptr;
    int result=0;
    try {
        check(vnt_engine_create(&engine));
        if (mode=="host") {
            check(vnt_host_start(engine,options.c_str()));
            std::cout<<"host ready"<<std::endl;
            if (argc>2) std::this_thread::sleep_for(std::chrono::seconds(std::stoi(argv[2])));
            else std::getline(std::cin,options);
            check(vnt_host_stop(engine));
        } else {
            check(vnt_client_connect(engine,options.c_str(),&session));
            int rc;
            while ((rc=vnt_client_ready(session))==VNT_AGAIN) std::this_thread::sleep_for(10ms);
            check(rc);
            if (mode=="mapped") check(vnt_keymap_set(session,R"({"preset":"auto","rules":[{"from":"CapsLock","to":"Esc"}]})"));
            if (mode=="extend") check(vnt_virtual_display_set(session,R"({"mode":"extend","width":1920,"height":1080,"hz":60})"));
            if (mode=="view" || mode=="mapped" || mode=="extend") view(session);
            else {
                if (mode=="bgra") check(vnt_frame_output(session,VNT_PIXEL_BGRA));
                frames(session,argc>2?std::stoi(argv[2]):5);
                std::vector<char> stats(65536);
                if (vnt_query(engine,session,VNT_SESSION_STATS,stats.data(),stats.size(),nullptr)==VNT_OK) std::cout<<stats.data()<<std::endl;
            }
        }
    } catch (const std::exception &error) {std::cerr<<error.what()<<std::endl; result=1;}
    if (session) vnt_client_disconnect(session);
    if (engine) vnt_engine_destroy(engine);
    return result;
}
