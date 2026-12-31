//! `cargo xtask data fetch`（ADR 0043 段 X3）。辞書とモデルの元データを `data/raw/` に取得する。`scripts/fetch-data.sh` の移し先。
//!
//! 取得物（URL、版、sha256 はこのファイルの表に固定している。ダウンロード後に sha256 を確かめ、合わなければ捨てる）。
//! 通信するのは `--check` を付けないときだけ（`--check` は通信せず、あるべきファイルがあり sha256 が合っているかだけを見る）。
//! ライセンスの確認は人が行う（spec）。ここは確認済みの配布元だけを固定する。
//!
//! - sudachi: SudachiDict の small_lex / core_lex / notcore_lex / matrix.def（zip）。small + core が Core、notcore を足したものが Full
//!   （ADR 0012 §11.3）。配布元 sudachi.s3-website-ap-northeast-1.amazonaws.com（同じバケットを chiVe と同じ https の口から取る）。Apache License 2.0（WorksApplications）
//! - chive: chiVe 1.3 mc90（tar.gz）。Apache License 2.0（Works Applications）
//! - zenz: zenz-v3.2-small Q5_K_M（GGUF）。CC BY-SA 4.0（2026-11-22 確認）。表示の条件は THIRD_PARTY_NOTICES.md
//! - emoji: iamcal/emoji-data の emoji.json（コミット固定。画像は取らない。ADR 0027 §5.2）。MIT
//! - abr: デジタル庁 ABR の町字マスター mt_town_all.csv（zip。ADR 0030）。公共データ利用規約（PDL1.0）。
//!   配布元は日付で更新される（版番号はない）。sha256 が合わなければ捨てるので、更新されたら ADR 0030 の手順で測り直して下の表を直す
//! - postal: ABR の町字・郵便番号変換表 abr_post_code.csv（zip。ADR 0032 §7）。配布元は月 1 回ほど更新される。同上
//! - webwords: Wikipedia 日本語版から集めた外来語の一覧（xz。ADR 0055）。GitHub の Release の資産。CC BY-SA 4.0。
//!   URL と sha256（xz の資産の sha256）は `scripts/lib.sh` の `WEBWORDS_LIST_*`。空の間は何も取得しない（一覧がなくても辞書は作れる）
//! - mozc: Mozc のオープンソース版の辞書（コミット固定。URL と sha256 は `mozc.rs`。ADR 0093）。`--only mozc` と名指ししたときだけ取り、
//!   `data/raw/` ではなく `data/build/mozc-raw-<コミット>/` に置く。IPAdic（NAIST、ICOT）、沖縄辞書、BSD 3 条項
//! - ajimee: AJIMEE-Bench の評価データ（コミット固定）。CC BY-SA 3.0。リポジトリには入れない
//!
//! ダウンロードは一時ファイルに書き、sha256 を確かめてから置く。すでに正しいファイルがあれば何もしない。
//! ダウンロードは `curl`、zip と tar.gz の展開は `unzip`（なければ `tar`。macOS と Windows 10 以降の tar は zip も展開できる）と `tar` を使う。

use std::path::{Path, PathBuf};
use std::process::Command;

use super::consts::{LibConsts, WebwordsList};
use super::run::{Failure, log, repo_root, run as exec, succeeds_quietly};
use super::sha256::sha256_file;
use super::{mozc, non_empty};

const SUDACHI_RAW_URL: &str = "https://sudachi.s3.ap-northeast-1.amazonaws.com/sudachidict-raw";
const CHIVE_URL_BASE: &str = "https://sudachi.s3.ap-northeast-1.amazonaws.com/chive";
const EMOJI_URL_BASE: &str = "https://raw.githubusercontent.com/iamcal/emoji-data";
/// ABR の 2 つの zip は、このリポジトリの Release に置いた写しから取る（2026-11-23 ユーザー決定。ADR 0080 §9.3 の更新）。
/// 配信元（町字: data.address-br.digital.go.jp、郵便番号: dataset.address-br.digital.go.jp の項目）は、
/// GitHub のランナー（Azure の IP）に 403 を返す。しかも配信元は版を持たずに上書きされ、固定の sha256 と合わなくなる。
/// 写しは固定の sha256 の中身そのもの（Release は変更できない設定）。ABR は PDL1.0 で再配布できる。
/// 更新するときは、新しい zip を測り、`abr-mirror-<日付>` の Release を作り、下の URL と sha256 を直す
const ABR_MIRROR_BASE: &str =
    "https://github.com/ikari-zen/ikari-ime/releases/download/abr-mirror-20261230";

