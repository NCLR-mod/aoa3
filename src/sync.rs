//! Server -> client resource snapshot for client-side ability prediction.
//!
//! The original keeps Energy on the client through AoA's own data manager
//! (`ClientPlayerDataManager.get().getResource(ENERGY).hasAmount(cost)`), so
//! `InnervationDodge.shouldSendKeyPress` can predict the dash and its 5 tick
//! cooldown locally. The engine exposes no client read of another player's
//! attachments, so the server pushes the acting player's Energy and the
//! unlocked dodge's Energy cost over a typed clientbound payload (`aoa3:energy`)
//! whenever either changes; the client handler caches it for the ability keys.
use crate::growth::{self, Growth};
use mod_api::*;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// `aoa3:energy`: the server's Energy snapshot for the receiving client.
#[derive(Clone, Copy, Debug, PartialEq, PayloadCodec)]
pub struct ResourcePacket {
    /// `AoAResource.ENERGY` current value.
    pub energy: f32,
    /// Energy cost of the unlocked `innervation_dodge` row, or a negative value
    /// when the ability is locked (the original's keybind only exists for an
    /// unlocked ability instance).
    pub dodge_cost: f32,
}

/// The send token handed out by the registration (valid for this load only).
static TX: Mutex<Option<ToClient<ResourcePacket>>> = Mutex::new(None);

/// What the server last sent each player: uuid -> (energy, dodge_cost).
fn sent() -> &'static Mutex<HashMap<u128, (f32, f32)>> {
    static S: OnceLock<Mutex<HashMap<u128, (f32, f32)>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// The client's copy of the last received snapshot: (energy, dodge_cost).
static CLIENT: Mutex<(f32, f32)> = Mutex::new((0.0, -1.0));

/// Declares the `aoa3:energy` play payload and its client handler.
pub fn register(r: &mut dyn Registrar) {
    let token = r
        .payload_handlers()
        .registrar("1")
        .play_to_client_typed::<ResourcePacket>(
            PayloadId("aoa3:energy".into()),
            |value, _ctx| {
                *CLIENT.lock().unwrap_or_else(|e| e.into_inner()) = (value.energy, value.dodge_cost);
                Ok(())
            },
        );
    *TX.lock().unwrap_or_else(|e| e.into_inner()) = Some(token);
}

/// Called from `growth::on_tick` (server): send the snapshot when Energy or the
/// dodge cost changed since the last packet.
pub fn on_server_tick(host: &mut dyn ServerHost, player: PlayerRef, uuid: u128, g: &Growth) {
    let dodge_cost = growth::unlocked(g, "innervation_dodge")
        .first()
        .map(|(_, a, _)| a.f1.max(0.0))
        .unwrap_or(-1.0);
    let value = (g.energy, dodge_cost);
    let mut map = sent().lock().unwrap_or_else(|e| e.into_inner());
    if map
        .get(&uuid)
        .is_some_and(|prev| (prev.0 - value.0).abs() < 0.01 && prev.1 == value.1)
    {
        return;
    }
    let token = TX.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(token) = token else {
        return;
    };
    let packet = ResourcePacket {
        energy: value.0,
        dodge_cost: value.1,
    };
    if token.send(host, player, &packet).is_ok() {
        map.insert(uuid, value);
    }
}

/// The client's last received Energy value (0 before the first packet).
pub fn client_energy() -> f32 {
    CLIENT.lock().unwrap_or_else(|e| e.into_inner()).0
}

/// The unlocked dodge's Energy cost on the client, or a negative value when
/// the ability is not unlocked.
pub fn client_dodge_cost() -> f32 {
    CLIENT.lock().unwrap_or_else(|e| e.into_inner()).1
}

/// Drops the client's cached snapshot (on level unload).
pub fn clear_client() {
    *CLIENT.lock().unwrap_or_else(|e| e.into_inner()) = (0.0, -1.0);
}

pub fn on_logout(uuid: u128) {
    sent().lock().unwrap_or_else(|e| e.into_inner()).remove(&uuid);
}

pub fn clear() {
    sent().lock().unwrap_or_else(|e| e.into_inner()).clear();
}
