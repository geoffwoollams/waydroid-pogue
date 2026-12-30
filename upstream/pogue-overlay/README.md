<p align="center"><img src=".github/pogue-overlay.svg" width="128" alt=""></p>

<h1 align="center">pogue-overlay</h1>

<p align="center"><i>One menu and title bar for every game.</i></p>

An in-game menu and a title bar for programs that show one game: emulators and other runners.
[Pogue](https://github.com/geoffwoollams/pogue)'s runners use it. They look and behave like wine-pogue's, by controller,
keyboard, mouse and touch, in 21 languages.

![The menu over the demo](.github/menu.png)

- **The menu** opens with View+B (Create+Circle, Minus+A), Shift+Esc, or a short press of the Xbox or PS button while Steam
  isn't running: resume, save and load states, volume, screenshot, pause, quit, and items of the host's own such as changing
  discs. While it is open no input reaches the game. Holding View+B (Create+Circle, Minus+A) for five seconds quits the
  game.
- **The title bar** has the game's name and picture, and buttons for the menu, minimise, full screen and close. It is above
  the picture in a window, and slides down in full screen when the pointer is at the top or on a swipe down from there. In
  Steam's game mode it is left out.

It draws into plain pixels, so it works with any graphics API.

## Settings

These variables change it:

| Variable | |
|---|---|
| `POGUE_OVERLAY` | `0`: no menu |
| `POGUE_OVERLAY_BAR` | `0`: no title bar |
| `POGUE_OVERLAY_TITLE` | the game's name |
| `POGUE_OVERLAY_ICON` | its picture, PNG or JPEG |
| `POGUE_OVERLAY_LOGO` | the launcher's logo, at the top of the menu; without one the game's picture is there |
| `POGUE_OVERLAY_COLOR` | the accent, `#4aa3ff` |
| `POGUE_OVERLAY_GAMERTAG`, `POGUE_OVERLAY_GAMERPIC` | the player's name and picture |
| `POGUE_OVERLAY_LANGUAGE` | `en`, `mi`, `zh-CN`, `zh-TW`, `fr`, `ru`, `es`, `pt-BR`, `de`, `ja`, `ko`, `it`, `pl`, `uk`, `tr`, `hi`, `id`, `vi`, `th`, `ar` or `en-x-pirate`; else the desktop's |
| `POGUE_OVERLAY_HOME_WITH_STEAM` | `1`: the Xbox or PS button opens the menu also while Steam runs |
| `POGUE_CONTROLLERS` | `1`: the launcher shares controllers with the games as they do among themselves, so a game may listen while it isn't in front |
| `POGUE_START` | a name for this start of the game, a new one each time, for games that are many programs |
| `POGUE_OVERLAY_PAUSE` | `0`: opening the menu doesn't pause the game (the player can change it) |
| `POGUE_OVERLAY_DISCONNECT` | when a controller is lost: `1` opens the menu, which pauses the game unless that is off, `pause` always pauses it, `0` does nothing |
| `POGUE_OVERLAY_THEME` | the bar: `light`, `dark` or `auto` |
| `POGUE_OVERLAY_MOTION` | `0`: nothing slides or moves |
| `POGUE_OVERLAY_TIME_LEFT` | a file with the moment the player's time is over, in milliseconds since the computer started; the menu shows the minutes that are left, also when the file changes; or the word `unlimited`, which it shows too |
| `POGUE_OVERLAY_FONT` | a font file for characters the built-in ones lack, before the system's |

## Licence

LGPL 3 or later ([COPYING.LIB](COPYING.LIB)). Parts are from wine-pogue.

One term is added under section 7(b) of the GPL 3: the attribution **"Based on pogue-overlay by Geoff Woollams,
https://github.com/geoffwoollams/pogue-overlay"** must be kept in every copy, modified version and work based on it. [NOTICE](NOTICE)
says where.

What it includes from others is in
[THIRD-PARTY.md](THIRD-PARTY.md): all of it may be linked into GPL-2.0-only, GPL-3.0 and BSD programs. A program linked with
it statically has to let its users link it again with a changed overlay (LGPL 3, section 4): with public source it does.
