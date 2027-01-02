//! Session-local UHR planning. Keep the last committed capture separate from
//! provisional encoder inputs: only the transport permit can advance the base.
use crate::{create_encoder_for_mode, EncodeError, EncodeParams, EncodedPacket, VideoEncoder};
use std::collections::{HashMap, VecDeque};
use vnt_proto::{pb::EncoderMode, Codec};
use vnt_regions::{
    coder::{Job, RegionCoder, Step},
    BiPlanar,
};

#[derive(Default)]
struct Picture {
    high: Vec<u8>,
    low: Vec<u8>,
    #[cfg(any(windows, target_os = "macos"))]
    gpu: Option<crate::RegionImage>,
}
impl Picture {
    fn cpu_planes(&self, p: &EncodeParams) -> Option<BiPlanar<'_>> {
        #[cfg(any(windows, target_os = "macos"))]
        if self.gpu.is_some() {
            return None;
        }
        Some(self.planes(p))
    }
    fn planes(&self, p: &EncodeParams) -> BiPlanar<'_> {
        let w = p.width as usize;
        let n = w * p.height as usize;
        let (y, uv) = self.high.split_at(n);
        let image = BiPlanar::new(
            y,
            w,
            uv,
            if p.full_chroma { 2 * w } else { w },
            p.width as u16,
            p.height as u16,
            p.full_chroma,
        )
        .unwrap();
        if p.hdr {
            let (y, uv) = self.low.split_at(n);
            image.with_low_bits(y, uv).unwrap()
        } else {
            image
        }
    }
}
struct Pending {
    pts: u64,
    image: Picture,
    full: Option<Job>,
    refinement_continues: bool,
}
type Size = (u16, u16);
struct Track {
    encoder: Box<dyn VideoEncoder>,
    qp: u8,
}

impl Track {
    fn open(
        codec: Codec,
        mode: EncoderMode,
        stream: EncodeParams,
        size: Size,
        kbps: u32,
        qp: u8,
        #[cfg(windows)] gpu: Option<&crate::native::RegionImage>,
    ) -> Result<Self, EncodeError> {
        let mut params = EncodeParams::new(
            size.0.into(),
            size.1.into(),
            stream.fps,
            kbps.clamp(100, 500_000),
        );
        params.gop = u16::MAX.into();
        params.hdr = stream.hdr;
        params.atlas_qp = qp;
        #[cfg(windows)]
        if let Some(image) = gpu {
            return Ok(Self {
                encoder: image.atlas_encoder(codec, &params)?,
                qp,
            });
        }
        #[cfg(target_os = "macos")]
        if mode == EncoderMode::Hardware {
            let encoder = crate::videotoolbox::VtEncoder::configured(codec, params)?;
            return Ok(Self {
                encoder: Box::new(encoder),
                qp,
            });
        }
        let mut encoder = create_encoder_for_mode(codec, mode)?;
        encoder.configure(&params)?;
        Ok(Self { encoder, qp })
    }
}

pub enum RegionAction {
    /// Pixel comparison matched the committed picture. A busy encoder cannot
    /// make this guarantee, even though neither case emits a frame.
    Unchanged,
    Skip,
    Full {
        keyframe: bool,
    },
    Ready(EncodedPacket),
}
pub struct RegionEncoder {
    params: EncodeParams,
    codec: Codec,
    mode: EncoderMode,
    coder: RegionCoder,
    tracks: HashMap<Size, Track>,
    previous: Option<Picture>,
    pending: VecDeque<Pending>,
    scratch: Picture,
    #[cfg(any(windows, target_os = "macos"))]
    tiles: Vec<u32>,
}
fn invalid(message: &str) -> EncodeError {
    EncodeError::Encode(message.into())
}

