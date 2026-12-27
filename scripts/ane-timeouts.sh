#!/bin/bash
# 統合ログを読んで、ANE（AppleH16ANEInterface）のタイムアウトの行を数える開発の道具（Core AI の M・L で 0 回、の確認用）。
# ANE を動かさない、モデルを実行しない、プロセスを起こさない・止めない、設定やユーザーデータを変えない。ログを読むだけ。
#
#   scripts/ane-timeouts.sh --last 30m
#   scripts/ane-timeouts.sh --start "2026-12-27 09:00:00" --end "2026-12-27 10:00:00"
#   scripts/ane-timeouts.sh --self-test      固定のログ（scripts/testdata/ane-timeouts/）で数え方を確かめる
#
# 出力の 1 行目: RESULT=zero / RESULT=nonzero count=N / RESULT=unmeasured reason=…
# 終了コード: 0 = zero、1 = nonzero、2 = unmeasured（測れていない）、3 = 使い方の誤り
# 重い: log show は 24 時間で約 4 分かかる。期間の既定は持たない。測定の直後に引くこと（default/info のログは日をまたいで残る保証がない）。
set -uo pipefail

readonly LOG_BIN="/usr/bin/log" # zsh の組み込みの log と衝突しないよう絶対パスで呼ぶ
readonly ANE_SENDER="AppleH16ANEInterface"
readonly LM_HOST="ikari-lm-host"
readonly PREDICATE="sender == \"$ANE_SENDER\" OR process == \"$LM_HOST\""
readonly SAMPLE_LINES=5
readonly SAMPLE_WIDTH=160
readonly EXIT_ZERO=0 EXIT_NONZERO=1 EXIT_UNMEASURED=2 EXIT_USAGE=3
readonly DATA_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/testdata/ane-timeouts"

usage() {
  echo "使い方: $0 --last <例 30m> | --start <日時> --end <日時> | --self-test" >&2
  exit "$EXIT_USAGE"
}

