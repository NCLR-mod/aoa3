//! Advent of Ascension 3 for Horizon, behaviour side.
//!
//! The content (blocks, items, entity types, models, textures, biomes) comes
//! from the carried files generated from the 1.20.1 Forge source and official
//! 3.7.1 resource jar. This crate adds all 21 playable dimensions with their
//! sky and terrain settings, realmstone-activated portals on the Carved Rune of
//! Power, and portal travel between the Overworld and each dimension.
mod abilities;
mod ai;
mod content;
mod growth;
mod growth_gen;
mod recipes_gen;
mod sync;
mod trades;
mod trades_gen;
mod weapons;
mod weapons_gen;

use mod_api::{self, *};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const OVERWORLD: &str = "minecraft:overworld";
const PORTAL_DELAY: u32 = 40;
const PORTAL_COOLDOWN: i64 = 100;
const LANDING_Y: f64 = 128.0;

/// All 21 Advent of Ascension dimensions (the 1.20.1 source defines 21; the
/// official data pack ships terrain data for 10 of them, the other 11 use
/// generated themed biomes registered by this port).
const DIMENSIONS: &[&str] = &[
    "abyss",
    "barathos",
    "candyland",
    "celeve",
    "creeponia",
    "crystevia",
    "deeplands",
    "dustopia",
    "gardencia",
    "greckon",
    "haven",
    "iromine",
    "lborean",
    "lelyetia",
    "lunalus",
    "mysterium",
    "nowhere",
    "precasia",
    "runandor",
    "shyrelands",
    "vox_ponds",
];

struct PortalState {
    portal: String,
    last_tick: i64,
    ticks: u32,
}

static PORTAL_TICKS: OnceLock<Mutex<HashMap<u128, PortalState>>> = OnceLock::new();
static COOLDOWNS: OnceLock<Mutex<HashMap<u128, i64>>> = OnceLock::new();
static LANDING_PORTAL: OnceLock<Mutex<HashMap<u128, String>>> = OnceLock::new();

fn portal_ticks() -> &'static Mutex<HashMap<u128, PortalState>> {
    PORTAL_TICKS.get_or_init(Default::default)
}
fn cooldowns() -> &'static Mutex<HashMap<u128, i64>> {
    COOLDOWNS.get_or_init(Default::default)
}
fn landing_portal() -> &'static Mutex<HashMap<u128, String>> {
    LANDING_PORTAL.get_or_init(Default::default)
}

fn id_part(state: &str) -> &str {
    state.split('[').next().unwrap_or(state)
}

fn portal_dimension(block_id: &str) -> Option<&'static str> {
    let name = block_id.strip_prefix("aoa3:")?;
    let dim = name.strip_suffix("_portal")?;
    DIMENSIONS.iter().copied().find(|d| *d == dim)
}

