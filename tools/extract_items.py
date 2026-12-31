#!/usr/bin/env python3
"""Extract AoA3 (1.20.1) item metadata from the original Java source.

Reads   ~/111/aoa-1.20.1/Advent-Of-Ascension-1.20/source
Writes  ~/111/aoa3/gen/items.json

For every item the original registers (uncommented lines only) it records the
archetype (sword/bow/blaster/...), the numeric stats its constructor chain
passes down, its item properties, and the "ability signals" found in the class
bodies of its constructor chain (status effects, fire, explosions, healing,
projectile entity, sounds, energy use).
"""
import json
import os
import re

SRC = os.path.expanduser('~/111/aoa-1.20.1/Advent-Of-Ascension-1.20/source')
OUT = os.path.expanduser('~/111/aoa3/gen/items.json')

INDEX = {}
for root, _dirs, files in os.walk(SRC):
    for f in files:
        if f.endswith('.java'):
            INDEX.setdefault(f[:-5], os.path.join(root, f))

_cache = {}


def cls_text(name):
    if name not in _cache:
        p = INDEX.get(name)
        _cache[name] = open(p, encoding='utf-8').read() if p else None
    return _cache[name]


# --------------------------------------------------------------- mini parsing
def balanced(text, i):
    """text[i] is '(' or '{'; return (inner, index_after_close)."""
    open_ch = text[i]
    close_ch = {'(': ')', '{': '}', '[': ']', '<': '>'}[open_ch]
    depth = 0
    for j in range(i, len(text)):
        c = text[j]
        if c == open_ch:
            depth += 1
        elif c == close_ch:
            depth -= 1
            if depth == 0:
                return text[i + 1:j], j + 1
    return text[i + 1:], len(text)


def split_args(s):
    out, depth, cur = [], 0, ''
    for ch in s:
        if ch in '([{':
            depth += 1
        elif ch in ')]}':
            depth -= 1
        if ch == ',' and depth == 0:
            out.append(cur.strip())
            cur = ''
        else:
            cur += ch
    if cur.strip():
        out.append(cur.strip())
    return [a for a in out if a]


def strip_generics(s):
    out, depth = '', 0
    for ch in s:
        if ch == '<':
            depth += 1
        elif ch == '>':
            depth -= 1
        elif depth == 0:
            out += ch
    return out


def parse_class(name):
    text = cls_text(name)
    if text is None:
        return None
    m = re.search(r'class\s+' + re.escape(name) + r'\s+extends\s+([\w.]+)', strip_generics(text))
    parent = m.group(1).split('.')[-1] if m else None
    ctors = []
    for m in re.finditer(r'(?:public|protected|private)\s+' + re.escape(name) + r'\s*\(', text):
        params_raw, after = balanced(text, m.end() - 1)
        # body
        b = text.find('{', after)
        if b < 0:
            continue
        body, _ = balanced(text, b)
        params = []
        for p in split_args(strip_generics(params_raw)):
            toks = p.replace('final', '').split()
            if len(toks) >= 2:
                params.append({'type': ' '.join(toks[:-1]), 'name': toks[-1]})
        dm = re.search(r'\b(super|this)\s*\(', body)
        delegate, dargs = None, None
        if dm:
            delegate = dm.group(1)
            dargs, _ = balanced(body, dm.end() - 1)
        ctors.append({'params': params, 'delegate': delegate, 'args': dargs, 'body': body})
    # field initialisers (fallback stats)
    fields = {}
    for fm in re.finditer(r'(?:private|protected|public)\s+(?:static\s+)?(?:final\s+)?([\w.<>\[\]]+)\s+(\w+)\s*=\s*([^;]+);', text):
        fields[fm.group(2)] = {'type': fm.group(1), 'expr': fm.group(3).strip()}
    # constant-returning overrides
    consts = {}
    for cm in re.finditer(r'public\s+([\w.<>\[\]]+)\s+(get\w+|is\w+)\s*\(\s*\)\s*\{\s*return\s+([^;]+);', text):
        consts[cm.group(2)] = cm.group(3).strip()
    return {'name': name, 'parent': parent, 'ctors': ctors, 'text': text,
            'fields': fields, 'consts': consts}


# ------------------------------------------------------------ expression eval
ATTACK_SPEED = {
    'QUADRUPLE': 4.0 / 0.625 - 4, 'TRIPLE': 3.0 / 0.625 - 4, 'DOUBLE': 2.0 / 0.625 - 4,
    'NORMAL': 1.0 / 0.625 - 4, 'HALF': 0.5 / 0.625 - 4, 'THIRD': 0.33 / 0.625 - 4,
    'QUARTER': 0.25 / 0.625 - 4,
    'SHOVEL': -3.0, 'PICKAXE': -2.8, 'AXE': -3.0, 'HOE': -3.0, 'SWORD': -2.4,
    'GREATBLADE': -3.24,
}
NUMERIC = re.compile(r'^[0-9eE.+\-*/() ]+$')


