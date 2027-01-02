//! 詰めた並びの確かめ（モデルと OS に依らない）。T = 160 と 256 の両方で見る。

use ikari_reranker::Built;
use ikari_reranker::feeds::{
    DType, Dst, FeedData, InputDesc, ModelDims, NEG, Tables, f16_bits, make_feeds,
};
use ikari_reranker::packed::{Group, Packed, input_descs, split};
use ikari_reranker::spec::{self, FRAMES, Frame, L, M, Stage, T160, T256, XL};

const DIMS: ModelDims = ModelDims {
    hidden_size: 512,
    num_attention_heads: 8,
    global_rope_theta: 160000.0,
    local_rope_theta: 10000.0,
};

/// 共有部分 p トークン、候補の長さが `lens` の入力。どのトークンの id も違う
fn handmade(p: usize, lens: &[usize]) -> Built {
    let mut next = 1000u32;
    let mut take = |n: usize| -> Vec<u32> {
        let v = (next..next + n as u32).collect();
        next += n as u32;
        v
    };
    let shared = take(p);
    let cands: Vec<Vec<u32>> = lens.iter().map(|&n| take(n)).collect();
    Built {
        cand_tokens: lens.to_vec(),
        truncated: vec![false; cands.len()],
        shared,
        cands,
        stage: None,
        left_tokens: 0,
        left_dropped: 0,
        fallback: None,
    }
}

fn tables() -> Tables {
    Tables::new(&DIMS, &[M, L, XL])
}

fn whole(b: &Built, frame: Frame) -> Packed {
    let cands = 0..b.cands.len();
    Packed::new(b, &Group { frame, cands }).unwrap()
}

/// 全部の入力。前の値が残らないことも見るため、ごみで埋めてから書く
fn write_all(row: &Packed, frame: &Frame) -> Vec<(InputDesc, FeedData)> {
    let t = tables();
    input_descs(frame, &DIMS)
        .into_iter()
        .map(|d| {
            let data = match d.dtype {
                DType::I32 => {
                    let mut v = vec![-7; d.len()];
                    row.write(&t, &d, Dst::I32(&mut v)).unwrap();
                    FeedData::I32(v)
                }
                DType::F16 => {
                    let mut v = vec![0x1234; d.len()];
                    row.write(&t, &d, Dst::F16(&mut v)).unwrap();
                    FeedData::F16(v)
                }
            };
            (d, data)
        })
        .collect()
}

fn i32s<'a>(feeds: &'a [(InputDesc, FeedData)], name: &str) -> &'a [i32] {
    match feeds.iter().find(|(d, _)| d.name == name) {
        Some((_, FeedData::I32(v))) => v,
        _ => panic!("no {name}"),
    }
}

fn f16s<'a>(feeds: &'a [(InputDesc, FeedData)], name: &str) -> &'a [u16] {
    match feeds.iter().find(|(d, _)| d.name == name) {
        Some((_, FeedData::F16(v))) => v,
        _ => panic!("no {name}"),
    }
}

#[test]
fn the_names_and_shapes_are_the_single_row_form_without_pool() {
    for frame in FRAMES {
        let t = frame.t;
        let got: Vec<_> = input_descs(frame, &DIMS)
            .into_iter()
            .map(|d| (d.name, d.shape, d.dtype))
            .collect();
        let rope = |name| (name, vec![1, 64, 1, t], DType::F16);
        let bias = |name| (name, vec![1, t, 1, t], DType::F16);
        assert_eq!(
            got,
            [
                ("ids", vec![1, t], DType::I32),
                rope("cos_g"),
                rope("sin_g"),
                rope("cos_l"),
                rope("sin_l"),
                bias("bias_g"),
                bias("bias_l"),
            ]
        );
    }
}

