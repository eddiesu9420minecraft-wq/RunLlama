//! Full GGUF reader for the Rust engine: metadata values and tensor table.
//!
//! The file is untrusted. Every length, count, dimension and offset is
//! checked against the file size before use, so a damaged or hostile file
//! produces an error instead of a panic or an oversized allocation.

use crate::{Error, Result};
use std::collections::HashMap;
use std::path::Path;

const MAX_STR: u64 = 64 << 20;
const MAX_ARRAY: u64 = 4 << 20;
const MAX_KV: u64 = 100_000;
const MAX_TENSORS: u64 = 1 << 20;
const MAX_DIMS: u32 = 4;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    U(u64),
    I(i64),
    F(f64),
    B(bool),
    S(String),
    A(Vec<Value>),
}

impl Value {
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::U(v) => Some(*v),
            Value::I(v) if *v >= 0 => Some(*v as u64),
            Value::A(a) => a.first().and_then(Value::as_u64),
            _ => None,
        }
    }
    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Value::F(v) => Some(*v as f32),
            Value::U(v) => Some(*v as f32),
            Value::I(v) => Some(*v as f32),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::B(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::S(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::A(a) => Some(a),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TensorInfo {
    pub name: String,
    /// ggml order: `dims[0]` is the contiguous (row) length.
    pub dims: Vec<usize>,
    pub ty: u32,
    /// Absolute offset in the file.
    pub offset: usize,
    pub size: usize,
}

impl TensorInfo {
    pub fn elements(&self) -> usize {
        self.dims.iter().product()
    }
}

pub struct Gguf {
    pub kv: HashMap<String, Value>,
    pub tensors: HashMap<String, TensorInfo>,
    pub data: Vec<u8>,
}

struct Cur<'a> {
    b: &'a [u8],
    p: usize,
}

fn bad(msg: impl Into<String>) -> Error {
    Error::Gguf(msg.into())
}

impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.p.checked_add(n).filter(|e| *e <= self.b.len()).ok_or_else(|| bad("unexpected end of file"))?;
        let s = &self.b[self.p..end];
        self.p = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<String> {
        let n = self.u64()?;
        if n > MAX_STR {
            return Err(bad(format!("string length {n} is unreasonable")));
        }
        Ok(String::from_utf8_lossy(self.take(n as usize)?).into_owned())
    }
    fn value(&mut self, ty: u32, depth: u32) -> Result<Value> {
        Ok(match ty {
            0 => Value::U(self.u8()? as u64),
            1 => Value::I(self.u8()? as i8 as i64),
            2 => Value::U(self.u16()? as u64),
            3 => Value::I(self.u16()? as i16 as i64),
            4 => Value::U(self.u32()? as u64),
            5 => Value::I(self.u32()? as i32 as i64),
            6 => Value::F(f32::from_bits(self.u32()?) as f64),
            7 => Value::B(self.u8()? != 0),
            8 => Value::S(self.string()?),
            9 => {
                if depth > 2 {
                    return Err(bad("arrays nested too deeply"));
                }
                let elem = self.u32()?;
                let n = self.u64()?;
                if n > MAX_ARRAY {
                    return Err(bad(format!("array length {n} is unreasonable")));
                }
                // Each element takes at least one byte, so a count past the
                // remaining bytes is a lie; refuse before allocating.
                if n as usize > self.b.len() - self.p {
                    return Err(bad("array longer than the file"));
                }
                let mut v = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    v.push(self.value(elem, depth + 1)?);
                }
                Value::A(v)
            }
            10 => Value::U(self.u64()?),
            11 => Value::I(self.u64()? as i64),
            12 => Value::F(f64::from_bits(self.u64()?)),
            t => return Err(bad(format!("unknown value type {t}"))),
        })
    }
}

impl Gguf {
    pub fn open(path: &Path) -> Result<Self> {
        Self::parse(std::fs::read(path)?)
    }

