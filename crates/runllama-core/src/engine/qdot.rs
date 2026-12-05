//! Matrix-row dot products the way ggml's CPU backend does them: the
//! activation vector is first quantized to the weight type's "vec_dot_type"
//! (Q8_0, Q8_1 or Q8_K; F16 for F16 weights), then each block is an integer
//! dot product scaled by the two block scales. Doing the same rounding as
//! llama.cpp is what lets the output be compared with it closely; it is
//! also much faster than dequantizing every weight to f32.

use super::quant::{self, f16, BF16, F16, F32, Q4_0, Q4_1, Q4_K, Q5_0, Q5_1, Q5_K, Q6_K, Q8_0};

const QK_K: usize = 256;

/// f32 -> f16 bits, round to nearest even (what F16C `vcvtps2ph` does).
pub fn to_f16(x: f32) -> u16 {
    let b = x.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let a = b & 0x7fff_ffff;
    if a >= 0x7f80_0000 {
        return sign | 0x7c00 | if a > 0x7f80_0000 { 0x200 } else { 0 };
    }
    if a >= 0x4780_0000 {
        // >= 65536 after rounding: infinity.
        return sign | 0x7c00;
    }
    if a < 0x3880_0000 {
        // Subnormal or zero in f16.
        // Below 2^-25 everything rounds to zero.
        let shift = 113 - (a >> 23) as i32;
        if shift + 13 > 25 {
            return sign;
        }
        let m = (a & 0x7f_ffff) | 0x80_0000;
        let r = m >> (shift + 13);
        let rem = m & ((1 << (shift + 13)) - 1);
        let half = 1 << (shift + 12);
        let r = if rem > half || (rem == half && r & 1 == 1) { r + 1 } else { r };
        return sign | r as u16;
    }
    let e = ((a >> 23) as i32 - 127 + 15) as u32;
    let m = a & 0x7f_ffff;
    let mut h = (e << 10) | (m >> 13);
    let rem = m & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && h & 1 == 1) {
        h += 1;
    }
    sign | h as u16
}

#[inline]
fn round_f16(x: f32) -> f32 {
    f16(to_f16(x))
}

fn round_bf16(x: f32) -> f32 {
    let b = x.to_bits();
    let r = b.wrapping_add(0x7fff + ((b >> 16) & 1)) & 0xffff_0000;
    f32::from_bits(r)
}

/// ggml's `nearest_int`: round half to even.
#[inline]
fn nearest(x: f32) -> i32 {
    x.round_ties_even() as i32
}

pub enum Act {
    /// Plain floats (already rounded to F16/BF16 when the weight is).
    Float(Vec<f32>),
    Q8_0 { d: Vec<f32>, q: Vec<i8> },
    Q8_1 { d: Vec<f32>, s: Vec<f32>, q: Vec<i8> },
    Q8K { d: Vec<f32>, q: Vec<i8>, bsums: Vec<i32> },
}

pub fn quantize_for(ty: u32, x: &[f32]) -> Act {
    match ty {
        F32 => Act::Float(x.to_vec()),
        F16 => Act::Float(x.iter().map(|v| round_f16(*v)).collect()),
        BF16 => Act::Float(x.iter().map(|v| round_bf16(*v)).collect()),
        Q4_0 | Q5_0 | Q8_0 | Q4_1 | Q5_1 => {
            let nb = x.len() / 32;
            let (mut d, mut s, mut q) = (Vec::with_capacity(nb), Vec::with_capacity(nb), vec![0i8; x.len()]);
            for (b, xs) in x.chunks_exact(32).enumerate() {
                let amax = xs.iter().fold(0f32, |m, v| m.max(v.abs()));
                let dd = amax / 127.0;
                let id = if amax != 0.0 { 127.0 / amax } else { 0.0 };
                let mut sum = 0i32;
                for (o, v) in q[b * 32..b * 32 + 32].iter_mut().zip(xs) {
                    let n = nearest(v * id);
                    *o = n as i8;
                    sum += n;
                }
                d.push(round_f16(dd));
                s.push(round_f16(dd * sum as f32));
            }
            if matches!(ty, Q4_1 | Q5_1) {
                Act::Q8_1 { d, s, q }
            } else {
                Act::Q8_0 { d, q }
            }
        }
        Q4_K | Q5_K | Q6_K => {
            let nb = x.len() / QK_K;
            let (mut d, mut q, mut bsums) = (Vec::with_capacity(nb), vec![0i8; x.len()], vec![0i32; nb * 16]);
            for (b, xs) in x.chunks_exact(QK_K).enumerate() {
                let (mut max, mut amax) = (0f32, 0f32);
                for v in xs {
                    if v.abs() > amax {
                        amax = v.abs();
                        max = *v;
                    }
                }
                if amax == 0.0 {
                    d.push(0.0);
                    continue;
                }
                let iscale = -127.0 / max;
                let qb = &mut q[b * QK_K..(b + 1) * QK_K];
                for (o, v) in qb.iter_mut().zip(xs) {
                    *o = nearest(iscale * v).min(127) as i8;
                }
                for j in 0..16 {
                    bsums[b * 16 + j] = qb[j * 16..j * 16 + 16].iter().map(|v| *v as i32).sum();
                }
                d.push(1.0 / iscale);
            }
            Act::Q8K { d, q, bsums }
        }
        _ => unreachable!("type checked at load"),
    }
}

