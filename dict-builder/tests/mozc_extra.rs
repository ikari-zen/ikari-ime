//! Mozc の辞書に町名・住所の連なり・外来語を足す流れ（`mozc-extra` → `--source mozc` のビルド）のテスト。

use std::fs;
use std::path::{Path, PathBuf};

use ikari_dict_builder::mozc::{self, ExtraConfig, build_extra_lex};
use ikari_dict_builder::{
    BuildConfig, BuildError, BuildOptions, BuildReport, DictSource, build_with, verify,
};
use ikari_dict_format::{
    GRAMMAR_FILE_NAME, SYSTEM_DICT_FILE_NAME, index_get, parse_dict_layout, read_raw_entry,
    read_surface, unpack_index_value,
};

const NOUN: u16 = 1;
const PLACE: u16 = 2;
const ID_DEF: &str = "0 BOS/EOS,*,*,*,*,*,*\n1 名詞,一般,*,*,*,*,*\n\
                      2 名詞,固有名詞,地域,一般,*,*,*\n3 名詞,固有名詞,地域,一般,*,*,県名\n";
/// 町名と同じ組、町名と同じ読みの普通名詞、外来語の部品になるカタカナ語
const ROWS: &str = "ちよだまち\t2\t2\t6000\t千代田町\nこうえんちょう\t1\t1\t5000\t講演調\n\
                    しめ\t2\t2\t6000\t七五三場\n\
                    らーめん\t1\t1\t5000\tラーメン\nすーぷ\t1\t1\t5000\tスープ\n";
const TOWN_HEADER: &str = "machiaza_type,status_flg,oaza_cho,oaza_cho_kana,pref,pref_kana,\
                           county,county_kana,city,city_kana,ward,ward_kana";
const TOWN_COST: i16 = 11_000;
const CHAIN_COST: i16 = 7_000;
const MUNICIPALITY_COST: i16 = 7_100;
const WEBWORDS_COST: i16 = 12_000;

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("raw");
        fs::create_dir(&raw).unwrap();
        fs::write(raw.join("id.def"), ID_DEF).unwrap();
        let size = ID_DEF.lines().count();
        fs::write(
            raw.join("connection_single_column.txt"),
            format!("{size}\n{}", "0\n".repeat(size * size)),
        )
        .unwrap();
        for i in 0..10 {
            let text = if i == 0 { ROWS } else { "" };
            fs::write(raw.join(format!("dictionary{i:02}.txt")), text).unwrap();
        }

        let place = "東京都,トウキョウト,,,見本市,ミホンシ,,";
        let towns = [
            ("千代田町", "チヨダマチ"),   // Mozc にある
            ("公園町", "コウエンチョウ"), // Mozc の普通名詞と同じ読み
            ("旭ケ丘", "アサヒガオカ"),
            ("作手荒原不明", "ツクデアワラ"), // 「不明」の読みが無い
            ("片瀬目白山", "カメイ"),         // 漢字が音より多い
            ("七五三場", "シメ"),             // 同じ形だが、Mozc にある（連なりには残す）
            ("北１条", "キタ１ジョウ"),       // 数字を含む町名は、連なりだけ
        ];
        let mut csv = format!("{TOWN_HEADER}\n");
        for (surface, kana) in towns {
            csv.push_str(&format!("1,1,{surface},{kana},{place}\n"));
        }
        fs::write(dir.path().join("town.csv"), csv).unwrap();

        let words = [
            ("ラーメン", 500),       // Mozc にある
            ("ラーメンスープ", 500), // Mozc の普通名詞の連なり
            ("バージョニング", 16),
        ];
        let mut list = format!(
            "#ikari-webwords\tschema=2\tsource=test\tsha256={}\tarticles=1\tsudachi=1\trules={}\t\
             license=CC-BY-SA-4.0\tattribution=test\n",
            "0".repeat(64),
            "0".repeat(64)
        );
        for (surface, df) in words {
            list.push_str(&format!("{surface}\t{df}\t{df}\tcommon\n"));
        }
        fs::write(dir.path().join("words.tsv"), list).unwrap();
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn extra(&self) -> mozc::ExtraReport {
        build_extra_lex(ExtraConfig {
            mozc_raw: self.path("raw"),
            town_csv: Some(self.path("town.csv")),
            postal: None,
            webwords_list: Some(self.path("words.tsv")),
            out_dir: self.path("extra"),
            town_cost: TOWN_COST,
            chain_cost: CHAIN_COST,
            chain_municipality_cost: MUNICIPALITY_COST,
            webwords_cost: WEBWORDS_COST,
        })
        .unwrap()
    }

    fn build(
        &self,
        out: &str,
        words: Vec<PathBuf>,
        chains: Vec<PathBuf>,
    ) -> Result<BuildReport, BuildError> {
        build_with(
            &BuildConfig {
                lex: Vec::new(),
                matrix: PathBuf::new(),
                out_dir: self.path(out),
                unk_pos: mozc::DEFAULT_UNK_POS.to_string(),
                unk_cost: 10_000,
                label: "mozc-extra".to_string(),
            },
            &BuildOptions {
                source: DictSource::Mozc,
                mozc_raw: Some(self.path("raw")),
                notcore_lex: words,
                chain_lex: chains,
                ..BuildOptions::default()
            },
        )
    }

    fn build_all(&self, out: &str) -> BuildReport {
        self.build(
            out,
            vec![
                self.path("extra/town_lex.csv"),
                self.path("extra/webwords_lex.csv"),
            ],
            vec![self.path("extra/chain_lex.csv")],
        )
        .unwrap()
    }
}

