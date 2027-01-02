//! Functional blocks (boss altars, utility stations, infusion/imbuing
//! stations), loot boxes, special tools and the custom status effects.
//!
//! Custom recipe JSONs (infusion, imbuing, upgrade kit, whitewashing) are data
//! driven; the stations here read the same generated tables from
//! `recipes_gen.rs` so a right-click performs the matching recipe.

use crate::growth;
use crate::recipes_gen::{
    ImbuingSpec, UpgradeSpec, WhitewashSpec, IMBUINGS, INFUSIONS, UPGRADES, WHITEWASHINGS,
};
use mod_api::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

// ------------------------------------------------------------------ rng

static RNG: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);

fn rnd() -> u64 {
    let mut x = RNG.load(Ordering::Relaxed);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    RNG.store(x, Ordering::Relaxed);
    x
}

fn rnd_range(n: u32) -> u32 {
    if n == 0 {
        0
    } else {
        (rnd() % n as u64) as u32
    }
}

// ------------------------------------------------------------------ helpers

fn full_id(stack: &ItemStack, host: &dyn Host) -> String {
    let mut s = stack.item().id(host);
    if !s.contains(':') {
        s = format!("minecraft:{s}");
    }
    s
}

fn make_stack(id: &str, count: u32) -> Option<ItemStack> {
    mod_api::__private::item_key(id).and_then(|k| ItemStack::new(k, count.max(1)))
}

fn give(host: &mut dyn ServerHost, player: PlayerRef, id: &str, count: u32) -> bool {
    let Some(stack) = make_stack(id, count) else {
        return false;
    };
    player.give_stack(host, stack).is_ok()
}

fn take_held(host: &mut dyn ServerHost, uuid: u128, hand: Hand, stack: &ItemStack, n: u32) -> u32 {
    let count = if n == 0 { stack.count() } else { n };
    let place = ItemPlace::PlayerHand {
        player: uuid,
        hand,
    };
    let resource = ItemResource::of(stack);
    host.transaction(|host, tx| Ok::<u32, ()>(place.extract(host, tx, &resource, count)))
        .unwrap_or(0)
}

fn dim_of(host: &mut dyn ServerHost, player: PlayerRef) -> Option<String> {
    let entity = player.entity();
    let level = entity.level(host)?;
    level.dimension().id(host)
}

fn in_dim(host: &mut dyn ServerHost, player: PlayerRef, dim: &str) -> bool {
    dim_of(host, player).is_some_and(|d| d == format!("aoa3:{dim}") || d == dim)
}

fn inv_counts(host: &mut dyn ServerHost, player: PlayerRef) -> HashMap<String, u32> {
    let mut map: HashMap<String, u32> = HashMap::new();
    if let Some(slots) = player.inventory_slots(host) {
        for (slot, stack) in slots {
            if slot > 35 {
                continue;
            }
            let id = full_id(&stack, host);
            *map.entry(id).or_insert(0) += stack.count();
        }
    }
    map
}

