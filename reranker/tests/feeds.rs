//! 入力の作り方の確かめ（OS に依らない。C++ と Core ML は要らない）。
//!
//! - RoPE の表が、学習側の作り方と FP16 のビットで全部同じ（基準は学習側の参照の実装の出力の sha256。位置 0..224、hd 64）。
//! - 長さで作る配列（`Tables::write`）と毎回作る配列（`make_feeds`）が同じ（M、L、XL の手作りの入力で）。
//! - 段の入力の形が、130m の入出力の記述の `io` と同じ。

use ikari_reranker::Built;
use ikari_reranker::feeds::{
    DType, Dst, FeedData, Form, InputDesc, ModelDims, Tables, form_of, input_descs, make_feeds,
};
use ikari_reranker::spec::{self, L, M, Stage, XL};
use sha2::{Digest, Sha256};

/// 130m の config（hd 64）
const DIMS_130M: ModelDims = ModelDims {
    hidden_size: 512,
    num_attention_heads: 8,
    global_rope_theta: 160000.0,
    local_rope_theta: 10000.0,
};

/// 学習側の参照の実装の RoPE の表（位置 0..224、hd 64、FP16 のリトルエンディアン）の sha256
const ROPE_SHA256: [(&str, &str); 4] = [
    (
        "cos_g",
        "cf9fe8bf4afa04e5b08e0f8bace6b74b5ab9543b7c07e7e843dc252773f5c758",
    ),
    (
        "sin_g",
        "4ec1d9aaf3ef2eaef25aed0e06ef3e36483f22b99228c8700b2b7b0c7c08ecbf",
    ),
    (
        "cos_l",
        "8104301a3d7eda93ac7649bf9417fd03847e231d0850cfdd741c16117e898728",
    ),
    (
        "sin_l",
        "562bd04d1b91cd9b4fc247ed5d5906ffd97a546d37bf2b025e544b28777fafb4",
    ),
];

fn sha_u16(v: &[u16]) -> String {
    let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
    Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 手作りの入力: 共有部分 p トークン、候補の長さ（`</s>` を含む）は lens。id は決まった式で
fn handmade(p: usize, lens: &[usize]) -> Built {
    assert!(p >= 5);
    let mut shared = vec![spec::BOS];
    shared.extend((0..p - 5).map(|i| 1000 + i as u32 * 7));
    shared.extend([spec::SEP, 5000, spec::SEP, spec::EOS]);
    let cands: Vec<Vec<u32>> = lens
        .iter()
        .enumerate()
        .map(|(j, &n)| {
            let mut c: Vec<u32> = (0..n - 1)
                .map(|i| 2000 + (j * 131 + i * 17) as u32)
                .collect();
            c.push(spec::EOS);
            c
        })
        .collect();
    let n = cands.len();
    Built {
        cand_tokens: cands.iter().map(|c| c.len() - 1).collect(),
        shared,
        cands,
        stage: None,
        left_tokens: 0,
        left_dropped: 0,
        truncated: vec![false; n],
        fallback: None,
    }
}

/// 決まった種の擬似乱数（線形合同）
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n as u64) as usize
    }
}

fn cases(stage: &Stage) -> Vec<Built> {
    let (p, c, k) = (stage.p, stage.c, spec::K);
    let mut v = vec![
        handmade(5, &[1]),
        handmade(p, &[c]),
        handmade(p, &vec![c; k]),
        handmade(5, &vec![1; k]),
        handmade(p / 2, &[2, c, 1, c - 1]),
    ];
    let mut r = Lcg(stage.p as u64 * 1000 + stage.c as u64);
    for _ in 0..6 {
        let pp = 5 + r.next(p - 4);
        let n = 1 + r.next(k);
        let lens: Vec<usize> = (0..n).map(|_| 1 + r.next(c)).collect();
        v.push(handmade(pp, &lens));
    }
    v
}

fn write_all(t: &Tables, b: &Built, stage: &Stage) -> Vec<(InputDesc, FeedData)> {
    input_descs(stage, &DIMS_130M)
        .into_iter()
        .map(|d| {
            let data = match d.dtype {
                DType::I32 => {
                    // 前の値が残らないことも見るため、ごみで埋めてから書く
                    let mut v = vec![-7i32; d.len()];
                    t.write(b, stage, &d, Dst::I32(&mut v)).unwrap();
                    FeedData::I32(v)
                }
                DType::F16 => {
                    let mut v = vec![0x1234u16; d.len()];
                    t.write(b, stage, &d, Dst::F16(&mut v)).unwrap();
                    FeedData::F16(v)
                }
            };
            (d, data)
        })
        .collect()
}

#[test]
fn the_rope_table_matches_the_training_side_bit_for_bit() {
    let t = Tables::new(&DIMS_130M, &[M, L, XL]);
    assert_eq!(t.positions(), 224);
    for (name, want) in ROPE_SHA256 {
        let (cos, sin) = t.rope_table(name.ends_with('g'));
        let got = if name.starts_with("cos") { cos } else { sin };
        assert_eq!(got.len(), 64 * 224);
        assert_eq!(sha_u16(got), want, "{name}");
    }
}

#[test]
fn forms_and_shapes_follow_the_130m_manifest() {
    assert_eq!(form_of(&M), Form::B);
    assert_eq!(form_of(&L), Form::C);
    assert_eq!(form_of(&XL), Form::C);
    let shapes = |s: &Stage| -> Vec<(&str, Vec<usize>)> {
        input_descs(s, &DIMS_130M)
            .into_iter()
            .map(|d| (d.name, d.shape))
            .collect()
    };
    let m = shapes(&M);
    assert_eq!(m[0], ("ids", vec![1, 576]));
    assert_eq!(m[5], ("bias_g", vec![1, 576, 1, 576]));
    assert_eq!(m[7], ("pool", vec![32, 16]));
    let l = shapes(&L);
    assert_eq!(l[1], ("cids", vec![32, 32]));
    assert_eq!(l[8], ("cbias_g", vec![32, 160, 1, 32]));
    let xl = shapes(&XL);
    assert_eq!(xl[1], ("cids", vec![32, 96]));
    assert_eq!(xl[8], ("cbias_g", vec![32, 224, 1, 96]));
}

#[test]
fn tables_write_equals_make_feeds() {
    let t = Tables::new(&DIMS_130M, &[M, L, XL]);
    let mut checked = 0;
    for (i, small) in [M, L, XL].iter().enumerate() {
        for b in cases(small) {
            // 小さい段の入力を、それ以上の段に流しても同じ
            for stage in &[M, L, XL][i..] {
                if form_of(stage) != form_of(small) && stage.p < small.p {
                    continue;
                }
                let want = make_feeds(&b, stage, &DIMS_130M).unwrap();
                let got = write_all(&t, &b, stage);
                assert_eq!(got, want, "{} の入力を {} で", small.name, stage.name);
                checked += 1;
            }
        }
    }
    assert!(checked > 30);
}
