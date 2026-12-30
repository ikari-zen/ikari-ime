//! `cargo xtask dict --source mozc`。Mozc の元データから `data/build/dict-mozc/` に辞書を作る。
//!
//! Mozc に無い町名・住所の連なり・外来語を足す（`--no-extra` で足さない）。絵文字と郵便番号の表も同じディレクトリに置く。
//! Sudachi の辞書（`data/build/dict/`）とは入力も出力も別で、互いに触らない。ビルドは短いので、最新かの判定はせず毎回作り直す。

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{
    Args, BUILD_INFO_FORMAT, BUILDER_PACKAGE, OUTPUT_PREFIX, RemoveOnDrop, UNSET_COST, mk, tree_id,
};
use crate::data::consts::LibConsts;
use crate::data::mozc as source;
use crate::data::run::{Failure, cargo, log, repo_root, run as exec};
use crate::data::sha256::sha256_file;

const OUT_DIR: &str = "dict-mozc";
const VECTORS_FILE: &str = "vectors.bin";

/// Mozc で使えない引数が指定されていれば、黙って無視せずエラーにする
fn check_args(args: &Args) -> Result<(), Failure> {
    let unsupported = args.policy.is_some()
        || args.webwords_min_df.is_some()
        || !args.webwords_proper_offset.is_empty()
        || args.total_overrides.is_some()
        || args.mark_list_out.is_some();
    if unsupported {
        return Err(Failure::new(
            "--source mozc では、ポリシー、外来語の df の下限と固有名詞、上書き表、当たった語の一覧の引数は使えません",
        ));
    }
    args.check_webwords_args()
}

/// 足す語彙と表の元データ。ファイルがなければ、Sudachi の辞書と同じく、知らせて飛ばす
struct ExtraInputs {
    /// ABR の町字マスター
    town_csv: Option<PathBuf>,
    /// ABR の町字・郵便番号変換表（町字マスターがあるときだけ使う）
    postal_csv: Option<PathBuf>,
    webwords_list: Option<PathBuf>,
    emoji_json: Option<PathBuf>,
}

impl ExtraInputs {
    fn find(raw: &Path, consts: &LibConsts, args: &Args) -> Result<Self, Failure> {
        let find = |key: &str, fetch: &str| -> Result<Option<PathBuf>, Failure> {
            let path = raw.join(get(consts, key)?);
            if path.is_file() {
                return Ok(Some(path));
            }
            log(&format!(
                "{} がないので飛ばします（scripts/fetch-data.sh --only {fetch} で取得できます）",
                path.display()
            ));
            Ok(None)
        };
        let town_csv = find("ABR_TOWN_CSV", "abr")?;
        let webwords_list = if args.no_extra || args.no_webwords {
            None
        } else {
            find("WEBWORDS_LIST_PATH", "webwords")?
        };
        if args.webwords_cost.is_some() && webwords_list.is_none() {
            return Err(Failure::new(
                "--webwords-cost を指定しましたが、外来語の一覧がありません",
            ));
        }
        let town_cost_given = args.town_cost.is_some()
            || args.chain_cost.is_some()
            || args.chain_municipality_cost.is_some();
        if town_cost_given && town_csv.is_none() {
            return Err(Failure::new(
                "地名のコストを指定しましたが、町字マスターがありません",
            ));
        }
        Ok(Self {
            postal_csv: match town_csv {
                Some(_) => find("ABR_POSTAL_CSV", "postal")?,
                None => None,
            },
            town_csv,
            webwords_list,
            emoji_json: find("EMOJI_DATA_JSON", "emoji")?,
        })
    }

