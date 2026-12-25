//! Thrown Finesse weapons roll to hit with Dexterity when it is higher than Strength.
//!
//! A throw rolls as a ranged unarmed attack, so the game takes the ability from the character's
//! UnarmedRangedAttackAbility and never looks at the thrown weapon. We note what is
//! thrown when the roll is built, and answer with Dexterity if the game picked Strength and the
//! weapon allows it. Any other pick is left alone.

use crate::detour::{call_target, only_match, Detour};
use crate::save_dc_log::is_entity;
use crate::spell_ability::{ability_name, log_once};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Builds the roll of an unarmed attack.
const BUILD_ROLL_SITE: &str = "4C 89 44 24 18 48 89 54 24 10 48 89 4C 24 08 55 53 56 57 41 54 41 55 41 56 41 57 \
    48 8D AC 24 88 FE FF FF 48 81 EC 78 02 00 00 4D 8B E1 C7 44 24 74 00 00 00 00";
const BUILD_ROLL_STOLEN: usize = 15;
/// Its call to the function that picks the ability of an unarmed attack.
const PICK_ABILITY_CALL: usize = 0x68;
const PICK_ABILITY_START: [u8; 15] =
    [0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x74, 0x24, 0x10, 0x57, 0x48, 0x83, 0xEC, 0x20];
/// Picks the ability of a weapon attack. We only need two functions that it calls.
const WEAPON_ABILITY_SITE: &str = "48 89 5C 24 08 48 89 6C 24 10 48 89 74 24 18 57 48 83 EC 20 \
    48 8B 7A 30 41 0F B6 F0 48 8B C2 48 8B D9 40 B5 01";
const GET_WEAPON_CALL: usize = 0x3a;
const GET_STATS_CALL: usize = 0x71;

// Offsets in the condition context, the hit data, the weapon component and the stats component.
const HIT: usize = 0x68;
const THROWN_OBJECT: usize = 0x40;
const WEAPON_PROPERTIES: usize = 0x30;
const ABILITY_SCORES: usize = 0x4;

const FINESSE: u32 = 0x4;
const STRENGTH: u8 = 1;
const DEXTERITY: u8 = 2;
const NO_ENTITY: u64 = 0xffc0_0000_0000_0000;

type BuildRoll = unsafe extern "system" fn(
    usize, usize, usize, usize, usize, usize, usize, usize, u8, usize, *const u8, usize, usize,
) -> usize;
type PickAbility = unsafe extern "system" fn(*const Attacker, u8) -> u8;
type GetComponent = unsafe extern "system" fn(usize, u64) -> *const u8;

/// The start of the game's view of the attacking character.
#[repr(C)]
struct Attacker {
    handle: u64,
    world: usize,
}

static ORIGINAL_BUILD_ROLL: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_PICK_ABILITY: AtomicUsize = AtomicUsize::new(0);
static GET_WEAPON: AtomicUsize = AtomicUsize::new(0);
static GET_STATS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// What is thrown in the roll being built, until its ability is picked.
    static THROWN: Cell<u64> = const { Cell::new(NO_ENTITY) };
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn build_roll_noting_throw(
    roll: usize,
    roll_context: usize,
    advantage_context: usize,
    world_view: usize,
    attacker: usize,
    target: usize,
    attacker_position: usize,
    target_position: usize,
    is_ranged: u8,
    a10: usize,
    context: *const u8,
    a12: usize,
    a13: usize,
) -> usize {
    let original: BuildRoll = std::mem::transmute(ORIGINAL_BUILD_ROLL.load(Ordering::Acquire));
    THROWN.set(if is_ranged != 0 { thrown_object(context) } else { NO_ENTITY });
    let returned = original(
        roll, roll_context, advantage_context, world_view, attacker, target, attacker_position,
        target_position, is_ranged, a10, context, a12, a13,
    );
    THROWN.set(NO_ENTITY);
    returned
}