def num(expr):
    s = re.sub(r'(\d+(?:\.\d+)?)[fFdDlL]\b', r'\1', expr.strip())
    if NUMERIC.match(s):
        try:
            return float(eval(s, {'__builtins__': {}}, {}))
        except Exception:
            return None
    return None


def parse_chain(expr):
    """`new Item.Properties().durability(x).rarity(y)` -> [('Properties', []), ('durability', ['x']), ...]"""
    calls = []
    i = 0
    while True:
        m = re.compile(r'\.(\w+)\s*\(').search(expr, i)
        if not m:
            break
        inner, after = balanced(expr, m.end() - 1)
        calls.append((m.group(1), split_args(inner)))
        i = after
    return calls


def eval_expr(expr, env):
    if expr is None:
        return None
    e = expr.strip()
    if not e:
        return None
    if e in env:
        return env[e]
    if e.startswith('AoATiers.'):
        rest = e[len('AoATiers.'):]
        m = re.match(r'(\w+)\.adjusted\((.*)\)\.damage\((.*)\)$', rest, re.S)
        if m:
            return {'tier': m.group(1), 'adjusted': m.group(2).strip(),
                    'damage_override': eval_expr(m.group(3), env)}
        m = re.match(r'(\w+)\.adjusted\((.*)\)$', rest, re.S)
        if m:
            return {'tier': m.group(1), 'adjusted': m.group(2).strip()}
        return {'tier': rest.split('.')[0]}
    if e.startswith('AttackSpeed.'):
        rest = e[len('AttackSpeed.'):]
        m = re.match(r'forAttacksPerSecond\((.*)\)$', rest, re.S)
        if m:
            v = eval_expr(m.group(1), env)
            return -4 + v if isinstance(v, (int, float)) else {'raw': e}
        m = re.match(r'getCustomSpeed\((.*)\)$', rest, re.S)
        if m:
            v = eval_expr(m.group(1), env)
            return (v / 0.625 - 4) if isinstance(v, (int, float)) else {'raw': e}
        if rest in ATTACK_SPEED:
            return ATTACK_SPEED[rest]
        return {'raw': e}
    if e.startswith('Rarity.'):
        return {'rarity': e.split('.', 1)[1].lower()}
    if e.startswith('AoAFood.'):
        return {'food': e.split('.', 1)[1]}
    if e.startswith('AoAItems.') or e.startswith('Items.'):
        return {'item': e.split('.', 1)[1].lower()}
    if e.startswith('AoASounds.'):
        return {'sound': e.split('.', 1)[1].lower()}
    if e.startswith('new Item.Properties()') or e.startswith('new Properties()') or \
       e.startswith('new Item.Properties(') or e.startswith('new Properties('):
        props = {}
        for call, args in parse_chain(e):
            if call in ('Properties',):
                continue
            arg = args[0] if args else None
            if call == 'durability':
                v = eval_expr(arg, env)
                if isinstance(v, dict) and 'tier_uses' in v:
                    v = v['tier_uses']
                props['durability'] = v
            elif call == 'stacksTo':
                props['max_stack_size'] = eval_expr(arg, env)
            elif call == 'rarity':
                v = eval_expr(arg, env)
                props['rarity'] = v.get('rarity') if isinstance(v, dict) else v
            elif call == 'food':
                props['food'] = arg
            elif call == 'fireResistant':
                props['fire_resistant'] = True
            else:
                props.setdefault('other', []).append([call, arg])
        return {'properties': props}
    if re.match(r'^\w+\.getUses\(\)$', e):
        base = env.get(e.split('.')[0])
        if isinstance(base, dict) and 'tier' in base:
            return {'tier_uses': base['tier']}
        return {'raw': e}
    if re.match(r'^\w+\.getDurabilityForType\(', e):
        return {'raw': e}
    v = num(e)
    if v is not None:
        return v
    if e.startswith('"') and e.endswith('"'):
        return e.strip('"')
    if e in ('true', 'false'):
        return e == 'true'
    return {'raw': e}


