#!/usr/bin/env python3
"""repair_asset_links.py — the out-of-order restore's own repair lane.

The established restore order (restore_env.sh steps 3 -> 4) lets the
ASSET-INDEX objects win every path both sources carry: the link walk
lands first, the jar-extraction walk's own only-if-absent law keeps
them. This sandbox's interrupted first restore inverted the order for
a subset of paths (the manual step-4 run extracted the jar's own
bytes — the 69-byte panorama placeholders among them — BEFORE the
background step-3 walk reached the objects), so the index-carried
paths the walk found occupied kept the JAR's bytes: the honest sha1
the index pins never landed, the title screen's panorama the
placeholder stretch wears, the GUI goldens the drift the rms 32 speaks.

The repair: for every `minecraft/` index key, when a layout path
exists but its sha1 disagrees with the index-pinned object, replace
the file with a hard link to the honest object (the established
state the fresh-sandbox order lands). Paths the index never carries
(the jar-native extras the step-4 walk owns) are not touched.

Usage: python3 scripts/repair_asset_links.py
"""
import hashlib
import json
import os
import sys
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.chdir(ROOT)

index_url = open(".mc2rs/asset_index_url.txt").read().strip()
idx = json.load(urllib.request.urlopen(index_url))
objs = idx["objects"]
cache = "assets-cache"
jar_root = os.path.join(cache, "jar")


def sha1_file(path):
    h = hashlib.sha1()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


repaired = 0
checked = 0
for key, meta in objs.items():
    if not key.startswith("minecraft/"):
        continue
    h = meta["hash"]
    src = os.path.join(cache, "objects", h[:2], h)
    if not os.path.isfile(src):
        continue  # the store's own gap — the restore walk's lane
    rest = key[len("minecraft/"):]
    dests = [os.path.join(jar_root, "assets", "minecraft", rest)]
    if rest.startswith("textures/"):
        dests.append(os.path.join(jar_root, rest))
        dests.append(os.path.join(jar_root, rest[len("textures/"):]))
    checked += 1
    for dest in dests:
        if not os.path.exists(dest):
            continue
        if sha1_file(dest) == h:
            continue  # the honest link the established order lands
        os.unlink(dest)
        os.link(src, dest)
        repaired += 1

print(f"index-carried keys checked: {checked}, paths repaired: {repaired}")
if repaired:
    print("the honest links the established order lands — re-walk the goldens")
