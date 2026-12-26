//! LM の組み立て。推論の場所は 2 つ: 別プロセス（`ikari-lm-host`。ADR 0060 Q4。製品のエンジン）と、
//! 同じプロセス（feature `lm-zenz` のときだけ。なければ `LmNotBuilt`。CLI、評価、テスト）。

use super::*;

use ikari_lm::host::cage::{ComputeUnits, ModelFormKind};
use ikari_lm::host::{
    HostCage, HostHealth, HostModel, HostSpec, LmIsolation, ModelHandle, host_loader,
};
use ikari_lm::{LmInput, LmLoader, LmRanker, LmRankerConfig};
use ikari_resource::{ModelProfileKind, ModelSpec, RerankerProfile, core_ai_package};

/// 表の reranker の、装置の既定（設定が無いとき。ADR 0089 §8.6 の macOS の製品の既定）
const PRESET_DEFAULT_COMPUTE: ComputeUnits = ComputeUnits::NeuralEngine;

/// `host` が Some なら、その実行ファイルを子として起動して採点を頼む（このビルドに llama.cpp は要らない）。
/// None なら同じプロセスで動かす。
pub fn build(
    path: &Path,
    kv: &BTreeMap<String, String>,
    host: Option<&Path>,
    isolation: &LmIsolation,
) -> Result<LmParts, StackError> {
    if let Some(spec) = isolation.preset {
        return build_preset(spec, kv, host, isolation);
    }
    // ikari-reranker のモデルのディレクトリ（評価と CLI の `--lm`。ADR 0089 §8.7）は同じプロセスで読む
    if host.is_none() && path.is_dir() {
        return build_reranker_in_process(path, kv);
    }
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
        preset: None,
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
        preset: None,
    });
    (ranker, handle)
}

/// 表のモデル（ikari-reranker。ADR 0089 §8）を子で動かす。子には表の ID と装置だけを送り、生の入力（左文脈と読み）で
/// 頼む。同じプロセスでの読み込み（`lm-reranker`）はまだ無い（子だけ）
fn build_preset(
    spec: &'static ModelSpec,
    kv: &BTreeMap<String, String>,
    host: Option<&Path>,
    isolation: &LmIsolation,
) -> Result<LmParts, StackError> {
    let ModelProfileKind::Reranker(profile) = spec.profile else {
        return Err(StackError::Open(
            "LM: the preset model is not a reranker".into(),
        ));
    };
    let Some(program) = host else {
        return Err(StackError::LmNotBuilt);
    };
    let mut cfg = LmRankerConfig::from_kv(kv).map_err(|e| config_err("lm", e))?;
    apply_reranker_profile(&mut cfg, &profile, kv);
    // 子の冷えた読み込みは十数秒〜。読み込み中は変換を待たせない
    cfg.no_wait_while_loading = true;
    let compute = kv
        .get(lm_keys::COMPUTE)
        .and_then(|w| ComputeUnits::from_word(w))
        .unwrap_or(PRESET_DEFAULT_COMPUTE);
    let (loader, health) = host_loader(HostSpec {
        program: program.to_path_buf(),
        model: HostModel::Preset(spec),
        compute,
        limits: cfg.host.clone(),
        cage: isolation.cage,
        launcher: isolation.launcher.clone(),
    });
    #[cfg(feature = "dev-knobs")]
    let loader = ikari_lm::delay::DelayedScorer::wrap_loader(loader, cfg.debug_infer);
    let ranker = Arc::new(LmRanker::with_input(loader, cfg, LmInput::Raw));
    let handle = Arc::new(LmWorkerHandle {
        ranker: Arc::clone(&ranker),
        host: Some(health),
        preset: Some(spec),
    });
    Ok((ranker, handle))
}

