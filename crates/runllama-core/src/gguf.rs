//! Minimal GGUF header reader. Only metadata is read; tensor data is never
//! loaded, so inspecting a multi-gigabyte model costs a few milliseconds.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

const MAX_KV: u64 = 100_000;
const MAX_STR: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GgufMeta {
    pub version: u32,
    pub tensor_count: u64,
    pub architecture: Option<String>,
    pub name: Option<String>,
    pub model_type: Option<String>,
    pub file_type: Option<u32>,
    pub size_label: Option<String>,
    pub license: Option<String>,
    pub context_length: Option<u64>,
    pub block_count: Option<u64>,
    pub embedding_length: Option<u64>,
    pub head_count: Option<u64>,
    pub head_count_kv: Option<u64>,
    pub key_length: Option<u64>,
    pub value_length: Option<u64>,
    pub expert_count: Option<u64>,
    pub expert_used_count: Option<u64>,
    pub has_chat_template: bool,
}

impl GgufMeta {
    /// A projector file for multimodal models (used with `--mmproj`).
    pub fn is_mmproj(&self) -> bool {
        matches!(self.model_type.as_deref(), Some("mmproj") | Some("projector"))
            || self.architecture.as_deref() == Some("clip")
    }

    pub fn is_moe(&self) -> bool {
        self.expert_count.unwrap_or(0) > 1
    }
}

enum Val {
    Num(u64),
    Str(String),
    Other,
}

struct Rd {
    r: BufReader<File>,
}

impl Rd {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut b = [0u8; N];
        self.r.read_exact(&mut b)?;
        Ok(b)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.bytes()?))
    }
    fn skip(&mut self, n: u64) -> Result<()> {
        // seek_relative keeps the buffer when the target is inside it, which
        // matters for tokenizer arrays with 100k+ short strings.
        self.r.seek_relative(n as i64)?;
        Ok(())
    }
    fn string(&mut self, keep: bool) -> Result<Option<String>> {
        let len = self.u64()?;
        if len > MAX_STR {
            return Err(Error::Gguf(format!("string length {len} is unreasonable")));
        }
        if !keep {
            self.skip(len)?;
            return Ok(None);
        }
        let mut buf = vec![0u8; len as usize];
        self.r.read_exact(&mut buf)?;
        Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
    }

    fn fixed_size(ty: u32) -> Option<u64> {
        Some(match ty {
            0 | 1 | 7 => 1,
            2 | 3 => 2,
            4 | 5 | 6 => 4,
            10 | 11 | 12 => 8,
            _ => return None,
        })
    }

    fn scalar(&mut self, ty: u32) -> Result<Val> {
        Ok(match ty {
            0 | 7 => Val::Num(self.bytes::<1>()?[0] as u64),
            1 => Val::Num(self.bytes::<1>()?[0] as i8 as i64 as u64),
            2 => Val::Num(u16::from_le_bytes(self.bytes()?) as u64),
            3 => Val::Num(i16::from_le_bytes(self.bytes()?) as i64 as u64),
            4 => Val::Num(self.u32()? as u64),
            5 => Val::Num(self.u32()? as i32 as i64 as u64),
            6 => {
                self.skip(4)?;
                Val::Other
            }
            10 | 11 => Val::Num(self.u64()?),
            12 => {
                self.skip(8)?;
                Val::Other
            }
            _ => return Err(Error::Gguf(format!("unknown value type {ty}"))),
        })
    }

    /// Reads a value. For arrays of numbers the first element is returned
    /// (some models store per-layer head counts as arrays).
    fn value(&mut self, ty: u32, keep_str: bool) -> Result<Val> {
        match ty {
            8 => Ok(self.string(keep_str)?.map(Val::Str).unwrap_or(Val::Other)),
            9 => {
                let elem = self.u32()?;
                let count = self.u64()?;
                if let Some(sz) = Self::fixed_size(elem) {
                    if count == 0 {
                        return Ok(Val::Other);
                    }
                    let first = self.scalar(elem)?;
                    self.skip(sz * (count - 1))?;
                    Ok(first)
                } else if elem == 8 {
                    for _ in 0..count {
                        self.string(false)?;
                    }
                    Ok(Val::Other)
                } else if elem == 9 {
                    for _ in 0..count {
                        self.value(9, false)?;
                    }
                    Ok(Val::Other)
                } else {
                    Err(Error::Gguf(format!("unknown array element type {elem}")))
                }
            }
            t => self.scalar(t),
        }
    }
}

