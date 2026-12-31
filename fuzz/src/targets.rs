//! 利用者が書ける場所の入力を読むパーサ群の fuzz ターゲット（docs/security-design.md §5.2、#673）。
//!
//! どの関数も任意のバイト列に対して panic・無制限のメモリ確保・無限ループを起こさないことが契約。
//! 戻り値の `Err` は正常な拒否として無視する。
//! ブラックボックス変異でパーサの奥（セクション検証・値検証・fst/JSON 構造検査）へ到達させるため、
//! 各ターゲットのシードには実パーサが `Ok` / `Some` を返す有効な入力を必ず含める（単体テストで検証）。

use std::collections::BTreeMap;
use std::io::Cursor;

use ikari_core::emoji::EmojiTable;
use ikari_core::postal::PostalTable;
use ikari_core::rewriter::SymbolRewriter;
use ikari_core::user::{
    IngestPaths, IngestSources, LearningStore, Profile, UserDictionary, VocabularyPack,
    check_export, validate_export,
};
use ikari_dict_format::{
    DICT_KIND_SYSTEM, DictEntryInput, DictSpec, GrammarSpec, PosRecord, PosScheme, VectorsSpec,
    encode_dict, encode_grammar, encode_vectors, parse_dict_layout, parse_grammar_layout,
    parse_vectors_layout,
};
use ikari_input::RomajiTable;
use ikari_lm::host::proto::{Reply as LmReply, Request as LmRequest};
use ikari_pipe::frame::read_frame_limited;
use ikari_resource::models::{EmbeddingTable, ManifestPin, PRODUCT_RERANKER_ID};
use ikari_resource::sha256::sha256_reader;
use ikari_resource::{
    Component, ComponentKind, CoreAiPackage, Created, FileEntry, Manifest, ModelSource, Origin,
    core_ai, fetch_report, model_by_id, ustar,
};
use ikari_shell_core::bridge::frame_codec::{FrameDecoder, decode_body};
use ikari_shell_core::settings::{KeyChord, parse_bundle_id_list, validate as validate_settings};

/// 1 つの fuzz ターゲット定義。
pub struct Target {
    pub name: &'static str,
    pub summary: &'static str,
    pub seeds: fn() -> Vec<Vec<u8>>,
    pub run: fn(&[u8]),
}

/// 登録済みの全ターゲット。
pub const TARGETS: &[Target] = &[
    Target {
        name: "settings",
        summary: "settings.tsv / bundle id list / KeyChord",
        seeds: settings_seeds,
        run: fuzz_settings,
    },
    Target {
        name: "user-data",
        summary: "UserDictionary / LearningStore / Profile / IngestSources / VocabularyPack / export",
        seeds: user_data_seeds,
        run: fuzz_user_data,
    },
    Target {
        name: "dict-format",
        summary: "system.dict / grammar.bin / vectors.bin のバイナリヘッダとセクション検査",
        seeds: dict_format_seeds,
        run: fuzz_dict_format,
    },
    Target {
        name: "resource",
        summary: "Manifest::from_json / fetch_report::parse_line",
        seeds: resource_seeds,
        run: fuzz_resource,
    },
    Target {
        name: "core-ai",
        summary: "取得した Core AI の tar（ustar）と manifest.json",
        seeds: core_ai_seeds,
        run: fuzz_core_ai,
    },
    Target {
        name: "ipc",
        summary: "pipe frame / bridge FrameDecoder & decode_body / LM host proto",
        seeds: ipc_seeds,
        run: fuzz_ipc,
    },
    Target {
        name: "input-tables",
        summary: "RomajiTable / PostalTable / EmojiTable / SymbolRewriter",
        seeds: input_tables_seeds,
        run: fuzz_input_tables,
    },
];

pub fn find_target(name: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|t| t.name == name)
}