# 入力ファイル（log show --style compact の出力）を数える。出力: 「ane=N timeout=N lmhost=N」のあと、サンプル行（TAB 区切りで後ろに付ける）
count_file() {
  awk -v width="$SAMPLE_WIDTH" -v max="$SAMPLE_LINES" '
    # 形式: 「日付 時刻 種別 プロセス[pid:tid] (送り元) メッセージ」。数える対象は、プロセスが kernel で送り元が ANE の行だけ（log 自身や他のプロセスの行は入れない）
    $4 ~ /^kernel\[[0-9]+:[0-9a-f]+\]$/ && $5 == "(AppleH16ANEInterface)" {
      ane++
      if (index($0, "SyncRequest timed out") || index($0, "RequestTimedout")) {
        timeout++
        if (shown < max) { shown++; s = $0; sub(/^[^ ]+ [^ ]+ +[^ ]+ +/, "", s); samples = samples "\n  " substr($1 " " $2, 1, 23) " " substr(s, 1, width) }
      }
      next
    }
    $4 ~ /^ikari-lm-host\[/ { lm++ }
    END { printf "ane=%d timeout=%d lmhost=%d%s\n", ane, timeout, lm, samples }
  ' "$1"
}

# 判定。引数: 入力ファイル、期間の表記、log の終了コード。RESULT 行と内訳を出して終了コードを返す
judge() {
  local file="$1" period="$2" log_exit="$3" out ane timeout lm
  if [[ "$log_exit" -ne 0 ]]; then
    echo "RESULT=unmeasured reason=log_exit_$log_exit"; return "$EXIT_UNMEASURED"
  fi
  if [[ ! -s "$file" ]]; then
    echo "RESULT=unmeasured reason=empty_output"; return "$EXIT_UNMEASURED"
  fi
  out="$(count_file "$file")"
  ane="$(sed -n '1s/.*ane=\([0-9]*\).*/\1/p' <<<"$out")"
  timeout="$(sed -n '1s/.*timeout=\([0-9]*\).*/\1/p' <<<"$out")"
  lm="$(sed -n '1s/.*lmhost=\([0-9]*\).*/\1/p' <<<"$out")"
  if [[ -z "$ane" || "$ane" -eq 0 ]]; then
    echo "RESULT=unmeasured reason=no_ane_kernel_lines"
  elif [[ "$timeout" -eq 0 ]]; then
    echo "RESULT=zero"
  else
    echo "RESULT=nonzero count=$timeout"
  fi
  echo "期間: $period"
  echo "ANE カーネル行数: ${ane:-0}"
  echo "timed out 行数: ${timeout:-0}"
  echo "ikari-lm-host の行数（要求元の参考。判定には使わない）: ${lm:-0}"
  if [[ "${timeout:-0}" -gt 0 ]]; then
    echo "timed out 行の先頭 $SAMPLE_LINES 行まで:"
    sed '1d' <<<"$out"
  fi
  if [[ -z "$ane" || "$ane" -eq 0 ]]; then return "$EXIT_UNMEASURED"; fi
  if [[ "$timeout" -eq 0 ]]; then return "$EXIT_ZERO"; fi
  return "$EXIT_NONZERO"
}

self_test() {
  local fails=0 name want want_head got_head rc
  check() { # 名前 ファイル 期待の終了コード 期待の 1 行目
    name="$1"; want="$3"; want_head="$4"
    got_head="$(judge "$DATA_DIR/$2" self-test 0 | sed -n 1p)"
    judge "$DATA_DIR/$2" self-test 0 >/dev/null; rc=$?
    if [[ "$got_head" == "$want_head" && "$rc" -eq "$want" ]]; then echo "ok: $name"
    else echo "NG: $name（1 行目 '$got_head'、終了コード $rc。期待 '$want_head'、$want）" >&2; fails=$((fails + 1)); fi
  }
  check zero zero.txt "$EXIT_ZERO" "RESULT=zero"
  check nonzero nonzero.txt "$EXIT_NONZERO" "RESULT=nonzero count=2"
  check unmeasured unmeasured.txt "$EXIT_UNMEASURED" "RESULT=unmeasured reason=no_ane_kernel_lines"
  # log 自身の行と、kernel 以外のプロセスの行は数えない（ANE の行は 1 行あるので zero になる）
  check log-own-line selfline.txt "$EXIT_ZERO" "RESULT=zero"
  : >"${TMPDIR:-/tmp}/ane-timeouts-empty.$$"
  got_head="$(judge "${TMPDIR:-/tmp}/ane-timeouts-empty.$$" self-test 0 | sed -n 1p)"
  rm -f "${TMPDIR:-/tmp}/ane-timeouts-empty.$$"
  if [[ "$got_head" == "RESULT=unmeasured reason=empty_output" ]]; then echo "ok: empty-output"; else echo "NG: empty-output ($got_head)" >&2; fails=$((fails + 1)); fi
  got_head="$(judge "$DATA_DIR/zero.txt" self-test 9 | sed -n 1p)"
  if [[ "$got_head" == "RESULT=unmeasured reason=log_exit_9" ]]; then echo "ok: log-exit"; else echo "NG: log-exit ($got_head)" >&2; fails=$((fails + 1)); fi
  [[ "$fails" -eq 0 ]]
}

main() {
  local start="" end="" last=""
  [[ $# -gt 0 ]] || usage
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --self-test) self_test; exit $? ;;
      --last) [[ $# -ge 2 ]] || usage; last="$2"; shift 2 ;;
      --start) [[ $# -ge 2 ]] || usage; start="$2"; shift 2 ;;
      --end) [[ $# -ge 2 ]] || usage; end="$2"; shift 2 ;;
      *) usage ;;
    esac
  done
  local args period
  if [[ -n "$last" ]]; then
    [[ -z "$start$end" && "$last" =~ ^[0-9]+[smhd]$ ]] || usage
    args=(--last "$last"); period="last $last"
  else
    [[ -n "$start" && -n "$end" ]] || usage
    args=(--start "$start" --end "$end"); period="$start から $end"
  fi
  [[ -x "$LOG_BIN" ]] || { echo "RESULT=unmeasured reason=no_log_command"; exit "$EXIT_UNMEASURED"; }

  local rc
  tmp="$(mktemp "${TMPDIR:-/tmp}/ane-timeouts.XXXXXX")" || exit "$EXIT_USAGE"
  trap 'rm -f "$tmp" "${tmp}.err"' EXIT
  echo "log show を実行中（24 時間で約 4 分かかる）: $period" >&2
  "$LOG_BIN" show --info --style compact "${args[@]}" --predicate "$PREDICATE" >"$tmp" 2>"${tmp}.err"
  rc=$?
  rm -f "${tmp}.err"
  echo "log show が終わりました（$(wc -l <"$tmp" | tr -d ' ') 行、終了コード ${rc}）" >&2
  judge "$tmp" "$period" "$rc"
  exit $?
}

main "$@"
