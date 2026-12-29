//! Lossless transport for one JPEG. A repeated region in the entropy stream
//! can start at any bit position. Compare exact bytes, without interpreting
//! coefficients, recompressing pixels or keeping a dictionary across frames.
use sha2::{Digest, Sha256};

const MAX_RUN: usize = 0x7fff;

// Packed pictures can shrink below the earlier 16 KiB threshold and
// still span many UDP datagrams. Keep the same repair layout for them.
pub(super) fn protected_size(body: &[u8]) -> bool {
    (16384..=262144).contains(&body.len()) || (4096..16384).contains(&body.len()) && body[4] & 128 != 0
}

pub(super) fn append(packet: &mut Vec<u8>, jpeg: &[u8]) -> bool {
    if !(16384..=262144).contains(&jpeg.len()) {
        return false;
    }
    let Some((header, scan)) = split(jpeg) else { return false };
    let runs = encode(&scan);
    if header.len() + runs.len() + 40 >= jpeg.len() {
        return false;
    }
    // Older decoders reject this out-of-range width. Metadata, gestures
    // and cookies are never included in the compression dictionary.
    packet[4] |= 0x80;
    packet.extend((jpeg.len() as u32).to_be_bytes());
    packet.extend(Sha256::digest(jpeg));
    packet.extend((header.len() as u32).to_be_bytes());
    packet.extend(header);
    packet.extend(runs);
    true
}

// Keep the prefix through the last scan header verbatim. Remove only
// reversible stuffing bytes. Other marker layouts use the original JPEG.
fn split(jpeg: &[u8]) -> Option<(&[u8], Vec<u8>)> {
    let body = jpeg.strip_suffix(&[0xff, 0xd9])?;
    let start = body.windows(2).rposition(|pair| pair == [0xff, 0xda])? + 2;
    let length = usize::from(u16::from_be_bytes(body.get(start..start + 2)?.try_into().ok()?));
    if length < 2 {
        return None;
    }
    let (prefix, entropy) = body.split_at_checked(start + length)?;
    let mut scan = Vec::with_capacity(entropy.len());
    let mut bytes = entropy.iter();
    while let Some(&next) = bytes.next() {
        scan.push(next);
        if next == 255 && bytes.next() != Some(&0) {
            return None;
        }
    }
    Some((prefix, scan))
}

fn literals(out: &mut Vec<u8>, bytes: &[u8]) {
    for run in bytes.chunks(MAX_RUN) {
        out.extend((run.len() as u16).to_be_bytes());
        out.extend(run);
    }
}

fn match_len(bytes: &[u8], pos: usize, source: usize) -> usize {
    let base = source / 8;
    let shift = source % 8;
    let limit = MAX_RUN.min(bytes.len() - pos).min(pos - base - usize::from(shift != 0));
    let mut n = 0;
    while n < limit {
        let word = u16::from_be_bytes([bytes[base + n], bytes[base + n + 1]]);
        if (word >> (8 - shift)) as u8 != bytes[pos + n] {
            break;
        }
        n += 1;
    }
    n
}

// One candidate per prefix bounds work on repetitive and noisy pages.
// Copy runs cannot overlap their source. A collision only loses a match.
fn encode(bytes: &[u8]) -> Vec<u8> {
    let mut table = vec![u32::MAX; 1 << 18];
    let key = |word: u32| (word.wrapping_mul(2654435761) >> 14) as usize;
    let mut out = Vec::with_capacity(bytes.len());
    let (mut literal, mut pos) = (0, 0);
    for (i, chunk) in bytes.array_windows::<8>().enumerate() {
        // Even a shifted eight-byte match must fit before the destination.
        // Index only eligible sources, or a solid run keeps finding itself.
        if let Some(base) = i.checked_sub(9) {
            let mut prefix = [0; 8];
            prefix.copy_from_slice(&bytes[base..base + 8]);
            let bits = u64::from_be_bytes(prefix);
            for shift in 0..8 {
                table[key((bits >> (32 - shift)) as u32)] = (base * 8 + shift) as u32;
            }
        }
        let word = u64::from_be_bytes(*chunk);
        if i >= pos {
            let source = table[key((word >> 32) as u32)];
            if source != u32::MAX {
                let n = match_len(bytes, i, source as usize);
                if n >= 8 {
                    literals(&mut out, &bytes[literal..i]);
                    out.extend((0x8000 | n as u16).to_be_bytes());
                    out.extend(source.to_be_bytes());
                    pos = i + n;
                    literal = pos;
                }
            }
        }
    }
    literals(&mut out, &bytes[literal..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_can_start_at_any_bit_but_cannot_reference_future_bytes() {
        let seed = [0x9b, 0x7d, 0x0e, 0xb1, 0xfe, 0xcd, 0x00, 0xc3, 0x58];
        for bit in 0..8 {
            let mut input = seed.to_vec();
            input.extend(seed.windows(2).map(|p| ((u16::from_be_bytes([p[0], p[1]]) << bit) >> 8) as u8));
            let mut expected = vec![0, 9];
            expected.extend(seed);
            expected.extend([128, 8, 0, 0, 0, bit]);
            assert_eq!(encode(&input), expected);
        }
        assert_eq!(match_len(&[1; 16], 7, 0), 7);
        assert_eq!(match_len(&[0; 16], 7, 1), 6);
    }

    #[test]
    fn preserve_header_and_use_only_reversible_stuffing() {
        let bytes = [255, 216, 255, 218, 0, 2, 255, 0, 0, 255, 0, 255, 217];
        assert_eq!(split(&bytes), Some((&bytes[..6], vec![255, 0, 255])));
        for invalid in [&bytes[..11], &[255, 218, 0, 2, 255, 5, 255, 217], &[255, 218, 0, 1, 255, 217]] {
            assert!(split(invalid).is_none());
        }
    }

    #[test]
    fn shorter_packets_get_repair_only_in_the_new_format() {
        let mut packet = vec![0; 16];
        let mut body = vec![255, 216, 255, 218, 0, 2];
        body.resize(20000, 45);
        body.extend([255, 217]);
        assert!(append(&mut packet, &body));
        assert_eq!(packet[4], 128);
        assert_eq!(&packet[16..20], &20002_u32.to_be_bytes());
        assert_eq!(&packet[20..52], &Sha256::digest(&body)[..]);
        packet.resize(4096, 0);
        assert!(protected_size(&packet));
        packet[4] = 0;
        assert!(!protected_size(&packet));
        let old = packet.clone();
        assert!(!append(&mut packet, &body[..256]));
        assert!(!append(&mut packet, &[1; 262145]));
        assert_eq!(packet, old);
    }
}