fn settings_seeds() -> Vec<Vec<u8>> {
    vec![
        b"".to_vec(),
        b"paging.size\t5\npaging.wrap\ttrue\n# comment\n".to_vec(),
        b"\xef\xbb\xbfengine.lm\toff\r\nemoji.shortcode_exclude\tinu, neko\r\n".to_vec(),
        b"com.example.a, com.example.b".to_vec(),
        b"ctrl+shift+k".to_vec(),
        b"\t\t\t\n\0\xff".to_vec(),
    ]
}

fn user_data_seeds() -> Vec<Vec<u8>> {
    let user_dict = "#ikari-user-dict\tschema=1\nかな\t仮名\t名詞\t\n";
    let learning = concat!(
        "#ikari-learning\tschema=1\tsalt=0123456789abcdef\n",
        "layer\tsource\tunit\treading\tsurface\tsegments\tfeature\tcount\tlast_day\n",
    );
    let profile = "#ikari-profile\tschema=1\n";
    let ingest = concat!(
        "#ikari-ingest-sources\tschema=2\n",
        "id\tpath\timported_at\tfnv64\tprompt_version\tsentences_ok\tsentences_dropped\n",
    );
    let paths = "#ikari-ingest-paths\tschema=1\nid\tpath\n1\ta.jsonl\n";
    let pack = "#ikari-pack\tschema=1\tid=sample\tname=Sample\nらす\tRust\t名詞\tlatin\n";
    let export = format!(
        concat!(
            "#ikari-export\tschema=1\n",
            "[profile]\n{profile}",
            "[user_dict]\n{user_dict}",
            "[learning]\n{learning}",
            "[ingest_sources]\n{ingest}",
        ),
        profile = profile,
        user_dict = user_dict,
        learning = learning,
        ingest = ingest,
    );
    vec![
        b"".to_vec(),
        user_dict.as_bytes().to_vec(),
        learning.as_bytes().to_vec(),
        profile.as_bytes().to_vec(),
        ingest.as_bytes().to_vec(),
        paths.as_bytes().to_vec(),
        pack.as_bytes().to_vec(),
        export.into_bytes(),
        "かな\t仮名\t名詞\tメモ\n".as_bytes().to_vec(),
    ]
}

fn dict_format_seeds() -> Vec<Vec<u8>> {
    let matrix = [0i16, 10, 20, 30];
    let pos = [PosRecord {
        rep_left_id: 1,
        rep_right_id: 1,
        user_cost: 500,
        rep_share_permille: 1000,
        name: "名詞",
    }];
    let grammar_bytes = encode_grammar(&GrammarSpec {
        prev_right_size: 2,
        next_left_size: 2,
        bos_eos_id: 0,
        unk_left_id: 1,
        unk_right_id: 1,
        unk_pos_id: 0,
        unk_cost: 1000,
        pos_scheme: PosScheme::UniDic,
        matrix: &matrix,
        pos: &pos,
        conj: &[],
    })
    .expect("valid grammar seed");
    let grammar_layout = parse_grammar_layout(&grammar_bytes).expect("grammar seed parses");

    let entries = [DictEntryInput {
        reading: "かな",
        surface: "仮名",
        left_id: 1,
        right_id: 1,
        cost: 1000,
        pos_id: 0,
        ime_penalty: 0,
        lemma: "仮名",
    }];
    let dict_bytes = encode_dict(&DictSpec {
        grammar_id: grammar_layout.grammar_id,
        kind: DICT_KIND_SYSTEM,
        entries: &entries,
        meta: "source=fuzz\n",
    })
    .expect("valid dict seed");
    let dict_layout = parse_dict_layout(&dict_bytes).expect("dict seed parses");

    let lemma_rows = [0u32];
    let rows = [90i8, -90];
    let centroids = [90i8, -90];
    let vectors_bytes = encode_vectors(&VectorsSpec {
        dict_id: dict_layout.dict_id,
        dims: 2,
        cluster_count: 1,
        lemma_rows: &lemma_rows,
        rows: &rows,
        centroids: &centroids,
        meta: "source=fuzz\n",
    })
    .expect("valid vectors seed");

    vec![
        b"".to_vec(),
        grammar_bytes,
        dict_bytes,
        vectors_bytes,
        vec![0u8; 176],
        vec![0xffu8; 176],
    ]
}