// sha256（ダウンロードしたファイルと、展開したあとのファイル。small / core / notcore は 20261015 を 2026-12-19 に取得して測った。matrix は 2026-10-12 に手元の data/raw/ から取った（20261015 の matrix.def もバイト単位で同一））
const SHA_SMALL_LEX_ZIP: &str = "e14eb78decd7b059218735738a626c618388da3f1faedb62e5509a1ca1657041";
const SHA_CORE_LEX_ZIP: &str = "32c1dc51db66218fdd68975ec3ecbd806628bc1f027ba4834baabd548fae2bae";
const SHA_NOTCORE_LEX_ZIP: &str =
    "b9e980a75a7d6500782bddd5ed661c389ed9ac165c582fb16d1b0bafcae0d53b";
const SHA_MATRIX_ZIP: &str = "3ccaed582481b31be170c7200cf1cb2856f2d14c2fa601b3692d97dbad5a3bd1";
const SHA_SMALL_LEX_CSV: &str = "dfe6480f7264bf8a9810aeec29d0e7da571e46316532526e24e80970c71314fd";
const SHA_CORE_LEX_CSV: &str = "2363bc166a99b6bba726f235ef947469ae840912721c9a15e0019fb8ed7730b6";
const SHA_NOTCORE_LEX_CSV: &str =
    "1a5a87ec05d2839aaef91b52b16ed7006423990ed42f23305817391813ec6857";
const SHA_MATRIX_DEF: &str = "b20e0da1ed5472e0be2e5cb3c716672fd788e1701e08d54624b58ba52d73d927";
const SHA_CHIVE_TAR: &str = "885c7db3b8cd8ad1311ac32eafc874007f45010791b3c1f1e934a2aa0c7d22b0";
const SHA_CHIVE_TXT: &str = "bd1807016d6bf1813021bc9f12b32e71a2ff1121b1fefe0b1b55ddab345503e0";
/// 2026-10-18 に取得
const SHA_EMOJI_JSON: &str = "8736d721991e48c41c57acc46b65e5d32258a45e4bcdebcc6012f420f81e775d";
/// 2026-12-30 に取得（配信元の更新日時 2026-12-24。前の版は 2026-10-25 の 3593307e…。差と評価: eval/reports/data-refresh-20261230.md）
pub(crate) const SHA_ABR_ZIP: &str =
    "8e851fd4965d0da911323d74da6175b5a221e060fbabb38fa3c1207d34e234f9";
const SHA_ABR_CSV: &str = "8b5014bc86480ada66a4cb8cb4605f130670dc2938ba75f8c01d3d337a2005b6";
/// 2026-12-30 に取得（郵便番号データ版 2611、更新日 2026-11-24）
pub(crate) const SHA_POSTAL_ZIP: &str =
    "bf8db802dc08c4e93e9284e70af3011fc6a3ab0214059c95386d2ba4858dea71";
const SHA_POSTAL_CSV: &str = "75659481eaf853ed0a315fe244854bf7e55dabd5a7eaddfc56cd3c9aef87ba3e";
const SHA_AJIMEE_ITEMS: &str = "e9eb668fd6aa14b1e26436f429b5550108af0a1dfd443b8cea0bcb3ab3028fca";

/// 再現性のため、取得するコミットを固定する（2025-01-13 時点の main）
const AJIMEE_COMMIT: &str = "401666cd56d1a570c2021798b64b6da4396bfd45";
const AJIMEE_PATH: &str = "JWTD_v2/v1/evaluation_items.json";
const AJIMEE_RAW_URL: &str = "https://raw.githubusercontent.com/azooKey/AJIMEE-Bench";
const AJIMEE_DIR_NAME: &str = "ajimee";
const AJIMEE_ITEMS_FILE: &str = "evaluation_items.json";
const AJIMEE_README_FILE: &str = "README.md";
const AJIMEE_LICENSE_FILE: &str = "LICENSE.txt";
/// 評価データの各行に要るキー
const AJIMEE_REQUIRED_KEYS: [&str; 2] = ["input", "expected_output"];

const CURL_RETRY: &str = "3";
/// 取得とリダイレクトに使ってよいプロトコル（取得の経路の固定）
const CURL_PROTO: &str = "=https";
/// 1 ファイルの大きさの上限（バイト）。いちばん大きい chiVe の tar.gz（593,557,443 バイト）の約 3.6 倍
const CURL_MAX_FILESIZE: &str = "2147483648";
/// 1 回の取得の時間の上限（秒）。chiVe の tar.gz を約 0.7 Mbps で取り終えられる長さ
const CURL_MAX_TIME: &str = "7200";
const MOZC_GROUP: &str = "mozc";
const GROUPS: [&str; 10] = [
    "sudachi", "chive", "zenz", "reranker", "ajimee", "emoji", "abr", "postal", "webwords",
    MOZC_GROUP,
];
/// 外来語の一覧の資産（xz）の拡張子。展開後のファイル名の後ろに付けて置く
const WEBWORDS_ARCHIVE_SUFFIX: &str = ".xz";

