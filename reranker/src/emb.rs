//! Core AI の形の、モデルの外に置いた埋め込みの表（ADR 0091 §6.2）と、emb の入力の形。
//!
//! 表の仕様（学習側と合意済み）: ヘッダ・詰め物・圧縮なし、fp16、little endian、行が先。ID `i` の行は `i × 列数 × 2` バイト目
//! から。特別な ID もふつうの行で、詰め物の位置にはゼロではなく `<pad>` の行を写す。正規化や倍率は掛けない。
//!
//! 使う行だけを、位置を指定した読み取りで写す（`mmap` にしない。依存と `unsafe` を足さず、ファイルが縮んでも落ちずに
//! 誤りで返る。同じ ID は 1 回だけ読むので、読み取りの回数は入力の中の ID の種類の数で済む）。

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::Path;

use crate::feeds::{DType, InputDesc, ModelDims, input_descs};
use crate::packed;
use crate::spec::{Frame, Stage};

/// 表の誤り（固定の語。パスと ID を持たない）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TableError {
    /// 開けない・読めない
    Read,
    /// 大きさが行数 × 列数 × 2 でない
    Size,
    /// ID が 0..行数 の外
    IdOutOfRange,
    /// 書き込み先の長さが違う
    Output,
}

impl TableError {
    pub const fn word(self) -> &'static str {
        match self {
            TableError::Read => "table read",
            TableError::Size => "table size",
            TableError::IdOutOfRange => "id out of range",
            TableError::Output => "table output length",
        }
    }
}

/// 位置を指定した読み取り
pub trait ReadAt {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}

impl ReadAt for File {
    #[cfg(unix)]
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(self, buf, offset)
    }

    #[cfg(not(unix))]
    fn read_exact_at(&self, _buf: &mut [u8], _offset: u64) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// 埋め込みの表（読むだけ）
#[derive(Debug)]
pub struct EmbTable<R = File> {
    src: R,
    rows: usize,
    row_bytes: usize,
}

impl EmbTable<File> {
    /// `path` の表を開き、大きさを照らす
    pub fn open(path: &Path, rows: usize, dim: usize) -> Result<Self, TableError> {
        let file = File::open(path).map_err(|_| TableError::Read)?;
        let len = file.metadata().map_err(|_| TableError::Read)?.len();
        EmbTable::new(file, len, rows, dim)
    }
}

impl<R: ReadAt> EmbTable<R> {
    /// `len` は `src` の大きさ（バイト）
    pub fn new(src: R, len: u64, rows: usize, dim: usize) -> Result<Self, TableError> {
        let row_bytes = dim.checked_mul(2).ok_or(TableError::Size)?;
        let want = rows.checked_mul(row_bytes).ok_or(TableError::Size)?;
        if want == 0 || u64::try_from(want) != Ok(len) {
            return Err(TableError::Size);
        }
        Ok(EmbTable {
            src,
            rows,
            row_bytes,
        })
    }

    /// `ids` の行を順に `out` へ写す。範囲の外の ID が 1 つでもあれば、何も写さず誤りにする
    pub fn look_up(&self, ids: &[i32], out: &mut [u8]) -> Result<(), TableError> {
        if ids.len().checked_mul(self.row_bytes) != Some(out.len()) {
            return Err(TableError::Output);
        }
        let row_of = |id: i32| usize::try_from(id).ok().filter(|r| *r < self.rows);
        if ids.iter().any(|id| row_of(*id).is_none()) {
            return Err(TableError::IdOutOfRange);
        }
        let mut seen: HashMap<i32, usize> = HashMap::new();
        for (i, &id) in ids.iter().enumerate() {
            let at = i * self.row_bytes;
            if let Some(&from) = seen.get(&id) {
                out.copy_within(from..from + self.row_bytes, at);
                continue;
            }
            let row = row_of(id).ok_or(TableError::IdOutOfRange)?;
            self.src
                .read_exact_at(
                    &mut out[at..at + self.row_bytes],
                    (row * self.row_bytes) as u64,
                )
                .map_err(|_| TableError::Read)?;
            seen.insert(id, at);
        }
        Ok(())
    }
}

/// ID の入力の名前に対する、emb の入力の名前（ID の入力でなければ None）
fn emb_name(ids: &str) -> Option<&'static str> {
    match ids {
        "ids" => Some("emb"),
        "pids" => Some("pemb"),
        "cids" => Some("cemb"),
        _ => None,
    }
}

/// Core AI の関数の入力 1 つ
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreAiSource {
    /// `Tables::write` がそのまま書く
    Feed(InputDesc),
    /// `ids` を書いてから表を引き、`emb` として渡す
    Emb { ids: InputDesc, emb: InputDesc },
}

impl CoreAiSource {
    /// 関数に渡す入力の名前、形、型
    pub fn desc(&self) -> &InputDesc {
        match self {
            CoreAiSource::Feed(d) => d,
            CoreAiSource::Emb { emb, .. } => emb,
        }
    }
}

/// 段の Core AI の入力の一覧。Core ML の [`input_descs`] の ID の入力を、末尾に列数を足した fp16 の emb に替えたもの
/// （M は `emb [1,576,512]`、L は `pemb [1,128,512]` と `cemb [32,32,512]`）
pub fn core_ai_inputs(stage: &Stage, dims: &ModelDims) -> Vec<CoreAiSource> {
    input_descs(stage, dims)
        .into_iter()
        .map(|d| core_ai_source(d, dims))
        .collect()
}

