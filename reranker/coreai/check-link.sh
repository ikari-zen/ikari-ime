#!/bin/sh
# feature `coreai` を付けた実行ファイルが、macOS 26 でも起動できる形かを見る（ADR 0091 §4）。
#   check-link.sh <実行ファイル>
# 見るもの: minos が 26.0、Core AI が弱リンク、強いリンク（LC_LOAD_DYLIB）が下の一覧にあるものだけ。
# 形を見るだけで、macOS 26 での起動の代わりにはならない。
set -eu
[ $# -eq 1 ] || { echo "使い方: $0 <実行ファイル>" >&2; exit 2; }
commands="$(xcrun otool -l "$1")" || { echo "読めない: $1" >&2; exit 2; }
printf '%s\n' "$commands" | awk '
  function bad(msg) { print msg > "/dev/stderr"; failed = 1 }
  BEGIN {
    # macOS 26 にあるもの。足すときは、macOS 26 にあることを確かめてから
    n = split("/usr/lib/libSystem.B.dylib /usr/lib/libobjc.A.dylib /usr/lib/libc++.1.dylib /usr/lib/libiconv.2.dylib " \
      "/System/Library/Frameworks/CoreFoundation.framework/Versions/A/CoreFoundation " \
      "/System/Library/Frameworks/CoreML.framework/Versions/A/CoreML " \
      "/System/Library/Frameworks/Foundation.framework/Versions/C/Foundation " \
      "/usr/lib/swift/libswiftCore.dylib /usr/lib/swift/libswiftDispatch.dylib " \
      "/usr/lib/swift/libswiftFoundation.dylib /usr/lib/swift/libswift_Concurrency.dylib", list, " ")
    for (i = 1; i <= n; i++) known[list[i]] = 1
  }
  $1 == "cmd" { cmd = $2 }
  cmd == "LC_BUILD_VERSION" && $1 == "minos" { minos = $2 }
  $1 == "name" && cmd == "LC_LOAD_WEAK_DYLIB" && $2 ~ /\/CoreAI$/ { weak = 1 }
  $1 == "name" && cmd == "LC_LOAD_DYLIB" && !($2 in known) { bad("一覧に無い強いリンク: " $2) }
  END {
    if (minos != "26.0") bad("minos が 26.0 でない: " minos)
    if (!weak) bad("Core AI の弱リンクが無い")
    exit failed
  }'