/// 辞書とモデルの元データを data/raw/ に取得する
#[derive(Debug, clap::Args)]
pub struct Args {
    /// 出力先（既定: このリポジトリの data/）。data/raw/ の下に置く
    #[arg(long)]
    data: Option<PathBuf>,
    /// 指定したものだけ取得する（複数指定できる。既定は mozc を除くすべて）。sudachi / chive / zenz / reranker / ajimee / emoji / abr / postal / webwords / mozc（data/build/ に置く）
    #[arg(long)]
    only: Vec<String>,
    /// 通信せず、あるべきファイルがあり sha256 が合っているかだけを確かめる（足りなければ終了コード 1）
    #[arg(long)]
    check: bool,
    /// AJIMEE の出力先（既定: <data>/raw/ajimee。eval/scripts/fetch_ajimee.sh の IKARI_AJIMEE_DIR 用）
    #[arg(long)]
    ajimee_dir: Option<PathBuf>,
}

pub fn run(args: Args) -> Result<(), Failure> {
    let root = repo_root();
    let consts = LibConsts::load(&root).map_err(|e| Failure::new(e.to_string()))?;
    let data = args.data.unwrap_or_else(|| root.join("data"));
    non_empty(&data, "--data")?;
    for name in &args.only {
        if !GROUPS.contains(&name.as_str()) {
            return Err(Failure::new(format!(
                "--only は {} のどれかです",
                GROUPS.join(" / ")
            )));
        }
    }
    let mut fetcher = Fetcher {
        raw: data.join("raw"),
        consts: &consts,
        only: args.only,
        check_only: args.check,
        ajimee_dir: args.ajimee_dir,
        missing: false,
    };
    println!("data: {}", data.display());
    fetcher.run_groups()?;
    if fetcher.missing {
        // シェルと同じ終了コード 1（メッセージなし。MISSING の行が出ている）
        std::process::exit(1);
    }
    Ok(())
}

struct Fetcher<'a> {
    raw: PathBuf,
    consts: &'a LibConsts,
    only: Vec<String>,
    check_only: bool,
    ajimee_dir: Option<PathBuf>,
    missing: bool,
}

/// 正しいファイルがあるか
fn has_valid(path: &Path, sha256: &str) -> bool {
    path.is_file() && sha256_file(path).is_ok_and(|got| got == sha256)
}

/// 取得の手段（URL と出力先を受け取る。本番は curl。テストは差し替える）
pub(crate) type Transfer<'a> = &'a dyn Fn(&str, &Path) -> Result<(), Failure>;

/// 一時ファイルに落とし、sha256 を確かめてから置く。
fn download(url: &str, dest: &Path, want: &str) -> Result<(), Failure> {
    download_with(url, dest, want, &curl)
}

/// `download` の取得の手段を差し替えられる形。sha256 が合わなければ一時ファイルを消し、`dest` には何も置かない。
fn download_with(
    url: &str,
    dest: &Path,
    want: &str,
    transfer: Transfer<'_>,
) -> Result<(), Failure> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Failure::new(format!("{} を作れません: {e}", parent.display())))?;
    }
    let tmp = tmp_path(dest);
    log(&format!("ダウンロード: {url}"));
    let result = transfer(url, &tmp).and_then(|()| {
        let got = sha256_file(&tmp)
            .map_err(|e| Failure::new(format!("{} を読めません: {e}", tmp.display())))?;
        if got == want {
            Ok(())
        } else {
            Err(Failure::new(format!(
                "sha256 が一致しません: {url}（期待 {want}、実際 {got}）。配布元が更新された可能性があります"
            )))
        }
    });
    if let Err(failure) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(failure);
    }
    std::fs::rename(&tmp, dest).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        Failure::new(format!("{} に置けません: {e}", dest.display()))
    })
}

pub(crate) fn tmp_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".tmp.{}", std::process::id()));
    dest.with_file_name(name)
}

fn curl_command(url: &str, out: &Path) -> Command {
    let mut command = Command::new("curl");
    command
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            CURL_PROTO,
            "--proto-redir",
            CURL_PROTO,
            "--max-filesize",
            CURL_MAX_FILESIZE,
            "--max-time",
            CURL_MAX_TIME,
            "--retry",
            CURL_RETRY,
            "--output",
        ])
        .arg(out)
        .arg(url);
    command
}

pub(crate) fn curl(url: &str, out: &Path) -> Result<(), Failure> {
    exec(&mut curl_command(url, out)).map_err(|failure| {
        Failure::new(format!(
            "ダウンロードに失敗しました: {url}（{}）",
            failure.message
        ))
    })
}