/// 同じプロセスで ikari-reranker を読む（feature `lm-reranker`、macOS だけ）。表の行はディレクトリの名前（表の ID）で
/// 引く（表に無い名前は誤り。入出力の版は読み込みで照らす）
fn build_reranker_in_process(
    dir: &Path,
    kv: &BTreeMap<String, String>,
) -> Result<LmParts, StackError> {
    #[cfg(all(feature = "lm-reranker", target_vendor = "apple"))]
    {
        let spec = reranker_spec_for_dir(dir)?;
        let ModelProfileKind::Reranker(profile) = spec.profile else {
            return Err(StackError::Open("LM: not a reranker row".into()));
        };
        let mut cfg = LmRankerConfig::from_kv(kv).map_err(|e| config_err("lm", e))?;
        apply_reranker_profile(&mut cfg, &profile, kv);
        let compute = kv
            .get(lm_keys::COMPUTE)
            .and_then(|w| ComputeUnits::from_word(w))
            .unwrap_or(PRESET_DEFAULT_COMPUTE);
        let loader = ikari_lm::reranker::in_process_loader(spec, dir.to_path_buf(), compute);
        #[cfg(feature = "dev-knobs")]
        let loader = ikari_lm::delay::DelayedScorer::wrap_loader(loader, cfg.debug_infer);
        let ranker = Arc::new(LmRanker::with_input(loader, cfg, LmInput::Raw));
        let handle = Arc::new(LmWorkerHandle {
            ranker: Arc::clone(&ranker),
            host: None,
            preset: None,
        });
        Ok((ranker, handle))
    }
    #[cfg(not(all(feature = "lm-reranker", target_vendor = "apple")))]
    {
        let _ = (dir, kv);
        Err(StackError::Open(
            "LM: this build has no ikari-reranker (build with the `lm-reranker` feature on macOS)"
                .into(),
        ))
    }
}

/// ディレクトリの名前（表の ID）から、表の reranker の行を引く。表に無い名前や reranker でない行は明示の誤り
/// （別の行で黙って読まない）
#[cfg(any(test, all(feature = "lm-reranker", target_vendor = "apple")))]
fn reranker_spec_for_dir(dir: &Path) -> Result<&'static ModelSpec, StackError> {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    ikari_resource::models::model_by_id(name)
        .filter(|s| matches!(s.profile, ModelProfileKind::Reranker(_)))
        .ok_or_else(|| {
            StackError::Open(format!(
                "LM: the directory name `{name}` is not a reranker id in the model table"
            ))
        })
}

/// 左文脈の末尾の文字数のキー（`LmRankerConfig::from_kv` が読む。`lm_keys` の契約の外）
const CONTEXT_CHARS_KEY: &str = "lm.context_chars";

/// 表の reranker の行の値を、設定（`lm.*`）で指定されていない欄に入れる。候補の数は reranker の上限を超えない
fn apply_reranker_profile(
    cfg: &mut LmRankerConfig,
    profile: &RerankerProfile,
    kv: &BTreeMap<String, String>,
) {
    if !kv.contains_key(lm_keys::ALPHA) {
        cfg.alpha = profile.alpha;
    }
    if !kv.contains_key(lm_keys::MAX_CANDIDATES) {
        cfg.max_candidates = profile.max_candidates;
    }
    if kv.contains_key(CONTEXT_CHARS_KEY) {
        // 明示の値でも、モデルが学習した長さ（40）より短くは切らない
        cfg.context_chars = cfg
            .context_chars
            .max(ikari_resource::models::RERANKER_LEFT_CONTEXT_CHARS);
    } else {
        // 生の入力で送る（鍵にする）左文脈の末尾（ADR 0089 §8.2 の 1）
        cfg.context_chars = profile.left_send_chars;
    }
    cfg.max_candidates = cfg
        .max_candidates
        .min(ikari_resource::models::RERANKER_MAX_CANDIDATES_LIMIT);
    if !kv.contains_key(lm_keys::HOST_READY_MS) {
        cfg.host.ready_deadline = Duration::from_millis(u64::from(profile.ready_deadline_ms));
    }
    cfg.host.full_load_deadline = Duration::from_millis(u64::from(profile.full_load_deadline_ms));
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
    /// 子で動かす表のモデルの行
    preset: Option<&'static ModelSpec>,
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
            not_scored: s.not_scored,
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

    fn gave_up(&self) -> bool {
        match &self.host {
            Some(h) => h.gave_up(),
            // 同じプロセスで読むとき（zenz の開発用）は監督が無い。読み込みに失敗していて、まだ載っていなければ失敗
            None => !self.ranker.stats().loaded && self.ranker.stats().load_failures > 0,
        }
    }

    fn reset_health(&self) {
        // 直前の失敗の塞ぎ（`load_retry`）も解く。付け直された口で、すぐ読み込みを試せるように
        self.ranker.retry_load_now();
        if let Some(host) = &self.host {
            host.reset();
        }
    }

    fn core_ai_replaced(&self) {
        if let Some(host) = &self.host {
            host.core_ai_replaced();
        }
    }

    fn hold(&self, wait: Duration) -> bool {
        self.ranker.hold(wait)
    }

    fn resume(&self) {
        self.ranker.resume();
    }

    fn full_load(&self) -> Option<crate::LmFullLoad> {
        self.host.as_ref().and_then(|h| h.full_load())
    }

    fn form(&self) -> Option<ModelFormKind> {
        self.host.as_ref().and_then(|h| h.form())
    }

    fn form_fallback(&self) -> Option<&'static str> {
        self.host.as_ref().and_then(|h| h.form_fallback())
    }

    fn arch(&self) -> Option<String> {
        self.host.as_ref().and_then(|h| h.arch())
    }

    fn core_ai(&self) -> Option<LmCoreAi> {
        let present = self.host.as_ref()?.core_ai_present();
        core_ai_of(self.preset?, self.arch().as_deref(), present)
    }
}