fn resource_seeds() -> Vec<Vec<u8>> {
    const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut components = BTreeMap::new();
    components.insert(
        "postal".to_owned(),
        Component {
            kind: ComponentKind::Table,
            format: 1,
            files: vec![FileEntry {
                name: "postal.tsv".into(),
                size: 3,
                sha256: SHA_A.into(),
            }],
            builder: None,
            sources: None,
            profile: None,
        },
    );
    let manifest_json = Manifest::new(
        Created::parse("2026-11-10T03:00:00Z").expect("valid created timestamp"),
        Origin::Export,
        components,
    )
    .to_json()
    .expect("valid manifest json");

    let report_lines = format!(
        "progress 10 100\nprogress 50 -\ndone model.gguf {SHA_A}\nlatest 0.2.0\nerror network\n"
    );

    vec![
        b"".to_vec(),
        b"{}".to_vec(),
        manifest_json.into_bytes(),
        report_lines.into_bytes(),
    ]
}

/// Core AI の tar の見本の行の中身（最初だけ 2 バイト、ほかは 1 バイト）と、その sha256
const CORE_AI_FILES: [&str; 3] = ["embedding.fp16.bin", "golden.json", "model.aimodelc/main"];
/// 埋め込みの表の見本（2 バイト）の sha256
const SHA_OF_AA: &str = "961b6dd3ede3cb8ecbaacbd68de040cd78eb2ed5889130cceb4c49268ea4d506";
const SHA_OF_A: &str = "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb";

fn core_ai_manifest(arch: &str) -> String {
    let files: Vec<String> = CORE_AI_FILES
        .iter()
        .enumerate()
        .map(|(i, path)| {
            format!(
                r#"{{"name":"files/{:04}","path":"{path}","size":{},"sha256":"{}"}}"#,
                i + 1,
                if i == 0 { 2 } else { 1 },
                if i == 0 { SHA_OF_AA } else { SHA_OF_A }
            )
        })
        .collect();
    format!(
        r#"{{"format":"ikari-reranker-coreai{}","id":"{PRODUCT_RERANKER_ID}","arch":"{arch}","min_macos":"27.0","table":{{"rows":1,"cols":1,"dtype":"fp16-le"}},"files":[{}]}}"#,
        "-manifest/1",
        files.join(",")
    )
}

/// 見本の表の行
fn core_ai_package_for(sha256: &'static str, size: u64) -> CoreAiPackage {
    CoreAiPackage {
        arch: "h16g",
        source: ModelSource::Tar {
            url: "https://example.com/x",
            host: "example.com",
            sha256: SHA_OF_A,
            size: 1,
        },
        manifest: ManifestPin { sha256, size },
        table: EmbeddingTable {
            path: core_ai::TABLE_FILE,
            rows: 1,
            dim: 1,
        },
    }
}

fn core_ai_seeds() -> Vec<Vec<u8>> {
    let manifest = core_ai_manifest("h16g");
    let mut writer = ustar::Writer::new(Vec::new());
    writer
        .append_bytes(core_ai::MANIFEST_NAME, manifest.as_bytes())
        .expect("seed tar");
    for (i, body) in [&b"aa"[..], b"a", b"a"].iter().enumerate() {
        writer
            .append_bytes(&format!("files/{:04}", i + 1), body)
            .expect("seed tar");
    }
    let tar = writer.finish().expect("seed tar");
    vec![b"".to_vec(), manifest.into_bytes(), tar]
}

fn ipc_seeds() -> Vec<Vec<u8>> {
    vec![
        b"".to_vec(),
        b"\x00\x00\x00\x00".to_vec(),
        b"\x09\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00".to_vec(),
        b"\x00\x00\x00\x04\x08\x01\x10\x02".to_vec(),
        LmRequest::Cancel { id: 1 }.encode(),
        LmReply::Scores {
            id: 1,
            nll: vec![1.0, 2.5],
        }
        .encode(),
    ]
}

