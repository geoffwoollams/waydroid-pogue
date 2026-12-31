<p align="center"><img src=".github/waydroid-pogue.svg" width="128" alt=""></p>

<h1 align="center">waydroid-pogue</h1>

<p align="center"><i>Android games, no Android in sight.</i></p>

<h3 align="center">✅ NVIDIA &nbsp; ✅ X11 &nbsp; ✅ Wayland &nbsp; ✅ AMD &nbsp; ✅ Intel</h3>

<p align="center"><img src=".github/demo.webp" width="830" alt="Double-click an APK. It just opens: a double click on a file in a file manager, and seconds later the game is running in its own window, then full screen."></p>

<p align="center"><sub>Racing footage: <a href="https://github.com/agateau/pixelwheels">Pixel Wheels</a> by Aurélien Gâteau and contributors. It and this animation are under <a href="https://creativecommons.org/licenses/by-sa/4.0/">CC BY-SA 4.0</a>.</sub></p>

Plays Android games on Linux with a double click. There is no home screen, status bar, settings or boot logo: the game opens in its own
window, and Android stops when the game ends.

## Quick start

```bash
wget https://github.com/geoffwoollams/waydroid-pogue/releases/latest/download/waydroid-pogue
chmod +x waydroid-pogue
./waydroid-pogue install
# sudo ./waydroid-pogue setup     (only if install asks for it)
```

Then double-click an Android game (`.apk`, `.xapk`, `.apks` or `.apkm`), or open it in a terminal:

```bash
waydroid-pogue open Game.apk
```

If the terminal doesn't know the command yet, do what `install` says about it, or write `~/.local/bin/waydroid-pogue`.

`install` needs no root. It puts waydroid-pogue in your own programs folder and in the menu of programs, and downloads Android and what runs games
made for ARM phones, which most are: 460 to 520 MB. The file you downloaded can be deleted afterwards.

**What it needs:** a 64-bit PC (x86_64) with systemd, a Linux kernel with binderfs, 1.7 GB of disk space plus the games, and these packages:

| | |
|---|---|
| Debian, Ubuntu | `sudo apt install uidmap acl curl xz-utils` |
| Arch | `sudo pacman -S --needed shadow acl curl xz` |
| Fedora | `sudo dnf install shadow-utils acl curl xz` |

## Playing

**A double click on an Android game starts it.** A game that isn't there yet is installed first, and a newer file updates it and keeps its saves.
An older file doesn't replace a newer game, and one from somebody else, with a different signature, changes nothing.

**Game files show the game's own icon** in Dolphin, GNOME Files, Nemo, Thunar, Caja, PCManFM and PCManFM-Qt.

- GNOME Files needs `sudo ~/.local/bin/waydroid-pogue setup` once. `install` and `update` say so when it has to be done, or done again.
- Dolphin needs KDE Frameworks 6.6 or newer. If you have changed its previews before, tick "Android package" in its settings, under previews.
- Nemo leaves out files over 1 MB until you raise that limit in its preferences, under previews.
- Thunar needs the package `tumbler`.

**Games start in a window.** Its maximise button makes the game full screen, where the title bar drops down when the mouse is at the top;
`--fullscreen` starts it that way. In a handheld's game mode games are full screen from the start.

**The network is your choice.** With `--local-network` nothing on the internet can be reached, only your own network and VPNs. With `--internet-only`
it is the other way round: games can use the internet, but reach nothing else on this computer, in your network or in a VPN that links computers.
With `--no-network` they reach nothing at all. These go with `start`, `launch`, `open` and `shortcut`, and count when Android starts.

`waydroid-pogue disablenet` keeps all games from the internet until `enablenet`, and with a package name behind it, only that game. `limitnet` does
the same for what `--internet-only` is. A game's own setting counts for more than the one for all, so one game can be let through, or kept out;
`defaultnet` with its name takes that setting away again. The options above count for more than these settings.

A game kept from the internet has no network at all, and Android downloads nothing for it. While a game is kept from it, video streams by RTSP
and Android's IPsec sockets don't work in the others either. While a game may use only the internet, Android's download service gets nothing from
your network for the others.
Keeping single games from the network takes Linux's packet filter, nf_tables, which nearly every distribution has.

**The microphone and the clipboard are off.** A game hears only silence, and can't see what you copied elsewhere or copy anything itself, until you
allow it by name: `waydroid-pogue enablemic` and `enableclipboard`. `disablemic` and `disableclipboard` take that back.

**Games fit their window.** Snap it to half the screen or drag its edges: games that can change their size draw themselves anew
for it, and the others are scaled, with black bars where the shapes differ.

**Controllers work** in games that support them, also when plugged in while playing. With `--menu`, a menu (pause, volume, screenshot, quit) opens
with View+B on a controller, Shift+Esc or the title bar's menu button; while it is open, the game doesn't get the controller. While Steam isn't
running, a short press of the Xbox or PS button opens and closes it too.

**A controller plays one game at a time:** the one used last, also while another program's window is in front. To play with two people, give each
game a controller of its own. `waydroid-pogue controllers` lists those that are plugged in with their ids, and `--controller` with one of them, for
`launch`, `open` and `shortcut`, gives it to that start, whatever window is in front. The game then has no others; for several, write it once for each.