    /// 1 つでも無ければ失敗する（`--require-extra`）。無い入力はすべて挙げる。
    /// `chive` は vectors.bin の元データ。無いと vectors.bin のない辞書になるので、一緒に確かめる
    fn require_all(&self, chive: &Path) -> Result<(), Failure> {
        let chive = chive.is_file().then(|| chive.to_path_buf());
        let missing: Vec<&str> = [
            ("町字マスター", &self.town_csv),
            ("郵便番号の変換表", &self.postal_csv),
            ("外来語の一覧", &self.webwords_list),
            ("絵文字の元データ", &self.emoji_json),
            ("chiVe", &chive),
        ]
        .into_iter()
        .filter(|(_, path)| path.is_none())
        .map(|(name, _)| name)
        .collect();
        if missing.is_empty() {
            return Ok(());
        }
        Err(Failure::new(format!(
            "--require-extra: 元データがありません（{}）。scripts/fetch-data.sh で取得できます",
            missing.join("、")
        )))
    }

    fn files(&self) -> impl Iterator<Item = &PathBuf> {
        [
            &self.town_csv,
            &self.postal_csv,
            &self.webwords_list,
            &self.emoji_json,
        ]
        .into_iter()
        .flatten()
    }

    /// 辞書に足す語彙と、そのコスト（BUILD_INFO の行）
    fn info_lines(&self, args: &Args) -> Vec<String> {
        let value = |v: &Option<String>| v.clone().unwrap_or_else(|| UNSET_COST.to_owned());
        let mut lines = Vec::new();
        if args.no_extra || self.town_csv.is_none() {
            lines.push("town=off".to_owned());
        } else {
            lines.push(format!("town.cost={}", value(&args.town_cost)));
            if args.no_chain {
                lines.push("town.chain=off".to_owned());
            } else {
                lines.push(format!("town.chain-cost={}", value(&args.chain_cost)));
                lines.push(format!(
                    "town.chain-municipality-cost={}",
                    value(&args.chain_municipality_cost)
                ));
            }
        }
        lines.push(match self.webwords_list {
            Some(_) => format!("webwords.cost={}", value(&args.webwords_cost)),
            None => "webwords=off".to_owned(),
        });
        lines
    }

    /// `ikari-dict-builder mozc-extra` の引数。足す語彙も郵便番号の表も作らないなら `None`
    fn extra_args(
        &self,
        args: &Args,
        mozc_raw: &Path,
        extra_dir: &Path,
        postal_out: &Path,
    ) -> Option<Vec<OsString>> {
        let words = !args.no_extra && (self.town_csv.is_some() || self.webwords_list.is_some());
        if !words && self.postal_csv.is_none() {
            return None;
        }
        let mut v: Vec<OsString> = vec!["mozc-extra".into()];
        let mut push = |flag: &str, value: Option<OsString>| {
            if let Some(value) = value {
                v.extend([flag.into(), value]);
            }
        };
        let path = |p: &Option<PathBuf>| p.as_ref().map(OsString::from);
        let cost = |c: &Option<String>| c.as_ref().map(OsString::from);
        push("--mozc-raw", Some(mozc_raw.into()));
        push("--out-dir", Some(extra_dir.into()));
        push("--town-csv", path(&self.town_csv));
        push("--postal-csv", path(&self.postal_csv));
        push(
            "--postal-out",
            self.postal_csv.as_ref().map(|_| postal_out.into()),
        );
        push("--webwords-list", path(&self.webwords_list));
        push("--town-cost", cost(&args.town_cost));
        push("--chain-cost", cost(&args.chain_cost));
        push(
            "--chain-municipality-cost",
            cost(&args.chain_municipality_cost),
        );
        push("--webwords-cost", cost(&args.webwords_cost));
        Some(v)
    }

    /// 辞書のビルドに渡す、足す語彙のファイルの引数
    fn lex_args(
        &self,
        args: &Args,
        consts: &LibConsts,
        extra_dir: &Path,
    ) -> Result<Vec<OsString>, Failure> {
        let mut v: Vec<OsString> = Vec::new();
        let mut push = |flag: &str, name: &str| -> Result<(), Failure> {
            v.extend([flag.into(), extra_dir.join(get(consts, name)?).into()]);
            Ok(())
        };
        if !args.no_extra && self.town_csv.is_some() {
            push("--notcore-lex", "ABR_TOWN_LEX_FILE")?;
            if !args.no_chain {
                push("--chain-lex", "ABR_CHAIN_LEX_FILE")?;
            }
        }
        if self.webwords_list.is_some() {
            push("--notcore-lex", "WEBWORDS_LEX_FILE")?;
        }
        Ok(v)
    }
}