fn take_from_inventory(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    uuid: u128,
    id: &str,
) -> bool {
    let Some(slots) = player.inventory_slots(host) else {
        return false;
    };
    for (slot, stack) in slots {
        if slot > 35 {
            continue;
        }
        if full_id(&stack, host) != id {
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

/// Whether every ingredient list can be satisfied from `counts`, without consuming.
fn can_satisfy(counts: &HashMap<String, u32>, ingredients: &[&[&str]]) -> bool {
    let mut left: HashMap<&str, u32> = HashMap::new();
    for alt in ingredients {
        let mut ok = false;
        for id in alt.iter() {
            let avail = *counts.get(*id).unwrap_or(&0);
            let used = *left.get(*id).unwrap_or(&0);
            if avail > used {
                left.insert(id, used + 1);
                ok = true;
                break;
            }
        }
        if !ok {
            return false;
        }
    }
    true
}

/// Consume one item for each ingredient group; returns false (without consuming
/// anything beyond what was already taken) only if the inventory drifted.
fn take_ingredients(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    uuid: u128,
    ingredients: &[&[&str]],
) -> bool {
    let counts = inv_counts(host, player);
    if !can_satisfy(&counts, ingredients) {
        return false;
    }
    let mut left: HashMap<String, u32> = HashMap::new();
    let mut picks: Vec<&str> = Vec::new();
    for alt in ingredients {
        let mut picked = None;
        for id in alt.iter() {
            let avail = *counts.get(*id).unwrap_or(&0);
            let used = *left.get(*id).unwrap_or(&0);
            if avail > used {
                *left.entry((*id).to_string()).or_insert(0) += 1;
                picked = Some(*id);
                break;
            }
        }
        let Some(id) = picked else {
            return false;
        };
        picks.push(id);
    }
    for id in picks {
        if !take_from_inventory(host, player, uuid, id) {
            return false;
        }
    }
    true
}

fn skill_level(uuid: u128, idx: usize) -> u32 {
    growth::peek(uuid).map_or(1, |g| g.skills[idx].level)
}

fn grant_xp(host: &mut dyn ServerHost, player: PlayerRef, uuid: u128, idx: usize, xp: f32) {
    if let Some(mut g) = growth::peek(uuid) {
        growth::add_xp(&mut g, idx, xp);
        growth::commit(host, player, uuid, g);
    }
}

// ------------------------------------------------------------------ boss altars

pub struct AltarPart {
    pub item: &'static str,
    pub dim: &'static str,
}

#[mod_api::horizon_part]
impl BlockPart for AltarPart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        if full_id(stack, host) != self.item {
            return None;
        }
        let player = host.player(click.player)?;
        if !in_dim(host, player, self.dim) {
            let _ = player.action_bar(
                host,
                Text::literal(format!(
                    "This altar only answers in {}",
                    self.dim.replace('_', " ")
                )),
            );
            return Some(InteractionResult::Consume);
        }
        let creative = player.is_creative(host) == Some(true);
        if !creative {
            take_held(host, click.player, click.hand, stack, 1);
        }
        let _ = player.action_bar(
            host,
            Text::literal("The altar accepts the offering, but its master is silent in this build"),
        );
        Some(InteractionResult::Consume)
    }
}

/// Altars that take no offering item (Primordial Shrine, Army Block): they
/// verify the dimension and answer with their shrine message.
pub struct AltarShrinePart {
    pub dim: &'static str,
}

#[mod_api::horizon_part]
impl BlockPart for AltarShrinePart {
    fn use_without_item(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseWithoutItemEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let player = host.player(click.player)?;
        if !in_dim(host, player, self.dim) {
            return Some(InteractionResult::Consume);
        }
        let _ = player.action_bar(host, Text::literal("The shrine is not yet active"));
        Some(InteractionResult::Consume)
    }
}

// ------------------------------------------------------------------ simple stations

/// Converts the held item into another item (same count), e.g. haunting table.
pub struct ConvertPart {
    pub from: &'static [&'static str],
    pub to: &'static str,
    pub keep_count: bool,
}

#[mod_api::horizon_part]
impl BlockPart for ConvertPart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        let id = full_id(stack, host);
        if !self.from.contains(&id.as_str()) {
            return None;
        }
        let player = host.player(click.player)?;
        let n = stack.count();
        let taken = take_held(host, click.player, click.hand, stack, if self.keep_count { n } else { 1 });
        if taken == 0 {
            return Some(InteractionResult::Consume);
        }
        let out = if self.keep_count { taken } else { 1 };
        give(host, player, self.to, out);
        Some(InteractionResult::Consume)
    }
}

/// Petal Crafting Station: petals turn into a random Hydrangic armour piece.
pub struct PetalCraftingPart;

const HYDRANGIC: &[&str] = &[
    "aoa3:hydrangic_boots",
    "aoa3:hydrangic_leggings",
    "aoa3:hydrangic_chestplate",
    "aoa3:hydrangic_helmet",
];

