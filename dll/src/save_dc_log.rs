//! Names the ability a spell save DC was rolled with in the combat log.
//!
//! The log shows the rolled DC but names the caster's spellcasting stat, whatever ability the spell
//! used. We note the ability each time the game calculates a DC, and hand the log the one that gave
//! the DC it is showing.

use crate::detour::{call_target, Detour};
use crate::spell_ability::{ability_name, is_ability, log_once};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// The function behind the condition `CalculateSpellDC(ability, source)`.
const CALCULATE_SITE: &str = "48 89 5C 24 18 55 56 57 41 54 41 55 41 56 41 57 48 8D 6C 24 D9 \
    48 81 EC A0 00 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 45 17 49 8B D9 45 0F B6 E8 4C 8B E2 \
    4C 8B F9";
const CALCULATE_STOLEN: usize = 16;
/// Builds "8(Base DC) + 1(Charisma) + 3(Proficiency) = 12" for the combat log.
const LOG_LINE_SITE: &str = "40 55 53 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 A8 FC FF FF \
    48 81 EC 58 04 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 85 40 03 00 00 49 8B F0 48 8B DA \
    4C 8B F9";
const LOG_LINE_STOLEN: usize = 21;
// Calls in the log line function, to two functions we need as well.
const RESOLVE_ENTITY_CALL: usize = 0x80;
const GET_STATS_CALL: usize = 0xdb;

// Offsets in the condition context: the world, then the stack of sources.
const SOURCES: usize = 0x88;
const SOURCE_COUNT: usize = 0x94;
/// Set in a calculated DC that is an error instead of a number.
const IS_ERROR: usize = 0x20;
// Offsets in the stats component.
const ABILITY_SCORES: usize = 0x4;
const PROFICIENCY: usize = 0x84;

const REMEMBERED: usize = 64;

type Calculate = unsafe extern "system" fn(*mut u8, *const u8, u8, u64) -> *mut u8;
type BuildLogLine = unsafe extern "system" fn(*mut usize, *const u8, *const u8, i32) -> *mut usize;
type ResolveEntity = unsafe extern "system" fn(*const u8) -> *const Entity;
type GetStats = unsafe extern "system" fn(usize, u64) -> *const u8;

#[repr(C)]
#[derive(Clone, Copy)]
struct Entity {
    handle: u64,
    world: usize,
}

/// What a DC is worked out from. The server and client number a character differently, so this is how
/// we tell that both are talking about the same one.
#[derive(Clone, Copy, PartialEq)]
struct CasterStats {
    ability_scores: [i32; 7],
    proficiency: i32,
}

#[derive(Clone, Copy, PartialEq)]
struct CalculatedDc {
    world: usize,
    caster: CasterStats,
    dc: i32,
    ability: u8,
}

static ORIGINAL_CALCULATE: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_LOG_LINE: AtomicUsize = AtomicUsize::new(0);
static RESOLVE_ENTITY: AtomicUsize = AtomicUsize::new(0);
static GET_STATS: AtomicUsize = AtomicUsize::new(0);
/// Newest last.
static CALCULATED: Mutex<VecDeque<CalculatedDc>> = Mutex::new(VecDeque::new());

unsafe extern "system" fn calculate_and_remember(
    result: *mut u8,
    context: *const u8,
    ability: u8,
    source: u64,
) -> *mut u8 {
    let original: Calculate = std::mem::transmute(ORIGINAL_CALCULATE.load(Ordering::Acquire));
    let returned = original(result, context, ability, source);
    if result.add(IS_ERROR).read() == 0 {
        let world = context.cast::<usize>().read();
        let handle = if is_entity(source) { source } else { current_source(context) };
        if let Some(caster) = caster_stats(Entity { handle, world }) {
            remember(CalculatedDc { world, caster, dc: result.cast::<i32>().read(), ability });
        }
    }
    returned
}

