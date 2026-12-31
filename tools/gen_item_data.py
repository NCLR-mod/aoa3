#!/usr/bin/env python3
"""Regenerate the port's item data (data/aoa3/horizon/item/*.json) from the
metadata extracted out of the original 1.20.1 source (gen/items.json).

Keeps everything the port already declares (item_model, entity_data,
equippable) and adds what the original's constructors give the items:
durability, stack size, rarity, melee/armour attribute modifiers, tool rules,
enchantability and food/consumable effects.
"""
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from extract_items import SRC, INDEX, cls_text, parse_class, parse_chain, num  # noqa: E402

PORT = os.path.expanduser('~/111/aoa3')
ITEMS_DIR = os.path.join(PORT, 'data/aoa3/horizon/item')
GEN = json.load(open(os.path.join(PORT, 'gen/items.json')))
TIERS, FOOD, ITEMS, SETS = GEN['tiers'], GEN['food'], GEN['items'], GEN['armour_sets']

MOB_EFFECTS = {
    'MOVEMENT_SPEED': 'minecraft:speed', 'MOVEMENT_SLOWDOWN': 'minecraft:slowness',
    'DIG_SPEED': 'minecraft:haste', 'DIG_SLOWDOWN': 'minecraft:mining_fatigue',
    'DAMAGE_BOOST': 'minecraft:strength', 'DAMAGE_RESISTANCE': 'minecraft:resistance',
    'HEAL': 'minecraft:instant_health', 'HARM': 'minecraft:instant_damage',
    'JUMP': 'minecraft:jump_boost', 'CONFUSION': 'minecraft:nausea',
    'REGENERATION': 'minecraft:regeneration', 'DAMAGE_RESISTANCE_': 'minecraft:resistance',
    'FIRE_RESISTANCE': 'minecraft:fire_resistance', 'WATER_BREATHING': 'minecraft:water_breathing',
    'INVISIBILITY': 'minecraft:invisibility', 'BLINDNESS': 'minecraft:blindness',
    'NIGHT_VISION': 'minecraft:night_vision', 'HUNGER': 'minecraft:hunger',
    'WEAKNESS': 'minecraft:weakness', 'POISON': 'minecraft:poison', 'WITHER': 'minecraft:wither',
    'HEALTH_BOOST': 'minecraft:health_boost', 'ABSORPTION': 'minecraft:absorption',
    'SATURATION': 'minecraft:saturation', 'GLOWING': 'minecraft:glowing',
    'LEVITATION': 'minecraft:levitation', 'LUCK': 'minecraft:luck',
    'UNLUCK': 'minecraft:unluck', 'SLOW_FALLING': 'minecraft:slow_falling',
    'CONDUIT_POWER': 'minecraft:conduit_power', 'DOLPHINS_GRACE': 'minecraft:dolphins_grace',
    'BAD_OMEN': 'minecraft:bad_omen', 'HERO_OF_THE_VILLAGE': 'minecraft:hero_of_the_village',
    'DARKNESS': 'minecraft:darkness',
}

TIER_INCORRECT = {
    'netheriteEquivalent': 'netherite', 'diamondEquivalent': 'diamond',
    'ironEquivalent': 'iron', 'stoneEquivalent': 'stone', 'woodenEquivalent': 'wooden',
    'goldEquivalent': 'golden',
}
TOOL_KIND = {'pickaxe': 'pickaxe', 'axe': 'axe', 'shovel': 'shovel', 'hoe': 'hoe'}
ARMOUR_SLOTS = {'helmet': ('head', 3, 11), 'chestplate': ('chest', 2, 16),
                'leggings': ('legs', 1, 15), 'boots': ('feet', 0, 13)}


def raw_registration_lines():
    out = {}
    reg_dir = os.path.join(SRC, 'common/registration/item')
    for fname in os.listdir(reg_dir):
        if not fname.endswith('.java'):
            continue
        for line in open(os.path.join(reg_dir, fname), encoding='utf-8'):
            s = line.strip()
            if s.startswith('//'):
                continue
            m = re.search(r'register\w+\(\s*"([a-z0-9_/]+)"', line)
            if m:
                out[m.group(1)] = line
    return out


RAW = raw_registration_lines()


def tier_of(value):
    """{'tier': 'NAME'} / {'tier': 'NAME', 'damage_override': x} -> tier dict"""
    if not isinstance(value, dict) or 'tier' not in value:
        return None
    base = TIERS.get(value['tier'])
    if base is None:
        return None
    t = dict(base)
    if 'damage_override' in value and isinstance(value['damage_override'], (int, float)):
        t['damage'] = value['damage_override']
    return t


def props_of(rec):
    props = {}
    env = rec.get('env') or {}
    for key in ('properties',):
        v = env.get(key)
        if isinstance(v, dict) and 'properties' in v:
            props.update(v['properties'])
    if rec.get('properties'):
        props.update(rec['properties'])
    return props