/// 列、位置、マスクを、約束の文から素直に作ったものと比べる（窓をまたぐ長い共有部分と、余りの有無の両方）
#[test]
fn the_row_the_positions_and_the_masks_follow_the_contract() {
    for frame in [T160, T256] {
        let t = frame.t;
        for (p, lens) in [
            (7, vec![3, 1, 5]),
            (100, vec![20, 9, 30]),
            (XL.p, vec![(t - XL.p) / 2; 2]),
        ] {
            let b = handmade(p, &lens);
            let row = whole(&b, frame);
            let feeds = write_all(&row, &frame);
            let used = p + lens.iter().sum::<usize>();
            assert_eq!(row.used(), used);

            // (位置, 持ち主)。持ち主は 0 が共有部分、1.. が候補、None が余り
            let mut want: Vec<(usize, Option<usize>)> = (0..p).map(|i| (i, Some(0))).collect();
            for (j, &n) in lens.iter().enumerate() {
                want.extend((0..n).map(|r| (p + r, Some(j + 1))));
            }
            want.resize(t, (p, None));

            let mut ids: Vec<i32> = b
                .shared
                .iter()
                .chain(b.cands.iter().flatten())
                .map(|&x| x as i32)
                .collect();
            ids.resize(t, spec::PAD as i32);
            assert_eq!(i32s(&feeds, "ids"), ids);

            let tab = tables();
            let n = tab.positions();
            for (kind, global) in [("g", true), ("l", false)] {
                let (cos, sin) = tab.rope_table(global);
                for (name, table) in [("cos", cos), ("sin", sin)] {
                    let got = f16s(&feeds, &format!("{name}_{kind}"));
                    for d in 0..DIMS.head_dim() {
                        for (i, &(pos, _)) in want.iter().enumerate() {
                            assert_eq!(got[d * t + i], table[d * n + pos], "{name}_{kind}");
                        }
                    }
                }
                let bias = f16s(&feeds, &format!("bias_{kind}"));
                for (k, &(kpos, kown)) in want.iter().enumerate() {
                    for (q, &(qpos, qown)) in want.iter().enumerate() {
                        let see = kown == Some(0) || (kown.is_some() && kown == qown);
                        let see = see && (global || qpos.abs_diff(kpos) <= spec::WINDOW);
                        let v = if see { 0 } else { f16_bits(NEG) };
                        assert_eq!(bias[k * t + q], v, "bias_{kind} T={t} k={k} q={q}");
                    }
                }
            }
        }
    }
}

/// 従来の 1 本の列（M）の、席の番号。実トークンだけ
fn seats(stage: &Stage, b: &Built) -> Vec<usize> {
    let mut v: Vec<usize> = (0..b.p()).collect();
    for (j, c) in b.cands.iter().enumerate() {
        let start = stage.p + j * stage.c;
        v.extend(start..start + c.len());
    }
    v
}

/// 実トークンどうしの id、位置、見え方が、従来の M の入力と同じ（1 候補だけのときと、いくつか詰めたとき）
#[test]
fn the_real_tokens_see_the_same_things_as_in_the_single_row_form() {
    for frame in [T160, T256] {
        for (p, lens) in [(9, vec![4]), (M.p, vec![M.c]), (40, vec![5, 16, 1, 8])] {
            let b = handmade(p, &lens);
            let old = make_feeds(&b, &M, &DIMS).unwrap();
            let new = write_all(&whole(&b, frame), &frame);
            let seat = seats(&M, &b);
            let (t, t_old) = (frame.t, M.p + spec::K * M.c);
            for (i, &s) in seat.iter().enumerate() {
                assert_eq!(i32s(&new, "ids")[i], i32s(&old, "ids")[s]);
                for name in ["cos_g", "sin_g", "cos_l", "sin_l"] {
                    let (new, old) = (f16s(&new, name), f16s(&old, name));
                    for d in 0..DIMS.head_dim() {
                        assert_eq!(new[d * t + i], old[d * t_old + s], "{name}");
                    }
                }
                for name in ["bias_g", "bias_l"] {
                    let (new, old) = (f16s(&new, name), f16s(&old, name));
                    for (q, &sq) in seat.iter().enumerate() {
                        assert_eq!(new[i * t + q], old[s * t_old + sq], "{name}");
                    }
                }
            }
        }
    }
}

/// 1 候補だけ詰めたときが、共有部分と候補を分ける形（L）とも同じ。共有部分が窓より長い
#[test]
fn one_candidate_sees_the_same_things_as_in_the_split_form() {
    let (p, c) = (L.p, 20);
    let b = handmade(p, &[c]);
    let old = make_feeds(&b, &L, &DIMS).unwrap();
    for frame in [T160, T256] {
        let new = write_all(&whole(&b, frame), &frame);
        let t = frame.t;
        for name in ["cos_g", "sin_g", "cos_l", "sin_l"] {
            for d in 0..DIMS.head_dim() {
                let got = &f16s(&new, name)[d * t + p..][..c];
                assert_eq!(got, &f16s(&old, name)[d * L.c..][..c], "{name}");
            }
        }
        for kind in ["g", "l"] {
            let new = f16s(&new, &format!("bias_{kind}"));
            let shared = f16s(&old, &format!("pbias_{kind}"));
            let cand = f16s(&old, &format!("cbias_{kind}"));
            for k in 0..p + c {
                if k < p {
                    assert_eq!(new[k * t..][..p], shared[k * L.p..][..p], "{kind}");
                }
                assert_eq!(new[k * t + p..][..c], cand[k * L.c..][..c], "{kind}");
            }
        }
    }
}

