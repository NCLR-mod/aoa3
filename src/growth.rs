//! The AoA3 player growth system ported from the 1.20.1 Forge source:
//! 10 skills with the original xp curve, the three resources (Energy, Rage,
//! Spirit), the 64 ability rows read from the official skill data, and the
//! effects of the abilities that the Horizon hooks can drive.
//!
//! Per-player state lives in the player's persistent data under
//! `PlayerPersisted -> aoa3:growth` (survives death and respawn), cached in
//! this process by player UUID and written back when it changes.
use crate::growth_gen::{AbilityDef, ABILITIES};
use crate::weapons_gen::WEAPONS;
use mod_api::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

pub const SK_ALCHEMY: usize = 0;
pub const SK_ARTIFICE: usize = 1;
pub const SK_CREATION: usize = 2;
pub const SK_DEXTERITY: usize = 3;
pub const SK_EXTRACTION: usize = 4;
pub const SK_FARMING: usize = 5;
pub const SK_FAUNAMANCY: usize = 6;
pub const SK_HAULING: usize = 7;
pub const SK_IMBUING: usize = 8;
pub const SK_INNERVATION: usize = 9;

pub const ENERGY_MAX: f32 = 100.0;
pub const ENERGY_REGEN: f32 = 0.3;
pub const ENERGY_HIT_DELAY: i32 = 40;
pub const ENERGY_EMPTY_DELAY: i32 = 100;
pub const RAGE_MAX: f32 = 100.0;
pub const RAGE_DRAIN: f32 = 0.01;
pub const SPIRIT_MAX: f32 = 200.0;
pub const SPIRIT_REGEN: f32 = 0.04;
pub const SPIRIT_PER_DAMAGE: f32 = 0.4;
pub const SPIRIT_HEALTH_SCALE: f32 = 3.5;

#[derive(Clone, Copy)]
pub struct Skill {
    pub level: u32,
    pub cycle: u32,
    pub xp: f32,
}

#[derive(Clone)]
pub struct Growth {
    pub skills: [Skill; 10],
    pub energy: f32,
    pub e_delay: i32,
    pub rage: f32,
    pub spirit: f32,
    pub halo: String,
    pub applied: [u32; 10],
    pub cum_dist: f64,
    pub d_xp: f32,
    pub last_x: f64,
    pub last_z: f64,
    pub tick_n: u64,
    pub last_hp: f32,
    pub dirty: bool,
}

impl Default for Growth {
    fn default() -> Self {
        Growth {
            skills: [Skill {
                level: 1,
                cycle: 0,
                xp: 0.0,
            }; 10],
            energy: 0.0,
            e_delay: 0,
            rage: 0.0,
            spirit: 0.0,
            halo: String::new(),
            applied: [0; 10],
            cum_dist: 0.0,
            d_xp: 0.0,
            last_x: 0.0,
            last_z: 0.0,
            tick_n: 0,
            last_hp: 20.0,
            dirty: false,
        }
    }
}

fn store() -> &'static Mutex<HashMap<u128, Growth>> {
    static S: OnceLock<Mutex<HashMap<u128, Growth>>> = OnceLock::new();
    S.get_or_init(Default::default)
}
fn eid_to_uuid() -> &'static Mutex<HashMap<i32, u128>> {
    static S: OnceLock<Mutex<HashMap<i32, u128>>> = OnceLock::new();
    S.get_or_init(Default::default)
}
fn uuid_to_eid() -> &'static Mutex<HashMap<u128, i32>> {
    static S: OnceLock<Mutex<HashMap<u128, i32>>> = OnceLock::new();
    S.get_or_init(Default::default)
}
/// Bow shots waiting for the arrow to spawn: player uuid -> bow damage.
fn pending_bow() -> &'static Mutex<HashMap<u128, f32>> {
    static S: OnceLock<Mutex<HashMap<u128, f32>>> = OnceLock::new();
    S.get_or_init(Default::default)
}
/// Spawned arrows: arrow entity id -> (bow damage, shot velocity).
fn arrows() -> &'static Mutex<HashMap<u32, (f32, f32)>> {
    static S: OnceLock<Mutex<HashMap<u32, (f32, f32)>>> = OnceLock::new();
    S.get_or_init(Default::default)
}
/// Damage each player has dealt to a still-living victim: (player uuid, victim entity id) -> damage.
fn dealt() -> &'static Mutex<HashMap<(u128, u32), f32>> {
    static S: OnceLock<Mutex<HashMap<(u128, u32), f32>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Last entity that hurt each player: player uuid -> attacker entity id.
fn last_attacker() -> &'static Mutex<HashMap<u128, i32>> {
    static S: OnceLock<Mutex<HashMap<u128, i32>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// The entity that last hurt this player (vulcanes strike it back).
pub fn last_attacker_of(uuid: u128) -> Option<i32> {
    last_attacker()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&uuid)
        .copied()
}

fn double_drops(drops: &mut Vec<ItemStack>) {
    let mut extras = Vec::new();
    for stack in drops.iter_mut() {
        let c = stack.count();
        if c == 0 {
            continue;
        }
        if c <= 32 {
            stack.set_count(c * 2);
        } else {
            extras.push(stack.clone());
        }
    }
    drops.extend(extras);
}

/// Does the ability's filter text (`item:x` / `tag:y`) match item id `id`?
fn in_filter(text: &str, id: &str) -> bool {
    if text.is_empty() {
        return true;
    }
    if let Some(rest) = text.strip_prefix("item:") {
        return rest == id;
    }
    if let Some(rest) = text.strip_prefix("tag:") {
        let short = id.rsplit(':').next().unwrap_or(id);
        let tail = rest.rsplit('/').next().unwrap_or(rest);
        return short == tail || short.ends_with(&format!("_{tail}")) || short.contains(tail);
    }
    true
}

