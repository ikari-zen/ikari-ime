//! 実物の Mozc の辞書でビルドする（重い。`IKARI_MOZC_RAW` に元データのディレクトリを指定して `--release -- --ignored`）。

use std::fs;
use std::path::{Path, PathBuf};

use ikari_core::{Context, Converter, open_dir};
use ikari_dict_builder::mozc::{
    SKIP_DECORATION, SKIP_DIGIT_READING, SKIP_HYPHEN, SKIP_KANA_EDIT, SKIP_KANJI_ADDED,
};
use ikari_dict_builder::{
    BuildConfig, BuildOptions, DictSource, SKIP_DUPLICATE, build_with, mozc, verify,
};
use ikari_dict_format::{
    GRAMMAR_FILE_NAME, GrammarLayout, SYSTEM_DICT_FILE_NAME, index_get, matrix_cost,
    parse_dict_layout, parse_grammar_layout, read_pos_record, read_raw_entry, read_surface,
    unpack_index_value,
};

const RAW_ENV: &str = "IKARI_MOZC_RAW";
const SURU_CONTINUATIVE: &str = "動詞,自立,*,*,サ変・スル,連用形,*";
const MASU: &str = "助動詞,*,*,*,特殊・マス,基本形,ます";

/// 除外の理由ごとの上限。2026-12 の実物の件数（飾り記号 17、ハイフン 2、かな（ヴ・づ・ヲ ほか）6201、読みの数字 313）に余裕を見た値
const SKIP_LIMITS: [(&str, usize); 5] = [
    (SKIP_DECORATION, 25),
    (SKIP_HYPHEN, 5),
    (SKIP_KANA_EDIT, 6800),
    (SKIP_DIGIT_READING, 350),
    (SKIP_KANJI_ADDED, 8),
];
/// 残ってはいけない行（読みに無い文字を足した・読みと違うかなの表記。ヴ・づ・ヲ も、ユーザーの決定で除く）
const ABSENT: [(&str, &str); 25] = [
    ("いやみたらしい", "嫌味ったらしい"),
    ("いやみたらしい", "厭味ったらしい"),
    ("いやみたらしい", "嫌みったらしい"),
    ("ややこしい", "ややっこしい"),
    ("れごーるど", "ゴールド"),
    ("こがしこい", "こざかしい"),
    ("こがしこい", "小ざかしい"),
    ("くちうるさゅう", "くちゅうるさう"),
    ("すぬい", "スニイ"),
    ("てぃぬくぶ", "ティヌクビ"),
    ("みやこ", "みよ子"),
    ("さきじゅうあ", "酒じゅうかあ"),
    ("こいしよう", "恋しよう♪"),
    ("あきえだ", "秋★枝"),
    ("やばい", "ヤヴァイ"),
    ("ことずかれ", "ことづかれ"),
    ("たけお", "タケヲ"),
    ("ゆみ", "真由美"),
    ("みよ", "美代子"),
    ("ちえ", "智恵子"),
    ("まい", "真衣子"),
    ("とし", "登志子"),
    ("かず", "佳寿子"),
    ("みえ", "美枝子"),
    ("えみ", "絵美子"),
];
/// 残るべき行（ゑ・ゐ・ヰ・ゞ、ヶ・ヵ、々・〆、地名のつなぎのケ、固有名詞の飾り、正しい読みの行）
const PRESENT: [(&str, &str); 16] = [
    ("いやみったらしい", "厭味ったらしい"),
    ("ややこしい", "ややこしい"),
    ("もーむす", "モー娘。"),
    ("すず", "すゞ"),
    ("ふみえ", "フミヱ"),
    ("かすみがせき", "霞ヶ関"),
    ("ゔぁいおりん", "ヴァイオリン"),
    ("ういすきー", "ウヰスキー"),
    ("ようゐ", "用ゐ"),
    ("かげつあたり", "ヵ月あたり"),
    ("いふうどうどう", "威風堂々"),
    ("にしめて", "に〆て"),
    ("こまがもり", "駒ケ森"),
    ("ひばりがおか", "ひばりケ丘"),
    ("やけやまひばりがおか", "焼山ひばりケ丘"),
    ("みよこ", "美代子"),
];

const PARTICLE_NI: &str = "助詞,格助詞,一般,*,*,*,に";
const NOUN: &str = "名詞,一般,*,*,*,*,*";

/// 文頭の助詞が安すぎて崩れていた読みと、1 位の表記（に十四日 になっていた。ADR 0093 §4.6）
const SENTENCE_HEAD_TOP: [(&str, &str); 1] = [("にじゅうよっか", "二十四日")];

/// 辞書だけ（LM・学習なし、左文脈なし）の 1 位の表記
fn top1(dict_dir: &Path, reading: &str) -> String {
    let loaded = open_dir(dict_dir).unwrap();
    let converter = Converter::builder(loaded.dict, loaded.grammar)
        .build()
        .unwrap();
    let mut conversion = converter.convert_until(reading, &Context::new(), None);
    let page = conversion.page_until(0, None).unwrap();
    page.candidates[0].surface.clone()
}

