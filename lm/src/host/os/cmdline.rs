//! Windows の子のコマンドライン（UTF-16）を作る。OS に依存しないので、Mac でもテストする。
//!
//! 規則（ADR 0067 §4.3）: 実行ファイルのパスも引数も、すべて引用符で囲む。引数の中の `"` と、その前の `\` は、
//! Microsoft の C 実行時ライブラリ（`CommandLineToArgvW` と同じ）の読み方で元に戻る形にする。

use std::ffi::OsString;
use std::io;

const QUOTE: u16 = b'"' as u16;
const BACKSLASH: u16 = b'\\' as u16;
const SPACE: u16 = b' ' as u16;
const NUL: u16 = 0;

/// 開発用の口の環境変数の名前の先頭（`IKARI_LM_GPU`、偽の子の記録の場所など）。開発用のビルドだけ、子に渡す
#[cfg(feature = "dev-knobs")]
const DEV_ENV_PREFIX: &str = "IKARI_";
/// 暗黙のレイヤを全部切る設定（子に必ず渡す）
const IMPLICIT_LAYERS_OFF: (&str, &str) = ("VK_LOADER_LAYERS_DISABLE", "~implicit~");

/// 子（LM の子）に渡す環境。一覧は `ikari_sandbox::environment`。
pub(super) fn child_environment(
    parent: impl IntoIterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    #[cfg(feature = "dev-knobs")]
    let also = |name: &str| name.starts_with(DEV_ENV_PREFIX);
    #[cfg(not(feature = "dev-knobs"))]
    let also = |_: &str| false;
    ikari_sandbox::environment::child_environment(parent, also, IMPLICIT_LAYERS_OFF)
}

/// `program` と `args`（どちらも NUL を含まない UTF-16）から、終端の NUL つきのコマンドラインを作る。
/// 実行ファイルのパスに `"` があれば失敗にする（Windows のパスには使えない文字。先頭の語は `\"` で戻せない）
pub(super) fn command_line(program: &[u16], args: &[Vec<u16>]) -> io::Result<Vec<u16>> {
    if program.contains(&QUOTE) {
        return Err(invalid("program path has a quote"));
    }
    if program.contains(&NUL) || args.iter().any(|a| a.contains(&NUL)) {
        return Err(invalid("nul in command line"));
    }
    let mut out = Vec::with_capacity(program.len() + 2);
    out.push(QUOTE);
    out.extend_from_slice(program);
    out.push(QUOTE);
    for arg in args {
        out.push(SPACE);
        push_quoted(&mut out, arg);
    }
    out.push(NUL);
    Ok(out)
}

/// 引数 1 つを引用符で囲んで足す。`"` の直前の `\` の並びと、閉じの `"` の直前の `\` の並びは 2 倍にする
fn push_quoted(out: &mut Vec<u16>, arg: &[u16]) {
    out.push(QUOTE);
    let mut backslashes = 0usize;
    for &c in arg {
        if c == BACKSLASH {
            backslashes += 1;
            continue;
        }
        let repeat = if c == QUOTE {
            backslashes * 2 + 1
        } else {
            backslashes
        };
        out.extend(std::iter::repeat_n(BACKSLASH, repeat));
        out.push(c);
        backslashes = 0;
    }
    out.extend(std::iter::repeat_n(BACKSLASH, backslashes * 2));
    out.push(QUOTE);
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_environment_passes_only_the_listed_names_and_disables_implicit_layers() {
        let os = |s: &str| OsString::from(s);
        let env = child_environment(
            [
                "windir",
                "SystemRoot",
                "Path",
                "VK_ADD_LAYER_PATH",
                "vk_loader_layers_disable",
                "GGML_BACKEND_PATH",
                "llama_x",
                "LOCALAPPDATA",
                "LOCALAPPDATA2",
                "OTHER",
            ]
            .map(|name| (os(name), os("x"))),
        );
        let expected = [
            ("LOCALAPPDATA", "x"),
            ("SystemRoot", "x"),
            ("VK_LOADER_LAYERS_DISABLE", "~implicit~"),
            ("windir", "x"),
        ]
        .map(|(name, value)| (os(name), os(value)));
        assert_eq!(env, expected);
    }

    /// 開発用の口は、開発用のビルドだけが子に渡す
    #[test]
    fn development_variables_pass_only_in_development_builds() {
        let env = child_environment([("IKARI_LM_GPU".into(), "0".into())]);
        let passed = env.iter().any(|(name, _)| name == "IKARI_LM_GPU");
        assert_eq!(passed, cfg!(feature = "dev-knobs"));
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn line(program: &str, args: &[&str]) -> String {
        let args: Vec<Vec<u16>> = args.iter().map(|a| wide(a)).collect();
        let mut out = command_line(&wide(program), &args).unwrap();
        assert_eq!(out.pop(), Some(NUL));
        String::from_utf16(&out).unwrap()
    }

    #[test]
    fn every_word_is_quoted() {
        assert_eq!(
            line(
                r"C:\Program Files\ikari\ikari-lm-host.exe",
                &["--model", r"C:\Users\a b\models\m.gguf", "--gpu", "on"]
            ),
            r#""C:\Program Files\ikari\ikari-lm-host.exe" "--model" "C:\Users\a b\models\m.gguf" "--gpu" "on""#
        );
    }

    #[test]
    fn backslashes_before_quotes_and_the_end_are_doubled() {
        assert_eq!(line("p", &[r"a\"]), r#""p" "a\\""#);
        assert_eq!(line("p", &[r#"a"b"#]), r#""p" "a\"b""#);
        assert_eq!(line("p", &[r#"a\"b"#]), r#""p" "a\\\"b""#);
        assert_eq!(line("p", &[r"a\b"]), r#""p" "a\b""#);
        assert_eq!(line("p", &[""]), r#""p" """#);
    }

    #[test]
    fn quotes_in_the_program_and_nul_anywhere_are_refused() {
        assert!(command_line(&wide(r#"C:\a"b.exe"#), &[]).is_err());
        assert!(command_line(&wide("p\0"), &[]).is_err());
        assert!(command_line(&wide("p"), &[wide("a\0b")]).is_err());
    }
}
