//! Makes an attack roll that a reaction adjusted follow the rules of a first roll.
//!
//! On a first roll the `CriticalHit` boosts change the critical result, then a critical success hits
//! and a critical failure misses whatever the total. Once an interrupt adjusts the roll, the engine
//! recomputes the critical from the natural die alone and decides the hit from the total alone. We
//! note what the boosts do on the first roll, file it under the roll's id, and after the recompute
//! apply it again and let the critical decide the hit.

use crate::detour::Detour;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;

/// Works out whether an attack roll hits and crits.
pub const FIRST_ROLL_SITE: &str = "4C 8B DC 55 49 8D 6B B8 48 81 EC 40 01 00 00 48 8B 05 ?? ?? ?? ?? \
    48 33 C4 48 89 45 C8 48 8B 85 88 00 00 00 49 89 5B F0 49 8B D9 49 89 7B E0";
/// Sets up the stored record of a roll and gives it its id.
pub const RECORD_SITE: &str = "48 89 5C 24 18 55 56 57 48 81 EC 70 02 00 00 48 8B 05 ?? ?? ?? ?? \
    48 33 C4 48 89 84 24 60 02 00 00 48 8B F9 C6 01 00 44 88 41 01";
/// Applies an interrupt's adjustments to a roll record.
pub const ADJUST_SITE: &str =
    "40 56 57 41 57 48 83 EC 20 48 8B 01 48 8B FA 48 8B F1 44 8B 38 44 03 7A 04 0F B6 42 2C";

// Offsets in the roll.
const TOTAL: usize = 0x20;
const CRITICAL: usize = 0x2c;
const WAS_CRITICAL: usize = 0xe4;
// Offsets in the record.
const KIND: usize = 0x1;
const DIFFICULTY: usize = 0x118;
const ROLL_ID: usize = 0x120;
/// Offset of the critical result in the roll result the first roll writes.
const RESULT_CRITICAL: usize = 0xc;
const NO_CRITICAL: u8 = 0;
const CRITICAL_SUCCESS: u8 = 1;
const CRITICAL_FAILURE: u8 = 2;
const ATTACK_ROLL: u8 = 2;
/// The second argument slot of the adjust holds whether the roll had hit, as the caller reads it.
const HIT_SLOT: usize = 1;
/// The third argument slot of the adjust holds the record the roll belongs to.
const RECORD_SLOT: usize = 2;
/// The fourth argument slot of the adjust holds flags the caller reads; byte 3 says it is a critical.
const EFFECTS_SLOT: usize = 3;
const EFFECT_CRITICAL: usize = 3;

/// What the boosts turn each critical result of the die into: none, success, failure.
type CritRule = [u8; 3];
const NO_RULE: CritRule = [NO_CRITICAL, CRITICAL_SUCCESS, CRITICAL_FAILURE];

type FirstRoll = unsafe extern "system" fn(
    usize, usize, usize, usize, usize, usize, usize, *mut u8, *mut u8, usize,
) -> usize;
type SetUpRecord = unsafe extern "system" fn(*mut u8, usize, usize) -> usize;
type Adjust = unsafe extern "system" fn(*const *mut u8, *mut u8) -> usize;

static ORIGINAL_FIRST_ROLL: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_RECORD: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_ADJUST: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// What the boosts said on the attack roll whose record is about to be set up.
    static LAST_ATTACK_RULE: Cell<CritRule> = const { Cell::new(NO_RULE) };
}
static RULES_BY_ROLL_ID: Mutex<BTreeMap<[u8; 16], CritRule>> = Mutex::new(BTreeMap::new());

