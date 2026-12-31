#!/usr/bin/env python3
"""Generate src/weapons_gen.rs: the AoA weapons' firing tables (kind, damage,
delay, ammo, projectile, energy, rune cost, cast effects) plus projectile ids
per gun, all taken from gen/items.json."""
import json
import os
import re

PORT = os.path.expanduser('~/111/aoa3')
SRC = os.path.expanduser('~/111/aoa-1.20.1/Advent-Of-Ascension-1.20/source')
ITEMS = json.load(open(os.path.join(PORT, 'gen/items.json')))['items']
ENT = json.load(open(os.path.join(PORT, 'gen/entities.json')))['entities']
PORT_ITEMS = set(f[:-5] for f in os.listdir(os.path.join(PORT, 'data/aoa3/horizon/item')))

KIND = {'gun': 1, 'cannon': 2, 'sniper': 3, 'shotgun': 4, 'crossbow': 5,
        'blaster': 6, 'staff': 7, 'thrown': 8, 'vulcane': 9, 'bow': 10}
CLS2ID = {v['class']: k for k, v in ENT.items() if v['kind'] == 'projectile'}
EFFECTS = {
    'MOVEMENT_SPEED': 'minecraft:speed', 'MOVEMENT_SLOWDOWN': 'minecraft:slowness',
    'DIG_SPEED': 'minecraft:haste', 'DIG_SLOWDOWN': 'minecraft:mining_fatigue',
    'DAMAGE_BOOST': 'minecraft:strength', 'DAMAGE_RESISTANCE': 'minecraft:resistance',
    'HEAL': 'minecraft:instant_health', 'HARM': 'minecraft:instant_damage',
    'JUMP': 'minecraft:jump_boost', 'CONFUSION': 'minecraft:nausea',
    'REGENERATION': 'minecraft:regeneration', 'FIRE_RESISTANCE': 'minecraft:fire_resistance',
    'WATER_BREATHING': 'minecraft:water_breathing', 'INVISIBILITY': 'minecraft:invisibility',
    'BLINDNESS': 'minecraft:blindness', 'NIGHT_VISION': 'minecraft:night_vision',
    'HUNGER': 'minecraft:hunger', 'WEAKNESS': 'minecraft:weakness', 'POISON': 'minecraft:poison',
    'WITHER': 'minecraft:wither', 'HEALTH_BOOST': 'minecraft:health_boost',
    'ABSORPTION': 'minecraft:absorption', 'SATURATION': 'minecraft:saturation',
    'GLOWING': 'minecraft:glowing', 'LEVITATION': 'minecraft:levitation',
    'SLOW_FALLING': 'minecraft:slow_falling', 'DARKNESS': 'minecraft:darkness',
}


def snake(name):
    return re.sub(r'(?<!^)(?=[A-Z])', '_', name).lower()


def find_class(cls):
    for dirpath, _, files in os.walk(os.path.join(SRC, 'content/item')):
        if cls + '.java' in files:
            return open(os.path.join(dirpath, cls + '.java'), encoding='utf-8').read()
    return ''


def ammo_of(env, arch):
    a = env.get('getAmmoItem')
    if isinstance(a, dict):
        if 'item' in a:
            return a['item'].replace('.get()', '')
        raw = a.get('raw', '')
        if raw == 'this':
            return ''
        m = re.search(r'AoAWeapons\.([A-Z0-9_]+)', raw)
        if m:
            return m.group(1).lower()
        m = re.search(r'Blocks\.([A-Z0-9_]+)', raw)
        if m:
            return snake(m.group(1))
    if arch in ('gun', 'cannon', 'sniper', 'shotgun'):
        return 'limonite_bullet'
    return ''


def projectile_of(rec):
    own = rec.get('own_signals', {}).get('projectile', [])
    sig = rec.get('signals', {}).get('projectile', [])
    for e in own + sig:
        c = e.get('entity')
        if c and c in CLS2ID:
            return CLS2ID[c]
    return ''


