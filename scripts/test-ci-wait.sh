#!/bin/bash
# scripts/ci-wait.sh のテスト。gh と sleep を偽物に差し替えて、どの状態でも終わることと終了コードを確かめる。
# 実際の GitHub には触れない。
set -euo pipefail

SCRIPT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/ci-wait.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
readonly SCRIPT TMP
failures=0
mkdir "$TMP/bin"

# 偽の gh: $CASE_DIR/<view|checks|runs> の N 行目が N 回目の応答（足りなければ最後の行）。"FAIL" は失敗、"-" は空。
# 応答の中の ; は改行、, はタブ。hint を毎回 stderr に出す。
cat >"$TMP/bin/gh" <<'E'
#!/bin/bash
echo "hint: if you need to wait for this pull request" >&2
case "$1 $2" in
  "pr view") f=view ;;
  "pr checks") f=checks ;;
  "run list") f=runs ;;
  "run view") cat "$CASE_DIR/log"; exit 0 ;;
  "run rerun") echo "$3" >>"$CASE_DIR/reruns"; exit 0 ;;
  *) echo "知らない呼び出し: $*" >>"$CASE_DIR/unknown"; exit 1 ;;
esac
n=$(( $(cat "$CASE_DIR/$f.n" 2>/dev/null || echo 0) + 1 ))
echo "$n" >"$CASE_DIR/$f.n"
line=$(sed -n "${n}p" "$CASE_DIR/$f")
[ -n "$line" ] || line=$(tail -n 1 "$CASE_DIR/$f")
case "$line" in FAIL) exit 1 ;; -) exit 0 ;; esac
printf '%s\n' "$line" | tr ';,' '\n\t'
E
printf '#!/bin/sh\nexec /bin/sleep 0.02\n' >"$TMP/bin/sleep"
chmod +x "$TMP/bin/gh" "$TMP/bin/sleep"

# run_case <名前> <期待する終了コード> <出力に含まれる文> <view> <checks> <runs> [run のログ] [timeout 秒]
run_case() {
  local name="$1" want="$2" text="$3" rc=0 pid watchdog
  export CASE_DIR="$TMP/$name"
  mkdir "$CASE_DIR"
  printf '%s\n' "$4" >"$CASE_DIR/view"
  printf '%s\n' "$5" >"$CASE_DIR/checks"
  printf '%s\n' "$6" >"$CASE_DIR/runs"
  printf '%s\n' "${7:-}" >"$CASE_DIR/log"
  PATH="$TMP/bin:$PATH" bash "$SCRIPT" 1 --interval 1 --timeout "${8:-60}" >"$CASE_DIR/out" 2>&1 &
  pid=$!
  # 止まらなくなったら、テストを止めずに失敗にする
  ( for _ in $(seq 1 30); do /bin/sleep 1; kill -0 "$pid" 2>/dev/null || exit 0; done; kill "$pid" 2>/dev/null ) >/dev/null 2>&1 &
  watchdog=$!
  wait "$pid" 2>/dev/null || rc=$?
  kill "$watchdog" 2>/dev/null || true
  wait "$watchdog" 2>/dev/null || true
  if [ "$rc" != "$want" ] || ! grep -qF -- "$text" "$CASE_DIR/out" || grep -q 'hint:' "$CASE_DIR/out" || [ -e "$CASE_DIR/unknown" ]; then
    echo "FAIL: ${name}（終了コード ${rc}、期待 ${want}、文「${text}」）" >&2
    cat "$CASE_DIR/out" >&2
    failures=$((failures + 1))
  fi
}

A=aaaaaaa1111
B=bbbbbbb2222
url=https://github.com/o/r/actions/runs/77/job/1
pass="check,pass,$url"
pend="check,pending,$url"
bad="check,fail,$url"

run_case clean 0 "全部通った" "$A,OPEN,CLEAN" "$pend
$pass" 0
run_case behind 5 "状態=BEHIND" "$A,OPEN,BEHIND" "$pass" 0
run_case blocked 5 "状態=BLOCKED" "$A,OPEN,BLOCKED" "$pass" 0
run_case unknown-then-clean 0 "状態=CLEAN" "$A,OPEN,UNKNOWN
$A,OPEN,UNKNOWN
$A,OPEN,UNKNOWN
$A,OPEN,CLEAN" "$pass" 0
run_case conflict 5 "衝突" "$A,OPEN,DIRTY" - 0
run_case real-failure 1 "本物の失敗: check" "$A,OPEN,BLOCKED" "$bad" 0 "error: test failed"
run_case failure-while-behind 1 "本物の失敗: check" "$A,OPEN,BEHIND" "$pend
$bad" 0 "error: test failed"
# 一覧から消えたジョブがまだ動いている間は「通った」にせず、あとの失敗を拾う
run_case hidden-running-job 1 "本物の失敗: check" "$A,OPEN,BLOCKED" "deny,pass,$url
deny,pass,$url
deny,pass,$url
deny,pass,$url
deny,pass,$url
$bad" 1 "error: test failed"
run_case infra-rerun 0 "再実行する（1/3）" "$A,OPEN,CLEAN" "$bad
$pend
$pass" 0 "The job was not acquired by Runner of type hosted"
run_case infra-limit 2 "再実行 3 回" "$A,OPEN,BLOCKED" "$bad" 0 "The job was not acquired by Runner of type hosted"
[ "$(wc -l <"$TMP/infra-limit/reruns" | tr -d ' ')" = 3 ] || { echo "FAIL: 再実行の回数" >&2; failures=$((failures + 1)); }
run_case head-changed 0 "先頭が変わった（aaaaaaa → bbbbbbb）" "$A,OPEN,BLOCKED
$B,OPEN,CLEAN" "$pend
$pass" 0
run_case merged 4 "MERGED" "$A,MERGED,UNKNOWN" "$pass" 0
run_case unreadable 64 "読めない" FAIL "$pass" 0
run_case read-error-midway 0 "全部通った" "$A,OPEN,BLOCKED
FAIL
$A,OPEN,CLEAN" "$pend
$pass" 0
# 上限は、どの待ち方でも効く
run_case timeout-pending 3 "待ち時間の上限" "$A,OPEN,BLOCKED" "$pend" 1 "" 1
run_case timeout-not-settled 3 "待ち時間の上限" "$A,OPEN,BLOCKED" "$pass" 1 "" 1
run_case timeout-run-list-error 3 "待ち時間の上限" "$A,OPEN,BEHIND" "$pass" FAIL "" 1

if [ "$failures" -gt 0 ]; then echo "test-ci-wait: 失敗 $failures 件" >&2; exit 1; fi
echo "test-ci-wait: OK"
