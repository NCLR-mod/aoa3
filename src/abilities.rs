//! Key-triggered abilities from the 1.20.1 source: Dexterity's DoubleJump and
//! Innervation's InnervationDodge.
//!
//! The client watches key presses in `input_key` and sends the mod's
//! `horizon:mod_action` action through `ClientHost::send_mod_action`
//! ("double_jump" / "dodge:<impulse>"); the server runs it in `player_action`,
//! where the acting player's state is swapped in.
//!
//! The dodge follows the original's split: the client runs
//! `InnervationDodge.shouldSendKeyPress` (strafe impulse from the vanilla key
//! mappings, 5 tick cooldown, Energy pool from the `aoa3:energy` payload, not
//! flying) and predicts the dash on its own motion with
//! `set_local_player_velocity`; the impulse travels in the action string. The
//! server stays authoritative (`spend_energy`, cooldown, velocity through
//! `PlayerRef::set_velocity`), and a double jump takes the player's jump power
//! with the block's jump factor (`getBlockJumpFactor`) like
//! `LivingEntity.getJumpPower`.
use crate::growth::{self, SK_DEXTERITY, SK_INNERVATION};
use mod_api::*;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const MOD_ID: &str = "aoa3";
/// The Controls entry, default V and in-game only, as `AoAKeybinds.ABILITY_ACTION`.
pub const KEY_ABILITY: &str = "ability_action";
const ACTION_DOUBLE_JUMP: &str = "double_jump";
const ACTION_DODGE: &str = "dodge";

/// Ticks a dodge's melee immunity lasts and the next dodge is refused
/// (`InnervationDodge`: `gameTime < activationTime + 5`, and `<=` to send).
const DODGE_WINDOW: u64 = 5;

#[derive(Default, Clone, Copy)]
struct ActionState {
    /// `DoubleJump.canJump == false`: the air jump was spent and the player has
    /// not landed yet.
    air_jump_used: bool,
    /// The jump power the air jump used, for `handlePlayerFall`'s distance cut.
    air_jump_power: f32,
    /// `Growth.tick_n` of the last dodge (`activationTime`), none before any.
    dodge_at: Option<u64>,
}

fn states() -> &'static Mutex<HashMap<u128, ActionState>> {
    static S: OnceLock<Mutex<HashMap<u128, ActionState>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn lock() -> std::sync::MutexGuard<'static, HashMap<u128, ActionState>> {
    states().lock().unwrap_or_else(|e| e.into_inner())
}

/// Client-side copy of the dodge's `activationTime` and a tick counter (the
/// original reads `player.level().getGameTime()`).
#[derive(Default, Clone, Copy)]
struct ClientState {
    tick: u64,
    dodge_at: Option<u64>,
}

static CLIENT: Mutex<ClientState> = Mutex::new(ClientState {
    tick: 0,
    dodge_at: None,
});

fn client() -> std::sync::MutexGuard<'static, ClientState> {
    CLIENT.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn clear() {
    lock().clear();
}

pub fn on_logout(uuid: u128) {
    lock().remove(&uuid);
}

pub fn on_client_tick() {
    let mut c = client();
    c.tick = c.tick.wrapping_add(1);
}

/// Leaving the level drops the client-side cooldown and tick counter.
pub fn on_client_level_unload() {
    *client() = ClientState::default();
}

/// Registers the `ability_action` key on Options > Controls.
pub fn register(r: &mut dyn Registrar) {
    r.register_key_mapping(
        KeyRegistration::new(KEY_ABILITY, "key.keyboard.v")
            .label("key.aoa3.abilityAction")
            .category("key.categories.aoa3")
            .context(KeyConflictContext::InGame),
    );
}

// ---------------------------------------------------------------- client

/// `input_key` (client): a physical key went down while playing with nothing
/// over the world (NeoForge's `InputEvent.Key` press, as `AoAKeybinds.onKeyDown`
/// hears it; repeats are not presses).
pub fn on_input_key(host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
    if event.action != KeyAction::Press || !host.playing() {
        return;
    }
    // InnervationDodge: the mod's own `ability_action` binding. Modifiers are
    // NeoForge's `KeyModifier.isActive`: every modifier the binding holds is
    // down, extra ones are allowed.
    if let Some((key, modifiers)) = host.mod_key(MOD_ID, KEY_ABILITY)
        && event.key == key
        && event.modifiers & modifiers.bits == modifiers.bits
    {
        on_dodge_key(host);
        return;
    }
    // DoubleJump: the vanilla jump key (`key.jump`), pressed in the air.
    if !is_jump_key(host, event)
        || host.local_is_on_ground()
        || host.local_is_flying()
        || host.local_is_fall_flying()
        || host
            .local_chest_armor()
            .is_some_and(|armor| armor.item().id(host).contains("elytra"))
    {
        return;
    }
    let _ = host.send_mod_action(ACTION_DOUBLE_JUMP);
}

