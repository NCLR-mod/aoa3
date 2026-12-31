#!/usr/bin/env python3
"""Generate the 199 AoA projectile entity types (thrown, `minecraft:snowball`
template), the marker items they are drawn as, and their textures.

* 80 projectiles have a texture in the original renderer table
  (textures/entity/projectile/...): their item model uses that texture.
* the other 119 were particle-only projectiles in the original
  (ParticleProjectileRenderer + a ColourUtil colour): a 16x16 orb in that
  colour is generated as the item texture.
"""
import json
import os
import re
import struct
import zlib

PORT = os.path.expanduser('~/111/aoa3')
SRC = os.path.expanduser('~/111/aoa-1.20.1/Advent-Of-Ascension-1.20/source')
ENT = json.load(open(os.path.join(PORT, 'gen/entities.json')))['entities']
ITEMS_DIR = os.path.join(PORT, 'data/aoa3/horizon/item')
ET_DIR = os.path.join(PORT, 'data/aoa3/horizon/entity_type')
TEX_DIR = os.path.join(PORT, 'assets/aoa3/textures')

COLOURS = {
    'WHITE': (255, 255, 255), 'BLACK': (40, 40, 40), 'RED': (255, 40, 40),
    'GREEN': (40, 255, 40), 'BLUE': (60, 90, 255), 'YELLOW': (255, 255, 40),
    'CYAN': (40, 255, 255),
}


def png_rgba(w, h, pixels):
    raw = b''.join(b'\x00' + b''.join(bytes(p) for p in row) for row in pixels)

    def chunk(tag, data):
        c = struct.pack('>I', len(data)) + tag + data
        return c + struct.pack('>I', zlib.crc32(tag + data) & 0xffffffff)

    return (b'\x89PNG\r\n\x1a\n'
            + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 6, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(raw, 9))
            + chunk(b'IEND', b''))


def orb(colour, size=16):
    r, g, b = colour
    rows = []
    c = (size - 1) / 2.0
    for y in range(size):
        row = []
        for x in range(size):
            d = ((x - c) ** 2 + (y - c) ** 2) ** 0.5
            if d <= size * 0.32:
                row.append((255, 255, 255, 255))
            elif d <= size * 0.46:
                row.append((min(255, r + 70), min(255, g + 70), min(255, b + 70), 255))
            elif d <= size * 0.5:
                row.append((r, g, b, 255))
            else:
                row.append((0, 0, 0, 0))
        rows.append(row)
    return png_rgba(size, size, rows)


def renderer_textures():
    """AoAProjectiles.CONST -> 'bullets/limonite_bullet'"""
    path = os.path.join(SRC, 'client/AoAEntityRendering.java')
    out = {}
    for ln in open(path, encoding='utf-8'):
        m = re.search(r'EntityRendererPackage<>\(AoAProjectiles\.([A-Z0-9_]+)\)', ln)
        if not m:
            continue
        t = re.search(r'textures/entity/projectile/([a-z0-9_/]+)\.png', ln)
        if t:
            out[m.group(1)] = t.group(1)
    return out


def renderer_colour(class_name):
    """Find the projectile's renderer class and its ColourUtil colour."""
    base = class_name[:-len('Entity')] if class_name.endswith('Entity') else class_name
    renderer = base + 'Renderer'
    root = os.path.join(SRC, 'client/render/entity/projectile')
    for dirpath, _, files in os.walk(root):
        if renderer + '.java' in files:
            text = open(os.path.join(dirpath, renderer + '.java'), encoding='utf-8').read()
            m = re.search(r'ColourUtil\.([A-Z][A-Z0-9_]*)', text)
            if m and m.group(1) in COLOURS:
                return COLOURS[m.group(1)]
            m2 = re.search(r'ColourUtil\.RGB\(\s*([\d.]+)f?\s*,\s*([\d.]+)f?\s*,\s*([\d.]+)f?\s*\)', text)
            if m2:
                return tuple(int(float(m2.group(i)) * (255 if float(m2.group(i)) <= 1 else 1)) for i in (1, 2, 3))
            break
    return (200, 200, 220)


def main():
    tex_map = renderer_textures()
    have = set()
    for root, _, files in os.walk(os.path.join(TEX_DIR, 'entity/projectile')):
        for f in files:
            if f.endswith('.png'):
                have.add(os.path.relpath(os.path.join(root, f),
                                         os.path.join(TEX_DIR, 'entity/projectile'))[:-4])
    projectiles = {k: v for k, v in ENT.items() if v['kind'] == 'projectile'}
    out, new_items, textured, coloured = {}, [], 0, 0
    for pid, info in sorted(projectiles.items()):
        item_path = os.path.join(ITEMS_DIR, pid + '.json')
        existing = os.path.exists(item_path)
        item_id = 'aoa3:' + pid
        if not existing:
            new_items.append(pid)
            json.dump({'template': 'minecraft:paper', 'components': {
                'minecraft:item_model': item_id}}, open(item_path, 'w'), indent=1)
            open(item_path, 'a').write('\n')
        # assets for the new items
        if not existing:
            os.makedirs(os.path.join(PORT, 'assets/aoa3/items'), exist_ok=True)
            os.makedirs(os.path.join(PORT, 'assets/aoa3/models/item'), exist_ok=True)
            json.dump({'model': {'type': 'minecraft:model', 'model': 'aoa3:item/' + pid}},
                      open(os.path.join(PORT, 'assets/aoa3/items', pid + '.json'), 'w'))
            t = tex_map.get(info['const'])
            if t and t in have:
                layer = 'aoa3:entity/projectile/' + t
                textured += 1
            else:
                colour = renderer_colour(info.get('class', ''))
                coloured += 1
                tex_path = os.path.join(TEX_DIR, 'item', pid + '.png')
                if not os.path.exists(tex_path):
                    with open(tex_path, 'wb') as f:
                        f.write(orb(colour))
                layer = 'aoa3:item/' + pid
            json.dump({'parent': 'minecraft:item/generated',
                       'textures': {'layer0': layer}},
                      open(os.path.join(PORT, 'assets/aoa3/models/item', pid + '.json'), 'w'))
        # the entity type
        json.dump({'template': 'minecraft:snowball', 'item': item_id, 'damage': 0.0},
                  open(os.path.join(ET_DIR, pid + '.json'), 'w'), indent=1)
        out[pid] = {'item': item_id, 'new_item': not existing}
    json.dump(out, open(os.path.join(PORT, 'gen/projectiles.json'), 'w'), indent=1)
    print('projectiles', len(out), 'new items', len(new_items),
          'textured', textured, 'orb', coloured)


if __name__ == '__main__':
    main()
