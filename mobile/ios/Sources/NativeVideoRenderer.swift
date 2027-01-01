import Foundation
import AVFoundation
import VideoToolbox

private final class DecodeContext {
    weak var renderer: NativeVideoRenderer?
    let epoch: UInt64
    let generation: UInt32
    let revision:UInt64
    init(_ renderer:NativeVideoRenderer,_ epoch:UInt64,_ generation:UInt32,_ revision:UInt64) {self.renderer=renderer;self.epoch=epoch;self.generation=generation;self.revision=revision}
}

final class NativeVideoRenderer {
    let layer = AVSampleBufferDisplayLayer()
    var report: ((UInt64,Bool,[String:Any])->Void)?
    var failed: ((UInt64,String,String)->Void)?
    private let queue=DispatchQueue(label:"vnt-video",qos:.userInteractive)
    private let encoded=DispatchSemaphore(value:3)
    private let display=DispatchSemaphore(value:2)
    private let stateLock=NSLock()
    private var displayEpoch:UInt64=0
    private var displayRevision:UInt64=0
    private var revision:UInt64=0
    private var epoch:UInt64=0
    private var active:UInt32=0
    private var configs=[UInt32:[String:Any]]()
    private var choices=[[String:Any]]()
    private var decoder:VTDecompressionSession?
    private var context:UnsafeMutableRawPointer?
    private var format:CMFormatDescription?
    private var generation:UInt32=0
    private var waiting=true
    private var visible=true
    private var decoderName=""
    private var total:UInt64=0
    private var rendered:UInt64=0
    private var timer:DispatchSourceTimer?
    init() {
        layer.videoGravity = .resizeAspect
        let timer=DispatchSource.makeTimerSource(queue:queue)
        timer.schedule(deadline:.now()+1,repeating:1)
        timer.setEventHandler { [weak self] in
            guard let self,self.epoch != 0 else{return}
            self.report?(self.epoch,self.waiting,["framesTotal":self.total,"renderFps":self.rendered,"decoder":self.decoderName,"queueLength":0])
            self.rendered=0
        }
        timer.resume();self.timer=timer
    }
    deinit {timer?.cancel();if let decoder {VTDecompressionSessionWaitForAsynchronousFrames(decoder);VTDecompressionSessionInvalidate(decoder)};if let context {Unmanaged<DecodeContext>.fromOpaque(context).release()}}
    func lifecycle(epoch:UInt64,action:UInt32,visible:Bool) {queue.async { [self] in
        switch action {
        case 0:
            reset();self.epoch=epoch;active=0;configs.removeAll();choices.removeAll();total=0;rendered=0;self.visible=visible
            stateLock.lock();displayEpoch=epoch;stateLock.unlock()
        case 1:
            if self.epoch==epoch || epoch==0 {reset();self.epoch=0;configs.removeAll();stateLock.lock();displayEpoch=0;stateLock.unlock()}
        case 2:
            self.visible=visible;if !visible {reset()}
        case 3:reset()
        default:break
        }
    }}
    func metadata(epoch:UInt64,data:Data) {queue.async { [self] in
        guard self.epoch==epoch,let value=(try? JSONSerialization.jsonObject(with:data)) as? [String:Any] else{return}
        switch value["type"] as? String {
        case "decoderChoices":choices=value["decoders"] as? [[String:Any]] ?? []
        case "screensState":
            let next=(value["activeStreamId"] as? NSNumber)?.uint32Value ?? 0
            if active != next {reset();active=next}
            for screen in value["screens"] as? [[String:Any]] ?? [] {update(screen)}
        case "streamInfo":update(value)
        case "transportState","desktopState":reset()
        default:break
        }
    }}
    private func update(_ config:[String:Any]) {
        let stream=(config["streamId"] as? NSNumber)?.uint32Value ?? 0
        if stream==0 {return}
        var next=config
        if next["decoderConfig"]==nil,let old=configs[stream],(old["generation"] as? NSNumber)==(next["generation"] as? NSNumber) {next["decoderConfig"]=old["decoderConfig"]}
        let changed = NSDictionary(dictionary:configs[stream] ?? [:]) != NSDictionary(dictionary:next)
        configs[stream]=next
        if changed && stream==active {reset()}
    }
    func video(epoch:UInt64,stream:UInt32,generation:UInt32,pts:UInt32,keyframe:Bool,pointer:UnsafePointer<UInt8>,count:Int) {
        guard count>0,count<=16*1024*1024 else{return}
        if encoded.wait(timeout:.now()) != .success {queue.async { [weak self] in self?.waiting=true };return}
        let data=Data(bytes:pointer,count:count)
        queue.async { [self] in
            defer {encoded.signal()}
            guard self.epoch==epoch,visible,stream==active,let config=configs[stream],(config["generation"] as? NSNumber)?.uint32Value==generation else{return}
            if waiting && !keyframe {return}
            do {
                if decoder==nil {try prepare(config,data,epoch,generation)}
                guard let decoder,let format else{return}
                let units=nalUnits(data)
                var avcc=Data()
                for unit in units {var length=UInt32(unit.count).bigEndian;withUnsafeBytes(of:&length){avcc.append(contentsOf:$0)};avcc.append(unit)}
                var block:CMBlockBuffer?
                var result=CMBlockBufferCreateWithMemoryBlock(allocator:kCFAllocatorDefault,memoryBlock:nil,blockLength:avcc.count,blockAllocator:kCFAllocatorDefault,customBlockSource:nil,offsetToData:0,dataLength:avcc.count,flags:0,blockBufferOut:&block)
                guard result==noErr,let block else{throw failure("无法分配视频缓冲",result)}
                result=avcc.withUnsafeBytes {CMBlockBufferReplaceDataBytes(with:$0.baseAddress!,blockBuffer:block,offsetIntoDestination:0,dataLength:avcc.count)}
                guard result==noErr else{throw failure("无法提交压缩帧",result)}
                var timing=CMSampleTimingInfo(duration:.invalid,presentationTimeStamp:CMTime(value:Int64(pts),timescale:1000),decodeTimeStamp:.invalid)
                var size=avcc.count;var sample:CMSampleBuffer?
                result=CMSampleBufferCreateReady(allocator:kCFAllocatorDefault,dataBuffer:block,formatDescription:format,sampleCount:1,sampleTimingEntryCount:1,sampleTimingArray:&timing,sampleSizeEntryCount:1,sampleSizeArray:&size,sampleBufferOut:&sample)
                guard result==noErr,let sample else{throw failure("视频样本格式无效",result)}
                var flags=VTDecodeInfoFlags()
                result=VTDecompressionSessionDecodeFrame(decoder,sampleBuffer:sample,flags:VTDecodeFrameFlags(rawValue:1),frameRefcon:nil,infoFlagsOut:&flags)
                if result != noErr {throw failure("VideoToolbox 解码失败",result)}
                if keyframe {waiting=false}
            } catch {let name=decoderName;reset();failed?(epoch,name,error.localizedDescription)}
        }
    }
    private func prepare(_ config:[String:Any],_ frame:Data,_ epoch:UInt64,_ generation:UInt32) throws {
        let codec=config["codec"] as? String ?? "h264"
        let width=(config["width"] as? NSNumber)?.intValue ?? 0, height=(config["height"] as? NSNumber)?.intValue ?? 0
        let choice = choices.first { candidate in
            (candidate["hardware"] as? Bool) == true && (candidate["codec"] as? String) == codec
                && ((candidate["maxWidth"] as? NSNumber)?.intValue ?? 0) >= width
                && ((candidate["maxHeight"] as? NSNumber)?.intValue ?? 0) >= height
        }
        guard let choice else { throw failure("没有兼容的硬件解码器", -1) }
        decoderName=choice["name"] as? String ?? "videotoolbox"
        let csd=Data((config["decoderConfig"] as? [NSNumber] ?? []).map{$0.uint8Value})
        let all=nalUnits(csd)+nalUnits(frame)
        let types:[UInt8]=codec=="hevc" ? [32,33,34]:[7,8]
        let sets=types.compactMap {type in all.last { unit in guard let byte=unit.first else{return false};return codec=="hevc" ? (byte>>1)&63==type : byte&31==type} }
        guard sets.count==types.count else{throw failure("关键帧缺少视频参数集",-1)}
        let storage=sets.map{$0 as NSData}
        let pointers=storage.map{$0.bytes.assumingMemoryBound(to:UInt8.self)}
        let lengths=storage.map{$0.length}
        var description:CMFormatDescription?
        let result=pointers.withUnsafeBufferPointer { p in lengths.withUnsafeBufferPointer { n in
            if codec=="hevc" {return CMVideoFormatDescriptionCreateFromHEVCParameterSets(allocator:kCFAllocatorDefault,parameterSetCount:sets.count,parameterSetPointers:p.baseAddress!,parameterSetSizes:n.baseAddress!,nalUnitHeaderLength:4,extensions:nil,formatDescriptionOut:&description)}
            return CMVideoFormatDescriptionCreateFromH264ParameterSets(allocator:kCFAllocatorDefault,parameterSetCount:sets.count,parameterSetPointers:p.baseAddress!,parameterSetSizes:n.baseAddress!,nalUnitHeaderLength:4,formatDescriptionOut:&description)
        }}
        guard result==noErr,let description else{throw failure("视频参数集无效",result)}
        let box=Unmanaged.passRetained(DecodeContext(self,epoch,generation,revision)).toOpaque()
        var callback=VTDecompressionOutputCallbackRecord(decompressionOutputCallback: { context,_,status,_,image,_,_ in
            guard let context else{return}
            let box=Unmanaged<DecodeContext>.fromOpaque(context).takeUnretainedValue()
            guard let renderer=box.renderer else{return}
            if status==noErr,let image {renderer.decoded(image,box.epoch,box.generation,box.revision)}
            else {renderer.queue.async { [weak renderer] in guard let renderer,renderer.epoch==box.epoch else{return};renderer.waiting=true }}
        },decompressionOutputRefCon:box)
        let specification = [kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: true] as CFDictionary
        let attributes=[kCVPixelBufferPixelFormatTypeKey:kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,kCVPixelBufferIOSurfacePropertiesKey:[:]] as [CFString:Any] as CFDictionary
        var session:VTDecompressionSession?
        let created=VTDecompressionSessionCreate(allocator:kCFAllocatorDefault,formatDescription:description,decoderSpecification:specification,imageBufferAttributes:attributes,outputCallback:&callback,decompressionSessionOut:&session)
        guard created==noErr,let session else{Unmanaged<DecodeContext>.fromOpaque(box).release();throw failure("无法启动 VideoToolbox",created)}
        context=box;decoder=session;format=description;self.generation=generation
        _ = VTSessionSetProperty(session,key:kVTDecompressionPropertyKey_RealTime,value:kCFBooleanTrue)
    }
    private func decoded(_ image:CVImageBuffer,_ epoch:UInt64,_ generation:UInt32,_ revision:UInt64) {
        guard display.wait(timeout:.now()) == .success else{return}
        DispatchQueue.main.async { [self] in
            defer{display.signal()}
            stateLock.lock();let current=displayEpoch;let currentRevision=displayRevision;stateLock.unlock()
            guard current==epoch && currentRevision==revision else{return}
            var description:CMVideoFormatDescription?
            guard CMVideoFormatDescriptionCreateForImageBuffer(allocator:kCFAllocatorDefault,imageBuffer:image,formatDescriptionOut:&description)==noErr,let description else{return}
            var timing=CMSampleTimingInfo(duration:.invalid,presentationTimeStamp:.zero,decodeTimeStamp:.invalid)
            var sample:CMSampleBuffer?
            guard CMSampleBufferCreateReadyWithImageBuffer(allocator:kCFAllocatorDefault,imageBuffer:image,formatDescription:description,sampleTiming:&timing,sampleBufferOut:&sample)==noErr,let sample else{return}
            if let array=CMSampleBufferGetSampleAttachmentsArray(sample,createIfNecessary:true) {
                let attachment=unsafeBitCast(CFArrayGetValueAtIndex(array,0),to:CFMutableDictionary.self)
                CFDictionarySetValue(attachment,Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),Unmanaged.passUnretained(kCFBooleanTrue).toOpaque())
            }
            if layer.status == .failed {layer.flush()}
            guard layer.isReadyForMoreMediaData else{return}
            layer.enqueue(sample)
            queue.async { [self] in if self.epoch==epoch && self.generation==generation && self.revision==revision {waiting=false;total+=1;rendered+=1} }
        }
    }
    private func reset() {
        revision+=1;stateLock.lock();displayRevision=revision;stateLock.unlock()
        if let decoder {VTDecompressionSessionWaitForAsynchronousFrames(decoder);VTDecompressionSessionInvalidate(decoder)}
        decoder=nil;format=nil
        if let context {Unmanaged<DecodeContext>.fromOpaque(context).release()};context=nil
        waiting=true
        DispatchQueue.main.async { [weak self] in self?.layer.flushAndRemoveImage() }
    }
    private func nalUnits(_ data:Data)->[Data] {
        let bytes=[UInt8](data);if bytes.isEmpty{return []}
        var starts=[(Int,Int)]();var i=0
        while i+2<bytes.count {
            if bytes[i]==0 && bytes[i+1]==0 {
                if bytes[i+2]==1 {starts.append((i,i+3));i+=3;continue}
                if i+3<bytes.count && bytes[i+2]==0 && bytes[i+3]==1 {starts.append((i,i+4));i+=4;continue}
            };i+=1
        }
        if starts.isEmpty {return [data]}
        return starts.enumerated().compactMap {n,s in let end=n+1<starts.count ? starts[n+1].0:bytes.count;return end>s.1 ? Data(bytes[s.1..<end]):nil}
    }
    private func failure(_ message:String,_ status:OSStatus)->NSError {NSError(domain:"VNTVideo",code:Int(status),userInfo:[NSLocalizedDescriptionKey:"\(message) (\(status))"])}
}
