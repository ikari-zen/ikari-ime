//! 実辞書での総額の書き戻しの確認（ADR 0087 §3.6 の 4。`#[ignore]`。自動では流さない）。
//!
//! 手順（別の `--data` を使い、ユーザーの `data/` を上書きしない。表は人工の 20 行ほどで、学習した値は使わない）:
//! 1. `cargo xtask dict --data <DIR_A>` で上書きなしの辞書を作る。
//! 2. 上書き表（先頭に `#! base_system_dict_id=0x…`。値は 1 の system.dict の dict_id）を用意し、
//!    `cargo xtask dict --data <DIR_B> --total-overrides <TSV>` で作る（DIR_B の raw は DIR_A と同じ内容にする）。
//! 3. 次を流す:
//!
//! ```text
//! IKARI_DICT_DIR_BASE=<DIR_A>/build/dict IKARI_DICT_DIR_OVERRIDDEN=<DIR_B>/build/dict IKARI_TOTAL_OVERRIDES=<TSV> \
//!   cargo test --release -p ikari-eval --test total_overrides_real -- --ignored --nocapture
//! ```
//!
//! 確かめること: 2 つの system.dict の全エントリで、キーと cost が同じ。指定のない行の penalty が全行同じ。
//! 指定した行だけが `目標 − cost` になる。`grammar.bin` がバイト単位で同じ。数は標準出力に出す。
//! どれかの環境変数がなければ失敗する（黙って成功させない）。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use ikari_dict_builder::TotalOverrideTable;
use ikari_dict_format::{
    GRAMMAR_FILE_NAME, SYSTEM_DICT_FILE_NAME, index_for_each, parse_dict_layout, read_raw_entry,
    read_surface, unpack_index_value,
};

const BASE_ENV: &str = "IKARI_DICT_DIR_BASE";
const OVERRIDDEN_ENV: &str = "IKARI_DICT_DIR_OVERRIDDEN";
const TABLE_ENV: &str = "IKARI_TOTAL_OVERRIDES";

type Key = (String, String, u16, u16, u16);
/// キー -> (cost, penalty)
type Entries = HashMap<Key, (i16, i16)>;

fn env_path(name: &str) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("{name} is required"))
}

fn read_entries(dir: &std::path::Path) -> Entries {
    let dict = fs::read(dir.join(SYSTEM_DICT_FILE_NAME)).unwrap();
    let layout = parse_dict_layout(&dict).unwrap();
    let mut ranges = Vec::new();
    index_for_each(&dict[layout.index.clone()], &mut |key, value| {
        ranges.push((String::from_utf8(key.to_vec()).unwrap(), value));
    })
    .unwrap();
    let mut out = Entries::new();
    for (reading, value) in ranges {
        let (first, count) = unpack_index_value(value);
        for i in first..first + count {
            let e = read_raw_entry(&dict[layout.entries.clone()], i).unwrap();
            let surface = read_surface(&dict[layout.strings.clone()], &e).unwrap();
            let key = (
                reading.clone(),
                surface.to_owned(),
                e.left_id,
                e.right_id,
                e.pos_id,
            );
            assert!(
                out.insert(key, (e.cost, e.ime_penalty)).is_none(),
                "duplicate key"
            );
        }
    }
    out
}

#[test]
#[ignore = "実辞書が要る（IKARI_DICT_DIR_BASE / IKARI_DICT_DIR_OVERRIDDEN / IKARI_TOTAL_OVERRIDES）"]
fn only_the_specified_rows_change_in_a_real_dictionary() {
    let (base_dir, over_dir, table_path) = (
        env_path(BASE_ENV),
        env_path(OVERRIDDEN_ENV),
        env_path(TABLE_ENV),
    );
    let table = TotalOverrideTable::from_file(&table_path).unwrap();
    let base = read_entries(&base_dir);
    let over = read_entries(&over_dir);
    assert_eq!(base.len(), over.len(), "entry count");

    let targets: HashMap<Key, i32> = table
        .rows
        .iter()
        .map(|r| {
            (
                (
                    r.reading.clone(),
                    r.surface.clone(),
                    r.left_id,
                    r.right_id,
                    r.pos_id,
                ),
                r.target_total,
            )
        })
        .collect();
    let (mut same, mut changed) = (0usize, 0usize);
    for (key, (cost, penalty)) in &base {
        let (over_cost, over_penalty) = over
            .get(key)
            .unwrap_or_else(|| panic!("row missing in the overridden dictionary: {key:?}"));
        assert_eq!(cost, over_cost, "cost must not move: {key:?}");
        match targets.get(key) {
            Some(target) => {
                assert_eq!(
                    i32::from(*over_penalty),
                    target - i32::from(*cost),
                    "specified row: {key:?}"
                );
                changed += 1;
            }
            None => {
                assert_eq!(penalty, over_penalty, "unspecified row moved: {key:?}");
                same += 1;
            }
        }
    }
    assert_eq!(
        changed,
        targets.len(),
        "every table row is in the dictionary"
    );
    let grammar = |dir: &std::path::Path| fs::read(dir.join(GRAMMAR_FILE_NAME)).unwrap();
    assert!(
        grammar(&base_dir) == grammar(&over_dir),
        "grammar.bin differs"
    );
    println!(
        "entries {}: unspecified rows with the same penalty {same}, specified rows set to target - cost {changed}; grammar.bin identical",
        base.len()
    );
}
