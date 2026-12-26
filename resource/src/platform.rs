//! この OS の製品で、自由指定のモデルを出すか（エンジンと画面の出し分けが同じ値を読む）。
//!
//! 「取っても読めないものを出さない」ので、エンジンが読まない構成では出さない側に倒す。

/// macOS の製品で、自由指定のモデルを出すか。檻役の実装がマージされ、実機の確認が済むまでは出さない
/// （既定の判断はリードの確認待ち）
pub const MACOS_USER_MODELS_RELEASED: bool = false;

/// この OS の製品で、自由指定のモデルを出すか（コンパイル時の値。エンジンと画面の出し分けは、この 1 か所を読む）。
/// Windows は段 2 があるので出す。macOS（Apple の OS）は檻役の解放（[`MACOS_USER_MODELS_RELEASED`]）に従う。
/// ほかは段 2 が無いので出さない。開発用のビルド（テスト、`dev-knobs`）でも値は変えない（画面と食い違わせない）
pub const USER_MODELS_OFFERED: bool = if cfg!(windows) {
    true
} else if cfg!(target_vendor = "apple") {
    MACOS_USER_MODELS_RELEASED
} else {
    false
};

/// この OS で設定 `engine.lm_compute` に書ける語（ADR 0089 §8.6。エンジンの読み取りと殻の選べる値が同じ 1 か所を読む）。
/// `neural-engine` は macOS だけ。macOS の製品の画面に何を出すか（`cpu` は開発者向け）は §19 の Q2 で殻が決める
pub const fn lm_compute_choices() -> &'static [&'static str] {
    if cfg!(target_vendor = "apple") {
        &["neural-engine", "gpu", "cpu"]
    } else {
        &["gpu", "cpu"]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neural_engine_is_offered_only_on_apple() {
        assert_eq!(
            lm_compute_choices().contains(&"neural-engine"),
            cfg!(target_vendor = "apple")
        );
        assert!(lm_compute_choices().contains(&"gpu") && lm_compute_choices().contains(&"cpu"));
    }

    /// Windows は出す。macOS は解放の値に従う（既定は出さない）。ほかは出さない
    #[test]
    fn follows_release_flag_and_defaults_to_hidden() {
        const {
            assert!(
                USER_MODELS_OFFERED
                    == (cfg!(windows)
                        || (cfg!(target_vendor = "apple") && MACOS_USER_MODELS_RELEASED))
            )
        };
        if !cfg!(windows) {
            // 解放前の macOS と、段 2 の無い OS は出さない
            const {
                assert!(
                    USER_MODELS_OFFERED == MACOS_USER_MODELS_RELEASED
                        || !cfg!(target_vendor = "apple")
                )
            };
        }
    }
}
