import XCTest
import UIKit
import VideoToolbox

final class MobileUiTests:XCTestCase {
    override func setUp() {super.setUp();continueAfterFailure=false}
    private func application()->XCUIApplication {
        let app=XCUIApplication(bundleIdentifier:"com.rustvnt.remote.sharedqa")
        app.launchEnvironment["VNT_TEST_SETTINGS"]="{\"width\":640,\"height\":360,\"fps\":15,\"bitrate\":1000,\"codec\":\"h264\",\"encoderMode\":\"software\",\"audio\":false}"
        return app
    }
    func testOfflineSharedUiLoads() {
        let app=application();app.launch();defer{app.terminate()}
        XCTAssertTrue(app.webViews.buttons["连接"].waitForExistence(timeout:20),app.debugDescription)
        XCTAssertTrue(app.webViews.textFields.element(boundBy:0).exists)
        XCTAssertTrue(app.webViews.secureTextFields.element(boundBy:0).exists)
    }
    func testWorkspaceDeviceAndKeymapSurviveRelaunch() {
        let app=application();app.launch();defer {app.terminate()}
        XCTAssertTrue(app.webViews.buttons["添加设备"].waitForExistence(timeout:20))
        app.webViews.buttons["添加设备"].tap()
        fill(app.webViews.textFields["设备名称"],"共享设备 QA")
        fill(app.webViews.textFields["设备地址"],"192.0.2.10")
        app.webViews.buttons["保存设备"].tap()
        app.webViews.buttons["返回列表"].tap()
        XCTAssertTrue(app.webViews.staticTexts["共享设备 QA"].waitForExistence(timeout:10),app.debugDescription)
        app.terminate();app.launch()
        XCTAssertTrue(app.webViews.staticTexts["共享设备 QA"].waitForExistence(timeout:20),"Saved workspace must reload from Keychain")
        app.webViews.buttons["映射"].tap()
        app.webViews.buttons["恢复原始键位"].tap()
        app.webViews.buttons["添加映射"].tap()
        app.webViews.buttons["保存映射"].tap()
        app.terminate();app.launch()
        XCTAssertTrue(app.webViews.buttons["映射"].waitForExistence(timeout:20))
        app.webViews.buttons["映射"].tap()
        XCTAssertEqual(app.webViews.textFields["来源键 0"].value as? String,"CapsLock")
        XCTAssertEqual(app.webViews.textFields["目标键 0"].value as? String,"Esc")
        app.webViews.buttons["恢复原始键位"].tap();app.webViews.buttons["保存映射"].tap()
        app.webViews.buttons["设备"].tap()
        app.webViews.buttons["删除设备"].firstMatch.tap();app.webViews.buttons["确认删除"].tap()
    }
    private func metric(_ element:XCUIElement,_ name:String)->UInt64 {
        guard element.exists else{return 0}
        let value=element.value as? String ?? ""
        let expression=try! NSRegularExpression(pattern:name+"=([0-9]+)")
        guard let match=expression.firstMatch(in:value,range:NSRange(value.startIndex...,in:value)),let range=Range(match.range(at:1),in:value) else{return 0}
        return UInt64(value[range]) ?? 0
    }
    private func waitFrames(_ video:XCUIElement,after:UInt64=4) {
        let predicate=NSPredicate { [self] _,_ in metric(video,"frames")>after }
        let expectation=expectation(for:predicate,evaluatedWith:video)
        wait(for:[expectation],timeout:30)
    }
    private func fill(_ field:XCUIElement,_ value:String) {
        // Tap after existing text. A centered tap can leave the caret halfway
        // through the default port and backspace then leaves trailing digits.
        field.coordinate(withNormalizedOffset:CGVector(dx:0.95,dy:0.5)).tap()
        if let previous=field.value as? String,!previous.isEmpty,previous != field.placeholderValue {field.typeText(String(repeating:XCUIKeyboardKey.delete.rawValue,count:previous.count))}
        field.typeText(value)
    }
    private func launchFixture(_ source:XCUIApplication) {
        source.launch()
        XCTAssertTrue(source.buttons["clipboard-seed"].waitForExistence(timeout:20))
    }
    private func copyFixtureText(_ source:XCUIApplication,_ button:String) {
        let status=source.staticTexts["clipboard-write-status"],previous=status.label
        source.buttons[button].tap()
        let written=expectation(for:NSPredicate { _,_ in status.label != previous && status.label.contains("matches=true") },evaluatedWith:status)
        let result=XCTWaiter.wait(for:[written],timeout:10)
        XCTAssertEqual(result,.completed,"Native copy action must complete: \(status.label)")
    }
    private func assertFixtureClipboard(_ source:XCUIApplication,_ text:String) {
        let readback=source.otherElements["clipboard-readback"],count=source.staticTexts["clipboard-read-count"]
        source.buttons["clipboard-clear-readback"].tap()
        XCTAssertEqual(readback.value as? String ?? "","")
        let previous=Int(count.label) ?? 0
        let paste=source.descendants(matching:.any)["clipboard-read"].firstMatch
        XCTAssertTrue(paste.isEnabled);paste.tap()
        let received=expectation(for:NSPredicate { _,_ in
            (Int(count.label) ?? 0)>previous && (readback.value as? String ?? "")==text
        },evaluatedWith:readback)
        let result=XCTWaiter.wait(for:[received],timeout:10)
        if result != .completed {
            let attachment=XCTAttachment(screenshot:source.screenshot());attachment.name="clipboard-readback-failure";attachment.lifetime = .keepAlways;add(attachment)
        }
        XCTAssertEqual(result,.completed,"System paste must deliver a new callback and exact text; callbacks=\(count.label), previous=\(previous), textLength=\((readback.value as? String ?? "").count), expectedLength=\(text.count), writeStatus=\(source.staticTexts["clipboard-write-status"].label)")
    }
    private func assertVideoVisible(_ app:XCUIApplication,_ video:XCUIElement) {
        let screenshot=app.screenshot()
        let image=screenshot.image
        guard let cg=image.cgImage else {XCTFail("Composited video screenshot unavailable");return}
        let scale=CGFloat(cg.width)/app.frame.width
        let rect=video.frame.offsetBy(dx:-app.frame.minX,dy:-app.frame.minY).applying(CGAffineTransform(scaleX:scale,y:scale))
        guard let crop=cg.cropping(to:rect),let context=CGContext(data:nil,width:crop.width,height:crop.height,bitsPerComponent:8,bytesPerRow:crop.width*4,space:CGColorSpaceCreateDeviceRGB(),bitmapInfo:CGImageAlphaInfo.premultipliedLast.rawValue),let data=context.data else {XCTFail("Video viewport must be on screen");return}
        context.draw(crop,in:CGRect(x:0,y:0,width:crop.width,height:crop.height))
        let bytes=data.assumingMemoryBound(to:UInt8.self)
        var colors=Set<UInt32>()
        for y in 1...4 {for x in 1...4 {let i=(crop.height*y/5*crop.width+crop.width*x/5)*4;colors.insert(UInt32(bytes[i]/16)<<8 | UInt32(bytes[i+1]/16)<<4 | UInt32(bytes[i+2]/16))}}
        XCTAssertGreaterThanOrEqual(colors.count,4,"Native video must be visible through the shared WebView: \(colors)")
        let attachment=XCTAttachment(screenshot:screenshot);attachment.name="native-video-through-shared-ui";attachment.lifetime = .keepAlways;add(attachment)
    }
    func testUnavailableHardwareDecoderReturnsToConnectionForm() throws {
        try XCTSkipIf(VTIsHardwareDecodeSupported(kCMVideoCodecType_H264),
                      "This case needs a device without H.264 hardware decoding")
        let app = application()
        app.launch()
        defer { app.terminate() }

        let connect = app.webViews.buttons["连接"]
        XCTAssertTrue(connect.waitForExistence(timeout: 20))
        let address = app.webViews.textFields.element(boundBy: 0)
        fill(address, "192.0.2.10")
        connect.tap()

        let error = app.webViews.staticTexts["没有支持所选视频格式的硬件解码器"]
        XCTAssertTrue(error.waitForExistence(timeout: 5))
        XCTAssertTrue(connect.isEnabled)
        XCTAssertEqual(address.value as? String, "192.0.2.10")
        XCTAssertFalse(app.webViews.buttons["断开连接"].exists)
        XCTAssertEqual(metric(app.otherElements["native-video"], "frames"), 0)
    }

