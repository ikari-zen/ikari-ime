//! 総額（cost + penalty）から penalty を決める純関数。除外の印（`IME_EXCLUDED`）の規則をここに置く（ADR 0087 §3.1）。
//!
//! `ikari-core`（`dev-knobs` の上書き層）と `ikari-dict-builder`（`dev-knobs` の書き戻し）が同じ計算を使う。

use std::fmt;

use crate::IME_EXCLUDED;

/// 目標の総額（cost + penalty）から penalty を決められないとき
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetError {
    /// `target - cost` が i16 に収まらない
    OutOfRange { cost: i16, target: i32 },
    /// `target - cost` が `IME_EXCLUDED`（i16::MAX）になる。その値は「変換では使わない」の印なので使えない
    ExcludedMarker { cost: i16, target: i32 },
}

impl fmt::Display for TargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TargetError::OutOfRange { cost, target } => write!(
                f,
                "target total {target} needs penalty {} (cost {cost}), which does not fit in i16",
                i64::from(*target) - i64::from(*cost)
            ),
            TargetError::ExcludedMarker { cost, target } => write!(
                f,
                "target total {target} with cost {cost} would make penalty {IME_EXCLUDED}, the excluded marker"
            ),
        }
    }
}

impl std::error::Error for TargetError {}

/// 総額（cost + penalty）が `target` になる penalty。純関数（dict-builder の書き戻しも同じ計算を使う）。
/// 総額 = cost + penalty（飽和前）。複合語加点と辺の規則は含まない。
/// ラティスのノードの cost は `cost.saturating_add(penalty)` で i16 に飽和するので、`target` 自体も i16 の範囲に限る
/// （届かない総額を通さない）。負の penalty はそのまま通す。
/// 目標が i16 の範囲外、または penalty が i16 に収まらないときは `OutOfRange`、penalty が `IME_EXCLUDED` と同じ値になるときは
/// `ExcludedMarker`（目標 32767 は、cost が 0 なら penalty が 32767 になるので `ExcludedMarker`、それ以外は penalty の規則で決まる）
pub fn penalty_for_target_total(cost: i16, target: i32) -> Result<i16, TargetError> {
    if i16::try_from(target).is_err() {
        return Err(TargetError::OutOfRange { cost, target });
    }
    let penalty = target
        .checked_sub(i32::from(cost))
        .and_then(|p| i16::try_from(p).ok())
        .ok_or(TargetError::OutOfRange { cost, target })?;
    if penalty == IME_EXCLUDED {
        return Err(TargetError::ExcludedMarker { cost, target });
    }
    Ok(penalty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn penalty_is_target_minus_cost() {
        assert_eq!(penalty_for_target_total(1000, 1500), Ok(500));
        assert_eq!(penalty_for_target_total(1000, 1000), Ok(0));
        // 負の penalty（総額が cost より小さい）
        assert_eq!(penalty_for_target_total(1000, 400), Ok(-600));
        // 負の総額
        assert_eq!(penalty_for_target_total(200, -300), Ok(-500));
        assert_eq!(penalty_for_target_total(-200, -300), Ok(-100));
    }

    #[test]
    fn i16_edges() {
        // 下端 -32768
        assert_eq!(penalty_for_target_total(0, -32768), Ok(i16::MIN));
        assert_eq!(penalty_for_target_total(100, -32668), Ok(i16::MIN));
        assert!(matches!(
            penalty_for_target_total(0, -32769),
            Err(TargetError::OutOfRange { .. })
        ));
        // 上端: 32767 は除外の印と同じなので使えない。32766 は通る
        assert_eq!(penalty_for_target_total(0, 32766), Ok(32766));
        assert!(matches!(
            penalty_for_target_total(0, 32767),
            Err(TargetError::ExcludedMarker { .. })
        ));
        assert!(matches!(
            penalty_for_target_total(0, 32768),
            Err(TargetError::OutOfRange { .. })
        ));
        // cost が負でも差が i16 を超えれば範囲外
        assert!(matches!(
            penalty_for_target_total(-1000, 32000),
            Err(TargetError::OutOfRange { .. })
        ));
        assert!(matches!(
            penalty_for_target_total(i16::MAX, i32::MIN),
            Err(TargetError::OutOfRange { .. })
        ));
    }

    #[test]
    fn target_itself_must_fit_in_i16() {
        // cost 10000・目標 40000: penalty 30000 は収まるが、総額が i16 に届かない
        assert!(matches!(
            penalty_for_target_total(10000, 40000),
            Err(TargetError::OutOfRange { .. })
        ));
        assert!(matches!(
            penalty_for_target_total(-10000, -40000),
            Err(TargetError::OutOfRange { .. })
        ));
        // 目標 32767 は penalty の規則で決まる
        assert_eq!(penalty_for_target_total(10000, 32767), Ok(22767));
        assert!(matches!(
            penalty_for_target_total(0, 32767),
            Err(TargetError::ExcludedMarker { .. })
        ));
        // cost が負で penalty が 32767 になる
        assert!(matches!(
            penalty_for_target_total(-1000, 31767),
            Err(TargetError::ExcludedMarker { .. })
        ));
    }

    #[test]
    fn display_mentions_the_numbers() {
        let e = penalty_for_target_total(0, 40000).unwrap_err().to_string();
        assert!(e.contains("40000"), "{e}");
    }
}
