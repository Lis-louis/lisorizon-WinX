//! GGUF ファイルの頭（メタデータ）だけを読む。モデルを読み込まずに、形・テンプレート・扱える長さを知るため

use crate::context::ModelShape;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub enum Meta {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    /// 配列は数だけ（字句の一覧などは大きいので読まない）。数の配列は中身も読む
    Array(Vec<Meta>, u64),
}

impl Meta {
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Meta::Int(i) if *i >= 0 => Some(*i as u64),
            // 層ごとに違う数（例えば KV の頭の数）は、一番大きいものを使う
            Meta::Array(v, _) => v.iter().filter_map(Meta::as_u64).max(),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Meta::Str(s) => Some(s),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GgufInfo {
    pub meta: BTreeMap<String, Meta>,
}

/// 読み込む上限（字句の一覧は飛ばすので、ふつうは数 MB で済む）
const MAX_STRING: u64 = 16 * 1024 * 1024;

struct R<T: Read> {
    r: T,
}

impl<T: Read> R<T> {
    fn bytes<const N: usize>(&mut self) -> std::io::Result<[u8; N]> {
        let mut b = [0u8; N];
        self.r.read_exact(&mut b)?;
        Ok(b)
    }
    fn u32(&mut self) -> std::io::Result<u32> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }
    fn u64(&mut self) -> std::io::Result<u64> {
        Ok(u64::from_le_bytes(self.bytes()?))
    }
    fn string(&mut self) -> std::io::Result<String> {
        let n = self.u64()?;
        if n > MAX_STRING {
            return Err(bad("string too long"));
        }
        let mut b = vec![0u8; n as usize];
        self.r.read_exact(&mut b)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
    fn skip(&mut self, n: u64) -> std::io::Result<()> {
        std::io::copy(&mut (&mut self.r).take(n), &mut std::io::sink())?;
        Ok(())
    }
    fn value(&mut self, ty: u32, keep: bool) -> std::io::Result<Meta> {
        Ok(match ty {
            0 => Meta::Int(self.bytes::<1>()?[0] as i64),
            1 => Meta::Int(self.bytes::<1>()?[0] as i8 as i64),
            2 => Meta::Int(u16::from_le_bytes(self.bytes()?) as i64),
            3 => Meta::Int(i16::from_le_bytes(self.bytes()?) as i64),
            4 => Meta::Int(self.u32()? as i64),
            5 => Meta::Int(i32::from_le_bytes(self.bytes()?) as i64),
            6 => Meta::Float(f32::from_le_bytes(self.bytes()?) as f64),
            7 => Meta::Bool(self.bytes::<1>()?[0] != 0),
            8 => {
                if keep {
                    Meta::Str(self.string()?)
                } else {
                    let n = self.u64()?;
                    self.skip(n)?;
                    Meta::Str(String::new())
                }
            }
            9 => {
                let inner = self.u32()?;
                let n = self.u64()?;
                let numeric = inner != 8 && inner != 9;
                let keep_items = keep && numeric && n <= 4096;
                let mut items = vec![];
                for _ in 0..n {
                    let v = self.value(inner, keep_items)?;
                    if keep_items {
                        items.push(v);
                    }
                }
                Meta::Array(items, n)
            }
            10 => Meta::Int(self.u64()? as i64),
            11 => Meta::Int(i64::from_le_bytes(self.bytes()?)),
            12 => Meta::Float(f64::from_le_bytes(self.bytes()?)),
            _ => return Err(bad("unknown value type")),
        })
    }
}

fn bad(m: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, m)
}

