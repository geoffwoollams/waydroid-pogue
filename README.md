<p align="center"><img src=".github/waydroid-pogue.svg" width="128" alt=""></p>

<h1 align="center">waydroid-pogue</h1>

<p align="center"><i>Android games, no Android in sight.</i></p>

Runs Android games for [Pogue](https://github.com/geoffwoollams/pogue) with no Android in sight: no home screen,
status bar, settings or boot logo. The game opens in its own window, and Android stops when the game ends.

It is a cut-down Android 13 (LineageOS 20, from [Waydroid](https://waydro.id)) and a small runtime that starts it
directly: one 5 MB static binary, with no LXC, Python or Waydroid install needed.

**X11 support is added, so Wayland is no longer a requirement.** Unlike in Waydroid, games run on X11 and Wayland desktops
alike, with the same title bar, full screen, mouse, keyboard and touch.

**It contacts nobody.** Not us, not Waydroid, and not Google, which Android asks at every start whether it is online
and what time it is. Only the games use the network.

|                                       |                                                      |
|---------------------------------------|------------------------------------------------------|
| Android ready, from cold              | about 1.4 s (stock Waydroid: 14–21 s)                |
| Game in front, Android already running | about 0.5 s                                          |
| Stop                                  | about 0.03 s                                         |
| Download                              | 330 MB, plus 157 MB for WebView and 18–79 MB for ARM translation (ARM64: 366 MB, plus 133 MB for WebView) |
| On disk                               | 1.3 GB unpacked, plus game data                      |

Measured on an Intel laptop busy with other work. Kye, an ARM-only Unity game, reaches its menu about 4 s after a cold
launch.

## Using it

```
waydroid-pogue check                       # what this machine supports, which ARM translator it needs (if any)
waydroid-pogue install Game.apk            # also .xapk / .apks / .apkm (splits and OBB files)
waydroid-pogue apps                        # the installed games, names and icons (JSON), without starting Android
waydroid-pogue launch com.example.game     # starts Android, shows the game, returns when it ends, stops Android
                                           # (--no-network: without internet access; --windowed: not in full screen)
waydroid-pogue uninstall com.example.game
waydroid-pogue addon add houdini houdini.zip icu70-arm.zip
```

`waydroid-pogue` with no arguments lists every command. It runs as the player, without root. Some
computers need one thing set up first, once: when `check` lists anything under `setup`, run
`sudo waydroid-pogue setup` (or through pkexec). It adds only what is missing: loading the `binder` module
at start, a range of user ids in `/etc/subuid` and `/etc/subgid`, an AppArmor profile for this program, and a udev rule for the graphics card.

The game's window has wine-pogue's title bar: above the game in a window, and sliding down from the top of the screen in
full screen. It is light or dark as the desktop is, or as `WAYDROID_POGUE_THEME` (`light`, `dark`) says;
`WAYDROID_POGUE_BAR=0` leaves it out, and the menu with it (on Wayland).

It has the same in-game menu as Pogue's other runners: pause, volume, screenshot and quit. View+B on a controller,
Shift+Esc or the title bar's menu button opens it. The launcher can give it a picture, a logo, a colour and a language with
pogue-overlay's `POGUE_OVERLAY_*` variables; `POGUE_OVERLAY=0` leaves it out.

Controllers only work in the menu: they don't reach the games yet.

`check` says which kind of desktop it found (`display`). On X11 the game is drawn by the
graphics card X11 uses. Where that card's memory can't be shared with X11 (NVIDIA's own driver, some older set-ups),
Android draws with the processor, which is slower.

On ARM64 computers ARM games run as they are, with no translator. Two kinds can't run Android 13: those whose Linux kernel
has memory pages larger than 4 KiB (Apple's, and the Raspberry Pi 5's usual kernel), and those that only run 64-bit programs.
`check` says so under `unsupported`: `page-size` or `no-32-bit`. The kernel needs binderfs
too, which Debian's own doesn't have. The ARM64 version works in emulation, but hasn't been tried on a real ARM computer yet.

It needs `newuidmap` (package `uidmap` on Debian and Ubuntu, part of `shadow` on Arch) and systemd.

Files live in `~/.local/share/waydroid-pogue/`:
- `images/` holds `system.img` and `vendor.img`, which can be deleted after the first start;
- `rootfs/` holds them unpacked;
- `addons/` holds the add-ons, each laid over the system image at start;
- `data/` holds Android's `/data`: installed games and their saves;
- `apps.json` and `icons/` hold what `apps` prints.
- `settled` says that Android's first start is over;
- `screenshots/` holds the menu's screenshots, where there is no Pictures folder.

Much of this belongs to user ids only Android uses, so `rm` can't delete it: `waydroid-pogue purge` does.

While running it also uses `$XDG_RUNTIME_DIR/waydroid-pogue/`.

## How Pogue uses it

Nothing is downloaded until the first time someone adds an Android game. Pogue then offers the download
and fetches what [`downloads_waydroid.txt`](downloads_waydroid.txt) lists:
1. the runtime;
2. the two images, unpacked into `images/`;
3. the ARM translator `check` names (none on ARM64):
   - `ndk` on AMD CPUs;
   - otherwise `houdini` together with `icu70-arm`;
4. WebView, Android's web browser part: many games crash without it, above all those with ads.

   Pogue hands the translator and WebView to `addon add`. The file uses the same format as wine-pogue's `downloads.txt`, so the
   same reader and `make-offline.sh` handle it.

ARM64 computers have downloads of their own: the names that end in `/arm64`.

To play, Pogue runs `waydroid-pogue launch <package>` and waits for it to return.

## Building it

```
image/build.sh   <system.img> <vendor.img> <out>              # the trimmed images, for either kind of computer
image/addons.sh  <x86_64 system.img> <arm64 system.img> <out> # webview.zip, webview-arm64.zip, icu70-arm.zip
scripts/build-arm64.sh <out>                                  # the ARM64 runtime and pasta, in a container
scripts/release.sh <tag> <x86_64 system.img> <x86_64 vendor.img> <arm64 system.img> <arm64 vendor.img>
```

These take Waydroid's official LineageOS 20 images, unzipped: VANILLA system and MAINLINE vendor, for x86_64 and arm64, all of the same date.
`cargo build --release` builds the runtime alone.

## Licences

waydroid-pogue is GPL-3.0-or-later. The images are LineageOS's and Waydroid's, mostly Apache-2.0, and hold their own
licence notices (`etc/NOTICE.xml.gz`). [THIRD-PARTY.md](THIRD-PARTY.md) lists what comes from others. The source of every
GPL and LGPL part, and of pasta (GPL-2.0-or-later, bundled with the runtime), is published with each release.

One term is added under section 7(b) of the GPL 3: the attribution **"Based on waydroid-pogue by Geoff Woollams,
https://github.com/geoffwoollams/waydroid-pogue"** must be kept in every copy, modified version and work based on it. [NOTICE](NOTICE)
says where.

The ARM translators are proprietary and are not redistributed here. Players download them from where waydroid_script
gets them:
- libhoudini (Intel, from Google Play Games for PC);
- libndk_translation (Google, from ChromeOS), whose licence allows AMD CPUs only.

Android is a trademark of Google LLC. This project isn't connected with Google, LineageOS or Waydroid.