def number(v):
    if isinstance(v, (int, float)) and not isinstance(v, bool):
        return float(v)
    if isinstance(v, str):
        return num(v)
    return None


def durability_of(rec, props):
    d = number(props.get('durability'))
    if d:
        return d
    env = rec.get('env') or {}
    for key in ('durability',):
        d = number(env.get(key))
        if d:
            return d
    tier = tier_of(env.get('tier'))
    if tier and tier.get('durability'):
        return tier['durability']
    # props durability given as a tier name (tier.getUses())
    if isinstance(props.get('durability'), str) and props['durability'] in TIERS:
        return TIERS[props['durability']].get('durability')
    return None


def armour_material_from_class(klass):
    text = cls_text(klass) or ''
    m = re.search(r'customArmourMaterial\(\s*"([^"]+)"\s*,\s*(\d+)\s*,\s*new int\[\]\s*\{([^}]*)\}\s*,\s*(\d+)\s*,\s*([\w.]+)\s*,\s*([\d.]+)f?\)', text)
    if not m:
        m2 = re.search(r'MATERIAL\s*=\s*ItemUtil\.customArmourMaterial\((.*?)\);', text, re.S)
        if m2:
            m = re.search(r'customArmourMaterial\(\s*"([^"]+)"\s*,\s*(\d+)\s*,\s*new int\[\]\s*\{([^}]*)\}\s*,\s*(\d+)\s*,\s*([\w.]+)\s*,\s*([\d.]+)f?\)',
                          'customArmourMaterial(' + m2.group(1) + ')')
    if not m:
        return None
    return {'name': m.group(1), 'durability_base': int(m.group(2)),
            'protection': [int(x) for x in m.group(3).split(',')],
            'enchant_value': int(m.group(4)), 'equip_sound': m.group(5),
            'toughness': float(m.group(6))}


def food_of(rec):
    """-> AoAFood entry for this item, if it has one"""
    props = props_of(rec)
    ref = props.get('food') or rec.get('food')
    if isinstance(ref, str):
        ref = ref.replace('AoAFood.', '')
        if ref in FOOD:
            return FOOD[ref]
    raw = RAW.get(rec['id'], '')
    m = re.search(r'AoAFood\.(\w+)', raw)
    if m and m.group(1) in FOOD:
        return FOOD[m.group(1)]
    # class-level food (e.g. BubbleBerries)
    text = cls_text(rec.get('class') or '') or ''
    m = re.search(r'AoAFood\.(\w+)', text)
    if m and m.group(1) in FOOD:
        return FOOD[m.group(1)]
    return None


def consumable_for(food):
    comp = {'consume_seconds': 0.8 if food.get('fast') else 1.6,
            'animation': 'eat', 'has_consume_particles': True}
    effects = []
    for e in food.get('effects', []):
        eff_id = MOB_EFFECTS.get(e['effect'])
        if not eff_id:
            continue
        effects.append({'type': 'minecraft:apply_effects',
                        'effects': [{'id': eff_id, 'duration': e['ticks'],
                                     'amplifier': e['level']}],
                        'probability': e['chance']})
    if effects:
        comp['on_consume_effects'] = effects
    return comp


def melee_modifiers(damage, speed, knockback=None):
    mods = [{'type': 'minecraft:attack_damage', 'id': 'minecraft:base_attack_damage',
             'amount': round(damage, 4), 'operation': 'add_value', 'slot': 'mainhand'},
            {'type': 'minecraft:attack_speed', 'id': 'minecraft:base_attack_speed',
             'amount': round(speed, 4), 'operation': 'add_value', 'slot': 'mainhand'}]
    if knockback:
        mods.append({'type': 'minecraft:attack_knockback', 'id': 'aoa3:maul_knockback',
                     'amount': round(knockback, 4), 'operation': 'add_value',
                     'slot': 'mainhand'})
    return mods


def armour_modifiers(slot_key, protection, toughness):
    slot, idx, _mult = ARMOUR_SLOTS[slot_key]
    mods = [{'type': 'minecraft:armor', 'id': 'aoa3:armor.' + slot_key,
             'amount': protection[idx], 'operation': 'add_value', 'slot': slot}]
    if toughness:
        mods.append({'type': 'minecraft:armor_toughness', 'id': 'aoa3:armor_toughness.' + slot_key,
                     'amount': toughness, 'operation': 'add_value', 'slot': slot})
    return mods


def tool_component(kind, tier):
    incorrect = TIER_INCORRECT.get(tier.get('equivalent', ''), 'iron')
    speed = tier.get('dig_speed') or 1.0
    return {'rules': [
        {'blocks': '#minecraft:incorrect_for_%s_tool' % incorrect, 'correct_for_drops': False},
        {'blocks': '#minecraft:mineable/%s' % TOOL_KIND[kind], 'correct_for_drops': True,
         'speed': speed},
    ], 'damage_per_block': 1, 'can_destroy_blocks_in_creative': False,
        'default_mining_speed': 1.0}