# ------------------------------------------------------------- overload match
def compat(value, ptype):
    """Rough type compatibility of an evaluated argument for a parameter type."""
    t = ptype.lower()
    is_num = isinstance(value, (int, float)) and not isinstance(value, bool)
    is_props = isinstance(value, dict) and 'properties' in value
    is_tier = isinstance(value, dict) and 'tier' in value
    is_rarity = isinstance(value, dict) and 'rarity' in value
    is_food = isinstance(value, dict) and 'food' in value
    raw = value.get('raw') if isinstance(value, dict) and 'raw' in value else None
    if 'properties' in t:
        return 2 if is_props else (1 if raw and 'Properties' in str(raw) else 0)
    if t.endswith('tier'):
        return 2 if is_tier else (1 if raw and 'AoATiers' in str(raw) else 0)
    if 'rarity' in t:
        return 2 if is_rarity else 0
    if 'foodproperties' in t:
        return 2 if is_food else 0
    if any(k in t for k in ('int', 'float', 'double', 'long', 'short', 'byte')):
        return 2 if is_num else (1 if raw and num(str(raw)) is not None else 0)
    if 'string' in t:
        return 2 if isinstance(value, str) else 0
    if 'boolean' in t:
        return 2 if isinstance(value, bool) else 0
    return 1


def pick_ctor(ctors, values):
    best, best_score = None, -1
    for c in ctors:
        if len(c['params']) != len(values):
            continue
        score = sum(compat(v, p['type']) for v, p in zip(values, c['params']))
        if score > best_score:
            best, best_score = c, score
    if best is None and ctors:
        best = min(ctors, key=lambda c: abs(len(c['params']) - len(values)))
    return best


def resolve(name, arg_exprs, env_in=None, depth=0, chain=None):
    """Walk ctor chain. Returns (env, chain)."""
    env = dict(env_in or {})
    chain = chain or []
    info = parse_class(name)
    if info is None or depth > 10:
        return env, chain + [name]
    chain = chain + [name]
    values = [eval_expr(a, env) for a in arg_exprs]
    ctor = pick_ctor(info['ctors'], values)
    if ctor is None:
        # no ctor: fold field initialisers in
        for fname, f in info['fields'].items():
            env.setdefault(fname, eval_expr(f['expr'], env))
        return env, chain
    for p, v in zip(ctor['params'], values):
        env[p['name']] = v
    for fname, f in info['fields'].items():
        env.setdefault(fname, eval_expr(f['expr'], env))
    for mname, mexpr in info['consts'].items():
        env.setdefault(mname, eval_expr(mexpr, env))
    if ctor['delegate'] and ctor['args'] is not None:
        target = info['parent'] if ctor['delegate'] == 'super' else name
        sub_exprs = split_args(ctor['args'])
        if target:
            sub_env, sub_chain = resolve(target, sub_exprs, env, depth + 1, chain)
            # base-class params win over subclass ones with the same name
            for k, v in sub_env.items():
                env[k] = v
            chain = sub_chain
    return env, chain


# ------------------------------------------------------------------ archetypes
ARCHETYPES = {
    'BaseSword': 'sword', 'BaseGreatblade': 'greatblade', 'BaseBow': 'bow',
    'BaseCrossbow': 'crossbow', 'BaseBlaster': 'blaster', 'BaseGun': 'gun',
    'BaseCannon': 'cannon', 'BaseShotgun': 'shotgun', 'BaseSniper': 'sniper',
    'BaseStaff': 'staff', 'BaseMaul': 'maul', 'BaseVulcane': 'vulcane',
    'BaseThrownWeapon': 'thrown', 'BasePickaxe': 'pickaxe', 'BaseShovel': 'shovel',
    'BaseAxe': 'axe', 'BaseHoe': 'hoe', 'AdventArmour': 'armour',
    'SkillHelmet': 'skill_helmet', 'ArmorItem': 'armour', 'Realmstone': 'realmstone',
    'ItemNameBlockItem': 'block_item', 'BannerPatternItem': 'banner_pattern',
    'AspectFocusItem': 'focus', 'EnergyStone': 'energy_stone', 'PowerStone': 'power_stone',
    'ReservedItem': 'reserved', 'TooltipItem': 'tooltip', 'WaterloggedItem': 'waterlogged',
    'SkillCrystal': 'skill_crystal', 'RuneSource': 'rune_source', 'RecordItem': 'record',
    'HaulingRod': 'fishing_rod', 'ArrowItem': 'arrow', 'Item': 'item',
}

