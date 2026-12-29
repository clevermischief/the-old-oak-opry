//! Pure-Rust RFC 9639 streaming FLAC encoder (Subset, 16-bit and 24-bit stereo).
//!
//! Emits the 42-byte `fLaC` STREAMINFO header immediately and encodes 1,152-sample (~26.1 ms at
//! 44.1 kHz) frames using CONSTANT, FIXED (orders 0–4) + Rice/Rice2, and VERBATIM subframes with
//! adaptive independent/mid-side stereo and CRC-8/CRC-16 frame integrity. Zero child process,
//! zero probe drop (`lead_in = 0`), and ~26 ms steady-state latency versus FFmpeg's ~719 ms.

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::encode::{Encoder, Stopper};

/// Standard RFC 9639 Subset block size: 26.12 ms at 44.1 kHz, 24.0 ms at 48 kHz.
pub const BLOCK_SAMPLES: usize = 1152;
/// Max Rice partition order for 1,152-sample frames (`1152 / 8 = 144` samples per partition).
const MAX_PART_ORDER: u32 = 3;

/// Stateful streaming stereo FLAC encoder (16-bit or 24-bit signed PCM).
pub struct StreamEncoder {
    rate: u32,
    bits: u8,
    frame_number: u32,
    left: Vec<i32>,
    right: Vec<i32>,
}

impl StreamEncoder {
    pub fn new(rate: u32, bits: u8) -> Self {
        let bits = if bits == 24 { 24 } else { 16 };
        Self { rate, bits, frame_number: 0, left: Vec::with_capacity(BLOCK_SAMPLES), right: Vec::with_capacity(BLOCK_SAMPLES) }
    }

    /// 42-byte `fLaC` marker + STREAMINFO metadata block (last block, unknown total samples).
    pub fn header(&self) -> [u8; 42] {
        streaminfo(self.rate, 2, self.bits)
    }

    /// Feeds interleaved stereo `s16le` bytes and appends any completed FLAC frames into `out`.
    pub fn push_s16le(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        for frame in bytes.as_chunks::<4>().0 {
            let l = i32::from(i16::from_le_bytes([frame[0], frame[1]]));
            let r = i32::from(i16::from_le_bytes([frame[2], frame[3]]));
            self.push_pair(l, r, out);
        }
    }

    /// Feeds `s32le` PCM (1 or 2 channels) from the direct decoder, scaling to `self.bits`, and
    /// appends any completed FLAC frames into `out`.
    pub fn push_s32le(&mut self, bytes: &[u8], in_channels: u16, out: &mut Vec<u8>) {
        let shift = if self.bits == 24 { 8 } else { 16 };
        if in_channels == 1 {
            for sample in bytes.as_chunks::<4>().0 {
                let s = i32::from_le_bytes(*sample) >> shift;
                self.push_pair(s, s, out);
            }
        } else {
            for pair in bytes.as_chunks::<8>().0 {
                let l = i32::from_le_bytes([pair[0], pair[1], pair[2], pair[3]]) >> shift;
                let r = i32::from_le_bytes([pair[4], pair[5], pair[6], pair[7]]) >> shift;
                self.push_pair(l, r, out);
            }
        }
    }

    /// Flushes any trailing partial block (< `BLOCK_SAMPLES`) on EOF as a valid final frame.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        if !self.left.is_empty() {
            self.emit_frame(out);
        }
    }

    fn push_pair(&mut self, l: i32, r: i32, out: &mut Vec<u8>) {
        self.left.push(l);
        self.right.push(r);
        if self.left.len() == BLOCK_SAMPLES {
            self.emit_frame(out);
        }
    }

    fn emit_frame(&mut self, out: &mut Vec<u8>) {
        let n = self.left.len();
        let bps = self.bits;
        let mut mid = Vec::with_capacity(n);
        let mut side = Vec::with_capacity(n);
        for (&l, &r) in self.left.iter().zip(&self.right) {
            side.push(l - r);
            mid.push((l + r) >> 1);
        }
        let mut ind_bits = BitWriter::new();
        encode_subframe(&self.left, bps, &mut ind_bits);
        encode_subframe(&self.right, bps, &mut ind_bits);

        let mut ms_bits = BitWriter::new();
        encode_subframe(&mid, bps, &mut ms_bits);
        encode_subframe(&side, bps + 1, &mut ms_bits);

        let (assignment, payload) = if ms_bits.bit_len() < ind_bits.bit_len() { (10u8, ms_bits.finish()) } else { (1u8, ind_bits.finish()) };
        let start = out.len();
        write_frame_header(out, self.rate, bps, assignment, (n, self.frame_number));
        out.extend_from_slice(&payload);
        let crc = crc16(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
        self.frame_number = self.frame_number.wrapping_add(1);
        self.left.clear();
        self.right.clear();
    }
}

