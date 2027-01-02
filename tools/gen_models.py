#!/usr/bin/env python3
"""Bake AoA3 Blockbench geo.json entity models into horizon_entity_model JSON.

Run `python3 tools/gen_models.py --check` to verify the baker reproduces the
83 already-shipped models, then `python3 tools/gen_models.py` to bake the
remaining geo files into data/aoa3/horizon_entity_model and hook them up in
data/aoa3/horizon/entity_type.
"""
import glob
import json
import math
import re
import os
import sys
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
GEO = os.path.join(ROOT, 'assets/aoa3/geo')
MODELS = os.path.join(ROOT, 'data/aoa3/horizon_entity_model')
ETY = os.path.join(ROOT, 'data/aoa3/horizon/entity_type')
JAR21 = os.path.expanduser('~/111/aoa-artifacts/AoA3-1.21.1-3.7.16.1.jar')
R = lambda x: round(float(x) + 0.0, 5)


def box_uv(u, v, w, h, d):
    """Bedrock box-UV rectangles (px) in face order: bottom, top, west, east, north, south."""
    return {
        'bottom': (u + d + w, v, u + d + 2 * w, v + d),
        'top': (u + d, v, u + d + w, v + d),
        'west': (u + d + w, v + d, u + 2 * d + w, v + d + h),
        'east': (u, v + d, u + d, v + d + h),
        'north': (u + d, v + d, u + d + w, v + d + h),
        'south': (u + 2 * d + w, v + d, u + 2 * d + 2 * w, v + d + h),
    }


FACE_NORMAL = {
    'bottom': (0, -1, 0), 'top': (0, 1, 0),
    'west': (-1, 0, 0), 'east': (1, 0, 0),
    'north': (0, 0, -1), 'south': (0, 0, 1),
}


def rot_xyz(v, deg):
    x, y, z = v
    rx, ry, rz = [math.radians(a) for a in deg]
    c, s = math.cos(rx), math.sin(rx)
    y, z = y * c - z * s, y * s + z * c
    c, s = math.cos(ry), math.sin(ry)
    x, z = x * c + z * s, -x * s + z * c
    c, s = math.cos(rz), math.sin(rz)
    x, y = x * c - y * s, x * s + y * c
    return [x, y, z]


def cube_faces(cube, tw, th, pivot):
    ox, oy, oz = cube['origin']
    w, h, d = cube['size']
    px, py, pz = pivot
    inf = cube.get('inflate', 0) or 0
    x0, x1 = ox - px - inf, ox - px + w + inf
    y0, y1 = oy - py - inf, oy - py + h + inf
    z0, z1 = oz - pz - inf, oz - pz + d + inf
    uv = cube.get('uv', [0, 0])
    mirror = bool(cube.get('mirror', False))
    # per face: (fixed axis, fixed value, u axis + coord at u0/u1, v axis + coord at v0/v1)
    spec = {
        'bottom': ((1, y0), (0, x0, x1), (2, z1, z0)),
        'top': ((1, y1), (0, x0, x1), (2, z0, z1)),
        'west': ((0, x0), (2, z1, z0), (1, y0, y1)),
        'north': ((2, z0), (0, x0, x1), (1, y0, y1)),
        'east': ((0, x1), (2, z0, z1), (1, y0, y1)),
        'south': ((2, z1), (0, x1, x0), (1, y0, y1)),
    }
    out = []
    for face, (fixed, uax, vax) in spec.items():
        if isinstance(uv, dict):
            key = {'top': 'up', 'bottom': 'down'}.get(face, face)
            val = uv.get(key, uv.get(face, [0, 0]))
            if isinstance(val, dict):
                fu, fv = val['uv']
                sw, sh = val.get('uv_size', [1, 1])
            else:
                fu, fv = val
                sw = w if uax[0] == 0 else d
                sh = h if vax[0] == 1 else d
            rect = (min(fu, fu + sw), min(fv, fv + sh), max(fu, fu + sw), max(fv, fv + sh))
        else:
            rect = box_uv(uv[0], uv[1], w, h, d)[face]
        u0, v0, u1, v1 = rect
        if mirror:
            u0, u1 = u1, u0

        def P(u_hi, v_hi):
            c = [0.0, 0.0, 0.0]
            c[fixed[0]] = fixed[1]
            c[uax[0]] = uax[2] if u_hi else uax[1]
            c[vax[0]] = vax[2] if v_hi else vax[1]
            return c
        corners = [(P(True, False), u1, v0), (P(False, False), u0, v0),
                   (P(False, True), u0, v1), (P(True, True), u1, v1)]
        rot = cube.get('rotation')
        n = list(FACE_NORMAL[face])
        if rot and any(abs(a) > 1e-9 for a in rot):
            cp = cube.get('pivot', cube['origin'])
            cl = [cp[0] - px, cp[1] - py, cp[2] - pz]
            nc = []
            for c, u, v in corners:
                rel = rot_xyz([c[0] - cl[0], c[1] - cl[1], c[2] - cl[2]], rot)
                nc.append(([rel[0] + cl[0], rel[1] + cl[1], rel[2] + cl[2]], u, v))
            corners = nc
            n = [round(a, 4) for a in rot_xyz(n, rot)]
        poly = [[R(c[0]), R(c[1]), R(c[2]), R(u / tw), R(v / th)] for c, u, v in corners]
        out.append((poly, n))
    return out