static RNG: AtomicU64 = AtomicU64::new(0x9E3779B97F4A7C15);

fn next_rand() -> f32 {
    let mut x = RNG.load(Ordering::Relaxed);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    RNG.store(x, Ordering::Relaxed);
    ((x >> 11) as f64 / (1u64 << 53) as f64) as f32
}

pub fn clear() {
    store().lock().unwrap_or_else(|e| e.into_inner()).clear();
    eid_to_uuid().lock().unwrap_or_else(|e| e.into_inner()).clear();
    uuid_to_eid().lock().unwrap_or_else(|e| e.into_inner()).clear();
    pending_bow().lock().unwrap_or_else(|e| e.into_inner()).clear();
    arrows().lock().unwrap_or_else(|e| e.into_inner()).clear();
    dealt().lock().unwrap_or_else(|e| e.into_inner()).clear();
    *damage_tags().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

// ---------------------------------------------------------------- formulas

/// `PlayerUtil.getXpRequiredForNextLevel`: 1.1^level * 50 below 100,
/// (level-10)^2.5/100 + 630000 from 100 up.
pub fn xp_for_next(level: u32) -> f32 {
    let l = level.clamp(1, 999) as f64;
    if l <= 99.0 {
        (1.1f64.powf(l) * 50.0) as f32
    } else {
        (((l - 10.0).powf(2.5)) / 100.0 + 630000.0) as f32
    }
}

/// `PlayerUtil.getTimeBasedXpForLevel`: an xp grant that scales with `ticks`
/// of "reference time" at this level.
pub fn time_xp(level: u32, ticks: f32) -> f32 {
    let l = level.clamp(1, 999) as f64;
    let (req, rate) = if l <= 99.0 {
        let req = 1.1f64.powf(l) * 50.0;
        (req, 20.0 + (l.powi(3) / 18000.0).powf(1.75))
    } else {
        let req = ((l - 10.0).powf(2.5)) / 100.0 + 630000.0;
        (req, 1050.0 + l)
    };
    ((req / rate) as f32) * (ticks / 100.0)
}

/// `ScalableModAbility.getScaledValue`: base + round(level*1.01 - 1) * per.
pub fn scaled(a: &AbilityDef, level: u32) -> f32 {
    if a.per == 0.0 {
        a.base
    } else {
        a.base + ((level.min(100) as f32 * 1.01).round() - 1.0) * a.per
    }
}

/// Every unlocked row of ability `id` with its current scaled value.
pub fn unlocked(g: &Growth, id: &str) -> Vec<(usize, &'static AbilityDef, f32)> {
    let mut out = Vec::new();
    for (i, a) in ABILITIES.iter().enumerate() {
        if a.id == id {
            let lv = g.skills[a.skill as usize].level;
            if lv >= a.level as u32 {
                out.push((i, a, scaled(a, lv)));
            }
        }
    }
    out
}

/// Add `xp` to skill `idx` with `AoASkill.Instance.adjustXp`'s level-up loop.
pub fn add_xp(g: &mut Growth, idx: usize, xp: f32) -> u32 {
    if idx >= 10 || xp <= 0.0 || !xp.is_finite() {
        return 0;
    }
    g.dirty = true;
    let s = &mut g.skills[idx];
    if s.level >= 1000 {
        return 0;
    }
    let mut remaining = xp.min(544132359.0);
    let mut new_levels = 0u32;
    let need = (xp_for_next(s.level) - s.xp).max(0.0);
    if remaining > need {
        remaining -= need;
        new_levels += 1;
        loop {
            if s.level + new_levels >= 1000 {
                remaining = 0.0;
                break;
            }
            let nh = xp_for_next(s.level + new_levels);
            if remaining >= nh {
                remaining -= nh;
                new_levels += 1;
            } else {
                break;
            }
        }
    }
    if new_levels > 0 {
        s.level += new_levels;
        s.xp = 0.0;
    }
    s.xp += remaining;
    new_levels
}

// ---------------------------------------------------------------- storage

fn cget<'a>(c: &'a Compound, k: &str) -> Option<&'a Tag> {
    c.get(&k.into())
}
fn c_f32(c: &Compound, k: &str) -> f32 {
    match cget(c, k) {
        Some(Tag::Float(b)) => f32::from_bits(*b),
        Some(Tag::Double(b)) => f64::from_bits(*b) as f32,
        _ => 0.0,
    }
}
fn c_i32(c: &Compound, k: &str) -> i32 {
    match cget(c, k) {
        Some(Tag::Int(v)) => *v,
        Some(Tag::Long(v)) => *v as i32,
        _ => 0,
    }
}

const KEY: &str = "aoa3:growth";
const PERSISTED: &str = "PlayerPersisted";