/// The wire rectangles point from the atlas into the desktop. The GPU gathers
/// in the opposite direction, from desktop pixels into atlas coordinates.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn atlas_copies(plan: &vnt_regions::Plan) -> Result<Vec<[u32; 6]>, EncodeError> {
    if plan.copies.is_empty() || plan.copies.len() > 8192 {
        return Err(EncodeError::Unsupported);
    }
    Ok(plan
        .copies
        .iter()
        .map(|m| [m.src_x, m.src_y, m.dst.x, m.dst.y, m.dst.w, m.dst.h].map(u32::from))
        .collect())
}
impl RegionEncoder {
    pub fn new(params: EncodeParams, codec: Codec, mode: EncoderMode, caps: u32) -> Option<Self> {
        let required = vnt_proto::VIDEO_CAP_REGIONS | vnt_proto::VIDEO_CAP_TIERS;
        if caps & required != required
            || codec == Codec::Av1
            || params.width > 8192
            || params.height > 8192
            || (params.hdr && caps & vnt_proto::VIDEO_CAP_HDR == 0)
            || (params.full_chroma && caps & vnt_proto::VIDEO_CAP_444 == 0)
        {
            return None;
        }
        params.validate().ok()?;
        let coder = RegionCoder::new(params.width as u16, params.height as u16, true)
            .with_dual_atlas(caps & vnt_proto::VIDEO_CAP_DUAL_ATLAS != 0)
            .with_chroma_444(params.full_chroma);
        Some(Self {
            params,
            codec,
            mode,
            coder,
            tracks: HashMap::new(),
            previous: None,
            pending: VecDeque::new(),
            scratch: Picture::default(),
            #[cfg(any(windows, target_os = "macos"))]
            tiles: Vec::new(),
        })
    }
    pub fn reset(&mut self) {
        self.coder.reset();
        self.pending.clear();
        self.previous = None;
        self.tracks.clear();
    }
    pub fn set_rate(&mut self, fps: u32, kbps: u32) {
        self.params.fps = fps;
        self.params.bitrate_kbps = kbps;
        self.coder.set_target_fps(fps);
    }
    pub fn stats(&mut self) -> String {
        self.coder.take_stats().summary()
    }
    pub fn refine_delay(&mut self, now: u64) -> Option<std::time::Duration> {
        if !self.pending.is_empty() {
            return None;
        }
        self.coder
            .refine_due(now)
            .map(std::time::Duration::from_micros)
    }
    #[cfg(any(windows, target_os = "macos"))]
    pub fn native(
        &mut self,
        encoder: &mut dyn VideoEncoder,
        frame: &crate::NativeFrame,
        crop: [u32; 4],
    ) -> Result<bool, EncodeError> {
        if !encoder.is_hardware() {
            return Ok(false);
        }
        let current = self.scratch.gpu.get_or_insert_with(Default::default);
        let previous = self.previous.as_ref().and_then(|p| p.gpu.as_ref());
        encoder.region_image(frame, crop, current, previous, &mut self.tiles)
    }
    pub fn bgra(&mut self, bgra: &[u8]) -> Result<(), EncodeError> {
        #[cfg(any(windows, target_os = "macos"))]
        {
            self.scratch.gpu = None;
        }
        let (w, h) = (self.params.width as usize, self.params.height as usize);
        if self.params.hdr || self.params.full_chroma || bgra.len() != w * h * 4 {
            return Err(invalid("缺少原生区域采集平面"));
        }
        self.scratch.high.resize(w * h * 3 / 2, 0);
        crate::color::bgra_to_nv12(bgra, w, h, &mut self.scratch.high);
        Ok(())
    }
    pub fn plan(&mut self, pts: u64, now: u64, force: bool) -> Result<RegionAction, EncodeError> {
        let p = &self.params;
        let busy = !self.pending.is_empty();
        if self.pending.len() >= 2 || (force && busy) {
            return Ok(RegionAction::Skip);
        }
        let started = std::time::Instant::now();
        let step = if let Some(cur) = self.scratch.cpu_planes(p) {
            let prev = self.previous.as_ref().and_then(|image| image.cpu_planes(p));
            self.coder.plan(prev, cur, force, p.bitrate_kbps, now, busy)
        } else {
            #[cfg(any(windows, target_os = "macos"))]
            {
                #[cfg(windows)]
                let motion = self.scratch.gpu.as_ref().unwrap().motion;
                #[cfg(target_os = "macos")]
                let motion = None;
                let plan = self
                    .previous
                    .as_ref()
                    .and_then(|base| base.gpu.as_ref())
                    .and_then(|_| {
                        vnt_regions::analyze_tiles(
                            p.width as u16,
                            p.height as u16,
                            p.full_chroma,
                            &self.tiles,
                            motion,
                        )
                    });
                self.coder.plan_gpu(plan, force, p.bitrate_kbps, now, busy)
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            unreachable!()
        };
        if std::env::var_os("VNT_REGION_PROFILE").is_some() {
            eprintln!("PLAN {}", started.elapsed().as_micros());
        }
        if matches!(step, Step::Still) {
            // An exact comparison proved that the committed pixels did not
            // change. Keep DXGI's next delta usable without advancing the wire ID.
            #[cfg(windows)]
            if let (Some(base), Some(image)) = (
                self.previous.as_mut().and_then(|p| p.gpu.as_mut()),
                self.scratch.gpu.as_ref(),
            ) {
                base.source_id = image.source_id;
            }
            return Ok(RegionAction::Unchanged);
        }
        let image = std::mem::take(&mut self.scratch);
        self.prepare(step, image, pts, now, false)
    }
    pub fn refine(&mut self, pts: u64, now: u64) -> Result<RegionAction, EncodeError> {
        let Some(image) = self.previous.as_ref() else {
            return Ok(RegionAction::Skip);
        };
        if !self.pending.is_empty() {
            return Ok(RegionAction::Skip);
        }
        let step = self.coder.refine_picture(
            image.cpu_planes(&self.params),
            self.params.bitrate_kbps,
            now,
            false,
        );
        if matches!(step, Step::Still | Step::Wait) {
            return Ok(RegionAction::Skip);
        }
        let image = self.previous.take().unwrap();
        self.prepare(step, image, pts, now, true)
    }
    fn prepare(
        &mut self,
        step: Step,
        image: Picture,
        pts: u64,
        now: u64,
        refine: bool,
    ) -> Result<RegionAction, EncodeError> {
        let data = match step {
            Step::Wait | Step::Still => {
                self.scratch = image;
                return Ok(RegionAction::Skip);
            }
            Step::Packet(bytes) => bytes,
            Step::Encode(mut job) => {
                for size in &job.close {
                    self.tracks.remove(size);
                }
                let mut result = None;
                if job.atlas.is_some() {
                    match self.encode_atlases(&job, &image, pts) {
                        Ok(frames) => result = Some(frames),
                        Err(e) => {
                            log::warn!("图集编码失败，暂时停用此档位: {e}");
                            self.tracks.remove(&job.atlas.unwrap());
                            if let Some(other) = &job.second {
                                self.tracks.remove(&other.size);
                            }
                            self.coder.unavailable(&mut job, now);
                            if refine {
                                self.previous = Some(image);
                                return Ok(RegionAction::Skip);
                            }
                        }
                    }
                }
                let Some((first, second)) = result else {
                    let keyframe = job.key;
                    self.pending.push_back(Pending {
                        pts,
                        image,
                        full: Some(job),
                        refinement_continues: false,
                    });
                    return Ok(RegionAction::Full { keyframe });
                };
                self.coder
                    .finish_parts(
                        job,
                        &first.data,
                        first.keyframe,
                        second.as_ref().map(|p| (p.data.as_slice(), p.keyframe)),
                    )
                    .ok_or_else(|| invalid("图集首帧或画布基准已失效"))?
                    .data
            }
        };
        self.pending.push_back(Pending {
            pts,
            image,
            full: None,
            refinement_continues: refine && self.coder.refinement_continues(),
        });
        Ok(RegionAction::Ready(EncodedPacket {
            encode_end_us: None,
            pts_ms: pts,
            keyframe: false,
            data,
        }))
    }
    fn encode_atlases(
        &mut self,
        job: &Job,
        image: &Picture,
        pts: u64,
    ) -> Result<(EncodedPacket, Option<EncodedPacket>), EncodeError> {
        let first = self.atlas(job, image, false, pts)?;
        let second = if job.second.is_some() {
            Some(self.atlas(job, image, true, pts)?)
        } else {
            None
        };
        Ok((first, second))
    }
    fn atlas(
        &mut self,
        job: &Job,
        image: &Picture,
        second: bool,
        pts: u64,
    ) -> Result<EncodedPacket, EncodeError> {
        let (size, kbps, key) = if second {
            let a = job.second.as_ref().unwrap();
            (a.size, a.kbps, a.key)
        } else {
            (job.atlas.unwrap(), job.kbps, job.key)
        };
        let plan = self
            .coder
            .part(job, second)
            .ok_or_else(|| invalid("图集布局无效"))?;
        let started = std::time::Instant::now();
        #[cfg(windows)]
        if let Some(gpu) = &image.gpu {
            self.tracks
                .retain(|_, track| gpu.matches(track.encoder.as_ref()));
        }
        let restart = match self.tracks.get_mut(&size) {
            Some(track) if track.qp == job.qp => false,
            Some(track) => {
                let applied = track.encoder.set_atlas_qp(job.qp);
                if applied {
                    track.qp = job.qp;
                }
                !applied
            }
            None => true,
        };
        if restart {
            self.tracks.remove(&size);
            // Open only the tier selected by the planner. An automatic session
            // may have fallen back since negotiation, so match its actual input.
            let mode = if self.mode == EncoderMode::Auto {
                if image.cpu_planes(&self.params).is_none() {
                    EncoderMode::Hardware
                } else {
                    EncoderMode::Software
                }
            } else {
                self.mode
            };
            let track = Track::open(
                self.codec,
                mode,
                self.params,
                size,
                kbps,
                job.qp,
                #[cfg(windows)]
                image.gpu.as_ref(),
            )?;
            self.tracks.insert(size, track);
        }
        let track = self.tracks.get_mut(&size).unwrap();
        if key || restart {
            track.encoder.force_keyframe()?;
        }
        let mut packets = Vec::new();
        let before_encode = std::time::Instant::now();
        if let Some(planes) = image.cpu_planes(&self.params) {
            let bytes =
                vnt_regions::pack_atlas(&plan, planes).ok_or_else(|| invalid("图集越界"))?;
            track.encoder.encode(&bytes, pts, &mut packets)?;
        } else {
            #[cfg(any(windows, target_os = "macos"))]
            track
                .encoder
                .encode_atlas(image.gpu.as_ref().unwrap(), &plan, pts, &mut packets)?;
        }
        if std::env::var_os("VNT_REGION_PROFILE").is_some() {
            eprintln!(
                "ATLAS {} {} {} {} {} {} {}",
                before_encode.duration_since(started).as_micros(),
                before_encode.elapsed().as_micros(),
                size.0,
                size.1,
                plan.moves.len(),
                plan.copies.len(),
                job.qp
            );
        }
        if packets.len() != 1
            || packets[0].pts_ms != pts
            || ((key || restart) && !packets[0].keyframe)
            || !vnt_regions::has_nal_header(&packets[0].data)
        {
            return Err(invalid("图集编码未按顺序返回有效访问单元"));
        }
        Ok(packets.pop().unwrap())
    }
    /// Only the full-size codec observes masked access units. Its reference
    /// parser never sees atlas bitstreams, inline pixels or move lists.
    pub fn finish(
        &mut self,
        p: &mut EncodedPacket,
        tracker: &mut crate::dependencies::FrameTracker,
    ) -> Result<vnt_proto::pb::VideoDependencies, EncodeError> {
        // A replacement encoder can return its first IDR before the host
        // announces the epoch. The new planner has no matching source lease.
        if self.pending.is_empty() && self.previous.is_none() && p.keyframe {
            return Ok(tracker.frame(&p.data, true));
        }
        let pending = self
            .pending
            .front_mut()
            .filter(|input| input.pts == p.pts_ms)
            .ok_or_else(|| invalid("区域编码结果已过期"))?;
        let Some(job) = pending.full.take() else {
            let mut dependency = tracker.region(None);
            dependency.refinement_continues = pending.refinement_continues;
            return Ok(dependency);
        };
        let result = self
            .coder
            .finish(job, &p.data, p.keyframe)
            .ok_or_else(|| invalid("整帧参考已失效"))?;
        if result.region {
            let d = tracker.region(Some(&p.data));
            p.data = result.data;
            p.keyframe = false;
            Ok(d)
        } else {
            Ok(tracker.frame(&p.data, p.keyframe))
        }
    }
    pub fn commit(&mut self, id: u64) {
        let Some(pending) = self.pending.pop_front() else {
            return;
        };
        if let Some(old) = self.previous.replace(pending.image) {
            self.scratch = old;
        }
        self.coder.commit(id as u32);
    }
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[test]
#[ignore = "requires a D3D11 or Metal hardware encoder"]
fn native_region_changes_reach_hardware_without_pixel_readback() {
    use crate::dependencies::FrameTracker;
    const W: u32 = 640;
    const H: u32 = 360;
    let crop = [0, 0, W, H];
    let mode = EncoderMode::Hardware;
    #[cfg(windows)]
    let mut upload = crate::native::DesktopInput::default();
    #[cfg(target_os = "macos")]
    let mut upload = vnt_macos::BgraUpload::default();
    let mut picture = |pixels: &[u8]| {
        #[cfg(windows)]
        {
            let input = crate::native::DesktopSource {
                native: None,
                bgra: pixels,
                size: [W, H],
                crop,
                depth: 16,
                cursor: None,
            };
            upload.prepare(input, [W, H]).unwrap().0
        }
        #[cfg(target_os = "macos")]
        std::sync::Arc::new(upload.frame(pixels, W, H).unwrap())
    };
    for codec in [Codec::H264, Codec::Hevc] {
        let mut pixels = vec![0u8; (W * H * 4) as usize];
        let black = picture(&pixels);
        let params = EncodeParams::new(W, H, 60, 8000);
        let mut encoder = create_encoder_for_mode(codec, mode).unwrap();
        #[cfg(windows)]
        encoder.configure_for_source(&params, &black).unwrap();
        #[cfg(target_os = "macos")]
        encoder.configure(&params).unwrap();
        #[cfg(target_os = "macos")]
        encoder.set_color_depth(16);
        let mut regions =
            RegionEncoder::new(params, codec, mode, vnt_proto::VIDEO_CAP_ALL_SDR).unwrap();
        let mut tracker = FrameTracker::new(codec);
        tracker.reset(1);
        let mut packets = Vec::new();
        assert!(regions.native(&mut *encoder, &black, crop).unwrap());
        assert!(matches!(
            regions.plan(0, 1, true).unwrap(),
            RegionAction::Full { keyframe: true }
        ));
        assert!(encoder
            .encode_native_region(&black, crop, 0, &mut packets)
            .unwrap());
        let mut key = packets.pop().unwrap();
        assert!(key.keyframe);
        let base = regions.finish(&mut key, &mut tracker).unwrap();
        regions.commit(base.frame_id);
        assert!(regions.native(&mut *encoder, &black, crop).unwrap());
        assert!(regions.tiles.iter().all(|word| word & 0xffff == 0));
        // Only the final 8x8 cell, in a partial tile at the bottom edge.
        for row in H - 8..H {
            pixels[((row + 1) * W * 4 - 32) as usize..((row + 1) * W * 4) as usize].fill(255);
        }
        let white = picture(&pixels);
        assert!(regions.native(&mut *encoder, &white, crop).unwrap());
        assert_eq!(regions.tiles.len(), 240);
        assert!(regions.tiles[..239].iter().all(|word| word & 0xffff == 0));
        assert_eq!(regions.tiles[239] & 0xffff, 8);
        let mut sent_atlas = false;
        for i in 1..=120 {
            let image = if i % 2 == 1 { &white } else { &black };
            let pts = i * 17;
            assert!(regions.native(&mut *encoder, image, crop).unwrap());
            let mut packet = match regions.plan(pts, pts * 1000, false).unwrap() {
                RegionAction::Full { keyframe } => {
                    if keyframe {
                        encoder.force_keyframe().unwrap();
                    }
                    assert!(encoder
                        .encode_native_region(image, crop, pts, &mut packets)
                        .unwrap());
                    packets.pop().unwrap()
                }
                RegionAction::Ready(packet) => packet,
                RegionAction::Unchanged | RegionAction::Skip => continue,
            };
            let dep = regions.finish(&mut packet, &mut tracker).unwrap();
            if let Some(update) =
                vnt_regions::Update::decode(&packet.data, (W, H), dep.frame_id as u32)
            {
                sent_atlas = update.plan.route == vnt_regions::Route::Atlas;
            }
            regions.commit(dep.frame_id);
            if sent_atlas {
                break;
            }
        }
        assert!(!black.has_cpu_pixels() && !white.has_cpu_pixels());
        let stats = regions.stats();
        eprintln!("{} {codec:?} {stats}", encoder.name());
        assert!(sent_atlas, "no hardware atlas in {stats}");
    }
}
