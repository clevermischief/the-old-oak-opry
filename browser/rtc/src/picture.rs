//! Per-peer comparison of freshly authorized live pictures. Keep only the
//! short-lived fingerprints. Each job drops all JPEG and RGB buffers.
use super::{MAX_REPLY, Reply, Request, Result, Session};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use zune_jpeg::{
    JpegDecoder,
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
};

const TILE: usize = 8;
type Fingerprint = [u8; 32];

#[derive(Clone)]
struct Picture {
    expires: Instant,
    id: u32,
    scope: Fingerprint,
    tiles: Vec<Fingerprint>,
    exact: Option<(Fingerprint, usize, usize)>,
}

// A sent picture may be lost or preempted. Keep fingerprints for the last
// confirmed picture as well, without extending either lifetime on a miss.
#[derive(Default)]
pub(super) struct History {
    sent: Option<Picture>,
    confirmed: Option<Picture>,
}

impl History {
    pub fn expire(&mut self, deadline: &mut Instant) {
        let now = Instant::now();
        for item in [&mut self.sent, &mut self.confirmed] {
            if let Some(p) = item {
                if p.expires <= now {
                    *item = None;
                } else {
                    *deadline = (*deadline).min(p.expires);
                }
            }
        }
    }

    fn take(&mut self, base: u32) -> Option<Picture> {
        let now = Instant::now();
        [self.sent.take(), self.confirmed.take()].into_iter().flatten().find(|p| p.id == base && p.expires > now)
    }

    pub fn dispatch(&mut self, session: &Session, request: Request) -> Result<Reply> {
        let reference = request.reference;
        let lane = request.lane.clone();
        let live = request.gesture["live"] == true;
        let reply = session.dispatch(request)?;
        // Metadata and authorization always come from a fresh trunk response.
        match (reference, reply) {
            (Some(base), Reply::Picture { id, body, .. }) => {
                let prior = self.take(base);
                let (next, packet) = encode(id, lane, live, &body, prior.as_ref())?;
                self.confirmed = prior.filter(|p| next.as_ref().is_some_and(|n| n.scope == p.scope));
                self.sent = next;
                Ok(Reply::Picture { id, body: packet, compact: true })
            }
            (_, other) => {
                *self = Self::default();
                Ok(other)
            }
        }
    }
}

// Interleaving three parity sets lets a group recover a run of three lost
// blocks. The original single picture path still uses one parity block.
pub(super) fn blocks<const SETS: usize>(id: u32, body: &[u8]) -> impl Iterator<Item = Vec<u8>> {
    const SIZE: usize = 1024;
    const GROUP: usize = 12;
    let count = body.len().div_ceil(SIZE) as u16;
    let packet = move |index: u16, data: &[u8]| {
        let mut bytes = Vec::with_capacity(data.len() + 12);
        bytes.extend(id.to_be_bytes());
        bytes.extend(index.to_be_bytes());
        bytes.extend((count | 0x8000).to_be_bytes());
        bytes.extend((body.len() as u32).to_be_bytes());
        bytes.extend(data);
        bytes
    };
    body.chunks(SIZE * GROUP).enumerate().flat_map(move |(group, data)| {
        let mut parity = [[0; SIZE]; SETS];
        for (i, chunk) in data.chunks(SIZE).enumerate() {
            for (byte, value) in parity[i % SETS].iter_mut().zip(chunk) {
                *byte ^= value;
            }
        }
        let parts = data.chunks(SIZE).enumerate().map(move |(i, part)| packet((group * GROUP + i) as u16, part));
        let extra = parity.into_iter().take(data.len().div_ceil(SIZE)).enumerate();
        parts.chain(extra.map(move |(i, check)| packet(count + (group * SETS + i) as u16, &check)))
    })
}

impl Picture {
    fn patches(&mut self, rgb: &[u8], width: usize, height: usize, old: Option<&Self>) -> Vec<u8> {
        let mut changes = Vec::new();
        for y in (0..height).step_by(TILE) {
            for x in (0..width).step_by(TILE) {
                let mut pixels = [0; TILE * TILE * 3];
                let row = (width - x).min(TILE) * 3;
                let rows = (height - y).min(TILE);
                for i in 0..rows {
                    let start = ((y + i) * width + x) * 3;
                    pixels[i * row..(i + 1) * row].copy_from_slice(&rgb[start..start + row]);
                }
                let bytes = &pixels[..rows * row];
                let hash: Fingerprint = Sha256::digest(bytes).into();
                let index = self.tiles.len();
                if old.is_some_and(|p| p.tiles.get(index) != Some(&hash)) {
                    append_tile(&mut changes, index, bytes);
                }
                self.tiles.push(hash);
            }
        }
        changes
    }
}