fn load(host: &mut dyn ServerHost, player: PlayerRef) -> Growth {
    let mut g = Growth::default();
    let Some(root) = player.persistent_data(host) else {
        return g;
    };
    let Some(Tag::Compound(persisted)) = cget(&root, PERSISTED) else {
        return g;
    };
    let Some(Tag::Compound(c)) = cget(persisted, KEY) else {
        return g;
    };
    if let Some(Tag::List(levels)) = cget(c, "levels") {
        for (i, t) in levels.iter().take(10).enumerate() {
            if let Tag::Int(v) = t {
                g.skills[i].level = (*v).clamp(1, 1000) as u32;
            }
        }
    }
    if let Some(Tag::List(cycles)) = cget(c, "cycles") {
        for (i, t) in cycles.iter().take(10).enumerate() {
            if let Tag::Int(v) = t {
                g.skills[i].cycle = (*v).max(0) as u32;
            }
        }
    }
    if let Some(Tag::List(xps)) = cget(c, "xps") {
        for (i, t) in xps.iter().take(10).enumerate() {
            if let Tag::Float(b) = t {
                g.skills[i].xp = f32::from_bits(*b);
            }
        }
    }
    if let Some(Tag::List(applied)) = cget(c, "applied") {
        for (i, t) in applied.iter().take(10).enumerate() {
            if let Tag::Int(v) = t {
                g.applied[i] = (*v).max(0) as u32;
            }
        }
    }
    g.energy = c_f32(c, "energy").clamp(0.0, ENERGY_MAX);
    g.e_delay = c_i32(c, "edelay").clamp(0, 1200);
    g.rage = c_f32(c, "rage").clamp(0.0, RAGE_MAX);
    g.spirit = c_f32(c, "spirit").clamp(0.0, SPIRIT_MAX);
    if let Some(Tag::String(s)) = cget(c, "halo") {
        g.halo = s.to_string_lossy().to_string();
    }
    g
}

fn save(host: &mut dyn ServerHost, player: PlayerRef, g: &Growth) {
    let mut root = player.persistent_data(host).unwrap_or_default();
    let mut persisted = match cget(&root, PERSISTED) {
        Some(Tag::Compound(c)) => c.clone(),
        _ => Compound::new(),
    };
    let mut c: Compound = Compound::new();
    c.insert(
        "levels".into(),
        Tag::List(
            g.skills
                .iter()
                .map(|s| Tag::Int(s.level as i32))
                .collect(),
        ),
    );
    c.insert(
        "cycles".into(),
        Tag::List(
            g.skills
                .iter()
                .map(|s| Tag::Int(s.cycle as i32))
                .collect(),
        ),
    );
    c.insert(
        "xps".into(),
        Tag::List(
            g.skills
                .iter()
                .map(|s| Tag::Float(s.xp.to_bits()))
                .collect(),
        ),
    );
    c.insert(
        "applied".into(),
        Tag::List(g.applied.iter().map(|v| Tag::Int(*v as i32)).collect()),
    );
    c.insert("energy".into(), Tag::Float(g.energy.to_bits()));
    c.insert("edelay".into(), Tag::Int(g.e_delay));
    c.insert("rage".into(), Tag::Float(g.rage.to_bits()));
    c.insert("spirit".into(), Tag::Float(g.spirit.to_bits()));
    c.insert("halo".into(), Tag::String(g.halo.as_str().into()));
    persisted.insert(KEY.into(), Tag::Compound(c));
    root.insert(PERSISTED.into(), Tag::Compound(persisted));
    let _ = player.set_persistent_data(host, root);
}

pub(crate) fn fetch(host: &mut dyn ServerHost, player: PlayerRef, uuid: u128) -> Growth {
    if let Some(g) = store().lock().unwrap_or_else(|e| e.into_inner()).get(&uuid) {
        return g.clone();
    }
    load(host, player)
}

fn put(uuid: u128, g: Growth) {
    store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(uuid, g);
}

/// Clone the cached growth of `uuid` (no host round trip).
pub fn peek(uuid: u128) -> Option<Growth> {
    store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&uuid)
        .cloned()
}

pub(crate) fn commit(host: &mut dyn ServerHost, player: PlayerRef, uuid: u128, mut g: Growth) {
    if g.dirty {
        save(host, player, &g);
        g.dirty = false;
    }
    put(uuid, g);
}

// ---------------------------------------------------------------- resources

pub fn spirit_of(host: &mut dyn ServerHost, player: PlayerRef, uuid: u128) -> f32 {
    fetch(host, player, uuid).spirit
}

/// Spend `cost` Spirit (blasters). Creative players spend nothing.
pub fn consume_spirit(host: &mut dyn ServerHost, player: PlayerRef, uuid: u128, cost: f32) -> bool {
    if cost <= 0.0 || player.is_creative(host) == Some(true) {
        return true;
    }
    let mut g = fetch(host, player, uuid);
    if g.spirit < cost {
        return false;
    }
    g.spirit -= cost;
    g.dirty = true;
    commit(host, player, uuid, g);
    true
}

/// Spend `cost` Rage (vulcanes).
pub fn consume_rage(host: &mut dyn ServerHost, player: PlayerRef, uuid: u128, cost: f32) -> bool {
    if cost <= 0.0 {
        return true;
    }
    let mut g = fetch(host, player, uuid);
    if g.rage < cost {
        return false;
    }
    g.rage -= cost;
    g.dirty = true;
    commit(host, player, uuid, g);
    true
}

/// `AoAResource.Instance.consume(cost, true)` for Energy, as the key-triggered
/// abilities use it (DoubleJump, InnervationDodge): creative players spend
/// nothing; otherwise the pool is drained even when it cannot cover the cost
/// (`setValue(max(0, current - amount))`), the empty delay is added when it
/// reaches zero, and the call reports whether the full cost was covered.
/// The caller holds the cached Growth and commits it.
pub fn spend_energy(g: &mut Growth, creative: bool, cost: f32) -> bool {
    if creative || cost <= 0.0 {
        return true;
    }
    let current = g.energy;
    g.energy = (current - cost).max(0.0);
    if g.energy <= 0.0 {
        g.e_delay = (g.e_delay + ENERGY_EMPTY_DELAY).min(1200);
    }
    g.dirty = true;
    current >= cost
}