fn get<'a>(consts: &'a LibConsts, name: &str) -> Result<&'a str, Failure> {
    consts.get(name).map_err(|e| Failure::new(e.to_string()))
}

fn builder_args(raw: &Path, out: &Path) -> Vec<OsString> {
    vec![
        "--source".into(),
        "mozc".into(),
        "--mozc-raw".into(),
        raw.into(),
        "--out".into(),
        out.into(),
    ]
}

/// `<key>.<ファイル名>=<大きさ> <sha256>`
fn info_line(key: &str, path: &Path) -> Result<String, Failure> {
    let fail = |e: std::io::Error| Failure::new(format!("{}: {e}", path.display()));
    let size = std::fs::metadata(path).map_err(fail)?.len();
    let sha = sha256_file(path).map_err(|e| Failure::new(format!("{}: {e}", path.display())))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Ok(format!("{key}{name}={size} {sha}\n"))
}

/// builder をビルドして、できた実行ファイルの場所を返す。
///
/// 出力先は `CARGO_TARGET_DIR` や cargo の設定で変わるので、場所を決め打ちせず cargo の報告から取る
/// （決め打ちだと、`target/` に残った古い builder で辞書を作るおそれがある）。
fn build_builder(root: &Path) -> Result<PathBuf, Failure> {
    let output = cargo(root)
        .args(["build", "--release", "--locked", "-p", BUILDER_PACKAGE])
        .arg("--message-format=json-render-diagnostics")
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| Failure::new(format!("cargo を起動できません: {e}")))?;
    if !output.status.success() {
        return Err(Failure {
            code: output.status.code().unwrap_or(1),
            message: format!("{BUILDER_PACKAGE} のビルドが失敗しました"),
        });
    }
    built_executable(&String::from_utf8_lossy(&output.stdout), BUILDER_PACKAGE).ok_or_else(|| {
        Failure::new(format!(
            "cargo の出力に {BUILDER_PACKAGE} の実行ファイルの場所がありません"
        ))
    })
}

/// `cargo build --message-format=json` の出力（1 行に 1 件の JSON）から、実行ファイル `name` の場所を取る
fn built_executable(messages: &str, name: &str) -> Option<PathBuf> {
    messages
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == name)
        .find_map(|m| m["executable"].as_str().map(PathBuf::from))
}

