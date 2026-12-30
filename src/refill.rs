//! Auto refill, client side: when the stack in a hand runs out, the next one
//! from the backpack takes its place.
//!
//! The server half is gone on purpose. A server never runs another server's
//! mods, so a refill that only worked through `ServerHost` was silent on every
//! server that did not carry this pack. What is left is what a player's own
//! hands could do anyway: read the local inventory, and exchange two slots with
//! vanilla's own number-key click (`MenuClick::Swap`), which every server
//! already accepts. Nothing is written behind the game's back; a server that
//! disagrees corrects as it always does, and the next tick looks again.
//!
//! Detection has to live with a client's view of the world:
//!
//! - Every client tick the selected hotbar slot and the offhand are looked at.
//!   While one holds something, its item is remembered.
//! - When a remembered slot is seen empty and its item count has dropped across
//!   the inventory, that hand ran out (the last block
//!   placed, the tool worn through, the last apple eaten) and a matching stack
//!   comes out of the backpack (9 to 35) first, then out of the rest of the
//!   hotbar. The stack the hand had is what is looked for; a slot the player
//!   filled themselves is left alone.
//! - Two ticks of emptiness pass before any click. The server's own "the item
//!   is gone" still has to arrive, and swapping ahead of it would move a tool
//!   that is about to break rather than an empty slot.
//! - Only the clicked slot is written, by the click itself: the backpack slot
//!   is emptied and the hand filled in one legal vanilla gesture, the same one
//!   a player's number key makes.
//!
//! Creative and spectator players are left alone: their stacks never run out.

use std::sync::Mutex;
use crate::watch::{State, OFF_HAND_SLOT, source_allowed};

use mod_api::{ClientHost, GameMode, Identifier, ItemKey, ItemStack, MenuClick, MenuRef, MenuSlotKind, SwapWith};

/// The 27 storage slots a refill prefers.
const FIRST_SLOT: u32 = 9;
const LAST_SLOT: u32 = 35;

/// The rest of the hotbar: only looked at when the backpack has nothing left
/// of the item.
const HOTBAR_FIRST: u32 = 0;
const HOTBAR_LAST: u32 = 8;

/// Vanilla `InventoryMenu` slot numbers, for a menu the client layout cannot be
/// asked about (no screen open): hotbar 0..8 sit at 36..44, the offhand at 45,
/// and the player's own 9..35 at the very same numbers.
const MENU_HOTBAR_FIRST: usize = 36;
const MENU_OFF_HAND: usize = 45;

/// How many ticks a hand must read empty before a click goes out.
const DRY_TICKS: u8 = 2;

/// Ticks between two refill clicks.
const COOLDOWN_TICKS: u8 = 3;

/// How many times one slot may be tried before it is given up on: a server
/// that keeps refusing (a state id out of step) must not be clicked at forever.
const MAX_ATTEMPTS: u8 = 3;

/// 不死图腾的物品 id。0.3.0 起：副手空着而背包（或快捷栏）里有图腾时，
/// 不等手上的东西用完，直接先把图腾换到副手。副手里放了别的物品（盾牌、火把等）
/// 就不去动它，只有副手真的空着才补。
const TOTEM_ID: &str = "minecraft:totem_of_undying";

static STATE: Mutex<State<ItemKey>> = Mutex::new(State::new());

/// Lock the table, reading through a poisoned lock rather than panicking on
/// every later call: one hook panic must not break the mod for the session.
fn lock() -> std::sync::MutexGuard<'static, State<ItemKey>> {
    STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The local player's inventory as this tick sees it: every player slot the
/// menu carries, the filled ones with their menu index to click and the empty
/// ones known by their absence from `entries`.
struct Slots {
    /// The player's inventory number, the menu slot it sits at, and what it
    /// holds.
    entries: Vec<(u32, usize, ItemStack)>,
    /// Every player slot the menu declares, filled or not.
    known: Vec<u32>,
}

impl Slots {
    fn held(&self, slot: u32) -> Option<&ItemStack> {
        self.entries
            .iter()
            .find(|(number, _, _)| *number == slot)
            .map(|(_, _, stack)| stack)
    }

    /// A partial menu cannot distinguish a transfer from consumption.
    fn complete(&self) -> bool {
        (0..36).all(|slot| self.holds_known(slot)) && self.holds_known(OFF_HAND_SLOT)
    }