SIGNALS = [
    ('effect', re.compile(r'EffectBuilder\(\s*MobEffects\.(\w+)\s*,\s*(\d+)(?:\s*\))?(?:\.level\((\d+)\))?')),
    ('effect', re.compile(r'new MobEffectInstance\(\s*MobEffects\.(\w+)\s*,\s*(\d+)(?:\s*,\s*(\d+))?')),
    ('aoa_effect', re.compile(r'AoAMobEffects\.(\w+)')),
    ('fire', re.compile(r'setSecondsOnFire\(\s*(\d+)')),
    ('ignite', re.compile(r'igniteForSeconds\(\s*(\d+)')),
    ('explosion', re.compile(r'AoAExplosions\.(\w+)|new (\w+Explosion)\b')),
    ('explode', re.compile(r'\bexplode\(')),
    ('heal', re.compile(r'\.heal\(\s*([^)]*)\)|\.setHealth\(')),
    ('projectile', re.compile(r'new (\w+Entity)\(')),
    ('sound', re.compile(r'AoASounds\.(\w+)')),
    ('vanilla_sound', re.compile(r'SoundEvents\.(\w+)')),
    ('energy', re.compile(r'getEnergyCost|baseEnergyCost|EnergyProjectileWeapon')),
    ('aoe', re.compile(r'getEntitiesOfClass|getEntities\(')),
    ('knockback', re.compile(r'setDeltaMovement|knockback')),
    ('self_damage', re.compile(r'hurt\(\s*DamageSource|player\.hurt|damagePlayer')),
    ('xp', re.compile(r'giveExperience|awardStat|addExperience')),
]


def signals(text):
    out = {}
    for kind, pat in SIGNALS:
        for m in pat.finditer(text):
            groups = [g for g in m.groups() if g]
            rec = {'raw': m.group(0).strip()}
            if kind in ('effect', 'aoa_effect') and groups:
                rec = {'effect': groups[0]}
                if len(groups) > 1:
                    try:
                        rec['ticks'] = int(groups[1])
                    except ValueError:
                        pass
                if len(groups) > 2:
                    try:
                        rec['level'] = int(groups[2])
                    except ValueError:
                        pass
            elif kind in ('fire', 'ignite') and groups:
                rec = {'ticks': groups[0]}
            elif kind == 'explosion' and groups:
                rec = {'explosion': groups[0]}
            elif kind == 'projectile' and groups:
                rec = {'entity': groups[0]}
            elif kind in ('sound', 'vanilla_sound') and groups:
                rec = {'sound': groups[0]}
            out.setdefault(kind, [])
            if rec not in out[kind]:
                out[kind].append(rec)
    return out


# ----------------------------------------------------------------- registration
def registrations(path):
    out = []
    for line in open(path, encoding='utf-8'):
        s = line.strip()
        if s.startswith('//'):
            continue
        m = re.search(r'(register\w+)\s*\(\s*"([a-z0-9_/]+)"\s*,', line)
        if not m:
            continue
        method, item_id = m.group(1), m.group(2)
        open_idx = line.index('(', m.start())
        inner, _ = balanced(line, open_idx)
        args = split_args(inner)
        expr = args[1] if len(args) > 1 else ''
        tab = None
        for a in args[2:]:
            tm = re.search(r'AoACreativeModeTabs\.(\w+)', a)
            if tm:
                tab = tm.group(1)
        out.append((item_id, method, expr, tab))
    return out


def parse_ctor_expr(expr):
    e = expr.strip()
    m = re.match(r'^\(\)\s*->\s*new\s+(\w+)\s*\(', e)
    if m:
        inner, after = balanced(e, m.end() - 1)
        if after >= len(e) - 1:
            return m.group(1), split_args(inner)
    m = re.match(r'^(\w+)::new$', e)
    if m:
        return m.group(1), []
    m = re.match(r'^new\s+(\w+)\s*\(', e)
    if m:
        inner, after = balanced(e, m.end() - 1)
        if after >= len(e) - 1:
            return m.group(1), split_args(inner)
    m = re.match(r'^(\w+)\s*\(', e)
    if m:
        inner, after = balanced(e, m.end() - 1)
        return None, split_args(inner)
    return None, []


