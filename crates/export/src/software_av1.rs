//! Optional CPU AV1 encoder for SDR MP4 export.

use lantern_film_isobmff::{Av1Config, CodecConfig, FourCc};
use rav1e::prelude::{
    ChromaSampling, ColorDescription, ColorPrimaries, Config, Context, EncoderConfig, EncoderStatus, FrameType, MatrixCoefficients, PixelRange, Rational,
    TransferCharacteristics,
};

use crate::convert::{covers, rgba_to_yuv420_8};
use crate::registry::{EncodedPacket, EncoderFrame, VideoEncoder};
use crate::{BitrateMode, ExportError, ExportSettings, Format, FrameRate, Result, SampleEntry};

struct SoftwareAv1 {
    ctx: Context<u8>,
    config: Av1Config,
    width: u16,
    height: u16,
    rate: FrameRate,
    planes: [Vec<u8>; 3],
}

fn create(w: u32, h: u32, rate: FrameRate, settings: &ExportSettings) -> Result<SoftwareAv1> {
    if !(16..=8192).contains(&w) || !(16..=8192).contains(&h) {
        return Err(ExportError::Unsupported("Software AV1 requires dimensions between 16 and 8192 pixels.".into()));
    }
    if settings.bitrate_mode != BitrateMode::Vbr1Pass {
        return Err(ExportError::Unsupported("Software AV1 requires one-pass variable bitrate.".into()));
    }
    let mut config = EncoderConfig::with_speed_preset(8);
    config.width = w as usize;
    config.height = h as usize;
    config.time_base = Rational::new(rate.den as u64, rate.num as u64);
    config.bit_depth = 8;
    config.chroma_sampling = ChromaSampling::Cs420;
    config.pixel_range = PixelRange::Limited;
    config.color_description = Some(ColorDescription {
        color_primaries: ColorPrimaries::BT709,
        transfer_characteristics: TransferCharacteristics::BT709,
        matrix_coefficients: MatrixCoefficients::BT709,
    });
    config.low_latency = true;
    config.bitrate = settings.bitrate_kbps.saturating_mul(1000).clamp(1, i32::MAX as u32) as i32;
    config.min_key_frame_interval = 1;
    config.max_key_frame_interval = u64::from(settings.keyframe_distance.unwrap_or(48).max(1));
    let ctx: Context<u8> = Config::new().with_encoder_config(config).new_context().map_err(|e| ExportError::Unsupported(format!("Software AV1: {e}")))?;
    let config = Av1Config::parse(&ctx.container_sequence_header()).map_err(|e| ExportError::Encode(e.to_string()))?;
    Ok(SoftwareAv1 { ctx, config, width: w as u16, height: h as u16, rate, planes: Default::default() })
}

pub(crate) fn factory(format: Format, w: u32, h: u32, rate: FrameRate, settings: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
    (format == Format::Av1).then(|| create(w, h, rate, settings).map(|encoder| Box::new(encoder) as Box<dyn VideoEncoder>))
}

impl SoftwareAv1 {
    fn drain(&mut self, finishing: bool) -> Result<Vec<EncodedPacket>> {
        let mut out = Vec::new();
        loop {
            match self.ctx.receive_packet() {
                Ok(packet) => {
                    let data = sample_data(&packet.data, &mut self.config.config_obus)?;
                    out.push(EncodedPacket { data, key: packet.frame_type == FrameType::KEY, duration: self.rate.den as u32, composition_offset: 0 });
                }
                Err(EncoderStatus::Encoded) => {}
                Err(EncoderStatus::NeedMoreData) if !finishing => return Ok(out),
                Err(EncoderStatus::LimitReached) if finishing => return Ok(out),
                Err(e) => return Err(ExportError::Encode(format!("Software AV1: {e}"))),
            }
        }
    }
}

impl VideoEncoder for SoftwareAv1 {
    fn sample_entry(&self) -> SampleEntry {
        SampleEntry::video(FourCc(*b"av01"), CodecConfig::Av1(self.config.clone()), self.width, self.height)
    }

    fn final_sample_entry(&self) -> Option<SampleEntry> {
        Some(self.sample_entry())
    }

    fn timescale(&self) -> u32 {
        self.rate.num as u32
    }

    fn encode(&mut self, frame: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
        let (w, h) = (usize::from(self.width), usize::from(self.height));
        if frame.width as usize != w || frame.height as usize != h || frame.hdr.is_some() || !covers(frame.rgba.len(), w, h, 4) {
            return Err(ExportError::Encode("Software AV1 requires a matching SDR frame.".into()));
        }
        let [y, u, v] = &mut self.planes;
        rgba_to_yuv420_8(frame.rgba, w, h, y, u, v);
        let mut input = self.ctx.new_frame();
        for (i, (plane, bytes)) in input.planes.iter_mut().zip(&self.planes).enumerate() {
            plane.copy_from_raw_u8(bytes, if i == 0 { w } else { w.div_ceil(2) }, 1);
        }
        self.ctx.send_frame(input).map_err(|e| ExportError::Encode(format!("Software AV1: {e}")))?;
        self.drain(false)
    }

    fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
        self.ctx.send_frame(None).map_err(|e| ExportError::Encode(format!("Software AV1: {e}")))?;
        self.drain(true)
    }
}

/// MP4 samples omit temporal delimiters. Copy the first sequence OBU to the container configuration.
fn sample_data(mut data: &[u8], config: &mut Vec<u8>) -> Result<Vec<u8>> {
    let bad = || ExportError::Encode("Software AV1 emitted an invalid bitstream packet.".into());
    let mut sample = Vec::with_capacity(data.len());
    while let Some(&header) = data.first() {
        let mut offset = 1 + usize::from(header & 4 != 0);
        if header & 0x82 != 2 {
            return Err(bad());
        }
        let mut size = 0u64;
        for shift in (0..56).step_by(7) {
            let byte = *data.get(offset).ok_or_else(bad)?;
            offset += 1;
            size |= u64::from(byte & 127) << shift;
            if byte & 128 == 0 {
                break;
            }
            if shift == 49 {
                return Err(bad());
            }
        }
        let end = offset.checked_add(usize::try_from(size).map_err(|_| bad())?).ok_or_else(bad)?;
        let (obu, rest) = data.split_at_checked(end).ok_or_else(bad)?;
        match (header >> 3) & 15 {
            1 if config.is_empty() => {
                config.extend_from_slice(obu);
                sample.extend_from_slice(obu);
            }
            2 => {}
            _ => sample.extend_from_slice(obu),
        }
        data = rest;
    }
    if sample.is_empty() { Err(bad()) } else { Ok(sample) }
}
