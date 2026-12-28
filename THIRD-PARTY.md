# What comes from others

**The images** (`system.img.xz`, `vendor.img.xz`, and the same with `-arm64`) are Waydroid's official LineageOS 20 (Android 13) images of 27 September
2026, with parts removed and a few changed (`image/`). They are mostly Apache-2.0. Their licence notices are inside them, in
`/system/etc/NOTICE.xml.gz` and `/vendor/etc/NOTICE.xml.gz`. Mesa (graphics) is missing from those: its licence is in
[licenses/mesa](licenses/mesa). In `vendor.img.xz`, Waydroid's display driver is the one built for NVIDIA's cards (below); the texts of its licences are in
the runtime's `nvidia/licenses`.

**Parts under the GPL, LGPL or MPL**, such as iptables, e2fsprogs, PulseAudio's and ALSA's libraries: their exact source is
listed in [image/sources.txt](image/sources.txt) and published with each release as `third-party-sources.tar.xz`. One is
changed: ALSA's PulseAudio plugin (LGPL-2.1-or-later), whose sound driver no longer runs without a pause after some starts
(`patches/alsa-plugins`), and which has another name in the volume mixer (`image/phone.py`).

**WebView**, in `system.img.xz`, is LineageOS's build of Chromium 159.0.8154.80, unchanged: BSD-3-Clause, with parts under the
LGPL and other licences. Source: [Chromium at that version](https://chromium.googlesource.com/chromium/src/+/refs/tags/159.0.8154.80)
and [LineageOS's build of it](https://github.com/LineageOS/android_external_chromium-webview_prebuilt_x86_64).

**ICU's ARM libraries** (the folder `icu70-arm` in `waydroid-pogue-x86_64.tar.xz`) are from Waydroid's arm64 image of the same date, unchanged: Unicode licence,
[licenses/icu.txt](licenses/icu.txt).

**The driver for NVIDIA's cards** (the folder `nvidia` in `waydroid-pogue-x86_64.tar.xz`) holds Mesa's Vulkan driver NVK, with [nvidia-prolapse](https://github.com/Shiro836/nvidia-prolapse), which
lets it work on NVIDIA's own kernel driver; libdrm; minigbm; and Waydroid's display driver, with changes from
[waydroid-nvidia](https://github.com/Shiro836/waydroid-nvidia) and from this project (`image/nvidia/patches`). They are under MIT, BSD-3-Clause and
Apache-2.0. libelf (LGPL-2.0-or-later) is linked into the Vulkan driver: its source is in the same release. Its `licenses` folder has
every text. None of NVIDIA's own driver is in it.

**The runtime** (`waydroid-pogue-x86_64.tar.xz`, `waydroid-pogue-aarch64.tar.xz`) holds pasta, from [passt](https://passt.top) (GPL-2.0-or-later) with the
changes in `patches/passt`, whose source is in the same release, and Rust libraries under MIT, Apache-2.0 and similar licences, whose texts are in its
`licenses` folder. pogue-overlay (LGPL-3.0-or-later) draws the menu: its source is in the same release, and its fonts are
under the SIL Open Font License. glibc (LGPL-2.1-or-later) is linked in statically.

**In this repository,** `upstream/` has the source of passt, pogue-overlay, the Rust libraries, ALSA's PulseAudio plugin and the driver for NVIDIA's cards, each with its own licence.
[upstream.txt](upstream.txt) says where they are from.

**Not here:** the ARM translators, libhoudini and libndk_translation, are proprietary. `downloads_waydroid.txt` only
points to where others publish them.

**Google Play services** in the image is a stand-in written for this project (`agent/gms`), with no code of Google's. It works
offline and never says that a game is licensed or an item bought.