def bake(geo):
    g = geo['minecraft:geometry'][0]
    desc = g['description']
    tw = desc.get('texture_width', 64)
    th = desc.get('texture_height', 64)
    bones = g['bones']
    by_name = {b['name']: b for b in bones}
    children = {n: [] for n in by_name}
    roots = []
    for b in bones:
        par = b.get('parent')
        if par and par in children:
            children[par].append(b['name'])
        else:
            roots.append(b['name'])
    # parents may be declared after their children in the file; make sure
    # every bone is reachable exactly once
    seen = set()

    def node(name):
        b = by_name[name]
        par = b.get('parent')
        pp = by_name.get(par, {}).get('pivot', [0, 0, 0]) if par else [0, 0, 0]
        piv = b.get('pivot', [0, 0, 0])
        rot = b.get('rotation', [0, 0, 0])
        pose = [R(piv[0] - pp[0]), R(piv[1] - pp[1]), R(piv[2] - pp[2])] + \
               [R(math.radians(a)) for a in rot] + [1.0, 1.0, 1.0]
        polys, norms = [], []
        for cube in b.get('cubes', []):
            for poly, n in cube_faces(cube, tw, th, piv):
                polys.append(poly)
                norms.append(n)
        kids = {}
        for c in children[name]:
            if c not in seen:
                seen.add(c)
                kids[c] = node(c)
        return {'pose': pose, 'polygons': polys, 'normals': norms, 'children': kids}

    out = {}
    for r in roots:
        if r in seen:
            continue
        seen.add(r)
        out[r] = node(r)
    return out, tw, th


def find_geo_files():
    res = {}
    for p in glob.glob(os.path.join(GEO, '**/*.geo.json'), recursive=True):
        res[os.path.basename(p)[:-9]] = p
    return res


def check():
    files = find_geo_files()
    ok = bad = 0
    for name, path in sorted(files.items()):
        mp = os.path.join(MODELS, name + '.json')
        if not os.path.exists(mp):
            continue
        geo = json.load(open(path, encoding='utf-8'))
        baked, tw, th = bake(geo)
        have = json.load(open(mp, encoding='utf-8'))
        key = 'aoa3:%s#main' % name
        hv = have[key] if key in have else list(have.values())[0]

        def flatten(n, out):
            for p, nm in zip(n['polygons'], n['normals']):
                out.append((tuple(tuple(round(x, 2) for x in v[:3]) + tuple(round(x, 4) for x in v[3:]) for v in p),
                            tuple(round(x, 2) for x in nm)))
            for c in n.get('children', {}).values():
                flatten(c, out)
        a, b = [], []
        flatten(hv, a)
        for r in baked.values():
            flatten(r, b)
        if len(a) != len(b):
            print('COUNT', name, len(a), len(b))
            bad += 1
            continue
        sa, sb = set(a), set(b)
        if sa == sb:
            ok += 1
        else:
            # closeness report
            only_a = list(sa - sb)[:1]
            only_b = list(sb - sa)[:1]
            print('DIFF', name, len(sa - sb), len(sb - sa))
            print('  have:', only_a)
            print('  mine:', only_b)
            bad += 1

    print('ok', ok, 'bad', bad)


SRC = os.path.expanduser('~/111/aoa-1.20.1/Advent-Of-Ascension-1.20/source')


def humanoid_geo():
    """Vanilla 64x64 humanoid mesh (Blockbench bedrock convention, y up from feet)."""
    return {'minecraft:geometry': [{'description': {'texture_width': 64, 'texture_height': 64}, 'bones': [
        {'name': 'head', 'pivot': [0, 0, 0], 'cubes': [{'origin': [-4, 24, -4], 'size': [8, 8, 8], 'uv': [0, 0]}]},
        {'name': 'body', 'pivot': [0, 0, 0], 'cubes': [{'origin': [-4, 12, -2], 'size': [8, 12, 4], 'uv': [16, 16]}]},
        {'name': 'right_arm', 'pivot': [0, 0, 0], 'cubes': [{'origin': [-8, 12, -2], 'size': [4, 12, 4], 'uv': [40, 16]}]},
        {'name': 'left_arm', 'pivot': [0, 0, 0], 'cubes': [{'origin': [4, 12, -2], 'size': [4, 12, 4], 'uv': [32, 48]}]},
        {'name': 'right_leg', 'pivot': [0, 0, 0], 'cubes': [{'origin': [-2, 0, -2], 'size': [4, 12, 4], 'uv': [0, 16]}]},
        {'name': 'left_leg', 'pivot': [0, 0, 0], 'cubes': [{'origin': [2, 0, -2], 'size': [4, 12, 4], 'uv': [16, 48]}]},
    ]}]}


