<p align="center"><img src=".github/waydroid-pogue.svg" width="128" alt=""></p>

<h1 align="center">waydroid-pogue</h1>

<p align="center"><i>Android games, no Android in sight.</i></p>

<h3 align="center">✅ NVIDIA &nbsp; ✅ X11 &nbsp; ✅ Wayland &nbsp; ✅ AMD &nbsp; ✅ Intel</h3>

Runs Android games for [Pogue](https://github.com/geoffwoollams/pogue) with no Android in sight: no home screen,
status bar, settings or boot logo. The game opens in its own window, and Android stops when the game ends.

It is a cut-down Android 13 (LineageOS 20, from [Waydroid](https://waydro.id)) and a small runtime that starts it
directly: one 6 MB static binary and Android's driver for NVIDIA cards, with no LXC, Python or Waydroid install needed.

**NVIDIA cards work.** With NVIDIA's driver installed on your computer, games are drawn by the graphics card, at your screen's full refresh rate. Where a computer has two cards, the NVIDIA
one is used. It is for GeForce GTX 900 and newer, with driver version 535 or later; with a driver newer than it knows, Android uses
another card, or else the processor, which is slower.

**X11 works, so Wayland is no longer a requirement.** Games run on X11 and Wayland desktops alike, with the same title bar, full screen, mouse,
keyboard and touch.

| | waydroid-pogue | Waydroid |
|---|---|---|
| **NVIDIA cards, with NVIDIA's driver** | ✅ drawn by the card | ❌ drawn by the processor |
| **X11 desktops** | ✅ | ❌ needs a Wayland session |
| **Wayland desktops** | ✅ | ✅ |
| **AMD and Intel cards** | ✅ | ✅ |

**It contacts nobody.** Not us, not Waydroid, and not Google, which Android asks at every start whether it is online
and what time it is. Only the games use the network, and the download of Android, when you ask for it.

It needs systemd, a Linux kernel with binderfs, `newuidmap` (package `uidmap` on Debian and Ubuntu, part of `shadow` on Arch), and 1.7 GB of
disk space plus the games. The download is about 460 MB, plus 18–75 MB for ARM translation.

## Using it

```
./waydroid-pogue install                   # puts it in your own programs folder and downloads all it needs, ARM translation too
sudo ~/.local/bin/waydroid-pogue setup     # once, if `install` or `check` says so
waydroid-pogue open Game.apk               # starts the game in the file, as a double click on it does
waydroid-pogue install Game.apk            # also .xapk / .apks / .apkm (splits and OBB files)
waydroid-pogue launch com.example.game     # starts Android, shows the game, returns when it ends, stops Android
waydroid-pogue shortcut com.example.game   # puts the game on the desktop and in its menu, with its own icon
waydroid-pogue backup com.example.game     # the game and its saves in one file; `restore` puts them back
waydroid-pogue report                      # a text file about your computer, for when you ask for help
waydroid-pogue uninstall                   # removes waydroid-pogue; games and saves stay (--all: they go too)
```

**A double click on an Android game starts it**, once waydroid-pogue is installed. A game that isn't there yet is installed first, and a newer
file updates it and keeps its saves. An older file doesn't replace a newer game, and one from somebody else, with a different signature,
changes nothing.

It runs as the player, without root: only `setup` needs it, once, on computers that lack something Android needs.

**Games start in a window.** Its maximise button makes the game full screen, where the title bar drops down when the mouse is at the top;
`--fullscreen` starts it that way. In a handheld's game mode, and in Pogue, games are full screen from the start.

**Games fit their window.** Snap it to half the screen or drag its edges: games that can change their size draw themselves anew
for it, and the others are scaled, with black bars where the shapes differ.

**Controllers work** in games that support them, also when plugged in while playing. In Pogue, and with `--menu`, a menu (pause, volume,
screenshot, quit) opens with View+B on a controller, Shift+Esc or the title bar's menu button; while it is open, the game doesn't get
the controller.

The wiki has the rest:
- [Using it without Pogue](https://github.com/geoffwoollams/waydroid-pogue/wiki/Using-it-without-Pogue): setting it up, all commands, folders
- [ARM games](https://github.com/geoffwoollams/waydroid-pogue/wiki/ARM-games): which translator fits
- [Settings](https://github.com/geoffwoollams/waydroid-pogue/wiki/Settings): the title bar, the window, the menu
- [Troubleshooting](https://github.com/geoffwoollams/waydroid-pogue/wiki/Troubleshooting)

## Compared to Waydroid

- NVIDIA's cards draw the games with NVIDIA's driver, and X11 desktops work as well as Wayland ones.
- Only the game is seen, and Android stops when it ends. No Waydroid, LXC or Python has to be installed, and it runs without root
  once set up.
- Android is made to start quickly, within a few seconds.
- While a game plays, what waits for it to end sleeps instead of looking again and again.
- Games fit their window, and come with a title bar, a menu, controllers, shortcuts and backups.
- It contacts nobody.
- Android's network can't reach the services of your own computer, and names from a game's files are never run as commands.

## Thanks

- To [Shiro836](https://github.com/Shiro836) and everyone behind [nvidia-prolapse](https://github.com/Shiro836/nvidia-prolapse) and
  [waydroid-nvidia](https://github.com/Shiro836/waydroid-nvidia), who got Android drawing on NVIDIA cards.
- To the [Waydroid](https://github.com/waydroid/waydroid) developers, whose Android images and display driver this is built on.
- To [LineageOS](https://lineageos.org), and to [Mesa](https://www.mesa3d.org) and its NVK driver.
- To the developers of [passt](https://passt.top), which gives Android its network.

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
