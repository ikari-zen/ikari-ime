//! 開いた辞書の組（`grammar.bin`、`system.dict`、`vectors.bin`）を、組み立て直しで使い回すための入れ物。
//!
//! 開き直すと、索引の検査と逆引き表（約 0.1 秒、約 33 MiB。ADR 0006 §16.2）の作り直しが要る。ユーザー辞書だけが
//! 変わったときは、`Arc` を渡すだけで済ませる。

use super::*;
use crate::load::open_dictionary_dir;

/// ファイルが変わったかを見る印（mtime と大きさ）。ファイルが無い・見られないときは None
pub type FileStamp = Option<(SystemTime, u64)>;

pub fn file_stamp(path: &Path) -> FileStamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// 3 ファイルは組で見る（場所や版をまたいで混ぜない。ADR 0080 §3.2）。1 つでも印が違えば、全部を開き直す
#[derive(Clone)]
pub struct DictFiles {
    dict_dir: PathBuf,
    vectors_path: PathBuf,
    stamps: [FileStamp; 3],
    pub(super) system: Arc<SystemDictionary>,
    pub(super) grammar: Arc<GrammarFile>,
    /// 組み立てが開いた `vectors.bin`。使わない構成、無い・開けないときは None（次の組み立てで、もう一度試す）
    pub(super) vectors: Option<Arc<dyn WordVectors>>,
}

impl DictFiles {
    /// `system.dict` と `grammar.bin` を開く。`vectors.bin` は組み立て（`assemble_with`）が開く。
    /// 印は開く前に取る（開いている間に差し替わったら、次の組み立てで開き直す）
    pub(super) fn open(dict_dir: &Path, vectors_path: &Path) -> Result<DictFiles, StackError> {
        let stamps = stamps(dict_dir, vectors_path);
        let loaded = open_dictionary_dir(dict_dir)?;
        Ok(DictFiles {
            dict_dir: dict_dir.to_path_buf(),
            vectors_path: vectors_path.to_path_buf(),
            stamps,
            system: loaded.dict,
            grammar: loaded.grammar,
            vectors: None,
        })
    }

    /// 同じ場所の組で、ファイルが開いたときのままか
    pub(super) fn is_current(&self, dict_dir: &Path, vectors_path: &Path) -> bool {
        self.dict_dir == dict_dir
            && self.vectors_path == vectors_path
            && self.stamps == stamps(dict_dir, vectors_path)
    }

    /// 開いてあるシステム辞書（語彙集とユーザー辞書を重ねる前）
    pub fn system(&self) -> &Arc<SystemDictionary> {
        &self.system
    }

    pub(super) fn dict_dir(&self) -> &Path {
        &self.dict_dir
    }
}

fn stamps(dict_dir: &Path, vectors_path: &Path) -> [FileStamp; 3] {
    [
        file_stamp(&dict_dir.join(SYSTEM_DICT_FILE_NAME)),
        file_stamp(&dict_dir.join(GRAMMAR_FILE_NAME)),
        file_stamp(vectors_path),
    ]
}