def squid_geo():
    bones = [{'name': 'body', 'pivot': [0, 16, 0], 'cubes': [{'origin': [-6, 8, -6], 'size': [12, 16, 12], 'uv': [0, 0]}]}]
    for i in range(8):
        a = i * math.pi / 4
        bones.append({'name': 'tentacle%d' % i, 'pivot': [math.cos(a) * 5, 9, math.sin(a) * 5],
                      'rotation': [0, -i * 45, 0],
                      'cubes': [{'origin': [math.cos(a) * 5 - 1, -9, math.sin(a) * 5 - 1], 'size': [2, 18, 2], 'uv': [48, 0]}]})
    return {'minecraft:geometry': [{'description': {'texture_width': 64, 'texture_height': 32}, 'bones': bones}]}


def write_model(name, geo_dict, texture):
    baked, _, _ = bake(geo_dict)
    key = 'aoa3:%s#main' % name
    json.dump({key: {'pose': [0.0] * 6 + [1.0] * 3, 'polygons': [], 'normals': [], 'children': baked}},
              open(os.path.join(MODELS, name + '.json'), 'w', encoding='utf-8'), separators=(',', ':'))
    ep = os.path.join(ETY, name + '.json')
    et = json.load(open(ep, encoding='utf-8'))
    et['model'] = key
    if texture:
        et['texture'] = texture
    json.dump(et, open(ep, 'w', encoding='utf-8'), indent=1)


def extra_models():
    """Humanoid NPCs, alt-model fish and the hand-baked shiny squid from Java renderers."""
    ent = json.load(open(os.path.join(ROOT, 'gen/entities.json')))['entities']
    const2id = {v.get('const'): k for k, v in ent.items() if v.get('const')}
    render = open(os.path.join(SRC, 'client/AoAEntityRendering.java')).read()
    made = 0
    # 1. humanoid NPCs: defineLayer(..., humanoidLayerDefinition()).defaultMobRenderer(HumanoidModel::new, "textures/..")
    for line in render.splitlines():
        if line.strip().startswith('//'):
            continue
        m = re.search(r'(\w+) = new EntityRendererPackage<>\(.*humanoidLayerDefinition\(\)\)\.defaultMobRenderer\(HumanoidModel::new, "([^"]+)"', line)
        if not m:
            continue
        eid = const2id.get(m.group(1))
        if not eid:
            continue
        tex = 'aoa3:' + m.group(2)[len('textures/'):-4]
        ep = os.path.join(ETY, eid + '.json')
        if not os.path.exists(ep) or 'model' in json.load(open(ep)):
            continue
        write_model(eid, humanoid_geo(), tex)
        print('humanoid', eid, tex)
        made += 1
    # 2. fish variants sharing a base geo via withAltModel
    for line in render.splitlines():
        m = re.search(r'(\w+) = new GeckoLibRendererPackage<>\(.*DefaultedEntityGeoModel<\w+>\(AdventOfAscension\.id\("([^"]+)"\)\)\.withAltModel\(AdventOfAscension\.id\("([^"]+)"\)\)', line)
        if not m:
            continue
        eid = const2id.get(m.group(1))
        if not eid:
            continue
        own, alt = m.group(2), m.group(3)
        base = os.path.basename(alt)
        gp = os.path.join(GEO, 'entity', alt + '.geo.json')
        if not os.path.exists(gp):
            gp = os.path.join(GEO, 'entity', alt + '.geo.json')
        ep = os.path.join(ETY, eid + '.json')
        if not os.path.exists(ep) or 'model' in json.load(open(ep)):
            continue
        if not os.path.exists(gp):
            print('missing alt geo', alt)
            continue
        texf = os.path.join(ROOT, 'assets/aoa3/textures/entity', own + '.png')
        if not os.path.exists(texf):
            print('missing texture', own)
            continue
        write_model(eid, json.load(open(gp, encoding='utf-8')), 'aoa3:entity/' + own)
        print('fish', eid, 'geo', base)
        made += 1
    # 3. shiny squid
    ep = os.path.join(ETY, 'shiny_squid.json')
    if os.path.exists(ep) and 'model' not in json.load(open(ep)):
        write_model('shiny_squid', squid_geo(), 'aoa3:entity/animal/shiny_squid')
        print('squid shiny_squid')
        made += 1
    print('extra models', made)