/// (表記, 左 ID, コスト)
fn lookup(dir: &Path, reading: &str) -> Vec<(String, u16, i16)> {
    let bytes = fs::read(dir.join(SYSTEM_DICT_FILE_NAME)).unwrap();
    let d = parse_dict_layout(&bytes).unwrap();
    let Some(value) = index_get(&bytes[d.index.clone()], reading).unwrap() else {
        return Vec::new();
    };
    let (first, count) = unpack_index_value(value);
    (first..first + count)
        .map(|i| {
            let e = read_raw_entry(&bytes[d.entries.clone()], i).unwrap();
            let surface = read_surface(&bytes[d.strings.clone()], &e).unwrap();
            (surface.to_string(), e.left_id, e.cost)
        })
        .collect()
}

#[test]
fn adds_only_what_mozc_lacks_with_mozc_ids() {
    let f = Fixture::new();
    let report = f.extra();
    // 公園町、旭ケ丘と、このあと除く 2 つ（千代田町 と 七五三場 は Mozc にあり、北１条 は連なりだけ）
    assert_eq!(report.town.as_ref().unwrap().written, 4);
    assert_eq!(report.webwords, Some(1));
    let mut files: Vec<_> = fs::read_dir(f.path("extra"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(files, ["chain_lex.csv", "town_lex.csv", "webwords_lex.csv"]);

    let built = f.build_all("dict");
    let dict = f.path("dict");
    verify(&dict).unwrap();
    assert_eq!(built.entries, ROWS.lines().count() + built.notcore_entries);

    let one = |surface: &str, id, cost| vec![(surface.to_string(), id, cost)];
    assert_eq!(
        lookup(&dict, "あさひがおか"),
        one("旭ケ丘", PLACE, TOWN_COST)
    );
    // df 16 の段は、基準 + 2000
    assert_eq!(
        lookup(&dict, "ばーじょにんぐ"),
        one("バージョニング", NOUN, WEBWORDS_COST + 2_000)
    );
    // Mozc の行は変わらない。普通名詞と同じ読みの町名は足さない
    assert_eq!(lookup(&dict, "ちよだまち"), one("千代田町", PLACE, 6000));
    assert_eq!(lookup(&dict, "こうえんちょう"), one("講演調", NOUN, 5000));
    assert_eq!(lookup(&dict, "らーめんすーぷ"), []);
    // 表記に読みの無い語がある町名は、町名も連なりも足さない。Mozc にある組の連なりは残る
    assert_eq!((report.unread_towns, report.unread_chains), (2, 4));
    for reading in [
        "つくであわら",
        "みほんしつくであわら",
        "かめい",
        "とうきょうとみほんしかめい",
    ] {
        assert_eq!(lookup(&dict, reading), [], "{reading}");
    }
    assert_eq!(
        lookup(&dict, "みほんししめ"),
        one("見本市七五三場", PLACE, CHAIN_COST)
    );
    // 数字を含む町名は、連なりだけ。読みは数字のままでも引ける
    assert_eq!(lookup(&dict, "きたいちじょう"), []);
    for reading in ["みほんしきたいちじょう", "みほんしきた1じょう"] {
        let got = lookup(&dict, reading);
        assert!(
            got.contains(&("見本市北1条".into(), PLACE, CHAIN_COST)),
            "{reading}: {got:?}"
        );
    }
    assert_eq!(
        lookup(&dict, "とうきょうとみほんし"),
        one("東京都見本市", PLACE, MUNICIPALITY_COST)
    );
}

#[test]
fn grammar_does_not_change_and_the_output_is_deterministic() {
    let f = Fixture::new();
    f.extra();
    f.build("plain", Vec::new(), Vec::new()).unwrap();
    f.build_all("a");
    f.extra();
    f.build_all("b");
    let read = |dir: &str, file: &str| fs::read(f.path(dir).join(file)).unwrap();
    assert!(read("plain", GRAMMAR_FILE_NAME) == read("a", GRAMMAR_FILE_NAME));
    assert!(read("a", SYSTEM_DICT_FILE_NAME) == read("b", SYSTEM_DICT_FILE_NAME));
}

#[test]
fn rows_with_foreign_ids_are_rejected_and_unfaithful_rows_skipped() {
    let f = Fixture::new();
    let line = |surface: &str, id: u16, reading: &str| {
        format!(
            "{surface},{id},{id},9000,{surface},名詞,固有名詞,地名,一般,*,*,{reading},{surface},*,A,*,*,*,*\n"
        )
    };
    let path = f.path("hand.csv");
    // 範囲外の ID、別の品詞の ID（Sudachi の ID で作った lex.csv）
    for id in [4792, NOUN] {
        fs::write(&path, line("旭丘", id, "アサヒガオカ")).unwrap();
        assert!(matches!(
            f.build("bad", vec![path.clone()], Vec::new()),
            Err(BuildError::Input { line: 1, .. })
        ));
    }
    // 読みに無い かな を足す行、短い読みの固有名詞
    let text = line("旭が丘の", PLACE, "アサヒガオカ") + &line("津", PLACE, "ツ");
    fs::write(&path, text).unwrap();
    let report = f.build("skip", vec![path], Vec::new()).unwrap();
    assert_eq!(report.notcore_entries, 0);
    assert_eq!(report.skipped[mozc::SKIP_KANA_EDIT], 1);
}

#[test]
fn an_empty_request_is_an_error() {
    let f = Fixture::new();
    let result = build_extra_lex(ExtraConfig {
        mozc_raw: f.path("raw"),
        town_csv: None,
        postal: None,
        webwords_list: None,
        out_dir: f.path("extra"),
        town_cost: 0,
        chain_cost: 0,
        chain_municipality_cost: 0,
        webwords_cost: 0,
    });
    assert!(matches!(result, Err(BuildError::Config(_))));
}

#[test]
fn known_lex_has_katakana_rows_in_sudachi_form_for_the_webwords_classifier() {
    let fx = Fixture::new();
    let out = fx.path("known.csv");
    let rows = mozc::write_mozc_known_lex(&fx.path("raw"), &out).unwrap();
    assert_eq!(rows, 5);
    let text = fs::read_to_string(&out).unwrap();
    // 表記が 1 列目と 5 列目、品詞（普通名詞に読み替えた一般名詞）が 6 列目から
    let line = text
        .lines()
        .find(|l| l.starts_with("ラーメン,"))
        .unwrap_or_else(|| panic!("{text}"));
    let cols: Vec<&str> = line.split(',').collect();
    assert_eq!(cols[4], "ラーメン");
    assert_eq!(&cols[5..7], ["名詞", "普通名詞"]);
    // 固有名詞は、2 つ目の品詞の列が `固有名詞`（F4c の目印の元）
    let place = text.lines().find(|l| l.contains("千代田町")).unwrap();
    assert_eq!(place.split(',').nth(6), Some("固有名詞"));
}
