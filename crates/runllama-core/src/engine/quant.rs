//! ggml tensor types: sizes and dequantization to f32.
//!
//! Layouts follow ggml-quants.c. Only the types listed in [`block`] are
//! supported; anything else is reported as unsupported, never guessed.

pub const F32: u32 = 0;
pub const F16: u32 = 1;
pub const Q4_0: u32 = 2;
pub const Q4_1: u32 = 3;
pub const Q5_0: u32 = 6;
pub const Q5_1: u32 = 7;
pub const Q8_0: u32 = 8;
pub const Q4_K: u32 = 12;
pub const Q5_K: u32 = 13;
pub const Q6_K: u32 = 14;
pub const BF16: u32 = 30;

const QK_K: usize = 256;

/// (elements per block, bytes per block).
pub fn block(ty: u32) -> Option<(usize, usize)> {
    Some(match ty {
        F32 => (1, 4),
        F16 | BF16 => (1, 2),
        Q4_0 => (32, 18),
        Q4_1 => (32, 20),
        Q5_0 => (32, 22),
        Q5_1 => (32, 24),
        Q8_0 => (32, 34),
        Q4_K => (QK_K, 144),
        Q5_K => (QK_K, 176),
        Q6_K => (QK_K, 210),
        _ => return None,
    })
}

pub fn type_name(ty: u32) -> String {
    match ty {
        F32 => "F32".into(),
        F16 => "F16".into(),
        BF16 => "BF16".into(),
        Q4_0 => "Q4_0".into(),
        Q4_1 => "Q4_1".into(),
        Q5_0 => "Q5_0".into(),
        Q5_1 => "Q5_1".into(),
        Q8_0 => "Q8_0".into(),
        Q4_K => "Q4_K".into(),
        Q5_K => "Q5_K".into(),
        Q6_K => "Q6_K".into(),
        t => format!("type {t}"),
    }
}

/// Bytes taken by `n` elements whose rows are `row` long.
pub fn byte_size(ty: u32, row: usize, n: usize) -> Result<usize, String> {
    let (be, bb) = block(ty).ok_or_else(|| format!("{} is not supported", type_name(ty)))?;
    if row % be != 0 {
        return Err(format!("row length {row} is not a multiple of {be}"));
    }
    (n / be).checked_mul(bb).ok_or_else(|| "too large".into())
}

