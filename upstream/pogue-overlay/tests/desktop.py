#!/usr/bin/env python3
"""What needs a desktop: moving, resizing and double clicking the window, full screen, and keys
from the desktop. Fingers are in touch.txt: these desktops have none to lend. scripts/build.sh runs this in its container.
usage: tests/hidden-desktop.sh windows|x11 tests/desktop.py [demo's options]"""
import os
import re
import subprocess
import sys
import threading
import time

from input import RIGHT, hand as a_hand

HERE = os.path.dirname(os.path.abspath(__file__))
SCREEN = (1280, 800)
WAYLAND = os.environ['SDL_VIDEO_DRIVER'] == 'wayland'
lines, failed = [], False
demo = subprocess.Popen([os.environ.get('DEMO', f'{HERE}/../build/pogue-overlay-demo'), '--size', '800x500', '--language', 'en', '--frames', *sys.argv[1:]],
                        stdout=subprocess.PIPE, text=True)
frames = 0


def listen():
    global frames, failed
    for line in demo.stdout:
        if line.startswith('validation:'):
            print('FAILED ', line, end='', flush=True)
            failed = True
        if line == 'frame\n':
            frames += 1
        else:
            lines.append(line)


threading.Thread(target=listen, daemon=True).start()
hand = a_hand(SCREEN)


def pause(seconds):
    """This long, and until the demo has drawn a few frames more, which can take a while on a busy computer."""
    until, end = frames + 5, time.monotonic() + 15
    time.sleep(seconds)
    while frames < until and time.monotonic() < end and demo.poll() is None:
        time.sleep(0.01)


def told(pattern, seconds=10.0):
    """Waits for a line like this, and takes all lines up to it."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        for i, line in enumerate(lines):
            if found := re.search(pattern, line):
                del lines[:i + 1]
                return found
        time.sleep(0.01)
    return None


def check(name, ok):
    global failed
    print('ok     ' if ok else 'FAILED ', name, flush=True)
    if not ok:
        failed = True
        print('        told:', [l.strip() for l in lines[-12:]])


def where():
    """The window's place on the screen, from a click on the game."""
    hand.move(*spot)
    pause(0.1)
    lines.clear()
    hand.click()
    at = told(r'game: mouse 1 down at (\d+),(\d+)')
    return (spot[0] - int(at[1]), spot[1] - int(at[2])) if at else (-999, -999)


def drag(start, end):
    hand.move(*start)
    pause(0.1)
    hand.button(True)
    pause(0.15)
    for i in range(1, 11):
        hand.move(start[0] + (end[0] - start[0]) * i / 10, start[1] + (end[1] - start[1]) * i / 10)
        time.sleep(0.03)
    hand.button(False)
    pause(0.3)


def bring_bar(x):
    """To the top of the full screen and onto the bar at x. It leaves if the pointer rests for 750 ms."""
    until, end = frames + 8, time.monotonic() + 15
    enough = time.monotonic() + 0.4
    while time.monotonic() < enough or frames < until and time.monotonic() < end:
        hand.move(x + frames % 2, 1)
        time.sleep(0.02)
    hand.move(x, 16)
    time.sleep(0.05)


def double_click(x, y):
    pause(0.7)
    hand.move(x, y)
    pause(0.1)
    hand.click()
    time.sleep(0.12)
    hand.button(True)
    # a hand is never quite still. If it is, SDL takes the release for the start of a drag, and sway believes it
    pause(0.05)
    hand.move(x + 1, y)
    pause(0.02)
    hand.button(False)


spot = (SCREEN[0] // 2, SCREEN[1] // 2)
check('the window has the keyboard', told('window: focus', 8))
pause(0.5)
x, y = where()
check(f'the window is on the screen, at {x},{y}', x >= 0)

hand.key('shift', True)
hand.tap('esc')
hand.key('shift', False)
check('Shift+Esc opens the menu', told('menu opened'))
pause(0.3)
lines.clear()
hand.tap('w')
hand.move(x + 100, y + 150)
hand.click()
pause(0.2)
hand.move(x + 700, y + 300)
hand.click(RIGHT)
check('a right click closes it', told('menu closed'))
check('and the game got none of that', not any('game:' in l for l in lines))
pause(0.3)

# to a place with room for what follows, wherever the desktop put it
drag((x + 300, y + 16), (200 + 300, 120 + 16))
moved = where()
check(f'dragging the title moves the window, to {moved}', abs(moved[0] - 200) < 3 and abs(moved[1] - 120) < 3)
x, y = moved

lines.clear()
drag((x + 798, y + 300), (x + 858, y + 300))
size = None
while found := told(r'size (\d+)x(\d+)', 1):
    size = int(found[1]), int(found[2])
check(f'dragging the right edge makes it wider: {size}', size and 850 <= size[0] <= 866 and size[1] == 532)

double_click(x + 300, y + 16)
check('a double click on the title is full screen', told('window: full screen'))
pause(0.6)
lines.clear()
hand.move(600, 400)
hand.click()
bring_bar(SCREEN[0] - 69)
hand.click()
check('the bar comes down at the top, and its button goes back to a window', told('window: window'))
pause(0.6)

x, y = where()
double_click(x + 300, y + 16)
check('full screen again', told('window: full screen'))
pause(0.6)
bring_bar(640)
lines.clear()
hand.button(True)
for i in range(1, 21):
    hand.move(640, 16 + i * 8)
    time.sleep(0.03)
pause(0.4)
hand.move(660, 216)
pause(0.2)
hand.button(False)
check('dragging the title out of full screen gives a window', told('window: window'))
pause(0.5)
x, y = where()
if WAYLAND:
    check(f'on the screen, at {x},{y}', x >= 0)
else:
    check(f'held where the title was, at {x},{y}', abs(660 - x - 430) < 12 and abs(216 - y - 16) < 6)

if not WAYLAND:   # there, a program isn't told it is minimised
    hand.move(x + 860 - 46 * 2 - 23, y + 16)
    hand.click()
    check('minimise', told('window: minimised'))
    sys.exit((demo.kill(), failed)[1])
hand.move(x + 860 - 23, y + 16)
hand.click()
check('close quits', told('action: quit 1'))
try:
    check('and the demo ends', demo.wait(5) == 0)
except subprocess.TimeoutExpired:
    demo.kill()
    check('and the demo ends', False)
sys.exit(failed)
