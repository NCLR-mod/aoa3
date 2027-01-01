//! NPC trade offers: fills a villager-template NPC's merchant offers from the
//! original AoA3 trade tables the first time a player opens the NPC.
use crate::trades_gen::TRADES;
use mod_api::*;

/// Called from the `entity_interact` hook before the trade screen opens.
pub fn on_interact(host: &mut dyn ServerHost, entity: i32, kind: &str) {
    let Some(npc) = kind.strip_prefix("aoa3:") else {
        return;
    };
    if !TRADES.iter().any(|t| t.npc == npc) {
        return;
    }
    let Some(eref) = host.entity(entity.max(0) as u32) else {
        return;
    };
    let Some(merchant) = host.merchant(eref) else {
        return;
    };
    if merchant.offers(host).map(|v| !v.is_empty()).unwrap_or(false) {
        return;
    }
    for t in TRADES.iter().filter(|t| t.npc == npc) {
        let Some(give) = mod_api::__private::item_key(t.give).and_then(|k| ItemStack::new(k, t.give_n.max(1) as u32)) else {
            continue;
        };
        let Some(cost_a) = mod_api::__private::item_key(t.cost1).and_then(|k| ItemStack::new(k, t.cost1_n.max(1) as u32)) else {
            continue;
        };
        let cost_b = if t.cost2.is_empty() {
            None
        } else {
            mod_api::__private::item_key(t.cost2)
                .and_then(|k| ItemStack::new(k, t.cost2_n.max(1) as u32))
                .map(ItemCost::new)
        };
        let offer = MerchantOffer::new(ItemCost::new(cost_a), cost_b, give, t.stock.max(1), t.xp, 0.0);
        let _ = merchant.add_offer(host, offer);
    }
}