    func testNativeVideoTouchRotationAndBackground() throws {
        guard let host=ProcessInfo.processInfo.environment["VNT_FIXTURE_HOST"] else{throw XCTSkip("Set VNT_FIXTURE_HOST to the synthetic fixture")}
        let app=application();app.launch()
        defer {XCUIDevice.shared.orientation = .portrait;if app.webViews.buttons["断开连接"].exists {app.webViews.buttons["断开连接"].tap()};app.terminate()}
        addUIInterruptionMonitor(withDescription:"Local network permission") {alert in
            for label in ["Allow","允许","OK"] {if alert.buttons[label].exists {alert.buttons[label].tap();return true}}
            return false
        }
        XCTAssertTrue(app.webViews.buttons["连接"].waitForExistence(timeout:20))
        fill(app.webViews.textFields.element(boundBy:0),host)
        fill(app.webViews.textFields.element(boundBy:1),"39875")
        XCTAssertEqual(app.webViews.textFields.element(boundBy:0).value as? String,host)
        XCTAssertEqual(app.webViews.textFields.element(boundBy:1).value as? String,"39875")
        fill(app.webViews.secureTextFields.element(boundBy:0),"android-test")
        app.webViews.buttons["连接"].tap()
        let video=app.otherElements["native-video"]
        XCTAssertTrue(video.waitForExistence(timeout:20))
        waitFrames(video)
        XCTAssertTrue(app.webViews.buttons["键盘"].isEnabled)
        let epoch=metric(video,"epoch")
        XCTAssertGreaterThan(epoch,0)
        app.webViews.buttons["原始大小"].tap();app.webViews.buttons["适应窗口"].tap()
        app.webViews.buttons["直接触控"].tap();app.webViews.buttons["触控板"].tap()
        app.webViews.buttons["移动画面"].tap();app.webViews.buttons["停止移动画面"].tap()
        app.webViews.buttons["全屏"].tap();app.webViews.buttons["退出全屏"].tap()
        app.webViews.buttons["常用按键"].tap();app.webViews.buttons["Ctrl+C"].tap();app.webViews.buttons["常用按键"].tap()
        video.tap();video.pinch(withScale:1.2,velocity:1)
        assertVideoVisible(app,video)
        let text=app.webViews.textViews.firstMatch
        text.tap();text.typeText("a中文")
        XCTAssertEqual(text.value as? String,"a中文")
        app.webViews.buttons["发送文字"].tap()
        let paste=expectation(for:NSPredicate { [self] _,_ in metric(video,"pastes")>0 },evaluatedWith:video)
        wait(for:[paste],timeout:15)
        let before=metric(video,"frames")
        XCUIDevice.shared.orientation = .landscapeLeft
        waitFrames(video,after:before)
        XCTAssertEqual(metric(video,"epoch"),epoch)
        let rotated=metric(video,"frames")
        XCUIDevice.shared.press(.home);app.activate()
        waitFrames(video,after:rotated)
        XCTAssertEqual(metric(video,"epoch"),epoch)
        XCTAssertTrue(app.webViews.buttons["键盘"].isEnabled)
    }
    // The isolated X11 fixture paints the original, extended and exclusive outputs
    // red, green and blue respectively. A changing frame count alone cannot tell
    // a stale original display from the requested virtual output.
    func testVirtualDisplaySwitchAndRestore() throws {
        let environment = ProcessInfo.processInfo.environment
        guard let host = environment["VNT_DISPLAY_HOST"], let password = environment["VNT_DISPLAY_PASSWORD"] else {
            throw XCTSkip("Set the isolated virtual display fixture host and password")
        }
        let app = application()
        app.launch()
        let buttons = app.webViews.buttons
        let video = app.otherElements["native-video"]
        defer {
            if buttons["断开连接"].exists { buttons["断开连接"].tap() }
            app.terminate()
        }
        XCTAssertTrue(buttons["连接"].waitForExistence(timeout: 20))
        fill(app.webViews.textFields.element(boundBy: 0), host)
        fill(app.webViews.textFields.element(boundBy: 1), "39875")
        fill(app.webViews.secureTextFields.firstMatch, password)
        buttons["连接"].tap()
        XCTAssertTrue(video.waitForExistence(timeout: 20))
        waitFrames(video)
        let epoch = metric(video, "epoch")
        XCTAssertGreaterThan(epoch, 0)

        func expectOutput(_ channel: Int, _ label: String) throws {
            let deadline = Date().addingTimeInterval(20)
            while Date() < deadline {
                XCTAssertEqual(metric(video, "epoch"), epoch, label)
                let snapshot = app.screenshot()
                let image = try XCTUnwrap(snapshot.image.cgImage)
                let scale = CGFloat(image.width) / app.frame.width
                // The X11 cursor starts exactly at the center of the screen.
                let sampleX = video.frame.minX + video.frame.width * 0.4
                let pixel = CGRect(x: (sampleX - app.frame.minX) * scale,
                                   y: (video.frame.midY - app.frame.minY) * scale, width: 1, height: 1)
                let crop = try XCTUnwrap(image.cropping(to: pixel))
                let context = try XCTUnwrap(CGContext(data: nil, width: 1, height: 1, bitsPerComponent: 8,
                    bytesPerRow: 4, space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
                context.draw(crop, in: CGRect(x: 0, y: 0, width: 1, height: 1))
                let rgb = try XCTUnwrap(context.data).assumingMemoryBound(to: UInt8.self)
                if rgb[channel] > 150 && rgb[(channel + 1) % 3] < 120 && rgb[(channel + 2) % 3] < 120 {
                    let evidence = XCTAttachment(screenshot: snapshot)
                    evidence.name = label
                    evidence.lifetime = .keepAlways
                    add(evidence)
                    return
                }
                Thread.sleep(forTimeInterval: 0.2)
            }
            XCTFail("Expected output did not appear: \(label)")
        }

        try expectOutput(0, "original")
        buttons["虚拟屏"].tap()
        buttons["32:9"].tap()
        buttons["创建或调整扩展屏"].tap()
        try expectOutput(1, "extended-32-9")
        buttons["关闭并恢复"].tap()
        try expectOutput(0, "restored")
        buttons["1080p"].tap()
        buttons["独占虚拟屏"].tap()
        try expectOutput(2, "exclusive-1080p")
        buttons["断开连接"].tap()
        XCTAssertTrue(buttons["连接"].waitForExistence(timeout: 15))
    }

    func testSystemClipboardRoundTrip() throws {
        guard let host=ProcessInfo.processInfo.environment["VNT_FIXTURE_HOST"],ProcessInfo.processInfo.environment["VNT_FIXTURE_CLIPBOARD"]=="1" else {throw XCTSkip("Requires the synthetic fixture with --clipboard-echo")}
        guard let encoded=ProcessInfo.processInfo.environment["VNT_TEST_CLIPBOARD_ORIGINAL"],let data=Data(base64Encoded:encoded),let original=String(data:data,encoding:.utf8) else {throw XCTSkip("Requires the independent clipboard fixture and captured plaintext backup")}
        let text=ProcessInfo.processInfo.environment["VNT_TEST_CLIPBOARD_TEXT"] ?? "VNT mobile clipboard QA 中文🙂"
        let source=XCUIApplication(bundleIdentifier:"com.rustvnt.remote.clipboardqa")
        source.launchEnvironment=["VNT_CLIPBOARD_TEXT":text,"VNT_CLIPBOARD_ORIGINAL":encoded]
        var clipboardChanged=false
        let app=application();app.launch()
        addTeardownBlock { [self] in
            if clipboardChanged {
                launchFixture(source);copyFixtureText(source,"clipboard-restore")
                assertFixtureClipboard(source,original)
                print("Clipboard fixture verified captured plaintext restoration")
            }
            source.terminate();app.activate()
            if app.webViews.buttons["断开连接"].exists {app.webViews.buttons["断开连接"].tap()}
            app.terminate()
        }
        let monitor=addUIInterruptionMonitor(withDescription:"Explicit test clipboard upload") {alert in
            for label in ["Allow Paste","允许粘贴"] {if alert.buttons[label].exists {alert.buttons[label].tap();return true}}
            return false
        }
        defer {removeUIInterruptionMonitor(monitor)}
        XCTAssertTrue(app.webViews.buttons["连接"].waitForExistence(timeout:20))
        fill(app.webViews.textFields.element(boundBy:0),host)
        fill(app.webViews.textFields.element(boundBy:1),"39875")
        fill(app.webViews.secureTextFields.element(boundBy:0),"android-test")
        app.webViews.buttons["连接"].tap()
        let video=app.otherElements["native-video"]
        XCTAssertTrue(video.waitForExistence(timeout:20));waitFrames(video)
        let epoch=metric(video,"epoch"),frames=metric(video,"frames")
        launchFixture(source)
        clipboardChanged=true;copyFixtureText(source,"clipboard-seed");assertFixtureClipboard(source,text)
        app.activate();waitFrames(video,after:frames);XCTAssertEqual(metric(video,"epoch"),epoch)
        let upload=app.webViews.buttons["剪贴板 ↑"]
        let enabled=expectation(for:NSPredicate { _,_ in upload.isEnabled },evaluatedWith:upload)
        wait(for:[enabled],timeout:10)
        app.webViews.buttons["剪贴板 ↑"].tap()
        let systemPaste=app.descendants(matching:.any)["clipboard-system-paste"].firstMatch
        XCTAssertTrue(systemPaste.waitForExistence(timeout:10));XCTAssertTrue(systemPaste.isEnabled);systemPaste.tap()
        for label in ["Allow Paste","允许粘贴"] {if app.alerts.buttons[label].exists {app.alerts.buttons[label].tap()}}
        let uploaded=expectation(for:NSPredicate { [self] _,_ in metric(video,"clipboardReceipts")>0 },evaluatedWith:video)
        wait(for:[uploaded],timeout:20)
        for _ in 0..<2 {
            let frames=metric(video,"frames")
            launchFixture(source);copyFixtureText(source,"clipboard-marker")
            assertFixtureClipboard(source,"keep-local-until-requested")
            app.activate();waitFrames(video,after:frames);XCTAssertEqual(metric(video,"epoch"),epoch)
            let download=app.webViews.buttons["剪贴板 ↓"]
            let enabled=expectation(for:NSPredicate { _,_ in download.isEnabled },evaluatedWith:download);wait(for:[enabled],timeout:10)
            let receipts=metric(video,"clipboardReceipts")
            download.tap()
            let downloaded=expectation(for:NSPredicate { [self] _,_ in metric(video,"clipboardReceipts")>receipts },evaluatedWith:video)
            wait(for:[downloaded],timeout:20)
            XCTAssertTrue(app.webViews.staticTexts["已复制远端文本"].waitForExistence(timeout:20))
            launchFixture(source);assertFixtureClipboard(source,text)
        }
    }
    func testNativeAudioPlaybackAndBackground() throws {
        guard let host=ProcessInfo.processInfo.environment["VNT_FIXTURE_HOST"],ProcessInfo.processInfo.environment["VNT_FIXTURE_AUDIO"]=="1" else {throw XCTSkip("Requires the synthetic fixture with --audio")}
        let app=application()
        app.launchEnvironment["VNT_TEST_SETTINGS"]="{\"width\":640,\"height\":360,\"fps\":15,\"bitrate\":1000,\"codec\":\"h264\",\"encoderMode\":\"software\",\"audio\":true}"
        app.launch()
        defer {if app.webViews.buttons["断开连接"].exists {app.webViews.buttons["断开连接"].tap()};app.terminate()}
        XCTAssertTrue(app.webViews.buttons["连接"].waitForExistence(timeout:20))
        fill(app.webViews.textFields.element(boundBy:0),host)
        fill(app.webViews.textFields.element(boundBy:1),"39875")
        fill(app.webViews.secureTextFields.element(boundBy:0),"android-test")
        app.webViews.buttons["连接"].tap()
        let video=app.otherElements["native-video"]
        XCTAssertTrue(video.waitForExistence(timeout:20));waitFrames(video)
        let playing=expectation(for:NSPredicate { [self] _,_ in metric(video,"audioFrames")>4800 && metric(video,"audioNonzero")>0 && metric(video,"audioRunning")==1 },evaluatedWith:video)
        wait(for:[playing],timeout:20)
        let epoch=metric(video,"epoch"),frames=metric(video,"audioFrames")
        XCUIDevice.shared.press(.home);app.activate()
        let resumed=expectation(for:NSPredicate { [self] _,_ in metric(video,"audioFrames")>frames+4800 && metric(video,"audioRunning")==1 },evaluatedWith:video)
        wait(for:[resumed],timeout:20)
        XCTAssertEqual(metric(video,"epoch"),epoch)
    }
}
