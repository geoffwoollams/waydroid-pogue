#!/usr/bin/env python3
"""What needs a desktop: moving, resizing and double clicking the window, full screen, and real keys and fingers.
usage: tests/hidden-desktop.sh wayland|x11 tests/desktop.py [demo's options]"""
import os
import re
import subprocess
import sys
import threading
import time

from input import RIGHT, Input

HERE = os.path.dirname(os.path.abspath(__file__))
SCREEN = (1280, 800)
WAYLAND = os.environ['SDL_VIDEO_DRIVER'] == 'wayland'
lines, failed = [], False
demo = subprocess.Popen([os.environ.get('DEMO', f'{HERE}/../build/pogue-overlay-demo'), '--size', '800x500', '--language', 'en', *sys.argv[1:]],
                        stdout=subprocess.PIPE, text=True)
threading.Thread(target=lambda: lines.extend(iter(demo.stdout.readline, '')), daemon=True).start()
hand = Input()


def told(pattern, seconds=3.0):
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
    time.sleep(0.1)
    lines.clear()
    hand.click()
    at = told(r'game: mouse 1 down at (\d+),(\d+)')
    return (spot[0] - int(at[1]), spot[1] - int(at[2])) if at else (-999, -999)


def drag(start, end):
    hand.move(*start)
    time.sleep(0.1)
    hand.button(True)
    time.sleep(0.15)
    for i in range(1, 11):
        hand.move(start[0] + (end[0] - start[0]) * i / 10, start[1] + (end[1] - start[1]) * i / 10)
        time.sleep(0.03)
    hand.button(False)
    time.sleep(0.3)


def double_click(x, y):
    time.sleep(0.7)
    hand.move(x, y)
    time.sleep(0.1)
    hand.click()
    time.sleep(0.12)
    hand.click()


spot = (SCREEN[0] // 2, SCREEN[1] // 2)
check('the window has the keyboard', told('window: focus', 8))
time.sleep(0.5)
x, y = where()
check(f'the window is on the screen, at {x},{y}', x >= 0)

hand.key('shift', True)
hand.tap('esc')
hand.key('shift', False)
check('Shift+Esc opens the menu', told('menu opened'))
time.sleep(0.3)
lines.clear()
hand.tap('w')
hand.click()
time.sleep(0.2)
hand.move(x + 700, y + 300)
hand.click(RIGHT)
check('a right click closes it', told('menu closed'))
check('and the game got none of that', not any('game:' in l for l in lines))
time.sleep(0.3)

drag((x + 300, y + 16), (x + 400, y + 66))
moved = where()
check(f'dragging the title moves the window, to {moved}', abs(moved[0] - x - 100) < 3 and abs(moved[1] - y - 50) < 3)
x, y = moved

lines.clear()
drag((x + 798, y + 300), (x + 858, y + 300))
size = None
while found := told(r'size (\d+)x(\d+)', 0.5):
    size = int(found[1]), int(found[2])
check(f'dragging the right edge makes it wider: {size}', size and 850 <= size[0] <= 866 and size[1] == 532)

double_click(x + 300, y + 16)
check('a double click on the title is full screen', told('window: full screen'))
time.sleep(0.6)
lines.clear()
hand.move(600, 400)
hand.click()
hand.move(640, 1)
time.sleep(0.5)
hand.move(SCREEN[0] - 69, 16)
time.sleep(0.1)
hand.click()
check('the bar comes down at the top, and its button goes back to a window', told('window: window'))
time.sleep(0.6)

x, y = where()
double_click(x + 300, y + 16)
check('full screen again', told('window: full screen'))
time.sleep(0.6)
hand.move(640, 1)
time.sleep(0.4)
hand.move(640, 16)
time.sleep(0.1)
lines.clear()
hand.button(True)
for i in range(1, 21):
    hand.move(640, 16 + i * 8)
    time.sleep(0.03)
time.sleep(0.4)
hand.move(660, 216)
time.sleep(0.2)
hand.button(False)
check('dragging the title out of full screen gives a window', told('window: window'))
time.sleep(0.5)
x, y = where()
if WAYLAND:
    check(f'on the screen, at {x},{y}', x >= 0)
else:
    check(f'held where the title was, at {x},{y}', abs(660 - x - 430) < 12 and abs(216 - y - 16) < 6)

lines.clear()
hand.touch('down', *spot)
hand.touch('up')
check('a finger on the game is the game\'s', told('game: finger down') and told('game: finger up'))
menu_x = x + 860 - int(46 * 3.5)
hand.touch('down', menu_x, y + 16)
hand.touch('up')
check('a finger opens the menu with the bar', told('menu opened'))
time.sleep(0.3)
# the picture is 500 high: Resume is the first item, at 292 to 327 of 720
hand.touch('down', x + 120, y + 32 + 310 * 500 / 720)
hand.touch('up')
check('and chooses Resume', told('menu closed'))
check('the game got none of that', not any('game:' in l for l in lines))
time.sleep(0.4)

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
