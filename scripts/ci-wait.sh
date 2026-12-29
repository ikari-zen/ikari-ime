#!/bin/bash
# PR の CI（GitHub Actions）の終わりを待つ。人もエージェントも、待つ間は何も読まなくてよい（トークンを使わない）。
#
#   scripts/ci-wait.sh <PR 番号>                     終わるまで待つ。全部通れば終了コード 0、本物の失敗なら 1
#   scripts/ci-wait.sh <PR 番号> --max-reruns 5      ランナーを確保できなかったジョブを、最大 5 回まで再実行する（既定 3）
#   scripts/ci-wait.sh <PR 番号> --interval 60       確認の間隔（秒。既定 60）
#   scripts/ci-wait.sh <PR 番号> --timeout 5400      待つ時間の上限（秒。既定 5400 = 90 分。環境変数 IKARI_CI_WAIT_TIMEOUT でも変えられる）
#
# 再実行するのは、GitHub 側の都合で失敗したものだけ（ランナーを確保できない、ランナーが落ちた）。
# テストなどの本物の失敗は再実行せず、失敗したジョブの名前と URL を出して終わる。
# 終了コード: 0 = 全部通った、1 = 本物の失敗、2 = 再実行の上限、3 = 待ち時間の上限、4 = PR がマージ済みか閉じている、
#             5 = CI は終わったが（または衝突で始まらず）、CI 以外の理由でマージできない（BEHIND、BLOCKED、DIRTY など）、64 = 使い方の誤り。
# 出力は、状態が変わったときと最後だけ（1 行ずつ）。`| tail` につなぐと、終わるまで何も見えない。
set -u

pr=""
max_reruns=3
interval=60
timeout="${IKARI_CI_WAIT_TIMEOUT:-5400}"
while [ $# -gt 0 ]; do
  case "$1" in
    --max-reruns) max_reruns="${2:-}"; shift 2 ;;
    --interval) interval="${2:-}"; shift 2 ;;
    --timeout) timeout="${2:-}"; shift 2 ;;
    -h|--help) sed -n '2,13p' "$0"; exit 0 ;;
    -*) echo "知らないオプション: $1" >&2; exit 64 ;;
    *) pr="$1"; shift ;;
  esac
done
case "$pr" in ''|*[!0-9]*) echo "使い方: scripts/ci-wait.sh <PR 番号> [--max-reruns N] [--interval 秒] [--timeout 秒]" >&2; exit 64 ;; esac
for v in "$max_reruns" "$interval" "$timeout"; do
  case "$v" in ''|*[!0-9]*) echo "数値が要ります: $v" >&2; exit 64 ;; esac
done

# gh の案内（AI_AGENT や CLAUDECODE があると stderr に出る hint）は、呼ぶ側で stderr を捨てて混ぜない。
# 応答が返らないまま止まらないように、timeout コマンドがあれば 1 回の呼び出しにも上限を付ける。
export GH_PROMPT_DISABLED=1 GH_NO_UPDATE_NOTIFIER=1 NO_COLOR=1
unset CLICOLOR_FORCE GH_FORCE_TTY
if command -v timeout >/dev/null 2>&1; then
  gh() { timeout 60 gh "$@"; }
fi

# ジョブの失敗が、GitHub 側の都合（コードのせいではない）かどうか。run の ID を渡す。
is_infra_failure() {
  local text
  text=$(gh run view "$1" 2>/dev/null) || return 1
  printf '%s' "$text" | grep -qE 'not acquired by Runner|runner has received a shutdown signal|lost communication with the server|hosted runner encountered an error'
}

# 先頭の SHA、PR の状態、マージの状態を、タブ区切りで
read_pr() {
  gh pr view "$pr" --json headRefOid,state,mergeStateStatus --jq '[.headRefOid, .state, .mergeStateStatus] | @tsv' 2>/dev/null
}

start=$(date +%s)
reruns=0
last=""

# 待つのは必ずここを通す（上限の確認を飛ばす経路を作らない）。上限を過ぎていれば終わる。
nap() {
  local left=$(( start + timeout - $(date +%s) ))
  if [ "$left" -le 0 ]; then
    echo "待ち時間の上限（${timeout} 秒）。最後の状態: #$pr ${last:-不明}" >&2
    exit 3
  fi
  if [ "$1" -lt "$left" ]; then left="$1"; fi
  sleep "$left"
}