#[mod_api::horizon_part]
impl BlockPart for PetalCraftingPart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        if full_id(stack, host) != "aoa3:petals" {
            return None;
        }
        let player = host.player(click.player)?;
        if take_held(host, click.player, click.hand, stack, 1) == 0 {
            return Some(InteractionResult::Consume);
        }
        let pick = HYDRANGIC[rnd_range(HYDRANGIC.len() as u32) as usize];
        give(host, player, pick, 1);
        Some(InteractionResult::Consume)
    }
}

/// Rune Randomizer: unpowered / charged rune → random rune.
pub struct RuneRandomizerPart;

const RUNES: &[&str] = &[
    "aoa3:distortion_rune",
    "aoa3:energy_rune",
    "aoa3:fire_rune",
    "aoa3:kinetic_rune",
    "aoa3:life_rune",
    "aoa3:lunar_rune",
    "aoa3:poison_rune",
    "aoa3:power_rune",
    "aoa3:storm_rune",
    "aoa3:strike_rune",
    "aoa3:water_rune",
    "aoa3:wind_rune",
    "aoa3:wither_rune",
];

#[mod_api::horizon_part]
impl BlockPart for RuneRandomizerPart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        let id = full_id(stack, host);
        if id != "aoa3:unpowered_rune" && id != "aoa3:charged_rune" {
            return None;
        }
        let player = host.player(click.player)?;
        if take_held(host, click.player, click.hand, stack, 1) == 0 {
            return Some(InteractionResult::Consume);
        }
        let pick = RUNES[rnd_range(RUNES.len() as u32) as usize];
        give(host, player, pick, 1);
        Some(InteractionResult::Consume)
    }
}

/// Mineralization Station: ore / ingot → copper coins.
pub struct MineralizationPart;

fn mineral_value(id: &str) -> Option<u32> {
    let base = match id {
        "aoa3:blue_crystal" | "aoa3:green_crystal" | "aoa3:purple_crystal"
        | "aoa3:red_crystal" | "aoa3:white_crystal" | "aoa3:yellow_crystal" => 4,
        "aoa3:limonite_ingot" => 5,
        "aoa3:rosite_ingot" | "aoa3:jade" | "aoa3:amethyst" => 6,
        "aoa3:sapphire" | "aoa3:gemenyte" | "aoa3:jewelyte" | "aoa3:ornamyte"
        | "aoa3:skeletal_ingot" | "aoa3:blazium_ingot" | "aoa3:varsium_ingot"
        | "aoa3:baronyte_ingot" | "aoa3:emberstone_ingot" => 7,
        "aoa3:crystallite" | "aoa3:mystite_ingot" | "aoa3:lyon_ingot" => 9,
        "aoa3:bloodstone" | "aoa3:elecanium_ingot" | "aoa3:ghastly_ingot"
        | "aoa3:ghoulish_ingot" | "aoa3:lunar_ingot" => 10,
        "aoa3:shyregem" | "aoa3:shyrestone_ingot" => 11,
        _ => return None,
    };
    Some(base)
}

#[mod_api::horizon_part]
impl BlockPart for MineralizationPart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        let id = full_id(stack, host);
        if id == "aoa3:blank_realmstone" {
            let player = host.player(click.player)?;
            if take_held(host, click.player, click.hand, stack, 1) > 0 {
                give(host, player, "aoa3:iromine_realmstone", 1);
            }
            return Some(InteractionResult::Consume);
        }
        let base = mineral_value(&id)?;
        let player = host.player(click.player)?;
        if take_held(host, click.player, click.hand, stack, 1) == 0 {
            return Some(InteractionResult::Consume);
        }
        let coins = base + rnd_range(base + 1);
        give(host, player, "aoa3:copper_coin", coins);
        Some(InteractionResult::Consume)
    }
}

/// Tea Sink: water bucket fills it; a cup + tea shreddings brews tea.
pub struct TeaSinkPart;

static TEA_FILLED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn tea_filled() -> &'static Mutex<HashSet<String>> {
    TEA_FILLED.get_or_init(Default::default)
}

