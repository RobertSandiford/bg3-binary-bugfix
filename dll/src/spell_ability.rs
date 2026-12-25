//! Picks the spellcasting stat used by items and scrolls.
//!
//! The game takes the stat of the last class in the character's list that has one. We take the stat
//! with the highest modifier among all the classes, counting a class without one as Intelligence.

use crate::detour::Detour;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

/// `eoc::spell::GetSpellCastingAbility`.
pub const PICK_SITE: &str = "40 53 57 41 54 41 55 41 57 48 83 EC 20 48 8B 1A 45 32 FF 4D 8B E0 \
    4C 8B E9 48 85 DB 0F 84 ?? ?? ?? ?? 48 63 42 0C";
const PICK_STOLEN: usize = 16;

// Offsets in the stats component.
const MODIFIERS: usize = 0x20;
// The classes component is an array of (class id, subclass id, level).
const COUNT: usize = 0xc;
const CLASS_STRIDE: usize = 0x28;
const SUBCLASS: usize = 0x10;
/// The description lookup is the sixth entry of the class descriptions' vtable.
const LOOK_UP: usize = 5;
/// Offset of the spellcasting stat in a class description.
const CLASS_ABILITY: usize = 0x85;
/// Abilities are numbered 0 for none, then Str, Dex, Con, Int, Wis, Cha.
const ABILITY_COUNT: u8 = 7;
const INTELLIGENCE: u8 = 4;

type Pick = unsafe extern "system" fn(*const u8, *const u8, *const u8) -> u32;

static ORIGINAL_PICK: AtomicUsize = AtomicUsize::new(0);
pub static ENABLED: AtomicBool = AtomicBool::new(true);
/// One line per distinct outcome, for the main loop to log; the hook must not do file I/O.
pub static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static SEEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

unsafe extern "system" fn pick_highest_class_stat(
    stats: *const u8,
    classes: *const u8,
    descriptions: *const u8,
) -> u32 {
    let original: Pick = std::mem::transmute(ORIGINAL_PICK.load(Ordering::Acquire));
    let games_pick = original(stats, classes, descriptions);
    if !ENABLED.load(Ordering::Relaxed) {
        return games_pick;
    }
    let modifier = |ability: u8| stats.add(MODIFIERS + usize::from(ability) * 4).cast::<i32>().read();
    let highest = class_abilities(classes, descriptions)
        // A tie goes to a stat a class really has, then to the later class.
        .max_by_key(|&(ability, stand_in)| (modifier(ability), !stand_in));
    match highest {
        Some((ability, _)) => {
            report(games_pick as u8, ability, std::array::from_fn(|i| modifier(i as u8)));
            u32::from(ability)
        }
        None => games_pick,
    }
}

/// The stat of each class the character has, and whether it is Intelligence standing in for none.
unsafe fn class_abilities<'a>(
    classes: *const u8,
    descriptions: *const u8,
) -> impl Iterator<Item = (u8, bool)> + 'a {
    let entries = classes.cast::<*const u8>().read();
    let count = if entries.is_null() { 0 } else { classes.add(COUNT).cast::<u32>().read() };
    (0..count as usize).filter_map(move |index| unsafe {
        let entry = entries.add(index * CLASS_STRIDE);
        let class = described_ability(descriptions, entry);
        let subclass = described_ability(descriptions, entry.add(SUBCLASS));
        if class.is_none() && subclass.is_none() {
            return None; // a class from a mod that is no longer loaded
        }
        let real = subclass.filter(is_ability).or(class.filter(is_ability));
        Some(real.map_or((INTELLIGENCE, true), |ability| (ability, false)))
    })
}

pub fn is_ability(ability: &u8) -> bool {
    (1..ABILITY_COUNT).contains(ability)
}

/// None when the id is null or names no class.
unsafe fn described_ability(descriptions: *const u8, id: *const u8) -> Option<u8> {
    if id.cast::<[u64; 2]>().read_unaligned() == [0, 0] {
        return None;
    }
    let vtable = descriptions.cast::<*const usize>().read();
    let look_up: unsafe extern "system" fn(*const u8, *const u8) -> *const u8 =
        std::mem::transmute(vtable.add(LOOK_UP).read());
    let description = look_up(descriptions, id);
    (!description.is_null()).then(|| description.add(CLASS_ABILITY).read())
}

