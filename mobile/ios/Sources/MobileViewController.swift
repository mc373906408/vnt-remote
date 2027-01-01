import UIKit
import WebKit
import AVFoundation

private final class AssetHandler:NSObject,WKURLSchemeHandler {
    func webView(_ webView:WKWebView,start task:WKURLSchemeTask) {
        guard let url=task.request.url,url.scheme=="vnt-mobile",url.host=="app",let root=Bundle.main.resourceURL?.appendingPathComponent("mobile-ui") else {task.didFailWithError(URLError(.badURL));return}
        let file=root.appendingPathComponent(url.path).standardizedFileURL
        guard file.path.hasPrefix(root.path+"/"),let data=try? Data(contentsOf:file) else {task.didFailWithError(URLError(.fileDoesNotExist));return}
        let mime:[String:String]=["html":"text/html","js":"text/javascript","css":"text/css","wasm":"application/wasm","json":"application/json"]
        // A plain URLResponse becomes Fetch status 0 for custom schemes.
        // wasm-bindgen checks Response.ok before compiling the module.
        let headers=["Content-Type":mime[file.pathExtension] ?? "application/octet-stream","Content-Length":String(data.count)]
        guard let response=HTTPURLResponse(url:url,statusCode:200,httpVersion:"HTTP/1.1",headerFields:headers) else {task.didFailWithError(URLError(.badServerResponse));return}
        task.didReceive(response)
        task.didReceive(data);task.didFinish()
    }
    func webView(_ webView:WKWebView,stop task:WKURLSchemeTask) {}
}
private final class Messages:NSObject,WKScriptMessageHandler {
    weak var owner:MobileViewController?
    func userContentController(_ userContentController:WKUserContentController,didReceive message:WKScriptMessage) {owner?.message(message)}
}
private final class OverlayWebView:WKWebView {
    var viewport=CGRect.zero
    var nativeTouches=false
    override func hitTest(_ point:CGPoint,with event:UIEvent?)->UIView? {
        if nativeTouches && viewport.contains(point) {return nil}
        return super.hitTest(point,with:event)
    }
}
private final class ClipboardPasteTarget:UIView {
    override init(frame:CGRect) {super.init(frame:frame);pasteConfiguration=UIPasteConfiguration(forAccepting:NSString.self)}
    required init?(coder:NSCoder) {fatalError("init(coder:) has not been implemented")}
    var receive:(([NSItemProvider])->Void)?
    override func paste(itemProviders:[NSItemProvider]) {receive?(itemProviders)}
}
private final class ClipboardUploadSheet:UIViewController {
    var receive:((String)->Void)?
    var cancel:(()->Void)?
    private let target=ClipboardPasteTarget()
    private let status=UILabel()
    override func loadView() {view=target}
    override func viewDidLoad() {
        super.viewDidLoad();view.backgroundColor = .systemBackground
        status.text="轻点系统粘贴按钮，将剪贴板中的文本上传到远端。"
        status.numberOfLines=0;status.font = .preferredFont(forTextStyle:.body)
        let configuration=UIPasteControl.Configuration();configuration.displayMode = .iconAndLabel
        configuration.baseBackgroundColor = .systemBlue;configuration.baseForegroundColor = .white;configuration.cornerStyle = .capsule
        let paste=UIPasteControl(configuration:configuration);paste.target=target;paste.accessibilityIdentifier="clipboard-system-paste"
        let close=UIButton(type:.system);close.setTitle("取消上传",for:.normal);close.addTarget(self,action:#selector(closeSheet),for:.touchUpInside)
        let stack=UIStackView(arrangedSubviews:[status,paste,close]);stack.axis = .vertical;stack.spacing=24;stack.alignment = .center
        stack.translatesAutoresizingMaskIntoConstraints=false;view.addSubview(stack)
        NSLayoutConstraint.activate([stack.leadingAnchor.constraint(equalTo:view.layoutMarginsGuide.leadingAnchor),stack.trailingAnchor.constraint(equalTo:view.layoutMarginsGuide.trailingAnchor),stack.centerYAnchor.constraint(equalTo:view.centerYAnchor)])
        target.receive={ [weak self] providers in
            #if DEBUG
            NSLog("VNT clipboard upload provider count=%lu",providers.count)
            #endif
            guard let self,let provider=providers.first(where:{$0.canLoadObject(ofClass:NSString.self)}) else{return}
            _ = provider.loadObject(ofClass:NSString.self) { [weak self] value,error in
                DispatchQueue.main.async { [weak self] in
                    guard let self else{return}
                    #if DEBUG
                    NSLog("VNT clipboard upload text loaded=%d",value is String ? 1:0)
                    #endif
                    if let text=value as? String {self.receive?(text)} else {self.status.text="无法读取文本，请重新粘贴。"}
                }
            }
        }
    }
    @objc private func closeSheet() {cancel?();dismiss(animated:true)}
}
final class MobileViewController:UIViewController,WKNavigationDelegate {
    private var web:OverlayWebView!
    private let loadError=UILabel()
    private let video=NativeVideoView()
    private let session=NativeSession()
    private var pageReady=false
    private var visible=false
    private var viewport=CGRect.zero
    private var pending=[(String,String)]()
    private var startupError:String?
    private var fullscreen=false
    private var clipboardDownloadPending=false
    private var clipboardUpload:ClipboardUploadSheet?
    override var prefersStatusBarHidden:Bool {fullscreen}
    override var prefersHomeIndicatorAutoHidden:Bool {fullscreen}
    #if DEBUG
    private var successfulPastes:UInt64=0
    private var clipboardReceipts:UInt64=0
    #endif
    override func viewDidLoad() {
        super.viewDidLoad();view.backgroundColor=UIColor(red:0.04,green:0.07,blue:0.1,alpha:1)
        video.player=session.renderer.layer;video.session=session
        view.addSubview(video)
        let configuration=WKWebViewConfiguration()
        configuration.setURLSchemeHandler(AssetHandler(),forURLScheme:"vnt-mobile")
        configuration.preferences.javaScriptCanOpenWindowsAutomatically=false
        configuration.websiteDataStore = .nonPersistent()
        let messages=Messages();messages.owner=self
        configuration.userContentController.add(messages,name:"vnt")
        let diagnostics="""
        (()=>{const report=reason=>window.webkit.messageHandlers.vnt.postMessage(JSON.stringify({op:'uiLoadError',reason:String(reason).slice(0,1024)}));
        window.addEventListener('error',e=>report(e.message || ('资源加载失败：'+(e.target.src || e.target.href || 'unknown'))),true);
        window.addEventListener('unhandledrejection',e=>report(e.reason?.message || e.reason));
        document.addEventListener('securitypolicyviolation',e=>report('内容安全策略阻止资源：'+e.blockedURI));})();
        """
        configuration.userContentController.addUserScript(WKUserScript(source:diagnostics,injectionTime:.atDocumentStart,forMainFrameOnly:true))
        web=OverlayWebView(frame:.zero,configuration:configuration)
        web.isOpaque=false;web.backgroundColor = .clear;web.scrollView.backgroundColor = .clear
        web.scrollView.isScrollEnabled=false;web.navigationDelegate=self
        view.addSubview(web)
        loadError.numberOfLines=0;loadError.textColor = .white;loadError.backgroundColor = .black
        loadError.accessibilityIdentifier="shared-ui-error";loadError.isHidden=true;view.addSubview(loadError)
        session.event={ [weak self] name,payload in self?.emit(name,payload) }
        do {try session.open()} catch {startupError=error.localizedDescription;showLoadError(error.localizedDescription)}
        web.load(URLRequest(url:URL(string:"vnt-mobile://app/index.html")!))
    }
    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews();web.frame=view.safeAreaLayoutGuide.layoutFrame;loadError.frame=web.frame.insetBy(dx:16,dy:16);layoutVideo()
    }
    private func layoutVideo() {video.frame=viewport.offsetBy(dx:web.frame.minX,dy:web.frame.minY)}
    override func viewDidAppear(_ animated:Bool) {super.viewDidAppear(animated);foreground()}
    override func viewWillDisappear(_ animated:Bool) {background();super.viewWillDisappear(animated)}
    deinit {session.close()}
    func setForeground(_ active:Bool) {
        if active==visible {return}
        if active {foreground()} else {background()}
    }
    @objc private func background() {visible=false;clipboardDownloadPending=false;cancelClipboardUpload();session.foreground(false);emit("ui://foreground","{\"visible\":false}")}
    @objc private func foreground() {visible=true;session.foreground(true);if pageReady {emit("ui://snapshot",session.snapshot())};emit("ui://foreground","{\"visible\":true}")}
    private func emit(_ name:String,_ payload:String) {
        precondition(Thread.isMainThread)
        if name=="client://closed" {fullscreen=false;clipboardDownloadPending=false;cancelClipboardUpload();setNeedsStatusBarAppearanceUpdate();setNeedsUpdateOfHomeIndicatorAutoHidden();reportView()}
        if name=="client://error" {clipboardDownloadPending=false}
        if name=="client://clipboard",clipboardDownloadPending,visible,let data=payload.data(using:.utf8),let value=(try? JSONSerialization.jsonObject(with:data)) as? [String:Any],(value["epoch"] as? NSNumber)?.uint64Value==session.epoch,let text=value["text"] as? String {
            clipboardDownloadPending=false;UIPasteboard.general.string=text;emit("ui://notice",session.json(["message":"已复制远端文本"]))
        }
        #if DEBUG
        if name=="client://connecting" {successfulPastes=0;clipboardReceipts=0}
        if name=="client://clipboard" {clipboardReceipts+=1}
        if name=="client://paste",let data=payload.data(using:.utf8),let value=(try? JSONSerialization.jsonObject(with:data)) as? [String:Any],value["success"] as? Bool==true {successfulPastes+=1}
        #endif
        if !pageReady {if pending.count>=256 {pending.removeFirst()};pending.append((name,payload));return}
        let arguments=session.json(["name":name,"payload":payload])
        web.evaluateJavaScript("(()=>{const v=\(arguments);window.vntEvent(v.name,v.payload)})()",completionHandler:nil)
        let snapshot=session.snapshot()
        if let data=snapshot.data(using:.utf8),let state=(try? JSONSerialization.jsonObject(with:data)) as? [String:Any] {
            #if DEBUG
            let metrics=state["renderStats"] as? [String:Any] ?? [:]
            let audio=session.diagnosticAudioState()
            video.accessibilityValue="epoch=\(state["epoch"] ?? 0) frames=\(metrics["framesTotal"] ?? 0) pastes=\(successfulPastes) clipboardReceipts=\(clipboardReceipts) foreground=\(state["foreground"] ?? false) audioFrames=\(audio.0) audioNonzero=\(audio.1) audioRunning=\(audio.2 ? 1:0)"
            #endif
            web.nativeTouches=state["phase"] as? String=="connected"
            let active=(state["activeStream"] as? NSNumber)?.uint32Value ?? 0
            if let screen=(state["screens"] as? [[String:Any]])?.first(where:{($0["streamId"] as? NSNumber)?.uint32Value==active}),let width=screen["width"] as? NSNumber,let height=screen["height"] as? NSNumber {video.remoteSize=CGSize(width:width.doubleValue,height:height.doubleValue)}
        }
    }
    fileprivate func message(_ message:WKScriptMessage) {
        guard message.frameInfo.isMainFrame,message.frameInfo.request.url?.scheme=="vnt-mobile",message.frameInfo.request.url?.host=="app",let text=message.body as? String,text.utf8.count<=5*1024*1024,let data=text.data(using:.utf8),let value=(try? JSONSerialization.jsonObject(with:data)) as? [String:Any] else{return}
        switch value["op"] as? String {
        case "uiReady":pageReady=true;loadError.isHidden=startupError==nil;pending.removeAll();emit("ui://snapshot",session.snapshot());emit("ui://workspace",session.json(session.workspace));emit("ui://foreground",session.json(["visible":visible]));reportView();if let startupError {emit("client://error",session.json(["reason":startupError]))}
        case "uiLoadError":if !pageReady {showLoadError(value["reason"] as? String ?? "界面加载失败")}
        case "uiViewport":
            let x=(value["x"] as? NSNumber)?.doubleValue ?? 0,y=(value["y"] as? NSNumber)?.doubleValue ?? 0
            let width=(value["width"] as? NSNumber)?.doubleValue ?? 0,height=(value["height"] as? NSNumber)?.doubleValue ?? 0
            guard [x,y,width,height].allSatisfy({$0.isFinite}),width>0,height>0 else{return}
            viewport=CGRect(x:x,y:y,width:width,height:height).intersection(web.bounds)
            web.viewport=viewport;layoutVideo()
        case "uiTextFocus":if value["active"] as? Bool==true {session.resetInput()}
        case "uiView":
            session.resetInput()
            if value["action"] as? String=="fullscreen" {fullscreen.toggle();setNeedsStatusBarAppearanceUpdate();setNeedsUpdateOfHomeIndicatorAutoHidden();reportView()} else {video.changeView(value["action"] as? String ?? "")}
            reportView()
        case "uiKeys":
            guard visible,session.canInput,let target=value["route"] as? [String:Any],let keys=value["keys"] as? [Int],(1...8).contains(keys.count),Set(keys).count==keys.count,keys.allSatisfy({(1...511).contains($0) && $0&255 != 0}),let data=session.snapshot().data(using:.utf8),let state=(try? JSONSerialization.jsonObject(with:data)) as? [String:Any],let screens=state["screens"] as? [[String:Any]],let screen=screens.first(where:{$0["streamId"] as? NSNumber==state["activeStream"] as? NSNumber}),target["epoch"] as? NSNumber==state["epoch"] as? NSNumber,target["streamId"] as? NSNumber==state["activeStream"] as? NSNumber,target["generation"] as? NSNumber==screen["generation"] as? NSNumber,target["revision"] as? NSNumber==state["revision"] as? NSNumber else {return}
            session.resetInput()
            let down=keys.map {(Int32(3),Int32($0&255),Int32(($0&256)==0 ? 0:1),Int32(1),Float(0),Float(0))}
            let up=keys.reversed().map {(Int32(3),Int32($0&255),Int32(($0&256)==0 ? 0:1),Int32(0),Float(0),Float(0))}
            session.input(down+up)
        case "uiClipboard":
            guard visible,session.canInput,(value["epoch"] as? NSNumber)?.uint64Value==session.epoch else {return}
            if value["action"] as? String=="upload" {
                showClipboardUpload()
            } else if value["action"] as? String=="download" {clipboardDownloadPending=true;if !session.command(["op":"clipboard","epoch":session.epoch]) {clipboardDownloadPending=false}}
        case "uiConnect":if let connection=value["connection"] as? [String:Any] {session.connect(connection,settings:value["settings"] as? [String:Any] ?? [:],keymap:value["keymap"] as? [String:Any] ?? [:])}
        case "uiSaveConfig":if let config=value["config"] as? [String:Any] {do {try session.saveWorkspace(config);emit("ui://workspace",session.json(session.workspace))} catch {emit("ui://workspaceError",session.json(["reason":error.localizedDescription]))}}
        case "uiDisconnect":session.resetInput();_ = session.command(["op":"disconnect"])
        case "uiCommand":if let command=value["command"] as? [String:Any] {_ = session.command(command)}
        case "uiText":if let text=value["text"] as? String {_ = session.command(["op":"clipboard","epoch":session.epoch,"text":text,"paste":true])}
        case "uiKeyboard":web.evaluateJavaScript("document.getElementById('remote-text')?.focus()",completionHandler:nil)
        default:break
        }
    }
    private func reportView() {emit("ui://view",session.json(["fullscreen":fullscreen,"trackpad":video.trackpad,"movePicture":video.movePicture]))}
    private func cancelClipboardUpload() {let sheet=clipboardUpload;clipboardUpload=nil;sheet?.dismiss(animated:false)}
    private func showClipboardUpload() {
        guard presentedViewController==nil else{return}
        let epoch=session.epoch,sheet=ClipboardUploadSheet();clipboardUpload=sheet
        sheet.modalPresentationStyle = .pageSheet;sheet.sheetPresentationController?.detents=[.medium()]
        sheet.receive={ [weak self,weak sheet] text in
            guard let self,let sheet,self.clipboardUpload === sheet else{return}
            self.clipboardUpload=nil;sheet.dismiss(animated:true)
            #if DEBUG
            NSLog("VNT clipboard upload dispatch foreground=%d input=%d epoch=%d",self.visible ? 1:0,self.session.canInput ? 1:0,self.session.epoch==epoch ? 1:0)
            #endif
            guard self.visible,self.session.canInput,self.session.epoch==epoch else{return}
            _ = self.session.command(["op":"clipboard","epoch":epoch,"text":text,"paste":false])
        }
        sheet.cancel={ [weak self,weak sheet] in if self?.clipboardUpload === sheet {self?.clipboardUpload=nil} }
        present(sheet,animated:true)
    }
    private func showLoadError(_ reason:String) {
        loadError.text="界面加载失败\n"+reason;loadError.isHidden=false
        NSLog("VNT shared UI load error: %@",reason)
    }
    func webView(_ webView:WKWebView,didFail navigation:WKNavigation!,withError error:Error) {showLoadError(error.localizedDescription)}
    func webView(_ webView:WKWebView,didFailProvisionalNavigation navigation:WKNavigation!,withError error:Error) {showLoadError(error.localizedDescription)}
    func webView(_ webView:WKWebView,decidePolicyFor action:WKNavigationAction,decisionHandler:@escaping(WKNavigationActionPolicy)->Void) {
        let url=action.request.url;decisionHandler(url?.scheme=="vnt-mobile" && url?.host=="app" ? .allow:.cancel)
    }
}