fn input_tables_seeds() -> Vec<Vec<u8>> {
    vec![
        b"".to_vec(),
        "ka\tか\nshi\tし\n".as_bytes().to_vec(),
        "とうきょうとちよだく\t東京都千代田区\t1000001\tf\n"
            .as_bytes()
            .to_vec(),
        "s\tinu\t🐶\n".as_bytes().to_vec(),
        "やじるし\t→\t1\n".as_bytes().to_vec(),
    ]
}

/// バイト列を UTF-8 として解釈し、有効ならそのまま、無効なら lossy 変換して 1 回渡す。
fn with_text(data: &[u8], mut f: impl FnMut(&str)) {
    if let Ok(s) = std::str::from_utf8(data) {
        f(s);
    } else {
        let lossy = String::from_utf8_lossy(data);
        f(&lossy);
    }
}

pub fn fuzz_settings(data: &[u8]) {
    with_text(data, |text| {
        let _ = validate_settings(text);
        let _ = parse_bundle_id_list(text);
        let _ = KeyChord::parse(text);
        for line in text.lines().take(16) {
            let _ = KeyChord::parse(line);
        }
    });
}

pub fn fuzz_user_data(data: &[u8]) {
    with_text(data, |text| {
        let _ = UserDictionary::parse(text);
        let _ = UserDictionary::parse_mozc(text);
        let _ = LearningStore::validate_text(text);
        let _ = Profile::parse_settings(text);
        let _ = IngestSources::parse(text);
        let _ = IngestPaths::parse(text);
        let _ = VocabularyPack::parse(text);
        let _ = validate_export(text);
        let _ = check_export(text, None);
    });
}

pub fn fuzz_dict_format(data: &[u8]) {
    let _ = parse_dict_layout(data);
    let _ = parse_grammar_layout(data);
    let _ = parse_vectors_layout(data);
}

pub fn fuzz_resource(data: &[u8]) {
    with_text(data, |text| {
        let _ = Manifest::from_json(text);
        for line in text.lines().take(32) {
            let _ = fetch_report::parse_line(line);
        }
    });
}

/// 檻役が照らす前に解釈するのは tar の見出しだけ、manifest は表の sha256 と合ったあとだけ。ここでは、入力の manifest を
/// 表の値とみなして、その先の検査と展開（書き先は捨てる）まで流す
pub fn fuzz_core_ai(data: &[u8]) {
    let _ = parse_core_ai(data);
    let _ = unpack_core_ai(data);
    // 見本の表のまま（manifest の照合で断るまで）
    if let Some(spec) = model_by_id(PRODUCT_RERANKER_ID) {
        let package = core_ai_package_for(SHA_OF_A, 1);
        let sink = |_: &str| Ok(std::io::sink());
        let _ = core_ai::unpack_with(&mut &data[..], spec, &package, sink);
    }
}

fn parse_core_ai(manifest: &[u8]) -> Option<usize> {
    let spec = model_by_id(PRODUCT_RERANKER_ID)?;
    core_ai::parse_manifest(manifest, spec, &core_ai_package_for(SHA_OF_A, 1))
        .ok()
        .map(|files| files.len())
}

fn unpack_core_ai(data: &[u8]) -> Option<usize> {
    const HEADER: usize = 512;
    let spec = model_by_id(PRODUCT_RERANKER_ID)?;
    let size = ustar::first_entry_size(&mut &data[..], core_ai::MANIFEST_NAME).ok()?;
    let end = HEADER.checked_add(usize::try_from(size).ok()?)?;
    let manifest = data.get(HEADER..end)?;
    // 表の値は `'static` なので、読める manifest のときだけ残す（読めなければ、この先は同じ誤りになるだけ）
    parse_core_ai(manifest)?;
    let sha256: &'static str = sha256_reader(manifest).ok()?.leak();
    let package = core_ai_package_for(sha256, size);
    core_ai::unpack_with(&mut &data[..], spec, &package, |_| Ok(std::io::sink()))
        .ok()
        .map(|files| files.len())
}