pub fn read_meta(path: &Path) -> Result<GgufMeta> {
    let f = File::open(path)?;
    let mut rd = Rd {
        r: BufReader::with_capacity(1 << 16, f),
    };
    let magic: [u8; 4] = rd.bytes()?;
    if &magic != b"GGUF" {
        return Err(Error::Gguf("missing GGUF magic".into()));
    }
    let version = rd.u32()?;
    if !(2..=3).contains(&version) {
        return Err(Error::Gguf(format!("unsupported GGUF version {version}")));
    }
    let tensor_count = rd.u64()?;
    let kv_count = rd.u64()?;
    if kv_count > MAX_KV {
        return Err(Error::Gguf(format!("metadata count {kv_count} is unreasonable")));
    }

    let mut meta = GgufMeta {
        version,
        tensor_count,
        ..Default::default()
    };
    let mut arch_vals: Vec<(String, u64)> = Vec::new();

    for _ in 0..kv_count {
        let key = rd.string(true)?.unwrap_or_default();
        let ty = rd.u32()?;
        let is_template = key == "tokenizer.chat_template";
        let keep_str = key.starts_with("general.") && !is_template;
        let val = rd.value(ty, keep_str)?;
        if is_template {
            meta.has_chat_template = true;
            continue;
        }
        match (key.as_str(), val) {
            ("general.architecture", Val::Str(s)) => meta.architecture = Some(s),
            ("general.name", Val::Str(s)) => meta.name = Some(s),
            ("general.type", Val::Str(s)) => meta.model_type = Some(s),
            ("general.size_label", Val::Str(s)) => meta.size_label = Some(s),
            ("general.license", Val::Str(s)) => meta.license = Some(s),
            ("general.file_type", Val::Num(n)) => meta.file_type = Some(n as u32),
            (k, Val::Num(n)) if !k.starts_with("general.") && !k.starts_with("tokenizer.") => {
                arch_vals.push((k.to_string(), n));
            }
            _ => {}
        }
    }

    // Architecture specific keys are prefixed with the architecture name,
    // e.g. `qwen3.context_length`. Match on the suffix so unknown future
    // architectures still work.
    let get = |suffix: &str| -> Option<u64> {
        let pref = meta.architecture.as_deref().unwrap_or("");
        let exact = format!("{pref}.{suffix}");
        arch_vals
            .iter()
            .find(|(k, _)| *k == exact)
            .or_else(|| {
                arch_vals
                    .iter()
                    .find(|(k, _)| k.ends_with(&format!(".{suffix}")) && k.matches('.').count() == suffix.matches('.').count() + 1)
            })
            .map(|(_, v)| *v)
    };
    meta.context_length = get("context_length");
    meta.block_count = get("block_count");
    meta.embedding_length = get("embedding_length");
    meta.head_count = get("attention.head_count");
    meta.head_count_kv = get("attention.head_count_kv");
    meta.key_length = get("attention.key_length");
    meta.value_length = get("attention.value_length");
    meta.expert_count = get("expert_count");
    meta.expert_used_count = get("expert_used_count");
    Ok(meta)
}

const QUANT_NAMES: &[&str] = &[
    "IQ1_S", "IQ1_M", "IQ2_XXS", "IQ2_XS", "IQ2_S", "IQ2_M", "IQ3_XXS", "IQ3_XS", "IQ3_S", "IQ3_M",
    "IQ4_XS", "IQ4_NL", "Q2_K_S", "Q2_K", "Q3_K_S", "Q3_K_M", "Q3_K_L", "Q4_K_S", "Q4_K_M", "Q4_K_L",
    "Q5_K_S", "Q5_K_M", "Q5_K_L", "Q6_K_L", "Q6_K", "Q8_K_XL", "Q4_0", "Q4_1", "Q5_0", "Q5_1", "Q8_0",
    "TQ1_0", "TQ2_0", "BF16", "F16", "F32", "I2_S",
];

fn file_type_name(ft: u32) -> Option<&'static str> {
    Some(match ft {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        36 => "TQ1_0",
        37 => "TQ2_0",
        _ => return None,
    })
}

/// Quantization label. The file name wins (it carries variants such as
/// `Q4_K_M` vs `UD-Q4_K_XL`), the header `general.file_type` is the fallback.
pub fn quant_label(file_name: &str, meta: &GgufMeta) -> Option<String> {
    let upper = file_name.to_ascii_uppercase();
    let mut best: Option<&str> = None;
    for q in QUANT_NAMES {
        if let Some(pos) = upper.find(q) {
            let before_ok = pos == 0 || !upper.as_bytes()[pos - 1].is_ascii_alphanumeric();
            let end = pos + q.len();
            let after_ok = end >= upper.len() || !upper.as_bytes()[end].is_ascii_alphanumeric();
            if before_ok && after_ok && best.map_or(true, |b| q.len() > b.len()) {
                best = Some(q);
            }
        }
    }
    best.map(str::to_string)
        .or_else(|| meta.file_type.and_then(file_type_name).map(str::to_string))
}