// ---------------------------------------------------------------- tick

pub fn on_tick(host: &mut dyn ServerHost, player: PlayerRef) {
    let entity = player.entity();
    let Some(uuid) = entity.uuid(host) else {
        return;
    };
    let eid = entity.id() as i32;
    eid_to_uuid()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(eid, uuid);
    uuid_to_eid()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(uuid, eid);

    let mut g = fetch(host, player, uuid);
    if entity.on_ground(host) == Some(true) {
        crate::abilities::landed(uuid);
    }
    g.tick_n = g.tick_n.wrapping_add(1);
    refresh_damage_tags(host, g.tick_n);
    let (e0, r0, s0) = (g.energy, g.rage, g.spirit);

    // Energy: +0.3/tick after the delay runs out.
    if g.e_delay > 0 {
        g.e_delay -= 1;
    } else if g.energy < ENERGY_MAX {
        g.energy = (g.energy + ENERGY_REGEN).min(ENERGY_MAX);
    }
    // Rage: drains 0.01/tick.
    if g.rage > 0.0 {
        g.rage = (g.rage - RAGE_DRAIN).max(0.0);
    }
    // Spirit: slow regen, faster the lower the player's health is.
    if g.spirit < SPIRIT_MAX {
        let scale = if let Some(living) = host.living(entity) {
            let hp = living.health(host).unwrap_or(20.0);
            g.last_hp = hp;
            let mx = living.max_health(host).unwrap_or(20.0).max(1.0);
            let frac = (hp / mx).clamp(0.0, 1.0);
            1.0 + (1.0 - frac) * (SPIRIT_HEALTH_SCALE - 1.0)
        } else {
            1.0
        };
        g.spirit = (g.spirit + SPIRIT_REGEN * scale).min(SPIRIT_MAX);
    }

    // Dexterity: sprinting distance every 200 ticks, jumps accumulate d_xp.
    if entity.is_sprinting(host) == Some(true) {
        if let Some(pos) = entity.position(host) {
            if (entity.on_ground(host) == Some(true) || true) && g.last_x != 0.0 && g.last_z != 0.0 {
                let dx = pos[0] - g.last_x;
                let dz = pos[2] - g.last_z;
                let dist = (dx * dx + dz * dz).sqrt();
                if dist < 1.0 {
                    g.cum_dist += dist;
                }
            }
            g.last_x = pos[0];
            g.last_z = pos[2];
        }
    } else {
        g.last_x = 0.0;
        g.last_z = 0.0;
    }
    if g.tick_n % 200 == 0 {
        let lv = g.skills[SK_DEXTERITY].level;
        if g.cum_dist > 0.0 {
            g.d_xp += time_xp(lv, 100.0) * (g.cum_dist as f32 / 56.0).min(1.75);
            g.cum_dist = 0.0;
        }
        if g.d_xp > 0.0 {
            let xp = g.d_xp;
            g.d_xp = 0.0;
            add_xp(&mut g, SK_DEXTERITY, xp);
        }
    }

    if (g.energy - e0).abs() > 1e-6 || (g.rage - r0).abs() > 1e-6 || (g.spirit - s0).abs() > 1e-6 {
        g.dirty = true;
    }
    apply_attributes(host, entity, &mut g);
    if g.dirty && g.tick_n % 20 == 0 {
        save(host, player, &g);
        g.dirty = false;
    }
    crate::sync::on_server_tick(host, player, uuid, &g);
    put(uuid, g);
}

/// Pushes the `attribute_modification` ability rows onto the player's
/// attributes whenever a skill level changed since the last time.
fn apply_attributes(host: &mut dyn ServerHost, entity: EntityRef, g: &mut Growth) {
    let mut changed = false;
    for i in 0..10 {
        if g.applied[i] != g.skills[i].level {
            changed = true;
            break;
        }
    }
    if !changed {
        return;
    }
    let Some(living) = host.living(entity) else {
        return;
    };
    for (i, a) in ABILITIES.iter().enumerate() {
        if a.id != "attribute_modification" {
            continue;
        }
        let lv = g.skills[a.skill as usize].level;
        if lv < a.level as u32 {
            continue;
        }
        let attr = match a.text {
            "minecraft:generic.max_health" => "minecraft:max_health",
            "minecraft:generic.movement_speed" => "minecraft:movement_speed",
            other if other.starts_with("minecraft:generic.") => other,
            _ => continue, // forge:swim_speed and other loader attributes
        };
        let op = if a.f1 <= 0.5 {
            AttributeOperation::AddValue
        } else if a.f1 <= 1.5 {
            AttributeOperation::AddMultipliedBase
        } else {
            AttributeOperation::AddMultipliedTotal
        };
        let Ok(id) = Identifier::parse(&format!("aoa3:ability_{i}")) else {
            continue;
        };
        let modifier = AttributeModifier::new(id, scaled(a, lv) as f64, op);
        let _ = living.replace_attribute_modifier(host, attr, modifier, ModifierLifetime::Permanent);
    }
    for i in 0..10 {
        g.applied[i] = g.skills[i].level;
    }
    g.dirty = true;
}

// ---------------------------------------------------------------- hooks

/// Sum of the unlocked `jump_boost` rows.
fn jump_boost_bonus(g: &Growth) -> f32 {
    let mut bonus = 0.0f32;
    for (_, _, v) in unlocked(g, "jump_boost") {
        bonus += v;
    }
    bonus
}

