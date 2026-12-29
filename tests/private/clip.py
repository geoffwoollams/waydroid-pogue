#!/usr/bin/python3
"""The hidden desktop's clipboard. clip.py set <text | @length>: holds it until somebody else copies something. clip.py get"""
import sys
import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GLib, Gtk

board = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
if sys.argv[1] == "get":
    print(board.wait_for_text())
else:
    text = sys.argv[2]
    board.set_text("x" * int(text[1:]) if text.startswith("@") else text, -1)
    GLib.timeout_add(500, lambda: board.connect("owner-change", lambda *_: Gtk.main_quit()) and False)
    Gtk.main()
