//! Session-local UHR planning. Keep the last committed capture separate from
//! provisional encoder inputs: only the transport permit can advance the base.
use crate::{create_encoder_for_mode, EncodeError, EncodeParams, EncodedPacket, VideoEncoder};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use vnt_proto::{pb::EncoderMode, Codec};
use vnt_regions::{
    coder::{Job, RegionCoder, Step},
    BiPlanar,
};

#[derive(Default)]
struct Picture {
    high: Vec<u8>,
    low: Vec<u8>,
    #[cfg(windows)]
    content_id: u64,
    #[cfg(windows)]
    damage: Option<screencap::DesktopDamage>,
}
impl Picture {
    #[cfg(windows)]
    fn convert_staged(&mut self, frame: &crate::NativeFrame, previous: Option<&Picture>) -> bool {
        let Some((pixels, stride)) = frame.staged_bgra() else {
            return false;
        };
        let (width, height) = (frame.width as usize, frame.height as usize);
        let len = width * height * 3 / 2;
        let mut area = [0, 0, frame.width, frame.height];
        let damage = frame.damage.filter(|d| {
            previous.is_some_and(|p| p.content_id == d.previous_id && p.high.len() == len)
                && d.bounds[2] <= frame.width
                && d.bounds[3] <= frame.height
        });
        if let (Some(delta), Some(base)) = (damage, previous) {
            // In steady state scratch is one picture older than the committed
            // base. Reconvert the union instead of copying an entire 4K image.
            area = delta.bounds;
            if let Some(older) = base.damage.filter(|d| d.previous_id == self.content_id) {
                area[1] = area[1].min(older.bounds[1]);
                area[3] = area[3].max(older.bounds[3]);
            } else if self.content_id != base.content_id {
                self.high.clone_from(&base.high);
            }
        }
        // Match the chroma phase of the whole image even for odd window edges.
        // yuv processes complete pairs of pitched rows. Always supply full
        // scanlines, including the last one when a window touches the bottom.
        let y = (area[1] & !1) as usize;
        let end = area[3].next_multiple_of(2) as usize;
        self.high.resize(len, 0);
        self.content_id = 0;
        self.damage = None;
        let (luma, uv) = self.high.split_at_mut(width * height);
        if !crate::color::nv12_with_stride(
            &pixels[y * stride..end * stride],
            stride,
            width,
            end - y,
            &mut luma[y * width..end * width],
            &mut uv[y / 2 * width..end / 2 * width],
        ) {
            return false;
        }
        self.content_id = frame.content_id();
        self.damage = damage;
        true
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
        #[cfg(windows)]
        let image = if let Some(damage) = self.damage {
            let [x, y, right, bottom] = damage.bounds;
            image.with_damage(
                vnt_regions::Rect {
                    x: x as u16,
                    y: y as u16,
                    w: (right - x) as u16,
                    h: (bottom - y) as u16,
                },
                damage.motion,
            )
        } else {
            image
        };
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
        let mut encoder = create_encoder_for_mode(codec, mode)?;
        encoder.configure(&params)?;
        Ok(Self { encoder, qp })
    }
}