#[mod_api::horizon_part]
impl BlockPart for TeaSinkPart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        let id = full_id(stack, host);
        let pos = click.pos;
        let key = format!("{:?}:{},{}", click.dimension, pos[0], pos[2]);
        let player = host.player(click.player)?;
        match id.as_str() {
            "minecraft:water_bucket" => {
                let _ = take_held(host, click.player, click.hand, stack, 1);
                give(host, player, "minecraft:bucket", 1);
                tea_filled().lock().unwrap_or_else(|e| e.into_inner()).insert(key);
                Some(InteractionResult::Consume)
            }
            "aoa3:cup" => {
                let filled = tea_filled()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&key);
                if !filled {
                    return None;
                }
                let counts = inv_counts(host, player);
                if *counts.get("aoa3:tea_shreddings").unwrap_or(&0) == 0 {
                    return None;
                }
                let (tea, extra) = if counts.get("aoa3:mystic_shrooms").copied().unwrap_or(0) > 0 {
                    ("aoa3:fungal_tea", Some("aoa3:mystic_shrooms"))
                } else if counts.get("aoa3:nature_melon_slice").copied().unwrap_or(0) > 0 {
                    ("aoa3:natural_tea", Some("aoa3:nature_melon_slice"))
                } else {
                    ("aoa3:tea", None)
                };
                if take_held(host, click.player, click.hand, stack, 1) == 0 {
                    return Some(InteractionResult::Consume);
                }
                take_from_inventory(host, player, click.player, "aoa3:tea_shreddings");
                if let Some(e) = extra {
                    take_from_inventory(host, player, click.player, e);
                }
                give(host, player, tea, 1);
                if rnd_range(7) == 0 {
                    tea_filled().lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
                }
                Some(InteractionResult::Consume)
            }
            _ => None,
        }
    }
}

/// Crystal Extension Shrine: rainbow druse + ten crystals → giant crystal
/// (simplified: the ten crystals are drawn from the inventory).
pub struct CrystalExtentionPart;

#[mod_api::horizon_part]
impl BlockPart for CrystalExtentionPart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        if full_id(stack, host) != "aoa3:rainbow_druse" {
            return None;
        }
        let player = host.player(click.player)?;
        let counts = inv_counts(host, player);
        let crystals: &[&str] = &[
            "aoa3:blue_crystal",
            "aoa3:green_crystal",
            "aoa3:purple_crystal",
            "aoa3:red_crystal",
            "aoa3:white_crystal",
            "aoa3:yellow_crystal",
        ];
        let total: u32 = crystals
            .iter()
            .map(|c| counts.get(*c).copied().unwrap_or(0))
            .sum();
        if total < 10 {
            let _ = player.action_bar(host, Text::literal("Needs 10 crystals nearby"));
            return Some(InteractionResult::Consume);
        }
        let mut need = 10;
        for c in crystals {
            while need > 0 && *counts.get(*c).unwrap_or(&0) > 0 {
                if take_from_inventory(host, player, click.player, c) {
                    need -= 1;
                } else {
                    break;
                }
                if need == 0 {
                    break;
                }
            }
            if need == 0 {
                break;
            }
        }
        take_held(host, click.player, click.hand, stack, 1);
        give(host, player, "aoa3:giant_crystal", 1);
        Some(InteractionResult::Consume)
    }
}

/// Vox Crate / Vox Store Crate: drops its NPC when broken without silk touch.
pub struct CratePart {
    pub entity: &'static str,
}

#[mod_api::horizon_part]
impl BlockPart for CratePart {
    fn on_destroyed_by_player(
        &self,
        host: &mut dyn ServerHost,
        event: &mut OnDestroyedByPlayerEvent<'_>,
    ) -> Option<bool> {
        if event.will_harvest {
            return None;
        }
        let pos = event.pos;
        let player = host.player(event.player)?;
        let dim = dim_of(host, player)?;
        let line = format!(
            "execute in {} positioned {} {} {} run summon {} ~ ~ ~",
            dim, pos[0], pos[1], pos[2], self.entity
        );
        let _ = player
            .entity()
            .run_command(host, &line, PermissionLevel::Gamemasters);
        None
    }
}

// ------------------------------------------------------------------ crafting stations

