//! `cargo xtask model verify-coreai`（ADR 0091 §6.3）。Release の tar は上書きできず、manifest はリポジトリに無いので CI でも
//! 見られない。表に入れる前に、取り直した tar を檻役と同じ読み手と検査（`ikari_resource::core_ai::unpack`）で展開まで通す。

use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::PathBuf;

use ikari_resource::core_ai::{
    MANIFEST_NAME, MAX_MANIFEST_BYTES, PackedFile, TABLE_FILE, is_arch_word, unpack,
};
use ikari_resource::models::PRODUCT_RERANKER_ID;
use ikari_resource::ustar::{first_entry_size, read_first};
use ikari_resource::{
    CoreAiPackage, EmbeddingTable, ManifestPin, ModelSource, ModelSpec, model_by_id, sha256_reader,
};

use crate::XtaskError;

/// `verify-coreai` の引数
#[derive(Debug, clap::Args)]
pub struct Args {
    /// 公開した asset を取り直した tar
    #[arg(long)]
    tar: PathBuf,
    /// 表の ID（まだ表に無い ID でもよい）
    #[arg(long)]
    id: String,
    /// 機種の語（表の行に書くもの）
    #[arg(long)]
    arch: String,
    /// 埋め込みの表の行数。省略すると tar の manifest の値（大きさはモデルで違う: 130m は 102400×512、310m は 102400×768）
    #[arg(long)]
    rows: Option<usize>,
    /// 埋め込みの表の列数（省略時は同上）
    #[arg(long)]
    dim: Option<usize>,
    /// 展開した物を残す場所（無いか、空のディレクトリ。省略すると一時の場所に展開して消す）
    #[arg(long)]
    out: Option<PathBuf>,
}

/// 表に貼る値
#[derive(Debug)]
struct Verified {
    tar_sha256: String,
    tar_size: u64,
    manifest_sha256: String,
    manifest_size: u64,
    rows: usize,
    dim: usize,
    files: Vec<PackedFile>,
}

/// manifest の `table` の行数と列数。表のファイルの大きさとの一致は、このあと `unpack` が見る
fn table_shape(manifest: &[u8]) -> Result<(usize, usize), XtaskError> {
    let bad = || XtaskError("manifest の table の rows・cols を読めません".to_owned());
    let json: serde_json::Value = serde_json::from_slice(manifest).map_err(|_| bad())?;
    let get = |key: &str| {
        json["table"][key]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(bad)
    };
    Ok((get("rows")?, get("cols")?))
}

pub fn run(args: &Args) -> Result<(), XtaskError> {
    let v = verify(args)?;
    println!(
        "arch: \"{}\"\nsource: sha256: \"{}\", size: {}\nmanifest: ManifestPin {{ sha256: \"{}\", size: {} }}\ntable: EmbeddingTable {{ path: \"{TABLE_FILE}\", rows: {}, dim: {} }}\npaths:",
        args.arch, v.tar_sha256, v.tar_size, v.manifest_sha256, v.manifest_size, v.rows, v.dim
    );
    for f in &v.files {
        println!("  {} ({})", f.path, f.size);
    }
    Ok(())
}