fn is_clear(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> bool {
    let Some(state) = level.block_state(host, pos) else {
        return false;
    };
    let Some(name) = host.block_state_string(state) else {
        return false;
    };
    let id = id_part(&name);
    matches!(id, "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
        || host.block_states().replaceable(state) == Some(true)
}

fn send_bar(host: &mut dyn ServerHost, player: PlayerRef, text: &str) {
    let _ = player.action_bar(host, Text::literal(text));
}

#[derive(Default)]
pub struct Mod;

struct CarvedRuneOfPower;

#[mod_api::horizon_part]
impl BlockPart for CarvedRuneOfPower {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let stack = click.stack?;
        let item_id = stack.item().id(host);
        let dim = item_id
            .strip_prefix("aoa3:")
            .and_then(|name| name.strip_suffix("_realmstone"))?;
        let player = host.player(click.player)?;
        let entity = player.entity();
        let level = entity.level(host)?;

        if !DIMENSIONS.contains(&dim) {
            return None;
        }
        let portal_state = match host.block_state_id(&format!("aoa3:{dim}_portal")) {
            Some(s) => s,
            None => return Some(InteractionResult::Consume),
        };
        let [x, y, z] = click.pos;
        let flags = BlockUpdateFlags::CLIENTS | BlockUpdateFlags::NEIGHBORS;
        // Try a portal plane along the X axis first, then along Z.
        for (ax, az) in [(1, 0), (0, 1)] {
            let mut cells = Vec::with_capacity(12);
            for dx in -1..=1 {
                for dy in 1..=4 {
                    cells.push([x + ax * dx, y + dy, z + az * dx]);
                }
            }
            if cells.iter().all(|p| is_clear(host, level, *p)) {
                let mut placed = Vec::new();
                for &cell in &cells {
                    if level.set_block(host, cell, portal_state, flags).is_err() {
                        break;
                    }
                    placed.push(cell);
                }
                if placed.len() == cells.len() {
                    send_bar(host, player, &format!("The {} portal awakens...", dim));
                    return Some(InteractionResult::Consume);
                }
                let air = host.block_state_id("minecraft:air");
                if let Some(air) = air {
                    for cell in placed {
                        let _ = level.set_block(host, cell, air, flags);
                    }
                }
                break;
            }
        }
        send_bar(host, player, "The portal frame is blocked");
        Some(InteractionResult::Consume)
    }
}

fn tick_portal(host: &mut dyn ServerHost, player: PlayerRef) {
    let uuid = player.uuid();
    let entity = player.entity();
    let Some(level) = entity.level(host) else {
        return;
    };
    let Some(pos) = entity.position(host) else {
        return;
    };
    let Some(dim) = level.dimension().id(host) else {
        return;
    };
    let [x, y, z] = [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32];
    let mut found = None;
    for dy in [0, 1] {
        if let Some(state) = level.block_state(host, [x, y + dy, z])
            && let Some(name) = host.block_state_string(state)
            && let Some(d) = portal_dimension(id_part(&name))
        {
            found = Some(d.to_owned());
            break;
        }
    }
    let Some(portal_dim) = found else {
        portal_ticks()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&uuid);
        return;
    };
    let Some(now) = level.game_time(host) else {
        return;
    };
    {
        let cds = cooldowns().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(until) = cds.get(&uuid) {
            if now < *until {
                return;
            }
        }
    }
    let ticks = {
        let mut map = portal_ticks().lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(uuid).or_insert_with(|| PortalState {
            portal: portal_dim.clone(),
            last_tick: now,
            ticks: 0,
        });
        if entry.portal != portal_dim || now - entry.last_tick > 10 {
            entry.portal = portal_dim.clone();
            entry.ticks = 0;
        }
        entry.last_tick = now;
        entry.ticks += 1;
        entry.ticks
    };
    if ticks < PORTAL_DELAY {
        return;
    }
    let (to, portal_on_arrival) = if dim == OVERWORLD {
        (format!("aoa3:{portal_dim}"), format!("aoa3:{portal_dim}_portal"))
    } else {
        (OVERWORLD.to_owned(), format!("aoa3:{portal_dim}_portal"))
    };
    let at = [x as f64 + 0.5, LANDING_Y, z as f64 + 0.5];
    landing_portal()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(uuid, portal_on_arrival);
    if entity.teleport_to_level(host, &to, at, None) {
        cooldowns()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(uuid, now + PORTAL_COOLDOWN);
    } else {
        landing_portal()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&uuid);
    }
    portal_ticks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&uuid);
}