/// `LivingEntity.getJumpPower` as this port models it: the base 0.42 scaled by
/// the block's jump factor (`Entity.getBlockJumpFactor`, e.g. 0.5 on honey)
/// and raised by the unlocked `jump_boost` rows (as `on_jump_power` does).
pub fn jump_power(g: &Growth, block_factor: f32) -> f32 {
    0.42 * block_factor * (1.0 + jump_boost_bonus(g))
}

/// `living_jump_power`: `jump_boost` raises the player's jump power.
pub fn on_jump_power(event: &mut LivingJumpPowerEvent<'_>) {
    if event.kind != "minecraft:player" {
        return;
    }
    let Some(uuid) = eid_to_uuid()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(event.entity as i32))
        .copied()
    else {
        return;
    };
    let Some(g) = peek(uuid) else {
        return;
    };
    let bonus = jump_boost_bonus(&g);
    if bonus > 0.0 {
        event.power *= 1.0 + bonus;
    }
}

/// `living_jump`: dexterity xp for jumping (sprinting jumps count 1.3x).
pub fn on_jump(event: &LivingJumpEvent<'_>) {
    if event.kind != "minecraft:player" {
        return;
    }
    let Some(uuid) = eid_to_uuid()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(event.entity as i32))
        .copied()
    else {
        return;
    };
    if let Some(mut g) = peek(uuid) {
        let xp = time_xp(g.skills[SK_DEXTERITY].level, 5.0);
        g.d_xp += xp;
        g.dirty = true;
        put(uuid, g);
    }
}

/// `living_fall`: `DoubleJump.handlePlayerFall` lowers a landing that followed
/// an air jump by the jump's height (`jumpPower * 10`) and restores the air
/// jump; `fall_damage_reduction` rows cut the fall multiplier for falls whose
/// distance is within the row's [min_height, max_height].
pub fn on_fall(event: &mut LivingFallEvent<'_>) {
    if event.kind != "minecraft:player" {
        return;
    }
    let Some(uuid) = eid_to_uuid()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(event.entity as i32))
        .copied()
    else {
        return;
    };
    let Some(g) = peek(uuid) else {
        return;
    };
    if let Some(power) = crate::abilities::take_air_jump(uuid) {
        event.distance -= power as f64 * 10.0;
    }
    for (_, a, value) in unlocked(&g, "fall_damage_reduction") {
        if event.distance >= a.f1 as f64 && event.distance <= a.f2 as f64 {
            event.multiplier *= (1.0 - value).clamp(0.0, 1.0);
        }
    }
}

/// `entity_shoot_bow`: tie the freshly spawned arrow to the bow damage
/// recorded when the player released the bow.
pub fn on_shoot_bow(event: &EntityShootBowEvent<'_>) {
    let Some(dmg) = pending_bow()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&event.player)
    else {
        return;
    };
    let mut map = arrows().lock().unwrap_or_else(|e| e.into_inner());
    if map.len() > 1024 {
        map.clear();
    }
    map.insert(event.projectile, (dmg, event.force));
}

/// `living_entity_use_item_stop`: remember which AoA bow is being released.
pub fn on_use_item_stop(host: &mut dyn ServerHost, event: &mut LivingEntityUseItemStopEvent<'_>) -> Flow {
    let Some(eid) = event.entity else {
        return Flow::Continue;
    };
    let id = item_id(host, event.stack);
    let short = id.strip_prefix("aoa3:").unwrap_or(&id);
    for spec in WEAPONS {
        if spec.id == short && spec.kind == crate::weapons::KIND_BOW {
            let Some(uuid) = eid_to_uuid()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&eid)
                .copied()
            else {
                break;
            };
            pending_bow()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(uuid, spec.damage);
            break;
        }
    }
    Flow::Continue
}

fn item_id(host: &dyn Host, stack: &ItemStack) -> String {
    let mut full = stack.item().id(host);
    if !full.contains(':') {
        full = format!("minecraft:{full}");
    }
    full
}

/// The damage type id in `namespace:path` form.
fn damage_type_id(raw: &str) -> String {
    if raw.contains(':') {
        raw.to_owned()
    } else {
        format!("minecraft:{raw}")
    }
}

/// `DamageUtil.isPhysicalDamage` per damage type id: not in
/// `#minecraft:bypasses_armor`, not in `#minecraft:is_explosion`, not
/// `minecraft:thorns`, and not environmental damage (which needs no entity; a
/// melee hit always has one). The damage hooks only lend the hit's level host,
/// which has no registry-tag reads, so the table is resolved through `Host`
/// on the player tick and cached.
fn damage_tags() -> &'static Mutex<Option<HashMap<String, bool>>> {
    static S: OnceLock<Mutex<Option<HashMap<String, bool>>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn resolve_damage_tags(host: &dyn ServerHost) -> HashMap<String, bool> {
    let mut map = HashMap::new();
    let Some(ids) = host.registry_entries("minecraft:damage_type") else {
        return map;
    };
    for id in ids {
        let name = id.to_string();
        let Some(entry) = host.registry_entry("minecraft:damage_type", &name) else {
            continue;
        };
        let physical = name != "minecraft:thorns"
            && host.registry_entry_in_tag(&entry, "minecraft:bypasses_armor") != Some(true)
            && host.registry_entry_in_tag(&entry, "minecraft:is_explosion") != Some(true);
        map.insert(name, physical);
    }
    map
}

/// Resolves the damage type tag table when it is missing or every 600 ticks
/// (a data reload may change the tags).
fn refresh_damage_tags(host: &dyn ServerHost, tick_n: u64) {
    let stale = {
        let cache = damage_tags().lock().unwrap_or_else(|e| e.into_inner());
        cache.is_none() || tick_n % 600 == 0
    };
    if !stale {
        return;
    }
    let resolved = resolve_damage_tags(host);
    if !resolved.is_empty() {
        *damage_tags().lock().unwrap_or_else(|e| e.into_inner()) = Some(resolved);
    }
}

