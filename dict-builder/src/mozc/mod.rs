//! Mozc の辞書（dictionary_oss）から grammar.bin / system.dict を作る（`DictSource::Mozc`）。
//!
//! 流れ: id.def -> 連接表と文頭のペナルティ（`boundary`）-> dictionary00〜09.txt（行フィルタ）-> 品詞表（左右 ID の組ごと）-> エンコード -> 書き出し。
//! Sudachi 用の判断（ポリシー、連接表の補正など）はここからは呼ばない。コストは、数字の表記の優先（`numeral`）のほかは
//! Mozc の値のまま使い、表記の方針（`policy/mozc.tsv`）は `ime_penalty` に入れる。
//! 町名・住所の連なり・外来語を足すときは、`extra` が作った lex.csv を `BuildOptions` の `notcore_lex` と `chain_lex` で受ける。
//! 活用規則は、利用者の語（ユーザー辞書）のために `user_conj` が作る。

use std::fmt;
use std::path::Path;

use ikari_dict_format::{
    DICT_KIND_SYSTEM, DictEntryInput, DictSpec, FORMAT_VERSION, GRAMMAR_FILE_NAME, GrammarSpec,
    PosScheme, SYSTEM_DICT_FILE_NAME, encode_dict, encode_grammar, parse_grammar_layout,
};

use crate::{
    BOS_EOS_ID, BuildConfig, BuildError, BuildOptions, BuildReport, ConjStats, PolicyStats,
    write_atomically,
};

mod boundary;
mod compound;
mod conj;
mod extra;
mod id_def;
mod lemma;
mod lex;
mod matrix;
mod numeral;
mod policy;
mod postable;
mod unread;
mod user_conj;

use extra::ExtraKind;

pub use extra::{
    DEFAULT_CHAIN_COST, DEFAULT_MUNICIPALITY_CHAIN_COST, DEFAULT_TOWN_COST, DEFAULT_WEBWORDS_COST,
    ExtraConfig, ExtraReport, build_extra_lex, write_mozc_known_lex,
};
pub use lex::{
    MozcRow, SKIP_DECORATION, SKIP_DIGIT_READING, SKIP_HYPHEN, SKIP_KANA_EDIT, SKIP_KANJI_ADDED,
};

const ID_DEF_FILE: &str = "id.def";
const CONNECTION_FILE: &str = "connection_single_column.txt";
/// 未知語に使う品詞の既定（id.def の名前）。Mozc の id.def に未知語専用の ID は無いので、Sudachi 版の
/// `名詞,普通名詞,一般` にあたる、語彙の無い一般名詞にする
pub const DEFAULT_UNK_POS: &str = "名詞,一般,*,*,*,*,*";

