#!/bin/bash
# Claude Code の PreToolUse フック（matcher: Bash）。issue #758（ADR 0069 §4.3）。
# エージェントの Bash から、次の操作を止める（終了コード 2）。これらは作者だけの操作で、作者の端末（エージェントの外）で行う。
#   - タグの作成・削除・push（git tag、git push のタグの指定、jj のタグ操作）
#   - Release の作成・編集・アップロード・削除（gh release）
#   - リポジトリの設定の変更（gh repo、gh secret・variable、ruleset・Release・タグ・保護などへの gh api の書き込み）
# 止めるのは、うっかりと誤った指示に対する保険で、守りの本体ではない。回避用の環境変数は持たない（作者が自分の端末で行う）。
# 読み取り（git tag -l、gh release list|view|download、gh api の GET）と gh workflow run（リリースの試走）は止めない。
# 見方: コマンドを ; & | で区切り、各区間の先頭（環境変数の代入、command、sudo、time、then、do などを飛ばす）だけを見る。
# 引用符の解析はしない。このため、引用符の中の本文に「; git tag」のような並びがあると止まる（PR やコメントの本文は --body-file で渡す）。
# 入力は標準入力の JSON（tool_input.command）。jq が要る。jq がなく、入力にそれらしい語があるときは、安全側に止める。
set -uo pipefail

readonly BLOCK_EXIT=2

block() {
  printf '止めました: %s\n' "$1" >&2
  printf 'タグ・Release・リポジトリの設定の変更は、作者だけの操作です（エージェントは行わない。ADR 0069 §4.3）。作者の端末で行ってください。\n' >&2
  printf '本文に書いただけで止まったときは、本文をファイルに書いて --body-file（-F）で渡してください。タグの一覧は git tag -l を先に書きます。\n' >&2
  exit "$BLOCK_EXIT"
}

input="$(cat)"

if ! command -v jq >/dev/null 2>&1; then
  if printf '%s' "$input" | grep -Eq 'git[[:space:]].*tag|gh[[:space:]]+(release|api|repo|secret|variable)|jj[[:space:]]+(.*[[:space:]])?(tag|git)'; then
    block "jq がないので、コマンドを確かめられません（brew install jq）"
  fi
  exit 0
fi

command_text="$(printf '%s' "$input" | jq -r '.tool_input.command // empty' 2>/dev/null)" || command_text=""
[[ -n "$command_text" ]] || exit 0

# 行の継ぎ（\ と改行）をつなぎ、小文字にそろえる（gh api -X post などの揺れ）
command_text="$(printf '%s' "$command_text" | sed -e ':a' -e '/\\$/N; s/\\\n/ /; ta' | tr 'A-Z' 'a-z')"

BIN='([^[:space:]]*/)?'
# 区間の先頭: 始めの ( { ` $( と、! time nohup then do else elif の語、環境変数の代入、command sudo env exec
HEAD='^[[:space:]]*([({`!]+[[:space:]]*|\$\([[:space:]]*|[a-z_][a-z0-9_]*=\$\([[:space:]]*|(then|do|else|elif|time|nohup|command|sudo|env|exec)[[:space:]]+|[a-z_][a-z0-9_]*=[^[:space:]]*[[:space:]]+)*'
VAL='("[^"]*"|'"'"'[^'"'"']*'"'"'|[^[:space:]]+)'
GITP=$BIN'git[[:space:]]+((-c|--git-dir|--work-tree|--namespace)[[:space:]]+'$VAL'[[:space:]]+|--[a-z-]+(=[^[:space:]]+)?[[:space:]]+)*'
GHP=$BIN'gh[[:space:]]+((-r|--repo)[[:space:]]+[^[:space:]]+[[:space:]]+)?'
JJP=$BIN'jj[[:space:]]+(--[a-z-]+(=[^[:space:]]+)?[[:space:]]+)*'
OPT='((-r|--repo)[[:space:]]+[^[:space:]]+[[:space:]]+)?'
# git は -C も受ける（小文字にそろえたので -c と区別できない。-c の値に = を含まない形も同じ扱いにする）

# 区切り（; & |）を改行にして区間に分ける
segments="$(printf '%s\n' "$command_text" | sed -E 's/(&&|\|\||[;&|])/\
/g')"