    pub fn parse(data: Vec<u8>) -> Result<Self> {
        let mut c = Cur { b: &data, p: 0 };
        if c.take(4)? != b"GGUF" {
            return Err(bad("not a GGUF file"));
        }
        let version = c.u32()?;
        if !(2..=3).contains(&version) {
            return Err(bad(format!("GGUF version {version} is not supported")));
        }
        let n_tensors = c.u64()?;
        let n_kv = c.u64()?;
        if n_tensors > MAX_TENSORS || n_kv > MAX_KV {
            return Err(bad("header counts are unreasonable"));
        }
        let mut kv = HashMap::new();
        for _ in 0..n_kv {
            let k = c.string()?;
            let ty = c.u32()?;
            let v = c.value(ty, 0)?;
            kv.insert(k, v);
        }
        let mut infos = Vec::with_capacity(n_tensors as usize);
        for _ in 0..n_tensors {
            let name = c.string()?;
            let nd = c.u32()?;
            if nd == 0 || nd > MAX_DIMS {
                return Err(bad(format!("tensor {name}: {nd} dimensions")));
            }
            let mut dims = Vec::with_capacity(nd as usize);
            for _ in 0..nd {
                let d = c.u64()?;
                if d == 0 || d > (1 << 40) {
                    return Err(bad(format!("tensor {name}: dimension {d}")));
                }
                dims.push(d as usize);
            }
            let ty = c.u32()?;
            let off = c.u64()?;
            infos.push((name, dims, ty, off));
        }
        let align = kv.get("general.alignment").and_then(Value::as_u64).unwrap_or(32) as usize;
        if align == 0 || !align.is_power_of_two() || align > 1 << 16 {
            return Err(bad(format!("alignment {align}")));
        }
        let base = c.p.div_ceil(align) * align;
        let mut tensors = HashMap::with_capacity(infos.len());
        for (name, dims, ty, off) in infos {
            let n: usize = dims.iter().try_fold(1usize, |a, d| a.checked_mul(*d)).ok_or_else(|| bad(format!("tensor {name}: too large")))?;
            let size = super::quant::byte_size(ty, dims[0], n).map_err(|e| bad(format!("tensor {name}: {e}")))?;
            let offset = base.checked_add(off as usize).ok_or_else(|| bad("offset overflow"))?;
            let end = offset.checked_add(size).ok_or_else(|| bad("offset overflow"))?;
            if end > data.len() {
                return Err(bad(format!("tensor {name} runs past the end of the file")));
            }
            tensors.insert(name.clone(), TensorInfo { name, dims, ty, offset, size });
        }
        Ok(Gguf { kv, tensors, data })
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.kv.get(key)
    }

    pub fn bytes(&self, t: &TensorInfo) -> &[u8] {
        &self.data[t.offset..t.offset + t.size]
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a small GGUF file in memory: (key, type, raw value bytes) and
    /// (name, dims, type, raw data).
    pub fn build(kvs: &[(&str, u32, Vec<u8>)], tensors: &[(&str, Vec<u64>, u32, Vec<u8>)]) -> Vec<u8> {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend((tensors.len() as u64).to_le_bytes());
        b.extend((kvs.len() as u64).to_le_bytes());
        let s = |b: &mut Vec<u8>, t: &str| {
            b.extend((t.len() as u64).to_le_bytes());
            b.extend(t.as_bytes());
        };
        for (k, ty, v) in kvs {
            s(&mut b, k);
            b.extend(ty.to_le_bytes());
            b.extend(v);
        }
        let mut off = 0u64;
        for (n, dims, ty, data) in tensors {
            s(&mut b, n);
            b.extend((dims.len() as u32).to_le_bytes());
            for d in dims {
                b.extend(d.to_le_bytes());
            }
            b.extend(ty.to_le_bytes());
            b.extend(off.to_le_bytes());
            off += (data.len() as u64).div_ceil(32) * 32;
        }
        while b.len() % 32 != 0 {
            b.push(0);
        }
        for (_, _, _, data) in tensors {
            b.extend(data);
            while b.len() % 32 != 0 {
                b.push(0);
            }
        }
        b
    }

    #[test]
    fn reads_values_and_tensors() {
        let f = build(
            &[("general.architecture", 8, [&4u64.to_le_bytes()[..], b"test"].concat()), ("x.n", 4, 7u32.to_le_bytes().to_vec())],
            &[("w", vec![4, 2], 0, (0..8).flat_map(|i| (i as f32).to_le_bytes()).collect())],
        );
        let g = Gguf::parse(f).unwrap();
        assert_eq!(g.get("general.architecture").unwrap().as_str(), Some("test"));
        assert_eq!(g.get("x.n").unwrap().as_u64(), Some(7));
        let t = &g.tensors["w"];
        assert_eq!(t.dims, vec![4, 2]);
        assert_eq!(g.bytes(t).len(), 32);
    }

    #[test]
    fn refuses_tensors_past_the_end_and_huge_arrays() {
        let mut f = build(&[], &[("w", vec![4, 2], 0, vec![0; 32])]);
        f.truncate(f.len() - 4);
        assert!(Gguf::parse(f).is_err());
        // An array that claims a billion elements.
        let mut arr = 4u32.to_le_bytes().to_vec();
        arr.extend((1u64 << 30).to_le_bytes());
        assert!(Gguf::parse(build(&[("a", 9, arr)], &[])).is_err());
        assert!(Gguf::parse(b"GGUF".to_vec()).is_err());
        assert!(Gguf::parse(b"NOPE\x03\0\0\0".to_vec()).is_err());
    }
}