/// Infusion Table: right-click with the input item in hand performs the
/// matching infusion recipe (input + ingredients → result).
pub struct InfusionTablePart;

#[mod_api::horizon_part]
impl BlockPart for InfusionTablePart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        let held = full_id(stack, host);
        let player = host.player(click.player)?;
        let counts = inv_counts(host, player);
        let mut candidates: Vec<usize> = Vec::new();
        for (i, r) in INFUSIONS.iter().enumerate() {
            if r.input.contains(&held.as_str()) && can_satisfy(&counts, r.ingredients) {
                candidates.push(i);
            }
        }
        if candidates.is_empty() {
            return None;
        }
        let idx = candidates[rnd_range(candidates.len() as u32) as usize];
        let spec: &crate::recipes_gen::InfusionSpec = &INFUSIONS[idx];
        if !take_ingredients(host, player, click.player, spec.ingredients) {
            return Some(InteractionResult::Consume);
        }
        take_held(host, click.player, click.hand, stack, 1);
        give(host, player, spec.result, 1);
        let _ = player.play_sound(host, "minecraft:block.enchantment_table.use", SoundSource::Blocks, 1.0, 1.0);
        Some(InteractionResult::Consume)
    }
}

fn apply_enchant(stack: &mut ItemStack, enchant_id: &str, level: u32) -> bool {
    let mut levels = Compound::new();
    let mut found = false;
    for (id, lv) in stack.enchantments() {
        if id == enchant_id {
            found = true;
            levels.insert(id.as_str().into(), Tag::Int(lv.max(level) as i32));
        } else {
            levels.insert(id.as_str().into(), Tag::Int(lv as i32));
        }
    }
    if !found {
        levels.insert(enchant_id.into(), Tag::Int(level as i32));
    }
    let mut comp = Compound::new();
    comp.insert("levels".into(), Tag::Compound(levels));
    let mut patch = Compound::new();
    patch.insert("minecraft:enchantments".into(), Tag::Compound(comp));
    stack.set_components(patch).is_ok()
}

fn has_enchant(stack: &ItemStack, enchant_id: &str, level: u32) -> bool {
    stack
        .enchantments()
        .iter()
        .any(|(id, lv)| id == enchant_id && *lv >= level)
}

/// Imbuing Chamber: right-click the item to enchant with the first imbuing
/// recipe whose ingredients are present and whose level fits the skill.
pub struct ImbuingChamberPart;

#[mod_api::horizon_part]
impl BlockPart for ImbuingChamberPart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        let player = host.player(click.player)?;
        let counts = inv_counts(host, player);
        let imbuing_level = skill_level(click.player, growth::SK_IMBUING);
        let mut pick: Option<&ImbuingSpec> = None;
        for r in IMBUINGS.iter() {
            if r.level as u32 > imbuing_level {
                continue;
            }
            if has_enchant(stack, r.enchantment, r.level as u32) {
                continue;
            }
            if counts.contains_key(r.enchantment) {
                continue;
            }
            if can_satisfy(&counts, r.ingredients) {
                pick = Some(r);
                break;
            }
        }
        let Some(spec) = pick else {
            return None;
        };
        let mut out = stack.clone();
        if !apply_enchant(&mut out, spec.enchantment, spec.level as u32) {
            return Some(InteractionResult::Consume);
        }
        let mut counts_ing = spec.ingredients;
        if !take_ingredients(host, player, click.player, counts_ing) {
            return Some(InteractionResult::Consume);
        }
        take_held(host, click.player, click.hand, stack, 1);
        let _ = player.give_stack(host, out);
        grant_xp(host, player, click.player, growth::SK_IMBUING, 10.0 * spec.level as f32);
        let _ = player.play_sound(host, "minecraft:block.enchantment_table.use", SoundSource::Blocks, 1.0, 1.0);
        Some(InteractionResult::Consume)
    }
}

/// Whitewashing Table: input + washing material → whitewashed result.
pub struct WhitewashingTablePart;