/// zip を展開する。`unzip` があればそれを、なければ `tar`（bsdtar は zip も展開できる）を使う。
fn extract_zip(zip: &Path, dir: &Path) -> Result<(), Failure> {
    if succeeds_quietly(Command::new("unzip").arg("-v")) {
        exec(
            Command::new("unzip")
                .args(["-o", "-q"])
                .arg(zip)
                .arg("-d")
                .arg(dir),
        )
    } else {
        exec(Command::new("tar").arg("-xf").arg(zip).arg("-C").arg(dir))
    }
}

/// xz を展開する（`xz -dc`。標準出力を一時ファイルに受けてから置く）
fn extract_xz(archive: &Path, out: &Path) -> Result<(), Failure> {
    let tmp = tmp_path(out);
    let file = std::fs::File::create(&tmp)
        .map_err(|e| Failure::new(format!("{} を作れません: {e}", tmp.display())))?;
    let result = exec(
        Command::new("xz")
            .arg("-dc")
            .arg(archive)
            .stdout(std::process::Stdio::from(file)),
    )
    .and_then(|()| {
        std::fs::rename(&tmp, out)
            .map_err(|e| Failure::new(format!("{} に置けません: {e}", out.display())))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// 外来語の一覧の取得の結果
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Valid,
    Done,
    Missing,
}

/// 一覧（xz）を取り、sha256 を確かめ、展開して `data/raw/<path>` に置く（ADR 0055 §5.3）。
/// xz の資産は展開後のファイルの隣（`<path>.xz`）に残す。資産が正しく、展開後のファイルもあれば何もしない。
/// 資産を取り直したときは、展開後のファイルも作り直す。`check_only` のときは通信せず、足りなければ `Missing`。
fn place_webwords(
    list: &WebwordsList,
    raw: &Path,
    check_only: bool,
    transfer: Transfer<'_>,
    extract: &dyn Fn(&Path, &Path) -> Result<(), Failure>,
) -> Result<Outcome, Failure> {
    let out = raw.join(&list.path);
    let mut archive_name = out.file_name().unwrap_or_default().to_os_string();
    archive_name.push(WEBWORDS_ARCHIVE_SUFFIX);
    let archive = out.with_file_name(archive_name);
    let archive_valid = has_valid(&archive, &list.sha256);
    if archive_valid && out.is_file() {
        return Ok(Outcome::Valid);
    }
    if check_only {
        return Ok(Outcome::Missing);
    }
    if !archive_valid {
        download_with(&list.url, &archive, &list.sha256, transfer)?;
    }
    log(&format!("展開: {}", archive.display()));
    extract(&archive, &out)?;
    Ok(Outcome::Done)
}

fn extract_tar_gz(tar: &Path, dir: &Path) -> Result<(), Failure> {
    exec(Command::new("tar").arg("-xzf").arg(tar).arg("-C").arg(dir))
}

impl Fetcher<'_> {
    fn wanted(&self, name: &str) -> bool {
        self.only.is_empty() || self.only.iter().any(|o| o == name)
    }

    fn get(&self, name: &str) -> Result<&str, Failure> {
        self.consts
            .get(name)
            .map_err(|e| Failure::new(e.to_string()))
    }

    fn run_groups(&mut self) -> Result<(), Failure> {
        if !self.check_only && !succeeds_quietly(Command::new("curl").arg("--version")) {
            return Err(Failure::new("curl がありません"));
        }
        if self.wanted("sudachi") {
            self.fetch_sudachi()?;
        }
        if self.wanted("chive") {
            self.fetch_chive()?;
        }
        if self.wanted("zenz") {
            self.fetch_zenz()?;
        }
        if self.wanted("reranker") {
            self.fetch_reranker()?;
        }
        if self.wanted("emoji") {
            self.fetch_emoji()?;
        }
        if self.wanted("abr") {
            self.fetch_abr()?;
        }
        if self.wanted("postal") {
            self.fetch_postal()?;
        }
        if self.wanted("webwords") {
            self.fetch_webwords()?;
        }
        // 製品の辞書は Sudachi 版なので、既定の「全部」には含めない
        if self.only.iter().any(|o| o == MOZC_GROUP) {
            self.fetch_mozc()?;
        }
        if self.wanted("ajimee") {
            self.fetch_ajimee()?;
        }
        Ok(())
    }

    fn ok(path: &Path) {
        println!("ok         {}", path.display());
    }

    fn report_missing(&mut self, path: &Path) {
        println!("MISSING    {}", path.display());
        self.missing = true;
    }

    /// 足りなければ取得する（`--check` のときは足りないことを報告するだけ）
    fn ensure(&mut self, path: &Path, sha256: &str, url: &str) -> Result<(), Failure> {
        if has_valid(path, sha256) {
            Self::ok(path);
        } else if self.check_only {
            self.report_missing(path);
        } else {
            download(url, path, sha256)?;
            println!("downloaded {}", path.display());
        }
        Ok(())
    }

    /// 展開後のファイルが正しければ飛ばし、なければ（zip を取って）展開する。
    fn ensure_extracted(
        &mut self,
        out: &Path,
        out_sha: &str,
        archive: &Path,
        archive_sha: &str,
        url: &str,
        extract: fn(&Path, &Path) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        if has_valid(out, out_sha) {
            Self::ok(out);
            return Ok(());
        }
        if self.check_only {
            self.report_missing(out);
            return Ok(());
        }
        self.ensure(archive, archive_sha, url)?;
        log(&format!("展開: {}", archive.display()));
        let dir = archive.parent().unwrap_or(Path::new("."));
        extract(archive, dir)?;
        let name = out.file_name().unwrap_or_default().to_string_lossy();
        if !has_valid(out, out_sha) {
            return Err(Failure::new(format!(
                "展開した {name} の sha256 が一致しません"
            )));
        }
        println!("extracted  {}", out.display());
        Ok(())
    }

    fn fetch_sudachi(&mut self) -> Result<(), Failure> {
        let version = self.get("SUDACHI_VERSION")?.to_owned();
        let dir = self.raw.join(self.get("SUDACHI_DIR_NAME")?);
        // lex は版のディレクトリの下、matrix.def.zip は版に依らず sudachidict-raw/ の直下にある（matrix.def は 2019 年から変わらない）
        let rows = [
            (
                "small_lex",
                SHA_SMALL_LEX_ZIP,
                "small_lex.csv",
                SHA_SMALL_LEX_CSV,
            ),
            (
                "core_lex",
                SHA_CORE_LEX_ZIP,
                "core_lex.csv",
                SHA_CORE_LEX_CSV,
            ),
            (
                "notcore_lex",
                SHA_NOTCORE_LEX_ZIP,
                "notcore_lex.csv",
                SHA_NOTCORE_LEX_CSV,
            ),
            ("matrix.def", SHA_MATRIX_ZIP, "matrix.def", SHA_MATRIX_DEF),
        ];
        for (name, zip_sha, csv, csv_sha) in rows {
            let url = if name == "matrix.def" {
                format!("{SUDACHI_RAW_URL}/matrix.def.zip")
            } else {
                format!("{SUDACHI_RAW_URL}/{version}/{name}.zip")
            };
            self.ensure_extracted(
                &dir.join(csv),
                csv_sha,
                &dir.join(format!("{name}.zip")),
                zip_sha,
                &url,
                extract_zip,
            )?;
        }
        Ok(())
    }

    fn fetch_chive(&mut self) -> Result<(), Failure> {
        let name = self.get("CHIVE_NAME")?.to_owned();
        let dir = self.raw.join("chive");
        let txt = dir.join(&name).join(format!("{name}.txt"));
        self.ensure_extracted(
            &txt,
            SHA_CHIVE_TXT,
            &dir.join(format!("{name}.tar.gz")),
            SHA_CHIVE_TAR,
            &format!("{CHIVE_URL_BASE}/{name}.tar.gz"),
            extract_tar_gz,
        )
    }

    /// zenz の取得元・ファイル名・sha256 は、モデルの表（`ikari_resource::MODELS`）から読む（ADR 0089 §5.2）
    fn fetch_zenz(&mut self) -> Result<(), Failure> {
        let spec = ikari_resource::model_by_id(ikari_resource::ZENZ_SMALL_ID)
            .ok_or_else(|| Failure::new("表に zenz の行がありません"))?;
        let (Some(source), [file]) = (spec.source, spec.files) else {
            return Err(Failure::new("表の zenz の行に取得元がありません"));
        };
        let path = self.raw.join("zenz").join(file.path);
        self.ensure(&path, file.sha256, source.url())
    }

    /// ikari-reranker は、表の行の取得元から取る（`cargo xtask model` の中身。ADR 0089 §5.2）。
    /// `--check` は通信せず、置き場所のファイルが表と合っているかだけを見る
    fn fetch_reranker(&mut self) -> Result<(), Failure> {
        let data = self.raw.parent().unwrap_or(Path::new(".")).to_path_buf();
        let explicit = self.only.iter().any(|o| o == "reranker");
        for spec in
            crate::model::stage::models_for(None).map_err(|e| Failure::new(e.to_string()))?
        {
            // 表の値が暫定の間（ADR 0089 §11）は、名指しされたときだけ試みる（既定の「全部」を落とさない）
            if crate::model::fetch::is_provisional(spec) && !explicit {
                log(&format!("{}: 表の値が暫定のため飛ばします", spec.id));
                continue;
            }
            let dir = crate::model::fetch::model_dir(spec, &data);
            if crate::model::fetch::is_present(spec, &dir) {
                Self::ok(&dir);
            } else if self.check_only {
                self.report_missing(&dir);
            } else {
                crate::model::fetch::fetch(spec, &data).map_err(|e| Failure::new(e.to_string()))?;
                println!("downloaded {}", dir.display());
            }
        }
        Ok(())
    }

    fn fetch_emoji(&mut self) -> Result<(), Failure> {
        let path = self.raw.join(self.get("EMOJI_DATA_JSON")?);
        let url = format!(
            "{EMOJI_URL_BASE}/{}/emoji.json",
            self.get("EMOJI_DATA_COMMIT")?
        );
        self.ensure(&path, SHA_EMOJI_JSON, &url)
    }

    fn fetch_abr(&mut self) -> Result<(), Failure> {
        let dir = self.raw.join(self.get("ABR_DIR_NAME")?);
        let csv = self.raw.join(self.get("ABR_TOWN_CSV")?);
        let zip = dir.join(format!(
            "{}.zip",
            csv.file_name().unwrap_or_default().to_string_lossy()
        ));
        let url = format!("{ABR_MIRROR_BASE}/mt_town_all.csv.zip");
        self.ensure_extracted(&csv, SHA_ABR_CSV, &zip, SHA_ABR_ZIP, &url, extract_zip)
    }

    fn fetch_postal(&mut self) -> Result<(), Failure> {
        let dir = self.raw.join(self.get("ABR_DIR_NAME")?);
        let csv = self.raw.join(self.get("ABR_POSTAL_CSV")?);
        let url = format!("{ABR_MIRROR_BASE}/abr_post_code.zip");
        self.ensure_extracted(
            &csv,
            SHA_POSTAL_CSV,
            &dir.join("abr_post_code.zip"),
            SHA_POSTAL_ZIP,
            &url,
            extract_zip,
        )
    }

    /// 外来語の一覧（ADR 0055）。URL・sha256 が空なら取得しない（一覧がなくても辞書は作れる）
    fn fetch_webwords(&mut self) -> Result<(), Failure> {
        let Some(list) = self
            .consts
            .webwords_list()
            .map_err(|e| Failure::new(e.to_string()))?
        else {
            log(
                "外来語の一覧は取得しません（scripts/lib.sh の WEBWORDS_LIST_URL・WEBWORDS_LIST_SHA256 が空）",
            );
            return Ok(());
        };
        let out = self.raw.join(&list.path);
        match place_webwords(&list, &self.raw, self.check_only, &curl, &extract_xz)? {
            Outcome::Valid => Self::ok(&out),
            Outcome::Done => println!("extracted  {}", out.display()),
            Outcome::Missing => self.report_missing(&out),
        }
        Ok(())
    }

    fn fetch_mozc(&mut self) -> Result<(), Failure> {
        let dir = mozc::default_dir(self.raw.parent().unwrap_or(Path::new(".")));
        for (name, sha256) in mozc::DICTIONARY_FILES {
            self.ensure(&dir.join(name), sha256, &mozc::url(name))?;
        }
        Ok(())
    }

    fn fetch_ajimee(&mut self) -> Result<(), Failure> {
        let dir = self
            .ajimee_dir
            .clone()
            .unwrap_or_else(|| self.raw.join(AJIMEE_DIR_NAME));
        let items = dir.join(AJIMEE_ITEMS_FILE);
        if has_valid(&items, SHA_AJIMEE_ITEMS) {
            Self::ok(&items);
        } else if self.check_only {
            self.report_missing(&items);
        } else {
            fetch_ajimee_files(&dir)?;
            if !has_valid(&items, SHA_AJIMEE_ITEMS) {
                return Err(Failure::new(
                    "AJIMEE の evaluation_items.json の sha256 が一致しません",
                ));
            }
        }
        Ok(())
    }
}

/// AJIMEE-Bench の評価データを取得する（ADR 0002 §15.2, §21.1 #4）。`eval/scripts/fetch_ajimee.sh` の移し先。
/// データ（JWTD_v2/v1/evaluation_items.json）は CC BY-SA 3.0。リポジトリには入れない。
/// 取得後の sha256 の確認は呼び出し側（`fetch_ajimee`）が行う。
fn fetch_ajimee_files(dir: &Path) -> Result<(), Failure> {
    std::fs::create_dir_all(dir)
        .map_err(|e| Failure::new(format!("{} を作れません: {e}", dir.display())))?;
    let items = dir.join(AJIMEE_ITEMS_FILE);
    let url = |path: &str| format!("{AJIMEE_RAW_URL}/{AJIMEE_COMMIT}/{path}");
    // 途中で切れたファイルを残さないよう、一時ファイルに落としてから移す
    for (path, dest) in [
        (AJIMEE_PATH, items.clone()),
        ("README.md", dir.join(AJIMEE_README_FILE)),
    ] {
        let tmp = tmp_path(&dest);
        let result = curl(&url(path), &tmp).and_then(|()| {
            std::fs::rename(&tmp, &dest)
                .map_err(|e| Failure::new(format!("{} に置けません: {e}", dest.display())))
        });
        if let Err(failure) = result {
            let _ = std::fs::remove_file(&tmp);
            return Err(failure);
        }
    }
    let text = std::fs::read_to_string(&items)
        .map_err(|e| Failure::new(format!("{} を読めません: {e}", items.display())))?;
    let count = validate_ajimee_items(&text).map_err(Failure::new)?;
    println!("ok: {count} items");
    let license = format!(
        "evaluation_items.json: AJIMEE-Bench (https://github.com/azooKey/AJIMEE-Bench), commit {AJIMEE_COMMIT}.\n\
         The data is based on the Japanese Wikipedia Typo Dataset v2 and is licensed under CC BY-SA 3.0.\n\
         Do not commit this directory to the ikari-ime repository.\n"
    );
    std::fs::write(dir.join(AJIMEE_LICENSE_FILE), license)
        .map_err(|e| Failure::new(format!("{AJIMEE_LICENSE_FILE} を書けません: {e}")))?;
    println!("saved: {}", items.display());
    Ok(())
}

/// 形だけ確かめる（JSON の配列で、空でなく、各要素に必要なキーがあること）。件数を返す。
fn validate_ajimee_items(text: &str) -> Result<usize, String> {
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|e| format!("evaluation_items.json が JSON ではありません: {e}"))?;
    let items = value
        .as_array()
        .filter(|items| !items.is_empty())
        .ok_or("evaluation_items.json is not a non-empty array")?;
    for key in AJIMEE_REQUIRED_KEYS {
        if !items.iter().all(|item| item.get(key).is_some()) {
            return Err(format!("missing key: {key}"));
        }
    }
    Ok(items.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_use_https_only_and_are_bounded() {
        let command = curl_command("https://example.com/a", Path::new("out"));
        let args: Vec<_> = command.get_args().map(|a| a.to_string_lossy()).collect();
        for pair in [
            ["--proto", "=https"],
            ["--proto-redir", "=https"],
            ["--max-filesize", CURL_MAX_FILESIZE],
            ["--max-time", CURL_MAX_TIME],
        ] {
            assert!(args.windows(2).any(|w| w == pair), "{pair:?}");
        }
        let consts = LibConsts::load(&repo_root()).unwrap();
        let webwords = consts.webwords_list().unwrap().unwrap().url;
        for url in [
            &webwords,
            &mozc::url("id.def"),
            SUDACHI_RAW_URL,
            CHIVE_URL_BASE,
            EMOJI_URL_BASE,
            ABR_MIRROR_BASE,
            AJIMEE_RAW_URL,
        ] {
            assert!(url.starts_with("https://"), "{url}");
        }
    }

    #[test]
    fn all_sha256_constants_are_64_hex() {
        for sha in [
            SHA_SMALL_LEX_ZIP,
            SHA_CORE_LEX_ZIP,
            SHA_NOTCORE_LEX_ZIP,
            SHA_MATRIX_ZIP,
            SHA_SMALL_LEX_CSV,
            SHA_CORE_LEX_CSV,
            SHA_NOTCORE_LEX_CSV,
            SHA_MATRIX_DEF,
            SHA_CHIVE_TAR,
            SHA_CHIVE_TXT,
            SHA_EMOJI_JSON,
            SHA_ABR_ZIP,
            SHA_ABR_CSV,
            SHA_POSTAL_ZIP,
            SHA_POSTAL_CSV,
            SHA_AJIMEE_ITEMS,
        ] {
            assert_eq!(sha.len(), 64, "{sha}");
            assert!(sha.chars().all(|c| c.is_ascii_hexdigit()), "{sha}");
        }
    }

    #[test]
    fn ajimee_validation() {
        assert_eq!(
            validate_ajimee_items(r#"[{"input":"a","expected_output":["b"]}]"#),
            Ok(1)
        );
        assert!(validate_ajimee_items("[]").is_err());
        assert!(validate_ajimee_items("{}").is_err());
        assert!(validate_ajimee_items(r#"[{"input":"a"}]"#).is_err());
        assert!(validate_ajimee_items("not json").is_err());
    }

    #[test]
    fn has_valid_checks_content() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "abc").unwrap();
        // sha256("abc")
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(has_valid(&file, abc));
        assert!(!has_valid(&file, SHA_CHIVE_TAR));
        assert!(!has_valid(&dir.path().join("none"), abc));
    }

    #[test]
    fn check_mode_reports_missing_without_network() {
        let dir = tempfile::tempdir().unwrap();
        let consts = LibConsts::load(&repo_root()).unwrap();
        let mut fetcher = Fetcher {
            raw: dir.path().join("raw"),
            consts: &consts,
            only: vec!["zenz".to_owned(), "emoji".to_owned()],
            check_only: true,
            ajimee_dir: None,
            missing: false,
        };
        fetcher.run_groups().unwrap();
        assert!(fetcher.missing);
        assert!(!dir.path().join("raw").exists());
    }

    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn webwords_list(url: &str, sha256: &str) -> WebwordsList {
        WebwordsList {
            path: "webwords/webwords.tsv".to_owned(),
            url: url.to_owned(),
            sha256: sha256.to_owned(),
        }
    }

    /// 取得の手段の代わり: 決まった中身を書く（通信しない）
    fn fake_transfer(body: &'static str) -> impl Fn(&str, &Path) -> Result<(), Failure> {
        move |_url, out| std::fs::write(out, body).map_err(|e| Failure::new(e.to_string()))
    }

    fn fake_extract(archive: &Path, out: &Path) -> Result<(), Failure> {
        std::fs::copy(archive, out)
            .map(|_| ())
            .map_err(|e| Failure::new(e.to_string()))
    }

    fn never_transfer(_: &str, _: &Path) -> Result<(), Failure> {
        panic!("通信しない")
    }

    #[test]
    fn download_with_places_file_when_sha256_matches() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.xz");
        download_with("https://x/a.xz", &dest, ABC_SHA256, &fake_transfer("abc")).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "abc");
    }

    #[test]
    fn download_with_rejects_sha256_mismatch_and_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.xz");
        let err =
            download_with("https://x/a.xz", &dest, ABC_SHA256, &fake_transfer("abd")).unwrap_err();
        assert!(err.message.contains("sha256 が一致しません"), "{err}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn place_webwords_downloads_verifies_and_extracts() {
        let dir = tempfile::tempdir().unwrap();
        let list = webwords_list("https://x/w.xz", ABC_SHA256);
        let placed = place_webwords(
            &list,
            dir.path(),
            false,
            &fake_transfer("abc"),
            &fake_extract,
        )
        .unwrap();
        assert_eq!(placed, Outcome::Done);
        assert!(dir.path().join("webwords/webwords.tsv").is_file());
        assert!(dir.path().join("webwords/webwords.tsv.xz").is_file());
        // 2 回目は何もしない（取得の手段を呼ばない）
        let again =
            place_webwords(&list, dir.path(), false, &never_transfer, &fake_extract).unwrap();
        assert_eq!(again, Outcome::Valid);
    }

    #[test]
    fn place_webwords_sha256_mismatch_is_error_and_places_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let list = webwords_list("https://x/w.xz", ABC_SHA256);
        let err = place_webwords(
            &list,
            dir.path(),
            false,
            &fake_transfer("zzz"),
            &fake_extract,
        )
        .unwrap_err();
        assert!(err.message.contains("sha256 が一致しません"), "{err}");
        assert!(!dir.path().join("webwords/webwords.tsv").exists());
        assert!(!dir.path().join("webwords/webwords.tsv.xz").exists());
    }

    #[test]
    fn place_webwords_check_mode_does_not_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let list = webwords_list("https://x/w.xz", ABC_SHA256);
        let placed =
            place_webwords(&list, dir.path(), true, &never_transfer, &fake_extract).unwrap();
        assert_eq!(placed, Outcome::Missing);
    }

    #[test]
    fn webwords_group_is_skipped_while_url_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let consts = LibConsts::parse(
            "readonly WEBWORDS_LIST_PATH=\"webwords/w.tsv\"\nreadonly WEBWORDS_LIST_URL=\"\"\nreadonly WEBWORDS_LIST_SHA256=\"\"\n",
        );
        let mut fetcher = Fetcher {
            raw: dir.path().join("raw"),
            consts: &consts,
            only: vec!["webwords".to_owned()],
            check_only: false,
            ajimee_dir: None,
            missing: false,
        };
        fetcher.fetch_webwords().unwrap();
        assert!(!fetcher.missing);
        assert!(!dir.path().join("raw").exists());
    }

    #[test]
    fn tmp_path_is_next_to_dest() {
        let tmp = tmp_path(Path::new("/x/y/z.gguf"));
        assert_eq!(tmp.parent(), Some(Path::new("/x/y")));
        assert!(
            tmp.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("z.gguf.tmp.")
        );
    }
}