pub static ENABLED: AtomicBool = AtomicBool::new(true);
/// Rolls filed with a rule, adjustments seen, and adjustments we corrected.
pub static FILED: AtomicU32 = AtomicU32::new(0);
pub static ADJUSTED: AtomicU32 = AtomicU32::new(0);
pub static CORRECTED: AtomicU32 = AtomicU32::new(0);
/// One line per roll, for the main loop to log; the hooks must not do file I/O.
pub static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn note(line: String) {
    if let Ok(mut events) = EVENTS.lock() {
        events.push(line);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn first_roll_noting_rule(
    world: usize,
    machine: usize,
    attacker: usize,
    target: usize,
    attacker_position: usize,
    target_position: usize,
    difficulty: usize,
    result: *mut u8,
    success: *mut u8,
    context: usize,
) -> usize {
    let original: FirstRoll = std::mem::transmute(ORIGINAL_FIRST_ROLL.load(Ordering::Acquire));
    let rule = NO_RULE.map(|die_critical| {
        let mut scratch_result = [0u8; 0x40];
        let mut scratch_success = 0u8;
        scratch_result[RESULT_CRITICAL] = die_critical;
        original(
            world, machine, attacker, target, attacker_position, target_position, difficulty,
            scratch_result.as_mut_ptr(), &mut scratch_success, context,
        );
        scratch_result[RESULT_CRITICAL]
    });
    LAST_ATTACK_RULE.set(rule);
    original(
        world, machine, attacker, target, attacker_position, target_position, difficulty, result,
        success, context,
    )
}

unsafe extern "system" fn set_up_record_filing_rule(record: *mut u8, roll: usize, kind: usize) -> usize {
    let original: SetUpRecord = std::mem::transmute(ORIGINAL_RECORD.load(Ordering::Acquire));
    let returned = original(record, roll, kind);
    if kind as u8 == ATTACK_ROLL {
        let id = record.add(ROLL_ID).cast::<[u8; 16]>().read_unaligned();
        let rule = LAST_ATTACK_RULE.replace(NO_RULE);
        note(format!("attack roll {:08x}: rule {rule:?}", u128::from_le_bytes(id) as u32));
        if rule != NO_RULE {
            if let Ok(mut rules) = RULES_BY_ROLL_ID.lock() {
                rules.insert(id, rule);
                FILED.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    returned
}

unsafe extern "system" fn adjust_as_first_roll(changes: *const *mut u8, roll: *mut u8) -> usize {
    let original: Adjust = std::mem::transmute(ORIGINAL_ADJUST.load(Ordering::Acquire));
    let returned = original(changes, roll);
    ADJUSTED.fetch_add(1, Ordering::Relaxed);

    let record = *changes.add(RECORD_SLOT);
    if *record.add(KIND) != ATTACK_ROLL || !ENABLED.load(Ordering::Relaxed) {
        return returned;
    }
    let id = record.add(ROLL_ID).cast::<[u8; 16]>().read_unaligned();
    let rule = RULES_BY_ROLL_ID.lock().ok().and_then(|rules| rules.get(&id).copied()).unwrap_or(NO_RULE);
    let total = roll.add(TOTAL).cast::<i32>().read_unaligned();
    let difficulty = record.add(DIFFICULTY).cast::<i32>().read_unaligned();
    let die_critical = *roll.add(CRITICAL);
    let critical = rule.get(usize::from(die_critical)).copied().unwrap_or(die_critical);
    let reaches_difficulty = total >= difficulty;
    let hits = match critical {
        CRITICAL_SUCCESS => true,
        CRITICAL_FAILURE => false,
        _ => reaches_difficulty,
    };
    note(format!(
        "adjusted attack {:08x}: rule {rule:?}, total {total} against {difficulty}, \
         critical {die_critical} -> {critical}, hits {hits}",
        u128::from_le_bytes(id) as u32,
    ));

    if critical != die_critical {
        let is_critical = u8::from(critical != NO_CRITICAL);
        *roll.add(CRITICAL) = critical;
        *roll.add(WAS_CRITICAL) = is_critical;
        *(*changes.add(EFFECTS_SLOT)).add(EFFECT_CRITICAL) = is_critical;
    }
    if hits != reaches_difficulty {
        // The caller flips the hit when this slot differs from the total reaching the difficulty.
        let had_hit = *changes.add(HIT_SLOT);
        *had_hit = u8::from(*had_hit == 0);
    }
    if critical != die_critical || hits != reaches_difficulty {
        CORRECTED.fetch_add(1, Ordering::Relaxed);
    }
    returned
}

pub struct Hooks {
    detours: [Detour; 3],
}

impl Hooks {
    /// None, with nothing left patched, unless all three functions are found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let sites = [
            (FIRST_ROLL_SITE, first_roll_noting_rule as FirstRoll as usize, &ORIGINAL_FIRST_ROLL),
            (RECORD_SITE, set_up_record_filing_rule as SetUpRecord as usize, &ORIGINAL_RECORD),
            (ADJUST_SITE, adjust_as_first_roll as Adjust as usize, &ORIGINAL_ADJUST),
        ];
        let mut detours = Vec::new();
        for (site, replacement, original) in sites {
            // All three start with 15 bytes of whole instructions.
            match Detour::install(image, length, site, 15, replacement, original) {
                Some(detour) => detours.push(detour),
                None => {
                    detours.iter().for_each(|detour| {
                        detour.remove();
                    });
                    return None;
                }
            }
        }
        detours.try_into().ok().map(|detours| Self { detours })
    }

    pub fn addresses(&self) -> [usize; 3] {
        self.detours.each_ref().map(Detour::address)
    }

    pub fn remove(&self) {
        for detour in &self.detours {
            detour.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use crate::win;

    // Each stand-in is the real start of the function, a small body, and a matching return.

    // Takes the boost flags from the fourth argument (rbx): 1 forces a crit, 2 forbids one and wins,
    // 8 forbids a critical miss.
    const FIRST_ROLL_BODY: &str = "F6 C3 02 74 0C 80 78 0C 01 75 0F C6 40 0C 00 EB 09 F6 C3 01 74 04 \
        C6 40 0C 01 F6 C3 08 74 0A 80 78 0C 02 75 04 C6 40 0C 00 \
        48 8B 5D 38 48 8B 7D 28 48 81 C4 40 01 00 00 5D C3";
    const RECORD_BODY: &str = "48 81 C4 70 02 00 00 5F 5E 5D C3";
    // Stores the byte at record+0x200 as the recomputed critical result, and whether there is one.
    const ADJUST_BODY: &str = "8A 8F 00 02 00 00 88 4F 2C 84 C9 0F 95 C1 88 8F E4 00 00 00 \
        48 8B 46 18 88 48 03 48 89 F8 48 83 C4 20 41 5F 5F 5E C3";
    const RECOMPUTED: usize = 0x200;
    /// The adjust is handed the roll, which sits this far into the record.
    const ROLL_IN_RECORD: usize = 8;

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace()
            .map(|byte| if byte == "??" { 0 } else { u8::from_str_radix(byte, 16).unwrap() })
            .collect()
    }

    struct Game {
        first_roll: usize,
        set_up_record: usize,
        adjust: usize,
    }

    impl Game {
        /// Rolls an attack against a target with these flags and stores it under `id`.
        fn attack(&self, flags: usize, id: u8, record_kind: usize) -> Vec<u8> {
            let mut record = vec![0u8; 0x220];
            record[ROLL_ID] = id;
            let (mut result, mut success) = ([0u8; 0x40], 0u8);
            unsafe {
                let first_roll: FirstRoll = std::mem::transmute(self.first_roll);
                first_roll(0, 0, 0, flags, 0, 0, 0, result.as_mut_ptr(), &mut success, 0);
                let set_up: SetUpRecord = std::mem::transmute(self.set_up_record);
                set_up(record.as_mut_ptr(), 0, record_kind);
            }
            record
        }

        /// As `react_to`, on a roll that had hit.
        fn react(&self, record: &mut [u8], total: i32, critical: u8) -> (u8, u8, u8, bool) {
            self.react_to(true, record, total, critical)
        }

        /// A reaction leaves `total` against a difficulty of 15 on a roll that `had_hit` or not; the
        /// engine recomputes `critical`. Returns the critical fields and whether it hits now.
        fn react_to(&self, had_hit: bool, record: &mut [u8], total: i32, critical: u8) -> (u8, u8, u8, bool) {
            record[DIFFICULTY..DIFFICULTY + 4].copy_from_slice(&15i32.to_le_bytes());
            let record_start = record.as_mut_ptr();
            // As in the engine, the adjust is handed the roll inside the record.
            let roll = &mut record[ROLL_IN_RECORD..];
            roll[TOTAL..TOTAL + 4].copy_from_slice(&total.to_le_bytes());
            roll[RECOMPUTED] = critical;
            let mut adjustments = [0u8; 8];
            let mut effects = [0u8; 8];
            let mut had_hit_slot = u8::from(had_hit);
            let changes = [
                adjustments.as_mut_ptr(),
                std::ptr::addr_of_mut!(had_hit_slot),
                record_start,
                effects.as_mut_ptr(),
            ];
            let adjust: Adjust = unsafe { std::mem::transmute(self.adjust) };
            unsafe { adjust(changes.as_ptr(), roll.as_mut_ptr()) };
            // The engine's caller flips the hit when the old one disagrees with total against difficulty.
            let flipped = (had_hit_slot != 0) != (total >= 15);
            (roll[CRITICAL], roll[WAS_CRITICAL], effects[EFFECT_CRITICAL], had_hit != flipped)
        }
    }

    // One test, because the hooks and their state are process wide.
    #[test]
    fn an_adjusted_attack_follows_the_rules_of_a_first_roll() {
        let mut code = Vec::new();
        for (site, body) in
            [(FIRST_ROLL_SITE, FIRST_ROLL_BODY), (RECORD_SITE, RECORD_BODY), (ADJUST_SITE, ADJUST_BODY)]
        {
            code.extend(bytes(site));
            code.extend(bytes(body));
            code.extend([0xCC; 8]);
        }
        let image = win::executable_copy(&code).unwrap();
        let hooks = unsafe { Hooks::install(image, code.len()) }.expect("hooks");
        let [first_roll, set_up_record, adjust] = hooks.addresses();
        let game = Game { first_roll, set_up_record, adjust };
        let (never_miss, never, forced, neither) = (8, 2, 1, 0);

        let mut immune = game.attack(never, 1, 2);
        assert_eq!(game.react(&mut immune, 25, CRITICAL_SUCCESS), (0, 0, 0, true), "immune");
        assert_eq!(game.react(&mut immune, 14, NO_CRITICAL), (0, 0, 0, false), "immune, now misses");

        let mut paralysed = game.attack(forced, 2, 2);
        assert_eq!(game.react(&mut paralysed, 15, NO_CRITICAL), (1, 1, 1, true), "forced, reaches");
        assert_eq!(game.react(&mut paralysed, 14, NO_CRITICAL), (1, 1, 1, true), "forced, below");

        let mut forced_on_immune = game.attack(forced | never, 5, 2);
        let outcome = game.react(&mut forced_on_immune, 25, CRITICAL_SUCCESS);
        assert_eq!(outcome, (0, 0, 0, true), "immunity beats a forced crit");
        let outcome = game.react(&mut forced_on_immune, 14, NO_CRITICAL);
        assert_eq!(outcome, (0, 0, 0, false), "and the total decides the hit");

        let mut plain = game.attack(neither, 3, 2);
        assert_eq!(game.react(&mut plain, 25, CRITICAL_SUCCESS), (1, 1, 1, true), "no rule, critical");
        assert_eq!(game.react(&mut plain, 14, NO_CRITICAL), (0, 0, 0, false), "no rule, now misses");

        let mut saving_throw = game.attack(never, 4, 1);
        let outcome = game.react(&mut saving_throw, 25, CRITICAL_SUCCESS);
        assert_eq!(outcome, (1, 1, 1, true), "not an attack");
        let outcome = game.react(&mut saving_throw, 25, CRITICAL_FAILURE);
        assert_eq!(outcome, (2, 1, 1, true), "a save with a 1 goes by its total");
        let outcome = game.react_to(false, &mut saving_throw, 14, CRITICAL_SUCCESS);
        assert_eq!(outcome, (1, 1, 1, false), "a save with a 20 goes by its total");

        for had_hit in [false, true] {
            let outcome = game.react_to(had_hit, &mut plain, 14, CRITICAL_SUCCESS);
            assert_eq!(outcome, (1, 1, 1, true), "a 20 under AC hits, had hit: {had_hit}");
            let outcome = game.react_to(had_hit, &mut plain, 25, CRITICAL_SUCCESS);
            assert_eq!(outcome, (1, 1, 1, true), "a 20 over AC hits, had hit: {had_hit}");
            let outcome = game.react_to(had_hit, &mut plain, 25, CRITICAL_FAILURE);
            assert_eq!(outcome, (2, 1, 1, false), "a 1 over AC misses, had hit: {had_hit}");
            let outcome = game.react_to(had_hit, &mut plain, 14, CRITICAL_FAILURE);
            assert_eq!(outcome, (2, 1, 1, false), "a 1 under AC misses, had hit: {had_hit}");
            let outcome = game.react_to(had_hit, &mut plain, 15, NO_CRITICAL);
            assert_eq!(outcome, (0, 0, 0, true), "other dice go by the total, had hit: {had_hit}");
        }

        let outcome = game.react_to(false, &mut immune, 14, CRITICAL_SUCCESS);
        assert_eq!(outcome, (0, 0, 0, false), "a 20 against crit immunity goes by the total");
        let outcome = game.react(&mut paralysed, 25, CRITICAL_FAILURE);
        assert_eq!(outcome, (1, 1, 1, true), "a forced crit beats a 1");

        let mut cannot_fumble = game.attack(never_miss, 6, 2);
        let outcome = game.react(&mut cannot_fumble, 25, CRITICAL_FAILURE);
        assert_eq!(outcome, (0, 0, 0, true), "a 1 goes by the total if critical misses are forbidden");

        ENABLED.store(false, Ordering::Relaxed);
        assert_eq!(game.react(&mut immune, 25, CRITICAL_SUCCESS), (1, 1, 1, true), "switched off");
        ENABLED.store(true, Ordering::Relaxed);

        hooks.remove();
        assert_eq!(unsafe { std::slice::from_raw_parts(image, code.len()) }, code);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_functions_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        for (site, rva) in [
            (FIRST_ROLL_SITE, Rva { dx11: 0x1067dc0, vulkan: 0x1068e30 }),
            (RECORD_SITE, Rva { dx11: 0xf16750, vulkan: 0xf177c0 }),
            (ADJUST_SITE, Rva { dx11: 0x37b4ac0, vulkan: 0x37b49f0 }),
        ] {
            assert_eq!(game.only_match(site), game.offset(rva), "{site}");
        }
    }
}