unsafe fn thrown_object(context: *const u8) -> u64 {
    let hit = context.add(HIT).cast::<*const u8>().read();
    if hit.is_null() { NO_ENTITY } else { hit.add(THROWN_OBJECT).cast::<u64>().read() }
}

unsafe extern "system" fn pick_ability_of_throw(attacker: *const Attacker, is_ranged: u8) -> u8 {
    let original: PickAbility = std::mem::transmute(ORIGINAL_PICK_ABILITY.load(Ordering::Acquire));
    let games_pick = original(attacker, is_ranged);
    let thrown = THROWN.replace(NO_ENTITY);
    if games_pick != STRENGTH || !prefers_dexterity(&*attacker, thrown) {
        return games_pick;
    }
    log_once(format!("thrown Finesse weapon: {} (game {})", ability_name(DEXTERITY), ability_name(games_pick)));
    DEXTERITY
}

/// Whether the thrown object has Finesse and the attacker's Dexterity is higher than their Strength.
unsafe fn prefers_dexterity(attacker: &Attacker, thrown: u64) -> bool {
    if !is_entity(thrown) {
        return false;
    }
    let get_weapon: GetComponent = std::mem::transmute(GET_WEAPON.load(Ordering::Acquire));
    let weapon = get_weapon(attacker.world, thrown);
    if weapon.is_null() || weapon.add(WEAPON_PROPERTIES).cast::<u32>().read() & FINESSE == 0 {
        return false;
    }
    let get_stats: GetComponent = std::mem::transmute(GET_STATS.load(Ordering::Acquire));
    let stats = get_stats(attacker.world, attacker.handle);
    if stats.is_null() {
        return false;
    }
    let score = |ability: u8| stats.add(ABILITY_SCORES + usize::from(ability) * 4).cast::<i32>().read();
    score(DEXTERITY) > score(STRENGTH)
}

pub struct Hooks {
    detours: [Detour; 2],
}

impl Hooks {
    /// None, with nothing patched, unless every function is found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let haystack = std::slice::from_raw_parts(image, length);
        let build_roll = image.add(only_match(haystack, BUILD_ROLL_SITE)?);
        let pick_ability = call_target(build_roll.add(PICK_ABILITY_CALL))? as *mut u8;
        if pick_ability.cast::<[u8; PICK_ABILITY_START.len()]>().read() != PICK_ABILITY_START {
            return None;
        }
        let weapon_ability = image.add(only_match(haystack, WEAPON_ABILITY_SITE)?);
        GET_WEAPON.store(call_target(weapon_ability.add(GET_WEAPON_CALL))?, Ordering::Release);
        GET_STATS.store(call_target(weapon_ability.add(GET_STATS_CALL))?, Ordering::Release);