impl GgufInfo {
    pub fn read(path: &Path) -> std::io::Result<GgufInfo> {
        let mut r = R { r: BufReader::with_capacity(1 << 20, File::open(path)?) };
        if &r.bytes::<4>()? != b"GGUF" {
            return Err(bad("not a GGUF file"));
        }
        let version = r.u32()?;
        if version < 2 {
            return Err(bad("old GGUF version"));
        }
        let _tensors = r.u64()?;
        let count = r.u64()?;
        let mut meta = BTreeMap::new();
        for _ in 0..count.min(100_000) {
            let key = r.string()?;
            let ty = r.u32()?;
            // 字句の一覧などの大きなものは飛ばす
            let keep = !key.starts_with("tokenizer.ggml.");
            let v = r.value(ty, keep)?;
            meta.insert(key, v);
        }
        Ok(GgufInfo { meta })
    }

    pub fn get(&self, key: &str) -> Option<&Meta> {
        self.meta.get(key)
    }

    pub fn architecture(&self) -> Option<&str> {
        self.get("general.architecture").and_then(Meta::as_str)
    }

    fn arch_u64(&self, name: &str) -> Option<u64> {
        let a = self.architecture()?;
        self.get(&format!("{a}.{name}")).and_then(Meta::as_u64)
    }

    pub fn chat_template(&self) -> Option<&str> {
        self.get("tokenizer.chat_template").and_then(Meta::as_str).filter(|t| !t.is_empty())
    }

    pub fn context_length(&self) -> Option<u64> {
        self.arch_u64("context_length")
    }

    pub fn name(&self) -> Option<&str> {
        self.get("general.name").and_then(Meta::as_str)
    }

    /// 会話の記憶の大きさを決める形
    pub fn shape(&self) -> Option<ModelShape> {
        let layers = self.arch_u64("block_count")?;
        let heads = self.arch_u64("attention.head_count")?;
        let kv_heads = self.arch_u64("attention.head_count_kv").unwrap_or(heads);
        let head_dim = self
            .arch_u64("attention.key_length")
            .or_else(|| self.arch_u64("embedding_length").map(|e| e / heads.max(1)))?;
        Some(ModelShape { layers, kv_heads, head_dim, max_positions: self.context_length(), layer_bytes: self.layer_bytes(layers) })
    }

    fn arch_meta(&self, name: &str) -> Option<&Meta> {
        let a = self.architecture()?;
        self.get(&format!("{a}.{name}"))
    }

    /// 層ごとの値（配列ならその層の値、ひとつの数なら全部の層で同じ）
    fn per_layer(&self, name: &str, layer: usize) -> Option<u64> {
        match self.arch_meta(name)? {
            Meta::Array(v, _) => v.get(layer).and_then(Meta::as_u64),
            m => m.as_u64(),
        }
    }

