//! Weapon behaviour for the AoA3 port: guns, cannons, snipers, shotguns and
//! blasters fire their projectile, thrown weapons are consumed and thrown,
//! staffs spend their runes and cast their effects, and every hit deals the
//! weapon's own damage (through `projectile_impact`, which replaces the static
//! damage a thrown entity type has).
use crate::weapons_gen::{WeaponSpec, WEAPONS};
use mod_api::*;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

pub const KIND_GUN: u8 = 1;
pub const KIND_CANNON: u8 = 2;
pub const KIND_SNIPER: u8 = 3;
pub const KIND_SHOTGUN: u8 = 4;
pub const KIND_CROSSBOW: u8 = 5;
pub const KIND_BLASTER: u8 = 6;
pub const KIND_STAFF: u8 = 7;
pub const KIND_THROWN: u8 = 8;
pub const KIND_VULCANE: u8 = 9;
pub const KIND_BOW: u8 = 10;

struct Shot {
    damage: f32,
    owner: Option<EntityRef>,
    damage_type: &'static str,
}

static SHOTS: OnceLock<Mutex<HashMap<u32, Shot>>> = OnceLock::new();

fn shots() -> &'static Mutex<HashMap<u32, Shot>> {
    SHOTS.get_or_init(Default::default)
}