        let replacement = pick_ability_of_throw as PickAbility as usize;
        let pick_ability =
            Detour::install_at(pick_ability, PICK_ABILITY_START.len(), replacement, &ORIGINAL_PICK_ABILITY)?;
        let replacement = build_roll_noting_throw as BuildRoll as usize;
        match Detour::install_at(build_roll, BUILD_ROLL_STOLEN, replacement, &ORIGINAL_BUILD_ROLL) {
            Some(build_roll) => Some(Self { detours: [build_roll, pick_ability] }),
            None => {
                pick_ability.remove();
                None
            }
        }
    }

    pub fn addresses(&self) -> [usize; 2] {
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

    const WORLD: usize = 0x1000;
    const HERO: u64 = 0x11;
    const DAGGER: u64 = 0x21;
    const JAVELIN: u64 = 0x22;
    const CHAIR: u64 = 0x23;
    const THROWN_PROPERTY: u32 = 0x100;
    const CONSTITUTION: u8 = 3;
    const NO_ABILITY: u8 = 0;

    /// The attacker, followed by what the stand-in for the game's pick answers.
    #[repr(C)]
    struct TestAttacker {
        attacker: Attacker,
        games_pick: u8,
    }

    static STATS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

    unsafe extern "system" fn get_weapon(world: usize, handle: u64) -> *const u8 {
        static DAGGER_DATA: [u32; 16] = [FINESSE | THROWN_PROPERTY; 16];
        static JAVELIN_DATA: [u32; 16] = [THROWN_PROPERTY; 16];
        assert_eq!(world, WORLD);
        match handle {
            DAGGER => DAGGER_DATA.as_ptr().cast(),
            JAVELIN => JAVELIN_DATA.as_ptr().cast(),
            CHAIR => std::ptr::null(),
            _ => panic!("looked up {handle:x} as a weapon"),
        }
    }

    unsafe extern "system" fn get_stats(world: usize, handle: u64) -> *const u8 {
        assert_eq!((world, handle), (WORLD, HERO));
        static SCORES: [[AtomicUsize; 4]; 1] = [[const { AtomicUsize::new(0) }; 4]];
        let data = SCORES[0].as_ptr().cast_mut().cast::<i32>();
        data.add(2).write(STATS[0].load(Ordering::Relaxed) as i32);
        data.add(3).write(STATS[1].load(Ordering::Relaxed) as i32);
        data.cast()
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap()).collect()
    }

    fn jump_to(function: GetComponent) -> Vec<u8> {
        [&[0x48, 0xB8][..], &(function as usize as u64).to_le_bytes(), &[0xFF, 0xE0]].concat()
    }

    fn write_call(code: &mut [u8], at: usize, target: usize) {
        code[at] = 0xE8;
        code[at + 1..at + 5].copy_from_slice(&(target as i32 - (at as i32 + 5)).to_le_bytes());
    }

    /// The real starts and calls of the game's functions, with small bodies.
    fn stand_in() -> Vec<u8> {
        let build_roll = 0;
        let pick_ability = 0x100;
        let weapon_ability = 0x180;
        let weapon = 0x240;
        let stats = 0x260;
        let mut code = vec![0x90; 0x280];
        let mut put = |at: usize, part: &[u8]| code[at..at + part.len()].copy_from_slice(part);

        // Hands the first and ninth argument to the pick, and writes the answer where the last one points.
        put(build_roll, &bytes(BUILD_ROLL_SITE));
        put(build_roll + 0x35, &bytes("48 8B 8D C0 01 00 00 0F B6 95 00 02 00 00"));
        put(
            build_roll + PICK_ABILITY_CALL + 5,
            &bytes(
                "4C 8B 85 20 02 00 00 41 88 00 48 81 C4 78 02 00 00 \
                 41 5F 41 5E 41 5D 41 5C 5F 5E 5B 5D C3",
            ),
        );
        // Answers with the attacker's games_pick.
        put(pick_ability, &PICK_ABILITY_START);
        put(
            pick_ability + PICK_ABILITY_START.len(),
            &bytes("0F B6 41 10 48 8B 5C 24 30 48 8B 74 24 38 48 83 C4 20 5F C3"),
        );
        put(weapon_ability, &bytes(WEAPON_ABILITY_SITE));
        put(weapon, &jump_to(get_weapon));
        put(stats, &jump_to(get_stats));
        write_call(&mut code, build_roll + PICK_ABILITY_CALL, pick_ability);
        write_call(&mut code, weapon_ability + GET_WEAPON_CALL, weapon);
        write_call(&mut code, weapon_ability + GET_STATS_CALL, stats);
        code
    }

    unsafe fn rolled_ability(build_roll: *mut u8, games_pick: u8, thrown: u64, is_ranged: bool) -> u8 {
        let attacker = TestAttacker { attacker: Attacker { handle: HERO, world: WORLD }, games_pick };
        let mut hit = [0u64; 0x20];
        hit[THROWN_OBJECT / 8] = thrown;
        let mut context = [0usize; 0x20];
        context[HIT / 8] = hit.as_ptr() as usize;
        let mut answer = 0xFFu8;
        let build_roll: BuildRoll = std::mem::transmute(build_roll);
        build_roll(
            &attacker as *const _ as usize, 0, 0, 0, 0, 0, 0, 0, u8::from(is_ranged), 0,
            context.as_ptr().cast(), 0, &mut answer as *mut u8 as usize,
        );
        answer
    }

    #[test]
    fn a_thrown_finesse_weapon_uses_dexterity_only_in_place_of_a_lower_strength() {
        let code = stand_in();
        unsafe {
            let image = win::executable_copy(&code).unwrap();
            let hooks = Hooks::install(image, code.len()).expect("sites");
            let throw = |games_pick, thrown, strength: usize, dexterity: usize, is_ranged| {
                STATS[0].store(strength, Ordering::Relaxed);
                STATS[1].store(dexterity, Ordering::Relaxed);
                rolled_ability(image, games_pick, thrown, is_ranged)
            };
            for (name, games_pick, thrown, strength, dexterity, expected) in [
                ("dagger, higher Dexterity", STRENGTH, DAGGER, 10, 16, DEXTERITY),
                ("dagger, higher Strength", STRENGTH, DAGGER, 16, 10, STRENGTH),
                ("dagger, equal", STRENGTH, DAGGER, 14, 14, STRENGTH),
                ("javelin", STRENGTH, JAVELIN, 10, 16, STRENGTH),
                ("chair", STRENGTH, CHAIR, 10, 16, STRENGTH),
                ("nothing thrown", STRENGTH, NO_ENTITY, 10, 16, STRENGTH),
                ("Dexterity creature, dagger, higher Strength", DEXTERITY, DAGGER, 16, 10, DEXTERITY),
                ("Dexterity creature, javelin", DEXTERITY, JAVELIN, 16, 10, DEXTERITY),
                ("another ability", CONSTITUTION, DAGGER, 10, 16, CONSTITUTION),
                ("no ability", NO_ABILITY, DAGGER, 10, 16, NO_ABILITY),
            ] {
                assert_eq!(throw(games_pick, thrown, strength, dexterity, true), expected, "{name}");
            }
            assert_eq!(throw(STRENGTH, DAGGER, 10, 16, false), STRENGTH, "melee unarmed attack");

            // The pick is also used for unarmed damage, outside any roll.
            let pick: PickAbility = std::mem::transmute(hooks.addresses()[1]);
            let hero = TestAttacker { attacker: Attacker { handle: HERO, world: WORLD }, games_pick: STRENGTH };
            assert_eq!(pick(&hero.attacker, 1), STRENGTH, "outside a roll");

            hooks.remove();
            assert_eq!(throw(STRENGTH, DAGGER, 10, 16, true), STRENGTH, "without the hooks");
        }
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_sites_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        let build_roll = Rva { dx11: 0x106e6d0, vulkan: 0x106f740 };
        let weapon_ability = Rva { dx11: 0x1062440, vulkan: 0x10634b0 };
        assert_eq!(game.only_match(BUILD_ROLL_SITE), game.offset(build_roll));
        assert_eq!(game.only_match(WEAPON_ABILITY_SITE), game.offset(weapon_ability));

        for (caller, call, called) in [
            (build_roll, PICK_ABILITY_CALL, Rva { dx11: 0x1078210, vulkan: 0x1079280 }),
            (weapon_ability, GET_WEAPON_CALL, Rva { dx11: 0xb08e10, vulkan: 0xb09eb0 }),
            (weapon_ability, GET_STATS_CALL, Rva { dx11: 0xaf2fe0, vulkan: 0xaf4080 }),
        ] {
            let instruction = &game.file[game.offset(caller) + call..][..5];
            let distance = i32::from_le_bytes(instruction[1..].try_into().unwrap());
            let target = (game.rva(caller) + call as u32 + 5).wrapping_add_signed(distance);
            assert_eq!((instruction[0], target), (0xE8, game.rva(called)));
        }
        let pick_ability = game.offset(Rva { dx11: 0x1078210, vulkan: 0x1079280 });
        assert_eq!(game.file[pick_ability..][..PICK_ABILITY_START.len()], PICK_ABILITY_START);
    }
}