unsafe extern "system" fn build_log_line_with_rolled_ability(
    line: *mut usize,
    caster: *const u8,
    ability: *const u8,
    dc: i32,
) -> *mut usize {
    let original: BuildLogLine = std::mem::transmute(ORIGINAL_LOG_LINE.load(Ordering::Acquire));
    let games_ability = ability.read();
    let rolled = rolled_ability(caster, dc);
    if is_ability(&games_ability) {
        log_once(match rolled {
            Some(rolled) => format!(
                "save DC {dc} in the log: {} (game {})",
                ability_name(rolled),
                ability_name(games_ability)
            ),
            None => format!("save DC {dc} in the log: no calculation seen, left as {}", ability_name(games_ability)),
        });
    }
    match rolled.filter(|_| is_ability(&games_ability)) {
        Some(rolled) => original(line, caster, &rolled, dc),
        None => original(line, caster, ability, dc),
    }
}

/// The ability of the newest calculation that gave this caster this DC.
unsafe fn rolled_ability(caster: *const u8, dc: i32) -> Option<u8> {
    let resolve_entity = RESOLVE_ENTITY.load(Ordering::Acquire);
    if resolve_entity == 0 || caster.add(8).cast::<i64>().read() == -1 {
        return None; // the game does not look this caster up either
    }
    let resolve_entity: ResolveEntity = std::mem::transmute(resolve_entity);
    let entity = resolve_entity(caster);
    if entity.is_null() {
        return None;
    }
    let client = (*entity).world;
    let caster = caster_stats(*entity)?;
    let all = CALCULATED.lock().ok()?;
    let newest = |from_client: bool| {
        all.iter()
            .rev()
            .find(|one| (one.world == client) == from_client && one.dc == dc && one.caster == caster)
    };
    // The client calculates for tooltips as well, so it only counts when the server's is elsewhere.
    newest(false).or_else(|| newest(true)).map(|one| one.ability).filter(is_ability)
}

fn remember(calculated: CalculatedDc) {
    let Ok(mut all) = CALCULATED.lock() else { return };
    all.retain(|earlier| *earlier != calculated);
    if all.len() == REMEMBERED {
        all.pop_front();
    }
    all.push_back(calculated);
}

unsafe fn caster_stats(caster: Entity) -> Option<CasterStats> {
    let get_stats = GET_STATS.load(Ordering::Acquire);
    if get_stats == 0 || caster.world == 0 || !is_entity(caster.handle) {
        return None;
    }
    let get_stats: GetStats = std::mem::transmute(get_stats);
    let stats = get_stats(caster.world, caster.handle);
    (!stats.is_null()).then(|| CasterStats {
        ability_scores: stats.add(ABILITY_SCORES).cast::<[i32; 7]>().read(),
        proficiency: stats.add(PROFICIENCY).cast::<i32>().read(),
    })
}

/// The source the game falls back to when a condition names none.
unsafe fn current_source(context: *const u8) -> u64 {
    let sources = context.add(SOURCES).cast::<*const *const u64>().read();
    let count = context.add(SOURCE_COUNT).cast::<i32>().read();
    sources.offset(count as isize - 1).read().read()
}

pub fn is_entity(handle: u64) -> bool {
    handle >> 54 <= 0x40
}

pub struct Hooks {
    log_line: Detour,
    calculate: Detour,
}