/// `DamageUtil.isMeleeDamage`: an entity hit that is its own direct source and
/// is physical damage (`DamageUtil.isPhysicalDamage`: not
/// `#minecraft:bypasses_armor`, not `#minecraft:is_explosion`, not
/// `minecraft:thorns`). The exact tag table is the cached registry read; while
/// it is still unresolved the damage type name stands in for the families.
fn is_melee_damage(source: &HurtSource<'_>) -> bool {
    if source.causing == 0 || source.direct != source.causing {
        return false;
    }
    let dt = damage_type_id(source.damage_type);
    if let Some(&physical) = damage_tags()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|cache| cache.get(&dt))
    {
        return physical;
    }
    !(dt.contains("explosion")
        || dt.contains("fire")
        || dt.contains("lava")
        || dt.contains("hot_floor")
        || dt.contains("fall")
        || dt.contains("drown")
        || dt.contains("magic")
        || dt.contains("arrow")
        || dt.contains("projectile")
        || dt.contains("thrown")
        || dt.contains("sonic")
        || dt.contains("starve")
        || dt.contains("cactus")
        || dt.contains("freeze")
        || dt.contains("out_of_world")
        || dt.contains("lightning")
        || dt.contains("cramming")
        || dt.contains("in_wall")
        || dt.contains("fly_into_wall")
        || dt.contains("thorns")
        || dt.contains("wither")
        || dt.contains("generic")
        || dt.contains("indirect")
        || dt.contains("sweet_berry")
        || dt.contains("stalagmite")
        || dt.contains("dry_out")
        || dt.contains("campfire"))
}

/// `living_damage_pre`: bow damage scaling and the damage-driven resource
/// changes (Rage on taking a hit, Energy hit delay, Spirit on dealing damage);
/// a melee hit inside a dodge's 5 tick window is cancelled.
pub fn on_damage_pre(event: &mut LivingDamagePreEvent<'_>) {
    let container = &mut *event.container;
    // --- InnervationDodge.handlePreIncomingAttack: cancel a melee hit while
    // the dodge window is open, before any of the hit's effects run.
    if event.kind == "minecraft:player" && is_melee_damage(event.source) {
        let uuid = eid_to_uuid()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&event.entity)
            .copied();
        let dodging = uuid.is_some_and(|uuid| {
            peek(uuid).is_some_and(|g| crate::abilities::dodge_active(uuid, g.tick_n))
        });
        if dodging {
            let _ = container.scale_original(0.0);
            return;
        }
    }

    // --- bow damage: AoA arrows carry the bow's own damage, not vanilla's 2.0.
    if event.source.damage_type.ends_with("arrow") {
        let direct = event.source.direct.max(0) as u32;
        let shot = arrows()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&direct);
        if let Some((dmg, force)) = shot {
            let mut our = dmg * 0.5 * (force / 3.0);
            if let Some(uuid) = eid_to_uuid()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&event.source.causing)
                .copied()
            {
                if let Some(g) = peek(uuid) {
                    for (_, _, val) in unlocked(&g, "bow_damage_increase") {
                        our *= val.max(1.0);
                    }
                }
            }
            let original = container.original();
            if original > 0.0 && our >= 0.0 && our.is_finite() {
                let _ = container.scale_original(our / original);
            }
        }
    }

    // --- victim is a player: Rage grows by the hit, Energy pauses.
    if event.kind == "minecraft:player" {
        if let Some(uuid) = eid_to_uuid()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&event.entity)
            .copied()
        {
            if let Some(mut g) = peek(uuid) {
                if event.source.causing != 0 {
                    last_attacker()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(uuid, event.source.causing);
                }
                let taken = container.original().max(0.0);
                if taken > 0.0 {
                    g.rage = (g.rage + taken).min(RAGE_MAX);
                    g.e_delay = (g.e_delay + ENERGY_HIT_DELAY).min(1200);
                    g.dirty = true;
                }
                // one_shot_damage_limiter: a hit that would kill leaves 1 health.
                if let Some((_, a, _)) = unlocked(&g, "one_shot_damage_limiter").first().copied() {
                    let post = container.new_damage();
                    let hp = g.last_hp;
                    if hp > a.f2 && post >= hp - 1.0 && post > 0.0 {
                        let target = (hp - 1.0).max(0.0);
                        let _ = container.scale_original(target / post);
                    }
                }
                put(uuid, g);
            }
        }
    }

    // --- attacker is a player: Spirit grows by 0.4 per point dealt.
    if event.source.causing != 0 {
        if let Some(uuid) = eid_to_uuid()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&event.source.causing)
            .copied()
        {
            if let Some(mut g) = peek(uuid) {
                // entity_tag_damage_bonus_*: bonus damage vs tagged entities.
                if event.kind != "minecraft:player" {
                    let dt = event.source.damage_type;
                    let aid = if dt.contains("explosion") {
                        "entity_tag_damage_bonus_explosion"
                    } else if dt.contains("magic") {
                        "entity_tag_damage_bonus_magic"
                    } else if dt.contains("arrow")
                        || dt.contains("projectile")
                        || dt.contains("gun")
                        || dt.contains("thrown")
                        || dt.contains("ranged")
                        || dt.contains("shot")
                    {
                        "entity_tag_damage_bonus_projectile"
                    } else {
                        "entity_tag_damage_bonus_melee"
                    };
                    for (_, a, v) in unlocked(&g, aid) {
                        if crate::growth_gen::entity_in_tag(a.text, event.kind) {
                            let _ = container.scale_original(1.0 + v);
                            break;
                        }
                    }
                }
                let dmg = container.new_damage().max(0.0);
                if dmg > 0.0 {
                    if g.spirit < SPIRIT_MAX {
                        g.spirit = (g.spirit + SPIRIT_PER_DAMAGE * dmg).min(SPIRIT_MAX);
                        g.dirty = true;
                    }
                    let mut map = dealt().lock().unwrap_or_else(|e| e.into_inner());
                    if map.len() > 2048 {
                        map.clear();
                    }
                    let entry = map.entry((uuid, event.entity.max(0) as u32)).or_insert(0.0);
                    *entry = (*entry + dmg).min(4096.0);
                    put(uuid, g);
                }
            }
        }
    }
}