// A flat background needs just one RGB triple. Black and white text often
// has equal colour components, so one byte per pixel suffices. Both paths
// preserve the exact decoded values, including at the edges of a region.
fn append_tile(out: &mut Vec<u8>, index: usize, pixels: &[u8]) {
    let index = index as u16;
    let (rgb, tail) = pixels.as_chunks::<3>();
    debug_assert!(tail.is_empty() && !rgb.is_empty());
    if rgb.iter().all(|p| p == &rgb[0]) {
        out.extend((index | 0x8000).to_be_bytes());
        out.extend(rgb[0]);
    } else if rgb.iter().all(|[r, g, b]| r == g && g == b) {
        out.extend((index | 0x4000).to_be_bytes());
        out.extend(rgb.iter().map(|p| p[0]));
    } else {
        out.extend(index.to_be_bytes());
        out.extend(pixels);
    }
}

fn scope(lane: &Option<String>, info: &Value, width: usize, height: usize) -> Result<Fingerprint> {
    let key = (lane, &info["origin"], &info["frame"], width, height);
    Ok(Sha256::digest(serde_json::to_vec(&key)?).into())
}

// Only a previously decoded JPEG has known dimensions. Reuse its tile
// fingerprints after checking the new bytes and the current page identity.
fn identical(old: &Picture, hash: Fingerprint, lane: &Option<String>, info: &Value) -> Result<Option<(usize, usize)>> {
    if let Some((prior, width, height)) = old.exact
        && prior == hash
        && old.expires > Instant::now()
        && old.scope == scope(lane, info, width, height)?
    {
        return Ok(Some((width, height)));
    }
    Ok(None)
}

fn encode(id: u32, lane: Option<String>, live: bool, body: &[u8], prior: Option<&Picture>) -> Result<(Option<Picture>, Vec<u8>)> {
    let mut info: Value = serde_json::from_slice(body)?;
    let encoded = info.as_object_mut().and_then(|obj| obj.remove("image")).ok_or("missing image")?;
    let jpeg = STANDARD.decode(encoded.as_str().ok_or("missing data")?)?;
    let metadata = serde_json::to_vec(&info)?;
    let mut packet = vec![0; 16];
    packet[12..].copy_from_slice(&(metadata.len() as u32).to_be_bytes());
    packet.extend(metadata);
    let mut previous = None;
    let hash = (live).then(|| Fingerprint::from(Sha256::digest(&jpeg)));
    let expires = Instant::now() + Duration::from_secs(3);
    if let (Some(old), Some(hash)) = (prior, hash)
        && let Some((width, height)) = identical(old, hash, &lane, &info)?
    {
        packet[..4].copy_from_slice(&old.id.to_be_bytes());
        packet[4..8].copy_from_slice(&(width as u32).to_be_bytes());
        packet[8..12].copy_from_slice(&(height as u32).to_be_bytes());
        previous = Some(Picture { id, expires, ..old.clone() });
    } else if live && let Some((width, height, rgb)) = decode(&jpeg) {
        let scope = scope(&lane, &info, width, height)?;
        let exact = hash.map(|hash| (hash, width, height));
        let mut next = Picture { id, scope, tiles: Vec::new(), expires, exact };
        let matching = prior.filter(|old| old.scope == scope);
        let changes = next.patches(&rgb, width, height, matching);
        if let Some(old) = matching.filter(|_| changes.len() < jpeg.len()) {
            packet[..4].copy_from_slice(&old.id.to_be_bytes());
            packet.extend(changes);
        }
        packet[4..8].copy_from_slice(&(width as u32).to_be_bytes());
        packet[8..12].copy_from_slice(&(height as u32).to_be_bytes());
        previous = Some(next);
    }
    if packet[..4] == [0; 4] {
        let packed = live && super::pack::append(&mut packet, &jpeg);
        if !packed {
            packet.extend(jpeg);
        }
    }
    if packet.len() > MAX_REPLY {
        return Err("oversize picture".into());
    }
    Ok((previous, packet))
}

