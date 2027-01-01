#!/bin/bash
# Keep a release's programs as they were before stripping, so that the module+0xoffset lines of a crash report can be resolved
# later. Writes unstripped/<tag>.tar.zst (.tar.xz without zstd), with BUILD-IDS.txt in it, and keeps the newest 10.
# usage: scripts/keep-unstripped.sh [-x PATTERN]... <tag> FILE[=NAME[=RELEASED]]...
#   FILE        unstripped; a folder means every ELF and PE file in it
#   NAME        its path in the archive, as released (the folder's own: "." for none)
#   RELEASED    the stripped file that is released: its code must be FILE's, byte for byte
#   -x PATTERN  leaves out a folder's files that match (other people's, which come ready-made)
# UNSTRIPPED_DIR puts the archives elsewhere. NO_UNSTRIPPED=1 keeps nothing, for a test run.
set -euo pipefail
[ -z "${NO_UNSTRIPPED:-}" ] || { echo "NO_UNSTRIPPED is set: no unstripped programs are kept" >&2; exit 0; }
repo=$(cd "$(dirname "$0")/.." && pwd)
skip=()
while [ "${1:-}" = -x ]; do skip+=("$2"); shift 2; done
[ $# -ge 2 ] || { sed -n 4,9p "$0" >&2; exit 2; }
tag=$1; shift
dir=${UNSTRIPPED_DIR:-$repo/unstripped}
fail() { echo "the unstripped programs of $tag were not kept: $*" >&2; exit 1; }
mkdir -p "$dir"
stage=$(mktemp -d)
part=$dir/.$tag.part
trap 'rm -rf "${stage:?}" "$part"' EXIT
mkdir "$stage/files"
list=$stage/files/BUILD-IDS.txt
printf 'tag %s\ncommit %s\n\n# file  build-id  sha256  [build-id of the released file]\n' "$tag" "$(git -C "$repo" rev-parse HEAD)" > "$list"

build_id() { local id; id=$(readelf -n "$1" 2>/dev/null | awk '/Build ID:/ { print $3; exit }') || id=; echo "${id:--}"; }
code() { objcopy -O binary --only-section=.text "$1" "$stage/text" && sha256sum < "$stage/text"; }
# (linked to, not copied: tar follows the links)
add() { # FILE NAME [RELEASED]
    local released=
    [ ! -e "$stage/files/$2" ] || fail "two files are named $2"
    if [ -n "${3:-}" ]; then
        [ "$(code "$1")" = "$(code "$3")" ] || fail "$1 is not what $3 was made from"
        released="  $(build_id "$3")"
    fi
    mkdir -p "$(dirname "$stage/files/$2")"
    ln -s "$(realpath "$1")" "$stage/files/$2"
    echo "$2  $(build_id "$1")  $(sha256sum < "$1" | cut -d' ' -f1)$released" >> "$list"
}
for each; do
    IFS== read -r file name released <<< "$each"
    if [ -d "$file" ]; then
        name=${name:-.}
        find "$file" -type f -printf '%P\n' | LC_ALL=C sort > "$stage/found"
        while IFS= read -r one; do
            for pattern in ${skip[@]+"${skip[@]}"}; do
                # shellcheck disable=SC2053 # a pattern
                [[ $one != $pattern ]] || continue 2
            done
            case $(head -c4 "$file/$one" | od -An -tx1 | tr -d ' \n') in
                7f454c46 | 4d5a*) ;;
                *) continue ;;
            esac
            if [ "$name" = . ]; then add "$file/$one" "$one"; else add "$file/$one" "$name/$one"; fi
        done < "$stage/found"
    else
        [ -f "$file" ] || fail "there is no $file"
        add "$file" "${name:-$(basename "$file")}" "$released"
    fi
done
[ "$(wc -l < "$list")" -gt 4 ] || fail "no programs were found"

if command -v zstd > /dev/null; then suffix=tar.zst pack=(zstd -q -T0 -10); else suffix=tar.xz pack=(xz -T0 -6); fi
tar -C "$stage/files" -h --sort=name --owner=0 --group=0 -cf - . | nice "${pack[@]}" > "$part" || fail "it could not be packed"
rm -f "$dir/$tag.tar.zst" "$dir/$tag.tar.xz"
mv "$part" "$dir/$tag.$suffix"
echo "kept $dir/$tag.$suffix ($(du -h "$dir/$tag.$suffix" | cut -f1))"

# the 10 made last stay (by when each was written: tags' names don't sort the same in every repository)
find "$dir" -maxdepth 1 -type f \( -name '*.tar.zst' -o -name '*.tar.xz' \) -printf '%T@ %p\n' | sort -rn | tail -n +11 | cut -d' ' -f2- |
    while IFS= read -r old; do rm -f -- "$old"; echo "removed $old"; done