// Keep creation off the capture thread. The sender closes when the last size
// is ready, and a discarded stream stops the worker at its next handoff.
fn warm_atlases(
    codec: Codec,
    mode: EncoderMode,
    params: EncodeParams,
) -> Option<Receiver<(Size, Track)>> {
    if mode == EncoderMode::Software || params.width * params.height < 512 * 384 {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("region-warmup".into())
        .spawn(move || {
            for size in vnt_regions::atlas_sizes(true, params.width as u16, params.height as u16) {
                let Ok(track) = Track::open(
                    codec,
                    mode,
                    params,
                    size,
                    4000,
                    vnt_regions::coder::ATLAS_QP,
                ) else {
                    break;
                };
                if tx.send((size, track)).is_err() {
                    break;
                }
            }
        })
        .ok()?;
    Some(rx)
}

pub enum RegionAction {
    Skip,
    Full { keyframe: bool },
    Ready(EncodedPacket),
}
pub struct RegionEncoder {
    params: EncodeParams,
    codec: Codec,
    mode: EncoderMode,
    coder: RegionCoder,
    tracks: HashMap<Size, Track>,
    warming: Option<Receiver<(Size, Track)>>,
    previous: Option<Picture>,
    pending: VecDeque<Pending>,
    scratch: Picture,
    #[cfg(any(windows, target_os = "macos"))]
    packed: Vec<u8>,
}
fn invalid(message: &str) -> EncodeError {
    EncodeError::Encode(message.into())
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
        let mut coder = RegionCoder::new(params.width as u16, params.height as u16, true)
            .with_dual_atlas(caps & vnt_proto::VIDEO_CAP_DUAL_ATLAS != 0)
            .with_chroma_444(params.full_chroma);
        let warming = warm_atlases(codec, mode, params);
        coder.atlases_ready(warming.is_none());
        Some(Self {
            params,
            codec,
            mode,
            coder,
            tracks: HashMap::new(),
            warming,
            previous: None,
            pending: VecDeque::new(),
            scratch: Picture::default(),
            #[cfg(any(windows, target_os = "macos"))]
            packed: Vec::new(),
        })
    }
    fn collect_atlases(&mut self) {
        while let Some(rx) = &self.warming {
            match rx.try_recv() {
                Ok((size, track)) => {
                    self.tracks.entry(size).or_insert(track);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.warming = None;
                    self.coder.atlases_ready(true);
                }
            }
        }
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
        self.collect_atlases();
        if self.warming.is_some() {
            return Some(std::time::Duration::from_millis(16));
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
        let started = std::time::Instant::now();
        #[cfg(windows)]
        {
            if !self.params.hdr
                && !self.params.full_chroma
                && crop == [0, 0, frame.width, frame.height]
                && (frame.width, frame.height) == (self.params.width, self.params.height)
                && self.scratch.convert_staged(frame, self.previous.as_ref())
            {
                if std::env::var_os("VNT_REGION_PROFILE").is_some() {
                    eprintln!(
                        "FAST {} {} {}",
                        started.elapsed().as_micros(),
                        self.scratch.damage.is_some() as u8,
                        self.scratch.damage.is_some_and(|d| d.motion.is_some()) as u8
                    );
                }
                return Ok(true);
            }
            self.scratch.content_id = 0;
            self.scratch.damage = None;
        }
        if !encoder.region_pixels(frame, crop, &mut self.packed)? {
            return Ok(false);
        }
        if std::env::var_os("VNT_REGION_PROFILE").is_some() {
            eprintln!("READ {}", started.elapsed().as_micros());
        }
        let p = &self.params;
        let n = p.width as usize * p.height as usize * 3 / if p.full_chroma { 1 } else { 2 };
        if self.packed.len() != n * if p.hdr { 2 } else { 1 } {
            return Err(invalid("区域图像平面长度错误"));
        }
        if p.hdr {
            self.scratch.high.resize(n, 0);
            self.scratch.low.resize(n, 0);
            for ((high, low), word) in self
                .scratch
                .high
                .iter_mut()
                .zip(&mut self.scratch.low)
                .zip(self.packed.as_chunks::<2>().0)
            {
                *high = word[1];
                *low = word[0] & 0xc0;
            }
        } else {
            std::mem::swap(&mut self.scratch.high, &mut self.packed);
        }
        Ok(true)
    }
    pub fn bgra(&mut self, bgra: &[u8]) -> Result<(), EncodeError> {
        #[cfg(windows)]
        {
            self.scratch.content_id = 0;
            self.scratch.damage = None;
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
        self.collect_atlases();
        let p = &self.params;
        let busy = !self.pending.is_empty();
        if self.pending.len() >= 2 || (force && busy) {
            return Ok(RegionAction::Skip);
        }
        let prev = self.previous.as_ref().map(|image| image.planes(p));
        let cur = self.scratch.planes(p);
        let started = std::time::Instant::now();
        let step = self.coder.plan(prev, cur, force, p.bitrate_kbps, now, busy);
        if std::env::var_os("VNT_REGION_PROFILE").is_some() {
            eprintln!("PLAN {}", started.elapsed().as_micros());
        }
        if matches!(step, Step::Still) {
            // An exact comparison proved that the committed pixels did not
            // change. Keep DXGI's next delta usable without advancing the wire ID.
            #[cfg(windows)]
            if let Some(base) = &mut self.previous {
                base.content_id = self.scratch.content_id;
                base.damage = None;
            }
            return Ok(RegionAction::Skip);
        }
        let image = std::mem::take(&mut self.scratch);
        self.prepare(step, image, pts, now, false)
    }
    pub fn refine(&mut self, pts: u64, now: u64) -> Result<RegionAction, EncodeError> {
        self.collect_atlases();
        if self.warming.is_some() {
            return Ok(RegionAction::Skip);
        }
        let Some(image) = self.previous.as_ref() else {
            return Ok(RegionAction::Skip);
        };
        if !self.pending.is_empty() {
            return Ok(RegionAction::Skip);
        }
        let step = self.coder.refine(
            image.planes(&self.params),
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
                // The coder retires references after three active sizes and
                // requires an IDR on reuse. Keep the seven fixed tiers warm.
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
        let bytes = vnt_regions::pack_atlas(&plan, image.planes(&self.params))
            .ok_or_else(|| invalid("图集越界"))?;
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
            let track = Track::open(self.codec, self.mode, self.params, size, kbps, job.qp)?;
            self.tracks.insert(size, track);
        }
        let track = self.tracks.get_mut(&size).unwrap();
        if key || restart {
            track.encoder.force_keyframe()?;
        }
        let mut packets = Vec::new();
        let before_encode = std::time::Instant::now();
        track.encoder.encode(&bytes, pts, &mut packets)?;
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
        let pending = self
            .pending
            .front_mut()
            .filter(|input| input.pts == p.pts_ms)
            .ok_or_else(|| invalid("区域编码结果已过期"))?;
        let Some(job) = pending.full.take() else {
            return Ok(tracker.region(None));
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