/// `item_smelted`: Extraction xp (ingots 2x, nuggets 1.5x, gems 2.5x).
pub fn on_item_smelted(host: &mut dyn ServerHost, event: &mut ItemSmeltedEvent<'_>) {
    let Some(stack) = event.stack else {
        return;
    };
    let Some(player) = host.player(event.player) else {
        return;
    };
    let mut g = fetch(host, player, event.player);
    let lv = g.skills[SK_EXTRACTION].level;
    let mut xp = time_xp(lv, 40.0);
    let id = item_id(host, stack);
    let short = id.strip_prefix("minecraft:").unwrap_or(&id);
    if short.contains("nugget") {
        xp *= 1.5;
    } else if short.contains("ingot") {
        xp *= 2.0;
    } else if short.contains("gem") || short.contains("diamond") || short.contains("emerald") {
        xp *= 2.5;
    }
    add_xp(&mut g, SK_EXTRACTION, xp);
    for (_, _, v) in unlocked(&g, "bonus_smelt_result") {
        if next_rand() < v {
            let _ = player.give_stack(host, stack.clone());
            break;
        }
    }
    commit(host, player, event.player, g);
}

/// `loot_drops`: Extraction xp for mining applicable blocks and the
/// `double_drops_chance` ability on entity loot.
pub fn on_loot_drops(host: &mut dyn ServerHost, event: &mut LootDropsEvent<'_>) {
    let Some(uuid) = event.context.player else {
        return;
    };
    let Some(player) = host.player(uuid) else {
        return;
    };
    let mut g = fetch(host, player, uuid);

    // double drops from a killed entity
    if let Some((_, kind)) = event.context.entity {
        if kind != "minecraft:player" {
            if let Some((_, _, chance)) = unlocked(&g, "double_drops_chance").first().copied() {
                if next_rand() < chance {
                    double_drops(event.drops);
                }
            }
        }
    }

    // extraction xp from mining
    if let Some((_, state)) = event.context.block {
        let id = host.block_state_string(state).unwrap_or_default();
        let base = id.split('[').next().unwrap_or("").to_string();
        let short = base.strip_prefix("minecraft:").unwrap_or(&base);
        let applicable = short.contains("stone")
            || short.contains("ore")
            || short.ends_with("_log")
            || short.ends_with("_wood")
            || short.contains("sand")
            || short == "dirt"
            || short == "grass_block"
            || short == "gravel"
            || short == "netherrack"
            || short == "obsidian";
        if applicable {
            let hardness = if short.contains("obsidian") {
                50.0
            } else if short.contains("deepslate") {
                3.0
            } else if short.contains("netherrack") {
                0.4
            } else if short.contains("stone") {
                1.5
            } else if short.ends_with("_log") || short.ends_with("_wood") {
                2.0
            } else {
                0.6
            };
            let lv = g.skills[SK_EXTRACTION].level;
            let mut xp = time_xp(lv, 2.0 * hardness);
            let block_name = short.replace("_ore", "");
            let differs = !event.drops.is_empty()
                && event.drops.iter().any(|d| {
                    let did = item_id(host, d);
                    let dshort = did.strip_prefix("minecraft:").unwrap_or(&did);
                    !dshort.contains(&block_name)
                });
            if differs {
                xp *= 2.0;
            }
            if event.drops.len() > 2 {
                xp *= 1.5;
            }
            add_xp(&mut g, SK_EXTRACTION, xp);
            let mut bonus = 0.0f32;
            for (_, _, v) in unlocked(&g, "bonus_mining_result") {
                bonus = bonus.max(v);
            }
            if bonus > 0.0 && next_rand() < bonus {
                double_drops(event.drops);
            }
        }
    }
    commit(host, player, uuid, g);
}

/// `item_fished`: Hauling xp (200 ticks worth).
pub fn on_item_fished(host: &mut dyn ServerHost, event: &mut ItemFishedEvent<'_>) -> Flow {
    let Some(player) = host.player(event.player) else {
        return Flow::Continue;
    };
    let mut g = fetch(host, player, event.player);
    let lv = g.skills[SK_HAULING].level;
    let mut mult = 1.0f32;
    for (_, _, v) in unlocked(&g, "fishing_xp_boost") {
        mult += v;
    }
    add_xp(&mut g, SK_HAULING, time_xp(lv, 200.0) * mult);
    commit(host, player, event.player, g);
    Flow::Continue
}