#[inline]
pub fn f16(b: u16) -> f32 {
    let sign = ((b >> 15) as u32) << 31;
    let exp = ((b >> 10) & 0x1f) as u32;
    let man = (b & 0x3ff) as u32;
    let bits = if exp == 0 {
        if man == 0 {
            sign
        } else {
            // Subnormal: normalise.
            let mut e = 127 - 15 + 1;
            let mut m = man;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | ((e as u32) << 23) | ((m & 0x3ff) << 13)
        }
    } else if exp == 0x1f {
        sign | 0x7f80_0000 | (man << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (man << 13)
    };
    f32::from_bits(bits)
}

#[inline]
fn h(b: &[u8], i: usize) -> f32 {
    f16(u16::from_le_bytes([b[i], b[i + 1]]))
}

#[inline]
fn scale_min_k4(j: usize, q: &[u8]) -> (u8, u8) {
    if j < 4 {
        (q[j] & 63, q[j + 4] & 63)
    } else {
        ((q[j + 4] & 0xf) | ((q[j - 4] >> 6) << 4), (q[j + 4] >> 4) | ((q[j] >> 6) << 4))
    }
}

/// Dequantizes `dst.len()` elements from `src` (which must hold exactly that many).
pub fn dequant(ty: u32, src: &[u8], dst: &mut [f32]) {
    let (be, bb) = block(ty).expect("type checked when the file was opened");
    debug_assert_eq!(src.len(), dst.len() / be * bb);
    match ty {
        F32 => {
            for (d, c) in dst.iter_mut().zip(src.chunks_exact(4)) {
                *d = f32::from_le_bytes(c.try_into().unwrap());
            }
        }
        F16 => {
            for (d, c) in dst.iter_mut().zip(src.chunks_exact(2)) {
                *d = f16(u16::from_le_bytes([c[0], c[1]]));
            }
        }
        BF16 => {
            for (d, c) in dst.iter_mut().zip(src.chunks_exact(2)) {
                *d = f32::from_bits((u16::from_le_bytes([c[0], c[1]]) as u32) << 16);
            }
        }
        _ => {
            for (y, b) in dst.chunks_exact_mut(be).zip(src.chunks_exact(bb)) {
                dequant_block(ty, b, y);
            }
        }
    }
}

fn dequant_block(ty: u32, b: &[u8], y: &mut [f32]) {
    match ty {
        Q4_0 => {
            let d = h(b, 0);
            let qs = &b[2..18];
            for j in 0..16 {
                y[j] = ((qs[j] & 0xf) as i32 - 8) as f32 * d;
                y[j + 16] = ((qs[j] >> 4) as i32 - 8) as f32 * d;
            }
        }
        Q4_1 => {
            let (d, m) = (h(b, 0), h(b, 2));
            let qs = &b[4..20];
            for j in 0..16 {
                y[j] = (qs[j] & 0xf) as f32 * d + m;
                y[j + 16] = (qs[j] >> 4) as f32 * d + m;
            }
        }
        Q5_0 => {
            let d = h(b, 0);
            let qh = u32::from_le_bytes(b[2..6].try_into().unwrap());
            let qs = &b[6..22];
            for j in 0..16 {
                let h0 = ((qh >> j) << 4) & 0x10;
                let h1 = (qh >> (j + 12)) & 0x10;
                y[j] = (((qs[j] & 0xf) as u32 | h0) as i32 - 16) as f32 * d;
                y[j + 16] = (((qs[j] >> 4) as u32 | h1) as i32 - 16) as f32 * d;
            }
        }
        Q5_1 => {
            let (d, m) = (h(b, 0), h(b, 2));
            let qh = u32::from_le_bytes(b[4..8].try_into().unwrap());
            let qs = &b[8..24];
            for j in 0..16 {
                let h0 = ((qh >> j) << 4) & 0x10;
                let h1 = (qh >> (j + 12)) & 0x10;
                y[j] = ((qs[j] & 0xf) as u32 | h0) as f32 * d + m;
                y[j + 16] = ((qs[j] >> 4) as u32 | h1) as f32 * d + m;
            }
        }
        Q8_0 => {
            let d = h(b, 0);
            for (o, q) in y.iter_mut().zip(&b[2..34]) {
                *o = *q as i8 as f32 * d;
            }
        }
        Q4_K => {
            let (d, dmin) = (h(b, 0), h(b, 2));
            let sc = &b[4..16];
            let mut q = &b[16..144];
            let mut is = 0;
            for j in (0..QK_K).step_by(64) {
                let (s1, m1) = scale_min_k4(is, sc);
                let (s2, m2) = scale_min_k4(is + 1, sc);
                let (d1, m1) = (d * s1 as f32, dmin * m1 as f32);
                let (d2, m2) = (d * s2 as f32, dmin * m2 as f32);
                for l in 0..32 {
                    y[j + l] = d1 * (q[l] & 0xf) as f32 - m1;
                    y[j + 32 + l] = d2 * (q[l] >> 4) as f32 - m2;
                }
                q = &q[32..];
                is += 2;
            }
        }
        Q5_K => {
            let (d, dmin) = (h(b, 0), h(b, 2));
            let sc = &b[4..16];
            let qh = &b[16..48];
            let mut ql = &b[48..176];
            let (mut u1, mut u2) = (1u8, 2u8);
            let mut is = 0;
            for j in (0..QK_K).step_by(64) {
                let (s1, m1) = scale_min_k4(is, sc);
                let (s2, m2) = scale_min_k4(is + 1, sc);
                let (d1, m1) = (d * s1 as f32, dmin * m1 as f32);
                let (d2, m2) = (d * s2 as f32, dmin * m2 as f32);
                for l in 0..32 {
                    let hi1 = if qh[l] & u1 != 0 { 16 } else { 0 };
                    let hi2 = if qh[l] & u2 != 0 { 16 } else { 0 };
                    y[j + l] = d1 * ((ql[l] & 0xf) + hi1) as f32 - m1;
                    y[j + 32 + l] = d2 * ((ql[l] >> 4) + hi2) as f32 - m2;
                }
                ql = &ql[32..];
                is += 2;
                u1 <<= 2;
                u2 <<= 2;
            }
        }
        Q6_K => {
            let d = h(b, 208);
            let (mut ql, mut qh) = (&b[0..128], &b[128..192]);
            let mut sc = &b[192..208];
            for n in (0..QK_K).step_by(128) {
                for l in 0..32 {
                    let is = l / 16;
                    let q1 = ((ql[l] & 0xf) | ((qh[l] & 3) << 4)) as i32 - 32;
                    let q2 = ((ql[l + 32] & 0xf) | (((qh[l] >> 2) & 3) << 4)) as i32 - 32;
                    let q3 = ((ql[l] >> 4) | (((qh[l] >> 4) & 3) << 4)) as i32 - 32;
                    let q4 = ((ql[l + 32] >> 4) | (((qh[l] >> 6) & 3) << 4)) as i32 - 32;
                    y[n + l] = d * (sc[is] as i8 as f32) * q1 as f32;
                    y[n + l + 32] = d * (sc[is + 2] as i8 as f32) * q2 as f32;
                    y[n + l + 64] = d * (sc[is + 4] as i8 as f32) * q3 as f32;
                    y[n + l + 96] = d * (sc[is + 6] as i8 as f32) * q4 as f32;
                }
                ql = &ql[64..];
                qh = &qh[32..];
                sc = &sc[8..];
            }
        }
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f16_bits(x: f32) -> [u8; 2] {
        // Exact for the small values used below.
        let b = x.to_bits();
        let sign = ((b >> 16) & 0x8000) as u16;
        let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
        let man = ((b >> 13) & 0x3ff) as u16;
        (sign | ((exp as u16) << 10) | man).to_le_bytes()
    }

    #[test]
    fn f16_values() {
        assert_eq!(f16(0x3c00), 1.0);
        assert_eq!(f16(0xc000), -2.0);
        assert_eq!(f16(0x0001), 5.960_464_5e-8);
        assert!(f16(0x7c00).is_infinite());
    }

    #[test]
    fn q8_0_and_q4_0_blocks() {
        let mut b = f16_bits(0.5).to_vec();
        b.extend((0..32).map(|i| (i as i8 - 16) as u8));
        let mut y = [0f32; 32];
        dequant(Q8_0, &b, &mut y);
        assert_eq!(y[0], -8.0);
        assert_eq!(y[31], 7.5);

        let mut b = f16_bits(2.0).to_vec();
        b.extend((0..16).map(|i| (i as u8) | (15 << 4)));
        dequant(Q4_0, &b, &mut y);
        assert_eq!(y[0], -16.0);
        assert_eq!(y[15], 14.0);
        assert_eq!(y[16], 14.0);
    }

    #[test]
    fn q6_k_block() {
        // All quants 0x21 -> value 33 - 32 = 1; scales 1..16; d = 0.25.
        let mut b = vec![0u8; 210];
        for v in &mut b[0..128] {
            *v = 0x11;
        }
        for v in &mut b[128..192] {
            *v = 0b1010_1010;
        }
        for i in 0..16 {
            b[192 + i] = (i + 1) as u8;
        }
        b[208..210].copy_from_slice(&f16_bits(0.25));
        let mut y = [0f32; 256];
        dequant(Q6_K, &b, &mut y);
        // First half: element l uses scale l/16 (+2, +4, +6 per quarter).
        assert_eq!(y[0], 0.25 * 1.0);
        assert_eq!(y[32], 0.25 * 3.0);
        assert_eq!(y[64], 0.25 * 5.0);
        assert_eq!(y[96 + 16], 0.25 * 8.0);
        assert_eq!(y[128], 0.25 * 9.0);
    }

    #[test]
    fn sizes() {
        assert_eq!(byte_size(Q8_0, 288, 288 * 2), Ok(18 * 34));
        assert!(byte_size(Q4_K, 288, 288).is_err());
        assert!(byte_size(99, 32, 32).is_err());
    }
}
