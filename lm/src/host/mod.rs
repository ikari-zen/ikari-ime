//! LM の推論を別プロセス `ikari-lm-host` に頼む（ADR 0060 Q4）。
//!
//! - 親（エンジン）の側: [`host_loader`] が `LmRanker` に渡す `LmLoader` を作る。呼び出し側は、同じプロセスで
//!   動かすとき（`LlamaScorer::loader_with`）と同じ形で使う。子の起動、締め切り、回収（kill と wait）、
//!   連続失敗での断念は、この中で持つ。断念はメモリだけで覚える（エンジンを起動し直せば、もう一度試す）。
//! - 子の側: [`serve`] が、標準入力の要求を読んで採点し、標準出力に返す。
//! - 取り決め（枠とメッセージ）は [`proto`]。
//!
//! 子が落ちる・固まる・壊れた返事をするときは、`LmScorer::nll` が `Err` を返し、`LmRanker` は何もせずに戻る
//! （候補は辞書から作ったまま。LM は並べ替えにだけ使う）。

mod args;
pub mod cage;
pub mod container;
mod launch;
mod model;
mod os;
pub mod preset_copy;
pub mod proto;
mod scorer;
mod serve;

pub use args::{ChildArgs, parse_child_args};
pub use launch::{HostLauncher, LmIsolation};
pub use model::ModelHandle;
pub use scorer::{
    FullLoad, FullLoadOutcome, HostCage, HostHealth, HostLimits, HostModel, HostSpec, host_loader,
};
pub use serve::{ChildScoreError, ChildScorer, LaterLoad, ReadyInfo, serve, serve_child};

/// 子の実行ファイルの名前（拡張子なし）。エンジンの実行ファイルと同じフォルダに置く
pub const HOST_EXE_STEM: &str = "ikari-lm-host";

/// 子の引数: モデルのパス
pub const ARG_MODEL: &str = "--model";
/// 子の引数: GPU の扱い。[`ARG_GPU_ON`] / [`ARG_GPU_OFF`] は設定 `engine.lm_compute`（`cpu` が `off`、ほかが `on`。同じプロセスで読むときと同じ意味。
/// Metal のビルドは `off` でも GPU に載せる）。[`ARG_GPU_CPU`] は、ビルドに関わらず CPU だけで読む
/// （GPU の子が失敗し続けたあとの試し直し）
pub const ARG_GPU: &str = "--gpu";
pub const ARG_GPU_ON: &str = "on";
pub const ARG_GPU_OFF: &str = "off";
pub const ARG_GPU_CPU: &str = "cpu";

/// 子の引数: 表のモデルの ID（ADR 0089 §8.1。製品の子。値は `ikari_resource::MODELS` の ID だけ）。
/// 子は、檻役のコンテナの写し（[`container::preset_copy_dir`]。ADR 0089 §7.2）から読む（パスは受けない）。
/// Sandbox の外（開発の直の起動）だけ、自分の実行ファイルの位置から `../Resources/models/<ID>/` を読む
pub const ARG_PRESET: &str = "--preset";
/// 子の引数: 計算の装置（[`cage::ComputeUnits::word`] の語。ADR 0089 §8.1）。`--preset` と組で使う
pub const ARG_COMPUTE: &str = "--compute";
/// `--compute`・設定 `engine.lm_compute`・ranker の `lm.compute` の語（ADR 0089 §8.6、§10）
pub const COMPUTE_NEURAL_ENGINE: &str = "neural-engine";
pub const COMPUTE_GPU: &str = "gpu";
pub const COMPUTE_CPU: &str = "cpu";
/// 子の引数: モデルの形（[`cage::ModelFormKind::word`] の語。ADR 0091 §10.2）。`--preset`・`--compute` と組で必ず付ける
pub const ARG_FORM: &str = "--form";
/// 子の引数: Core AI の組の機種の語（`--form core-ai` のときだけ、必ず付ける。表と完全一致で引く。ADR 0091 §3）
pub const ARG_ARCH: &str = "--arch";
/// 子の引数: 機種の語を返すだけの起動（単独で使う。モデルを読まない。返事は [`proto::Reply::Arch`]。ADR 0091 §3）
pub const ARG_PRINT_ARCH: &str = "--print-arch";
/// 形の語（子の `--form`、檻役の [`cage::wire::KEY_FORM`]、ログ。ADR 0091 §3）
pub const FORM_CORE_ML: &str = "core-ml";
pub const FORM_CORE_AI: &str = "core-ai";

/// LM の子の檻の段 2（AppContainer）のプロファイルの名前（利用者ごとに 1 つ。インストーラの helper も同じ名前で消す）
pub const CAGE_PROFILE_NAME: &str = "io.github.ikari-zen.lm-host";

/// モデルのファイルから、段 2 の子への読み取りの許可を外す（Windows。モデルを置き換えるとき・消すときにエンジンが
/// 呼ぶ。許可が無くても成功。ADR 0072 §12.8）。ほかの OS では何もしない
pub fn revoke_cage_read(model: &std::path::Path) -> std::io::Result<()> {
    os::revoke_cage_read(model)
}

/// LM の子の檻の段 2（AppContainer）のプロファイルを消す（Windows。アンインストールのとき。無くても成功）。
/// プロファイルは利用者ごとにあり、消えるのは呼んだ利用者のものだけ（ADR 0072 §12）
#[cfg(windows)]
pub fn delete_cage_profile() -> std::io::Result<()> {
    os::delete_cage_profile()
}

/// 子の実行ファイルの名前（Windows は `.exe` つき）
pub fn host_exe_name() -> String {
    format!("{HOST_EXE_STEM}{}", std::env::consts::EXE_SUFFIX)
}

/// `SetDefaultDllDirectories` に渡す DLL 探索の範囲（ADR 0067 §4.4: system32 と自分の exe のフォルダだけ）。
/// `LOAD_LIBRARY_SEARCH_APPLICATION_DIR` (0x200) | `LOAD_LIBRARY_SEARCH_SYSTEM32` (0x800)。
pub const DLL_SEARCH_FLAGS: u32 = os::DLL_SEARCH_FLAGS;

/// 以後の DLL の読み込みを system32 と自分のフォルダに限る（ADR 0067 §4.4）。
/// 子の起動の最初（引数の解釈や他の DLL の読み込みの前）に呼ぶ。Windows 以外では何もしない。
pub fn restrict_dll_search() {
    os::restrict_dll_search();
}