/// Build a small stone landing pad with a portal in the new dimension so the
/// player never falls out of the world and can return through the portal.
fn build_landing(host: &mut dyn ServerHost, player: PlayerRef) {
    let uuid = player.uuid();
    let portal = landing_portal()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&uuid);
    let Some(portal_id) = portal else {
        return;
    };
    let entity = player.entity();
    let Some(level) = entity.level(host) else {
        return;
    };
    let Some(pos) = entity.position(host) else {
        return;
    };
    let (Some(stone), Some(portal), Some(air)) = (
        host.block_state_id("minecraft:stone"),
        host.block_state_id(&portal_id),
        host.block_state_id("minecraft:air"),
    ) else {
        return;
    };
    let flags = BlockUpdateFlags::CLIENTS | BlockUpdateFlags::NEIGHBORS;
    let x = pos[0].floor() as i32;
    let y = LANDING_Y as i32;
    let z = pos[2].floor() as i32;
    for dx in -2..=2 {
        for dz in -2..=2 {
            let _ = level.set_block(host, [x + dx, y - 1, z + dz], stone, flags);
        }
    }
    for dx in -2..=2 {
        for dz in -2..=2 {
            for dy in 0..=4 {
                let _ = level.set_block(host, [x + dx, y + dy, z + dz], air, flags);
            }
        }
    }
    for dx in -1..=1 {
        for dy in 0..=3 {
            let _ = level.set_block(host, [x + dx, y + dy, z], portal, flags);
        }
    }
    let _ = entity.teleport_to(host, [x as f64 + 0.5, y as f64, z as f64 + 0.5], None);
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
        let rune = r.block_key("aoa3:carved_rune_of_power");
        r.block_part(rune, CarvedRuneOfPower);
        for dim in DIMENSIONS {
            let settings = dimension_settings(dim);
            r.register_dimension(dim, settings);
        }
        abilities::register(r);
        sync::register(r);
        ai::register(r);
        weapons::register(r);
        content::register(r);
    }

    fn register_commands(&self, host: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        content::register_commands(host, event);
    }

    fn run_mod_command(&self, host: &mut dyn ServerHost, event: &mut RunModCommandEvent<'_>) -> Flow {
        content::run_command(host, event)
    }

    fn should_apply_effect_tick_this_tick(&self, host: &dyn Host, event: &mut ShouldApplyEffectTickThisTickEvent) {
        content::should_tick_effect(host, event);
    }

    fn apply_effect_tick(&self, host: &dyn Host, event: &mut ApplyEffectTickEvent<'_>) {
        content::effect_tick(host, event);
    }

    fn hears_projectile_impacts(&self, _host: &dyn Host, event: &mut HearsProjectileImpactsEvent) {
        event.hears = true;
    }

    fn projectile_impact(
        &self,
        host: &mut dyn ServerHost,
        event: &mut ProjectileImpactEvent<'_>,
    ) -> Flow {
        weapons::on_impact(host, event)
    }

    fn wasm_mob_goal(
        &self,
        host: &dyn Host,
        event: &mut WasmMobGoalEvent<'_>,
    ) -> Option<WasmGoalAnswer> {
        ai::on_wasm_goal(host, event)
    }

    fn entity_tick_listened(&self, _host: &mut dyn ServerHost, event: &mut EntityTickListenedEvent) {
        event.listened = true;
    }

    fn entity_tick_pre(
        &self,
        host: &mut dyn ServerHost,
        event: &mut EntityTickPreEvent<'_>,
    ) -> Flow {
        if let Some(entity) = host.entity(event.entity) {
            ai::on_entity_pre(host, entity, event.kind);
        }
        Flow::Continue
    }

    fn entity_tick_post(&self, host: &mut dyn ServerHost, event: &mut EntityTickPostEvent<'_>) {
        if let Some(entity) = host.entity(event.entity) {
            ai::on_entity_tick(host, entity, event.kind);
        }
    }

    fn player_tick_post(&self, host: HostSide<'_>, event: &mut PlayerTickPostEvent) {
        if let HostSide::Server(host) = host {
            tick_portal(host, event.player);
            growth::on_tick(host, event.player);
        }
    }

    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        abilities::on_input_key(host, event);
    }

    fn client_tick_post(&self, _host: &mut dyn ClientHost, _event: &mut ClientTickPostEvent) {
        abilities::on_client_tick();
    }

    fn client_level_unload(&self, _host: &mut dyn ClientHost, _event: &mut ClientLevelUnloadEvent<'_>) {
        abilities::on_client_level_unload();
        sync::clear_client();
    }

    fn player_action(&self, host: &mut dyn ServerHost, event: &mut PlayerActionEvent<'_>) {
        abilities::on_player_action(host, event);
    }

    fn living_entity_use_item_stop(
        &self,
        host: HostSide<'_>,
        event: &mut LivingEntityUseItemStopEvent<'_>,
    ) -> Flow {
        match host {
            HostSide::Server(host) => growth::on_use_item_stop(host, event),
            HostSide::Client(_) => Flow::Continue,
        }
    }

    fn entity_shoot_bow(&self, _host: &mut dyn ServerHost, event: &mut EntityShootBowEvent<'_>) {
        growth::on_shoot_bow(event);
    }

    fn living_damage_pre(
        &self,
        _level: &mut dyn LevelRandomHost,
        event: &mut LivingDamagePreEvent<'_>,
    ) {
        growth::on_damage_pre(event);
    }

    fn living_fall(&self, _context: &dyn LoopContext, event: &mut LivingFallEvent<'_>) -> Flow {
        growth::on_fall(event);
        Flow::Continue
    }

    fn living_jump(&self, _context: &dyn LoopContext, event: &mut LivingJumpEvent<'_>) {
        growth::on_jump(event);
    }

    fn living_jump_power(&self, _context: &dyn LoopContext, event: &mut LivingJumpPowerEvent<'_>) {
        growth::on_jump_power(event);
    }

    fn loot_drops(&self, host: &mut dyn ServerHost, event: &mut LootDropsEvent<'_>) {
        growth::on_loot_drops(host, event);
    }

    fn item_smelted(&self, host: &mut dyn ServerHost, event: &mut ItemSmeltedEvent<'_>) {
        growth::on_item_smelted(host, event);
    }

    fn player_fish(&self, host: &mut dyn ServerHost, event: &mut PlayerFishEvent<'_>) -> Flow {
        growth::on_player_fish(host, event)
    }

    fn item_fished(&self, host: &mut dyn ServerHost, event: &mut ItemFishedEvent<'_>) -> Flow {
        growth::on_item_fished(host, event)
    }

    fn living_death(&self, host: &mut dyn ServerHost, event: &mut LivingDeathEvent<'_>) -> Flow {
        growth::on_living_death(host, event)
    }

    fn player_logged_out(&self, _host: &mut dyn ServerHost, event: &mut PlayerLoggedOutEvent<'_>) {
        abilities::on_logout(event.player);
        sync::on_logout(event.player);
        growth::on_logout(event);
    }

    fn item_crafted(&self, host: &mut dyn ServerHost, event: &mut ItemCraftedEvent<'_>) {
        growth::on_item_crafted(host, event);
    }

    fn player_brewed_potion(&self, host: &mut dyn ServerHost, event: &mut PlayerBrewedPotionEvent<'_>) {
        growth::on_brewed_potion(host, event);
    }

    fn player_enchant_item(&self, host: &mut dyn ServerHost, event: &mut PlayerEnchantItemEvent<'_>) {
        growth::on_enchant_item(host, event);
    }

    fn entity_interact(&self, host: HostSide<'_>, event: &mut EntityInteractEvent<'_>) -> Option<InteractionResult> {
        if let HostSide::Server(host) = host {
            trades::on_interact(host, event.entity, event.kind);
        }
        None
    }

    fn player_break_speed(&self, host: HostSide<'_>, event: &mut PlayerBreakSpeedEvent) -> Flow {
        match host {
            HostSide::Server(host) => growth::on_break_speed(host, event),
            HostSide::Client(_) => Flow::Continue,
        }
    }

    fn player_changed_dimension(
        &self,
        host: &mut dyn ServerHost,
        event: &mut PlayerChangedDimensionEvent<'_>,
    ) {
        if let Some(player) = host.player(event.player) {
            build_landing(host, player);
        }
    }

    fn server_stopped(&self, _host: &mut dyn ServerHost, _event: &mut ServerStoppedEvent) {
        ai::on_server_stopped();
        weapons::clear_shots();
        growth::clear();
        abilities::clear();
        sync::clear();
        portal_ticks().lock().unwrap_or_else(|e| e.into_inner()).clear();
        cooldowns().lock().unwrap_or_else(|e| e.into_inner()).clear();
        landing_portal().lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

fn dimension_settings(dim: &str) -> DimensionSettings {
    let mut s = DimensionSettings {
        min_y: -64,
        height: 384,
        logical_height: 384,
        has_skylight: true,
        generator: "minecraft:noise".to_owned(),
        noise_settings: "minecraft:overworld".to_owned(),
        biome: format!("aoa3:{dim}"),
        biome_source: BiomeSourceKind::Fixed,
        coordinate_scale: 1.0,
        ..DimensionSettings::default()
    };
    let (sky, fog, ambient, fixed_time, ceiling) = match dim {
        "abyss" => ("#05051a", "#03030f", 0.05, true, false),
        "barathos" => ("#5a1c0f", "#3a0d08", 0.1, false, false),
        "candyland" => ("#ff9acb", "#ffd0e8", 0.05, false, false),
        "celeve" => ("#7a5cc4", "#e0b8f0", 0.05, false, false),
        "creeponia" => ("#6a6f2a", "#9aa84a", 0.05, false, false),
        "crystevia" => ("#1f5f66", "#0f3b42", 0.05, true, false),
        "deeplands" => ("#0b0b0b", "#120808", 0.05, true, true),
        "dustopia" => ("#3a2f1a", "#5c4a28", 0.1, false, false),
        "gardencia" => ("#7acb4a", "#d0f0a0", 0.02, false, false),
        "greckon" => ("#2a2a4a", "#3a3a6a", 0.12, true, false),
        "haven" => ("#bfe8ff", "#e8f8ff", 0.0, false, false),
        "iromine" => ("#6a6a7a", "#8a8a9a", 0.05, false, false),
        "lborean" => ("#2b6fb5", "#9fd4f0", 0.02, false, false),
        "lelyetia" => ("#4a5220", "#8a9a4a", 0.05, false, false),
        "lunalus" => ("#0a0a1a", "#1a1a2a", 0.15, true, false),
        "mysterium" => ("#2a1a4a", "#4a2a7a", 0.08, true, false),
        "nowhere" => ("#1a0a1f", "#0a0510", 0.2, true, false),
        "precasia" => ("#4b7ab5", "#b5d4e8", 0.02, false, false),
        "runandor" => ("#4ad0d0", "#a0f0f0", 0.03, false, false),
        "shyrelands" => ("#e8d8a0", "#fff0c0", 0.02, false, false),
        "vox_ponds" => ("#3a5a3a", "#5a7a4a", 0.06, false, false),
        _ => ("#4b7ab5", "#b5d4e8", 0.02, false, false),
    };
    s.sky_color = Some(sky.to_owned());
    s.fog_color = Some(fog.to_owned());
    s.sky_light_color = Some("#c8c8ff".to_owned());
    s.ambient_light_color = Some(fog.to_owned());
    s.ambient_light = ambient;
    if fixed_time {
        s.has_fixed_time = true;
        s.day_cycle = "nether".to_owned();
    }
    if ceiling {
        s.has_ceiling = true;
        s.has_skylight = false;
        s.noise_settings = "minecraft:nether".to_owned();
        s.skybox = "none".to_owned();
        s.day_cycle = "nether".to_owned();
        s.has_fixed_time = true;
    }
    s
}