#[inline]
fn hb(b: &[u8], i: usize) -> f32 {
    f16(u16::from_le_bytes([b[i], b[i + 1]]))
}

#[inline]
fn scale_min_k4(j: usize, q: &[u8]) -> (i32, i32) {
    if j < 4 {
        ((q[j] & 63) as i32, (q[j + 4] & 63) as i32)
    } else {
        (((q[j + 4] & 0xf) | ((q[j - 4] >> 6) << 4)) as i32, ((q[j + 4] >> 4) | ((q[j] >> 6) << 4)) as i32)
    }
}

#[inline]
fn idot(a: &[i8], b: &[i8]) -> i32 {
    a.iter().zip(b).map(|(x, y)| *x as i32 * *y as i32).sum()
}

#[cfg(target_arch = "x86_64")]
fn has_avx2() -> bool {
    use std::sync::OnceLock;
    static A: OnceLock<bool> = OnceLock::new();
    *A.get_or_init(|| std::arch::is_x86_feature_detected!("avx2"))
}

/// Exact integer dot of 32 signed bytes (same result as [`idot`]).
#[inline]
fn idot32(a: &[i8], b: &[i8]) -> i32 {
    #[cfg(target_arch = "x86_64")]
    if has_avx2() {
        // SAFETY: AVX2 checked above; both slices hold at least 32 bytes.
        return unsafe { idot32_avx2(a, b) };
    }
    idot(&a[..32], &b[..32])
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn idot32_avx2(a: &[i8], b: &[i8]) -> i32 {
    use std::arch::x86_64::*;
    assert!(a.len() >= 32 && b.len() >= 32);
    let x = _mm256_loadu_si256(a.as_ptr() as *const __m256i);
    let y = _mm256_loadu_si256(b.as_ptr() as *const __m256i);
    // maddubs needs unsigned x signed: move the sign of x onto y (as ggml does).
    // |x| <= 128 and |y| <= 127, so pairs fit in i16 except 2*128*127 = 32512 (< 32767).
    let ax = _mm256_sign_epi8(x, x);
    let sy = _mm256_sign_epi8(y, x);
    let p16 = _mm256_maddubs_epi16(ax, sy);
    let p32 = _mm256_madd_epi16(p16, _mm256_set1_epi16(1));
    let s = _mm_add_epi32(_mm256_castsi256_si128(p32), _mm256_extracti128_si256(p32, 1));
    let s = _mm_add_epi32(s, _mm_shuffle_epi32(s, 0b01_00_11_10));
    let s = _mm_add_epi32(s, _mm_shuffle_epi32(s, 0b10_11_00_01));
    _mm_cvtsi128_si32(s)
}

/// Dot product of one weight row (raw bytes) with the prepared activation.
pub fn dot_row(ty: u32, row: &[u8], a: &Act, scratch: &mut Vec<f32>) -> f32 {
    match (ty, a) {
        (F32 | F16 | BF16, Act::Float(x)) => {
            scratch.resize(x.len(), 0.0);
            quant::dequant(ty, row, scratch);
            super::llama::dot(scratch, x)
        }
        (Q8_0, Act::Q8_0 { d, q }) => {
            let mut s = 0f32;
            for (b, blk) in row.chunks_exact(34).enumerate() {
                let w: &[i8] = bytemuck_i8(&blk[2..34]);
                s += (idot32(w, &q[b * 32..b * 32 + 32]) as f32) * (hb(blk, 0) * d[b]);
            }
            s
        }
        (Q4_0, Act::Q8_0 { d, q }) => {
            let mut s = 0f32;
            for (b, blk) in row.chunks_exact(18).enumerate() {
                let mut w = [0i8; 32];
                for j in 0..16 {
                    w[j] = (blk[2 + j] & 0xf) as i8 - 8;
                    w[j + 16] = (blk[2 + j] >> 4) as i8 - 8;
                }
                s += idot32(&w, &q[b * 32..b * 32 + 32]) as f32 * (hb(blk, 0) * d[b]);
            }
            s
        }
        (Q5_0, Act::Q8_0 { d, q }) => {
            let mut s = 0f32;
            for (b, blk) in row.chunks_exact(22).enumerate() {
                let qh = u32::from_le_bytes(blk[2..6].try_into().unwrap());
                let mut w = [0i8; 32];
                for j in 0..16 {
                    let h0 = ((qh >> j) << 4) & 0x10;
                    let h1 = (qh >> (j + 12)) & 0x10;
                    w[j] = (((blk[6 + j] & 0xf) as u32 | h0) as i32 - 16) as i8;
                    w[j + 16] = (((blk[6 + j] >> 4) as u32 | h1) as i32 - 16) as i8;
                }
                s += idot32(&w, &q[b * 32..b * 32 + 32]) as f32 * (hb(blk, 0) * d[b]);
            }
            s
        }
        (Q4_1, Act::Q8_1 { d, s: sx, q }) => {
            let mut s = 0f32;
            for (b, blk) in row.chunks_exact(20).enumerate() {
                let qa = &q[b * 32..b * 32 + 32];
                let mut sum = 0i32;
                for j in 0..16 {
                    sum += (blk[4 + j] & 0xf) as i32 * qa[j] as i32 + (blk[4 + j] >> 4) as i32 * qa[j + 16] as i32;
                }
                s += sum as f32 * (hb(blk, 0) * d[b]) + hb(blk, 2) * sx[b];
            }
            s
        }
        (Q5_1, Act::Q8_1 { d, s: sx, q }) => {
            let mut s = 0f32;
            for (b, blk) in row.chunks_exact(24).enumerate() {
                let qa = &q[b * 32..b * 32 + 32];
                let qh = u32::from_le_bytes(blk[4..8].try_into().unwrap());
                let mut sum = 0i32;
                for j in 0..16 {
                    let h0 = ((qh >> j) << 4) & 0x10;
                    let h1 = (qh >> (j + 12)) & 0x10;
                    sum += ((blk[8 + j] & 0xf) as u32 | h0) as i32 * qa[j] as i32 + ((blk[8 + j] >> 4) as u32 | h1) as i32 * qa[j + 16] as i32;
                }
                s += sum as f32 * (hb(blk, 0) * d[b]) + hb(blk, 2) * sx[b];
            }
            s
        }
        (Q6_K, Act::Q8K { d, q, .. }) => {
            let mut s = 0f32;
            let mut a = [0i8; QK_K];
            for (b, blk) in row.chunks_exact(210).enumerate() {
                let (ql, qh, sc) = (&blk[0..128], &blk[128..192], &blk[192..208]);
                for n in 0..2 {
                    let (ql, qh) = (&ql[n * 64..], &qh[n * 32..]);
                    let o = n * 128;
                    for l in 0..32 {
                        a[o + l] = (((ql[l] & 0xf) | ((qh[l] & 3) << 4)) as i32 - 32) as i8;
                        a[o + l + 32] = (((ql[l + 32] & 0xf) | (((qh[l] >> 2) & 3) << 4)) as i32 - 32) as i8;
                        a[o + l + 64] = (((ql[l] >> 4) | (((qh[l] >> 4) & 3) << 4)) as i32 - 32) as i8;
                        a[o + l + 96] = (((ql[l + 32] >> 4) | (((qh[l] >> 6) & 3) << 4)) as i32 - 32) as i8;
                    }
                }
                let qa = &q[b * QK_K..(b + 1) * QK_K];
                let mut sum = 0i32;
                for j in 0..16 {
                    sum += sc[j] as i8 as i32 * idot(&a[j * 16..j * 16 + 16], &qa[j * 16..j * 16 + 16]);
                }
                s += d[b] * hb(blk, 208) * sum as f32;
            }
            s
        }
        (Q4_K, Act::Q8K { d, q, bsums }) => {
            let mut s = 0f32;
            for (b, blk) in row.chunks_exact(144).enumerate() {
                let sc = &blk[4..16];
                let qs = &blk[16..144];
                let qa = &q[b * QK_K..(b + 1) * QK_K];
                let (mut sumi, mut summ) = (0i32, 0i32);
                for j in 0..4 {
                    let (s1, m1) = scale_min_k4(2 * j, sc);
                    let (s2, m2) = scale_min_k4(2 * j + 1, sc);
                    let ql = &qs[j * 32..j * 32 + 32];
                    let (mut lo, mut hi) = (0i32, 0i32);
                    for l in 0..32 {
                        lo += (ql[l] & 0xf) as i32 * qa[j * 64 + l] as i32;
                        hi += (ql[l] >> 4) as i32 * qa[j * 64 + 32 + l] as i32;
                    }
                    sumi += s1 * lo + s2 * hi;
                    let bs = &bsums[b * 16..];
                    summ += m1 * (bs[4 * j] + bs[4 * j + 1]) + m2 * (bs[4 * j + 2] + bs[4 * j + 3]);
                }
                s += d[b] * hb(blk, 0) * sumi as f32 - d[b] * hb(blk, 2) * summ as f32;
            }
            s
        }
        (Q5_K, Act::Q8K { d, q, bsums }) => {
            let mut s = 0f32;
            for (b, blk) in row.chunks_exact(176).enumerate() {
                let sc = &blk[4..16];
                let qh = &blk[16..48];
                let qs = &blk[48..176];
                let qa = &q[b * QK_K..(b + 1) * QK_K];
                let (mut sumi, mut summ) = (0i32, 0i32);
                for j in 0..4 {
                    let (s1, m1) = scale_min_k4(2 * j, sc);
                    let (s2, m2) = scale_min_k4(2 * j + 1, sc);
                    let ql = &qs[j * 32..j * 32 + 32];
                    let (u1, u2) = (1u8 << (2 * j), 2u8 << (2 * j));
                    let (mut lo, mut hi) = (0i32, 0i32);
                    for l in 0..32 {
                        let h1 = if qh[l] & u1 != 0 { 16 } else { 0 };
                        let h2 = if qh[l] & u2 != 0 { 16 } else { 0 };
                        lo += ((ql[l] & 0xf) as i32 + h1) * qa[j * 64 + l] as i32;
                        hi += ((ql[l] >> 4) as i32 + h2) * qa[j * 64 + 32 + l] as i32;
                    }
                    sumi += s1 * lo + s2 * hi;
                    let bs = &bsums[b * 16..];
                    summ += m1 * (bs[4 * j] + bs[4 * j + 1]) + m2 * (bs[4 * j + 2] + bs[4 * j + 3]);
                }
                s += d[b] * hb(blk, 0) * sumi as f32 - d[b] * hb(blk, 2) * summ as f32;
            }
            s
        }
        _ => unreachable!("activation prepared for another type"),
    }
}

#[inline]
fn bytemuck_i8(b: &[u8]) -> &[i8] {
    // SAFETY: u8 and i8 have the same size and alignment.
    unsafe { std::slice::from_raw_parts(b.as_ptr() as *const i8, b.len()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simd_int_dot_matches_scalar_including_extremes() {
        let a: Vec<i8> = (0..32).map(|i| if i % 3 == 0 { -128 } else { (i * 7 - 100) as i8 }).collect();
        let b: Vec<i8> = (0..32).map(|i| if i % 2 == 0 { 127 } else { -127 + i as i8 }).collect();
        assert_eq!(idot32(&a, &b), idot(&a, &b));
        let m = vec![-128i8; 32];
        let p = vec![-127i8; 32];
        assert_eq!(idot32(&m, &p), idot(&m, &p));
    }

    #[test]
    fn f16_rounding_round_trips() {
        for x in [0.0f32, 1.0, -2.5, 0.1, 65504.0, 1e-6, -3.0e-5, 1234.567] {
            let r = f16(to_f16(x));
            assert!((r - x).abs() <= x.abs() * 1e-3 + 6e-8, "{x} -> {r}");
        }
        assert_eq!(to_f16(1.0), 0x3c00);
        assert_eq!(to_f16(1.0 + 1.0 / 2048.0), 0x3c00, "tie rounds to even");
        assert_eq!(to_f16(1e6), 0x7c00);
    }

    /// The quantized dot must stay close to the plain float dot.
    #[test]
    fn quantized_dot_close_to_float() {
        let n = 512;
        let x: Vec<f32> = (0..n).map(|i| ((i * 37 % 101) as f32 - 50.0) / 25.0).collect();
        let w: Vec<f32> = (0..n).map(|i| ((i * 53 % 89) as f32 - 44.0) / 30.0).collect();
        let exact: f32 = x.iter().zip(&w).map(|(a, b)| a * b).sum();
        // Q8_0 weights built by hand from w.
        let mut row = Vec::new();
        for c in w.chunks_exact(32) {
            let amax = c.iter().fold(0f32, |m, v| m.max(v.abs()));
            let d = amax / 127.0;
            row.extend(to_f16(d).to_le_bytes());
            row.extend(c.iter().map(|v| (v / d).round() as i8 as u8));
        }
        let mut deq = vec![0f32; n];
        quant::dequant(Q8_0, &row, &mut deq);
        let float_dot: f32 = deq.iter().zip(&x).map(|(a, b)| a * b).sum();
        let q = dot_row(Q8_0, &row, &quantize_for(Q8_0, &x), &mut Vec::new());
        // 8-bit activations: the error is bounded by a small fraction of sum |x w|.
        let mag: f32 = deq.iter().zip(&x).map(|(a, b)| (a * b).abs()).sum();
        assert!((q - float_dot).abs() < 0.005 * mag, "{q} vs {float_dot} (sum |xw| {mag}, exact {exact})");
    }
}
