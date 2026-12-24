//! 本家 SentencePiece 0.2.3 の口（`cpp/bridge.cc`）。読み込みと encode だけ（ADR 0089 §17 のレーン A）。
//!
//! 中身は feature `cpp` と macOS のときだけ（C++ をビルドしてリンクする。`build.rs`）。それ以外では空の crate。

#[cfg(all(feature = "cpp", target_os = "macos"))]
mod spm;

#[cfg(all(feature = "cpp", target_os = "macos"))]
pub use spm::Processor;

use std::fmt;

/// 読み込みと encode の誤り。本文（入力の文字列）やパスは入れない（固定の語）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpmError(pub &'static str);

impl fmt::Display for SpmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for SpmError {}