fn report(games_pick: u8, picked: u8, modifiers: [i32; ABILITY_COUNT as usize]) {
    log_once(format!(
        "spellcasting stat: {} (game {}), modifiers Str..Cha {:?}",
        ability_name(picked),
        ability_name(games_pick),
        &modifiers[1..],
    ));
}

pub fn ability_name(ability: u8) -> &'static str {
    ["none", "Str", "Dex", "Con", "Int", "Wis", "Cha"].get(usize::from(ability)).unwrap_or(&"?")
}

/// Queues a line for the main loop to log, unless it was logged before.
pub fn log_once(line: String) {
    let Ok(mut seen) = SEEN.lock() else { return };
    if seen.insert(line.clone()) {
        if let Ok(mut events) = EVENTS.lock() {
            events.push(line);
        }
    }
}

pub struct Hook {
    detour: Detour,
}

impl Hook {
    /// None, with nothing patched, unless the function is found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let replacement = pick_highest_class_stat as Pick as usize;
        Detour::install(image, length, PICK_SITE, PICK_STOLEN, replacement, &ORIGINAL_PICK)
            .map(|detour| Self { detour })
    }

    pub fn address(&self) -> usize {
        self.detour.address()
    }

    pub fn remove(&self) {
        self.detour.remove();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use crate::win;

    // The stand-in returns the stat stored on the character, as the game does with no classes.
    const PICK_BODY: &str = "41 8A 85 88 00 00 00 48 83 C4 20 41 5F 41 5D 41 5C 5F 5B C3";

    const STORED_ABILITY: usize = 0x88;
    const NONE: u8 = 0;
    const INT: u8 = 4;
    const WIS: u8 = 5;
    const CHA: u8 = 6;
    /// Class numbers double as the index of their description; `NO_SUBCLASS` is a null id.
    const NO_SUBCLASS: u8 = 0;
    const FIGHTER: u8 = 1;
    const SORCERER: u8 = 2;
    const CLERIC: u8 = 3;
    const ELDRITCH_KNIGHT: u8 = 4;
    const CHAMPION: u8 = 5;
    const CHARISMA_FIGHTER: u8 = 6;
    const WIZARD: u8 = 7;
    const UNKNOWN: u8 = 8;
    const DESCRIBED: [u8; 8] = [NONE, NONE, CHA, WIS, INT, NONE, CHA, INT];

    #[repr(C)]
    struct Descriptions {
        vtable: *const [usize; 6],
        described: Vec<[u8; 0x90]>,
    }

    unsafe extern "system" fn look_up(this: *const Descriptions, id: *const u8) -> *const u8 {
        (&(*this).described).get(*id as usize).map_or(std::ptr::null(), |one| one.as_ptr())
    }

    /// The stat picked for a character with these (class, subclass) pairs.
    fn pick(function: usize, modifiers: [i32; 7], stored: u8, taken: &[(u8, u8)]) -> u8 {
        let mut stats = [0u8; 0xa0];
        for (ability, modifier) in modifiers.iter().enumerate() {
            let at = MODIFIERS + ability * 4;
            stats[at..at + 4].copy_from_slice(&modifier.to_le_bytes());
        }
        stats[STORED_ABILITY] = stored;

        let mut entries = vec![[0u8; CLASS_STRIDE]; taken.len()];
        for (entry, &(class, subclass)) in entries.iter_mut().zip(taken) {
            entry[0] = class;
            entry[SUBCLASS] = subclass;
        }
        let mut classes = [0u8; 0x10];
        classes[..8].copy_from_slice(&(entries.as_ptr() as u64).to_le_bytes());
        classes[COUNT..COUNT + 4].copy_from_slice(&(entries.len() as u32).to_le_bytes());

        let mut vtable = [0usize; 6];
        vtable[LOOK_UP] = look_up as unsafe extern "system" fn(_, _) -> _ as usize;
        let described = DESCRIBED.map(|ability| {
            let mut one = [0u8; 0x90];
            one[CLASS_ABILITY] = ability;
            one
        });
        let descriptions = Descriptions { vtable: &vtable, described: described.to_vec() };

        let function: Pick = unsafe { std::mem::transmute(function) };
        let descriptions = std::ptr::addr_of!(descriptions).cast();
        unsafe { function(stats.as_ptr(), classes.as_ptr(), descriptions) as u8 }
    }

    // One test, because the hook and its switch are process wide.
    #[test]
    fn items_cast_with_the_highest_class_stat() {
        let mut code = Vec::new();
        for text in [PICK_SITE, PICK_BODY] {
            code.extend(text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap_or(0)));
        }
        let image = win::executable_copy(&code).unwrap();
        let hook = unsafe { Hook::install(image, code.len()) }.expect("hook");
        let at = hook.address();
        //                      -, STR, DEX, CON, INT, WIS, CHA
        let smart = [0, 0, 0, 0, 3, 1, 2];
        let charming = [0, 0, 0, 0, 1, 2, 3];
        let even = [0, 0, 0, 0, 2, 2, 2];

        let sorcerer_then_cleric = [(SORCERER, NO_SUBCLASS), (CLERIC, NO_SUBCLASS)];
        assert_eq!(pick(at, charming, NONE, &sorcerer_then_cleric), CHA, "earlier class is higher");
        assert_eq!(pick(at, smart, NONE, &sorcerer_then_cleric), CHA, "Int is not one of theirs");

        let fighter_sorcerer = [(FIGHTER, NO_SUBCLASS), (SORCERER, NO_SUBCLASS)];
        assert_eq!(pick(at, smart, NONE, &fighter_sorcerer), INT, "no stat counts as Int");
        assert_eq!(pick(at, charming, NONE, &fighter_sorcerer), CHA);

        let champion_cleric = [(FIGHTER, CHAMPION), (CLERIC, NO_SUBCLASS)];
        assert_eq!(pick(at, smart, NONE, &champion_cleric), INT, "subclass without a stat");
        let knight_cleric = [(FIGHTER, ELDRITCH_KNIGHT), (CLERIC, NO_SUBCLASS)];
        assert_eq!(pick(at, smart, NONE, &knight_cleric), INT, "subclass stat");
        let charisma_fighter = [(FIGHTER, CHARISMA_FIGHTER)];
        assert_eq!(pick(at, smart, NONE, &charisma_fighter), CHA, "subclass stat replaces the assumed Int");
        let charisma_wizard = [(WIZARD, CHARISMA_FIGHTER)];
        assert_eq!(pick(at, smart, NONE, &charisma_wizard), CHA, "subclass stat replaces its class's Int");

        let sorcerer_fighter = [(SORCERER, NO_SUBCLASS), (FIGHTER, NO_SUBCLASS)];
        assert_eq!(pick(at, even, NONE, &sorcerer_fighter), CHA, "a real stat wins a tie");
        assert_eq!(pick(at, even, NONE, &sorcerer_then_cleric), WIS, "else the later class");

        assert_eq!(pick(at, smart, WIS, &[]), WIS, "no classes");
        assert_eq!(pick(at, smart, WIS, &[(UNKNOWN, NO_SUBCLASS)]), WIS, "a class that is gone");

        ENABLED.store(false, Ordering::Relaxed);
        assert_eq!(pick(at, smart, WIS, &fighter_sorcerer), WIS, "switched off: the game's answer");
        ENABLED.store(true, Ordering::Relaxed);

        hook.remove();
        assert_eq!(unsafe { std::slice::from_raw_parts(image, code.len()) }, code);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_pick_function_in_the_game_exe_is_the_one_we_read() {
        let game = GameExe::open();
        assert_eq!(game.only_match(PICK_SITE), game.offset(Rva { dx11: 0xfd78f0, vulkan: 0xfd8960 }));
    }
}