def runes_of(rec):
    text = find_class(rec.get('class', ''))
    m = re.search(r'populateRunes\([^)]*\)\s*\{(.*?)\}', text, re.S)
    if not m:
        return []
    out = []
    for name, count in re.findall(r'runes\.put\([A-Za-z]+\.([A-Z0-9_]+)\.get\(\),\s*(\d+)\)', m.group(1)):
        out.append((name.lower(), int(count)))
    return out


def effects_of(rec):
    out = []
    for e in rec.get('signals', {}).get('effect', []) + rec.get('own_signals', {}).get('effect', []):
        name = e.get('effect')
        if not name or name not in EFFECTS:
            continue
        ticks = e.get('ticks')
        level = e.get('level')
        if not isinstance(ticks, (int, float)) or not isinstance(level, (int, float)):
            continue
        key = (EFFECTS[name], int(ticks), int(level))
        if key not in out:
            out.append(key)
    return out


def main():
    rows = []
    for item_id, rec in sorted(ITEMS.items()):
        arch = rec.get('archetype')
        if arch not in KIND:
            continue
        env = rec.get('env', {}) or {}
        damage = env.get('dmg', env.get('baseDmg', env.get('damage', 0.0)))
        if not isinstance(damage, (int, float)):
            damage = 0.0
        delay = env.get('fireDelayTicks', env.get('firingDelayTicks', 0))
        if not isinstance(delay, (int, float)):
            delay = 0
        energy = env.get('baseEnergyCost', 0.0)
        if not isinstance(energy, (int, float)):
            energy = 0.0
        ammo = ammo_of(env, arch)
        proj = projectile_of(rec)
        if not proj and arch in ('gun', 'cannon', 'sniper', 'shotgun', 'crossbow'):
            proj = 'limonite_bullet'
        if ammo and ammo not in PORT_ITEMS and arch != 'staff':
            ammo = ''
        runes = runes_of(rec) if arch == 'staff' else []
        runes = [(r, n) for r, n in runes if r in PORT_ITEMS]
        effects = effects_of(rec)
        rows.append((item_id, KIND[arch], float(damage), int(delay), ammo, proj,
                     float(energy), runes, effects))

    lines = ['//! Generated by tools/gen_weapons.py from gen/items.json. Do not edit.', '',
             'pub struct WeaponSpec {', '    pub id: &\'static str,',
             '    pub kind: u8,', '    pub damage: f32,', '    pub delay: u16,',
             '    pub ammo: &\'static str,', '    pub projectile: &\'static str,',
             '    pub energy: f32,',
             '    pub runes: &\'static [(&\'static str, u8)],',
             '    pub effects: &\'static [(&\'static str, u32, u8)],', '}', '',
             'pub const WEAPONS: &[WeaponSpec] = &[']
    for item_id, kind, dmg, delay, ammo, proj, energy, runes, effects in rows:
        r = ', '.join('("%s", %d)' % x for x in runes)
        e = ', '.join('("%s", %d, %d)' % x for x in effects)
        lines.append(
            '    WeaponSpec { id: "%s", kind: %d, damage: %s, delay: %d, ammo: "%s", '
            'projectile: "%s", energy: %s, runes: &[%s], effects: &[%s] },'
            % (item_id, kind, repr(round(dmg, 4)), delay, ammo, proj,
               repr(round(energy, 3)), r, e))
    lines.append('];')
    lines.append('')
    with open(os.path.join(PORT, 'src/weapons_gen.rs'), 'w') as f:
        f.write('\n'.join(lines))
    from collections import Counter
    print('weapons', len(rows), Counter(r[1] for r in rows))
    print('no projectile', sum(1 for r in rows if not r[5] and r[1] not in (7, 10)))
    print('no ammo', sum(1 for r in rows if not r[4] and r[1] not in (7, 10)))
    print('staff with runes', sum(1 for r in rows if r[7]), 'with effects', sum(1 for r in rows if r[8]))


if __name__ == '__main__':
    main()
