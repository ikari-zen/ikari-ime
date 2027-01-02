#!/bin/bash
# Claude Code の PreToolUse フック（matcher: Bash）。issue #758（ADR 0069 §4.3）。
# エージェントの Bash から、次の操作を止める（終了コード 2）。これらは作者だけの操作で、作者の端末（エージェントの外）で行う。
#   - タグの作成・削除・push（git tag、git push の --tags・--follow-tags・--mirror・タグの ref、jj のタグ操作）
#   - Release の作成・編集・アップロード・削除（gh release create|edit|upload|delete|delete-asset）
#   - リポジトリの設定の変更（gh repo edit|delete|archive、ruleset・不変設定・Release・タグの ref への gh api の書き込み）
# 回避はできる（言い換え、スクリプト経由）。このフックは、うっかりと誤った指示を止める保険で、守りの本体ではない。
# 回避用の環境変数は持たない（エージェントが自分で設定できてしまうため）。作者が自分の端末でやる。
# 読み取り（git tag -l、gh release list|view|download、gh api の GET）は止めない。gh workflow run も止めない（リリースの試走に使う）。
# 入力は標準入力の JSON（tool_input.command）。jq が要る。jq がなく、入力にそれらしい語があるときは、安全側に止める。
# 注意: コマンドの先頭（行頭と ; & | ( の直後）にあるものだけを見る。コミットメッセージなどの引用符の中の語は止めない。その代わり、bash -c '…' のような包み方は見逃す（回避できる前提。上の注意）。
set -uo pipefail

readonly BLOCK_EXIT=2

block() {
  printf '止めました: %s\n' "$1" >&2
  printf 'タグ・Release・リポジトリの設定の変更は、作者だけの操作です（エージェントは行わない。ADR 0069 §4.3）。作者の端末で行ってください。\n' >&2
  exit "$BLOCK_EXIT"
}

input="$(cat)"

if ! command -v jq >/dev/null 2>&1; then
  if printf '%s' "$input" | grep -Eq 'git[[:space:]].*tag|gh[[:space:]]+(release|api|repo)|jj[[:space:]]+(tag|git)'; then
    block "jq がないので、コマンドを確かめられません（brew install jq）"
  fi
  exit 0
fi

command_text="$(printf '%s' "$input" | jq -r '.tool_input.command // empty' 2>/dev/null)" || command_text=""
[[ -n "$command_text" ]] || exit 0

# コマンドの先頭（区切りの直後。環境変数の代入、command、sudo、env、exec を飛ばす）
PFX='(^|[;&|(`])[[:space:]]*([A-Za-z_][A-Za-z0-9_]*=[^[:space:]]*[[:space:]]+|command[[:space:]]+|sudo[[:space:]]+|env[[:space:]]+|exec[[:space:]]+)*'
# git のグローバルな指定（-C <dir>、-c <k=v>、--git-dir=… など）
GITP='git[[:space:]]+((-C|-c)[[:space:]]+[^[:space:]]+[[:space:]]+|--[a-z-]+=[^[:space:]]+[[:space:]]+)*'

while IFS= read -r line; do
  [[ -n "$line" ]] || continue

  # git tag: 一覧（引数なし、-l、--list、-n、--contains、--points-at、--merged、--no-merged、-v、--verify）以外は止める
  if [[ "$line" =~ ${PFX}${GITP}tag([[:space:]]+(.*))?$ ]]; then
    rest="${BASH_REMATCH[$(( ${#BASH_REMATCH[@]} - 1 ))]}"
    first="${rest%%[[:space:]]*}"
    case "$first" in
      "" | -l | --list | -n | -n[0-9]* | --contains | --points-at | --merged | --no-merged | -v | --verify | --sort=* | --format=* | --column | --no-column) ;;
      *) block "git tag（タグの作成か削除）" ;;
    esac
  fi

  # git push でタグを送る・消す
  if [[ "$line" =~ ${PFX}${GITP}push([[:space:]]|$) ]]; then
    if [[ "$line" =~ (^|[[:space:]])(--tags|--follow-tags|--mirror|--prune)([[:space:]=]|$) ]] \
      || [[ "$line" =~ refs/tags/ ]] \
      || [[ "$line" =~ [[:space:]]:?v[0-9] ]] \
      || [[ "$line" =~ [[:space:]]:?webwords- ]]; then
      block "git push でタグを送る・消す操作"
    fi
  fi

  # jj のタグ操作（一覧は通す）と、jj git push のタグ
  if [[ "$line" =~ ${PFX}jj[[:space:]]+tag[[:space:]]+(set|delete|forget|create|move) ]]; then
    block "jj tag の変更"
  fi
  if [[ "$line" =~ ${PFX}jj[[:space:]]+git[[:space:]]+push ]] && [[ "$line" =~ (^|[[:space:]])--(tag|tags)([[:space:]=]|$) ]]; then
    block "jj git push でタグを送る操作"
  fi

  # gh release の書き込み
  if [[ "$line" =~ ${PFX}gh[[:space:]]+release[[:space:]]+(create|edit|upload|delete|delete-asset)([[:space:]]|$) ]]; then
    block "gh release の作成・編集・アップロード・削除"
  fi

  # gh repo の設定の変更
  if [[ "$line" =~ ${PFX}gh[[:space:]]+repo[[:space:]]+(edit|delete|archive|rename)([[:space:]]|$) ]]; then
    block "gh repo の設定の変更"
  fi

  # gh api: ruleset・不変設定・Release・タグの ref への書き込み（GET は通す）
  if [[ "$line" =~ ${PFX}gh[[:space:]]+api([[:space:]]|$) ]]; then
    if [[ "$line" =~ (rulesets|immutable-releases|/releases|git/refs|git/tags|/branches/[^[:space:]]*/protection|/environments|/actions/permissions|/collaborators) ]]; then
      if [[ "$line" =~ (^|[[:space:]])(-X|--method)([[:space:]=]+)(POST|PUT|PATCH|DELETE) ]] \
        || [[ "$line" =~ (^|[[:space:]])(-f|-F|--field|--raw-field|--input)([[:space:]=]|$) ]]; then
        block "gh api で、ruleset・Release・タグ・保護の設定を書き込む操作"
      fi
    fi
  fi
done <<<"$command_text"

exit 0
