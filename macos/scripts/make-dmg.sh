#!/bin/bash
# 署名済みの ikari.app と入れ方の案内 INSTALL.txt から dmg を作り、検証する（ADR 0080 §5。#583、#698）。build.sh --dmg が呼ぶ。単体でも使える。
#
#   macos/scripts/make-dmg.sh --app <ikari.app> --out <出力の .dmg> [--format ULMO|ULFO|UDZO] [--volname <名前>] [--install-guide <ファイル>]
#
# 中身は ikari.app と入れ方の案内 INSTALL.txt（既定: docs/dist-dmg/INSTALL.txt、実行ビットなし）だけ
# （ADR 0080 §5.1 の「~/Library/Input Methods へのショートカット」は、実機の確認（C3、#241）のあとに足す。今は入れない）。
# スクリプトや、利用者の操作なしに動く物は入れない。
# 署名は ikari.app の物をそのまま使う（ad-hoc でも team でも）。dmg 自体には署名しない。
# 作ったあと、hdiutil verify と、読み取り専用でのマウント（確認して、すぐアンマウント）で、中身が ikari.app と INSTALL.txt の
# 2 つだけであること、INSTALL.txt が通常ファイルで元ファイルと一致すること、および中の ikari.app の署名を検証する。
# 圧縮の形（--format）の既定は ULFO（lzfse。2026-11-23 ユーザー決定）。ULMO（lzma）は、大きさとマウントの時間を測ってから決める
# （ADR 0080 §5.1 は測って決めるとしている。測るまでは --format ULMO で選べる）。
set -euo pipefail
# shellcheck source=lib.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

readonly DEFAULT_FORMAT=ULFO
readonly DEFAULT_VOLNAME=ikari
readonly DEFAULT_INSTALL_GUIDE="$IKARI_ROOT/docs/dist-dmg/INSTALL.txt"
readonly DMG_INSTALL_GUIDE_NAME="INSTALL.txt"
APP=""
OUT_DMG=""
FORMAT="$DEFAULT_FORMAT"
VOLNAME="$DEFAULT_VOLNAME"
INSTALL_GUIDE="$DEFAULT_INSTALL_GUIDE"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --app) [[ $# -ge 2 ]] || { echo "error: --app に値がありません" >&2; exit 64; }; APP="$2"; shift ;;
    --out) [[ $# -ge 2 ]] || { echo "error: --out に値がありません" >&2; exit 64; }; OUT_DMG="$2"; shift ;;
    --format) FORMAT="${2:-}"; shift ;;
    --volname) VOLNAME="${2:-}"; shift ;;
    --install-guide) [[ $# -ge 2 ]] || { echo "error: --install-guide に値がありません" >&2; exit 64; }; INSTALL_GUIDE="$2"; shift ;;
    -h | --help) sed -n '2,13p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) die "不明な引数: $1" ;;
  esac
  shift
done
[[ -n "$APP" && -n "$OUT_DMG" ]] || die "--app と --out が要ります"
case "$FORMAT" in
  ULMO | ULFO | UDZO) ;;
  *) die "--format は ULMO か ULFO か UDZO です: $FORMAT" ;;
esac
[[ "$(basename "$APP")" == "$APP_NAME" && -d "$APP" ]] || die "--app は $APP_NAME のディレクトリです: $APP"
[[ "$OUT_DMG" == *.dmg ]] || die "--out は .dmg で終わる名前です: $OUT_DMG"
[[ -n "$INSTALL_GUIDE" && -f "$INSTALL_GUIDE" && ! -L "$INSTALL_GUIDE" && -s "$INSTALL_GUIDE" ]] \
  || die "--install-guide は空でない通常ファイル（シンボリックリンク不可）です: $INSTALL_GUIDE"
# 配る物に Smoke（開発用の確認の道具）を入れない（ADR 0069 §6）。単体で呼ばれても守る
smoke_found="$(find "$APP" -name 'ikari-smoke*' -print -quit)" || die "$APP を調べられません"
[[ -z "$smoke_found" ]] || die "$APP に ikari-smoke があります（--distribution でビルドした束だけを dmg にする）: $smoke_found"
codesign --verify --deep --strict "$APP" || die "$APP の署名を検証できません（署名してから dmg にする）"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/ikari-dmg.XXXXXX")"
MOUNT="$WORK/mnt"
mounted=0
cleanup() {
  if [[ "$mounted" -eq 1 ]]; then
    hdiutil detach "$MOUNT" -quiet >/dev/null 2>&1 || hdiutil detach "$MOUNT" -force -quiet >/dev/null 2>&1 || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

# dmg に入れる物は ikari.app と INSTALL.txt だけ（ビルドの出力先にある別の物を混ぜない）。ditto は署名と拡張属性を保つ
STAGE="$WORK/stage"
mkdir -p "$STAGE" "$MOUNT" "$(dirname "$OUT_DMG")"
log "dmg の中身を置く: $APP, $DMG_INSTALL_GUIDE_NAME"
ditto "$APP" "$STAGE/$APP_NAME"
cp "$INSTALL_GUIDE" "$STAGE/$DMG_INSTALL_GUIDE_NAME"
chmod 644 "$STAGE/$DMG_INSTALL_GUIDE_NAME"

log "hdiutil create ($FORMAT): $OUT_DMG"
rm -f "$OUT_DMG"
hdiutil create -quiet -srcfolder "$STAGE" -volname "$VOLNAME" -fs HFS+ -format "$FORMAT" -ov "$OUT_DMG" >/dev/null
[[ -s "$OUT_DMG" ]] || die "$OUT_DMG ができていません"

log "hdiutil verify"
hdiutil verify -quiet "$OUT_DMG" >/dev/null || die "hdiutil verify が失敗しました: $OUT_DMG"

# 読み取り専用でマウントして、中身が ikari.app と INSTALL.txt の 2 つだけで、INSTALL.txt が元ファイルと一致し、
# ikari.app の署名が通ることを見る（すぐアンマウントする）
log "マウントして確認"
hdiutil attach -quiet -readonly -nobrowse -noautoopen -mountpoint "$MOUNT" "$OUT_DMG" >/dev/null || die "マウントできません: $OUT_DMG"
mounted=1
inside="$(ls -A "$MOUNT" | grep -v '^\.\(fseventsd\|Spotlight-V100\|Trashes\|DS_Store\)$' | LC_ALL=C sort || true)"
expected="$(printf '%s\n%s' "$DMG_INSTALL_GUIDE_NAME" "$APP_NAME" | LC_ALL=C sort)"
[[ "$inside" == "$expected" ]] || die "dmg の中身が $APP_NAME と $DMG_INSTALL_GUIDE_NAME だけではありません: $(printf '%s' "$inside" | tr '\n' ' ')"
[[ -f "$MOUNT/$DMG_INSTALL_GUIDE_NAME" && ! -L "$MOUNT/$DMG_INSTALL_GUIDE_NAME" ]] || die "dmg の中の $DMG_INSTALL_GUIDE_NAME が通常ファイルではありません"
cmp -s "$INSTALL_GUIDE" "$MOUNT/$DMG_INSTALL_GUIDE_NAME" || die "dmg の中の $DMG_INSTALL_GUIDE_NAME が元ファイルと一致しません"
codesign --verify --deep --strict "$MOUNT/$APP_NAME" || die "dmg の中の $APP_NAME の署名を検証できません"
hdiutil detach "$MOUNT" -quiet >/dev/null
mounted=0

log "完了: $OUT_DMG ($(du -h "$OUT_DMG" | cut -f1))"