pub(super) fn run(args: &Args) -> Result<(), Failure> {
    check_args(args)?;
    let root = repo_root();
    let consts = LibConsts::load(&root).map_err(|e| Failure::new(e.to_string()))?;
    let chive_name = get(&consts, "CHIVE_NAME")?;
    let data = args.data.clone().unwrap_or_else(|| root.join("data"));
    if data.as_os_str().is_empty() {
        return Err(Failure::new("--data が空です"));
    }
    let default_raw = source::default_dir(&data);
    let raw = args.mozc_raw.as_deref().unwrap_or(&default_raw);
    source::verify(raw, &root)?;
    let mut info = format!(
        "{BUILD_INFO_FORMAT}\nsource=mozc\nmozc.commit={}\n",
        source::COMMIT
    );
    let inputs = source::DICTIONARY_FILES
        .iter()
        .map(|(name, _)| raw.join(name))
        .chain([source::boundary_def(&root)]);
    for input in inputs {
        info.push_str(&info_line("input.", &input)?);
    }
    let build = data.join("build");
    let chive = data
        .join("raw/chive")
        .join(chive_name)
        .join(format!("{chive_name}.txt"));

    let extra = ExtraInputs::find(&data.join("raw"), &consts, args)?;
    if args.require_extra {
        extra.require_all(&chive)?;
    }
    for input in extra.files() {
        info.push_str(&info_line("input.", input)?);
    }
    for line in extra.info_lines(args) {
        info.push_str(&format!("{line}\n"));
    }
    for dir in ["dict-builder", "dict-format"] {
        info.push_str(&format!("builder.{dir}={}\n", tree_id(&root, dir)));
    }

    log("ikari-dict-builder をビルド");
    let builder = build_builder(&root)?;

    let new = build.join(format!("{OUT_DIR}.new"));
    let _ = std::fs::remove_dir_all(&new);
    mk(&build)?;
    // 失敗したら途中のものを残さない
    let mut guard = RemoveOnDrop(Some(new.clone()));
    mk(&new)?;
    let extra_dir = build.join(format!("{OUT_DIR}.extra.tmp{}", std::process::id()));
    let _extra_guard = RemoveOnDrop(Some(extra_dir.clone()));
    let postal = get(&consts, "POSTAL_TABLE_FILE")?;
    let emoji = get(&consts, "EMOJI_TABLE_FILE")?;
    let extra_args = extra.extra_args(args, raw, &extra_dir, &new.join(postal));
    if let Some(extra_args) = extra_args {
        log("Mozc に足す語彙と郵便番号の表を作る");
        exec(Command::new(&builder).args(extra_args))?;
    }
    log(&format!("Mozc の辞書を作る -> {}", new.display()));
    exec(
        Command::new(&builder)
            .args(builder_args(raw, &new))
            .args(extra.lex_args(args, &consts, &extra_dir)?),
    )?;
    let mut outputs = vec!["grammar.bin", "system.dict"];
    if extra.postal_csv.is_some() {
        outputs.push(postal);
    }
    if let Some(json) = &extra.emoji_json {
        log(&format!("{emoji} を作る"));
        exec(
            Command::new(&builder)
                .arg("emoji")
                .arg("--json")
                .arg(json)
                .args(["--commit", get(&consts, "EMOJI_DATA_COMMIT")?])
                .arg("--out")
                .arg(new.join(emoji)),
        )?;
        outputs.push(emoji);
    }
    if chive.is_file() {
        info.push_str(&info_line("input.", &chive)?);
        log("vectors.bin を作る");
        exec(
            Command::new(&builder)
                .arg("vectors")
                .arg("--chive")
                .arg(&chive)
                .arg("--dict")
                .arg(&new)
                .arg("--out")
                .arg(new.join(VECTORS_FILE)),
        )?;
        outputs.push(VECTORS_FILE);
    } else {
        log(&format!(
            "chiVe がないので {VECTORS_FILE} は作りません（{}）",
            chive.display()
        ));
    }
    log("検証");
    exec(Command::new(&builder).arg("--verify").arg(&new))?;
    for file in outputs {
        info.push_str(&info_line(OUTPUT_PREFIX, &new.join(file))?);
    }
    std::fs::write(new.join("BUILD_INFO"), &info)
        .map_err(|e| Failure::new(format!("BUILD_INFO を書けません: {e}")))?;

    let dict = build.join(OUT_DIR);
    swap(&new, &dict, &build.join(format!("{OUT_DIR}.prev")))?;
    guard.0 = None;
    log(&format!("完了: {}", dict.display()));
    Ok(())
}