def empty_placeholder():
    """The 173 original placeholder mobs (JankyJankTempRendererToPreventCrashesWhileInDev)
    draw nothing in the original: point them at an empty baked model so the template
    species' model is not drawn either."""
    key = 'aoa3:empty#main'
    json.dump({key: {'pose': [0.0] * 6 + [1.0] * 3, 'polygons': [], 'normals': [], 'children': {}}},
              open(os.path.join(MODELS, 'empty.json'), 'w', encoding='utf-8'), separators=(',', ':'))
    ent = json.load(open(os.path.join(ROOT, 'gen/entities.json')))['entities']
    modeled = set(f[:-5] for f in os.listdir(MODELS) if f != 'empty.json')
    n = 0
    for name, v in ent.items():
        if v.get('kind') == 'projectile' or name in modeled:
            continue
        ep = os.path.join(ETY, name + '.json')
        if not os.path.exists(ep):
            continue
        et = json.load(open(ep, encoding='utf-8'))
        if et.get('model'):
            continue
        et['model'] = key
        et.pop('texture', None)
        json.dump(et, open(ep, 'w', encoding='utf-8'), indent=1)
        n += 1
    print('empty placeholders', n)


def main():
    files = find_geo_files()
    # extra geo files from the 1.21.1 jar not present locally
    extra = {}
    if os.path.exists(JAR21):
        z = zipfile.ZipFile(JAR21)
        for n in z.namelist():
            if '/geo/entity/' in n and n.endswith('.geo.json'):
                base = os.path.basename(n)[:-9]
                if base not in files:
                    extra[base] = n
    ety = {os.path.basename(p)[:-5]: p for p in glob.glob(os.path.join(ETY, '*.json'))}
    made = 0
    for name, path in sorted(files.items()):
        if name not in ety:
            continue
        ep = ety[name]
        et = json.load(open(ep, encoding='utf-8'))
        if 'model' in et:
            continue
        geo = json.load(open(path, encoding='utf-8'))
        baked, tw, th = bake(geo)
        key = 'aoa3:%s#main' % name
        json.dump({key: {'pose': [0.0] * 6 + [1.0] * 3, 'polygons': [], 'normals': [], 'children': baked}},
                  open(os.path.join(MODELS, name + '.json'), 'w', encoding='utf-8'), separators=(',', ':'))
        et['model'] = key
        tex = find_texture(name)
        if tex:
            et['texture'] = tex
        json.dump(et, open(ep, 'w', encoding='utf-8'), indent=1)
        print('modeled', name, 'texture', tex)
        made += 1
    if extra:
        z = zipfile.ZipFile(JAR21)
        for name, member in sorted(extra.items()):
            if name not in ety:
                continue
            ep = ety[name]
            et = json.load(open(ep, encoding='utf-8'))
            if 'model' in et:
                continue
            geo = json.loads(z.read(member))
            baked, tw, th = bake(geo)
            key = 'aoa3:%s#main' % name
            json.dump({key: {'pose': [0.0] * 6 + [1.0] * 3, 'polygons': [], 'normals': [], 'children': baked}},
                      open(os.path.join(MODELS, name + '.json'), 'w', encoding='utf-8'), separators=(',', ':'))
            et['model'] = key
            tex = find_texture(name)
            if tex:
                et['texture'] = tex
            json.dump(et, open(ep, 'w', encoding='utf-8'), indent=1)
            print('modeled(1.21)', name, 'texture', tex)
            made += 1
    print('new models', made)
    extra_models()
    empty_placeholder()


def find_texture(name):
    """Pick a default texture for entity `name` from assets/aoa3/textures/entity."""
    base = os.path.join(ROOT, 'assets/aoa3/textures')
    cands = []
    for p in glob.glob(os.path.join(base, 'entity/**/*.png'), recursive=True):
        stem = os.path.splitext(os.path.basename(p))[0]
        if stem == name or stem.startswith(name + '_'):
            cands.append((p, stem))
    if not cands:
        return None
    # prefer the plain <name>.png, then <name>_default/_normal, else first
    cands.sort(key=lambda t: (t[1] != name, 'glowmask' in t[1], 'overlay' in t[1], t[1]))
    rel = os.path.relpath(cands[0][0], base)[:-4].replace(os.sep, '/')
    return 'aoa3:' + rel


if __name__ == '__main__':
    if '--check' in sys.argv:
        check()
    else:
        main()
