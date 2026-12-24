#!/bin/sh
# cpp/sources.tsv の固定した source を <置き場>/dl に取り、sha256 を照合して <置き場>/src に展開し直す（macOS だけ。
# ikari-reranker-spm の build.rs はビルド中に通信しない）。
#
# 使い方: reranker-spm/fetch.sh [置き場]
#   置き場の既定は ~/Library/Caches/ikari-ime-build/spm-0.2.3（build.rs の既定の src はその下の src）。
#   別の場所に置いたときは、ビルドの前に IKARI_SPM_SRC=<置き場>/src を設定する。
# 展開し直すので、ほかのビルドが動いていないときに流す。dl にあるファイルは取り直さない（sha256 は毎回照らす）。
set -eu
# 1 つの archive の大きさの上限（最大の protobuf でも数 MB。固定した archive の取り違えと、際限のない転送を止める）
MAX_ARCHIVE_BYTES=104857600
here=$(cd "$(dirname "$0")" && pwd)
root=${1:-"$HOME/Library/Caches/ikari-ime-build/spm-0.2.3"}
mkdir -p "$root/dl"
root=$(cd "$root" && pwd)
rm -rf "$root/src.tmp"
mkdir "$root/src.tmp"
grep -v '^#' "$here/cpp/sources.tsv" | while IFS="$(printf '\t')" read -r name version commit sha url; do
    file="$root/dl/$name-$commit.tar.gz"
    if [ ! -f "$file" ]; then
        rm -f "$file.part"
        curl -sSfL --proto '=https' --proto-redir '=https' --tlsv1.2 --connect-timeout 30 --max-time 600 \
            --max-filesize "$MAX_ARCHIVE_BYTES" -o "$file.part" "$url"
        mv "$file.part" "$file"
    fi
    echo "$sha  $file" | shasum -a 256 -c - >/dev/null || { echo "sha256 が違う: $name（$file を消して取り直す）" >&2; exit 1; }
    mkdir "$root/src.tmp/$name"
    tar -xzf "$file" -C "$root/src.tmp/$name" --strip-components 1
    echo "$name $version $commit"
done
# 展開した source の印: 固定の一覧（コメント以外の行。commit と archive の sha256 を含む）。build.rs と macos/scripts/build.sh が
# cpp/sources.tsv と照らし、固定を変えたのに古い source のままリンクされるのを止める（VERSION.txt だけでは気づけない）
grep -v '^#' "$here/cpp/sources.tsv" >"$root/src.tmp/.sources.pin"
rm -rf "$root/src"
mv "$root/src.tmp" "$root/src"