    /// 層ごとに数えた、1 字句ごとの記憶の大きさ。
    /// - 層ごとに KV の頭の数が違う（Gemma 4 など）
    /// - 窓の層（sliding window）はキー・値が小さい（key_length_swa）
    /// - 終わりの shared_kv_layers 層は、前の層の記憶を使うので記憶を持たない
    /// 窓の層も、会話の長さの分だけ記憶を取る（llama.cpp の swa_full。前の会話を使い回すため）
    fn layer_bytes(&self, layers: u64) -> Option<u64> {
        let key = self.arch_u64("attention.key_length")?;
        let value = self.arch_u64("attention.value_length").unwrap_or(key);
        let shared = self.arch_u64("attention.shared_kv_layers").unwrap_or(0).min(layers);
        let mut total = 0;
        for l in 0..(layers - shared) as usize {
            // 配列が層の数より短いときは数えない（多めの見積もりにまかせる）
            let heads = if self.arch_meta("attention.head_count_kv").is_some() {
                self.per_layer("attention.head_count_kv", l)?
            } else {
                self.per_layer("attention.head_count", l)?
            };
            let swa = matches!(self.arch_meta("attention.sliding_window_pattern"), Some(Meta::Array(v, _)) if v.get(l) == Some(&Meta::Bool(true)));
            let (k, v) = if swa {
                (self.arch_u64("attention.key_length_swa").unwrap_or(key), self.arch_u64("attention.value_length_swa").unwrap_or(value))
            } else {
                (key, value)
            };
            total += heads * (k + v) * 2;
        }
        Some(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn s(b: &mut Vec<u8>, t: &str) {
        b.extend((t.len() as u64).to_le_bytes());
        b.extend(t.as_bytes());
    }

    #[test]
    fn reads_metadata() {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend(5u64.to_le_bytes());
        s(&mut b, "general.architecture");
        b.extend(8u32.to_le_bytes());
        s(&mut b, "gemma3");
        s(&mut b, "gemma3.block_count");
        b.extend(4u32.to_le_bytes());
        b.extend(26u32.to_le_bytes());
        s(&mut b, "gemma3.attention.head_count");
        b.extend(4u32.to_le_bytes());
        b.extend(8u32.to_le_bytes());
        s(&mut b, "gemma3.attention.head_count_kv");
        b.extend(9u32.to_le_bytes()); // 層ごとの配列
        b.extend(4u32.to_le_bytes());
        b.extend(2u64.to_le_bytes());
        b.extend(1u32.to_le_bytes());
        b.extend(4u32.to_le_bytes());
        s(&mut b, "gemma3.attention.key_length");
        b.extend(4u32.to_le_bytes());
        b.extend(256u32.to_le_bytes());
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("m.gguf");
        std::fs::File::create(&p).unwrap().write_all(&b).unwrap();
        let info = GgufInfo::read(&p).unwrap();
        assert_eq!(info.architecture(), Some("gemma3"));
        // 頭の数の配列が 2 層分しかないので、層ごとには数えられない（多めに見る）
        let shape = info.shape().unwrap();
        assert_eq!((shape.layers, shape.kv_heads, shape.head_dim, shape.max_positions, shape.layer_bytes), (26, 4, 256, None, None));
    }

    /// Gemma 4 のような形：層ごとに頭の数が違い、窓の層はキー・値が小さく、終わりの層は記憶を分け合う
    #[test]
    fn counts_memory_per_layer() {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend(9u64.to_le_bytes());
        s(&mut b, "general.architecture");
        b.extend(8u32.to_le_bytes());
        s(&mut b, "gemma4");
        let int = |b: &mut Vec<u8>, k: &str, v: u32| {
            s(b, k);
            b.extend(4u32.to_le_bytes());
            b.extend(v.to_le_bytes());
        };
        int(&mut b, "gemma4.block_count", 7);
        int(&mut b, "gemma4.attention.head_count", 16);
        s(&mut b, "gemma4.attention.head_count_kv");
        b.extend(9u32.to_le_bytes());
        b.extend(4u32.to_le_bytes());
        b.extend(7u64.to_le_bytes());
        for h in [8u32, 8, 8, 8, 8, 1, 8] {
            b.extend(h.to_le_bytes());
        }
        s(&mut b, "gemma4.attention.sliding_window_pattern");
        b.extend(9u32.to_le_bytes());
        b.extend(7u32.to_le_bytes());
        b.extend(7u64.to_le_bytes());
        b.extend([1u8, 1, 1, 1, 1, 0, 1]);
        int(&mut b, "gemma4.attention.key_length", 512);
        int(&mut b, "gemma4.attention.key_length_swa", 256);
        int(&mut b, "gemma4.attention.value_length_swa", 256);
        int(&mut b, "gemma4.attention.shared_kv_layers", 1);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("m.gguf");
        std::fs::File::create(&p).unwrap().write_all(&b).unwrap();
        let shape = GgufInfo::read(&p).unwrap().shape().unwrap();
        // 窓の層 5 つ：8 頭 ×（256 + 256）× 2 バイト。全体の層 1 つ：1 頭 ×（512 + 512）× 2。最後の層は分け合うので数えない
        assert_eq!(shape.bytes_per_token(), 5 * 8 * 512 * 2 + 1024 * 2);
    }
}