def main():
    changed, stats = 0, {'durability': 0, 'melee': 0, 'armour': 0, 'tool': 0,
                         'food': 0, 'enchantable': 0, 'rarity': 0, 'stack': 0}
    for path in sorted(os.listdir(ITEMS_DIR)):
        if not path.endswith('.json'):
            continue
        item_id = path[:-5]
        data = json.load(open(os.path.join(ITEMS_DIR, path)))
        comps = data.setdefault('components', {})
        rec = ITEMS.get(item_id)
        arch = rec.get('archetype') if rec else None
        env = (rec or {}).get('env') or {}
        props = props_of(rec) if rec else {}

        # ---- armour set pieces -------------------------------------------
        armour = None
        for slot_key in ARMOUR_SLOTS:
            if item_id.endswith('_' + slot_key):
                prefix = item_id[:-(len(slot_key) + 1)]
                if prefix in SETS and SETS[prefix].get('material'):
                    armour = (SETS[prefix]['material'], slot_key)
                    break
        if armour is None and rec and arch in ('armour', 'skill_helmet'):
            mat = armour_material_from_class(rec.get('class') or '')
            if mat:
                slot_key = None
                for k in ARMOUR_SLOTS:
                    if item_id.endswith('_' + k):
                        slot_key = k
                if slot_key is None:
                    slot_key = 'helmet'
                armour = (mat, slot_key)

        if armour:
            mat, slot_key = armour
            slot, idx, mult = ARMOUR_SLOTS[slot_key]
            comps['minecraft:max_damage'] = mat['durability_base'] * mult
            comps['minecraft:attribute_modifiers'] = armour_modifiers(
                slot_key, mat['protection'], mat['toughness'])
            comps['minecraft:enchantable'] = {'value': max(1, mat['enchant_value'])}
            data['max_stack_size'] = 1
            stats['armour'] += 1
            stats['durability'] += 1
            stats['enchantable'] += 1
            if 'minecraft:equippable' in comps:
                comps['minecraft:equippable'].setdefault('slot', slot)

        # ---- durability / stack / rarity ---------------------------------
        elif rec:
            if arch in ('sword', 'greatblade', 'maul'):
                data['template'] = 'minecraft:iron_sword'
            elif arch in TOOL_KIND:
                data['template'] = 'minecraft:iron_' + arch
            dur = durability_of(rec, props)
            if dur:
                comps['minecraft:max_damage'] = int(dur)
                data['max_stack_size'] = 1
                stats['durability'] += 1
            else:
                stack = number(props.get('max_stack_size'))
                if stack:
                    data['max_stack_size'] = int(stack)
                    stats['stack'] += 1
            rarity = props.get('rarity')
            if rarity:
                data['rarity'] = rarity
                stats['rarity'] += 1

            # ---- melee ---------------------------------------------------
            tier = tier_of(env.get('tier'))
            damage = None
            speed = number(env.get('attackSpeed'))
            knockback = None
            if arch in ('sword', 'greatblade', 'pickaxe', 'axe', 'shovel', 'hoe') and tier:
                damage = (tier.get('damage') or 0) - 1 + (number(env.get('damageMod')) or 0)
                if speed is None:
                    speed = -2.4
            elif arch == 'maul':
                damage = number(env.get('baseDmg'))
                knockback = number(env.get('knockback'))
            if damage is not None and speed is not None:
                comps['minecraft:attribute_modifiers'] = melee_modifiers(damage, speed, knockback)
                stats['melee'] += 1
            if tier and tier.get('enchant_value'):
                comps['minecraft:enchantable'] = {'value': max(1, int(tier['enchant_value']))}
                stats['enchantable'] += 1
            else:
                const_val = number(env.get('getEnchantmentValue'))
                if const_val:
                    comps['minecraft:enchantable'] = {'value': max(1, int(const_val))}
                    stats['enchantable'] += 1
            if arch in TOOL_KIND and tier:
                comps['minecraft:tool'] = tool_component(arch, tier)
                stats['tool'] += 1

        # ---- food -------------------------------------------------------
        if rec:
            food = food_of(rec)
            if food:
                comps['minecraft:food'] = {
                    'nutrition': food['nutrition'],
                    'saturation': round(food['nutrition'] * food['saturation_mod'] * 2, 4),
                    'can_always_eat': bool(food.get('always_eat')),
                }
                comps['minecraft:consumable'] = consumable_for(food)
                stats['food'] += 1

        with open(os.path.join(ITEMS_DIR, path), 'w') as f:
            json.dump(data, f, indent=1, ensure_ascii=False)
            f.write('\n')
        changed += 1

    print('items written', changed)
    print(stats)


if __name__ == '__main__':
    main()