**Two players, one Android game, one computer:** give the second player an Android too, with games and saves of its own. It is a folder of your
choice, and each command for it starts with that folder and the first one's, which is `~/.local/share/waydroid-pogue`:

```
export FIRST=~/.local/share/waydroid-pogue SECOND=~/second-player
second() { WAYDROID_POGUE_HOME=$SECOND WAYDROID_POGUE_SYSTEM=$FIRST waydroid-pogue "$@"; }
second install --from $FIRST com.example.game                          # the game, as the first one has it
waydroid-pogue launch com.example.game --controller ID &               # player one; `controllers` lists the ids
second launch com.example.game --controller OTHER-ID --with $FIRST     # player two
```

`--with` puts a network cable between the two, so that games that look for others in the same Wi-Fi find each other. Nothing else is on it, and a
game kept from the internet doesn't get it. The second Android takes about 0.5 GB of memory more, besides what the game needs. To remove it:
`second stop`, `second purge`, and delete its folder.

**MIDI keyboards work** in apps that support them, such as those for learning the piano: plug one in by USB, before or while you play. While an app
uses it, other programs on the computer can't.

```
waydroid-pogue open Game.apk --fullscreen  # full screen from the start
waydroid-pogue apps                        # the installed games and their package names
waydroid-pogue packages                    # a table of what is installed: names, package names, what each may use, sizes, cache
waydroid-pogue launch com.example.game     # plays an installed game
waydroid-pogue controllers                 # the controllers that are plugged in, with their ids
waydroid-pogue disablenet com.example.game # no internet for this game; without a name, for all games
waydroid-pogue enablemic com.example.game  # lets a game use the microphone; `enableclipboard`: the clipboard
waydroid-pogue shortcut com.example.game   # puts the game on the desktop and in its menu, with its own icon
waydroid-pogue backup com.example.game     # the game and its saves in one file; `restore` puts them back
waydroid-pogue clearcache com.example.game # frees disk space, saves stay; without a name, for all games
waydroid-pogue cleardata com.example.game  # deletes a game's saves and settings, to start it over; asks first
waydroid-pogue uninstall com.example.game  # removes a game and its saves
waydroid-pogue report                      # a text file about your computer, for when you ask for help
waydroid-pogue update                      # gets the newest version; games and saves stay
waydroid-pogue uninstall                   # removes waydroid-pogue; games and saves stay (--all: they go too)
```

The wiki has the rest:
- [Using it](https://github.com/geoffwoollams/waydroid-pogue/wiki/Using-it): setting it up, all commands, folders
- [ARM games](https://github.com/geoffwoollams/waydroid-pogue/wiki/ARM-games): which translator fits
- [Settings](https://github.com/geoffwoollams/waydroid-pogue/wiki/Settings): the title bar, the window, the menu
- [Troubleshooting](https://github.com/geoffwoollams/waydroid-pogue/wiki/Troubleshooting)

## Graphics cards and desktops

| | waydroid-pogue | Waydroid |
|---|---|---|
| **NVIDIA cards, with NVIDIA's driver** | ✅ drawn by the card | ❌ drawn by the processor |
| **X11 desktops** | ✅ | ❌ needs a Wayland session |
| **Wayland desktops** | ✅ | ✅ |
| **AMD and Intel cards** | ✅ | ✅ |

**NVIDIA cards work.** With NVIDIA's driver installed on your computer, games are drawn by the graphics card, at your screen's full refresh rate.
Where a computer has two cards, the NVIDIA one is used. It is for GeForce GTX 900 and newer, with driver version 535 or later; with a driver newer
than it knows, Android uses another card, or else the processor, which is slower.

**X11 works, so Wayland is no longer a requirement.** Games run on X11 and Wayland desktops alike, with the same title bar, full screen, mouse,
keyboard and touch.

**It contacts nobody.** Not us, not Waydroid, and not Google, which Android asks at every start whether it is online
and what time it is. Only the games use the network, and downloads and updates of waydroid-pogue and Android, when you ask for them.

It is a cut-down Android 13 (LineageOS 20, from [Waydroid](https://waydro.id)); no LXC, Python or Waydroid has to be installed.

## Compared to Waydroid

- NVIDIA's cards draw the games with NVIDIA's driver, and X11 desktops work as well as Wayland ones.
- Only the game is seen, and Android stops when it ends. No Waydroid, LXC or Python has to be installed, and it runs without root
  once set up.
- Android is made to start quickly, within a few seconds.
- While a game plays, what waits for it to end sleeps instead of looking again and again.
- A double click on a game starts it, and game files show their own icons in file managers.
- Games fit their window, and come with a title bar, controllers, shortcuts and backups.
- It contacts nobody.
- Android's network can't reach the services of your own computer, and names from a game's files are never run as commands.

## With Pogue

[Pogue](https://github.com/geoffwoollams/pogue) plays Android games with waydroid-pogue and does all of this for you: it downloads and updates it, and
has your Android games in its library. Its games are full screen, with its menu.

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
says where. `waydroid-pogue licenses` shows the licences of everything that comes with it.

The ARM translators are proprietary and are not redistributed here. Players download them from where waydroid_script
gets them:
- libhoudini (Intel, from Google Play Games for PC);
- libndk_translation (Google, from ChromeOS), whose licence allows AMD CPUs only.

Android is a trademark of Google LLC. This project isn't connected with Google, LineageOS or Waydroid.
