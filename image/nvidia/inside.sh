#!/bin/bash
# image/nvidia/build.sh's part in the container: compiles everything under /build, as an ordinary user.
set -euo pipefail
export HOME=/build/home CARGO_HOME=/build/cargo NINJA_LOAD=$JOBS ANDROID_IMAGES=/build/images HWC_IMAGES=/build/images
export GIT_AUTHOR_NAME=build GIT_AUTHOR_EMAIL=build@localhost GIT_COMMITTER_NAME=build GIT_COMMITTER_EMAIL=build@localhost
export GIT_AUTHOR_DATE='@0 +0000' GIT_COMMITTER_DATE='@0 +0000'
export WAYDROID_SYSTEM_IMG=/build/images/system.img WAYDROID_VENDOR_IMG=/build/images/vendor.img
P=/build/prolapse R=/build/recipes H=/build/hwcomposer
mkdir -p "$HOME" "$P" "$R"

# The recipes, new each time, beside what an earlier build left in build/ and target/
rsync -rlEt --delete --exclude=/build/ --exclude=/target/ --exclude=/libdrm/out* --exclude=/gralloc/out/ /source/prolapse/ "$P/"
rsync -rlEt --delete /source/recipes/ "$R/"

# Each crate has a list of its files, which cargo goes by: without those that upstream/ leaves out.
python -I - "$P/vendor" << 'END'
import json, pathlib, sys
for path in pathlib.Path(sys.argv[1]).glob("*/.cargo-checksum.json"):
    crate = json.loads(path.read_text())
    crate["files"] = {name: sum for name, sum in crate["files"].items() if (path.parent / name).exists()}
    path.write_text(json.dumps(crate))
END

# They want git clones and archives at the versions they name. Ours are upstream/'s, with files left out, so the versions
# they name are changed to what these come to. upstream.txt has the real ones.
clone() { # NAME FOLDER VERSION TAG FILES...
  local from=/source/$1 to=$2 old=$3 tag=$4 new; shift 4
  mkdir -p "$to"
  [ -d "$to/.git" ] || git init -q "$to"
  git -C "$to" --work-tree="$from" add -A -f
  new=$(git -C "$to" commit-tree "$(git -C "$to" write-tree)" -m "$tag")
  if [ "$(git -C "$to" rev-parse -q --verify HEAD || true)" != "$new" ]; then
    git -C "$to" update-ref HEAD "$new"
    git -C "$to" reset -q --hard
  fi
  git -C "$to" tag -f "$tag" "$new" > /dev/null
  grep -q "$old" "$@"
  sed -i "s/$old/$new/" "$@"
}
archive() { # NAME FOLDER_INSIDE FILE SHA256 FILES...
  local from=/source/$1 inside=$2 to=$3 old=$4 new; shift 4
  mkdir -p "$(dirname "$to")"
  tar -C "$from" --owner=0 --group=0 --mtime=@1 --sort=name --transform "s,^\.,$inside," -caf "$to" .
  new=$(sha256sum "$to" | cut -d' ' -f1)
  grep -q "$old" "$@"
  sed -i "s/$old/$new/" "$@"
}
value() { sed -n "s/^$1=//p" "$R/hwcomposer/pins.env"; }