pub fn fuzz_ipc(data: &[u8]) {
    let mut cursor = Cursor::new(data);
    let _ = read_frame_limited(&mut cursor, 64 * 1024);

    let _ = decode_body(data);

    let mut decoder = FrameDecoder::new();
    let _ = decoder.feed(data);

    // 細切れの到着（枠の境界をまたぐ分割）も試す
    if data.len() > 1 {
        let mid = data.len() / 2;
        let mut split_decoder = FrameDecoder::new();
        let _ = split_decoder.feed(&data[..mid]);
        let _ = split_decoder.feed(&data[mid..]);
    }

    let _ = LmRequest::decode(data);
    let _ = LmReply::decode(data);
}

pub fn fuzz_input_tables(data: &[u8]) {
    with_text(data, |text| {
        let _ = RomajiTable::parse(text);
        let _ = PostalTable::from_tsv_str(text);
        let _ = EmojiTable::from_tsv(text);
        let _ = SymbolRewriter::from_tsv(text);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf8_seeds(seeds: &[Vec<u8>]) -> Vec<&str> {
        seeds
            .iter()
            .filter_map(|s| std::str::from_utf8(s).ok())
            .collect()
    }

    /// 各ターゲットのシードが最低 1 つは実パーサの入口を通過（`Ok` / `Some`）することを保証する。
    #[test]
    fn seeds_reach_deep_parser_logic() {
        let s = settings_seeds();
        let s_str = utf8_seeds(&s);
        assert!(
            s_str
                .iter()
                .any(|t| !t.is_empty() && validate_settings(t).is_ok_and(|v| v.issues.is_empty()))
        );
        assert!(s_str.iter().any(|t| KeyChord::parse(t).is_some()));

        let u = user_data_seeds();
        let u_str = utf8_seeds(&u);
        assert!(u_str.iter().any(|t| UserDictionary::parse(t).is_ok()));
        assert!(
            u_str
                .iter()
                .any(|t| LearningStore::validate_text(t).is_ok())
        );
        assert!(u_str.iter().any(|t| Profile::parse_settings(t).is_ok()));
        assert!(u_str.iter().any(|t| IngestSources::parse(t).is_ok()));
        assert!(u_str.iter().any(|t| IngestPaths::parse(t).is_ok()));
        assert!(u_str.iter().any(|t| VocabularyPack::parse(t).is_ok()));
        assert!(u_str.iter().any(|t| validate_export(t).is_ok()));

        let d = dict_format_seeds();
        assert!(d.iter().any(|b| parse_dict_layout(b).is_ok()));
        assert!(d.iter().any(|b| parse_grammar_layout(b).is_ok()));
        assert!(d.iter().any(|b| parse_vectors_layout(b).is_ok()));

        let r = resource_seeds();
        let r_str = utf8_seeds(&r);
        assert!(r_str.iter().any(|t| Manifest::from_json(t).is_ok()));
        assert!(
            r_str
                .iter()
                .flat_map(|t| t.lines())
                .any(|line| fetch_report::parse_line(line).is_some())
        );

        let c = core_ai_seeds();
        assert_eq!(unpack_core_ai(&c[2]), Some(3));
        assert_eq!(parse_core_ai(&c[1]), Some(3));

        let i = ipc_seeds();
        assert!(i.iter().any(|b| LmRequest::decode(b).is_ok()));
        assert!(i.iter().any(|b| LmReply::decode(b).is_ok()));

        let t = input_tables_seeds();
        let t_str = utf8_seeds(&t);
        assert!(t_str.iter().any(|x| RomajiTable::parse(x).is_ok()));
        assert!(
            t_str
                .iter()
                .any(|x| !x.is_empty() && PostalTable::from_tsv_str(x).is_ok())
        );
        assert!(
            t_str
                .iter()
                .any(|x| EmojiTable::from_tsv(x).is_ok_and(|tbl| !tbl.shortcodes().is_empty()))
        );
        assert!(
            t_str
                .iter()
                .any(|x| !x.is_empty() && SymbolRewriter::from_tsv(x).is_ok())
        );
    }
}