/// 詰めた並びの枠の Core AI の入力の一覧。Core ML の [`packed::input_descs`] の `ids` を `emb [1,T,512]` に替えたもの
/// （余りの列は `<pad>` の行）
pub fn core_ai_packed_inputs(frame: &Frame, dims: &ModelDims) -> Vec<CoreAiSource> {
    packed::input_descs(frame, dims)
        .into_iter()
        .map(|d| core_ai_source(d, dims))
        .collect()
}

/// Core ML の入力 1 つに当たる Core AI の入力
fn core_ai_source(d: InputDesc, dims: &ModelDims) -> CoreAiSource {
    match emb_name(d.name) {
        None => CoreAiSource::Feed(d),
        Some(name) => {
            let mut shape = d.shape.clone();
            shape.push(dims.hidden_size);
            CoreAiSource::Emb {
                ids: d,
                emb: InputDesc {
                    name,
                    shape,
                    dtype: DType::F16,
                },
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::spec::{L, M};
    use std::cell::Cell;

    /// メモリの中の表。読んだ回数を数える
    pub(crate) struct Mem(pub Vec<u8>, pub Cell<usize>);

    impl ReadAt for Mem {
        fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
            self.1.set(self.1.get() + 1);
            let at = offset as usize;
            let src = self.0.get(at..at + buf.len());
            buf.copy_from_slice(src.ok_or(io::ErrorKind::UnexpectedEof)?);
            Ok(())
        }
    }

    fn table(rows: usize, dim: usize) -> EmbTable<Mem> {
        let bytes: Vec<u8> = (0..rows * dim * 2).map(|i| (i % 251) as u8).collect();
        let len = bytes.len() as u64;
        EmbTable::new(Mem(bytes, Cell::new(0)), len, rows, dim).unwrap()
    }

    #[test]
    fn rows_are_copied_in_order_and_repeated_ids_are_read_once() {
        let t = table(5, 3);
        let ids = [4, 0, 3, 3, 0];
        let mut out = vec![0; ids.len() * 6];
        t.look_up(&ids, &mut out).unwrap();
        for (i, id) in ids.iter().enumerate() {
            let row = *id as usize * 6;
            assert_eq!(out[i * 6..(i + 1) * 6], t.src.0[row..row + 6], "{i}");
        }
        assert_eq!(t.src.1.get(), 3);
    }

    #[test]
    fn ids_outside_the_table_are_an_error_and_nothing_is_written() {
        let t = table(5, 3);
        for bad in [5, -1, i32::MAX, i32::MIN] {
            let mut out = vec![0xaa; 12];
            assert_eq!(
                t.look_up(&[1, bad], &mut out),
                Err(TableError::IdOutOfRange)
            );
            assert!(out.iter().all(|b| *b == 0xaa));
        }
        assert_eq!(t.look_up(&[1], &mut [0; 5]), Err(TableError::Output));
        assert_eq!(t.src.1.get(), 0);
    }

    #[test]
    fn the_size_must_match_the_rows_and_the_width() {
        let new = |len, rows, dim| EmbTable::new(Mem(vec![], Cell::new(0)), len, rows, dim).err();
        assert_eq!(new(104_857_600, 102_400, 512), None);
        assert_eq!(new(104_857_601, 102_400, 512), Some(TableError::Size));
        assert_eq!(new(0, 0, 3), Some(TableError::Size));
        assert_eq!(new(30, usize::MAX, 3), Some(TableError::Size));
        let missing = EmbTable::open(Path::new("/nonexistent"), 5, 3);
        assert_eq!(missing.err(), Some(TableError::Read));
    }

    /// 大きさの検査のあとに縮んだ表は、落ちずに誤り
    #[test]
    fn a_short_read_is_an_error() {
        let t = EmbTable::new(Mem(vec![0; 6], Cell::new(0)), 30, 5, 3).unwrap();
        assert_eq!(t.look_up(&[4], &mut [0; 6]), Err(TableError::Read));
    }

    #[test]
    fn only_the_id_inputs_become_embeddings() {
        let dims = ModelDims {
            hidden_size: 512,
            num_attention_heads: 8,
            global_rope_theta: 1e4,
            local_rope_theta: 1e4,
        };
        for (stage, want) in [
            (M, vec![("emb", vec![1, 576, 512])]),
            (
                L,
                vec![("pemb", vec![1, 128, 512]), ("cemb", vec![32, 32, 512])],
            ),
        ] {
            let inputs = core_ai_inputs(&stage, &dims);
            let embs: Vec<_> = inputs
                .iter()
                .filter(|s| matches!(s, CoreAiSource::Emb { .. }))
                .map(|s| (s.desc().name, s.desc().shape.clone()))
                .collect();
            assert_eq!(embs, want);
            assert!(inputs.iter().all(|s| s.desc().dtype == DType::F16));
            let plain = input_descs(&stage, &dims);
            let rest = inputs.iter().map(CoreAiSource::desc).skip(want.len());
            assert!(rest.eq(&plain[want.len()..]));
        }
    }
}
