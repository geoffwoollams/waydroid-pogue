"""Types, points and touches on the hidden KWin desktop as a person does, through KWin's "fake input" protocol: the events
come to a program from the desktop, not from itself. Only for tests/hidden-desktop.sh, which says where that desktop is."""
import os
import socket
import struct

LEFT, RIGHT = 0x110, 0x111
KEYS = {'esc': 1, 'tab': 15, 'q': 16, 'w': 17, 'enter': 28, 'shift': 42, 'space': 57, 'up': 103, 'left': 105,
        'right': 106, 'down': 108}


class Input:
    def __init__(self):
        path = os.environ['POGUE_TEST_WAYLAND']
        assert 'tmp' in path, 'not a hidden desktop'
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.connect(path)
        self.next = 2
        self.registry = self._new()
        self._send(1, 1, struct.pack('I', self.registry))         # wl_display.get_registry
        self.fake = None
        for name, interface, version in self._globals():
            if interface == 'org_kde_kwin_fake_input':
                self.fake = self._new()
                text = interface.encode() + b'\0'
                text += b'\0' * (-len(text) % 4)
                self._send(self.registry, 0, struct.pack('II', name, len(interface) + 1) + text +
                           struct.pack('II', min(version, 4), self.fake))
        assert self.fake, 'KWin has no fake input'
        text = b'pogue-overlay test\0\0'
        self._send(self.fake, 0, struct.pack('I', 19) + text + struct.pack('I', 19) + text)
        self._wait()

    def _new(self):
        self.next += 1
        return self.next - 1

    def _send(self, target, opcode, body=b''):
        self.socket.sendall(struct.pack('IHH', target, opcode, 8 + len(body)) + body)

    def _events(self):
        """Until everything sent so far has been done."""
        callback = self._new()
        self._send(1, 0, struct.pack('I', callback))              # wl_display.sync
        data = b''
        while True:
            data += self.socket.recv(65536)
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
                padded = length + -length % 4
                version, = struct.unpack('I', body[8 + padded:12 + padded])
                found.append((name, body[8:7 + length].decode(), version))
        return found

    def _wait(self):
        for _ in self._events():
            pass

    def _do(self, opcode, *values):
        self._send(self.fake, opcode, struct.pack('i' * len(values), *values))
        self._wait()

    def move(self, x, y):
        self._do(9, int(x * 256), int(y * 256))

    def button(self, down, button=LEFT):
        self._do(2, button, int(down))

    def click(self, button=LEFT):
        self.button(True, button)
        self.button(False, button)

    def key(self, name, down):
        self._do(10, KEYS[name], int(down))

    def tap(self, name):
        self.key(name, True)
        self.key(name, False)

    def touch(self, kind, x=0, y=0):
        opcode = {'down': 4, 'move': 5, 'up': 6}[kind]
        self._do(opcode, *((1,) if kind == 'up' else (1, int(x * 256), int(y * 256))))
        self._do(8)
