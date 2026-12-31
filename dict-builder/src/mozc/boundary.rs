//! 文頭に来る助詞・助動詞のペナルティ（Mozc の `boundary.def`）。
//!
//! Mozc は連接表とは別に、入力の先頭の語に左 ID ごとの PREFIX の値を、末尾の語に右 ID ごとの SUFFIX の値を足す
//! （`ImmutableConverter::ApplyPrefixSuffixPenalty`）。連接表だけでは文頭の助詞が安すぎ、にじゅうよっか が に十四日 になる。
//! 足す先は入力の先頭だけなので、連接表の BOS の行に足せば同じ計算になる。尺度は Mozc のコストそのもの。
//! 左に確定した語があるときは、その語からの連接を使うので、この値は効かない（Mozc はそのときも足す）。
//!
//! Mozc の値を全部は使わない（掃引は `docs/mozc-trial-sweeps.md`「文頭のペナルティ」）。
//! - 使うのは [`TARGETS`] の PREFIX だけ。内容語や接尾の PREFIX と SUFFIX は、左文脈なしの短い入力で 1 位が落ちる。
//! - 係助詞は除く。左文脈の取れない所で、はと（鳩でなく仮名）などが落ちる。
//! - 強さは [`STRENGTH_PERCENT`]。そのままだと、左文脈の取れない所で に本社、へ のような助詞で始まる入力が大きく落ちる。
//!
//! ファイルは配布の `dictionary_oss` の外（`src/data/rules/`）にあるので、辞書と同じコミットのものを `third_party/mozc/` に
//! そのまま置く。規則の読み方は `src/converter/gen_boundary_data.py` と同じで、上から見て最初に当たった行の値を使う。

use ikari_dict_format::Fnv1a64;
use regex::Regex;

use super::id_def::IdTable;
use crate::matrix::Matrix;
use crate::{BOS_EOS_ID, BuildError};

const BOUNDARY_DEF: &str = include_str!("../../third_party/mozc/boundary.def");
const PREFIX: &str = "PREFIX";
const SUFFIX: &str = "SUFFIX";

/// ペナルティを足す品詞（品詞名の先頭）と、そこから除く品詞
const TARGETS: [&str; 2] = ["助詞,", "助動詞,"];
const EXCLUDED: &str = "助詞,係助詞,";
/// `boundary.def` の値に掛ける強さ（%）。62 より弱いと に十五日 が残り、75 からは AJIMEE（にてんこうし）が落ちる
pub const STRENGTH_PERCENT: i32 = 70;

/// 1 行の規則
struct Rule {
    pattern: Regex,
    penalty: u16,
}

/// 先頭の規則（ファイルの並び）
pub struct PrefixRules(Vec<Rule>);

impl PrefixRules {
    /// 同梱の規則
    pub fn builtin() -> Result<Self, BuildError> {
        Self::parse(BOUNDARY_DEF).map_err(|m| BuildError::Config(format!("boundary.def: {m}")))
    }

    /// 空白区切りの `PREFIX|SUFFIX 品詞の型 値`。`#` で始まる行と空行は無視する。
    fn parse(text: &str) -> Result<Self, String> {
        let mut prefix = Vec::new();
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let error = |message: String| format!("line {}: {message}", i + 1);
            let cols: Vec<&str> = line.split_whitespace().collect();
            let [label, pattern, penalty] = cols.as_slice() else {
                return Err(error("expected `label pattern penalty`".into()));
            };
            let rule = Rule {
                pattern: compile(pattern).map_err(|e| error(e.to_string()))?,
                penalty: penalty
                    .parse()
                    .map_err(|_| error(format!("bad penalty `{penalty}`")))?,
            };
            match *label {
                PREFIX => prefix.push(rule),
                SUFFIX => {}
                _ => return Err(error(format!("unknown label `{label}`"))),
            }
        }
        Ok(Self(prefix))
    }

    /// 最初に当たった規則の値。どれにも当たらなければ 0
    fn upstream_penalty(&self, pos: &str) -> u16 {
        self.0
            .iter()
            .find(|rule| rule.pattern.is_match(pos))
            .map_or(0, |rule| rule.penalty)
    }

    /// 文頭の語の左 ID の品詞 `pos` に足す値
    fn penalty(&self, pos: &str) -> i32 {
        if !TARGETS.iter().any(|target| pos.starts_with(target)) || pos.starts_with(EXCLUDED) {
            return 0;
        }
        i32::from(self.upstream_penalty(pos)) * STRENGTH_PERCENT / 100
    }

    /// 連接表の BOS の行に足す
    pub fn apply(&self, ids: &IdTable, matrix: &mut Matrix) -> Result<(), BuildError> {
        for id in 0..ids.len() {
            let id = u16::try_from(id).map_err(|_| BuildError::Config("too many ids".into()))?;
            let pos = ids.name(id);
            let cost = i32::from(matrix.cost(BOS_EOS_ID, id)) + self.penalty(pos);
            let cost = i16::try_from(cost).map_err(|_| {
                BuildError::Config(format!("the boundary cost of `{pos}` does not fit in i16"))
            })?;
            matrix.set_cost(BOS_EOS_ID, id, cost);
        }
        Ok(())
    }
}