    fn total(&self, item: ItemKey) -> u64 {
        self.entries.iter()
            .filter(|(number, _, stack)| (*number <= LAST_SLOT || *number == OFF_HAND_SLOT) && stack.item() == item)
            .map(|(_, _, stack)| u64::from(stack.count()))
            .sum()
    }

    fn holds_known(&self, slot: u32) -> bool {
        self.known.contains(&slot)
    }
}

/// Read the player's own 36 slots and the offhand off the live menu. The client
/// layout answers with each player slot's role, which is what maps the player's
/// numbers onto menu positions for whatever menu is open; with no screen open
/// the inventory menu carries no layout (it has no menu type), and vanilla's
/// fixed numbers stand in.
fn read(host: &mut dyn ClientHost, menu: MenuRef) -> Option<Slots> {
    let mut slots = Slots {
        entries: Vec::new(),
        known: Vec::new(),
    };
    if let Some(kinds) = menu.slot_kinds(host) {
        let mut declared_player_slot = false;
        for (index, kind) in kinds.iter().enumerate() {
            let MenuSlotKind::Player(number) = kind else {
                continue;
            };
            declared_player_slot = true;
            if let Some(value) = menu.slot(host, index) {
                slots.known.push(*number);
                if let Some(stack) = value { slots.entries.push((*number, index, stack)); }
            }
        }
        if declared_player_slot { return Some(slots); }
    }
    // No usable layout: only vanilla's inventory menu is worth reading, and a
    // menu that cannot even answer for its hotbar is not one.
    menu.slot(host, MENU_HOTBAR_FIRST)?;
    for number in 0..36u32 {
        let index = if number < 9 {
            MENU_HOTBAR_FIRST + number as usize
        } else {
            number as usize
        };
        if let Some(value) = menu.slot(host, index) {
            slots.known.push(number);
            if let Some(stack) = value { slots.entries.push((number, index, stack)); }
        }
    }
    if let Some(value) = menu.slot(host, MENU_OFF_HAND) {
        slots.known.push(OFF_HAND_SLOT);
        if let Some(stack) = value { slots.entries.push((OFF_HAND_SLOT, MENU_OFF_HAND, stack)); }
    }
    Some(slots)
}

/// The best replacement for `probe` among the stacks numbered `from` to `to`,
/// the destination slot aside: the fullest stack, and between equally full ones
/// the tool with the most durability left (tools hold one, so that ranking is
/// what picks them). None when none of them is the same item.
fn search(
    slots: &Slots,
    probe: &ItemStack,
    destination: u32,
    selected: u32,
    from: u32,
    to: u32,
) -> Option<(usize, u32)> {
    let mut best: Option<((u32, u32), (usize, u32))> = None;
    for (number, index, stack) in &slots.entries {
        if !source_allowed(*number, destination, selected) || !(from..=to).contains(number) || !stack.same_item(probe) {
            continue;
        }
        let rank = (stack.count(), u32::MAX - stack.damage());
        if best.as_ref().is_none_or(|(top, _)| rank > *top) {
            best = Some((rank, (*index, *number)));
        }
    }
    best.map(|(_, pick)| pick)
}

/// The backpack first, the rest of the hotbar only if it has nothing.
fn find(slots: &Slots, probe: &ItemStack, destination: u32, selected: u32) -> Option<(usize, u32)> {
    search(slots, probe, destination, selected, FIRST_SLOT, LAST_SLOT)
        .or_else(|| search(slots, probe, destination, selected, HOTBAR_FIRST, HOTBAR_LAST))
}

/// 找一格能换到副手的不死图腾：先背包存储格，再快捷栏；玩家当前选中的主手格
/// 不拿（不然会把手上正拿着的东西换走）。找不到返回 None。
fn totem_slot(host: &dyn ClientHost, slots: &Slots, selected: u32) -> Option<usize> {
    let ident = Identifier::parse(TOTEM_ID).ok()?;
    let key = host.item_key(&ident)?;
    let probe = ItemStack::of(key);
    search(slots, &probe, OFF_HAND_SLOT, selected, FIRST_SLOT, LAST_SLOT)
        .or_else(|| search(slots, &probe, OFF_HAND_SLOT, selected, HOTBAR_FIRST, HOTBAR_LAST))
        .map(|(index, _)| index)
}

