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

It needs systemd, a Linux kernel with binderfs, `newuidmap` (package `uidmap` on Debian and Ubuntu, part of `shadow` on Arch), and 1.3 GB of
disk space plus the games. The download is about 330 MB, plus 157 MB for WebView and 18–79 MB for ARM translation.

## Using it

```
waydroid-pogue check                       # what this machine supports, which ARM translator it needs (if any)
waydroid-pogue install Game.apk            # also .xapk / .apks / .apkm (splits and OBB files)
waydroid-pogue launch com.example.game     # starts Android, shows the game, returns when it ends, stops Android
waydroid-pogue shortcut com.example.game   # puts the game on the desktop and in its menu, with its own icon
```

It runs as the player, without root. Some computers need one thing set up first, once: when `check` lists anything under `setup`, run
`sudo waydroid-pogue setup`.

The menu (pause, volume, screenshot, quit) opens with View+B on a controller, Shift+Esc or the title bar's menu button. Controllers only work
in the menu: they don't reach the games yet.

**NVIDIA's own driver works too**, with the `nvidia` add-on: `waydroid-pogue addon add nvidia nvidia.zip`. It is for GeForce GTX 900 and newer, with
driver version 535 or later. Without it, or with a driver newer than it knows, Android draws with the processor, which is slower.

The ARM64 version works in emulation, but hasn't been tried on a real ARM computer yet.

The wiki has the rest:
- [Using it without Pogue](https://github.com/geoffwoollams/waydroid-pogue/wiki/Using-it-without-Pogue): setting it up, all commands, folders
- [ARM games](https://github.com/geoffwoollams/waydroid-pogue/wiki/ARM-games): which translator fits, and ARM64 computers
- [Settings](https://github.com/geoffwoollams/waydroid-pogue/wiki/Settings): the title bar, the window, the menu
- [Troubleshooting](https://github.com/geoffwoollams/waydroid-pogue/wiki/Troubleshooting)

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