while IFS= read -r seg; do
  [[ -n "${seg//[[:space:]]/}" ]] || continue

  # git tag: 一覧（引数なし、-l、--list、-n、--contains、--points-at、--merged、--no-merged、-v、--verify）以外は止める
  if [[ "$seg" =~ ${HEAD}${GITP}tag([[:space:]]+(.*))?$ ]]; then
    rest="${BASH_REMATCH[$(( ${#BASH_REMATCH[@]} - 1 ))]}"
    first="${rest%%[[:space:]]*}"
    case "$first" in
      "" | -l | --list | -n | -n[0-9]* | --contains | --points-at | --merged | --no-merged | -v | --verify) ;;
      *) block "git tag（タグの作成か削除）" ;;
    esac
    # 一覧のつもりでも、作成・削除の指定が混ざるものは止める
    if [[ " $rest " =~ [[:space:]](-d|--delete|-a|--annotate|-s|--sign|-u|-f|--force|-m|--message|-F|--file)([[:space:]=]) ]]; then
      block "git tag（タグの作成か削除）"
    fi
  fi

  # git push でタグを送る・消す（この区間の中だけ）
  if [[ "$seg" =~ ${HEAD}${GITP}push([[:space:]]|$) ]]; then
    if [[ "$seg" =~ (^|[[:space:]])(--tags?|--follow-t[a-z]*|--mirror|--prune)([[:space:]=]|$) ]] \
      || [[ "$seg" =~ refs/tags/ ]] \
      || [[ "$seg" =~ [[:space:]][\"\']?[+:]?[\"\']?v[0-9] ]] \
      || [[ "$seg" =~ [[:space:]][\"\']?[+:]?[\"\']?webwords- ]]; then
      block "git push でタグを送る・消す操作"
    fi
  fi

  # jj のタグ操作（一覧は通す）
  if [[ "$seg" =~ ${HEAD}${JJP}tag[[:space:]]+(set|delete|forget|create|move) ]]; then
    block "jj tag の変更"
  fi

  # gh release の書き込み
  if [[ "$seg" =~ ${HEAD}${GHP}release[[:space:]]+${OPT}(create|edit|upload|delete|delete-asset)([[:space:]]|$) ]]; then
    block "gh release の作成・編集・アップロード・削除"
  fi

  # gh repo・secret・variable の設定の変更
  if [[ "$seg" =~ ${HEAD}${GHP}repo[[:space:]]+${OPT}(edit|delete|archive|unarchive|rename)([[:space:]]|$) ]] \
    || [[ "$seg" =~ ${HEAD}${GHP}(secret|variable)[[:space:]]+(set|delete|remove)([[:space:]]|$) ]]; then
    block "gh repo・secret・variable の設定の変更"
  fi

  # gh api: ruleset・不変設定・Release・タグ・保護・リポジトリ自体などへの書き込み（GET は通す）
  if [[ "$seg" =~ ${HEAD}${GHP}api([[:space:]].*)?$ ]]; then
    args="${BASH_REMATCH[$(( ${#BASH_REMATCH[@]} - 1 ))]}"
    # 書き込みか（-X・--method の POST PUT PATCH DELETE、-f -F --field --raw-field --input）
    write=0
    if [[ "$args" =~ (^|[[:space:]])(-x|--method)[[:space:]=]*(post|put|patch|delete) ]] \
      || [[ "$args" =~ (^|[[:space:]])(-f|-ff|--field|--raw-field|--input)([[:space:]=]|$) ]] \
      || [[ "$args" =~ (^|[[:space:]])-[fF][^[:space:]-] ]]; then
      write=1
    fi
    # 経路: 最初の、オプションでない語（-X -H --method などの値は飛ばす）
    endpoint=""
    skip=0
    for w in $args; do
      if [[ "$skip" -eq 1 ]]; then skip=0; continue; fi
      case "$w" in
        -x | -h | --method | --header | --hostname | --jq | -q | --template | -t | --cache | --input | -f | --field | --raw-field) skip=1 ;;
        -*) ;;
        *) endpoint="$w"; break ;;
      esac
    done
    if [[ "$write" -eq 1 ]]; then
      if [[ "$endpoint" =~ (rulesets|immutable-releases|/releases|git/refs|git/tags|/branches/[^/]+/protection|/environments|/actions/(permissions|secrets|variables)|/collaborators|/hooks|/keys|/rename|/transfer) ]] \
        || [[ "$endpoint" =~ ^/?repos/[^/]+/[^/]+/?$ ]] \
        || [[ "$endpoint" == graphql && "$args" =~ mutation ]]; then
        block "gh api で、ruleset・Release・タグ・保護・リポジトリの設定を書き込む操作"
      fi
    fi
  fi
done <<<"$segments"

exit 0