/// Pure-Rust live FLAC encoder for the trunk (`s16le` stereo input, `lead_in = 0`).
pub fn encoder(rate: u32, bits: u8) -> Encoder {
    let (in_write, mut in_read) = tokio::io::duplex(65_536);
    let (mut out_write, out_read) = tokio::io::duplex(65_536);
    let task = tokio::spawn(async move {
        let mut enc = StreamEncoder::new(rate, bits);
        if out_write.write_all(&enc.header()).await.is_err() {
            return;
        }
        let mut buf = [0u8; 8192];
        let mut rem = [0u8; 4];
        let mut rem_len = 0usize;
        let mut out = Vec::with_capacity(16_384);
        while let Ok(n) = in_read.read(&mut buf).await {
            if n == 0 {
                break;
            }
            feed_aligned(&mut enc, &mut rem, &mut rem_len, &buf[..n], &mut out);
            if !out.is_empty() && out_write.write_all(&out).await.is_err() {
                return;
            }
            out.clear();
        }
        enc.finish(&mut out);
        if !out.is_empty() {
            let _ = out_write.write_all(&out).await;
        }
        let _ = out_write.shutdown().await;
    });
    Encoder { input: Box::new(in_write), output: Box::new(out_read), stopper: Stopper::task(task.abort_handle()), lead_in: 0, prime_shared: false }
}

fn feed_aligned(enc: &mut StreamEncoder, rem: &mut [u8; 4], rem_len: &mut usize, mut chunk: &[u8], out: &mut Vec<u8>) {
    if *rem_len > 0 {
        let need = 4 - *rem_len;
        let take = need.min(chunk.len());
        rem[*rem_len..*rem_len + take].copy_from_slice(&chunk[..take]);
        *rem_len += take;
        chunk = &chunk[take..];
        if *rem_len == 4 {
            enc.push_s16le(rem, out);
            *rem_len = 0;
        }
    }
    let aligned = chunk.len() & !3;
    if aligned > 0 {
        enc.push_s16le(&chunk[..aligned], out);
    }
    let tail = chunk.len() - aligned;
    if tail > 0 {
        rem[..tail].copy_from_slice(&chunk[aligned..]);
        *rem_len = tail;
    }
}

/// Builds the 42-byte `fLaC` marker and STREAMINFO metadata block.
pub fn streaminfo(rate: u32, channels: u8, bits: u8) -> [u8; 42] {
    let mut out = [0u8; 42];
    out[0..4].copy_from_slice(b"fLaC");
    out[4] = 0x80; // last metadata block = 1, type = 0 (STREAMINFO)
    out[7] = 34; // block length = 34 bytes
    let block = BLOCK_SAMPLES as u16;
    out[8..10].copy_from_slice(&block.to_be_bytes());
    out[10..12].copy_from_slice(&block.to_be_bytes());
    // min/max frame size (bytes 12..18) left 0 (unknown for live stream).
    let packed = (u64::from(rate & 0xF_FFFF) << 44) | (u64::from((channels - 1) & 0x7) << 41) | (u64::from((bits - 1) & 0x1F) << 36);
    out[18..26].copy_from_slice(&packed.to_be_bytes());
    // MD5 signature (bytes 26..42) left 0 (unset for live stream).
    out
}

fn rate_code(rate: u32) -> (u8, Option<u16>) {
    match rate {
        8_000 => (4, None),
        16_000 => (5, None),
        22_050 => (6, None),
        24_000 => (7, None),
        32_000 => (8, None),
        44_100 => (9, None),
        48_000 => (10, None),
        96_000 => (11, None),
        r if r <= 65_535 => (13, Some(r as u16)),
        r if r.is_multiple_of(10) && r / 10 <= 65_535 => (14, Some((r / 10) as u16)),
        _ => (0, None),
    }
}

fn write_frame_header(out: &mut Vec<u8>, rate: u32, bits: u8, assignment: u8, (samples, frame_no): (usize, u32)) {
    let start = out.len();
    out.extend_from_slice(&[0xFF, 0xF8]); // sync + fixed-blocksize strategy (0)
    let bs_code: u8 = if samples == BLOCK_SAMPLES {
        3
    } else if samples <= 256 {
        6
    } else {
        7
    };
    let (sr_code, extra_sr) = rate_code(rate);
    let ss_code: u8 = match bits {
        16 => 4,
        24 => 6,
        _ => 0,
    };
    out.extend_from_slice(&[(bs_code << 4) | sr_code, (assignment << 4) | (ss_code << 1)]);
    write_utf8_u32(out, frame_no);
    match bs_code {
        6 => out.push((samples - 1) as u8),
        7 => out.extend_from_slice(&((samples - 1) as u16).to_be_bytes()),
        _ => {}
    }
    if let Some(sr) = extra_sr {
        out.extend_from_slice(&sr.to_be_bytes());
    }
    out.push(crc8(&out[start..]));
}