#[test]
fn candidates_that_do_not_fit_go_to_another_call_in_order() {
    let g = |frame, cands| Group { frame, cands };
    // 60 + 40 + 60 = 160 はちょうど入る
    let b = handmade(60, &[40, 60, 1, 99]);
    assert_eq!(split(&b, &[T160]), Some(vec![g(T160, 0..2), g(T160, 2..4)]));
    // 大きい枠まで詰め、残りは入るいちばん小さい枠
    assert_eq!(
        split(&b, &[T160, T256]),
        Some(vec![g(T256, 0..3), g(T160, 3..4)])
    );
    assert_eq!(split(&b, &[T256]), Some(vec![g(T256, 0..3), g(T256, 3..4)]));
    // 全部が小さい枠に入れば 1 回
    let b = handmade(10, &[5; 30]);
    assert_eq!(split(&b, FRAMES), Some(vec![g(T160, 0..30)]));

    // 分けた呼び出しは、それぞれ共有部分が先頭に付き、候補の順が保たれる
    let b = handmade(100, &[30; 7]);
    for frame in [T160, T256] {
        let groups = split(&b, &[frame]).unwrap();
        assert_eq!(groups.len(), if frame == T160 { 4 } else { 2 });
        let mut seen = Vec::new();
        for group in &groups {
            let row = Packed::new(&b, group).unwrap();
            let feeds = write_all(&row, &frame);
            let ids = &i32s(&feeds, "ids")[..row.used()];
            assert!(
                ids[..100]
                    .iter()
                    .zip(&b.shared)
                    .all(|(a, s)| *a == *s as i32)
            );
            seen.extend(ids[100..].iter().map(|&x| x as u32));
        }
        assert_eq!(seen, b.cands.concat());
    }
}

/// 長い共有部分（L・XL の上限）でも、T256 なら段の上限の候補が入る。T160 に入らない候補は `None`
#[test]
fn a_candidate_that_fits_no_frame_is_refused() {
    let b = handmade(XL.p, &[2, XL.c]);
    assert_eq!(split(&b, FRAMES).unwrap().len(), 1);
    assert_eq!(split(&b, &[T160]), None);
    assert!(split(&handmade(L.p, &[L.c]), &[T160]).is_some());
    assert_eq!(split(&b, &[]), None);
    let all = Group {
        frame: T160,
        cands: 0..2,
    };
    assert!(Packed::new(&b, &all).is_err());
    let outside = Group {
        frame: T256,
        cands: 0..3,
    };
    assert!(Packed::new(&b, &outside).is_err());
}

#[test]
fn a_candidates_score_is_the_mean_of_its_own_tokens() {
    for frame in [T160, T256] {
        let row = whole(&handmade(6, &[1, 4, 2]), frame);
        // 共有部分と余りの点は使わない
        let mut tokens = vec![f32::NAN; frame.t];
        tokens[6..13].copy_from_slice(&[7.5, 1.0, 2.0, 3.0, 6.0, -1.0, 2.0]);
        assert_eq!(row.means(&tokens).unwrap(), [7.5, 3.0, 0.5]);
        // 読むのは余りの手前まででよい
        assert_eq!(row.means(&tokens[..row.used()]).unwrap(), [7.5, 3.0, 0.5]);
        assert!(row.means(&tokens[..row.used() - 1]).is_err());
    }
}

#[test]
fn a_wrong_destination_is_an_error() {
    let row = whole(&handmade(6, &[1]), T160);
    let t = tables();
    let descs = input_descs(&T160, &DIMS);
    assert!(row.write(&t, &descs[0], Dst::I32(&mut [0; 3])).is_err());
    assert!(row.write(&t, &descs[0], Dst::F16(&mut [0; 160])).is_err());
    let other = input_descs(&T256, &DIMS);
    assert!(row.write(&t, &other[0], Dst::I32(&mut [0; 256])).is_err());
}
