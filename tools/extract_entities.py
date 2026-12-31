#!/usr/bin/env python3
"""Extract AoA3 (1.20.1) entity, projectile and misc-registry metadata.

Writes ~/111/aoa3/gen/entities.json
"""
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from extract_items import (SRC, INDEX, cls_text, parse_class, balanced,  # noqa: E402
                           split_args, strip_generics, signals, num, parse_chain)

OUT = os.path.expanduser('~/111/aoa3/gen/entities.json')
REG = os.path.join(SRC, 'common/registration/entity')


def reg_lines(path, methods):
    out = []
    for line in open(path, encoding='utf-8'):
        s = line.strip()
        if s.startswith('//'):
            continue
        m = re.search(r'(register\w+)\s*\(\s*"([a-z0-9_/]+)"\s*,', line)
        if not m or m.group(1) not in methods:
            continue
        open_idx = line.index('(', m.start())
        inner, _ = balanced(line, open_idx)
        args = split_args(inner)
        out.append({'id': m.group(2), 'method': m.group(1),
                    'class': args[1].replace('::new', '').strip() if len(args) > 1 else None,
                    'extra': args[2:]})
    return out


def attr_stats():
    """AoAEntityStats -> {CONST_NAME: {health, move_speed, ...}}"""
    path = os.path.join(REG, 'AoAEntityStats.java')
    out = {}
    for line in open(path, encoding='utf-8'):
        s = line.strip()
        commented = s.startswith('//')
        body = s[2:].strip() if commented else s
        m = re.search(r'AttributeBuilder\.(create\w*)\((AoA\w+)\.(\w+)\.get\(\)\)(.*?)\.build\(ev\)', body)
        if not m:
            continue
        kind, holder, const, chain = m.group(1), m.group(2), m.group(3), m.group(4)
        rec = out.setdefault(const, {'holder': holder, 'kind': kind, 'commented': commented})
        for call, args in parse_chain(chain):
            arg = args[0] if args else None
            key = {
                'health': 'max_health', 'moveSpeed': 'movement_speed',
                'meleeStrength': 'attack_damage', 'projectileDamage': 'projectile_damage',
                'knockbackResist': 'knockback_resistance', 'knockback': 'attack_knockback',
                'followRange': 'follow_range', 'aggroRange': 'aggro_range',
                'flyingSpeed': 'flying_speed', 'swimSpeedMod': 'swim_speed',
                'stepHeight': 'step_height', 'armour': 'armour',
            }.get(call)
            if key is None:
                continue
            if key == 'armour':
                vals = [num(a) for a in args]
                rec['armor'] = vals[0]
                if len(vals) > 1:
                    rec['armor_toughness'] = vals[1]
            else:
                rec[key] = num(arg)
    return out


def spawn_placements():
    path = os.path.join(REG, 'AoAEntitySpawnPlacements.java')
    out = {}
    if not os.path.exists(path):
        return out
    for line in open(path, encoding='utf-8'):
        s = line.strip()
        if s.startswith('//'):
            continue
        m = re.search(r'(AoA\w+)\.(\w+)\.get\(\)\s*,\s*(.*)\)', s)
        if m:
            out[m.group(2)] = {'holder': m.group(1), 'expr': m.group(3).strip()}
    return out


def rendering_packages():
    """AoAEntityRendering -> {const: {path, model_class, renderer, flags}}"""
    path = os.path.join(SRC, 'client/AoAEntityRendering.java')
    out = {}
    for line in open(path, encoding='utf-8'):
        s = line.strip()
        if s.startswith('//'):
            continue
        m = re.search(r'(\w+)\s*=\s*new\s+(\w+RendererPackage)<>\((AoA\w+)\.(\w+)\)(.*);', s)
        if not m:
            continue
        const, pkg, holder, econst, chain = m.group(1), m.group(2), m.group(3), m.group(4), m.group(5)
        rec = {'package': pkg, 'holder': holder}
        for call, args in parse_chain(chain):
            arg = args[0] if args else None
            if call == 'path':
                rec['path'] = arg.strip('"')
                if len(args) > 1 and args[1].strip() == 'true':
                    rec['path_flag'] = True
            elif call == 'model':
                mm = re.search(r'new (\w+)', arg or '')
                rec['model_class'] = mm.group(1) if mm else arg
            elif call == 'renderer':
                rec['renderer'] = (arg or '').split('::')[0].strip()
            else:
                rec.setdefault('flags', []).append(call)
        out[econst] = rec
    return out