fn verify(args: &Args) -> Result<Verified, XtaskError> {
    let io = |e: std::io::Error| XtaskError(format!("{}: {e}", args.tar.display()));
    if !is_arch_word(&args.arch) {
        return Err(XtaskError("機種の語の形が違います".to_owned()));
    }
    let mut file = File::open(&args.tar).map_err(io)?;
    let tar_size = file.metadata().map_err(io)?.len();
    let tar_sha256 = sha256_reader(&mut file).map_err(io)?;
    file.rewind().map_err(io)?;
    let manifest_size = first_entry_size(&mut file, MANIFEST_NAME)?;
    if manifest_size > MAX_MANIFEST_BYTES {
        return Err(XtaskError("manifest が大きすぎます".to_owned()));
    }
    file.rewind().map_err(io)?;
    let manifest = read_first(&mut file, MANIFEST_NAME, manifest_size)?;
    let manifest_sha256 = sha256_reader(manifest.as_slice()).map_err(io)?;
    let (rows, dim) = table_shape(&manifest)?;
    let (rows, dim) = (args.rows.unwrap_or(rows), args.dim.unwrap_or(dim));
    // 表の行の形を借りる（`unpack` が見るのは ID と組だけ）。表の値は 'static なので、この 1 回の分だけ漏らす
    let base = model_by_id(PRODUCT_RERANKER_ID)
        .ok_or_else(|| XtaskError("表に reranker の行がありません".to_owned()))?;
    let spec = ModelSpec {
        id: args.id.clone().leak(),
        ..*base
    };
    let package = CoreAiPackage {
        arch: args.arch.clone().leak(),
        source: ModelSource::File { url: "", host: "" },
        manifest: ManifestPin {
            sha256: manifest_sha256.clone().leak(),
            size: manifest_size,
        },
        table: EmbeddingTable {
            path: TABLE_FILE,
            rows,
            dim,
        },
    };
    let scratch = std::env::temp_dir().join(format!("ikari-verify-coreai-{}", std::process::id()));
    let out = args.out.as_ref().unwrap_or(&scratch);
    std::fs::create_dir_all(out).map_err(io)?;
    file.rewind().map_err(io)?;
    let files = unpack(
        &mut BufReader::new(file.take(tar_size)),
        &spec,
        &package,
        out,
    );
    if args.out.is_none() {
        let _ = std::fs::remove_dir_all(&scratch);
    }
    Ok(Verified {
        tar_sha256,
        tar_size,
        manifest_sha256,
        manifest_size,
        rows,
        dim,
        files: files?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ikari_resource::ustar::Writer;

    fn args(tar: PathBuf, arch: &str) -> Args {
        Args {
            tar,
            id: "ikari-reranker-test".to_owned(),
            arch: arch.to_owned(),
            rows: None,
            dim: None,
            out: None,
        }
    }

    #[test]
    fn a_good_tar_gives_the_table_values_and_a_bad_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let bodies: [(&str, &[u8]); 2] = [(TABLE_FILE, &[7; 12]), ("golden.json", b"{}")];
        let rows: Vec<serde_json::Value> = bodies
            .iter()
            .enumerate()
            .map(|(i, (path, body))| {
                serde_json::json!({
                    "name": format!("files/{:04}", i + 1),
                    "path": path,
                    "size": body.len(),
                    "sha256": sha256_reader(*body).unwrap(),
                })
            })
            .collect();
        let manifest = serde_json::json!({
            "format": "ikari-reranker-coreai-manifest/1",
            "id": "ikari-reranker-test",
            "arch": "h16g",
            "min_macos": "27.0",
            "table": {"rows": 3, "cols": 2, "dtype": "fp16-le"},
            "files": rows,
        })
        .to_string();
        let mut w = Writer::new(Vec::new());
        w.append_bytes(MANIFEST_NAME, manifest.as_bytes()).unwrap();
        for (i, (_, body)) in bodies.iter().enumerate() {
            w.append_bytes(&format!("files/{:04}", i + 1), body)
                .unwrap();
        }
        let tar = dir.path().join("t.tar");
        std::fs::write(&tar, w.finish().unwrap()).unwrap();
        let v = verify(&args(tar.clone(), "h16g")).unwrap();
        assert_eq!(v.manifest_size, manifest.len() as u64);
        assert_eq!(v.tar_size, std::fs::metadata(&tar).unwrap().len());
        assert_eq!(v.files.len(), 2);
        // 表の大きさは manifest から読む。明示した値が違えば断る
        assert_eq!((v.rows, v.dim), (3, 2));
        let other_dim = Args {
            dim: Some(3),
            ..args(tar.clone(), "h16g")
        };
        assert!(verify(&other_dim).is_err());
        // 別の機種の行に貼ろうとしている
        assert!(verify(&args(tar, "h17g")).is_err());
    }
}