private final class NativeVideoView:UIView {
    weak var session:NativeSession?
    var player:AVSampleBufferDisplayLayer? {didSet{if let player {layer.addSublayer(player)};setNeedsLayout()}}
    var remoteSize=CGSize(width:1920,height:1080) {didSet{setNeedsLayout()}}
    private var zoom:CGFloat=1
    private var dragging=false
    private(set) var trackpad=false
    private(set) var movePicture=false
    private var offset=CGPoint.zero
    private var cursor=CGPoint(x:0.5,y:0.5)
    private var imageRect:CGRect {
        guard bounds.width>0,bounds.height>0,remoteSize.width>0,remoteSize.height>0 else{return bounds}
        let fit=AVMakeRect(aspectRatio:remoteSize,insideRect:bounds)
        let width=fit.width*zoom,height=fit.height*zoom
        return CGRect(x:(bounds.width-width)/2+offset.x,y:(bounds.height-height)/2+offset.y,width:width,height:height)
    }
    override init(frame:CGRect) {
        super.init(frame:frame);clipsToBounds=true;isMultipleTouchEnabled=true;backgroundColor = .black
        isAccessibilityElement=true;accessibilityIdentifier="native-video";accessibilityLabel="远程桌面画面"
        let tap=UITapGestureRecognizer(target:self,action:#selector(tap(_:)));addGestureRecognizer(tap)
        let drag=UIPanGestureRecognizer(target:self,action:#selector(drag(_:)));drag.maximumNumberOfTouches=1;addGestureRecognizer(drag);tap.require(toFail:drag)
        let scroll=UIPanGestureRecognizer(target:self,action:#selector(scroll(_:)));scroll.minimumNumberOfTouches=2;scroll.maximumNumberOfTouches=2;addGestureRecognizer(scroll)
        let pinch=UIPinchGestureRecognizer(target:self,action:#selector(pinch(_:)));addGestureRecognizer(pinch);scroll.require(toFail:pinch)
        let right=UILongPressGestureRecognizer(target:self,action:#selector(rightClick(_:)));addGestureRecognizer(right);tap.require(toFail:right)
    }
    required init?(coder:NSCoder) {fatalError("init(coder:) has not been implemented")}
    func changeView(_ action:String) {
        dragging=false
        switch action {
        case "fit":zoom=1;offset = .zero
        case "original":let fit=AVMakeRect(aspectRatio:remoteSize,insideRect:bounds);zoom=min(8,max(0.1,remoteSize.width/max(1,fit.width*(window?.screen.scale ?? 1))));offset = .zero
        case "trackpad":trackpad.toggle()
        case "movePicture":movePicture.toggle()
        default:break
        }
        setNeedsLayout()
    }
    private func moveImage(_ delta:CGPoint) {
        let rect=imageRect;let x=max(0,(rect.width-bounds.width)/2),y=max(0,(rect.height-bounds.height)/2)
        offset=CGPoint(x:min(x,max(-x,offset.x+delta.x)),y:min(y,max(-y,offset.y+delta.y)));setNeedsLayout()
    }
    override func layoutSubviews() {super.layoutSubviews();CATransaction.begin();CATransaction.setDisableActions(true);player?.frame=imageRect;CATransaction.commit()}
    private func point(_ point:CGPoint)->(Float,Float) {let rect=imageRect;return (Float(min(1,max(0,(point.x-rect.minX)/max(1,rect.width)))),Float(min(1,max(0,(point.y-rect.minY)/max(1,rect.height)))))}
    @objc private func tap(_ gesture:UITapGestureRecognizer) {let p=trackpad ? (Float(cursor.x),Float(cursor.y)):point(gesture.location(in:self));session?.input([(0,0,0,0,p.0,p.1),(1,1,1,0,0,0),(1,1,0,0,0,0)])}
    @objc private func rightClick(_ gesture:UILongPressGestureRecognizer) {if gesture.state == .began {session?.resetInput();dragging=false;let p=trackpad ? (Float(cursor.x),Float(cursor.y)):point(gesture.location(in:self));session?.input([(0,0,0,0,p.0,p.1),(1,2,1,0,0,0),(1,2,0,0,0,0)])}}
    @objc private func drag(_ gesture:UIPanGestureRecognizer) {
        if movePicture {if gesture.state == .began {session?.resetInput()};if gesture.state == .changed {moveImage(gesture.translation(in:self));gesture.setTranslation(.zero,in:self)};return}
        if trackpad {
            if gesture.state == .began {session?.resetInput()}
            if gesture.state == .changed {let d=gesture.translation(in:self);let rect=imageRect;cursor=CGPoint(x:min(1,max(0,cursor.x+d.x/max(1,rect.width))),y:min(1,max(0,cursor.y+d.y/max(1,rect.height))));session?.input([(0,0,0,0,Float(cursor.x),Float(cursor.y))]);gesture.setTranslation(.zero,in:self)}
            return
        }
        let p=point(gesture.location(in:self))
        switch gesture.state {
        case .began:dragging=true;session?.input([(0,0,0,0,p.0,p.1),(1,1,1,0,0,0)])
        case .changed:if dragging {session?.input([(0,0,0,0,p.0,p.1)])}
        case .ended,.cancelled,.failed:if dragging {session?.input([(0,0,0,0,p.0,p.1),(1,1,0,0,0,0)]);dragging=false;session?.resetInput()}
        default:break
        }
    }
    @objc private func scroll(_ gesture:UIPanGestureRecognizer) {
        if gesture.state == .began {session?.resetInput()}
        if gesture.state == .changed {let d=gesture.translation(in:self);if movePicture {moveImage(d)} else {session?.input([(2,0,0,0,Float(-d.x/40),Float(-d.y/40))])};gesture.setTranslation(.zero,in:self)}
    }
    @objc private func pinch(_ gesture:UIPinchGestureRecognizer) {
        if gesture.state == .began {session?.resetInput();dragging=false}
        if gesture.state == .changed {zoom=min(8,max(1,zoom*gesture.scale));gesture.scale=1;moveImage(.zero)}
    }
}