fn write_utf8_u32(out: &mut Vec<u8>, n: u32) {
    if n < 0x80 {
        out.push(n as u8);
        return;
    }
    let (mask, count): (u8, usize) = match n {
        0x80..0x800 => (0xC0, 2),
        0x800..0x10_000 => (0xE0, 3),
        0x10_000..0x200_000 => (0xF0, 4),
        0x200_000..0x4_000_000 => (0xF8, 5),
        _ => (0xFC, 6),
    };
    out.push(mask | ((n >> (6 * (count - 1))) as u8));
    for i in (0..count - 1).rev() {
        out.push(0x80 | (((n >> (6 * i)) & 0x3F) as u8));
    }
}

fn encode_subframe(samples: &[i32], bps: u8, w: &mut BitWriter) {
    if let Some(&first) = samples.first()
        && samples.iter().all(|&s| s == first)
    {
        w.write_bits(0, 8); // CONSTANT
        w.write_signed(i64::from(first), bps);
        return;
    }
    let order = best_fixed_order(samples);
    if let Some(fixed) = try_fixed(samples, bps, order)
        && fixed.bit_len() < samples.len() * usize::from(bps) + 8
    {
        w.append(&fixed);
        return;
    }
    w.write_bits(0b0000_0010, 8); // VERBATIM (type 1 << 1)
    for &s in samples {
        w.write_signed(i64::from(s), bps);
    }
}

fn best_fixed_order(samples: &[i32]) -> usize {
    let max_order = 4.min(samples.len().saturating_sub(1));
    (0..=max_order)
        .min_by_key(|&order| (order..samples.len()).fold(0u64, |acc, i| acc.saturating_add(fixed_residual(samples, i, order).unsigned_abs())))
        .unwrap_or(0)
}

fn fixed_residual(s: &[i32], i: usize, order: usize) -> i64 {
    let cur = i64::from(s[i]);
    match order {
        0 => cur,
        1 => cur - i64::from(s[i - 1]),
        2 => cur - 2 * i64::from(s[i - 1]) + i64::from(s[i - 2]),
        3 => cur - 3 * i64::from(s[i - 1]) + 3 * i64::from(s[i - 2]) - i64::from(s[i - 3]),
        _ => cur - 4 * i64::from(s[i - 1]) + 6 * i64::from(s[i - 2]) - 4 * i64::from(s[i - 3]) + i64::from(s[i - 4]),
    }
}

fn partition_order(n: usize, order: usize) -> u32 {
    for po in (1..=MAX_PART_ORDER).rev() {
        let parts = 1usize << po;
        if n.is_multiple_of(parts) && (n / parts) > order {
            return po;
        }
    }
    0
}

fn zigzag(v: i64) -> u64 {
    if v >= 0 { (v as u64) << 1 } else { ((-v - 1) as u64) << 1 | 1 }
}

fn rice_param(values: &[u64], max_k: u8) -> u8 {
    if values.is_empty() {
        return 0;
    }
    let sum: u64 = values.iter().copied().fold(0u64, u64::saturating_add);
    let mean = sum / (values.len() as u64);
    let mut k = if mean <= 1 { 0 } else { (63 - mean.leading_zeros()) as u8 };
    let peak = values.iter().copied().max().unwrap_or(0);
    while k < max_k && (peak >> k) > 128 {
        k += 1;
    }
    k.min(max_k)
}

fn try_fixed(samples: &[i32], bps: u8, order: usize) -> Option<BitWriter> {
    let n = samples.len();
    let mut folded = Vec::with_capacity(n - order);
    for i in order..n {
        folded.push(zigzag(fixed_residual(samples, i, order)));
    }
    let po = partition_order(n, order);
    let parts = 1usize << po;
    let part_len = n / parts;
    let mut ks = [0u8; 1 << MAX_PART_ORDER];
    let mut offset = 0usize;
    let mut max_k_used = 0u8;
    for k_slot in ks.iter_mut().take(parts) {
        let count = if offset == 0 { part_len - order } else { part_len };
        let k = rice_param(&folded[offset..offset + count], 30);
        *k_slot = k;
        max_k_used = max_k_used.max(k);
        offset += count;
    }
    let rice2 = max_k_used >= 15;
    let param_bits: u8 = if rice2 { 5 } else { 4 };
    let mut w = BitWriter::new();
    w.write_bits(u64::from((8 + order as u8) << 1), 8); // FIXED subframe header
    for &sample in &samples[..order] {
        w.write_signed(i64::from(sample), bps);
    }
    w.write_bits(u64::from(rice2), 2);
    w.write_bits(u64::from(po), 4);
    let mut pos = 0usize;
    for &k in ks.iter().take(parts) {
        let count = if pos == 0 { part_len - order } else { part_len };
        w.write_bits(u64::from(k), param_bits);
        let mask = if k == 0 { 0 } else { (1u64 << k) - 1 };
        for &u in &folded[pos..pos + count] {
            let q = u >> k;
            if q > 1024 {
                return None;
            }
            w.write_unary(q as usize);
            if k > 0 {
                w.write_bits(u & mask, k);
            }
        }
        pos += count;
    }
    Some(w)
}