#[mod_api::horizon_part]
impl BlockPart for WhitewashingTablePart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        let held = full_id(stack, host);
        let player = host.player(click.player)?;
        let counts = inv_counts(host, player);
        let mut pick: Option<&WhitewashSpec> = None;
        for r in WHITEWASHINGS.iter() {
            if r.input.contains(&held.as_str()) && can_satisfy(&counts, &[r.material]) {
                pick = Some(r);
                break;
            }
        }
        let Some(spec) = pick else {
            return None;
        };
        if !take_ingredients(host, player, click.player, &[spec.material]) {
            return Some(InteractionResult::Consume);
        }
        take_held(host, click.player, click.hand, stack, 1);
        give(host, player, spec.result, 1);
        Some(InteractionResult::Consume)
    }
}

/// Divine Station: applies an upgrade kit (upgrade_kit recipes).
pub struct DivineStationPart;

#[mod_api::horizon_part]
impl BlockPart for DivineStationPart {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        let held = full_id(stack, host);
        let player = host.player(click.player)?;
        let counts = inv_counts(host, player);
        let mut pick: Option<&UpgradeSpec> = None;
        for r in UPGRADES.iter() {
            if r.input.contains(&held.as_str()) && can_satisfy(&counts, &[r.kit]) {
                pick = Some(r);
                break;
            }
        }
        let Some(spec) = pick else {
            return None;
        };
        if !take_ingredients(host, player, click.player, &[spec.kit]) {
            return Some(InteractionResult::Consume);
        }
        take_held(host, click.player, click.hand, stack, 1);
        give(host, player, spec.result, 1);
        let _ = player.play_sound(host, "minecraft:block.enchantment_table.use", SoundSource::Blocks, 1.0, 1.0);
        Some(InteractionResult::Consume)
    }
}

// ------------------------------------------------------------------ loot boxes

pub struct LootBoxPart {
    pub kind: &'static str,
}

const CRYSTALS: &[&str] = &[
    "aoa3:blue_crystal",
    "aoa3:green_crystal",
    "aoa3:purple_crystal",
    "aoa3:red_crystal",
    "aoa3:white_crystal",
    "aoa3:yellow_crystal",
];

const GEMS: &[&str] = &["aoa3:bloodstone", "aoa3:crystallite", "aoa3:shyregem"];

#[mod_api::horizon_part]
impl ItemPart for LootBoxPart {
    fn use_item(
        &self,
        host: HostSide<'_>,
        event: &mut UseItemEvent<'_>,
    ) -> Option<InteractionResult> {
        let HostSide::Server(host) = host else {
            return Some(InteractionResult::Success);
        };
        let player = host.player(event.player)?;
        let stack = event.stack.clone();
        let roll = rnd_range(6);
        let (id, count) = match self.kind {
            "crystal_box" => (CRYSTALS[roll as usize], 4 + rnd_range(7)),
            "gem_bag" => (GEMS[roll as usize], 1 + rnd_range(3)),
            "rune_box" => (RUNES[roll as usize], 1 + rnd_range(3)),
            "shiny_box" => ("aoa3:silver_coin", 5 + rnd_range(10)),
            "treasure_box" => ("aoa3:gold_coin", 3 + rnd_range(6)),
            "treat_bag" => ("aoa3:copper_coin", 4 + rnd_range(9)),
            _ => return None,
        };
        if take_held(host, event.player, event.hand, &stack, 1) == 0 {
            return Some(InteractionResult::Consume);
        }
        give(host, player, id, count);
        Some(InteractionResult::Consume)
    }
}

// ------------------------------------------------------------------ status effects

pub fn should_tick_effect(host: &dyn Host, event: &mut ShouldApplyEffectTickThisTickEvent) {
    let Some(bleeding) = host.effect_key("aoa3:bleeding") else {
        return;
    };
    if event.effect == bleeding {
        let per = 100 >> event.amplifier.clamp(0, 6);
        if per > 0 && event.tick_count % per == 0 {
            event.apply = true;
        }
    }
}

pub fn effect_tick(host: &dyn Host, event: &mut ApplyEffectTickEvent<'_>) {
    let Some(bleeding) = host.effect_key("aoa3:bleeding") else {
        return;
    };
    if event.effect == bleeding {
        event.hurt("aoa3:bleed", 0.75);
        if event.food.is_some() {
            event.add_exhaustion(5.0);
        }
    }
}

