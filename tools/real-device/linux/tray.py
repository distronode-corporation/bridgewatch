#!/usr/bin/env python3

# SPDX-FileCopyrightText: Distronode Corporation
#
# SPDX-License-Identifier: Apache-2.0

"""Drive the app's StatusNotifierItem menu over dbusmenu, as a tray host would.

tray.py layout            print the menu tree (id, label, enabled, type)
tray.py click <label>     AboutToShow + Event(id, "clicked") on the item with that label
tray.py icon              the item's IconThemePath and IconName, tab-separated
tray.py icon-is <png>     exit 0 when the item shows the same pixels as that PNG
"""
import os
import sys

if not os.environ.get("BWH_RUN"):
    sys.exit("run this through `harness.sh run`, never against your own session")

import json
import struct
import zlib

from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
watcher = Gio.DBusProxy.new_sync(bus, 0, None, "org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher",
                                 "org.kde.StatusNotifierWatcher", None)
items = watcher.get_cached_property("RegisteredStatusNotifierItems").unpack()
if not items:
    sys.exit("no StatusNotifierItem registered")
item = items[-1]
svc, _, path = item.partition("/")
path = "/" + path
props = Gio.DBusProxy.new_sync(bus, 0, None, svc, path, "org.freedesktop.DBus.Properties", None)
menu_path = props.call_sync("Get", GLib.Variant("(ss)", ("org.kde.StatusNotifierItem", "Menu")), 0, 5000, None).unpack()[0]
menu = Gio.DBusProxy.new_sync(bus, 0, None, svc, menu_path, "com.canonical.dbusmenu", None)


def pixels(path):
    """The RGBA rows of an 8-bit, non-interlaced RGB or RGBA PNG, which is what tray-icon
    writes and what src-tauri/icons/generate.py makes. The two encoders differ, so the
    files are compared by what they decode to, never byte for byte."""
    data = open(path, "rb").read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        sys.exit(f"{path} is not a PNG")
    pos, idat, head = 8, b"", None
    while pos < len(data):
        n, kind = struct.unpack(">I4s", data[pos:pos + 8])
        body = data[pos + 8:pos + 8 + n]
        if kind == b"IHDR":
            head = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            idat += body
        pos += 12 + n
    w, h, depth, colour, _, _, interlace = head
    if depth != 8 or colour not in (2, 6) or interlace:
        sys.exit(f"{path}: unsupported PNG (depth {depth}, colour type {colour}, interlace {interlace})")
    bpp = 4 if colour == 6 else 3
    raw, stride, rows, prev = zlib.decompress(idat), w * bpp, [], bytearray(w * bpp)
    for y in range(h):
        f, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = line[i - bpp] if i >= bpp else 0
            b, c = prev[i], prev[i - bpp] if i >= bpp else 0
            if f == 1:
                line[i] = (line[i] + a) & 255
            elif f == 2:
                line[i] = (line[i] + b) & 255
            elif f == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif f == 4:
                pa, pb, pc = abs(b - c), abs(a - c), abs(a + b - 2 * c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        prev = line
        rows.append(bytes(line) if bpp == 4 else b"".join(bytes(line[i:i + 3]) + b"\xff" for i in range(0, stride, 3)))
    return w, h, rows


def shown_icon():
    def prop(n):
        return props.call_sync("Get", GLib.Variant("(ss)", ("org.kde.StatusNotifierItem", n)), 0, 5000, None).unpack()[0]
    return prop("IconThemePath"), prop("IconName")


def layout():
    rev, tree = menu.call_sync("GetLayout", GLib.Variant("(iias)", (0, -1, [])), 0, 5000, None).unpack()
    return tree


def walk(node, depth=0, out=None):
    nid, p, kids = node
    out.append((depth, nid, p))
    for k in kids:
        walk(k, depth + 1, out)
    return out


def flat():
    return walk(layout(), 0, [])


cmd = sys.argv[1]
if cmd == "layout":
    for depth, nid, p in flat():
        if nid == 0:
            print(f"item {item}, menu {menu_path}")
            continue
        label = p.get("label", "")
        print("  " * depth + f"[{nid}] {label!r} type={p.get('type', 'standard')} enabled={p.get('enabled', True)}"
              + (f" toggle={p.get('toggle-type')}:{p.get('toggle-state')}" if p.get("toggle-type") else "")
              + (f" children={p.get('children-display')}" if p.get("children-display") else ""))
elif cmd == "json":
    print(json.dumps([{"depth": d, "id": i, **{k: v for k, v in p.items()}} for d, i, p in flat()], default=str))
elif cmd == "icon":
    # AppIndicator hands a tray-icon image over as a file: IconName is its path (or a
    # name looked up in IconThemePath).
    print("\t".join(shown_icon()))
elif cmd == "icon-is":
    folder, name = shown_icon()
    path = name if name.startswith("/") else os.path.join(folder, name + ".png")
    sys.exit(0 if pixels(path) == pixels(sys.argv[2]) else 1)
elif cmd == "click":
    want = sys.argv[2]
    match = [(i, p) for d, i, p in flat() if p.get("label", "").replace("_", "") == want]
    if not match:
        sys.exit(f"no item labelled {want!r}")
    nid = match[0][0]
    try:
        menu.call_sync("AboutToShow", GLib.Variant("(i)", (0,)), 0, 5000, None)
    except GLib.Error:
        pass
    menu.call_sync("Event", GLib.Variant("(isvu)", (nid, "clicked", GLib.Variant("s", ""), 0)), 0, 5000, None)
    print(f"clicked [{nid}] {want!r}")