/// 規則のファイルのハッシュ（メタ情報の `boundary=`）
pub fn fingerprint() -> u64 {
    let mut h = Fnv1a64::new();
    h.update(BOUNDARY_DEF.replace("\r\n", "\n").as_bytes());
    h.finish()
}

/// 品詞の型を正規表現にする。先頭から比べ、`*` は 1 列。`,` で終わらない型は、列の切れ目まで一致させる
fn compile(pattern: &str) -> Result<Regex, regex::Error> {
    let end = if pattern.ends_with(',') {
        ""
    } else {
        "(?:,|$)"
    };
    Regex::new(&format!("^{}{end}", pattern.replace('*', "[^,]+")))
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    /// 上流（google/mozc の 83e3c2bc、`src/data/rules/boundary.def`）の sha256
    const UPSTREAM_SHA256: &str =
        "756608fa8359c9a8c0af5661522412db860939f32833a4cb75ff63219d8dbd14";

    #[test]
    fn the_bundled_file_is_the_upstream_file() {
        let hash = Sha256::digest(BOUNDARY_DEF.replace("\r\n", "\n").as_bytes());
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, UPSTREAM_SHA256);
    }

    /// 上流の値は `gen_boundary_data.py` を同じファイルに流した結果
    #[test]
    fn bundled_rules_match_the_upstream_generator_and_are_scaled() {
        let rules = PrefixRules::builtin().unwrap();
        for (pos, upstream, applied) in [
            ("助詞,格助詞,一般,*,*,*,に", 3000, 2100),
            ("助詞,格助詞,引用,*,*,*,と", 2000, 1400),
            // 係助詞と、助詞・助動詞でない品詞には足さない
            ("助詞,係助詞,*,*,*,*,も", 2500, 0),
            ("名詞,数,漢数字,*,*,*,*", 150, 0),
            ("動詞,自立,*,*,一段,基本形,*", 100, 0),
            ("名詞,一般,*,*,*,*,*", 0, 0),
            ("BOS/EOS,*,*,*,*,*,*", 0, 0),
        ] {
            assert_eq!(rules.upstream_penalty(pos), upstream, "{pos}");
            assert_eq!(rules.penalty(pos), applied, "{pos}");
        }
    }

    #[test]
    fn the_first_matching_rule_wins_and_patterns_end_at_a_column() {
        let rules = PrefixRules::parse(
            "# c\n\nPREFIX 名詞,接尾 1\nPREFIX\t名詞,(数|一般), 2\nPREFIX 名詞,*,*,x 3\nPREFIX 名詞, 4\n\
             SUFFIX 動詞, 5\n",
        )
        .unwrap();
        for (pos, expected) in [
            ("名詞,接尾,一般,*", 1),
            // 列の途中では切れない
            ("名詞,接尾可能,一般,*", 4),
            ("名詞,数,漢数字", 2),
            ("名詞,代名詞,一般,x", 3),
            ("動詞,名詞,接尾", 0),
        ] {
            assert_eq!(rules.upstream_penalty(pos), expected, "{pos}");
        }
    }

    #[test]
    fn malformed_rules_are_errors() {
        for bad in [
            "PREFIX 名詞",
            "MIDDLE 名詞 1",
            "PREFIX 名詞 -1",
            "PREFIX 名詞 70000",
            "PREFIX (名詞 1",
        ] {
            assert!(PrefixRules::parse(bad).is_err(), "{bad}");
        }
    }

    fn table() -> IdTable {
        IdTable::from_names(vec![
            "BOS/EOS,*,*,*,*,*,*".into(),
            "助詞,格助詞,一般,*,*,*,に".into(),
            "名詞,一般,*,*,*,*,*".into(),
        ])
    }

    fn matrix(costs: Vec<i16>) -> Matrix {
        Matrix {
            prev_right_size: 3,
            next_left_size: 3,
            costs,
        }
    }

    #[test]
    fn only_the_start_of_the_input_changes() {
        let mut m = matrix(vec![7; 9]);
        let rules = PrefixRules::parse("PREFIX 助詞, 100\nPREFIX 名詞, 100").unwrap();
        rules.apply(&table(), &mut m).unwrap();
        for prev in 0..3 {
            for next in 0..3 {
                let expected = if (prev, next) == (BOS_EOS_ID, 1) {
                    77
                } else {
                    7
                };
                assert_eq!(m.cost(prev, next), expected, "{prev} -> {next}");
            }
        }
    }

    #[test]
    fn costs_that_do_not_fit_are_errors() {
        let rules = PrefixRules::parse("PREFIX 助詞, 100").unwrap();
        let mut full = matrix(vec![i16::MAX; 9]);
        assert!(rules.apply(&table(), &mut full).is_err());
    }
}
