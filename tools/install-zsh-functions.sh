#!/bin/sh
# Stage the reviewed zsh data for Xiu's package. Run with sh on either OS.
set -eu
: "${1:?usage: sh install-zsh-functions.sh FORK PREFIX}" "${2:?missing prefix}"
revision=a37653f18db2cc0cc05378b3d6d21d95bcd6f7de
share=$2/share/zeta
library=$share/5.9.999.3-test/functions
list=$(dirname "$0")/zsh-functions.list
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
set -- "$1"
while IFS= read -r path; do
    set -- "$@" "$path"
done < "$list"
fork=$1
shift
git -C "$fork" archive "$revision" LICENCE "$@" > "$tmp/functions.tar"
tar -xf "$tmp/functions.tar" -C "$tmp"
mkdir -p "$share/site-functions" "$library"
cp "$tmp/LICENCE" "$share/LICENCE.zsh"
for path do
    cp "$tmp/$path" "$library/${path##*/}"
done
