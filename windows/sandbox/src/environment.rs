//! 子に渡す環境変数の選び方。OS に依存しない（Mac でもテストする）。
//!
//! 使う側: LM の子（`lm/src/host/os/cmdline.rs`）と候補窓（`windows/engine-host/src/candidate_window.rs`）。
//! 取得の子は、もっと狭い一覧を自分で持つ（`fetch/src/child.rs` の `PASS_ENV`）。

use std::ffi::OsString;

/// 子に渡す環境変数。OS、画面、グラフィックスのドライバが場所を知るのに要るもの。`PATH` は渡さない。
/// 比べるときは大文字にそろえる
const PASS_ENV: &[&str] = &[
    "ALLUSERSPROFILE",
    "APPDATA",
    "COMMONPROGRAMFILES",
    "COMMONPROGRAMFILES(X86)",
    "COMMONPROGRAMW6432",
    "DRIVERDATA",
    "LOCALAPPDATA",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "WINDIR",
];

/// 子に渡す環境。`parent` から `PASS_ENV` のものと、`also`（大文字にそろえた名前を受ける）が選ぶものだけを残し、
/// `fixed`（名前と値）を必ず足す。`also` は `fixed` の名前を選ばないこと。
/// 名前の大文字小文字の順に並べる（OS の環境ブロックの決まり）
pub fn child_environment(
    parent: impl IntoIterator<Item = (OsString, OsString)>,
    also: impl Fn(&str) -> bool,
    fixed: (&str, &str),
) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = parent
        .into_iter()
        .filter(|(name, _)| {
            name.to_str().is_some_and(|name| {
                let upper = name.to_ascii_uppercase();
                PASS_ENV.contains(&upper.as_str()) || also(&upper)
            })
        })
        .collect();
    env.push((fixed.0.into(), fixed.1.into()));
    env.sort_by_key(|(name, _)| name.to_string_lossy().to_ascii_uppercase());
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_names_and_the_fixed_one_remain_in_order() {
        let names = [
            "windir",
            "SystemRoot",
            "Path",
            "DriverData",
            "LOCALAPPDATA2",
            "extra",
            "other",
        ];
        let env = child_environment(
            names.map(|name| (name.into(), "x".into())),
            |name| name == "EXTRA",
            ("Fixed", "1"),
        );
        let expected = [
            ("DriverData", "x"),
            ("extra", "x"),
            ("Fixed", "1"),
            ("SystemRoot", "x"),
            ("windir", "x"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        assert_eq!(env, expected);
    }

    #[test]
    fn the_list_is_upper_case() {
        for name in PASS_ENV {
            assert_eq!(*name, name.to_ascii_uppercase());
        }
    }
}
