#!/bin/bash
# Write upstream/ from upstream.txt, without what that says is left out. Building needs none of this: the source is here.
# usage: scripts/update-source.sh [--check] [NAME [COMMIT]]
#   NAME         only this one, or everything
#   NAME COMMIT  at another commit, branch or tag, which goes into upstream.txt
#   --check      changes nothing, and says what in upstream/ isn't as it is there
# This is the one script that downloads source.
set -euo pipefail
cd "$(dirname "$0")/.."
check=
if [ "${1:-}" = --check ]; then check=1; shift; fi
only=${1:-} wanted=${2:-}
[ -z "$check" ] || [ -z "$wanted" ] || { echo "--check goes by upstream.txt's commits" >&2; exit 2; }
[ -z "$only" ] || grep -q "^$only " upstream.txt || { echo "upstream.txt has no $only" >&2; exit 2; }
mkdir -p work
all=$(mktemp -d "$PWD/work/source.XXXXXX")
trap 'rm -rf "${all:?}"' EXIT
mapfile -t names < <(grep -oP '^[^#\s]\S*' upstream.txt)
differs=0

left_out() { # NAME: its patterns
    echo '.git*'
    awk -v name="$1" '/^[^#[:space:]]/ { on = $1 == name; next } on && /^[[:space:]]/ { sub(/^[[:space:]]+/, ""); print }' upstream.txt
}
sum() { # FOLDER: of all its files' names and contents
    (cd "$1" && find . -type f | LC_ALL=C sort | tr '\n' '\0' | xargs -0 sha256sum | sha256sum | cut -d' ' -f1)
}
record() { # NAME COMMIT
    [ -n "$check" ] || sed -i -E "s|^($1 [^ ]+) .*|\1 $2|" upstream.txt
}
put() { # NAME: $work/new becomes upstream/NAME, or is compared with it
    local inside=() n changes
    for n in "${names[@]}"; do [[ $n == "$1"/* ]] && inside+=("--exclude=/${n#"$1"/}"); done
    if [ -z "$check" ]; then
        mkdir -p "upstream/$1"
        rsync -rlEc --delete "${inside[@]}" "$work/new/" "upstream/$1/"
        echo "  $(find "$work/new" ! -type d | wc -l) files, $(wc -l < "$work/out") left out"
    elif changes=$(rsync -rlEcni --delete "${inside[@]}" "$work/new/" "upstream/$1/" | grep -v '^\.d') && [ -n "$changes" ]; then
        echo "  DIFFERS:"; sed 's/^/    /' <<< "$changes"; differs=1
    else
        echo "  the same: $(find "$work/new" ! -type d | wc -l) files, $(wc -l < "$work/out") left out"
    fi
}

while read -r name url commit; do
    [ -z "$only" ] || [ "$only" = "$name" ] || continue
    [ -z "$wanted" ] || commit=$wanted
    echo "== $name $commit"
    work=$(mktemp -d "$all/XXXXXX"); mkdir "$work/new"; : > "$work/out"
    case "$name $commit" in
        crates' '*)
            # (pogue-overlay's are among them: it has to be there first. .cargo/config.toml points at the ones to replace.)
            mkdir -p "$work/src/src"; touch "$work/src/src/main.rs"
            cp Cargo.toml "$commit" "$work/src/"; ln -s "$PWD/upstream" "$work/src/upstream"
            (cd / && cargo vendor -q --locked --versioned-dirs --manifest-path "$work/src/Cargo.toml" "$work/new" > /dev/null < /dev/null)
            left_out "$name" | grep '^/' > "$work/exclude"
            while read -r each; do compgen -G "$work/new$each" || true; done < "$work/exclude" > "$work/gone"
            while read -r each; do rm -r "$each"; done < "$work/gone"
            # each crate has a list of its files, which cargo goes by
            python3 -I - "$work/new" << 'END' ;;
import json, pathlib, sys
for path in pathlib.Path(sys.argv[1]).glob("*/.cargo-checksum.json"):
    crate = json.loads(path.read_text())
    there = {name: sum for name, sum in crate["files"].items() if (path.parent / name).exists()}
    if there != crate["files"]:
        path.write_text(json.dumps({**crate, "files": there}, separators=(",", ":")))
END
        pogue-overlay' '*)
            [ -d "$url" ] || { echo "$url isn't there" >&2; exit 1; }
            left_out "$name" > "$work/exclude"
            rsync -rlE --exclude-from="$work/exclude" "$url/" "$work/new/"
            is=sha256:$(sum "$work/new")
            if [ -n "$check" ] && [ "$is" != "$commit" ]; then echo "  $url isn't the one upstream.txt has"; differs=1; fi
            record "$name" "$is" ;;
        *' sha256:'*)
            curl -fsSL -o "$work/archive" "$url"
            sha256sum "$work/archive" | grep -q "^${commit#sha256:} " || { echo "$url isn't the one upstream.txt has" >&2; exit 1; }
            tar -xf "$work/archive" -C "$work/new" --strip-components=1
            { echo '.git*'; left_out "$name"; } > "$work/exclude"
            git init -q "$work/new"
            git -C "$work/new" ls-files -o -i -X "$work/exclude" > "$work/out"
            (cd "$work/new" && xargs -r -d '\n' rm -f < "$work/out" && rm -rf .git)
            find "$work/new" -mindepth 1 -type d -empty -delete ;;
        *)
            git init -q --bare "$work/git"
            # the files as they are in the commit, whatever attributes they or this computer have
            echo '* -text !eol -ident -filter -working-tree-encoding' > "$work/git/info/attributes"
            g() { git --git-dir="$work/git" --work-tree="$work/new" -c core.autocrlf=false -c core.symlinks=true -c core.fileMode=true "$@"; }
            g fetch -q --depth 1 "$url" "$commit"
            commit=$(g rev-parse 'FETCH_HEAD^{commit}')
            g read-tree "$commit"
            left_out "$name" > "$work/exclude"
            g ls-files -z -c -i -X "$work/exclude" > "$work/out0"
            tr '\0' '\n' < "$work/out0" > "$work/out"
            g update-index -z --force-remove --stdin < "$work/out0"
            g checkout-index -a
            # (where a submodule goes, which is listed by itself if it is needed)
            find "${work:?}/new" -mindepth 1 -type d -empty -delete
            record "$name" "$commit" ;;
    esac
    put "$name"
done < <(grep '^[^#[:space:]]' upstream.txt)
exit "$differs"
