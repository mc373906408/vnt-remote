// Execute only under the test's private Xvfb display (see CMakeLists.txt).
#include "vnt_remote.h"
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <chrono>
#include <cstdlib>
#include <iostream>
#include <random>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;
static void require(bool ok, const char *what) {
    if (!ok) throw std::runtime_error(what);
}
static void check(int code) {
    if (code != VNT_OK) throw std::runtime_error(code < 0 ? vnt_last_error() : "unexpected SDK status");
}
template<class F> static void wait_for(F operation, const char *what) {
    auto until = Clock::now() + 10s;
    while (!operation()) {
        require(Clock::now() < until, what);
        std::this_thread::sleep_for(3ms);
    }
}
static VntSession connect_session(VntEngine engine, const std::string &options) {
    VntSession session = nullptr;
    check(vnt_client_connect(engine, options.c_str(), &session));
    wait_for([&]{
        int rc = vnt_client_ready(session);
        if (rc == VNT_AGAIN) return false;
        check(rc);
        return true;
    }, "connection timeout");
    return session;
}
static VntVideoFrame acquire(VntSession session) {
    VntVideoFrame frame{};
    frame.struct_size = sizeof(frame);
    wait_for([&]{
        int rc = vnt_frame_acquire(session, &frame);
        if (rc == VNT_AGAIN) return false;
        check(rc);
        return true;
    }, "no decoded picture");
    return frame;
}
static void test_window(Display *d, VntSession session) {
    auto win = XCreateSimpleWindow(d,DefaultRootWindow(d),640,400,320,180,0,0,0);
    XMapWindow(d,win);
    XSync(d,False);
    VntSurface surface{VNT_XLIB,d,win,320,180};
    check(vnt_view_attach(session,&surface));
    require(vnt_view_attach(session,&surface) == VNT_BUSY,"duplicate attach");
    for (auto width : {320u, 480u}) {
        XResizeWindow(d,win,width,width*9/16);
        XSync(d,False);
        check(vnt_view_resize(session,width,width*9/16));
        wait_for([&]{
            int rc = vnt_view_present(session);
            if (rc == VNT_AGAIN) return false;
            check(rc);
            XImage *image = XGetImage(d,win,12,10,1,1,AllPlanes,ZPixmap);
            require(image != nullptr,"XGetImage");
            unsigned long color = XGetPixel(image,0,0);
            XDestroyImage(image);
            return ((color>>16)&255)>175 && ((color>>8)&255)<80 && (color&255)<80;
        }, "YUV shader color mismatch");
    }
    check(vnt_view_detach(session));
    XDestroyWindow(d,win);
}
static void test_input(Display *d, Window target, VntSession session) {
    XSetInputFocus(d,target,RevertToPointerRoot,CurrentTime);
    XSync(d,False);
    check(vnt_input(session,R"([{"type":"mouseMove","x":0.25,"y":0.25},{"type":"mouseButton","button":1,"down":true},{"type":"mouseButton","button":1,"down":false},{"type":"key","scancode":30,"extended":false,"down":true}])"));
    bool pressed=false, released=false, clicked=false, lifted=false, moved=false;
    wait_for([&]{
        while (XPending(d)) {
            XEvent e;
            XNextEvent(d,&e);
            if (e.type==KeyPress && e.xkey.keycode==38) {
                pressed=true;
                check(vnt_input(session,R"([{"type":"reset"}])"));
            }
            if (e.type==KeyRelease && e.xkey.keycode==38) released=true;
            if (e.type==ButtonPress && e.xbutton.button==1) clicked=true;
            if (e.type==ButtonRelease && e.xbutton.button==1) lifted=true;
            if (e.type==MotionNotify && e.xmotion.x_root==320 && e.xmotion.y_root==180) moved=true;
        }
        return pressed && released && clicked && lifted && moved;
    },"XTest key, reset or pointer event missing");
}
int main() try {
    require(std::getenv("VNT_TEST_XVFB") != nullptr,"use the isolated Xvfb CTest entry point");
    Display *d = XOpenDisplay(nullptr);
    require(d != nullptr,"cannot open Xvfb");
    auto target = XCreateSimpleWindow(d,DefaultRootWindow(d),0,0,540,300,0,0,0xde2020);
    XSelectInput(d,target,KeyPressMask|KeyReleaseMask|ButtonPressMask|ButtonReleaseMask|PointerMotionMask);
    XMapWindow(d,target);
    XSync(d,False);
    VntEngine engine = nullptr;
    check(vnt_engine_create(&engine));
    std::random_device random;
    std::string password = std::to_string(random())+std::to_string(random())+std::to_string(random());
    auto port = std::to_string(34000+random()%20000);
    std::string common = "\"port\":"+port+",\"password\":\""+password+"\"";
    std::string host = "{"+common+",\"allowControl\":true}";
    std::string options = "{"+common+",\"host\":\"127.0.0.1\",\"codecs\":[\"h264\"]}";
    check(vnt_host_start(engine,host.c_str()));
    VntSession first = connect_session(engine,options);
    VntVideoFrame held[] = {acquire(first),acquire(first),acquire(first)};
    require(held[0].width==1280 && held[0].height==720,"source size");
    require(held[0].pixel_format==VNT_PIXEL_NV12 || held[0].pixel_format==VNT_PIXEL_I420,"AUTO_YUV");
    auto first_pixel=held[0].planes[0][0];
    VntVideoFrame extra{};
    extra.struct_size=sizeof(extra);
    require(vnt_frame_acquire(first,&extra)==VNT_BUSY,"lease bound");
    require(vnt_client_disconnect(first)==VNT_BUSY,"live leases must survive disconnect attempt");
    require(vnt_engine_destroy(engine)==VNT_BUSY,"live session must survive destroy attempt");
    VntSession second = connect_session(engine,options);
    auto other = acquire(second);
    require(vnt_frame_release(second,&held[0])==VNT_ERROR,"cross-session release");
    check(vnt_frame_release(second,&other));
    test_input(d,target,second);
    std::cout<<"XTest position, click, key and reset OK"<<std::endl;
    test_window(d,second);
    test_window(d,second);
    std::cout<<"wgpu redraw, resize and recreate OK"<<std::endl;
    check(vnt_client_disconnect(second));
    require(held[0].planes[0][0]==first_pixel,"leased frame mutated");
    size_t size=0;
    require(vnt_frame_read(first,held[0].frame_id,nullptr,0,&size)==VNT_BUFFER_SMALL && size==1382400,"YUV size");
    std::vector<uint8_t> pixels(size);
    check(vnt_frame_read(first,held[0].frame_id,pixels.data(),size,nullptr));
    require(pixels.front()==first_pixel,"copied pixels mismatch");
    for (auto &f:held) check(vnt_frame_release(first,&f));
    require(vnt_frame_release(first,&held[0])==VNT_ERROR,"double release");
    check(vnt_frame_output(first,VNT_PIXEL_BGRA));
    auto rgb=acquire(first);
    require(rgb.pixel_format==VNT_PIXEL_BGRA && rgb.planes[0][2]>175 && rgb.planes[0][0]<80,"BGRA color mismatch");
    XSetWindowBackground(d,target,0x2020de);
    XClearWindow(d,target);
    XSync(d,False);
    VntVideoFrame blue{};
    wait_for([&]{
        blue=acquire(first);
        if (blue.planes[0][0]>175 && blue.planes[0][2]<80) return true;
        check(vnt_frame_release(first,&blue));
        return false;
    },"BGRA update missing");
    require(rgb.planes[0][2]>175 && rgb.planes[0][0]<80,"unreleased BGRA frame overwritten");
    auto released_address = reinterpret_cast<uintptr_t>(blue.planes[0]);
    auto old_id = blue.frame_id;
    check(vnt_frame_release(first,&blue));
    XSetWindowBackground(d,target,0x20de20);
    XClearWindow(d,target);
    XSync(d,False);
    auto reused=acquire(first);
    require(reused.frame_id!=old_id && reinterpret_cast<uintptr_t>(reused.planes[0])==released_address,
            "released BGRA storage was not reused under a fresh lease");
    require(vnt_frame_read(first,old_id,nullptr,0,nullptr)==VNT_ERROR,"stale lease still readable");
    check(vnt_frame_release(first,&reused));
    check(vnt_frame_release(first,&rgb));
    check(vnt_client_disconnect(first));
    check(vnt_host_stop(engine));
    check(vnt_host_start(engine,host.c_str()));
    auto reconnect=connect_session(engine,options);
    auto next=acquire(reconnect);
    check(vnt_frame_release(reconnect,&next));
    check(vnt_client_disconnect(reconnect));
    check(vnt_host_stop(engine));
    check(vnt_engine_destroy(engine));
    XDestroyWindow(d,target);
    XCloseDisplay(d);
    std::cout<<"leases, concurrent sessions, BGRA, reconnect OK"<<std::endl;
    return 0;
} catch (const std::exception &e) {
    std::cerr<<e.what()<<std::endl;
    return 1;
}