/// dict -> prev、new -> dict に入れ替える（旧版を 1 世代残す）
fn swap(new: &Path, dict: &Path, prev: &Path) -> Result<(), Failure> {
    let rename = |from: &Path, to: &Path| {
        std::fs::rename(from, to).map_err(|e| {
            Failure::new(format!(
                "{} を {} にできません: {e}",
                from.display(),
                to.display()
            ))
        })
    };
    if dict.is_dir() {
        let _ = std::fs::remove_dir_all(prev);
        rename(dict, prev)?;
    }
    rename(new, dict)
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::super::{Source, run_command};
    use super::*;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(flatten)]
        args: Args,
    }

    fn parse(extra: &[&str]) -> Args {
        Cli::try_parse_from([&["x"], extra].concat()).unwrap().args
    }

    #[test]
    fn source_defaults_to_sudachi() {
        assert_eq!(parse(&[]).source, Source::Sudachi);
        assert_eq!(parse(&["--source", "mozc"]).source, Source::Mozc);
    }

    #[test]
    fn mismatched_arguments_stop_before_building() {
        let raw = ["--source", "mozc", "--mozc-raw", "raw"];
        assert!(check_args(&parse(&raw)).is_ok());
        assert!(run_command(parse(&["--mozc-raw", "raw"])).is_err());
        for extra in [
            &["--policy", "p"][..],
            &["--webwords-min-df", "9"],
            &["--webwords-cost", "x"],
            &["--total-overrides", "t"],
        ] {
            assert!(
                check_args(&parse(&[&raw, extra].concat())).is_err(),
                "{extra:?}"
            );
        }
    }

    /// 足す語彙の元データを置いた raw
    fn extra_raw() -> (tempfile::TempDir, LibConsts) {
        let dir = tempfile::tempdir().unwrap();
        let consts = LibConsts::load(&repo_root()).unwrap();
        for key in [
            "ABR_TOWN_CSV",
            "ABR_POSTAL_CSV",
            "WEBWORDS_LIST_PATH",
            "EMOJI_DATA_JSON",
        ] {
            let path = dir.path().join(consts.get(key).unwrap());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        (dir, consts)
    }

    fn joined(args: Vec<OsString>) -> String {
        let args: Vec<_> = args.iter().map(|a| a.to_string_lossy()).collect();
        args.join(" ")
    }

    #[test]
    fn extra_words_are_added_unless_turned_off() {
        let (raw, consts) = extra_raw();
        let plan = |extra: &[&str]| {
            let args = parse(&[&["--source", "mozc", "--mozc-raw", "m"], extra].concat());
            check_args(&args).unwrap();
            let inputs = ExtraInputs::find(raw.path(), &consts, &args).unwrap();
            let make = inputs.extra_args(&args, Path::new("m"), Path::new("x"), Path::new("p"));
            let lex = inputs.lex_args(&args, &consts, Path::new("x")).unwrap();
            (
                joined(make.unwrap()),
                joined(lex).replace('\\', "/"),
                inputs.info_lines(&args),
            )
        };
        let (make, lex, info) = plan(&["--town-cost", "9000", "--webwords-cost", "-1"]);
        for part in ["--town-cost 9000", "--webwords-cost -1", "--postal-out p"] {
            assert!(make.contains(part), "{make}");
        }
        assert!(!make.contains("--chain-cost"), "{make}");
        assert_eq!(
            lex,
            "--notcore-lex x/town_lex.csv --chain-lex x/chain_lex.csv --notcore-lex x/webwords_lex.csv"
        );
        assert_eq!(
            info,
            [
                "town.cost=9000",
                "town.chain-cost=default",
                "town.chain-municipality-cost=default",
                "webwords.cost=-1"
            ]
        );

        let (make, lex, info) = plan(&["--no-chain", "--no-webwords"]);
        assert!(!make.contains("--webwords-list"), "{make}");
        assert_eq!(lex, "--notcore-lex x/town_lex.csv");
        assert_eq!(
            info,
            ["town.cost=default", "town.chain=off", "webwords=off"]
        );

        // 素の Mozc。郵便番号の表のためだけに町字マスターを読む
        let (make, lex, info) = plan(&["--no-extra"]);
        assert!(make.contains("--postal-csv"), "{make}");
        assert_eq!(lex, "");
        assert_eq!(info, ["town=off", "webwords=off"]);
    }

    #[test]
    fn missing_extra_files_are_skipped_but_not_when_a_cost_is_given() {
        let empty = tempfile::tempdir().unwrap();
        let consts = LibConsts::load(&repo_root()).unwrap();
        let find = |extra: &[&str]| ExtraInputs::find(empty.path(), &consts, &parse(extra));
        let args = parse(&[]);
        let inputs = find(&[]).unwrap();
        let path = Path::new("x");
        assert!(inputs.extra_args(&args, path, path, path).is_none());
        assert!(inputs.lex_args(&args, &consts, path).unwrap().is_empty());
        assert!(find(&["--town-cost", "1"]).is_err());
        assert!(find(&["--webwords-cost", "1"]).is_err());
    }

    #[test]
    fn require_extra_names_every_missing_input() {
        let (raw, consts) = extra_raw();
        let args = parse(&["--require-extra"]);
        let find = || ExtraInputs::find(raw.path(), &consts, &args).unwrap();
        let chive = raw.path().join("chive.txt");
        assert!(
            find()
                .require_all(&chive)
                .unwrap_err()
                .message
                .contains("chiVe")
        );
        std::fs::write(&chive, "").unwrap();
        assert!(find().require_all(&chive).is_ok());
        for (key, name) in [
            ("EMOJI_DATA_JSON", "絵文字"),
            ("WEBWORDS_LIST_PATH", "外来語"),
            ("ABR_POSTAL_CSV", "郵便番号"),
            ("ABR_TOWN_CSV", "町字マスター"),
        ] {
            std::fs::remove_file(raw.path().join(consts.get(key).unwrap())).unwrap();
            let error = find().require_all(&chive).unwrap_err();
            // 前に消したものも残って挙がる
            assert!(error.message.contains(name), "{error}");
            assert!(error.message.contains("絵文字"), "{error}");
        }
    }

    #[test]
    fn extra_switches_are_only_for_mozc() {
        assert!(run_command(parse(&["--no-extra"])).is_err());
        assert!(run_command(parse(&["--require-extra"])).is_err());
        for other in ["--no-extra", "--no-chain", "--no-webwords"] {
            assert!(Cli::try_parse_from(["x", "--require-extra", other]).is_err());
        }
        assert!(Cli::try_parse_from(["x", "--no-extra", "--no-chain"]).is_err());
    }

    #[test]
    fn raw_files_other_than_the_pinned_ones_stop_before_building() {
        let raw = tempfile::tempdir().unwrap();
        std::fs::write(raw.path().join("dictionary00.txt"), "changed").unwrap();
        let raw = raw.path().to_string_lossy().into_owned();
        // 取得した既定の置き場所も、`--mozc-raw` で渡したディレクトリも照らす
        let data = tempfile::tempdir().unwrap();
        let data = data.path().to_string_lossy().into_owned();
        for extra in [["--mozc-raw", &raw], ["--data", &data]] {
            let error =
                run_command(parse(&[&["--source", "mozc"], &extra[..]].concat())).unwrap_err();
            for name in ["id.def", "dictionary00.txt"] {
                assert!(error.message.contains(name), "{error}");
            }
        }
    }

    #[test]
    fn builder_path_comes_from_the_cargo_messages() {
        // ライブラリの成果物は executable が null。別の実行ファイルと、JSON でない行は飛ばす
        let messages = [
            r#"{"reason":"compiler-artifact","target":{"name":"b"},"executable":null}"#,
            r#"{"reason":"compiler-artifact","target":{"name":"other"},"executable":"/t/release/other"}"#,
            "not json",
            r#"{"reason":"compiler-artifact","target":{"name":"b"},"executable":"/t/release/b"}"#,
            r#"{"reason":"build-finished","success":true}"#,
        ]
        .join("\n");
        assert_eq!(
            built_executable(&messages, "b"),
            Some(PathBuf::from("/t/release/b"))
        );
        assert_eq!(built_executable(&messages, "missing"), None);
    }

    #[test]
    fn swap_keeps_one_previous_generation() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        for generation in ["1", "2", "3"] {
            std::fs::create_dir(path("new")).unwrap();
            std::fs::write(path("new").join("g"), generation).unwrap();
            swap(&path("new"), &path("dict"), &path("prev")).unwrap();
        }
        let read = |name: &str| std::fs::read_to_string(path(name).join("g")).unwrap();
        assert_eq!((read("dict"), read("prev")), ("3".into(), "2".into()));
        assert!(!path("new").exists());
    }
}
