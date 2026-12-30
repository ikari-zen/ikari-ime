//! デバッグの出力（`OutputDebugStringW`。DebugView などで読む）。
//!
//! **入力された文字列を出さない**（プライバシーの方針）。受けるのは `&'static str`（コードに書いた固定の文）と
//! HRESULT の値だけにして、入力の内容や周辺テキストを渡せない形にしている。
//!
//! 開発用の口（feature `dev-knobs`）のビルドだけが出す。製品のビルドでは、出す処理も文字列も入れない（すべて何もしない関数）。

use windows_core::HRESULT;

/// 入力スコープの 1 つの読み方の結果（診断用。#369。数値と固定の文だけで、欄の内容は持たない）
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopeOutcome {
    /// 読めた入力スコープの値（空のこともある）
    Scopes(Vec<i32>),
    /// 値が付いていない（VARIANT の型。`VT_EMPTY` は 0）
    NotSet { vt: u16 },
    /// 読めなかった。`step` は失敗した呼び出しの名前
    Failed { step: &'static str, hr: HRESULT },
    /// 値（入力スコープの実体）はあるのに、中身が読めなかった（BA-02。secure として扱う）。`step` は失敗した呼び出しの名前
    PresentUnreadable { step: &'static str, hr: HRESULT },
    /// 先の読み方で読めたので、試していない
    Skipped,
}

/// 入力スコープの読み取りの診断の 1 件（#369）
#[cfg_attr(not(feature = "dev-knobs"), allow(dead_code))]
pub struct ScopeDiag<'a> {
    /// 読んだ範囲（`selection` か `start`）。範囲が取れなければ `none`
    pub range: &'static str,
    /// `ITfContext::GetAppProperty`（アプリのプロパティ。Mozc と同じ読み方）
    pub app: &'a ScopeOutcome,
    /// `ITfContext::GetProperty`（以前の読み方。TIP のプロパティの置き場所）
    pub tip: &'a ScopeOutcome,
    /// 文脈の `GUID_COMPARTMENT_KEYBOARD_DISABLED`・`GUID_COMPARTMENT_EMPTYCONTEXT` の値（DISABLED は secure の判定に使う。EMPTYCONTEXT は読むだけ）
    pub disabled: Option<i32>,
    pub empty: Option<i32>,
}

/// 候補窓への 1 回の送りの診断（ADR 0062 §9.2。数値と固定の語だけで、候補の文字は持たない）。
/// `dbgcap` の行と候補窓のログを `seq` で突き合わせる。
#[cfg_attr(not(feature = "dev-knobs"), allow(dead_code))]
pub struct CandidateDiag {
    /// `show`、`move`、`hide`
    pub op: &'static str,
    /// 送れたか
    pub sent: bool,
    /// 送った最後の `seq`（つながっていなければ `None`）
    pub seq: Option<u64>,
    /// 決めた上下（`below`、`above`。送れなかった・決めていなければ `None`）
    pub side: Option<&'static str>,
    /// アンカーの出どころ（`client`、`last-known`、`mouse-screen`。新しく決めたときだけ）
    pub source: Option<&'static str>,
    /// 固定したアンカーの矩形（物理の画面座標。x、y、幅、高さ）と倍率
    pub anchor: Option<([f64; 4], f64)>,
    /// `GetTextExt` の `clipped`（アンカーを新しく取ったときだけ）
    pub clipped: Option<bool>,
}

#[cfg(feature = "dev-knobs")]
mod on {
    use super::{CandidateDiag, ScopeDiag, ScopeOutcome};
    use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
    use windows_core::{HRESULT, HSTRING};

    /// 出力の先頭（DebugView で絞り込むため）
    const PREFIX: &str = "ikari-tip: ";

    fn write(line: &str) {
        let text = HSTRING::from(line);
        // SAFETY: `text` は NUL で終わる UTF-16（HSTRING が保証する）で、呼び出しの間生きている。
        unsafe { OutputDebugStringW(&text) };
    }

    /// 固定の文を 1 行出す。
    pub fn event(message: &'static str) {
        write(&format!("{PREFIX}{message}\n"));
    }

    /// 失敗を、場所の文と HRESULT の値で出す（誤りの文面は OS の言語に依存するので出さない）。
    pub fn error(message: &'static str, error: &windows_core::Error) {
        hresult(message, error.code());
    }

    /// compartment の変更の通知 1 件（診断用。#371）。`scope` はどちらの compartment に届いたか（`thread` か `global`）、
    /// 種類と結果は固定の文、値は compartment の数値（入力の内容ではない）。
    pub fn compartment(
        scope: &'static str,
        kind: &'static str,
        value: Option<i32>,
        outcome: &'static str,
    ) {
        write(&format!(
            "{PREFIX}OnChange {scope} {kind} value={} {outcome}\n",
            number(value)
        ));
    }

    fn number(value: Option<i32>) -> String {
        value.map_or_else(|| "none".to_owned(), |v| v.to_string())
    }

    /// 前回出した入力モードの compartment の値（打鍵のたびに同じ行を出さないため）
    static LAST_MODE_VALUES: std::sync::Mutex<Option<[Option<i32>; 4]>> =
        std::sync::Mutex::new(None);

    /// 入力モードの compartment の今の値（スレッドの OPENCLOSE・CONVERSION、グローバルの OPENCLOSE・CONVERSION）を、
    /// 前回と違うときだけ 1 行出す（診断用。#371。通知が来なくても値が変わったかを、次の打鍵で見るため）
    pub fn mode_values(values: [Option<i32>; 4]) {
        let Ok(mut last) = LAST_MODE_VALUES.lock() else {
            return;
        };
        if *last == Some(values) {
            return;
        }
        *last = Some(values);
        let [thread_open, thread_conv, global_open, global_conv] = values.map(number);
        write(&format!(
            "{PREFIX}mode values thread open={thread_open} conv={thread_conv} global open={global_open} conv={global_conv}\n"
        ));
    }

    /// 前回出した版の違い（打鍵のたびに同じ行を出さないため）
    static LAST_VERSION_SKEW: std::sync::Mutex<Option<(String, String)>> =
        std::sync::Mutex::new(None);

    /// TIP の版とエンジンの版が違うとき、前回と違う組だけ 1 行出す（診断用。#398）。
    /// 版は `shell-core` が出してよい文字だけにした文字列（入力の内容ではない）。動きは変えない（共存する）
    pub fn version_skew(shell: &str, engine: &str) {
        let Ok(mut last) = LAST_VERSION_SKEW.lock() else {
            return;
        };
        let pair = (shell.to_owned(), engine.to_owned());
        if last.as_ref() == Some(&pair) {
            return;
        }
        write(&format!(
            "{PREFIX}version skew tip={shell} engine={engine}\n"
        ));
        *last = Some(pair);
    }

    /// パイプの相手を本物のエンジンでないとして拒んだ（#409）。`reason` は理由の種類の固定の文だけ
    /// （相手のパスは利用者名を含みうるので出さない）
    pub fn peer_rejected(reason: &'static str) {
        write(&format!("{PREFIX}engine peer rejected reason={reason}\n"));
    }

    /// 入った先のプロセスの種類（ADR 0067 §5）。`kind` は `ProcessKind::as_str` の固定の語だけ（値の詳細は出さない）
    pub fn process_kind(kind: &'static str) {
        write(&format!("{PREFIX}process kind={kind}\n"));
    }

    /// `VK_PACKET` の押下 1 回（#891）。`kind` は組み立ての結果の固定の語、`units` は UTF-16 の単位の数（文字は出さない）
    pub fn packet(test: bool, units: usize, kind: &'static str) {
        write(&format!(
            "{PREFIX}packet test={} units={units} kind={kind}\n",
            u8::from(test)
        ));
    }

    /// 候補窓への送り（ADR 0062 §9.2）。行の頭は `show candidates` などのまま（前の段の手順書と同じ語）
    pub fn candidates(diag: &CandidateDiag) {
        let anchor = diag.anchor.map_or_else(
            || "none".to_owned(),
            |([x, y, w, h], scale)| format!("{x:.0},{y:.0},{w:.0},{h:.0} scale={scale:.2}"),
        );
        write(&format!(
            "{PREFIX}{} candidates sent={} seq={} side={} source={} clipped={} anchor={anchor}\n",
            diag.op,
            u8::from(diag.sent),
            diag.seq
                .map_or_else(|| "none".to_owned(), |seq| seq.to_string()),
            diag.side.unwrap_or("none"),
            diag.source.unwrap_or("none"),
            diag.clipped.map_or("none", |c| if c { "1" } else { "0" }),
        ));
    }

    /// HRESULT を出す。
    pub fn hresult(message: &'static str, code: HRESULT) {
        // HRESULT は符号つきの 32 ビット。16 進で読むのが通例なので、ビット列のまま出す
        write(&format!("{PREFIX}{message} (hr=0x{:08X})\n", code.0 as u32));
    }

    impl std::fmt::Display for ScopeOutcome {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Scopes(list) => write!(f, "scopes{list:?}"),
                Self::NotSet { vt } => write!(f, "not-set(vt={vt})"),
                Self::Failed { step, hr } => write!(f, "failed({step} hr=0x{:08X})", hr.0 as u32),
                Self::PresentUnreadable { step, hr } => {
                    write!(f, "present-unreadable({step} hr=0x{:08X})", hr.0 as u32)
                }
                Self::Skipped => f.write_str("skipped"),
            }
        }
    }

    /// 前回出した入力スコープの診断の行（同じ行を打鍵のたびに出さないため。最初の 1 回は必ず出る）
    static LAST_SCOPE_LINE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

    /// 入力スコープの読み取りの結果を、前回と違うときだけ 1 行出す（空や失敗のときも出す）。secure の判定の調査用
    pub fn input_scope(diag: &ScopeDiag<'_>) {
        let line = format!(
            "{PREFIX}input scope path=key range={} app={} tip={} disabled={} empty={}\n",
            diag.range,
            diag.app,
            diag.tip,
            number(diag.disabled),
            number(diag.empty),
        );
        let Ok(mut last) = LAST_SCOPE_LINE.lock() else {
            return;
        };
        if last.as_deref() == Some(line.as_str()) {
            return;
        }
        write(&line);
        *last = Some(line);
    }
}

#[cfg(feature = "dev-knobs")]
pub use on::*;

#[cfg(not(feature = "dev-knobs"))]
mod off {
    use super::{CandidateDiag, ScopeDiag};

    pub fn candidates(_diag: &CandidateDiag) {}

    pub fn event(_message: &'static str) {}

    pub fn error(_message: &'static str, _error: &windows_core::Error) {}

    pub fn compartment(
        _scope: &'static str,
        _kind: &'static str,
        _value: Option<i32>,
        _outcome: &'static str,
    ) {
    }

    pub fn mode_values(_values: [Option<i32>; 4]) {}

    pub fn version_skew(_shell: &str, _engine: &str) {}

    pub fn peer_rejected(_reason: &'static str) {}

    pub fn process_kind(_kind: &'static str) {}

    pub fn packet(_test: bool, _units: usize, _kind: &'static str) {}

    pub fn input_scope(_diag: &ScopeDiag<'_>) {}
}

#[cfg(not(feature = "dev-knobs"))]
pub use off::*;
