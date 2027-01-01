import Foundation
import AVFoundation
import VideoToolbox
import Security

private final class InterleavedAudioBuffer {
    let samples=UnsafeMutablePointer<Float>.allocate(capacity:480*2)
    deinit {samples.deallocate()}
}

final class NativeSession {
    private let handleLock=NSLock()
    private var nativeHandle:UInt64=0
    private(set) var handle:UInt64 {
        get {handleLock.lock();defer{handleLock.unlock()};return nativeHandle}
        set {handleLock.lock();nativeHandle=newValue;handleLock.unlock()}
    }
    var event: ((String, String) -> Void)?
    let renderer = NativeVideoRenderer()
    private var audio: AVAudioEngine?
    #if DEBUG
    private let audioMetricsLock=NSLock()
    private var audioFrames:UInt64=0
    private var audioNonzeroCallbacks:UInt64=0
    func diagnosticAudioState()->(UInt64,UInt64,Bool) {
        audioMetricsLock.lock();let frames=audioFrames,nonzero=audioNonzeroCallbacks;audioMetricsLock.unlock()
        return (frames,nonzero,audio?.isRunning==true)
    }
    #endif
    private let lock = NSLock()
    private var route: (UInt64, UInt32, UInt32, UInt64)?
    var canInput:Bool {lock.lock();defer{lock.unlock()};return visible && route != nil}
    private var visible = false
    private var timer: DispatchSourceTimer?
    private(set) var workspace=[String:Any]()
    private let workspaceKey:[String:Any]=[kSecClass as String:kSecClassGenericPassword,kSecAttrService as String:"com.rustvnt.remote.workspace",kSecAttrAccount as String:"workspace"]