pub fn clear_shots() {
    shots().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// One weapon attached to its item: the part answers `use_item` from the
/// generated table entry.
pub struct WeaponPart(pub &'static WeaponSpec);

#[mod_api::horizon_part]
impl ItemPart for WeaponPart {
    fn use_item(
        &self,
        host: HostSide<'_>,
        event: &mut UseItemEvent<'_>,
    ) -> Option<InteractionResult> {
        let HostSide::Server(host) = host else {
            return Some(InteractionResult::Success);
        };
        use_weapon(host, self.0, event)
    }
}

pub fn register(r: &mut dyn Registrar) {
    for spec in WEAPONS {
        let key = r.item_key(&format!("aoa3:{}", spec.id));
        r.item_part(key, WeaponPart(spec));
    }
}

fn id_of(stack: &ItemStack, host: &dyn Host) -> String {
    let mut full = stack.item().id(host);
    if !full.contains(':') {
        full = format!("minecraft:{full}");
    }
    full
}

/// Take one `item_id` out of the player's main inventory (slots 0..=35),
/// returning the slot it came from.
fn take_from_inventory(host: &mut dyn ServerHost, player: PlayerRef, uuid: u128, item_id: &str) -> bool {
    let Some(slots) = player.inventory_slots(host) else {
        return false;
    };
    for (slot, stack) in slots {
        if slot > 35 || id_of(&stack, host) != item_id {
            continue;
        }
        let resource = ItemResource::of(&stack);
        let place = ItemPlace::PlayerSlot {
            player: uuid,
            slot: slot as i32,
        };
        let done = host
            .transaction(|host, tx| Ok::<u32, ()>(place.extract(host, tx, &resource, 1)))
            .unwrap_or(0);
        if done > 0 {
            return true;
        }
    }
    false
}

fn count_in_inventory(host: &dyn Host, player: PlayerRef, item_id: &str) -> u32 {
    player.inventory_slots(host)
        .unwrap_or_default()
        .into_iter()
        .filter(|(slot, stack)| *slot <= 35 && id_of(stack, host) == item_id)
        .map(|(_, stack)| stack.count())
        .sum()
}

fn ench_level(stack: &ItemStack, id: &str) -> u32 {
    stack
        .enchantments()
        .iter()
        .filter(|(e, _)| e == id)
        .map(|(_, l)| *l)
        .max()
        .unwrap_or(0)
}

fn hurt_weapon(host: &mut dyn ServerHost, living: LivingRef, hand: Hand) {
    let slot = match hand {
        Hand::Main => EquipmentSlot::MainHand,
        Hand::Off => EquipmentSlot::OffHand,
    };
    let _ = living.hurt_and_break(host, slot, 1);
}

fn spawn_shot(
    host: &mut dyn ServerHost,
    spec: &WeaponSpec,
    living: LivingRef,
    entity: EntityRef,
    stack: &ItemStack,
    power: f32,
    inaccuracy: f32,
) -> bool {
    let Ok(kind) = Identifier::parse(&format!("aoa3:{}", spec.projectile)) else {
        return false;
    };
    let Some(proj) = host.spawn_projectile_from_rotation(living, &kind, stack, 0.25, power, inaccuracy) else {
        return false;
    };
    let damage_type = match spec.kind {
        KIND_BLASTER => "aoa3:energy_projectile",
        KIND_CANNON | KIND_SNIPER => "aoa3:heavy_gun",
        KIND_STAFF => "aoa3:magic_projectile",
        _ => "aoa3:gun",
    };
    let mut damage = spec.damage;
    let shell = ench_level(stack, "aoa3:shell");
    if shell > 0 && matches!(spec.kind, KIND_GUN | KIND_SNIPER | KIND_SHOTGUN) {
        damage *= 1.0 + 0.1 * shell as f32;
    }
    shots().lock().unwrap_or_else(|e| e.into_inner()).insert(
        proj.entity().id(),
        Shot {
            damage,
            owner: Some(entity),
            damage_type,
        },
    );
    true
}

fn use_weapon(
    host: &mut dyn ServerHost,
    spec: &WeaponSpec,
    event: &UseItemEvent<'_>,
) -> Option<InteractionResult> {
    let player = host.player(event.player)?;
    let entity = player.entity();
    let living = host.living(entity)?;
    let stack = event.stack.clone();
    let group = host.item_cooldown_group(&stack);
    if player.has_item_cooldown(host, &group) == Some(true) {
        return Some(InteractionResult::Consume);
    }

    match spec.kind {
        // Bows are `minecraft:bow` and the vanilla bow fires them; crossbows are
        // the vanilla crossbow's load-then-fire.
        KIND_BOW | KIND_CROSSBOW => return None,
        KIND_VULCANE => return cast_vulcane(host, spec, event, player, entity, living, &group),
        KIND_STAFF => return cast_staff(host, spec, event, player, entity, living, &stack, &group),
        KIND_THROWN => {
            let place = ItemPlace::PlayerHand {
                player: event.player,
                hand: event.hand,
            };
            let resource = ItemResource::of(&stack);
            let done = host
                .transaction(|host, tx| Ok::<u32, ()>(place.extract(host, tx, &resource, 1)))
                .unwrap_or(0);
            if done == 0 {
                return Some(InteractionResult::Consume);
            }
            if !spawn_shot(host, spec, living, entity, &stack, 1.5, 0.3) {
                return Some(InteractionResult::Consume);
            }
            if spec.delay > 1 {
                let _ = player.set_item_cooldown(host, &group, spec.delay as i32);
            }
            return Some(InteractionResult::Success);
        }
        _ => {}
    }

    // Gun family and blasters: ammo first (blasters take no ammo, they spend
    // energy once the player's energy pool is in; the shot costs durability).
    if !spec.ammo.is_empty() {
        let ammo = format!("aoa3:{}", spec.ammo);
        if !take_from_inventory(host, player, event.player, &ammo) {
            let _ = player.action_bar(host, Text::literal("Out of ammo"));
            return Some(InteractionResult::Consume);
        }
    }
    let recharge = ench_level(&stack, "aoa3:recharge");
    let energy_cost = if recharge > 0 {
        spec.energy * (1.0 - 0.07 * recharge as f32).max(0.0)
    } else {
        spec.energy
    };
    if spec.kind == KIND_BLASTER && energy_cost > 0.0
        && !crate::growth::consume_spirit(host, player, event.player, energy_cost)
    {
        let _ = player.action_bar(host, Text::literal("Not enough Spirit"));
        return Some(InteractionResult::Consume);
    }
    if spec.projectile.is_empty() {
        return Some(InteractionResult::Consume);
    }
    let power = match spec.kind {
        KIND_SHOTGUN => 1.2,
        KIND_CANNON => 1.3,
        _ => 2.2,
    };
    let mut inaccuracy = match spec.kind {
        KIND_SHOTGUN => 1.6,
        KIND_CANNON | KIND_SNIPER => 0.1,
        _ => 0.4,
    };
    if spec.kind == KIND_SHOTGUN {
        let form = ench_level(&stack, "aoa3:form");
        if form > 0 {
            inaccuracy *= (1.0 - 0.15 * form as f32).max(0.0);
        }
    }
    if !spawn_shot(host, spec, living, entity, &stack, power, inaccuracy) {
        return Some(InteractionResult::Consume);
    }
    hurt_weapon(host, living, event.hand);
    if spec.delay > 1 {
        let _ = player.set_item_cooldown(host, &group, spec.delay as i32);
    }
    Some(InteractionResult::Success)
}

fn cast_staff(
    host: &mut dyn ServerHost,
    spec: &WeaponSpec,
    event: &UseItemEvent<'_>,
    player: PlayerRef,
    entity: EntityRef,
    living: LivingRef,
    stack: &ItemStack,
    group: &str,
) -> Option<InteractionResult> {
    // Every rune the staff lists must be in the inventory; take them all.
    // Archmage lowers each rune cost (min 1); Greed raises it by 2.
    let archmage = ench_level(stack, "aoa3:archmage") as i32;
    let greed = ench_level(stack, "aoa3:greed") > 0;
    let need_of = |need: u8| -> u32 {
        let mut n = need as i32 - archmage + if greed { 2 } else { 0 };
        if n < 1 {
            n = 1;
        }
        n as u32
    };
    for (rune, need) in spec.runes {
        let id = format!("aoa3:{rune}");
        if count_in_inventory(host, player, &id) < need_of(*need) {
            let _ = player.action_bar(host, Text::literal(format!("Requires {}", rune.replace('_', " "))));
            return Some(InteractionResult::Consume);
        }
    }
    for (rune, need) in spec.runes {
        let id = format!("aoa3:{rune}");
        for _ in 0..need_of(*need) {
            if !take_from_inventory(host, player, event.player, &id) {
                break;
            }
        }
    }
    for (effect, ticks, level) in spec.effects {
        if let Some(key) = host.effect_key(effect) {
            let active = ActiveEffect::new(
                key,
                *ticks as i32,
                (*level as i32 - 1).max(0),
                false,
                true,
                true,
            );
            let _ = living.add_effect(host, &active);
        }
    }
    let _ = entity;
    hurt_weapon(host, living, event.hand);
    let _ = player.set_item_cooldown(host, group, 24);
    Some(InteractionResult::Success)
}

/// Vulcanes: right-click with 50+ Rage strikes the last mob that hurt the
/// player for `damage * (1 + (rage - 50) / 100)` (x1.5 with
/// `vulcane_damage_increase`), applies the vulcane's extra effect and spends
/// all Rage.
fn cast_vulcane(
    host: &mut dyn ServerHost,
    spec: &WeaponSpec,
    event: &UseItemEvent<'_>,
    player: PlayerRef,
    entity: EntityRef,
    living: LivingRef,
    group: &str,
) -> Option<InteractionResult> {
    let uuid = event.player;
    let Some(g) = crate::growth::peek(uuid) else {
        return Some(InteractionResult::Consume);
    };
    if g.rage < 50.0 {
        let _ = player.action_bar(host, Text::literal("Not enough Rage"));
        return Some(InteractionResult::Consume);
    }
    let Some(attacker_id) = crate::growth::last_attacker_of(uuid) else {
        let _ = player.action_bar(host, Text::literal("No recent attacker"));
        return Some(InteractionResult::Consume);
    };
    let Some(target) = host.entity(attacker_id as u32) else {
        return Some(InteractionResult::Consume);
    };
    let mut damage = spec.damage * (1.0 + (g.rage - 50.0) / 100.0);
    if let Some((_, _, v)) = crate::growth::unlocked(&g, "vulcane_damage_increase").first().copied() {
        damage *= v.max(1.0);
    }
    let _ = target.hurt(
        host,
        "minecraft:player_attack",
        damage,
        None,
        Some(entity),
    );
    for (effect, ticks, level) in spec.effects {
        if let Some(key) = host.effect_key(effect) {
            let active = ActiveEffect::new(
                key,
                *ticks as i32,
                (*level as i32 - 1).max(0),
                false,
                true,
                true,
            );
            if spec.id == "battle_vulcane" {
                let _ = living.add_effect(host, &active);
            } else if let Some(tl) = host.living(target) {
                let _ = tl.add_effect(host, &active);
            }
        }
    }
    let _ = crate::growth::consume_rage(host, player, uuid, g.rage);
    hurt_weapon(host, living, event.hand);
    let _ = player.set_item_cooldown(host, group, 10);
    Some(InteractionResult::Success)
}

/// `projectile_impact`: replace the thrown type's static damage with the
/// weapon's own (`entity_hurt`), then remove the projectile.
pub fn on_impact(host: &mut dyn ServerHost, event: &mut ProjectileImpactEvent<'_>) -> Flow {
    let shot = shots().lock().unwrap_or_else(|e| e.into_inner()).remove(&event.projectile);
    let Some(shot) = shot else {
        return Flow::Continue;
    };
    if event.cancelled {
        return Flow::Continue;
    }
    event.cancelled = true;
    if let Some(target_id) = event.entity
        && let Some(target) = host.entity(target_id)
    {
        let direct = host.entity(event.projectile);
        if shot.damage > 0.0 {
            let _ = target.hurt(host, shot.damage_type, shot.damage, direct, shot.owner);
        }
    }
    if let Some(proj) = host.entity(event.projectile) {
        let _ = proj.discard(host);
    }
    Flow::Cancel
}
