//! LM の組み立て。推論の場所は 2 つ: 別プロセス（`ikari-lm-host`。ADR 0060 Q4。製品のエンジン）と、
//! 同じプロセス（feature `lm-zenz` のときだけ。なければ `LmNotBuilt`。CLI、評価、テスト）。

use super::*;

use ikari_lm::host::cage::ComputeUnits;
use ikari_lm::host::{
    HostCage, HostHealth, HostModel, HostSpec, LmIsolation, ModelHandle, host_loader,
};
use ikari_lm::{LmLoader, LmRanker, LmRankerConfig};

/// `host` が Some なら、その実行ファイルを子として起動して採点を頼む（このビルドに llama.cpp は要らない）。
/// None なら同じプロセスで動かす。
pub fn build(
    path: &Path,
    kv: &BTreeMap<String, String>,
    host: Option<&Path>,
    isolation: &LmIsolation,
) -> Result<LmParts, StackError> {
    if host.is_none() && !cfg!(feature = "lm-zenz") {
        return Err(StackError::LmNotBuilt);
    }
    // 段 2 だけを求めるモデル（自由指定）は、同じプロセスでは読まない（檻を素通りするため。ADR 0072 §4 の 2、D-4 の条件 6）
    if host.is_none() && isolation.cage == HostCage::RequireAppContainer {
        return Err(StackError::Open(
            "LM: this model needs the level-2 cage and cannot run in-process".into(),
        ));
    }
    if !path.exists() {
        return Err(StackError::LmModelNotFound(path.to_path_buf()));
    }
    let cfg = LmRankerConfig::from_kv(kv).map_err(|e| config_err("lm", e))?;
    let (loader, host) = match host {
        Some(program) => {
            // 照合済みのハンドルがあれば、それを子に渡す（パスで開き直さない。FC-3）
            let model = match &isolation.model {
                Some(handle) => handle.clone(),
                None => ModelHandle::open(path)
                    .map_err(|e| StackError::Open(format!("LM model: {e}")))?,
            };
            let (loader, health) = host_loader(HostSpec {
                program: program.to_path_buf(),
                model: HostModel::Gguf(model),
                // zenz の `gpu` を装置の要求に写す（`HostSpec::compute` の説明。`lm.compute` への改めはレーン N・A）
                compute: if cfg.gpu {
                    ComputeUnits::Gpu
                } else {
                    ComputeUnits::Cpu
                },
                limits: cfg.host.clone(),
                // 檻の段はモデルの出どころで（エンジンのモデルの解決。既定は段 1。ADR 0072 §4、§12.8）、
                // 起動の口は OS と配置で（エンジンの檻役の受け口。既定は自分で起動。ADR 0077）決まる
                cage: isolation.cage,
                launcher: isolation.launcher.clone(),
            });
            (loader, Some(health))
        }
        None => (in_process_loader(path, cfg.gpu)?, None),
    };
    // 検証用の人工の遅延（feature `dev-knobs` だけ。ADR 0065 §3.4）。製品のビルドにこの行は入らない
    #[cfg(feature = "dev-knobs")]
    let loader = ikari_lm::delay::DelayedScorer::wrap_loader(loader, cfg.debug_infer);
    let ranker = Arc::new(LmRanker::new(loader, cfg));
    let handle = Arc::new(LmWorkerHandle {
        ranker: Arc::clone(&ranker),
        host,
    });
    Ok((ranker, handle))
}

/// `LmScorer`（`LmLoader` 経由）から `LmParts` を組み立てる（ADR 0088 §6.2。feature `dev-knobs` だけ）。
/// `Reuse.lm` に渡すと、モデルを読み直さずにこの部品を使う。`LmWorkerHandle` は外から作れないので、この関数を通せば
/// `LmParts` の中の `Ranker` は常に ikari の `LmRanker` になる。人工の遅延の包みも `build` と同じに掛ける
#[cfg(feature = "dev-knobs")]
pub fn parts_from_scorer(
    loader: LmLoader,
    cfg: LmRankerConfig,
    input: ikari_lm::LmInput,
) -> LmParts {
    let loader = ikari_lm::delay::DelayedScorer::wrap_loader(loader, cfg.debug_infer);
    let ranker = Arc::new(LmRanker::with_input(loader, cfg, input));
    let handle = Arc::new(LmWorkerHandle {
        ranker: Arc::clone(&ranker),
        host: None,
    });
    (ranker, handle)
}

#[cfg(feature = "lm-zenz")]
fn in_process_loader(path: &Path, gpu: bool) -> Result<LmLoader, StackError> {
    Ok(ikari_lm::LlamaScorer::loader_with(path, gpu))
}

#[cfg(not(feature = "lm-zenz"))]
fn in_process_loader(_path: &Path, _gpu: bool) -> Result<LmLoader, StackError> {
    Err(StackError::LmNotBuilt)
}

struct LmWorkerHandle {
    ranker: Arc<LmRanker>,
    /// 別プロセスで動かしているときの、子の様子
    host: Option<Arc<HostHealth>>,
}

impl LmHandle for LmWorkerHandle {
    /// `LmRanker::warm_up`（ダミーの短い採点を1回。読み込みと Metal の初期化を済ませる）
    fn warm_up(&self) {
        self.ranker.warm_up();
    }

    fn stats(&self) -> LmStats {
        let s = self.ranker.stats();
        LmStats {
            calls: s.calls,
            timeouts: s.timeouts,
            late_hits: s.late_hits,
            loads: s.loads,
            load_failures: s.load_failures,
        }
    }

    fn is_loaded(&self) -> bool {
        self.ranker.stats().loaded
    }

    fn device(&self) -> LmDevice {
        self.ranker.device()
    }

    /// GPU の扱いとデバイスの一覧。別プロセスのときは、子の様子（起動の回数、連続失敗、断念）を足す
    fn load_note(&self) -> Option<String> {
        match (ikari_lm::log_note(), &self.host) {
            (Some(note), Some(host)) => Some(format!("{note} {}", host.log_note())),
            (None, Some(host)) => Some(host.log_note()),
            (note, None) => note,
        }
    }

    fn timings(&self) -> LmTimings {
        let t = self.ranker.timings();
        LmTimings {
            inference: t.inference,
            loads: t.loads,
        }
    }

    fn devices(&self) -> Option<String> {
        ikari_lm::devices()
    }

    fn model_unavailable(&self) -> bool {
        self.host.as_ref().is_some_and(|h| h.model_unavailable())
    }

    fn reset_health(&self) {
        if let Some(host) = &self.host {
            host.reset();
        }
    }
}