    func open() throws {
        var query=workspaceKey;query[kSecReturnData as String]=true;query[kSecMatchLimit as String]=kSecMatchLimitOne
        var stored:CFTypeRef?
        let status=SecItemCopyMatching(query as CFDictionary,&stored)
        if status==errSecSuccess,let data=stored as? Data {workspace=(try JSONSerialization.jsonObject(with:data)) as? [String:Any] ?? [:]}
        else if status != errSecItemNotFound {throw NSError(domain:NSOSStatusErrorDomain,code:Int(status))}
        let files = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        try FileManager.default.createDirectory(at: files, withIntermediateDirectories: true)
        let context = Unmanaged.passRetained(self).toOpaque()
        var callbacks = VntMobileCallbacks(abi_version: 1, context: context, event: { context, name, nameCount, data, count in
            guard let context, let name, let data else { return }
            let session = Unmanaged<NativeSession>.fromOpaque(context).takeUnretainedValue()
            let event = String(decoding: UnsafeBufferPointer(start:name,count:nameCount),as:UTF8.self)
            let payload = String(decoding: UnsafeBufferPointer(start:data,count:count),as:UTF8.self)
            session.receive(event, payload)
        }, media: { context, epoch, data, count in
            guard let context, let data else { return }
            let session = Unmanaged<NativeSession>.fromOpaque(context).takeUnretainedValue()
            session.renderer.metadata(epoch:epoch,data:Data(bytes:data,count:count))
        }, video: { context, epoch, stream, generation, pts, keyframe, data, count in
            guard let context, let data else { return }
            let session = Unmanaged<NativeSession>.fromOpaque(context).takeUnretainedValue()
            session.renderer.video(epoch:epoch,stream:stream,generation:generation,pts:pts,keyframe:keyframe != 0,pointer:data,count:count)
        }, lifecycle: { context, epoch, action, visible in
            guard let context else { return }
            let session = Unmanaged<NativeSession>.fromOpaque(context).takeUnretainedValue()
            session.renderer.lifecycle(epoch:epoch,action:action,visible:visible != 0)
            if action == 1 || (action == 2 && visible == 0) { DispatchQueue.main.async { session.stopAudio() } }
        }, release_context: { context in
            if let context { Unmanaged<NativeSession>.fromOpaque(context).release() }
        })
        handle = files.path.withCString { vnt_mobile_create($0,&callbacks) }
        if handle == 0 { Unmanaged<NativeSession>.fromOpaque(context).release(); throw NSError(domain:"VNT",code:1,userInfo:[NSLocalizedDescriptionKey:lastError()]) }
        renderer.report = { [weak self] epoch, needsKeyframe, stats in
            guard let self, self.handle != 0, let data=try? JSONSerialization.data(withJSONObject:stats) else { return }
            data.withUnsafeBytes { buffer in _ = vnt_mobile_render_state(self.handle,epoch,needsKeyframe ? 1:0,buffer.bindMemory(to:UInt8.self).baseAddress,data.count) }
        }
        renderer.failed = { [weak self] epoch, name, reason in
            guard let self, self.handle != 0 else { return }
            let n=Array(name.utf8), r=Array(reason.utf8)
            _ = n.withUnsafeBufferPointer { np in r.withUnsafeBufferPointer { rp in vnt_mobile_decoder_failed(self.handle,epoch,np.baseAddress,n.count,rp.baseAddress,r.count) } }
        }
        if let profiles=workspace["profiles"] as? [[String:Any]] {_ = command(["op":"configure","profiles":profiles])}
    }
    func saveWorkspace(_ value:[String:Any]) throws {
        guard command(["op":"validateWorkspace","config":value]) else {throw NSError(domain:"VNTWorkspace",code:1,userInfo:[NSLocalizedDescriptionKey:lastError()])}
        let data=try JSONSerialization.data(withJSONObject:value)
        let update=[kSecValueData as String:data]
        var status=SecItemUpdate(workspaceKey as CFDictionary,update as CFDictionary)
        if status==errSecItemNotFound {var item=workspaceKey;item[kSecValueData as String]=data;item[kSecAttrAccessible as String]=kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly;status=SecItemAdd(item as CFDictionary,nil)}
        guard status==errSecSuccess else {throw NSError(domain:NSOSStatusErrorDomain,code:Int(status))}
        workspace=value
        _ = command(["op":"configure","profiles":value["profiles"] ?? []])
    }
    func close() {
        event=nil;stopAudio();timer?.cancel();timer=nil
        let old=handle;handle=0
        if old != 0 {vnt_mobile_close(old)}
    }
    deinit { if handle != 0 {vnt_mobile_close(handle)} }
    private func lastError()->String {
        var data=[UInt8](repeating:0,count:vnt_mobile_last_error(nil,0))
        _ = data.withUnsafeMutableBufferPointer {vnt_mobile_last_error($0.baseAddress,$0.count)}
        return String(decoding:data.dropLast(),as:UTF8.self)
    }
    @discardableResult func command(_ value:[String:Any])->Bool {
        guard handle != 0, let data=try? JSONSerialization.data(withJSONObject:value) else {return false}
        let result=data.withUnsafeBytes {vnt_mobile_command(handle,$0.bindMemory(to:UInt8.self).baseAddress,data.count)}
        if result==0 { event?("client://error",json(["epoch":epoch,"reason":lastError()])) }
        return result != 0
    }
    func snapshot()->String {
        for _ in 0..<3 {
            let count=vnt_mobile_snapshot(handle,nil,0)
            if count==0 {return "{}"}
            var buffer=[UInt8](repeating:0,count:count)
            let required=buffer.withUnsafeMutableBufferPointer {vnt_mobile_snapshot(handle,$0.baseAddress,count)}
            if required>0 && required<=count {return String(decoding:buffer.prefix(required-1),as:UTF8.self)}
        }
        return "{}"
    }
    private(set) var epoch:UInt64=0
    func foreground(_ value:Bool) {visible=value;_ = command(["op":"foreground","visible":value]);if !value {resetInput();stopAudio()} else {restoreAudio()} }
    func connect(_ connection:[String:Any],settings:[String:Any]=[:],keymap:[String:Any]=[:]) {
        var connection=connection
        #if DEBUG
        if let raw=ProcessInfo.processInfo.environment["VNT_TEST_SETTINGS"],let data=raw.data(using:.utf8),let quality=(try? JSONSerialization.jsonObject(with:data)) as? [String:Any] {connection["quality"]=quality}
        #endif
        _ = command(["op":"disconnect"])
        var decoders=[[String:Any]]()
        for (codec,type) in [("hevc",kCMVideoCodecType_HEVC),("h264",kCMVideoCodecType_H264)] {
            if VTIsHardwareDecodeSupported(type) {decoders.append(["codec":codec,"name":"videotoolbox-\(codec)-hardware","hardware":true,"maxWidth":3840,"maxHeight":2160,"maxFps":60])}
        }
        _ = command(["op":"connectDevice","connection":connection,"settings":settings,"keymap":keymap,"decoders":decoders])
    }
    private var audioEnabled=false
    private func receive(_ name:String,_ payload:String) {
        DispatchQueue.main.async { [self] in
            if handle==0 {return}
            if let data=payload.data(using:.utf8),let value=(try? JSONSerialization.jsonObject(with:data)) as? [String:Any] {
                if name=="client://connecting" {epoch=(value["epoch"] as? NSNumber)?.uint64Value ?? 0;audioEnabled=false;stopAudio();lock.lock();route=nil;lock.unlock()}
                if let e=value["epoch"] as? NSNumber, e.uint64Value != epoch && name != "client://connecting" {return}
                if name=="client://connected" {audioEnabled=value["audioEnabled"] as? Bool ?? false;restoreAudio()}
                if name=="client://closed" {audioEnabled=false;stopAudio();lock.lock();route=nil;lock.unlock()}
            }
            updateRoute()
            event?(name,payload)
        }
    }
    private func updateRoute() {
        guard let data=snapshot().data(using:.utf8),let state=(try? JSONSerialization.jsonObject(with:data)) as? [String:Any] else {return}
        let active=(state["activeStream"] as? NSNumber)?.uint32Value ?? 0
        let screens=state["screens"] as? [[String:Any]] ?? []
        let screen=screens.first {($0["streamId"] as? NSNumber)?.uint32Value==active}
        let info=state["info"] as? [String:Any]
        lock.lock();defer{lock.unlock()}
        if state["phase"] as? String=="connected",state["foreground"] as? Bool==true,state["controlOnline"] as? Bool==true,info?["viewOnly"] as? Bool==false,screen?["available"] as? Bool==true {
            route=((state["epoch"] as? NSNumber)?.uint64Value ?? epoch,active,(screen?["generation"] as? NSNumber)?.uint32Value ?? 0,(state["revision"] as? NSNumber)?.uint64Value ?? 0)
        } else {route=nil}
    }
    func resetInput() {
        lock.lock();let connected=route != nil;lock.unlock()
        if connected {_ = command(["op":"resetInput","epoch":epoch])}
    }
    func input(_ records:[(Int32,Int32,Int32,Int32,Float,Float)]) {
        guard visible else {return}
        lock.lock();let target=route;lock.unlock()
        guard let target else {return}
        var data=Data(capacity:records.count*24)
        func append(_ value:UInt32) {var value=value.littleEndian;withUnsafeBytes(of:&value){data.append(contentsOf:$0)}}
        for r in records {append(UInt32(bitPattern:r.0));append(UInt32(bitPattern:r.1));append(UInt32(bitPattern:r.2));append(UInt32(bitPattern:r.3));append(r.4.bitPattern);append(r.5.bitPattern)}
        _ = data.withUnsafeBytes {vnt_mobile_input(handle,target.0,target.1,target.2,target.3,$0.bindMemory(to:UInt8.self).baseAddress,data.count)}
    }
    private func restoreAudio() {
        guard visible,audioEnabled,audio==nil,handle != 0 else {return}
        do {
            try AVAudioSession.sharedInstance().setCategory(.playback,mode:.default)
            try AVAudioSession.sharedInstance().setPreferredIOBufferDuration(0.01)
            try AVAudioSession.sharedInstance().setActive(true)
            let engine=AVAudioEngine()
            let format=AVAudioFormat(standardFormatWithSampleRate:48000,channels:2)!
            let scratch=InterleavedAudioBuffer()
            let source=AVAudioSourceNode(format:format) { [weak self] _,_,frames,list in
                let buffers=UnsafeMutableAudioBufferListPointer(list)
                for buffer in buffers {if let data=buffer.mData {memset(data,0,Int(buffer.mDataByteSize))}}
                guard let self,self.handle != 0,buffers.count==2,let left=buffers[0].mData?.assumingMemoryBound(to:Float.self),let right=buffers[1].mData?.assumingMemoryBound(to:Float.self) else {return noErr}
                let total=min(Int(frames),Int(buffers[0].mDataByteSize)/4,Int(buffers[1].mDataByteSize)/4)
                var rendered=0
                #if DEBUG
                var nonzero=false
                #endif
                while rendered<total {
                    let count=vnt_mobile_read_audio(self.handle,UnsafeMutableRawPointer(scratch.samples).assumingMemoryBound(to:UInt8.self),min(total-rendered,480)*8)
                    if count==0 {break}
                    let copied=count/8
                    for index in 0..<copied {
                        let l=scratch.samples[index*2],r=scratch.samples[index*2+1]
                        left[rendered+index]=l;right[rendered+index]=r
                        #if DEBUG
                        if abs(l)>0.00001 || abs(r)>0.00001 {nonzero=true}
                        #endif
                    }
                    rendered+=copied
                }
                #if DEBUG
                if rendered>0 {
                    self.audioMetricsLock.lock();self.audioFrames+=UInt64(rendered);if nonzero {self.audioNonzeroCallbacks+=1};self.audioMetricsLock.unlock()
                }
                #endif
                return noErr
            }
            engine.attach(source);engine.connect(source,to:engine.mainMixerNode,format:format)
            try engine.start();audio=engine
        } catch {event?("client://error",json(["epoch":epoch,"reason":"音频播放失败："+error.localizedDescription]))}
    }
    private func stopAudio() {audio?.stop();audio=nil}
    func json(_ value:[String:Any])->String {String(data:(try? JSONSerialization.data(withJSONObject:value)) ?? Data(),encoding:.utf8) ?? "{}"}
}
