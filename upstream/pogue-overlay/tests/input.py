"""Types and points on a hidden desktop as a person does: the events come to a program from the desktop, not from itself.
XTEST on X11; on Wayland the protocols of sway for a pointer and a keyboard. Only for tests/hidden-desktop.sh."""
import ctypes
import os
import socket
import struct
import tempfile
import time

LEFT, RIGHT = 0x110, 0x111
KEYS = {'esc': 1, 'tab': 15, 'q': 16, 'w': 17, 'enter': 28, 'shift': 42, 'space': 57, 'up': 103, 'left': 105,
        'right': 106, 'down': 108}
KEYMAP = b'''xkb_keymap {
xkb_keycodes { include "evdev+aliases(qwerty)" };
xkb_types { include "complete" };
xkb_compat { include "complete" };
xkb_symbols { include "pc+us+inet(evdev)" };
};\0'''


class Hand:
    def click(self, button=LEFT):
        self.button(True, button)
        time.sleep(0.05)   # as long as a person: in no time at all, a desktop starts moving the window after the release
        self.button(False, button)

    def tap(self, name):
        self.key(name, True)
        self.key(name, False)


class X11(Hand):
    def __init__(self):
        self.x = ctypes.CDLL('libX11.so.6')
        self.test = ctypes.CDLL('libXtst.so.6')
        self.x.XOpenDisplay.restype = ctypes.c_void_p
        self.display = ctypes.c_void_p(self.x.XOpenDisplay(None))
        assert self.display, 'no X11 display'

    def _do(self, function, *values):
        function(self.display, *values, ctypes.c_ulong(0))
        self.x.XSync(self.display, 0)

    def move(self, x, y):
        self._do(self.test.XTestFakeMotionEvent, -1, int(x), int(y))

    def button(self, down, button=LEFT):
        self._do(self.test.XTestFakeButtonEvent, {LEFT: 1, RIGHT: 3}[button], int(down))

    def key(self, name, down):
        self._do(self.test.XTestFakeKeyEvent, KEYS[name] + 8, int(down))


class Wayland(Hand):
    def __init__(self, screen):
        self.screen = screen
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.connect(os.path.join(os.environ['XDG_RUNTIME_DIR'], os.environ['WAYLAND_DISPLAY']))
        self.next = 2
        self.registry = self._new()
        self._send(1, 1, struct.pack('I', self.registry))         # wl_display.get_registry
        found = {interface: name for name, interface in self._globals()}
        seat = self._bind(found, 'wl_seat')
        pointers = self._bind(found, 'zwlr_virtual_pointer_manager_v1')
        keyboards = self._bind(found, 'zwp_virtual_keyboard_manager_v1')
        self.pointer, self.keyboard = self._new(), self._new()
        self._send(pointers, 0, struct.pack('II', seat, self.pointer))
        self._send(keyboards, 0, struct.pack('II', seat, self.keyboard))
        with tempfile.TemporaryFile() as file:
            file.write(KEYMAP)
            file.flush()
            body = struct.pack('II', 1, len(KEYMAP))
            socket.send_fds(self.socket, [struct.pack('IHH', self.keyboard, 0, 8 + len(body)) + body], [file.fileno()])
            self._wait()

    def _new(self):
        self.next += 1
        return self.next - 1

    def _send(self, target, opcode, body=b''):
        self.socket.sendall(struct.pack('IHH', target, opcode, 8 + len(body)) + body)

    def _bind(self, found, interface):
        assert interface in found, f'this desktop has no {interface}'
        new = self._new()
        text = interface.encode() + b'\0'
        self._send(self.registry, 0, struct.pack('II', found[interface], len(text)) + text + b'\0' * (-len(text) % 4) +
                   struct.pack('II', 1, new))
        return new

    def _events(self):
        """Until everything sent so far has been done."""
        callback = self._new()
        self._send(1, 0, struct.pack('I', callback))              # wl_display.sync
        data = b''
        while True:
            got = self.socket.recv(65536)
            assert got, 'the desktop is gone'
            data += got
            while len(data) >= 8:
                target, opcode, size = struct.unpack('IHH', data[:8])
                if len(data) < size:
                    break
                body, data = data[8:size], data[size:]
                if target == callback:
                    return
                if target == 1 and opcode == 0:
                    raise RuntimeError(body)
                yield target, opcode, body

    def _globals(self):
        found = []
        for target, opcode, body in self._events():
            if target == self.registry and opcode == 0:
                name, length = struct.unpack('II', body[:8])
                found.append((name, body[8:7 + length].decode()))
        return found

    def _wait(self):
        for _ in self._events():
            pass

    @staticmethod
    def _now():
        return int(time.monotonic() * 1000) & 0xffffffff

    def move(self, x, y):
        self._send(self.pointer, 1, struct.pack('IIIII', self._now(), int(x), int(y), *self.screen))
        self._send(self.pointer, 4)
        self._wait()

    def button(self, down, button=LEFT):
        self._send(self.pointer, 2, struct.pack('III', self._now(), button, int(down)))
        self._send(self.pointer, 4)
        self._wait()

    def key(self, name, down):
        self._send(self.keyboard, 1, struct.pack('III', self._now(), KEYS[name], int(down)))
        if name == 'shift':
            self._send(self.keyboard, 2, struct.pack('IIII', int(down), 0, 0, 0))
        self._wait()


def hand(screen):
    return Wayland(screen) if os.environ['SDL_VIDEO_DRIVER'] == 'wayland' else X11()