/// One client tick: note what the hands hold, and refill a hand that ran dry.
pub fn tick(host: &mut dyn ClientHost) {
    // Do not interfere with drag/drop, chest transfers or number-key swaps.
    // Reset instead of pausing old watches: a slot emptied in a GUI was manual.
    if !host.playing() {
        lock().reset();
        return;
    }
    let Some(player) = host.local_player() else {
        lock().reset();
        return;
    };
    // Creative and spectator stacks never run out, and the creative inventory
    // screen refuses clicks anyway.
    if matches!(
        player.game_mode(host),
        Some(GameMode::Creative) | Some(GameMode::Spectator)
    ) {
        lock().reset();
        return;
    }
    let Some(selected) = player.selected_slot(host) else {
        lock().reset();
        return;
    };
    let selected = selected as u32;
    if selected > HOTBAR_LAST {
        lock().reset();
        return;
    }
    // With no screen open, the local player inventory is the only active menu.
    let Some(menu) = player.container_menu(host) else {
        lock().reset();
        return;
    };
    let Some(slots) = read(host, menu) else {
        lock().reset();
        return;
    };

    if !slots.complete() {
        lock().reset();
        return;
    }

    let mut guard = lock();
    let state = &mut *guard;
    // Forget every historical hotbar selection before any refill is planned.
    state.begin_tick(selected);
    for slot in [selected, OFF_HAND_SLOT] {
        if let Some(stack) = slots.held(slot) {
            state.observe_held(slot, stack.item(), stack.count(), slots.total(stack.item()));
        }
    }

    let mut plan: Option<Vec<MenuClick>> = None;
    let mut finished: Vec<u32> = Vec::new();
    for watch in state.watches.iter_mut() {
        if plan.is_some() {
            break;
        }
        // The slot is no longer part of this menu's player slots (menu changed):
        // stop watching it. A watch is only dropped for that, for giving up after
        // MAX_ATTEMPTS failed clicks, or for having nothing left to refill.
        if !slots.holds_known(watch.slot) {
            finished.push(watch.slot);
            continue;
        }
        // Something sits there: the hand never emptied, the player put a stack
        // there himself, or the last click's prediction landed. Either way the
        // slot is not dry any more — keep watching it for the NEXT time it runs
        // out (0.3.1: 以前这里把监听直接删掉了，等手上那摞用完时已经没有记录，
        // 所以永远不补货).
        if slots.held(watch.slot).is_some() {
            continue; // Already observed, including the new count and total.
        }
        watch.dry = watch.dry.saturating_add(1);
        if watch.dry < DRY_TICKS {
            continue;
        }
        // Wait for both sides of a possible slot transfer to arrive, then
        // cancel conserved-count moves rather than pulling the stack back.
        // Recheck on retries, too, in case the server corrects its inventory.
        if !watch.was_consumed(slots.total(watch.item)) {
            finished.push(watch.slot);
            continue;
        }
        if state.cooldown > 0 {
            continue;
        }
        let probe = ItemStack::of(watch.item);
        let Some((index, _)) = find(&slots, &probe, watch.slot, selected) else {
            // Nothing to put in its place: forget, so a stack looted later is
            // not quietly put into a hand the player may have filled himself.
            finished.push(watch.slot);
            continue;
        };
        let with = if watch.slot == OFF_HAND_SLOT {
            SwapWith::Offhand
        } else {
            SwapWith::Hotbar(watch.slot as u8)
        };
        plan = Some(vec![MenuClick::Swap { slot: index, with }]);
        watch.dry = 0;
        watch.attempts += 1;
        if watch.attempts >= MAX_ATTEMPTS {
            finished.push(watch.slot);
        }
        state.cooldown = COOLDOWN_TICKS;
        break;
    }
    // 自动补不死图腾：副手空着时，直接从背包存储格（其次快捷栏）换一个图腾进来。
    // 副手有别的物品时不动；玩家选中的主手格也不会被抽走。排在普通补货之后：
    // 手上刚用完的那一份先补上，图腾下一 tick 再换，不会因为图腾点击被拒而卡住补货。
    if plan.is_none()
        && state.cooldown == 0
        && slots.holds_known(OFF_HAND_SLOT)
        && slots.held(OFF_HAND_SLOT).is_none()
        && let Some(index) = totem_slot(host, &slots, selected)
    {
        plan = Some(vec![MenuClick::Swap {
            slot: index,
            with: SwapWith::Offhand,
        }]);
        state.cooldown = COOLDOWN_TICKS;
    }
    for slot in finished {
        state.watches.retain(|watch| watch.slot != slot);
    }
    drop(guard);

    if let Some(clicks) = plan {
        // True means submitted, not accepted: the server has the last word, and
        // its correction shows up on the next tick as the same empty slot.
        let _ = menu.click(host, &clicks);
    }
}