impl Hooks {
    /// None, with nothing patched, unless both functions are found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let replacement = build_log_line_with_rolled_ability as BuildLogLine as usize;
        let log_line =
            Detour::install(image, length, LOG_LINE_SITE, LOG_LINE_STOLEN, replacement, &ORIGINAL_LOG_LINE)?;
        let called = |offset| call_target((log_line.address() + offset) as *const u8);
        let calculate = called(RESOLVE_ENTITY_CALL).zip(called(GET_STATS_CALL)).and_then(|(resolve, stats)| {
            RESOLVE_ENTITY.store(resolve, Ordering::Release);
            GET_STATS.store(stats, Ordering::Release);
            let replacement = calculate_and_remember as Calculate as usize;
            Detour::install(image, length, CALCULATE_SITE, CALCULATE_STOLEN, replacement, &ORIGINAL_CALCULATE)
        });
        match calculate {
            Some(calculate) => Some(Self { log_line, calculate }),
            None => {
                log_line.remove();
                None
            }
        }
    }

    pub fn addresses(&self) -> [usize; 2] {
        [self.calculate.address(), self.log_line.address()]
    }

    pub fn remove(&self) {
        self.calculate.remove();
        self.log_line.remove();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use crate::win;

    // Takes the DC from context+0x18 and the error flag from context+0x1c.
    const CALCULATE_BODY: &str = "41 8B 44 24 18 41 89 07 41 8A 44 24 1C 41 88 47 20 4C 89 F8 \
        48 81 C4 A0 00 00 00 41 5F 41 5E 41 5D 41 5C 5F 5E 5D 48 8B 5C 24 18 C3";
    // Returns the ability it was told to name.
    const LOG_LINE_BODY: &str = "0F B6 06 48 81 C4 58 04 00 00 41 5F 41 5E 41 5D 41 5C 5F 5E 5B 5D C3";

    const CON: u8 = 3;
    const DEX: u8 = 2;
    const CHA: u8 = 6;
    const NO_ABILITY: u8 = 0;
    const NO_ENTITY: u64 = 0xffc0_0000_0000_0000;
    const SERVER: usize = 0x1000;
    const CLIENT: usize = 0x2000;
    const DRUID: u64 = 1;
    const WIZARD: u64 = 2;

    /// The same character has the same stats in both worlds, under handles ten apart.
    unsafe extern "system" fn get_stats(world: usize, handle: u64) -> *const u8 {
        let character = if world == CLIENT { handle - 10 } else { handle };
        let mut stats = Box::new([0u8; 0xa0]);
        stats[ABILITY_SCORES] = character as u8;
        stats[PROFICIENCY] = 3;
        Box::leak(stats).as_ptr()
    }

    /// The log's reference to a caster is the entity itself.
    unsafe extern "system" fn resolve_entity(reference: *const u8) -> *const Entity {
        reference.cast()
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap_or(0)).collect()
    }

    /// The log line stand-in, its two calls, and the jumps that take those to our functions.
    fn log_line_code() -> Vec<u8> {
        let mut code = bytes(LOG_LINE_SITE);
        code.extend(bytes(LOG_LINE_BODY));
        code.resize(0x100, 0xCC);
        let targets = [
            (RESOLVE_ENTITY_CALL, resolve_entity as ResolveEntity as usize),
            (GET_STATS_CALL, get_stats as GetStats as usize),
        ];
        for (call, target) in targets {
            let distance = (code.len() - call - 5) as i32;
            code[call] = 0xE8;
            code[call + 1..call + 5].copy_from_slice(&distance.to_le_bytes());
            code.extend([0xFF, 0x25, 0, 0, 0, 0]);
            code.extend((target as u64).to_le_bytes());
        }
        code
    }

    struct Game {
        calculate: usize,
        log_line: usize,
    }

    impl Game {
        fn calculate(&self, world: usize, source: u64, current: u64, ability: u8, dc: i32, error: bool) {
            let source_stack = [std::ptr::addr_of!(current)];
            let mut context = [0u64; 0x20];
            context[0] = world as u64;
            context[3] = u64::from(dc as u32) | u64::from(error) << 32;
            context[SOURCES / 8] = source_stack.as_ptr() as u64;
            context[SOURCE_COUNT / 8] = 1 << 32;
            let mut result = [0u64; 5];
            unsafe {
                let calculate: Calculate = std::mem::transmute(self.calculate);
                calculate(result.as_mut_ptr().cast(), context.as_ptr().cast(), ability, source);
            }
            assert_eq!(result[0] as i32, dc);
        }

        /// The ability the log names for this character's DC, when the game says `ability`.
        fn log(&self, character: u64, ability: u8, dc: i32) -> u8 {
            let caster = Entity { handle: character + 10, world: CLIENT };
            unsafe {
                let build: BuildLogLine = std::mem::transmute(self.log_line);
                build(std::ptr::null_mut(), std::ptr::addr_of!(caster).cast(), &ability, dc) as usize as u8
            }
        }
    }

    // One test, because the hooks and what they remember are process wide.
    #[test]
    fn the_log_names_the_ability_the_dc_was_rolled_with() {
        let mut code = bytes(CALCULATE_SITE);
        code.extend(bytes(CALCULATE_BODY));
        code.resize(0x100, 0xCC);
        code.extend(log_line_code());
        let image = win::executable_copy(&code).unwrap();
        let hooks = unsafe { Hooks::install(image, code.len()) }.expect("hooks");
        let [calculate, log_line] = hooks.addresses();
        let game = Game { calculate, log_line };

        assert_eq!(game.log(DRUID, CHA, 13), CHA, "nothing calculated yet");

        game.calculate(SERVER, DRUID, NO_ENTITY, CON, 13, false);
        assert_eq!(game.log(DRUID, CHA, 13), CON);
        assert_eq!(game.log(DRUID, CHA, 12), CHA, "a DC nobody calculated");
        assert_eq!(game.log(WIZARD, CHA, 13), CHA, "another character's calculation");
        assert_eq!(game.log(DRUID, NO_ABILITY, 13), NO_ABILITY, "a line without an ability stays so");

        game.calculate(SERVER, DRUID, NO_ENTITY, DEX, 13, false);
        assert_eq!(game.log(DRUID, CHA, 13), DEX, "the newest wins");
        game.calculate(SERVER, DRUID, NO_ENTITY, CON, 13, false);
        assert_eq!(game.log(DRUID, CHA, 13), CON, "also when seen before");

        game.calculate(CLIENT, DRUID + 10, NO_ENTITY, DEX, 13, false);
        assert_eq!(game.log(DRUID, CHA, 13), CON, "a tooltip's calculation does not replace a roll's");
        game.calculate(CLIENT, WIZARD + 10, NO_ENTITY, DEX, 15, false);
        assert_eq!(game.log(WIZARD, CHA, 15), DEX, "but is used when there is no roll's");

        game.calculate(SERVER, NO_ENTITY, WIZARD, CON, 16, false);
        assert_eq!(game.log(WIZARD, CHA, 16), CON, "the source defaults to the current one");
        game.calculate(SERVER, WIZARD, NO_ENTITY, CON, 17, true);
        assert_eq!(game.log(WIZARD, CHA, 17), CHA, "an error is not a DC");

        hooks.remove();
        assert_eq!(unsafe { std::slice::from_raw_parts(image, code.len()) }, code);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_functions_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        let calculate = Rva { dx11: 0x1160940, vulkan: 0x11619b0 };
        assert_eq!(game.only_match(CALCULATE_SITE), game.offset(calculate));
        let log_line = Rva { dx11: 0x14bc210, vulkan: 0x14bd260 };
        assert_eq!(game.only_match(LOG_LINE_SITE), game.offset(log_line));

        let called = |call: usize| unsafe {
            let function = game.file.as_ptr().add(game.offset(log_line));
            let target = call_target(function.add(call)).expect("a call");
            target.wrapping_sub(function as usize).wrapping_add(game.rva(log_line) as usize) as u32
        };
        let resolve_entity = Rva { dx11: 0x1fe2d30, vulkan: 0x1fe3f70 };
        assert_eq!(called(RESOLVE_ENTITY_CALL), game.rva(resolve_entity));
        let get_stats = Rva { dx11: 0xaf2fe0, vulkan: 0xaf4080 };
        assert_eq!(called(GET_STATS_CALL), game.rva(get_stats));
    }
}
