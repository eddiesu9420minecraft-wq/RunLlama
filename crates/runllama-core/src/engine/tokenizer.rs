//! SentencePiece-style tokenizer (`tokenizer.ggml.model = "llama"`), the
//! same algorithm as llama.cpp's `llm_tokenizer_spm`: start from single
//! characters, repeatedly merge the adjacent pair whose merged text is a
//! token with the highest score, then fall back to byte tokens.

use super::gguf::{Gguf, Value};
use crate::{Error, Result};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

const TYPE_BYTE: u64 = 6;

pub struct Tokenizer {
    pub pieces: Vec<String>,
    scores: Vec<f32>,
    is_byte: Vec<bool>,
    lookup: HashMap<String, u32>,
    byte_ids: [Option<u32>; 256],
    pub bos: Option<u32>,
    pub eos: Option<u32>,
    add_bos: bool,
    add_space_prefix: bool,
}

#[derive(PartialEq)]
struct Bigram {
    score: f32,
    left: usize,
    size: usize,
}
impl Eq for Bigram {}
impl Ord for Bigram {
    fn cmp(&self, o: &Self) -> Ordering {
        // Highest score first; on a tie, the leftmost pair first.
        self.score.partial_cmp(&o.score).unwrap_or(Ordering::Equal).then(o.left.cmp(&self.left))
    }
}
impl PartialOrd for Bigram {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

struct Sym {
    start: usize,
    len: usize,
    prev: Option<usize>,
    next: Option<usize>,
}

impl Tokenizer {
    pub fn from_gguf(g: &Gguf) -> Result<Self> {
        let model = g.get("tokenizer.ggml.model").and_then(Value::as_str).unwrap_or("");
        if model != "llama" {
            return Err(Error::Invalid(format!("tokenizer '{model}' is not supported by the Rust engine yet (only SentencePiece 'llama')")));
        }
        let toks = g.get("tokenizer.ggml.tokens").and_then(Value::as_array).ok_or_else(|| Error::Gguf("no tokenizer.ggml.tokens".into()))?;
        let pieces: Vec<String> = toks.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect();
        let n = pieces.len();
        let scores: Vec<f32> = match g.get("tokenizer.ggml.scores").and_then(Value::as_array) {
            Some(a) if a.len() == n => a.iter().map(|v| v.as_f32().unwrap_or(0.0)).collect(),
            _ => vec![0.0; n],
        };
        let is_byte: Vec<bool> = match g.get("tokenizer.ggml.token_type").and_then(Value::as_array) {
            Some(a) if a.len() == n => a.iter().map(|v| v.as_u64() == Some(TYPE_BYTE)).collect(),
            _ => vec![false; n],
        };
        let mut lookup = HashMap::with_capacity(n);
        let mut byte_ids = [None; 256];
        for (i, p) in pieces.iter().enumerate() {
            if is_byte[i] {
                if let Some(hex) = p.strip_prefix("<0x").and_then(|s| s.strip_suffix('>')) {
                    if let Ok(b) = u8::from_str_radix(hex, 16) {
                        byte_ids[b as usize] = Some(i as u32);
                    }
                }
            }
            lookup.entry(p.clone()).or_insert(i as u32);
        }
        let id = |k: &str| g.get(k).and_then(Value::as_u64).map(|v| v as u32).filter(|v| (*v as usize) < n);
        Ok(Tokenizer {
            bos: id("tokenizer.ggml.bos_token_id"),
            eos: id("tokenizer.ggml.eos_token_id"),
            add_bos: g.get("tokenizer.ggml.add_bos_token").and_then(Value::as_bool).unwrap_or(true),
            add_space_prefix: g.get("tokenizer.ggml.add_space_prefix").and_then(Value::as_bool).unwrap_or(true),
            pieces,
            scores,
            is_byte,
            lookup,
            byte_ids,
        })
    }

    pub fn vocab_size(&self) -> usize {
        self.pieces.len()
    }