/// `item_crafted`: Creation xp and the `bonus_crafting_output` ability.
pub fn on_item_crafted(host: &mut dyn ServerHost, event: &mut ItemCraftedEvent<'_>) {
    let Some(player) = host.player(event.player) else {
        return;
    };
    let mut g = fetch(host, player, event.player);
    let id = item_id(host, event.stack);
    let lv = g.skills[SK_CREATION].level;
    add_xp(&mut g, SK_CREATION, time_xp(lv, 60.0));
    for (_, a, v) in unlocked(&g, "bonus_crafting_output") {
        if in_filter(a.text, &id) && next_rand() < v {
            let _ = player.give_stack(host, event.stack.clone());
            break;
        }
    }
    commit(host, player, event.player, g);
}

/// `player_brewed_potion`: Alchemy xp.
pub fn on_brewed_potion(host: &mut dyn ServerHost, event: &mut PlayerBrewedPotionEvent<'_>) {
    let Some(player) = host.player(event.player) else {
        return;
    };
    let mut g = fetch(host, player, event.player);
    let lv = g.skills[SK_ALCHEMY].level;
    add_xp(&mut g, SK_ALCHEMY, time_xp(lv, 100.0));
    commit(host, player, event.player, g);
}

/// `player_enchant_item`: Artifice xp.
pub fn on_enchant_item(host: &mut dyn ServerHost, event: &mut PlayerEnchantItemEvent<'_>) {
    let Some(player) = host.player(event.player) else {
        return;
    };
    let mut g = fetch(host, player, event.player);
    let lv = g.skills[SK_ARTIFICE].level;
    add_xp(&mut g, SK_ARTIFICE, time_xp(lv, 80.0));
    commit(host, player, event.player, g);
}

/// `player_break_speed`: `hard_block_speed_increase` speeds up hard blocks and
/// `harvest_speed_boost` speeds up any block while Energy covers the per-tick
/// drain (the original toggles it with the ability key; here it stays on while
/// the Energy lasts).
pub fn on_break_speed(host: &mut dyn ServerHost, event: &mut PlayerBreakSpeedEvent) -> Flow {
    let Some(uuid) = eid_to_uuid()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(event.player as i32))
        .copied()
    else {
        return Flow::Continue;
    };
    let Some(mut g) = peek(uuid) else {
        return Flow::Continue;
    };
    let mut speed = event.original_speed;
    let mut dirty = false;
    let mut boost = 0.0f32;
    for (_, _, v) in unlocked(&g, "hard_block_speed_increase") {
        boost += v;
    }
    if boost > 0.0 {
        if let Some(st) = host.block_state_from_id(event.state) {
            let id = host.block_state_string(st).unwrap_or_default();
            let short = id.split('[').next().unwrap_or("");
            if short.contains("stone")
                || short.contains("ore")
                || short.contains("deepslate")
                || short.contains("obsidian")
                || short.contains("netherrack")
                || short.contains("terracotta")
            {
                speed *= 1.0 + boost;
            }
        }
    }
    if let Some((_, a, _)) = unlocked(&g, "harvest_speed_boost").first().copied() {
        let lv = g.skills[SK_EXTRACTION].level as f32;
        let drain = (ENERGY_REGEN + a.f2 - a.f3 * lv).max(0.0);
        let creative = host.player(uuid).and_then(|p| p.is_creative(host)) == Some(true);
        if creative || g.energy >= drain {
            if !creative && drain > 0.0 {
                g.energy = (g.energy - drain).max(0.0);
                g.e_delay = g.e_delay.max(ENERGY_HIT_DELAY);
                g.dirty = true;
                dirty = true;
            }
            speed *= a.f1.max(1.0);
        }
    }
    event.new_speed = speed;
    if dirty {
        put(uuid, g);
    }
    Flow::Continue
}

/// `item_fished` variant hook: the cast itself (`player_fish`) grants no xp
/// in the original; kept so the listen flag is on for `item_fished`.
pub fn on_player_fish(host: &mut dyn ServerHost, event: &mut PlayerFishEvent<'_>) -> Flow {
    let _ = (host, event);
    Flow::Continue
}

/// `living_death`: Innervation xp for kills made by a player.
pub fn on_living_death(host: &mut dyn ServerHost, event: &mut LivingDeathEvent<'_>) -> Flow {
    if event.cancelled {
        return Flow::Continue;
    }
    let causing = event.source.causing;
    if causing == 0 {
        return Flow::Continue;
    }
    let Some(uuid) = eid_to_uuid()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&causing)
        .copied()
    else {
        return Flow::Continue;
    };
    let Some(player) = host.player(uuid) else {
        return Flow::Continue;
    };
    let Some(target) = host.entity(event.entity) else {
        return Flow::Continue;
    };
    let mut g = fetch(host, player, uuid);
    let max_hp = host
        .living(target)
        .and_then(|l| l.max_health(host))
        .unwrap_or(20.0);
    let tracked = dealt()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(uuid, event.entity))
        .unwrap_or(5.0);
    let dealt = tracked.min(max_hp * 1.5).max(1.0);
    let ticks = (dealt / 16.0 * 20.0).max(1.0);
    let lv = g.skills[SK_INNERVATION].level;
    let mut xp = time_xp(lv, ticks);
    if event.kind == "minecraft:player" {
        xp *= 0.5;
    }
    add_xp(&mut g, SK_INNERVATION, xp);
    commit(host, player, uuid, g);
    Flow::Continue
}

/// `player_logged_out`: drop the cached state (it is saved every tick when dirty).
pub fn on_logout(event: &PlayerLoggedOutEvent<'_>) {
    store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&event.player);
    pending_bow()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&event.player);
    last_attacker()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&event.player);
    let eid = uuid_to_eid()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&event.player);
    if let Some(eid) = eid {
        eid_to_uuid()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&eid);
    }
}
