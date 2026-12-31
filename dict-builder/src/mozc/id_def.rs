//! Mozc の id.def（`ID<空白>品詞`。ID は 0 からの連番）を読む。左右の ID は同じ表を使う。

use std::collections::HashSet;
use std::path::Path;

use ikari_dict_format::POS_PAIR_SEPARATOR;

use crate::{BOS_EOS_ID, BuildError, input_error, open_reader, read_line_at};

/// ID 0 の品詞の先頭の列
const BOS_EOS_POS: &str = "BOS/EOS";
const NO_VALUE: &str = "*";
/// 品詞の列の数（品詞1〜4、活用型、活用形、語彙）
const COLUMNS: usize = 7;
const COL_CONJ_FORM: usize = 5;
const COL_LEXEME: usize = 6;

/// id.def の全行。添字が ID
#[derive(Debug)]
pub struct IdTable {
    names: Vec<String>,
}

impl IdTable {
    /// 厳格に読む。品詞表の名前で品詞を見分けるので、名前の重複と、組の名前の区切り（`>`）を含む名前はエラーにする。
    pub fn read(path: &Path) -> Result<Self, BuildError> {
        let mut reader = open_reader(path)?;
        let mut line = String::new();
        let mut names: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut lineno = 1;
        while read_line_at(&mut reader, &mut line, path, lineno)? > 0 {
            let error = |message: String| input_error(path, lineno, message);
            let (id, name) = line
                .split_once(' ')
                .ok_or_else(|| error("expected `<id> <part of speech>`".into()))?;
            if id.parse() != Ok(names.len()) || u16::try_from(names.len()).is_err() {
                return Err(error(format!(
                    "ids must be consecutive from 0: found `{id}`, expected {}",
                    names.len()
                )));
            }
            if columns(name).count() != COLUMNS {
                return Err(error(format!("expected {COLUMNS} columns in `{name}`")));
            }
            if name.contains(POS_PAIR_SEPARATOR) {
                return Err(error(format!(
                    "`{name}` contains `{POS_PAIR_SEPARATOR}`, the separator of left/right pairs"
                )));
            }
            if !seen.insert(name.to_owned()) {
                return Err(error(format!("duplicate part of speech `{name}`")));
            }
            names.push(name.to_owned());
            lineno += 1;
        }
        let bos_eos = names.get(usize::from(BOS_EOS_ID));
        if bos_eos.is_none_or(|name| columns(name).next() != Some(BOS_EOS_POS)) {
            return Err(input_error(
                path,
                1,
                format!("id {BOS_EOS_ID} must be {BOS_EOS_POS}"),
            ));
        }
        Ok(Self { names })
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    /// 範囲外なら空文字列（行を読むときに範囲を確かめているので、実際には起きない）
    pub fn name(&self, id: u16) -> &str {
        self.names.get(usize::from(id)).map_or("", String::as_str)
    }

    /// 品詞名から ID を引く
    pub fn find(&self, name: &str) -> Option<u16> {
        let index = self.names.iter().position(|n| n == name)?;
        u16::try_from(index).ok()
    }

    #[cfg(test)]
    pub fn from_names(names: Vec<String>) -> Self {
        Self { names }
    }

    /// 活用する品詞の語彙（7 列目）。活用しない品詞と、語彙の無い（`*`）品詞は `None`。
    ///
    /// 活用しない品詞の 7 列目は、語とは限らない（`県名`、`何Xか`、`助数詞接続可能` のような分類もある）ので返さない。
    pub fn inflected_lexeme(&self, id: u16) -> Option<&str> {
        let name = self.name(id);
        let inflects = columns(name)
            .nth(COL_CONJ_FORM)
            .is_some_and(|form| form != NO_VALUE);
        columns(name)
            .nth(COL_LEXEME)
            .filter(|lexeme| inflects && *lexeme != NO_VALUE)
    }
}

/// 品詞の列。7 列目にはカンマがありうる（読点の `","`）ので、そこから先は分けない
fn columns(name: &str) -> impl Iterator<Item = &str> {
    name.splitn(COLUMNS, ',')
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOS: &str = "0 BOS/EOS,*,*,*,*,*,*\n";

    fn read(text: &str) -> Result<IdTable, BuildError> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("id.def");
        std::fs::write(&path, text).unwrap();
        IdTable::read(&path)
    }

    #[test]
    fn reads_names_and_lexemes() {
        let ids = read(&format!(
            "{BOS}1 動詞,自立,*,*,カ変・来ル,連用形,来る\n2 動詞,自立,*,*,一段,連用形,*\n\
             3 名詞,固有名詞,地域,一般,*,*,県名\n4 記号,読点,*,*,*,*,\",\"\n"
        ))
        .unwrap();
        assert_eq!(ids.len(), 5);
        assert_eq!(ids.name(4), "記号,読点,*,*,*,*,\",\"");
        assert_eq!(ids.inflected_lexeme(1), Some("来る"));
        assert_eq!(ids.inflected_lexeme(2), None);
        // 活用しない品詞の語彙は、語とは限らない
        assert_eq!(ids.inflected_lexeme(3), None);
        assert_eq!(ids.inflected_lexeme(99), None);
    }

    #[test]
    fn rejects_what_would_make_the_pos_table_ambiguous() {
        let noun = "名詞,一般,*,*,*,*,*";
        for bad in [
            String::new(),
            format!("0 {noun}\n"),
            format!("{BOS}2 {noun}\n"),
            format!("{BOS}1 名詞,一般\n"),
            format!("{BOS}1\n"),
            format!("{BOS}1 {noun}\n2 {noun}\n"),
            format!("{BOS}1 記号,一般,*,*,*,*,>\n"),
        ] {
            assert!(
                matches!(read(&bad), Err(BuildError::Input { .. })),
                "{bad:?}"
            );
        }
    }
}
