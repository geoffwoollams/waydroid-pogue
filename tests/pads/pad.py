#!/usr/bin/python3 -I
"""A made-up controller, for as long as its standard input is open. Each line there is what it does:
  down NAME | up NAME    NAME: a b view menu xbox up down left right (the last four: buttons, as some controllers have them)
  x NUMBER               the left stick, -32768 to 32767
  unplug | plug          away, and back as a new device
A number as its argument, from 1, is its model.
The whole computer sees it, its desktop too: only for a virtual machine."""
import fcntl, os, struct, sys

KEYS = {"a": 0x130, "b": 0x131, "view": 0x13A, "menu": 0x13B, "xbox": 0x13C, "up": 0x220, "down": 0x221, "left": 0x222, "right": 0x223}
EV_SYN, EV_KEY, EV_ABS = 0, 1, 3
UI_SET_EVBIT, UI_SET_KEYBIT, UI_SET_ABSBIT = 0x40045564, 0x40045565, 0x40045567
UI_DEV_SETUP, UI_ABS_SETUP, UI_DEV_CREATE = 0x405C5503, 0x401C5504, 0x5501

model = int(sys.argv[1]) if len(sys.argv) > 1 else 1


def plug():
    fd = os.open("/dev/uinput", os.O_WRONLY)
    for kind in EV_KEY, EV_ABS:
        fcntl.ioctl(fd, UI_SET_EVBIT, kind)
    for key in [*KEYS.values(), 0x133, 0x134, 0x136, 0x137, 0x13D, 0x13E]:
        fcntl.ioctl(fd, UI_SET_KEYBIT, key)
    for axis in 0, 1, 3, 4:
        fcntl.ioctl(fd, UI_SET_ABSBIT, axis)
        fcntl.ioctl(fd, UI_ABS_SETUP, struct.pack("H2x6i", axis, 0, -32768, 32767, 16, 128, 0))
    fcntl.ioctl(fd, UI_DEV_SETUP, struct.pack("4H80sI", 3, 0x1209, model, 1, f"Pogue test pad {model}".encode(), 0))
    fcntl.ioctl(fd, UI_DEV_CREATE)
    return fd


fd = plug()
print("ready", flush=True)
for line in sys.stdin:
    what, *name = line.split()
    if what == "unplug": os.close(fd)
    elif what == "plug": fd = plug()
    else:
        event = (EV_ABS, 0, int(name[0])) if what == "x" else (EV_KEY, KEYS[name[0]], int(what == "down"))
        os.write(fd, struct.pack("qqHHi", 0, 0, *event) + struct.pack("qqHHi", 0, 0, EV_SYN, 0, 0))