/// 組の様子。機種の語が分からないうちは、表が空のとき（どの機種にも組が無い）だけ答える
fn core_ai_of(spec: &ModelSpec, arch: Option<&str>, present: Option<bool>) -> Option<LmCoreAi> {
    if spec.core_ai.is_empty() {
        return Some(LmCoreAi::NoPackage);
    }
    if core_ai_package(spec, arch?).is_none() {
        return Some(LmCoreAi::NoPackage);
    }
    present.map(|p| {
        if p {
            LmCoreAi::Fetched
        } else {
            LmCoreAi::NotFetched
        }
    })
}

#[cfg(test)]
mod preset_tests {
    use super::*;
    use ikari_resource::models::{RERANKER_130M_R1_ID, RERANKER_MAX_CANDIDATES_LIMIT, model_by_id};

    fn reranker() -> &'static ModelSpec {
        model_by_id(RERANKER_130M_R1_ID).unwrap()
    }

    fn isolation() -> LmIsolation {
        LmIsolation {
            preset: Some(reranker()),
            ..LmIsolation::default()
        }
    }

    fn kv(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn a_preset_model_needs_the_child() {
        let err = build(Path::new(""), &kv(&[]), None, &isolation());
        assert!(matches!(err, Err(StackError::LmNotBuilt)));
    }

    /// 子は最初の要求で起こす（ここでは起こさない）。パスが無くても、表のモデルは組み立てられる
    #[test]
    fn a_preset_model_is_built_with_the_child_and_without_a_path() {
        let (ranker, handle) = build(
            Path::new("/nonexistent"),
            &kv(&[]),
            Some(Path::new("/nonexistent/ikari-lm-host")),
            &isolation(),
        )
        .unwrap();
        assert!(!handle.is_loaded());
        assert!(!handle.model_unavailable());
        drop(ranker);
    }

    /// 子を起こす前は、形も理由も分からない。表に組が無いことだけは分かる
    #[test]
    fn the_form_is_unknown_before_the_child_starts() {
        let host = Some(Path::new("/nonexistent/ikari-lm-host"));
        let (_ranker, h) = build(Path::new(""), &kv(&[]), host, &isolation()).unwrap();
        assert_eq!((h.form(), h.form_fallback(), h.arch()), (None, None, None));
        assert_eq!(h.core_ai(), Some(LmCoreAi::NoPackage));
    }

    #[test]
    fn the_core_ai_state_follows_the_table_the_arch_and_the_answer() {
        use ikari_resource::{CoreAiPackage, EmbeddingTable, ManifestPin, ModelSource};
        const PACKAGE: CoreAiPackage = CoreAiPackage {
            arch: "h16g",
            source: ModelSource::File { url: "", host: "" },
            manifest: ManifestPin {
                sha256: "",
                size: 0,
            },
            table: EmbeddingTable {
                path: "t",
                rows: 1,
                dim: 1,
            },
        };
        let mut spec = *reranker();
        spec.core_ai = &[PACKAGE];
        for (arch, present, want) in [
            (None, None, None),
            (None, Some(true), None),
            (Some("h17g"), None, Some(LmCoreAi::NoPackage)),
            (Some("h16g"), None, None),
            (Some("h16g"), Some(false), Some(LmCoreAi::NotFetched)),
            (Some("h16g"), Some(true), Some(LmCoreAi::Fetched)),
        ] {
            assert_eq!(
                core_ai_of(&spec, arch, present),
                want,
                "{arch:?} {present:?}"
            );
        }
    }

    #[test]
    fn the_directory_name_must_be_a_reranker_id() {
        let ok = reranker_spec_for_dir(Path::new("/x/models").join(RERANKER_130M_R1_ID).as_path());
        assert_eq!(ok.unwrap().id, RERANKER_130M_R1_ID);
        for bad in ["/x/models/alpha", "/x/models/zenz-v3.2-small", "/"] {
            assert!(
                matches!(
                    reranker_spec_for_dir(Path::new(bad)),
                    Err(StackError::Open(_))
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_settings_win_over_the_row_for_ready_deadline_and_context() {
        let ModelProfileKind::Reranker(profile) = reranker().profile else {
            unreachable!();
        };
        let mut cfg = LmRankerConfig::default();
        apply_reranker_profile(&mut cfg, &profile, &kv(&[]));
        assert_eq!(cfg.context_chars, profile.left_send_chars);
        assert_eq!(
            cfg.host.ready_deadline,
            Duration::from_millis(u64::from(profile.ready_deadline_ms))
        );
        let kv = kv(&[(lm_keys::HOST_READY_MS, "1234"), (CONTEXT_CHARS_KEY, "40")]);
        let mut cfg = LmRankerConfig::from_kv(&kv).unwrap();
        apply_reranker_profile(&mut cfg, &profile, &kv);
        assert_eq!(cfg.host.ready_deadline, Duration::from_millis(1234));
        assert_eq!(cfg.context_chars, 40);
    }

    #[test]
    fn an_explicit_short_context_is_raised_to_the_models_trained_length() {
        use ikari_resource::models::RERANKER_LEFT_CONTEXT_CHARS;
        let ModelProfileKind::Reranker(profile) = reranker().profile else {
            unreachable!();
        };
        for (given, want) in [("10", RERANKER_LEFT_CONTEXT_CHARS), ("90", 90)] {
            let kv = kv(&[(CONTEXT_CHARS_KEY, given)]);
            let mut cfg = LmRankerConfig::from_kv(&kv).unwrap();
            apply_reranker_profile(&mut cfg, &profile, &kv);
            assert_eq!(cfg.context_chars, want, "{given}");
        }
    }

    #[test]
    fn the_reranker_row_fills_what_the_settings_leave_out() {
        let ModelProfileKind::Reranker(profile) = reranker().profile else {
            unreachable!("the reranker row has a reranker profile");
        };
        let mut cfg = LmRankerConfig::default();
        apply_reranker_profile(&mut cfg, &profile, &kv(&[]));
        assert_eq!(cfg.alpha, profile.alpha);
        assert_eq!(cfg.max_candidates, profile.max_candidates);
        assert_eq!(
            cfg.host.full_load_deadline,
            Duration::from_millis(u64::from(profile.full_load_deadline_ms))
        );
        // 設定の値を優先し、候補の数は reranker の上限を超えない
        let mut cfg = LmRankerConfig {
            alpha: 1.5,
            max_candidates: 100,
            ..LmRankerConfig::default()
        };
        apply_reranker_profile(
            &mut cfg,
            &profile,
            &kv(&[(lm_keys::ALPHA, "1.5"), (lm_keys::MAX_CANDIDATES, "100")]),
        );
        assert_eq!(cfg.alpha, 1.5);
        assert_eq!(cfg.max_candidates, RERANKER_MAX_CANDIDATES_LIMIT);
    }
}