mesa=$(sed -n 's/^PIN = "\([0-9a-f]*\)".*/\1/p' "$P/mesa/build.py")
# (build.rs names an older Mesa, whose three files that it takes are the same)
sed -i "s/^const MESA_SHA: &str = \"[0-9a-f]*\"/const MESA_SHA: \&str = \"$mesa\"/" "$P/hal/build.rs"
clone mesa "$P/build/mesa-git" "$mesa" mesa "$P/mesa/build.py" "$P/gralloc/Makefile" "$P/hal/build.rs"
[ ! -d "$P/build/mesa-rm-source" ] || git -C "$P/build/mesa-rm-source" checkout -q --force --detach "$(git -C "$P/build/mesa-git" rev-parse HEAD)"
clone libdrm "$P/build/libdrm/drm" "$(sed -n 's/^SHA *:= //p' "$P/libdrm/Makefile")" libdrm-2.4.134 "$P/libdrm/Makefile"
clone minigbm "$P/build/minigbm" "$(value MINIGBM_SHA)" minigbm "$P/gralloc/Makefile"
elf=$P/build/libelf-android/downloads/libelf-0.8.13.tar.gz
archive libelf libelf-0.8.13 "$elf" "$(sed -n 's/^SHA256 = "\(.*\)"/\1/p' "$P/mesa/android_libelf.py")" "$P/mesa/android_libelf.py"
sed -i "s/^MD5 = \"[0-9a-f]*\"/MD5 = \"$(md5sum "$elf" | cut -d' ' -f1)\"/" "$P/mesa/android_libelf.py"
D=$H/deps/dl
archive libffi libffi-3.4.6 "$D/libffi-3.4.6.tar.gz" "$(value LIBFFI_SHA256)" "$R/hwcomposer/pins.env"
archive wayland wayland-1.25.0 "$D/wayland-1.25.0.tar.xz" "$(value WAYLAND_SHA256)" "$R/hwcomposer/pins.env"
archive xkbcommon libxkbcommon-1.7.0 "$D/libxkbcommon-1.7.0.tar.xz" "$(value XKBCOMMON_SHA256)" "$R/hwcomposer/pins.env"
archive wayland-protocols wayland-protocols-1.49 "$D/wayland-protocols-1.49.tar.xz" "$(value WAYLAND_PROTOCOLS_SHA256)" "$R/hwcomposer/pins.env"
archive libdrm libdrm-2.4.133 "$D/libdrm-2.4.133.tar.xz" "$(value LIBDRM_SHA256)" "$R/hwcomposer/pins.env" # (headers only)

cd "$P"
android/provision.sh > /build/provision.log
make -C libdrm
make -C libdrm ARCH=x86
python mesa/prepare-runtime32.py --image "$WAYDROID_SYSTEM_IMG"
python mesa/prepare-runtime64.py --image "$WAYDROID_SYSTEM_IMG"
(cd /tmp && python "$P/mesa/compiler/build.py" --tools-only --download-deps) # (outside: .cargo/config.toml allows only vendor/)
# Mesa's crates: unpacked where Meson looks first, with Mesa's own build files for them. And the folders that src/meson.build
# names whatever is built, which upstream/ leaves out.
python - << 'END'
p = "mesa/build.py"
text = open(p).read()
after = '    for patch in NVK_PATCH_LIST:\n'
assert text.count(after) == 1
crates = '''    for name in re.findall(r"'([a-z][\\w/-]+)'", " ".join(re.findall(r"include_directories\\((.*)\\)", (SOURCE / "src/meson.build").read_text()))):
        (SOURCE / "src" / name).mkdir(parents=True, exist_ok=True)
    for crate in Path("/source/crates").iterdir():
        name, version = crate.name.rsplit("-", 1)
        shutil.copytree(crate, SOURCE / "subprojects" / crate.name)
        major = version if version.startswith("0.") else version.split(".")[0]
        shutil.copytree(SOURCE / f"subprojects/packagefiles/{name}-{major}-rs", SOURCE / "subprojects" / crate.name, dirs_exist_ok=True)
'''
open(p, "w").write(text.replace("import json\n", "import json\nimport re\n", 1).replace(after, crates + after))
END
python mesa/build.py --target host --download-deps -j "$JOBS" --rust-profile release
half=$(((JOBS + 1) / 2))
python mesa/build.py --target android --download-deps --skip-prepare -j "$half" --rust-profile release & a=$!
python mesa/build.py --target android32 --download-deps --skip-prepare -j "$half" --rust-profile release & b=$!
wait $a; wait $b
python hal/build-nvk.py
python gralloc/build-nvk.py --target all
make -C gralloc minigbm-fetch
make -C gralloc minigbm SYSTEM_IMG="$WAYDROID_SYSTEM_IMG" VENDOR_IMG="$WAYDROID_VENDOR_IMG"

# The display driver, with the recipes' patches and then ours
export HWC_WORK=$H
mkdir -p "$H/ndk" "$H/deps/src"
ln -sfn "$P/build/android-work/ndk/android-ndk-r29" "$H/ndk/android-ndk-r29"
cp -r --no-preserve=mode /source/hwcomposer/. "$H/deps/src/"
value HWC_SHA > "$H/deps/src/.provisioned"
"$R/hwcomposer/provision.sh" >> /build/provision.log
rm -rf "$H/tree"
cp -r --no-preserve=mode /source/hwcomposer "$H/tree"
for p in "$R"/hwcomposer/patches/*.patch /recipe/patches/*.patch; do patch -s -N -d "$H/tree" -p1 < "$p"; done
HWC_SRC=$H/tree "$R/hwcomposer/build.sh" "$H/out"