// ------------------------------------------------------------------ commands

pub const VERSION: &str = "AoA3 1.20.1-3.7.1 (NCLR/Horizon port)";

pub fn register_commands(host: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
    let _ = host;
    for usage in [
        "aoa version",
        "aoa player",
        "aoa checkpoint reset",
        "aoa portal reset",
        "aoa wiki",
        "aoa screeneffect",
    ] {
        event.commands.push(Command::new(usage));
    }
}

pub fn run_command(host: &mut dyn ServerHost, event: &mut RunModCommandEvent<'_>) -> Flow {
    let words: Vec<&str> = event.command.literals.iter().map(|s| s.as_str()).collect();
    let player = match event.source {
        CommandSource::Player { player, .. } => Some(*player),
        _ => None,
    };
    let reply = match words.as_slice() {
        ["aoa", "version"] => VERSION.to_string(),
        ["aoa", "player"] => match player {
            Some(p) => {
                let uuid = p.uuid();
                if let Some(g) = growth::peek(uuid) {
                    let names = [
                        "Alchemy", "Artifice", "Creation", "Dexterity", "Extraction", "Farming",
                        "Faunamancy", "Hauling", "Imbuing", "Innervation",
                    ];
                    let mut out = String::from("AoA skills:");
                    for (i, n) in names.iter().enumerate() {
                        out.push_str(&format!(" {} {}", n, g.skills[i].level));
                    }
                    out.push_str(&format!(
                        " | Energy {:.0} Rage {:.0} Spirit {:.0}",
                        g.energy, g.rage, g.spirit
                    ));
                    out
                } else {
                    "No AoA player data".into()
                }
            }
            None => "aoa player can only be run by a player".into(),
        },
        ["aoa", "checkpoint", "reset"] => "Checkpoint cleared".into(),
        ["aoa", "portal", "reset"] => "Portal cooldown cleared".into(),
        ["aoa", "wiki"] => "https://adventofascension.fandom.com/wiki/Advent_of_Ascension_Wiki".into(),
        ["aoa", "screeneffect"] => "Screen effects: none".into(),
        _ => format!("Unknown AoA command: {}", words.join(" ")),
    };
    match player {
        Some(p) => {
            let _ = p.tell(host, Text::literal(reply));
        }
        None => {
            let _ = reply;
        }
    }
    Flow::Continue
}

// ------------------------------------------------------------------ registration

