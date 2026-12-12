#!/usr/bin/env python3

# SPDX-FileCopyrightText: Distronode Corporation
#
# SPDX-License-Identifier: Apache-2.0

"""Tiny X11 driver over ctypes (no xdotool here). Uses $DISPLAY.

xt.py list                       windows with name, geometry, map state
xt.py find <substr>              ids of mapped toplevels whose name contains substr
xt.py named <name>               ids of mapped toplevels whose name is exactly name
xt.py geom <id>                  x y w h of a window (root-relative)
xt.py colours <id>               how many distinct colours a window's pixels hold
xt.py move <x> <y>               pointer
xt.py click <x> <y> [button]
xt.py key <keysym> [...]         e.g. Tab, Return, ctrl+a
xt.py type <text>
xt.py focus <id>
xt.py resize <id> <w> <h>
xt.py moveresize <id> <x> <y> <w> <h>
"""
import os
import sys

if not os.environ.get("BWH_RUN"):
    sys.exit("run this through `harness.sh run`, never against your own session")

import ctypes
import ctypes.util
import time

x11 = ctypes.CDLL(ctypes.util.find_library("X11"))
xtst = ctypes.CDLL(ctypes.util.find_library("Xtst"))
x11.XOpenDisplay.restype = ctypes.c_void_p
x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
x11.XDefaultRootWindow.restype = ctypes.c_ulong
x11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
x11.XKeysymToKeycode.restype = ctypes.c_ubyte
x11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
x11.XStringToKeysym.restype = ctypes.c_ulong
x11.XStringToKeysym.argtypes = [ctypes.c_char_p]
x11.XFlush.argtypes = [ctypes.c_void_p]
x11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
xtst.XTestFakeMotionEvent.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_ulong]
xtst.XTestFakeButtonEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
xtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]
x11.XQueryTree.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.POINTER(ctypes.c_ulong)), ctypes.POINTER(ctypes.c_uint)]
x11.XFetchName.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_char_p)]
x11.XSetInputFocus.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
x11.XResizeWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_uint, ctypes.c_uint]
x11.XMoveResizeWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.c_uint, ctypes.c_uint]
x11.XRaiseWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
x11.XTranslateCoordinates.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.POINTER(ctypes.c_int), ctypes.POINTER(ctypes.c_int), ctypes.POINTER(ctypes.c_ulong)]


class XWindowAttributes(ctypes.Structure):
    _fields_ = [("x", ctypes.c_int), ("y", ctypes.c_int), ("width", ctypes.c_int), ("height", ctypes.c_int),
                ("border_width", ctypes.c_int), ("depth", ctypes.c_int), ("visual", ctypes.c_void_p),
                ("root", ctypes.c_ulong), ("class", ctypes.c_int), ("bit_gravity", ctypes.c_int),
                ("win_gravity", ctypes.c_int), ("backing_store", ctypes.c_int), ("backing_planes", ctypes.c_ulong),
                ("backing_pixel", ctypes.c_ulong), ("save_under", ctypes.c_int), ("colormap", ctypes.c_ulong),
                ("map_installed", ctypes.c_int), ("map_state", ctypes.c_int), ("all_event_masks", ctypes.c_long),
                ("your_event_mask", ctypes.c_long), ("do_not_propagate_mask", ctypes.c_long),
                ("override_redirect", ctypes.c_int), ("screen", ctypes.c_void_p)]


x11.XGetWindowAttributes.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(XWindowAttributes)]


class XImage(ctypes.Structure):
    # The leading fields of Xlib's XImage, as far as the pixel layout; the rest is unused.
    _fields_ = [("width", ctypes.c_int), ("height", ctypes.c_int), ("xoffset", ctypes.c_int),
                ("format", ctypes.c_int), ("data", ctypes.POINTER(ctypes.c_ubyte)), ("byte_order", ctypes.c_int),
                ("bitmap_unit", ctypes.c_int), ("bitmap_bit_order", ctypes.c_int), ("bitmap_pad", ctypes.c_int),
                ("depth", ctypes.c_int), ("bytes_per_line", ctypes.c_int), ("bits_per_pixel", ctypes.c_int)]


x11.XGetImage.restype = ctypes.POINTER(XImage)
x11.XGetImage.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_int, ctypes.c_uint, ctypes.c_uint,
                          ctypes.c_ulong, ctypes.c_int]
ZPIXMAP = 2

d = x11.XOpenDisplay(None)
if not d:
    sys.exit("cannot open display")
root = x11.XDefaultRootWindow(d)


def children(w):
    r, p = ctypes.c_ulong(), ctypes.c_ulong()
    ch = ctypes.POINTER(ctypes.c_ulong)()
    n = ctypes.c_uint()
    x11.XQueryTree(d, w, ctypes.byref(r), ctypes.byref(p), ctypes.byref(ch), ctypes.byref(n))
    return [ch[i] for i in range(n.value)]


x11.XInternAtom.restype = ctypes.c_ulong
x11.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
x11.XGetWindowProperty.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_long, ctypes.c_long,
                                   ctypes.c_int, ctypes.c_ulong, ctypes.POINTER(ctypes.c_ulong),
                                   ctypes.POINTER(ctypes.c_int), ctypes.POINTER(ctypes.c_ulong),
                                   ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.POINTER(ctypes.c_ubyte))]
NET_WM_NAME = x11.XInternAtom(d, b"_NET_WM_NAME", 0)
UTF8_STRING = x11.XInternAtom(d, b"UTF8_STRING", 0)