// Whole-page stills and larger images use the original JPEG path.
fn decode(jpeg: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let options = DecoderOptions::default().set_use_unsafe(false).set_max_width(1280).set_max_height(1600).jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    let (width, height) = (usize::from(info.width), usize::from(info.height));
    // Bound a reassembled RGBA PNG, including its base64 wrapper, on the phone.
    let count = width.div_ceil(TILE) * height.div_ceil(TILE);
    if !(1..=1280).contains(&width) || !(1..=1600).contains(&height) || width * height > 700_000 || count > 0x4000 {
        return None;
    }
    let pixels = decoder.decode().ok()?;
    (pixels.len() == width * height * 3).then_some((width, height, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(id: u32) -> Picture {
        Picture { id, expires: Instant::now() + Duration::from_secs(3), scope: [0; 32], tiles: Vec::new(), exact: None }
    }

    #[test]
    fn identical_jpeg_requires_live_unexpired_reference_in_the_same_view() -> Result<()> {
        let mut info = serde_json::json!({"origin":"fixture","frame":1,"fields":[]});
        let mut old = picture(1);
        old.scope = scope(&None, &info, 8, 16)?;
        assert_eq!(identical(&old, [1; 32], &None, &info)?, None);
        old.exact = Some(([1; 32], 8, 16));
        info["fields"] = serde_json::json!([2]);
        assert_eq!(identical(&old, [1; 32], &None, &info)?, Some((8, 16)));
        assert_eq!(identical(&old, [2; 32], &None, &info)?, None);
        assert_eq!(identical(&old, [1; 32], &Some("other".into()), &info)?, None);
        for key in ["origin", "frame"] {
            let mut changed = info.clone();
            changed[key] = serde_json::json!(4);
            assert_eq!(identical(&old, [1; 32], &None, &changed)?, None);
        }
        old.expires = Instant::now();
        assert_eq!(identical(&old, [1; 32], &None, &info)?, None);
        Ok(())
    }

    #[test]
    fn three_adjacent_losses_have_independent_recovery_blocks() {
        let mut body = vec![0; 16385];
        for (i, chunk) in body.chunks_mut(1024).enumerate() {
            chunk[0] = 1 << (i / 3);
            if chunk.len() > 1 {
                chunk[1] = (i + 1) as u8;
            }
        }
        let parts = blocks::<3>(1, &body).collect::<Vec<_>>();
        assert_eq!(parts.len(), 23);
        assert_eq!(&parts[12][12..14], &[15, 1 ^ 4 ^ 7 ^ 10]);
        assert_eq!(&parts[13][12..14], &[15, 2 ^ 5 ^ 8 ^ 11]);
        assert_eq!(&parts[14][12..14], &[15, 3 ^ 6 ^ 9 ^ 12]);
        assert_eq!(&parts[20][12..14], &[48, 13 ^ 16]);
        assert_eq!(&parts[21][12..14], &[48, 14]);
        assert_eq!(&parts[22][12..14], &[16, 15]);
    }

    #[test]
    fn recovery_block_includes_the_short_tail_and_original_length() {
        let mut body = vec![0; 16385];
        body[0] = 45;
        body[1] = 75;
        body[16384] = 52;
        let parts = blocks::<1>(513, &body).collect::<Vec<_>>();
        assert_eq!(parts.len(), 19);
        assert_eq!(&parts[12][..14], &[0, 0, 2, 1, 0, 17, 128, 17, 0, 0, 64, 1, 45, 75]);
        assert_eq!(&parts[17], &[0, 0, 2, 1, 0, 16, 128, 17, 0, 0, 64, 1, 52]);
        assert_eq!(&parts[18][..14], &[0, 0, 2, 1, 0, 18, 128, 17, 0, 0, 64, 1, 52, 0]);
        assert_eq!(parts[18].len(), 1036);
    }

    #[test]
    fn tile_formats_keep_solid_grey_and_nearly_grey_pixels_distinct() {
        let mut bytes = Vec::new();
        append_tile(&mut bytes, 0x3fff, &[7, 0, 5, 7, 0, 5]);
        append_tile(&mut bytes, 1, &[10, 10, 10, 250, 250, 250]);
        append_tile(&mut bytes, 2, &[10, 10, 10, 250, 249, 250]);
        assert_eq!(bytes, [0xbf, 255, 7, 0, 5, 0x40, 1, 10, 250, 0, 2, 10, 10, 10, 250, 249, 250]);
    }

    #[test]
    fn right_and_bottom_edges_are_not_padded_or_lost() {
        let mut pixels = vec![0; 9 * 10 * 3];
        let mut old = picture(1);
        assert!(old.patches(&pixels, 9, 10, None).is_empty());
        assert_eq!(old.tiles.len(), 4);
        assert!(picture(2).patches(&pixels, 9, 10, Some(&old)).is_empty());
        pixels[9 * 10 * 3 - 1] = 50;
        assert_eq!(picture(3).patches(&pixels, 9, 10, Some(&old)), [0, 3, 0, 0, 0, 0, 0, 50]);
    }

    #[test]
    fn dropped_frame_does_not_replace_confirmed_reference_or_revive_expired_history() {
        let mut history = History { sent: Some(picture(8)), confirmed: Some(picture(6)) };
        assert_eq!(history.take(6).map(|p| p.id), Some(6));
        assert!(history.take(8).is_none());
        history.sent = Some(Picture { expires: Instant::now(), ..picture(10) });
        assert!(history.take(10).is_none());
        history.confirmed = Some(Picture { expires: Instant::now(), ..picture(11) });
        let mut deadline = Instant::now() + Duration::from_secs(5);
        history.expire(&mut deadline);
        assert!(history.confirmed.is_none());
    }
}