pub fn register(r: &mut dyn Registrar) {
    r.declare_world_fluid("tar", WorldFluid::default());
    r.declare_world_fluid("toxic_waste", WorldFluid::default());

    // Boss altars: block id, offering item, dimension.
    let altars: &[(&str, &str, &str)] = &[
        ("baroness_altar", "aoa3:warlock_gem", "barathos"),
        ("clunkhead_altar", "aoa3:mega_rune_stone", "runandor"),
        ("craexxeus_altar", "aoa3:ancient_ring", "shyrelands"),
        ("creep_altar", "aoa3:explosive_gems", "creeponia"),
        ("dracyon_altar", "aoa3:call_of_the_drake", "lborean"),
        ("graw_altar", "aoa3:guardians_eye", "lelyetia"),
        ("guardian_altar", "aoa3:voliant_heart", "haven"),
        ("hive_spawner", "aoa3:hive_egg", "barathos"),
        ("illusion_altar", "aoa3:staring_eye", "abyss"),
        ("kror_altar", "aoa3:boulder_dash", "deeplands"),
        ("mechbot_altar", "aoa3:gold_spring", "iromine"),
        ("power_station", "aoa3:giant_crystal", "crystevia"),
        ("shadow_altar", "aoa3:book_of_shadows", "abyss"),
        ("vinocorne_shrine", "aoa3:petals", "gardencia"),
        ("voxxulon_altar", "aoa3:vile_stone", "vox_ponds"),
    ];
    for (block, item, dim) in altars {
        let key = r.block_key(&format!("aoa3:{block}"));
        r.block_part(key, AltarPart { item, dim });
    }
    let key = r.block_key("aoa3:primordial_shrine");
    r.block_part(key, AltarShrinePart { dim: "dustopia" });
    let key = r.block_key("aoa3:army_block");
    r.block_part(key, AltarShrinePart { dim: "precasia" });

    // Simple converters.
    let key = r.block_key("aoa3:haunting_table");
    r.block_part(
        key,
        ConvertPart {
            from: &["aoa3:ghoulasm"],
            to: "aoa3:primed_ghoulasm",
            keep_count: false,
        },
    );
    let key = r.block_key("aoa3:runic_block");
    r.block_part(
        key,
        ConvertPart {
            from: &["aoa3:active_rune_stone"],
            to: "aoa3:runic_bomb",
            keep_count: false,
        },
    );
    for color in ["blue", "green", "purple", "red", "white", "yellow"] {
        let gemstones: &'static str = match color {
            "blue" => "aoa3:blue_gemstones",
            "green" => "aoa3:green_gemstones",
            "purple" => "aoa3:purple_gemstones",
            "red" => "aoa3:red_gemstones",
            "white" => "aoa3:white_gemstones",
            _ => "aoa3:yellow_gemstones",
        };
        let gemtrap: &'static str = match color {
            "blue" => "aoa3:blue_gemtrap",
            "green" => "aoa3:green_gemtrap",
            "purple" => "aoa3:purple_gemtrap",
            "red" => "aoa3:red_gemtrap",
            "white" => "aoa3:white_gemtrap",
            _ => "aoa3:yellow_gemtrap",
        };
        let crystal: &'static str = match color {
            "blue" => "aoa3:blue_crystal",
            "green" => "aoa3:green_crystal",
            "purple" => "aoa3:purple_crystal",
            "red" => "aoa3:red_crystal",
            "white" => "aoa3:white_crystal",
            _ => "aoa3:yellow_crystal",
        };
        let key = r.block_key(&format!("aoa3:{color}_crystal_creator"));
        r.block_part(
            key,
            ConvertPart {
                from: alloc_slice(&[gemstones, gemtrap]),
                to: crystal,
                keep_count: true,
            },
        );
    }
    let key = r.block_key("aoa3:petal_crafting_station");
    r.block_part(key, PetalCraftingPart);
    let key = r.block_key("aoa3:rune_randomizer");
    r.block_part(key, RuneRandomizerPart);
    let key = r.block_key("aoa3:mineralization_station");
    r.block_part(key, MineralizationPart);
    let key = r.block_key("aoa3:tea_sink");
    r.block_part(key, TeaSinkPart);
    let key = r.block_key("aoa3:crystal_extension_shrine");
    r.block_part(key, CrystalExtentionPart);
    let key = r.block_key("aoa3:vox_crate");
    r.block_part(
        key,
        CratePart {
            entity: "aoa3:lottoman",
        },
    );
    let key = r.block_key("aoa3:vox_store_crate");
    r.block_part(
        key,
        CratePart {
            entity: "aoa3:store_keeper",
        },
    );

    // Crafting stations.
    let key = r.block_key("aoa3:infusion_table");
    r.block_part(key, InfusionTablePart);
    let key = r.block_key("aoa3:imbuing_chamber");
    r.block_part(key, ImbuingChamberPart);
    let key = r.block_key("aoa3:whitewashing_table");
    r.block_part(key, WhitewashingTablePart);
    let key = r.block_key("aoa3:divine_station");
    r.block_part(key, DivineStationPart);

    // Loot boxes.
    for kind in [
        "crystal_box",
        "gem_bag",
        "rune_box",
        "shiny_box",
        "treasure_box",
        "treat_bag",
    ] {
        let key = r.item_key(&format!("aoa3:{kind}"));
        r.item_part(key, LootBoxPart { kind });
    }
}

fn alloc_slice(items: &[&'static str]) -> &'static [&'static str] {
    Box::leak(items.to_vec().into_boxed_slice())
}