prev_head=""
settled=0        # CI が終わっているのに CLEAN でないことを、続けて確かめた回数
max_settled=3
while :; do
  if ! info=$(read_pr) || [ -z "$info" ]; then
    if [ -z "$prev_head" ]; then echo "PR #$pr を読めない（gh の認証か番号）" >&2; exit 64; fi
    # 途中の失敗は通信の一時的な不調とみなし、上限まで続ける
    status="PR を読めない（続ける）"
    if [ "$status" != "$last" ]; then echo "[$(date +%H:%M)] #$pr $status"; last="$status"; fi
    nap "$interval"
    continue
  fi
  IFS=$'\t' read -r head_full pr_state state <<EOF
$info
EOF
  head=${head_full:0:7}
  # マージ済み・閉じた PR は、待っても何も変わらない
  case "$pr_state" in
    MERGED|CLOSED) echo "[$(date +%H:%M)] #${pr} は ${pr_state}。待つのをやめる"; exit 4 ;;
  esac
  if [ -n "$prev_head" ] && [ "$prev_head" != "$head_full" ]; then
    echo "[$(date +%H:%M)] #$pr の先頭が変わった（${prev_head:0:7} → ${head}）。新しい先頭の CI を待つ"
    settled=0
  fi
  prev_head="$head_full"
  # name、bucket（pass / fail / pending / skipping / cancel）、link を、タブ区切りで
  rows=$(gh pr checks "$pr" --json name,bucket,link --jq '.[] | [.name, .bucket, .link] | @tsv' 2>/dev/null || true)
  if [ -z "$rows" ]; then
    # 衝突していると、pull_request の CI は始まらない
    if [ "$state" = "DIRTY" ]; then
      echo "衝突があり、CI が始まらない（#$pr head=${head} 状態=${state}）"
      exit 5
    fi
    status="チェックがまだない"
  else
    pending=$(printf '%s\n' "$rows" | awk -F'\t' '$2=="pending"' | wc -l | tr -d ' ')
    failed=$(printf '%s\n' "$rows" | awk -F'\t' '$2=="fail" || $2=="cancel"')
    status="head=$head 待ち=$pending 失敗=$(printf '%s' "$failed" | grep -c . || true)"
  fi
  if [ "$status" != "$last" ]; then echo "[$(date +%H:%M)] #$pr $status"; last="$status"; fi

  if [ -n "$rows" ] && [ "$pending" = "0" ]; then
    if [ -z "$failed" ]; then
      # 再実行の直後は、実行中のジョブが一覧から消えていることがある。一覧だけでは決めず、GitHub が決める
      # マージの状態（必須のチェックが全部通ると CLEAN。必須でない失敗だけなら UNSTABLE）で確かめる
      nap 20
      info=$(read_pr) || continue
      IFS=$'\t' read -r now_head _ state <<EOF
$info
EOF
      if [ "$now_head" != "$head_full" ]; then continue; fi
      case "$state" in
        CLEAN|UNSTABLE|HAS_HOOKS)
          echo "全部通った（#$pr head=${head} 状態=${state}）"
          exit 0 ;;
      esac
      # CLEAN にならないのは CI のせいとは限らない（main に遅れて BEHIND、レビュー待ちで BLOCKED など。待っても変わらない）。
      # この先頭の run が全部終わっていることを続けて確かめたら、状態を出して終わる
      running=$(gh run list --commit "$head_full" --limit 100 --json status --jq '[.[] | select(.status != "completed")] | length' 2>/dev/null) || running=""
      if [ "$running" = "0" ]; then settled=$((settled + 1)); else settled=0; fi
      if [ "$settled" -ge "$max_settled" ]; then
        echo "CI は全部通ったが、このままではマージできない（#$pr head=${head} 状態=${state}）"
        exit 5
      fi
      continue
    fi
    settled=0
    # 失敗した各ジョブの run を調べる。全部が GitHub 側の都合なら再実行する
    all_infra=1
    runs=""
    while IFS=$'\t' read -r name _ link; do
      run=$(printf '%s' "$link" | sed -n 's#.*/actions/runs/\([0-9][0-9]*\).*#\1#p')
      if [ -z "$run" ] || ! is_infra_failure "$run"; then
        all_infra=0
        echo "本物の失敗: $name $link"
      else
        runs="$runs $run"
      fi
    done <<EOF
$failed
EOF
    if [ "$all_infra" = "0" ]; then exit 1; fi
    if [ "$reruns" -ge "$max_reruns" ]; then
      echo "ランナーの失敗が続いたので止める（再実行 $reruns 回）" >&2
      exit 2
    fi
    reruns=$((reruns + 1))
    for run in $(printf '%s\n' $runs | sort -u); do
      echo "[$(date +%H:%M)] GitHub 側の失敗。再実行する（$reruns/${max_reruns}）run=$run"
      gh run rerun "$run" --failed >/dev/null 2>&1 || true
    done
    last=""
    nap 20
    continue
  fi

  settled=0
  nap "$interval"
done