    pub fn encode(&self, text: &str) -> Vec<u32> {
        let mut out = Vec::new();
        if self.add_bos {
            if let Some(b) = self.bos {
                out.push(b);
            }
        }
        if text.is_empty() {
            return out;
        }
        let mut s = String::with_capacity(text.len() + 3);
        if self.add_space_prefix {
            s.push(' ');
        }
        s.push_str(text);
        let s = s.replace(' ', "\u{2581}");

        let mut syms: Vec<Sym> = Vec::new();
        for (i, (start, ch)) in s.char_indices().enumerate() {
            syms.push(Sym { start, len: ch.len_utf8(), prev: i.checked_sub(1), next: None });
            if i > 0 {
                syms[i - 1].next = Some(i);
            }
        }
        let mut heap = BinaryHeap::new();
        let try_add = |heap: &mut BinaryHeap<Bigram>, syms: &[Sym], l: Option<usize>, r: Option<usize>| {
            let (Some(l), Some(r)) = (l, r) else { return };
            let text = &s[syms[l].start..syms[r].start + syms[r].len];
            if let Some(&id) = self.lookup.get(text) {
                heap.push(Bigram { score: self.scores[id as usize], left: l, size: text.len() });
            }
        };
        for i in 1..syms.len() {
            try_add(&mut heap, &syms, Some(i - 1), Some(i));
        }
        while let Some(bg) = heap.pop() {
            let l = bg.left;
            let Some(r) = syms[l].next else { continue };
            // Stale entry: one side has since been merged into something else.
            if syms[l].len == 0 || syms[r].len == 0 || syms[l].len + syms[r].len != bg.size {
                continue;
            }
            syms[l].len += syms[r].len;
            syms[r].len = 0;
            syms[l].next = syms[r].next;
            if let Some(n) = syms[r].next {
                syms[n].prev = Some(l);
            }
            let p = syms[l].prev;
            try_add(&mut heap, &syms, p, Some(l));
            let n = syms[l].next;
            try_add(&mut heap, &syms, Some(l), n);
        }
        let mut i = if syms.is_empty() { None } else { Some(0) };
        while let Some(k) = i {
            let text = &s[syms[k].start..syms[k].start + syms[k].len];
            match self.lookup.get(text) {
                Some(&id) => out.push(id),
                None => {
                    for b in text.bytes() {
                        if let Some(id) = self.byte_ids[b as usize] {
                            out.push(id);
                        }
                    }
                }
            }
            i = syms[k].next;
        }
        out
    }

    /// Bytes for one token (byte tokens give their byte; `▁` becomes a space).
    pub fn piece_bytes(&self, id: u32) -> Vec<u8> {
        let i = id as usize;
        let Some(p) = self.pieces.get(i) else { return Vec::new() };
        if self.is_byte[i] {
            if let Some(b) = p.strip_prefix("<0x").and_then(|s| s.strip_suffix('>')).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                return vec![b];
            }
        }
        if Some(id) == self.bos || Some(id) == self.eos {
            return Vec::new();
        }
        p.replace('\u{2581}', " ").into_bytes()
    }

    pub fn decode(&self, ids: &[u32]) -> String {
        let bytes: Vec<u8> = ids.iter().flat_map(|i| self.piece_bytes(*i)).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::gguf::tests::build;

    fn str_arr(items: &[&str]) -> Vec<u8> {
        let mut v = 8u32.to_le_bytes().to_vec();
        v.extend((items.len() as u64).to_le_bytes());
        for s in items {
            v.extend((s.len() as u64).to_le_bytes());
            v.extend(s.as_bytes());
        }
        v
    }

    #[test]
    fn merges_by_score_and_falls_back_to_bytes() {
        let pieces = ["<s>", "</s>", "<0x21>", "\u{2581}", "a", "b", "ab", "\u{2581}ab", "\u{2581}a"];
        let mut scores = 6u32.to_le_bytes().to_vec();
        scores.extend((pieces.len() as u64).to_le_bytes());
        for s in [0.0f32, 0.0, 0.0, -1.0, -2.0, -2.0, -0.5, -0.1, -3.0] {
            scores.extend(s.to_le_bytes());
        }
        let mut types = 5u32.to_le_bytes().to_vec();
        types.extend((pieces.len() as u64).to_le_bytes());
        for t in [3i32, 3, 6, 1, 1, 1, 1, 1, 1] {
            types.extend(t.to_le_bytes());
        }
        let model = [&5u64.to_le_bytes()[..], b"llama"].concat();
        let f = build(
            &[
                ("tokenizer.ggml.model", 8, model),
                ("tokenizer.ggml.tokens", 9, str_arr(&pieces)),
                ("tokenizer.ggml.scores", 9, scores),
                ("tokenizer.ggml.token_type", 9, types),
                ("tokenizer.ggml.bos_token_id", 4, 0u32.to_le_bytes().to_vec()),
                ("tokenizer.ggml.eos_token_id", 4, 1u32.to_le_bytes().to_vec()),
            ],
            &[],
        );
        let t = Tokenizer::from_gguf(&Gguf::parse(f).unwrap()).unwrap();
        // "ab" (-0.5) merges before "▁a" (-3), then "▁ab" (-0.1); "!" is a byte token; "?" has none and is dropped.
        let ids = t.encode("ab!");
        assert_eq!(ids, vec![0, 7, 2]);
        assert_eq!(t.decode(&ids), " ab!");
    }
}
