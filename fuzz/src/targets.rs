//! 利用者が書ける場所の入力を読むパーサ群の fuzz ターゲット（docs/security-design.md §5.2、#673）。
//!
//! どの関数も任意のバイト列に対して panic・無制限のメモリ確保・無限ループを起こさないことが契約。
//! 戻り値の `Err` は正常な拒否として無視する。

use std::io::Cursor;

use ikari_core::emoji::EmojiTable;
use ikari_core::postal::PostalTable;
use ikari_core::rewriter::SymbolRewriter;
use ikari_core::user::{
    IngestSources, LearningStore, Profile, UserDictionary, VocabularyPack, check_export,
    validate_export,
};
use ikari_dict_format::{parse_dict_layout, parse_grammar_layout, parse_vectors_layout};
use ikari_input::RomajiTable;
use ikari_lm::host::proto::{Reply as LmReply, Request as LmRequest};
use ikari_pipe::frame::read_frame_limited;
use ikari_resource::Manifest;
use ikari_resource::fetch_report;
use ikari_shell_core::bridge::frame_codec::{FrameDecoder, decode_body};
use ikari_shell_core::settings::{KeyChord, parse_bundle_id_list, validate as validate_settings};

/// 1 つの fuzz ターゲット定義。
pub struct Target {
    pub name: &'static str,
    pub summary: &'static str,
    pub seeds: &'static [&'static [u8]],
    pub run: fn(&[u8]),
}

/// 登録済みの全ターゲット。
pub const TARGETS: &[Target] = &[
    Target {
        name: "settings",
        summary: "settings.tsv / bundle id list / KeyChord",
        seeds: &[
            b"",
            b"paging.size\t5\npaging.wrap\ttrue\n# comment\n",
            b"\xef\xbb\xbfengine.lm\toff\r\napp.direct_input_apps\tcom.example.a, com.example.b\r\n",
            b"ctrl+shift+k",
            b"\t\t\t\n\0\xff",
        ],
        run: fuzz_settings,
    },
    Target {
        name: "user-data",
        summary: "UserDictionary / LearningStore / Profile / IngestSources / VocabularyPack / export",
        seeds: &[
            b"",
            b"# ikari-user-dict schema=1\n\xe3\x81\x8b\xe3\x81\xaa\t\xe4\xbb\xae\xe5\x90\x8d\t\xe5\x90\x8d\xe8\xa9\x9e\n",
            b"# ikari-export schema=1\n[profile]\n[user_dict]\n[learning]\n[ingest_sources]\n",
            b"# ikari-learning schema=1\n",
            b"# ikari-profile schema=1\n",
            b"# ikari-vocab-pack schema=1\n",
        ],
        run: fuzz_user_data,
    },
    Target {
        name: "dict-format",
        summary: "system.dict / grammar.bin / vectors.bin のバイナリヘッダとセクション検査",
        seeds: &[
            b"",
            b"IKRD\x01\x00\x00\x00",
            b"IKRG\x01\x00\x00\x00",
            b"IKRV\x01\x00\x00\x00",
            &[0u8; 128],
            &[0xffu8; 128],
        ],
        run: fuzz_dict_format,
    },
    Target {
        name: "resource",
        summary: "Manifest::from_json / fetch_report::parse_line",
        seeds: &[
            b"",
            b"{}",
            b"{\"schema\":1,\"components\":{}}",
            b"{\"schema\":1,\"components\":{\"dict\":{\"kind\":\"dict\",\"file\":\"system.dict\",\"sha256\":\"0000\"}}}",
            b"progress\t10\t100",
            b"done\t0123456789abcdef",
        ],
        run: fuzz_resource,
    },
    Target {
        name: "ipc",
        summary: "pipe frame / bridge FrameDecoder & decode_body / LM host proto",
        seeds: &[
            b"",
            b"\x00\x00\x00\x00",
            b"\x09\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x00",
            b"\x00\x00\x00\x04\x08\x01\x10\x02",
            b"\x01\x00\x00\x00\x00\x00\x00\x00\x00",
            b"\x02\x00\x00\x00\x00\x00\x00\x00\x00",
        ],
        run: fuzz_ipc,
    },
    Target {
        name: "input-tables",
        summary: "RomajiTable / PostalTable / EmojiTable / SymbolRewriter",
        seeds: &[
            b"",
            b"ka\t\xe3\x81\x8b\nshi\t\xe3\x81\x97\n",
            b"1000001\t\xe6\x9d\xb1\xe4\xba\xac\xe9\x83\xbd\xe5\x8d\x83\xe4\xbb\xa3\xe7\x94\xb0\xe5\x8c\xba\n",
            b"\xe3\x81\x84\xe3\x81\xac\t\xf0\x9f\x90\xb6\n",
            b"->\t\xe2\x86\x92\n",
        ],
        run: fuzz_input_tables,
    },
];

pub fn find_target(name: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|t| t.name == name)
}

/// バイト列を UTF-8 として解釈し、そのまま（有効な場合）と lossy 変換の両方でコールバックへ渡す。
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