def renderer_info():
    """entity const name -> {texture, model, geo} from the client renderers."""
    out = {}
    root = os.path.join(SRC, 'client/render/entity')
    for dirpath, _d, files in os.walk(root):
        for f in files:
            if not f.endswith('.java'):
                continue
            text = open(os.path.join(dirpath, f), encoding='utf-8').read()
            consts = re.findall(r'AoA(\w+)\.(\w+)\.get\(\)', text)
            tex = re.findall(r'"(textures/[^"]+)"', text)
            geo = re.findall(r'"(geo/[^"]+)"', text)
            models = re.findall(r'new (\w*Model)\b', text)
            anim = re.findall(r'"(animations/[^"]+)"', text)
            if not consts:
                continue
            for _holder, const in consts:
                rec = out.setdefault(const, {})
                if tex:
                    rec['texture'] = 'aoa3:' + tex[0].replace('textures/', '').replace('.png', '')
                if geo:
                    rec['geo'] = 'aoa3:' + geo[0].replace('.geo.json', '')
                if models:
                    rec['model_class'] = models[0]
                if anim:
                    rec['animation'] = 'aoa3:' + anim[0]
    return out


def entity_sounds():
    """entity const -> sound ids referenced in its class."""
    return None


def main():
    stats = attr_stats()
    placements = spawn_placements()
    renderers = renderer_info()
    packages = rendering_packages()

    entities = {}
    files = {
        'AoAMobs.java': 'mob',
        'AoAAnimals.java': 'animal',
        'AoANpcs.java': 'npc',
        'AoAMiscEntities.java': 'misc',
        'AoAProjectiles.java': 'projectile',
    }
    for fname, kind in files.items():
        path = os.path.join(REG, fname)
        if not os.path.exists(path):
            continue
        for rec in reg_lines(path, {'registerMob', 'registerAnimal', 'registerNPC',
                                    'registerMiscEntity', 'registerProjectile', 'register'}):
            const = None
            m = re.search(r'DeferredHolder<[^>]*>\s+(\w+)\s*=', open(path, encoding='utf-8').read())
            consts = {}
            for line in open(path, encoding='utf-8'):
                mm = re.search(r'DeferredHolder<.*?>\s+(\w+)\s*=\s*register\w+\(\s*"([a-z0-9_/]+)"', line)
                if mm:
                    consts[mm.group(2)] = mm.group(1)
            const = consts.get(rec['id'])
            entry = {'id': rec['id'], 'kind': kind, 'class': rec['class'], 'const': const,
                     'extra': rec['extra']}
            if const and const in stats:
                entry['stats'] = stats[const]
            if const and const in placements:
                entry['spawn_placement'] = placements[const]
            if const and const in renderers:
                entry['render'] = renderers[const]
            if const and const in packages:
                entry['package'] = packages[const]
            info = parse_class(rec['class']) if rec['class'] else None
            if info:
                entry['parent'] = info['parent']
                entry['signals'] = signals(info['text'])
                entry['consts'] = info['consts']
                entry['fields'] = {k: v['expr'] for k, v in info['fields'].items()}
            entities[rec['id']] = entry

    json.dump({'entities': entities, 'stats': stats, 'placements': placements,
               'renderers': renderers, 'packages': packages}, open(OUT, 'w'), indent=1,
              sort_keys=True, default=str)
    kinds = {}
    for e in entities.values():
        kinds[e['kind']] = kinds.get(e['kind'], 0) + 1
    print('entities', len(entities), kinds)
    print('with stats', sum(1 for e in entities.values() if 'stats' in e))
    print('with render', sum(1 for e in entities.values() if 'render' in e))
    print('with geo', sum(1 for e in entities.values() if e.get('render', {}).get('geo')))
    print('with texture', sum(1 for e in entities.values() if e.get('render', {}).get('texture')))


if __name__ == '__main__':
    main()