/// `InnervationDodge.shouldSendKeyPress`: while strafing sideways with no
/// forward input, off cooldown and not flying, predict the dash on the local
/// player (clamped from the view yaw and the strafe impulse, when Energy
/// covers the cost) and send the key press with the impulse attached.
fn on_dodge_key(host: &mut dyn ClientHost) {
    if host.local_is_flying() {
        return;
    }
    // `player.input.leftImpulse` / `hasForwardImpulse()` read from the vanilla
    // key mappings held right now.
    let left_impulse =
        i32::from(mapping_down(host, "key.left")) - i32::from(mapping_down(host, "key.right"));
    let forward_impulse =
        i32::from(mapping_down(host, "key.forward")) - i32::from(mapping_down(host, "key.back"));
    if left_impulse == 0 || forward_impulse > 0 {
        return;
    }
    let now = client().tick;
    if client().dodge_at.is_some_and(|at| now <= at + DODGE_WINDOW) {
        return;
    }
    // The original's keybind exists only while the ability is unlocked; the
    // server reports a negative cost for a locked ability.
    let cost = crate::sync::client_dodge_cost();
    if cost < 0.0 {
        return;
    }
    if crate::sync::client_energy() >= cost {
        let yaw = host.local_rotation().map(|r| r[0]).unwrap_or(0.0) as f64;
        let v = host
            .local_player()
            .and_then(|p| p.entity().velocity(host))
            .unwrap_or([0.0; 3]);
        let limit = if host.local_is_on_ground() { 2.5 } else { 0.9 };
        let (sin, cos) = yaw.to_radians().sin_cos();
        let vx = (v[0] + cos * left_impulse as f64).clamp(-limit, limit);
        let vz = (v[2] + sin * left_impulse as f64).clamp(-limit, limit);
        host.set_local_player_velocity([vx, v[1], vz]);
        client().dodge_at = Some(now);
    }
    let _ = host.send_mod_action(&format!("{ACTION_DODGE}:{left_impulse}"));
}

/// Whether a vanilla key mapping is held (`KeyMapping.isDown`).
fn mapping_down(host: &dyn ClientHost, name: &str) -> bool {
    matches!(host.mapping(name), Ok(Some(mapping)) if mapping.down)
}

/// Whether `event` is the key `key.jump` is bound to. Vanilla mappings carry
/// no modifiers (`KeyModifier.NONE`).
fn is_jump_key(host: &dyn ClientHost, event: &InputKeyEvent<'_>) -> bool {
    host.all_keybinds()
        .into_iter()
        .find(|b| b.owner.is_empty() && b.id == "key.jump")
        .is_some_and(|b| event.key == b.key.as_str())
}

// ---------------------------------------------------------------- server

/// `player_action` (server): a `horizon:mod_action` the client sent. The hook
/// is owner-scoped, so only this mod's actions arrive.
pub fn on_player_action(host: &mut dyn ServerHost, event: &mut PlayerActionEvent<'_>) {
    if event.module != MOD_ID {
        return;
    }
    if event.action == ACTION_DOUBLE_JUMP {
        double_jump(host, event.player);
    } else if let Some(rest) = event.action.strip_prefix(ACTION_DODGE) {
        // `dodge:<impulse>`: the client's `leftImpulse`, +1 or -1.
        let impulse = rest
            .strip_prefix(':')
            .and_then(|raw| raw.parse::<i32>().ok())
            .filter(|v| *v == 1 || *v == -1);
        if let Some(impulse) = impulse {
            dodge(host, event.player, impulse);
        }
    }
}

/// `Entity.getBlockJumpFactor`: the block at the player's feet, else the block
/// affecting movement half a block below (`getBlockPosBelowThatAffectsMyMovement`).
fn block_jump_factor(host: &dyn ServerHost, entity: EntityRef) -> f32 {
    let Some(pos) = entity.position(host) else {
        return 1.0;
    };
    let Some(level) = entity.level(host) else {
        return 1.0;
    };
    let at = |dy: f64| -> f32 {
        let p = [
            pos[0].floor() as i32,
            (pos[1] + dy).floor() as i32,
            pos[2].floor() as i32,
        ];
        level
            .block_state(host, p)
            .and_then(|state| host.block_states().jump_factor(state))
            .unwrap_or(1.0)
    };
    let feet = at(0.0);
    if feet == 1.0 { at(-0.5000001) } else { feet }
}