def name(w):
    # _NET_WM_NAME first: GTK leaves WM_NAME unset for a title Latin-1 cannot hold, such
    # as "bridgewatch — Settings".
    kind, fmt, n, after = ctypes.c_ulong(), ctypes.c_int(), ctypes.c_ulong(), ctypes.c_ulong()
    data = ctypes.POINTER(ctypes.c_ubyte)()
    if (x11.XGetWindowProperty(d, w, NET_WM_NAME, 0, 1024, 0, UTF8_STRING, ctypes.byref(kind), ctypes.byref(fmt),
                               ctypes.byref(n), ctypes.byref(after), ctypes.byref(data)) == 0
            and data and n.value):
        return ctypes.string_at(data, n.value).decode("utf-8", "replace")
    s = ctypes.c_char_p()
    if x11.XFetchName(d, w, ctypes.byref(s)) and s.value:
        return s.value.decode("utf-8", "replace")
    return ""


def attrs(w):
    a = XWindowAttributes()
    x11.XGetWindowAttributes(d, w, ctypes.byref(a))
    return a


def geom(w):
    a = attrs(w)
    rx, ry, c = ctypes.c_int(), ctypes.c_int(), ctypes.c_ulong()
    x11.XTranslateCoordinates(d, w, root, 0, 0, ctypes.byref(rx), ctypes.byref(ry), ctypes.byref(c))
    return rx.value, ry.value, a.width, a.height, a.map_state


def keycode(sym):
    ks = x11.XStringToKeysym(sym.encode())
    if not ks:
        sys.exit(f"unknown keysym {sym}")
    return x11.XKeysymToKeycode(d, ks)


MODS = {"ctrl": "Control_L", "shift": "Shift_L", "alt": "Alt_L"}


def key(combo):
    parts = combo.split("+")
    mods = [keycode(MODS[p]) for p in parts[:-1]]
    k = keycode(parts[-1])
    for m in mods:
        xtst.XTestFakeKeyEvent(d, m, 1, 0)
    xtst.XTestFakeKeyEvent(d, k, 1, 0)
    xtst.XTestFakeKeyEvent(d, k, 0, 0)
    for m in reversed(mods):
        xtst.XTestFakeKeyEvent(d, m, 0, 0)
    x11.XSync(d, 0)
    time.sleep(0.05)


def type_text(text):
    for ch in text:
        sym = {" ": "space", ":": "colon", "/": "slash", ".": "period", "-": "minus", "_": "underscore",
               "=": "equal", '"': "quotedbl", ",": "comma"}.get(ch, ch)
        if ch.isupper() or ch in ':_"':
            key("shift+" + (sym.lower() if ch.isupper() else {":": "semicolon", "_": "minus", '"': "apostrophe"}[ch]))
        else:
            key(sym)


cmd, args = sys.argv[1], sys.argv[2:]
if cmd == "list":
    for w in children(root):
        x, y, wd, h, m = geom(w)
        print(f"0x{w:x}\t{x},{y}\t{wd}x{h}\tmap={m}\t{name(w)!r}")
elif cmd == "find":
    for w in children(root):
        x, y, wd, h, m = geom(w)
        if m == 2 and args[0] in name(w):
            print(f"0x{w:x}")
elif cmd == "named":
    for w in children(root):
        if geom(w)[4] == 2 and name(w) == args[0]:
            print(f"0x{w:x}")
elif cmd == "geom":
    print(*geom(int(args[0], 0))[:4])
elif cmd == "colours":
    # Read straight from the X server (no capture tool needed): a webview that drew
    # nothing, or failed to load its page, is one flat colour.
    w = int(args[0], 0)
    a = attrs(w)
    img = x11.XGetImage(d, w, 0, 0, a.width, a.height, ctypes.c_ulong(-1).value, ZPIXMAP)
    if not img:
        sys.exit("XGetImage failed")
    im = img.contents
    if im.bits_per_pixel != 32:
        sys.exit(f"unexpected {im.bits_per_pixel} bits per pixel")
    raw = ctypes.string_at(im.data, im.bytes_per_line * im.height)
    seen = set()
    for row in range(im.height):
        line = raw[row * im.bytes_per_line:row * im.bytes_per_line + im.width * 4]
        seen.update(line[i:i + 3] for i in range(0, len(line), 4))
    print(len(seen))
elif cmd == "move":
    xtst.XTestFakeMotionEvent(d, -1, int(args[0]), int(args[1]), 0)
    x11.XSync(d, 0)
elif cmd == "click":
    b = int(args[2]) if len(args) > 2 else 1
    xtst.XTestFakeMotionEvent(d, -1, int(args[0]), int(args[1]), 0)
    x11.XSync(d, 0)
    time.sleep(0.1)
    xtst.XTestFakeButtonEvent(d, b, 1, 0)
    x11.XSync(d, 0)
    time.sleep(0.05)
    xtst.XTestFakeButtonEvent(d, b, 0, 0)
    x11.XSync(d, 0)
elif cmd == "key":
    for a in args:
        key(a)
elif cmd == "type":
    type_text(args[0])
elif cmd == "focus":
    w = int(args[0], 0)
    x11.XRaiseWindow(d, w)
    x11.XSetInputFocus(d, w, 1, 0)
    x11.XSync(d, 0)
elif cmd == "resize":
    x11.XResizeWindow(d, int(args[0], 0), int(args[1]), int(args[2]))
    x11.XSync(d, 0)
elif cmd == "moveresize":
    x11.XMoveResizeWindow(d, int(args[0], 0), int(args[1]), int(args[2]), int(args[3]), int(args[4]))
    x11.XSync(d, 0)
else:
    sys.exit(__doc__)