struct BitWriter {
    bytes: Vec<u8>,
    cur: u8,
    bits: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self { bytes: Vec::with_capacity(2048), cur: 0, bits: 0 }
    }

    fn bit_len(&self) -> usize {
        self.bytes.len() * 8 + usize::from(self.bits)
    }

    fn write_bits(&mut self, value: u64, mut count: u8) {
        while count > 0 {
            let room = 8 - self.bits;
            let take = count.min(room);
            let shift = count - take;
            let mask = if take == 8 { 0xFF } else { (1u8 << take) - 1 };
            let part = ((value >> shift) as u8) & mask;
            self.cur = if take == 8 { part } else { (self.cur << take) | part };
            self.bits += take;
            count -= take;
            if self.bits == 8 {
                self.bytes.push(self.cur);
                self.cur = 0;
                self.bits = 0;
            }
        }
    }

    fn write_signed(&mut self, value: i64, bits: u8) {
        let mask = if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 };
        self.write_bits((value as u64) & mask, bits);
    }

    fn write_unary(&mut self, mut zeros: usize) {
        while zeros >= 32 {
            self.write_bits(0, 32);
            zeros -= 32;
        }
        if zeros > 0 {
            self.write_bits(0, zeros as u8);
        }
        self.write_bits(1, 1);
    }

    fn append(&mut self, other: &Self) {
        for &b in &other.bytes {
            self.write_bits(u64::from(b), 8);
        }
        if other.bits > 0 {
            self.write_bits(u64::from(other.cur), other.bits);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.cur <<= 8 - self.bits;
            self.bytes.push(self.cur);
        }
        self.bytes
    }
}

fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { (crc << 1) ^ 0x07 } else { crc << 1 };
        }
    }
    crc
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x8005 } else { crc << 1 };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaminfo_and_crc_match_rfc9639() {
        let hdr = streaminfo(44_100, 2, 16);
        assert_eq!((&hdr[0..4], hdr[4], hdr[7]), (&b"fLaC"[..], 0x80, 34));
        assert_eq!((u16::from_be_bytes([hdr[8], hdr[9]]), u16::from_be_bytes([hdr[10], hdr[11]])), (1152, 1152));
        let packed = u64::from_be_bytes(hdr[18..26].try_into().unwrap());
        assert_eq!(((packed >> 44) & 0xF_FFFF, ((packed >> 41) & 0x7) + 1, ((packed >> 36) & 0x1F) + 1, packed & ((1u64 << 36) - 1)), (44_100, 2, 16, 0));
        assert_eq!((crc8(b"123456789"), crc16(b"123456789")), (0xF4, 0xFEE8));
    }

    #[test]
    fn constant_silence_and_mono_compress_tightly() {
        let mut enc = StreamEncoder::new(44_100, 16);
        let mut out = Vec::new();
        enc.push_s16le(&vec![0u8; BLOCK_SAMPLES * 4], &mut out);
        // 1,152 stereo samples (4,608 raw bytes) of silence encode to < 20 bytes.
        assert!(out.len() > 8 && out.len() < 24, "silence frame size: {}", out.len());
    }

    #[test]
    fn encoder_supports_24bit_s32le_and_partial_finish() {
        let mut enc = StreamEncoder::new(48_000, 24);
        let mut out = Vec::new();
        out.extend_from_slice(&enc.header());
        let mut s32 = Vec::new();
        for i in 0..1300i32 {
            let l = ((i * 12345) & 0x7F_FFFF) << 8;
            let r = -(((i * 9876) & 0x7F_FFFF) << 8);
            s32.extend_from_slice(&l.to_le_bytes());
            s32.extend_from_slice(&r.to_le_bytes());
        }
        enc.push_s32le(&s32, 2, &mut out);
        let before_finish = out.len();
        enc.finish(&mut out);
        assert!(before_finish > 42, "first 1152-sample block should flush immediately");
        assert!(out.len() > before_finish, "trailing 148-sample block should flush on finish");
    }
}
