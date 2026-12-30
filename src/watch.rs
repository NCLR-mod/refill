//! Pure inventory-watch rules shared by the refill loop and regression tests.
pub(crate) const OFF_HAND_SLOT: u32 = 40;

pub(crate) struct Watch<K> {
    pub(crate) slot: u32,
    pub(crate) item: K,
    pub(crate) held_count: u32,
    pub(crate) total_before: u64,
    pub(crate) dry: u8,
    pub(crate) attempts: u8,
}

impl<K> Watch<K> {
    /// Losing the slot is not enough: the items previously held must also
    /// have left the player's inventory, not merely moved into another slot.
    pub(crate) fn was_consumed(&self, total_now: u64) -> bool {
        self.total_before.saturating_sub(total_now) >= u64::from(self.held_count)
    }
}

pub(crate) struct State<K> {
    pub(crate) watches: Vec<Watch<K>>,
    pub(crate) cooldown: u8,
}

impl<K: Copy + Eq> State<K> {
    pub(crate) const fn new() -> Self {
        Self { watches: Vec::new(), cooldown: 0 }
    }

    pub(crate) fn reset(&mut self) {
        self.watches.clear();
        self.cooldown = 0;
    }

    /// Only live hands can request a refill. A previous hotbar selection must
    /// never request that an item be moved back out of the current selection.
    pub(crate) fn begin_tick(&mut self, selected: u32) {
        self.watches.retain(|w| w.slot == selected || w.slot == OFF_HAND_SLOT);
        self.cooldown = self.cooldown.saturating_sub(1);
    }

    pub(crate) fn observe_held(&mut self, slot: u32, item: K, held_count: u32, total_before: u64) {
        match self.watches.iter_mut().find(|w| w.slot == slot) {
            Some(w) => {
                w.item = item;
                w.held_count = held_count;
                w.total_before = total_before;
                w.dry = 0;
                w.attempts = 0;
            }
            None => self.watches.push(Watch { slot, item, held_count, total_before, dry: 0, attempts: 0 }),
        }
    }
}

/// The offhand may never drain the active main hand. No refill may use its
/// own destination as a source.
pub(crate) fn source_allowed(source: u32, destination: u32, selected: u32) -> bool {
    source != destination && !(destination == OFF_HAND_SLOT && source == selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shulker_cannot_ping_pong_between_old_and_current_hotbar_slots() {
        let mut s = State::new();
        // Both slots once held a shulker box. Slot 1 is later consumed and
        // replenished from slot 0 (the previously selected hotbar slot).
        const SHULKER: u8 = 1;
        s.begin_tick(0);
        s.observe_held(0, SHULKER, 1, 2);
        s.begin_tick(1);
        s.observe_held(1, SHULKER, 1, 2);
        assert!(source_allowed(0, 1, 1));
        // After the swap, slot 0 is empty. Only slot 1 is a live target;
        // there is no old watch to issue a reverse swap.
        s.begin_tick(1);
        s.observe_held(1, SHULKER, 1, 2);
        assert_eq!(s.watches.len(), 1);
        assert_eq!(s.watches[0].slot, 1);
        assert!(!source_allowed(1, 1, 1));

        // Returning to the now-empty old slot does not revive its watch.
        s.begin_tick(0);
        assert!(s.watches.is_empty());
    }

    #[test]
    fn inventory_screen_reset_drops_preexisting_refill_requests() {
        let mut s = State::new();
        s.begin_tick(3);
        s.observe_held(3, 7, 1, 2);
        s.observe_held(OFF_HAND_SLOT, 8, 1, 2);
        s.cooldown = 3;
        // Opening any screen calls reset, then the player may move those items.
        s.reset();
        s.begin_tick(3);
        assert!(s.watches.is_empty());
        assert_eq!(s.cooldown, 0);
    }

    #[test]
    fn active_hand_retains_watch_until_consumption() {
        let mut s = State::new();
        s.begin_tick(4);
        s.observe_held(4, 7, 1, 2);
        s.observe_held(OFF_HAND_SLOT, 8, 1, 2);
        s.begin_tick(4);
        assert_eq!(s.watches.len(), 2);
        assert_eq!(s.watches[0].item, 7);
        s.watches[0].dry = 2;
        s.watches[0].attempts = 1;
        s.observe_held(4, 7, 1, 2);
        assert_eq!(s.watches[0].dry, 0);
        assert_eq!(s.watches[0].attempts, 0);
    }

    #[test]
    fn moving_one_of_two_hotbar_stacks_to_backpack_is_not_consumption() {
        let mut s = State::new();
        s.begin_tick(0);
        s.observe_held(0, 7, 64, 128);
        // Hotbar [64, 64] -> hotbar [0, 64], backpack [64].
        assert!(!s.watches[0].was_consumed(128));
        // Partial transfer, or a server update that only removed part.
        assert!(!s.watches[0].was_consumed(96));
        // A subsequent pickup is not consumption either.
        assert!(!s.watches[0].was_consumed(192));
    }

    #[test]
    fn merged_stack_is_not_consumption_but_last_item_used_is() {
        let mut s = State::new();
        s.observe_held(0, 7, 16, 48);
        assert!(!s.watches[0].was_consumed(48));
        // After normal use, the last remaining item is the new baseline.
        s.observe_held(0, 7, 1, 33);
        assert!(s.watches[0].was_consumed(32));
        assert!(!s.watches[0].was_consumed(33));
    }

    #[test]
    fn depleted_tool_and_offhand_still_refill() {
        let mut s = State::new();
        s.observe_held(0, 7, 1, 2);
        s.observe_held(OFF_HAND_SLOT, 8, 1, 3);
        assert!(s.watches[0].was_consumed(1));
        assert!(s.watches[1].was_consumed(2));
        assert!(!s.watches[0].was_consumed(2));
    }

    #[test]
    fn offhand_does_not_steal_selected_main_hand() {
        assert!(!source_allowed(4, OFF_HAND_SLOT, 4));
        assert!(source_allowed(5, OFF_HAND_SLOT, 4));
        assert!(source_allowed(9, OFF_HAND_SLOT, 4));
        assert!(source_allowed(5, 4, 4));
    }
}