/// `DoubleJump.handleKeyInput`: spend Energy, jump from mid-air and earn
/// Dexterity xp; one air jump per landing (creative players ignore the limit).
fn double_jump(host: &mut dyn ServerHost, uuid: u128) {
    let Some(player) = host.player(uuid) else {
        return;
    };
    let entity = player.entity();
    if entity.on_ground(host) == Some(true) {
        return;
    }
    let creative = player.is_creative(host) == Some(true);
    if !creative && air_jump_used(uuid) {
        return;
    }
    let mut g = growth::fetch(host, player, uuid);
    let Some((_, ability, _)) = growth::unlocked(&g, "double_jump").first().copied() else {
        return;
    };
    let cost = ability.f1.max(0.0);
    if !growth::spend_energy(&mut g, creative, cost) {
        // The original's `consume(cost, true)` still drains the pool on a miss.
        growth::commit(host, player, uuid, g);
        return;
    }
    // player.jumpFromGround(): keep the horizontal motion, rise at the
    // player's jump power (LivingEntity.getJumpPower times the block's jump
    // factor, e.g. 0.5 on honey).
    let v = entity.velocity(host).unwrap_or([0.0; 3]);
    let power = growth::jump_power(&g, block_jump_factor(host, entity));
    set_air_jump_used(uuid, power);
    let _ = player.set_velocity(host, [v[0], power as f64, v[2]]);
    // PlayerUtil.giveTimeBasedXpToPlayer(player, Dexterity, 16, false)
    let lv = g.skills[SK_DEXTERITY].level;
    growth::add_xp(&mut g, SK_DEXTERITY, growth::time_xp(lv, 16.0));
    growth::commit(host, player, uuid, g);
}

/// `InnervationDodge.handleKeyInput`: spend Energy for a short dash and a 5
/// tick melee immunity, and earn Innervation xp. The dash direction is the
/// strafe impulse the client sent with the key press.
fn dodge(host: &mut dyn ServerHost, uuid: u128, left_impulse: i32) {
    let Some(player) = host.player(uuid) else {
        return;
    };
    let entity = player.entity();
    let mut g = growth::fetch(host, player, uuid);
    let Some((_, ability, _)) = growth::unlocked(&g, "innervation_dodge").first().copied() else {
        return;
    };
    let now = g.tick_n;
    if lock()
        .get(&uuid)
        .is_some_and(|s| s.dodge_at.is_some_and(|at| now <= at + DODGE_WINDOW))
    {
        return;
    }
    let creative = player.is_creative(host) == Some(true);
    let cost = ability.f1.max(0.0);
    if !growth::spend_energy(&mut g, creative, cost) {
        growth::commit(host, player, uuid, g);
        return;
    }
    // The dash: the original sets the client's motion from the view yaw and
    // the strafe impulse, clamped to 2.5 blocks a tick on the ground and 0.9
    // in the air. Here the server changes the player's velocity instead.
    let limit = if entity.on_ground(host) == Some(true) { 2.5 } else { 0.9 };
    let yaw = entity.rotation(host).map(|r| r[0]).unwrap_or(0.0) as f64;
    let v = entity.velocity(host).unwrap_or([0.0; 3]);
    let (sin, cos) = yaw.to_radians().sin_cos();
    let impulse = left_impulse as f64;
    let vx = (v[0] + cos * impulse).clamp(-limit, limit);
    let vz = (v[2] + sin * impulse).clamp(-limit, limit);
    let _ = player.set_velocity(host, [vx, v[1], vz]);
    lock().entry(uuid).or_default().dodge_at = Some(now);
    // PlayerUtil.giveTimeBasedXpToPlayer(player, Innervation, 20, false)
    let lv = g.skills[SK_INNERVATION].level;
    growth::add_xp(&mut g, SK_INNERVATION, growth::time_xp(lv, 20.0));
    growth::commit(host, player, uuid, g);
}

// ---------------------------------------------------------------- shared with growth hooks

fn air_jump_used(uuid: u128) -> bool {
    lock().get(&uuid).is_some_and(|s| s.air_jump_used)
}

fn set_air_jump_used(uuid: u128, power: f32) {
    let mut map = lock();
    let state = map.entry(uuid).or_default();
    state.air_jump_used = true;
    state.air_jump_power = power;
}

/// `DoubleJump.handlePlayerFall`: the jump power of an air jump spent since the
/// last landing, restoring the jump. Called from `living_fall`.
pub fn take_air_jump(uuid: u128) -> Option<f32> {
    lock().get_mut(&uuid).and_then(|s| {
        if std::mem::replace(&mut s.air_jump_used, false) {
            Some(s.air_jump_power)
        } else {
            None
        }
    })
}

/// Standing on the ground restores the air jump too (covers landings that do
/// not fire `living_fall` and respawns). Called every player tick.
pub fn landed(uuid: u128) {
    if let Some(s) = lock().get_mut(&uuid) {
        s.air_jump_used = false;
    }
}

/// `InnervationDodge.handlePreIncomingAttack`: inside the 5 tick window after
/// a dodge (`gameTime < activationTime + 5`).
pub fn dodge_active(uuid: u128, tick_n: u64) -> bool {
    lock()
        .get(&uuid)
        .is_some_and(|s| s.dodge_at.is_some_and(|at| tick_n < at + DODGE_WINDOW))
}