/// 左右が同じ組の品詞の ID
fn id_of(bytes: &[u8], g: &GrammarLayout, name: &str) -> u16 {
    (0..g.pos_count)
        .filter_map(|id| read_pos_record(&bytes[g.pos.clone()], g.pos_count, id as u16))
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("{name} is not in the part-of-speech table"))
        .rep_left_id
}

#[test]
#[ignore = "needs the real Mozc dictionary (IKARI_MOZC_RAW)"]
fn real_dictionary_builds_with_the_right_matrix_direction() {
    let raw = PathBuf::from(std::env::var_os(RAW_ENV).expect("set IKARI_MOZC_RAW"));
    let raw_connections = fs::read_to_string(raw.join("connection_single_column.txt")).unwrap();
    let out = tempfile::tempdir().unwrap();
    let cfg = BuildConfig {
        lex: Vec::new(),
        matrix: PathBuf::new(),
        out_dir: out.path().to_path_buf(),
        unk_pos: mozc::DEFAULT_UNK_POS.to_string(),
        unk_cost: 10_000,
        label: "mozc-real".to_string(),
    };
    let opts = BuildOptions {
        source: DictSource::Mozc,
        mozc_raw: Some(raw),
        ..BuildOptions::default()
    };
    let report = build_with(&cfg, &opts).unwrap();
    println!("{report}");
    assert_eq!(verify(out.path()).unwrap().entries, report.entries);
    // 読んだ行は、入れた行・重複・それ以外の除外のどれかになる（約 128 万行のうち、重複が約 6.5 万）
    let skipped = |reason: &str| report.skipped.get(reason).copied().unwrap_or(0);
    let duplicates = skipped(SKIP_DUPLICATE);
    let skipped_total: usize = report.skipped.values().sum();
    assert_eq!(report.entries + skipped_total, report.rows_read);
    assert!(duplicates > 0);
    assert!(report.entries * 100 > report.rows_read * 94);
    // 理由ごとの上限（実測に少し余裕を見た値）。ヴなどの許容が壊れて正当な行が落ちると、上限を超える
    for (reason, max) in SKIP_LIMITS {
        let count = skipped(reason);
        assert!(count <= max, "{reason}: {count} > {max}");
    }

    // 入力に忠実でない行は出力に無く、正当な表記の揺れの行は残る
    let dict = fs::read(out.path().join(SYSTEM_DICT_FILE_NAME)).unwrap();
    let layout = parse_dict_layout(&dict).unwrap();
    let has = |reading: &str, surface: &str| {
        let Some(value) = index_get(&dict[layout.index.clone()], reading).unwrap() else {
            return false;
        };
        let (first, count) = unpack_index_value(value);
        (first..first + count).any(|i| {
            let e = read_raw_entry(&dict[layout.entries.clone()], i).unwrap();
            read_surface(&dict[layout.strings.clone()], &e) == Some(surface)
        })
    };
    for (reading, surface) in ABSENT {
        assert!(
            !has(reading, surface),
            "{reading} {surface} must not be kept"
        );
    }
    for (reading, surface) in PRESENT {
        assert!(has(reading, surface), "{reading} {surface} must be kept");
    }

    let bytes = fs::read(out.path().join(GRAMMAR_FILE_NAME)).unwrap();
    let g = parse_grammar_layout(&bytes).unwrap();
    let cost = |prev, next| {
        matrix_cost(
            &bytes[g.matrix.clone()],
            g.prev_right_size,
            g.next_left_size,
            prev,
            next,
        )
    };
    // Mozc は文末への連接をすべて 0 にしている。向きを取り違えると、これが文頭からの連接になる
    let ids = 1..g.prev_right_size;
    assert!(ids.clone().all(|id| cost(id, g.bos_eos_id) == 0));
    assert!(ids.clone().all(|id| cost(g.bos_eos_id, id) > 0));
    // 文頭の格助詞には、元の連接に boundary.def の値（に は 3000 の 70%）が足され、名詞は元のまま
    let raw_bos = |next: u16| {
        // 1 行目は ID の数。続く最初の n 行が BOS からの連接
        let line = raw_connections.lines().nth(1 + usize::from(next)).unwrap();
        line.parse::<i16>().unwrap()
    };
    for (name, penalty) in [(PARTICLE_NI, 2100), (NOUN, 0)] {
        let id = id_of(&bytes, &g, name);
        assert_eq!(cost(g.bos_eos_id, id) - raw_bos(id), penalty, "{name}");
    }
    // 「し → ます」は「ます → し」より安い
    let (shi, masu) = (
        id_of(&bytes, &g, SURU_CONTINUATIVE),
        id_of(&bytes, &g, MASU),
    );
    assert!(cost(shi, masu) < cost(masu, shi));

    for (reading, surface) in SENTENCE_HEAD_TOP {
        assert_eq!(top1(out.path(), reading), surface, "{reading}");
    }
}