/// Mozc の辞書を作る。`BuildConfig` の `lex` と `matrix` は使わず、`BuildOptions::mozc_raw` のディレクトリを読む。
/// `notcore_lex` と `chain_lex` は、`build_extra_lex` で作ったもの（左右 ID が Mozc のもの）だけを受ける。
pub(crate) fn build(cfg: &BuildConfig, opts: &BuildOptions) -> Result<BuildReport, BuildError> {
    let Some(raw) = &opts.mozc_raw else {
        return Err(BuildError::Config(
            "the Mozc source needs the directory of the raw dictionary (--mozc-raw)".into(),
        ));
    };
    if !cfg.lex.is_empty() {
        return Err(BuildError::Config(
            "--lex is for the Sudachi source; the Mozc source reads --mozc-raw".into(),
        ));
    }
    if cfg.label.contains(['\n', '\r']) {
        return Err(BuildError::Config("label must be a single line".into()));
    }

    let ids = id_def::IdTable::read(&raw.join(ID_DEF_FILE))?;
    let mut matrix = matrix::read_connection(&raw.join(CONNECTION_FILE), ids.len())?;
    boundary::PrefixRules::builtin()?.apply(&ids, &mut matrix)?;
    let classes = id_classes(&ids)?;
    let mut lexicon = lex::read_dictionaries(raw, &classes)?;
    numeral::prefer_kanji(&mut lexicon.rows, &ids);
    let pos_table = postable::PosTable::new(&ids, &lexicon.rows, &user_conj::aliases(&ids))?;
    // 品詞表（利用者の語のコストの統計を含む）を作ったあとで足す。grammar.bin は足さないときと同じになる
    let extra_files: Vec<(ExtraKind, &Path)> = [
        (ExtraKind::Word, &opts.notcore_lex),
        (ExtraKind::Chain, &opts.chain_lex),
    ]
    .into_iter()
    .flat_map(|(kind, paths)| paths.iter().map(move |path| (kind, path.as_path())))
    .collect();
    let extra_entries = if extra_files.is_empty() {
        0
    } else {
        extra::add_rows(&mut lexicon, &ids, &classes, &extra_files)?
    };
    let conj_rules = user_conj::rules(&pos_table)?;

    let unk = pos_table.find(&cfg.unk_pos).ok_or_else(|| {
        BuildError::Config(format!(
            "unknown-word part of speech `{}` not found in {ID_DEF_FILE}",
            cfg.unk_pos
        ))
    })?;
    let grammar_bytes = encode_grammar(&GrammarSpec {
        prev_right_size: matrix.prev_right_size,
        next_left_size: matrix.next_left_size,
        bos_eos_id: BOS_EOS_ID,
        unk_left_id: unk.left_id,
        unk_right_id: unk.right_id,
        unk_pos_id: unk.pos_id,
        unk_cost: cfg.unk_cost,
        pos_scheme: PosScheme::IpaDic,
        matrix: &matrix.costs,
        pos: &pos_table.records(),
        conj: &conj_rules
            .iter()
            .map(user_conj::Rule::record)
            .collect::<Vec<_>>(),
    })?;
    let grammar_id = parse_grammar_layout(&grammar_bytes)?.grammar_id;

    let policy = policy::MozcPolicy::builtin()?;
    let penalties = policy.penalties(&ids, &lexicon.rows, |left_id| {
        matrix.cost(BOS_EOS_ID, left_id)
    });
    drop(matrix);
    let (lemma_table, _) = lemma::derive(&ids, &lexicon.rows);
    let entries = lexicon
        .rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            Ok(DictEntryInput {
                reading: &row.reading,
                surface: &row.surface,
                left_id: row.left_id,
                right_id: row.right_id,
                cost: row.cost,
                pos_id: pos_table.pos_id(row.left_id, row.right_id)?,
                ime_penalty: penalties[i],
                lemma: lemma_table.get(&ids, i, row),
            })
        })
        .collect::<Result<Vec<_>, BuildError>>()?;

    let mut lemmas: Vec<&str> = entries.iter().map(|e| e.lemma).collect();
    lemmas.sort_unstable();
    lemmas.dedup();
    let mut report = BuildReport {
        rows_read: lexicon.rows_read,
        skipped: lexicon.skipped.clone(),
        entries: entries.len(),
        notcore_entries: extra_entries,
        // rows は読みで整列済み
        readings: entries.chunk_by(|a, b| a.reading == b.reading).count(),
        pos_count: pos_table.len(),
        lemma_count: lemmas.len(),
        policy: PolicyStats::default(),
        policy_fingerprint: policy.fingerprint(),
        conj_rules: conj_rules.len(),
        conj_stats: ConjStats::default(),
        connection: None,
        grammar_bytes: grammar_bytes.len() as u64,
        dict_bytes: 0,
    };
    drop(lemmas);
    let dict_bytes = encode_dict(&DictSpec {
        grammar_id,
        kind: DICT_KIND_SYSTEM,
        entries: &entries,
        meta: &make_meta(cfg, &report),
    })?;
    report.dict_bytes = dict_bytes.len() as u64;

    write_atomically(
        &cfg.out_dir,
        &[
            (GRAMMAR_FILE_NAME, &grammar_bytes),
            (SYSTEM_DICT_FILE_NAME, &dict_bytes),
        ],
    )?;
    Ok(report)
}

/// ID ごとの行の分類
fn id_classes(ids: &id_def::IdTable) -> Result<Vec<lex::IdClass>, BuildError> {
    (0..ids.len())
        .map(|id| u16::try_from(id).map(|id| lex::IdClass::of(ids.name(id))))
        .collect::<Result<_, _>>()
        .map_err(|_| BuildError::Config("too many ids".into()))
}

/// `key=value\n` のメタ情報。日時と入力のパスは入れない（出力を決定的にするため）。
fn make_meta(cfg: &BuildConfig, report: &BuildReport) -> String {
    let mut meta = String::new();
    let mut line = |key: &str, value: &dyn fmt::Display| {
        meta.push_str(&format!("{key}={value}\n"));
    };
    line("source", &cfg.label);
    line("builder_version", &env!("CARGO_PKG_VERSION"));
    line("format_version", &FORMAT_VERSION);
    line("unk_pos", &cfg.unk_pos);
    line("unk_cost", &cfg.unk_cost);
    line("rows_read", &report.rows_read);
    line("entries", &report.entries);
    if report.notcore_entries > 0 {
        line("extra_entries", &report.notcore_entries);
    }
    line("readings", &report.readings);
    line("pos_count", &report.pos_count);
    line("lemma_count", &report.lemma_count);
    line("conj_rules", &report.conj_rules);
    line(
        "policy",
        &format_args!("{:016x}", report.policy_fingerprint),
    );
    line(
        "boundary",
        &format_args!(
            "{:016x}@{}%",
            boundary::fingerprint(),
            boundary::STRENGTH_PERCENT
        ),
    );
    for (reason, count) in &report.skipped {
        line(&format!("skipped.{reason}"), count);
    }
    meta
}