def main():
    reg_dir = os.path.join(SRC, 'common/registration/item')

    tiers = {}
    for line in open(os.path.join(reg_dir, 'AoATiers.java'), encoding='utf-8'):
        s = line.strip()
        if s.startswith('//'):
            continue
        m = re.search(r'CompactTier\s+(\w+)\s*=\s*new CompactTier\("([a-z0-9_]+)"\)(.*);', s)
        if not m:
            continue
        name, tid, chain = m.group(1), m.group(2), m.group(3)
        t = {'id': tid}
        for call, args in parse_chain(chain):
            arg = args[0] if args else None
            if call == 'durability':
                t['durability'] = num(arg)
            elif call == 'digSpeed':
                t['dig_speed'] = num(arg)
            elif call == 'damage':
                t['damage'] = num(arg)
            elif call == 'enchantValue':
                t['enchant_value'] = num(arg)
            elif call == 'level':
                t['level'] = num(arg)
            elif call == 'repairsWith':
                t['repairs_with'] = arg
            elif call.endswith('Equivalent'):
                t['equivalent'] = call
        tiers[name] = t

    food = {}
    for line in open(os.path.join(reg_dir, 'AoAFood.java'), encoding='utf-8'):
        s = line.strip()
        m = re.match(r'public static final FoodProperties (\w+) = food\((\d+),\s*([\d.]+)f?\)(.*)\.build\(\);', s)
        if not m:
            continue
        name, nutrition, sat, rest = m.group(1), int(m.group(2)), float(m.group(3)), m.group(4)
        f = {'nutrition': nutrition, 'saturation_mod': sat}
        if 'alwaysEat()' in rest:
            f['always_eat'] = True
        if '.fast()' in rest:
            f['fast'] = True
        if '.meat()' in rest:
            f['meat'] = True
        effs = []
        for em in re.finditer(r'\.effect\(\s*\(\)\s*->\s*new\s+(?:EffectBuilder|MobEffectInstance)\(\s*MobEffects\.(\w+)\s*,\s*(\d+)(?:\s*\))?(?:\.level\((\d+)\))?[^)]*\)\s*,\s*([\d.]+)f?', rest):
            effs.append({'effect': em.group(1), 'ticks': int(em.group(2)),
                         'level': int(em.group(3)) if em.group(3) else 0,
                         'chance': float(em.group(4))})
        if effs:
            f['effects'] = effs
        food[name] = f

    items, unresolved = {}, []
    for fname in ('AoAWeapons.java', 'AoATools.java', 'AoAItems.java', 'AoAArmour.java'):
        for item_id, method, expr, tab in registrations(os.path.join(reg_dir, fname)):
            klass, args = parse_ctor_expr(expr)
            rec = {'id': item_id, 'file': fname, 'method': method, 'tab': tab,
                   'class': klass, 'args': args}
            if klass is None:
                rec['helper'] = expr
                for a in args:
                    v = eval_expr(a, {})
                    if isinstance(v, dict) and 'properties' in v:
                        rec['properties'] = v['properties']
                    elif isinstance(v, dict) and 'food' in v:
                        rec['food'] = v['food']
                items[item_id] = rec
                continue
            env, chain = resolve(klass, args)
            rec['chain'] = chain
            rec['env'] = env
            arch = None
            for c in chain:
                if c in ARCHETYPES:
                    arch = ARCHETYPES[c]
                    break
            rec['archetype'] = arch
            text = ''
            for c in chain:
                t = cls_text(c)
                if t:
                    text += '\n' + t
            rec['signals'] = signals(text)
            rec['own_signals'] = signals(cls_text(klass) or '')
            if arch is None:
                unresolved.append(item_id)
            items[item_id] = rec

    sets = {}
    for line in open(os.path.join(reg_dir, 'AoAArmour.java'), encoding='utf-8'):
        s = line.strip()
        if s.startswith('//'):
            continue
        m = re.search(r'registerArmourSet\("([a-z0-9_]+)",\s*(\w+)::new\)', s)
        if m:
            prefix, klass = m.group(1), m.group(2)
            info = parse_class(klass)
            material = None
            if info:
                for c in info['ctors']:
                    mm = re.search(r'customArmourMaterial\(\s*"([^"]+)"\s*,\s*(\d+)\s*,\s*new int\[\]\s*\{([^}]*)\}\s*,\s*(\d+)\s*,\s*([\w.]+)\s*,\s*([\d.]+)f?\)', c['body'])
                    if mm:
                        material = {
                            'name': mm.group(1),
                            'durability_base': int(mm.group(2)),
                            'protection': [int(x) for x in mm.group(3).split(',')],
                            'enchant_value': int(mm.group(4)),
                            'equip_sound': mm.group(5),
                            'toughness': float(mm.group(6)),
                        }
                        break
            sets[prefix] = {'class': klass, 'material': material,
                            'signals': signals(info['text']) if info else {},
                            'text': None}
            if info:
                sets[prefix]['consts'] = info['consts']

    out = {'tiers': tiers, 'food': food, 'items': items, 'armour_sets': sets,
           'unresolved': sorted(set(unresolved))}
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    json.dump(out, open(OUT, 'w'), indent=1, sort_keys=True, default=str)
    print('tiers', len(tiers), 'food', len(food), 'items', len(items),
          'sets', len(sets), 'unresolved', len(out['unresolved']))
    print('unresolved:', out['unresolved'][:60])


if __name__ == '__main__':
    main()
