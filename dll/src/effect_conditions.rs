//! Runs an effect's condition again when a reaction changed the outcome of its save.
//!
//! `IF(A and not SavingThrow(...)):...` is checked once and the answer is stored with the roll. When
//! an interrupt flips the save, the engine flips the stored answer too, which is wrong unless the
//! save was the whole condition. Just before the stored answer is used we run the condition again,
//! handing it the changed save instead of a new roll, and store what it says.

use crate::detour::{call_target, Detour};
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

/// Says whether an effect's condition holds, from the stored answer if there is one.
pub const READ_SITE: &str = "48 89 5C 24 18 55 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 B0 FE FF FF \
    48 81 EC 50 02 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 85 40 01 00 00 4D 8B D1 49 8B F0 44 8B EA";
/// Applies an interrupt's adjustments to a roll record and says whether the outcome flipped.
pub const ADJUST_SITE: &str = "48 89 5C 24 10 57 48 83 EC 50 80 79 4C 00 48 8B DA 48 8B F9 \
    C7 44 24 70 00 00 00 00 75 40";
/// Rolls dice against a difficulty.
pub const ROLL_SITE: &str = "40 53 57 41 54 41 55 48 81 EC C8 00 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 \
    48 89 84 24 90 00 00 00 48 8B 84 24 10 01 00 00 48 8B F9 4C 8B A4 24 18 01 00 00";
/// Where the read function calls the two functions that find a spell cast's stored answers.
const FIND_CAST_CALL: usize = 0x127;
const GET_ANSWERS_CALL: usize = 0x15c;

// Offsets in the world, for the view of it that finding a cast takes.
const WORLD_STORAGE: usize = 0x210;
const WORLD_CACHE: usize = 0x198;
const WORLD_CHANGES: usize = 0x308;
// Offsets in the condition context.
const CONTEXT_TARGET: usize = 0x10;
const CONTEXT_HIT: usize = 0x68;
const CONTEXT_CAST_ID: usize = 0x168;
/// Set while the engine wants the rolls of a condition kept out of the combat log.
const CONTEXT_UNLOGGED: usize = 0x188;
// Offsets in the hit.
const HIT_FLAGS: usize = 0x2c;
const HIT_ROLL_COUNT: usize = 0x5c;
// Offsets in a cast's stored answers, and in one of them.
const ANSWERS: usize = 0x40;
const ANSWER_COUNT: usize = 0x4c;
const ANSWER_SIZE: usize = 0x158;
const ANSWER_TARGET: usize = 0x10;
const ANSWER_CONDITION: usize = 0x18;
const ANSWER_HOLDS: usize = 0x1c;
const ANSWER_RECORD: usize = 0x20;
// Offsets in the roll record.
const KIND: usize = 0x1;
const ROLL_RESULT: usize = 0x28;
const DIFFICULTY: usize = 0x118;
const ROLL_ID: usize = 0x120;

const SAVING_THROW: u8 = 4;
/// The total, the natural die, the discarded die and the critical result.
const ROLL_RESULT_SIZE: usize = 13;
const NO_ENTITY: u64 = 0xFFC0_0000_0000_0000;
/// No effect has this id, so reading its answer makes the engine run the condition.
const UNKNOWN_EFFECT: Guid = [0xFF; 16];
/// Flipped saves we remember. Most are used within the cast; those of other rolls never are.
const REMEMBERED_SAVES: usize = 64;

type Guid = [u8; 16];
type ReadAnswer = unsafe extern "system" fn(usize, i32, *const Guid, u64, *mut u8, usize, usize) -> u8;
type Adjust = unsafe extern "system" fn(usize, *mut u8) -> usize;
type Roll = unsafe extern "system" fn(
    usize, usize, u64, usize, usize, usize, i32, u8, usize, i32, u8, *mut u8,
) -> i32;
type FindCast = unsafe extern "system" fn(*mut u64, *const [usize; 5], *const Guid) -> usize;
type GetAnswers = unsafe extern "system" fn(usize, u64) -> *mut u8;

static ORIGINAL_READ: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_ADJUST: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_ROLL: AtomicUsize = AtomicUsize::new(0);
static FIND_CAST: AtomicUsize = AtomicUsize::new(0);
static GET_ANSWERS: AtomicUsize = AtomicUsize::new(0);

/// The save handed to the condition that is being run again on this thread.
#[derive(Clone, Copy)]
struct HandedSave {
    difficulty: i32,
    result: [u8; ROLL_RESULT_SIZE],
    times_handed: u32,
    other_rolls: u32,
}

thread_local! {
    static HANDED_SAVE: Cell<Option<HandedSave>> = const { Cell::new(None) };
}

/// A save whose outcome a reaction flipped, and what its condition says since, once run again.
struct FlippedSave {
    roll_id: Guid,
    holds: Option<u8>,
}

static FLIPPED_SAVES: Mutex<VecDeque<FlippedSave>> = Mutex::new(VecDeque::new());

pub static ENABLED: AtomicBool = AtomicBool::new(true);
/// One line per condition run again, for the main loop to log; the hooks must not do file I/O.
pub static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

unsafe fn read<T: Copy>(address: *const u8, offset: usize) -> T {
    address.add(offset).cast::<T>().read_unaligned()
}

unsafe extern "system" fn adjust_noting_flipped_save(adjustments: usize, record: *mut u8) -> usize {
    let original: Adjust = std::mem::transmute(ORIGINAL_ADJUST.load(Ordering::Acquire));
    let returned = original(adjustments, record);
    let flipped = returned as u8 != 0;
    if flipped && *record.add(KIND) == SAVING_THROW {
        let roll_id = read::<Guid>(record, ROLL_ID);
        if let Ok(mut saves) = FLIPPED_SAVES.lock() {
            match saves.iter().position(|save| save.roll_id == roll_id) {
                // Flipped back, so the stored answer is the one the condition gave.
                Some(index) => {
                    saves.remove(index);
                }
                None => saves.push_back(FlippedSave { roll_id, holds: None }),
            }
            if saves.len() > REMEMBERED_SAVES {
                saves.pop_front();
            }
        }
    }
    returned
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn roll_or_hand_save(
    manager: usize,
    environment: usize,
    stream: u64,
    boosts: usize,
    world: usize,
    roll: usize,
    difficulty: i32,
    wants_success: u8,
    critical_flags: usize,
    bonus: i32,
    is_guaranteed: u8,
    result: *mut u8,
) -> i32 {
    if let Some(mut save) = HANDED_SAVE.get() {
        let is_the_save = save.times_handed == 0 && save.difficulty == difficulty && !result.is_null();
        if is_the_save {
            save.times_handed += 1;
        } else {
            save.other_rolls += 1;
        }
        HANDED_SAVE.set(Some(save));
        if is_the_save {
            result.copy_from_nonoverlapping(save.result.as_ptr(), ROLL_RESULT_SIZE);
            return read::<i32>(save.result.as_ptr(), 0);
        }
    }
    let original: Roll = std::mem::transmute(ORIGINAL_ROLL.load(Ordering::Acquire));
    original(
        manager, environment, stream, boosts, world, roll, difficulty, wants_success, critical_flags,
        bonus, is_guaranteed, result,
    )
}

unsafe extern "system" fn read_answer_for_changed_save(
    world: usize,
    condition: i32,
    effect: *const Guid,
    effect_hash: u64,
    context: *mut u8,
    replaced_conditions: usize,
    categories: usize,
) -> u8 {
    let original: ReadAnswer = std::mem::transmute(ORIGINAL_READ.load(Ordering::Acquire));
    if ENABLED.load(Ordering::Relaxed) && FLIPPED_SAVES.lock().is_ok_and(|saves| !saves.is_empty()) {
        if let Some(answer) = stored_answer(world, condition, effect, context) {
            let roll_id = read::<Guid>(answer, ANSWER_RECORD + ROLL_ID);
            // Reading an effect that has no stored answer makes the engine run the condition.
            let run_condition = || {
                original(world, condition, &UNKNOWN_EFFECT, effect_hash, context, replaced_conditions, categories)
            };
            let engine_holds = *answer.add(ANSWER_HOLDS);
            if let Some(holds) = answer_for_flipped_save(roll_id, engine_holds, || {
                run_with_save(answer.add(ANSWER_RECORD), context, run_condition)
            }) {
                *answer.add(ANSWER_HOLDS) = holds;
            }
        }
    }
    original(world, condition, effect, effect_hash, context, replaced_conditions, categories)
}

/// The answer stored for this effect on this target, found the way the read function finds it.
unsafe fn stored_answer(world: usize, condition: i32, effect: *const Guid, context: *const u8) -> Option<*mut u8> {
    let cast_id = context.add(CONTEXT_CAST_ID).cast::<Guid>();
    if cast_id.read_unaligned() == [0; 16] {
        return None;
    }
    let find_cast: FindCast = std::mem::transmute(FIND_CAST.load(Ordering::Acquire));
    let get_answers: GetAnswers = std::mem::transmute(GET_ANSWERS.load(Ordering::Acquire));
    let storage = read::<usize>(world as *const u8, WORLD_STORAGE);
    let world_view = [world, world, storage, world + WORLD_CACHE, world + WORLD_CHANGES];
    let mut cast = NO_ENTITY;
    find_cast(&mut cast, &world_view, cast_id);
    if cast >= NO_ENTITY {
        return None;
    }
    let component = get_answers(world, cast);
    if component.is_null() {
        return None;
    }
    let answers = read::<*mut u8>(component, ANSWERS);
    let count = read::<i32>(component, ANSWER_COUNT);
    if answers.is_null() {
        return None;
    }
    (0..usize::try_from(count).ok()?).map(|index| answers.add(index * ANSWER_SIZE)).find(|&answer| {
        read::<i32>(answer, ANSWER_CONDITION) == condition
            && read::<Guid>(answer, 0) == *effect
            && read::<u64>(answer, ANSWER_TARGET) == read::<u64>(context, CONTEXT_TARGET)
    })
}

/// What the condition of this save says now, running it the first time. None if no reaction flipped
/// the save.
fn answer_for_flipped_save(roll_id: Guid, engine_holds: u8, run: impl FnOnce() -> Option<bool>) -> Option<u8> {
    // The lock is not held while the condition runs, as that can come back to our hooks.
    let holds_already = FLIPPED_SAVES.lock().ok()?.iter().find(|save| save.roll_id == roll_id)?.holds;
    if holds_already.is_some() {
        return holds_already;
    }
    let answer = run();
    let holds = answer.map_or(engine_holds, u8::from);
    if let Some(save) = FLIPPED_SAVES.lock().ok()?.iter_mut().find(|save| save.roll_id == roll_id) {
        save.holds = Some(holds);
    }
    if let Ok(mut events) = EVENTS.lock() {
        let id = u128::from_le_bytes(roll_id) as u32;
        events.push(match answer {
            Some(holds) => format!("changed save {id:08x}: engine says {}, condition says {holds}", engine_holds != 0),
            None => format!("changed save {id:08x}: the condition did not roll just this save, left as it was"),
        });
    }
    Some(holds)
}

/// Runs a condition with the save in `record` as its roll, leaving no trace on the hit or in the
/// combat log. None unless that save was its only roll.
unsafe fn run_with_save(record: *const u8, context: *mut u8, run_condition: impl FnOnce() -> u8) -> Option<bool> {
    let hit = read::<*mut u8>(context, CONTEXT_HIT);
    if hit.is_null() {
        return None;
    }
    let flags = hit.add(HIT_FLAGS).cast::<u32>();
    let roll_count = hit.add(HIT_ROLL_COUNT).cast::<i32>();
    let (flags_before, roll_count_before) = (flags.read_unaligned(), roll_count.read_unaligned());
    let unlogged_before = std::ptr::replace(context.add(CONTEXT_UNLOGGED), 1);
    HANDED_SAVE.set(Some(HandedSave {
        difficulty: read(record, DIFFICULTY),
        result: read(record, ROLL_RESULT),
        times_handed: 0,
        other_rolls: 0,
    }));

    let holds = run_condition() != 0;

    let save = HANDED_SAVE.take()?;
    *context.add(CONTEXT_UNLOGGED) = unlogged_before;
    flags.write_unaligned(flags_before);
    roll_count.write_unaligned(roll_count_before);
    (save.times_handed == 1 && save.other_rolls == 0).then_some(holds)
}

pub struct Hooks {
    detours: [Detour; 3],
}

impl Hooks {
    /// None, with nothing left patched, unless every function is found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        // The read function is patched last: it relies on the other two.
        let sites = [
            (ADJUST_SITE, 14, adjust_noting_flipped_save as Adjust as usize, &ORIGINAL_ADJUST),
            (ROLL_SITE, 14, roll_or_hand_save as Roll as usize, &ORIGINAL_ROLL),
            (READ_SITE, 12, read_answer_for_changed_save as ReadAnswer as usize, &ORIGINAL_READ),
        ];
        let read_function = pattern_address(image, length, READ_SITE)?;
        FIND_CAST.store(call_target(read_function.add(FIND_CAST_CALL))?, Ordering::Release);
        GET_ANSWERS.store(call_target(read_function.add(GET_ANSWERS_CALL))?, Ordering::Release);

        let mut detours = Vec::new();
        for (site, stolen, replacement, original) in sites {
            match Detour::install(image, length, site, stolen, replacement, original) {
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
        for detour in self.detours.iter().rev() {
            detour.remove();
        }
    }
}

/// The address of the one place that matches `site`.
unsafe fn pattern_address(image: *mut u8, length: usize, site: &str) -> Option<*mut u8> {
    let mut parsed = [crate::pattern::B::Any; 64];
    let parsed_length = crate::pattern::parse(site, &mut parsed)?;
    let haystack = std::slice::from_raw_parts(image, length);
    let (count, first) = crate::pattern::find_all(haystack, &parsed[..parsed_length]);
    Some(image.add(first.filter(|_| count == 1)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use std::sync::atomic::AtomicI32;

    // A stand-in for the engine around the hooks: the same data at the same offsets.

    const CAST: u64 = 77;
    const CAST_ID: Guid = [7; 16];
    const EFFECT: Guid = [1; 16];
    const TARGET: u64 = 42;
    const SAVE_DC: i32 = 15;
    const SAVED_FLAG: u32 = 0x100;

    const NOT_SAVE: i32 = 0;
    const FALSE_AND_NOT_SAVE: i32 = 1;
    const TRUE_OR_NOT_SAVE: i32 = 2;
    const NOT_SAVE_OR_NOT_OTHER_SAVE: i32 = 3;
    const NO_SAVE_ANY_MORE: i32 = 4;

    static ANSWERS_OF_CAST: AtomicUsize = AtomicUsize::new(0);
    static LOGGED_SAVES: AtomicI32 = AtomicI32::new(0);
    static NEW_ROLLS: AtomicI32 = AtomicI32::new(0);
    static CONDITION_RUNS: AtomicI32 = AtomicI32::new(0);

    unsafe fn write<T>(address: *mut u8, offset: usize, value: T) {
        address.add(offset).cast::<T>().write_unaligned(value);
    }

    /// A new roll is always a 3.
    unsafe extern "system" fn roll_three(
        _: usize, _: usize, _: u64, _: usize, _: usize, _: usize, _: i32, _: u8, _: usize, _: i32, _: u8,
        result: *mut u8,
    ) -> i32 {
        NEW_ROLLS.fetch_add(1, Ordering::Relaxed);
        write(result, 0, 3i32);
        3
    }

    unsafe fn saving_throw(context: *mut u8, difficulty: i32) -> bool {
        let hit = read::<*mut u8>(context, CONTEXT_HIT);
        write(hit, HIT_ROLL_COUNT, read::<i32>(hit, HIT_ROLL_COUNT) + 1);
        let mut result = [0u8; 0x30];
        let total = roll_or_hand_save(0, 0, 0, 0, 0, 0, difficulty, 1, 0, 0, 0, result.as_mut_ptr());
        assert_eq!(total, read::<i32>(result.as_ptr(), 0), "the result holds the total");
        if total >= difficulty {
            write(hit, HIT_FLAGS, read::<u32>(hit, HIT_FLAGS) | SAVED_FLAG);
        }
        if *context.add(CONTEXT_UNLOGGED) == 0 {
            LOGGED_SAVES.fetch_add(1, Ordering::Relaxed);
        }
        total >= difficulty
    }

    /// As in the script, `and` and `or` always run both sides.
    unsafe fn run_condition(condition: i32, context: *mut u8) -> bool {
        CONDITION_RUNS.fetch_add(1, Ordering::Relaxed);
        match condition {
            NOT_SAVE => !saving_throw(context, SAVE_DC),
            FALSE_AND_NOT_SAVE => false & !saving_throw(context, SAVE_DC),
            TRUE_OR_NOT_SAVE => true | !saving_throw(context, SAVE_DC),
            NOT_SAVE_OR_NOT_OTHER_SAVE => !saving_throw(context, SAVE_DC) | !saving_throw(context, 12),
            NO_SAVE_ANY_MORE => true,
            _ => unreachable!(),
        }
    }

    unsafe extern "system" fn find_cast(out: *mut u64, _: *const [usize; 5], id: *const Guid) -> usize {
        *out = if *id == CAST_ID { CAST } else { NO_ENTITY };
        0
    }

    unsafe extern "system" fn get_answers(_: usize, cast: u64) -> *mut u8 {
        assert_eq!(cast, CAST);
        ANSWERS_OF_CAST.load(Ordering::Relaxed) as *mut u8
    }

    unsafe extern "system" fn read_answer(
        _: usize, condition: i32, effect: *const Guid, _: u64, context: *mut u8, _: usize, _: usize,
    ) -> u8 {
        let component = ANSWERS_OF_CAST.load(Ordering::Relaxed) as *const u8;
        let answer = read::<*mut u8>(component, ANSWERS);
        let is_stored = read::<Guid>(answer, 0) == *effect
            && read::<i32>(answer, ANSWER_CONDITION) == condition
            && read::<u64>(answer, ANSWER_TARGET) == read::<u64>(context, CONTEXT_TARGET);
        if is_stored { *answer.add(ANSWER_HOLDS) } else { u8::from(run_condition(condition, context)) }
    }

    /// Leaves the total at `adjustments`.
    unsafe extern "system" fn adjust(adjustments: usize, record: *mut u8) -> usize {
        let difficulty = read::<i32>(record, DIFFICULTY);
        let had_saved = read::<i32>(record, ROLL_RESULT) >= difficulty;
        write(record, ROLL_RESULT, adjustments as i32);
        usize::from(had_saved != (adjustments as i32 >= difficulty))
    }

    /// A cast whose effect has one condition, with the answer the engine stored for it.
    struct Cast {
        condition: i32,
        answer: Vec<u8>,
        component: Vec<u8>,
        context: Vec<u8>,
        hit: Vec<u8>,
    }

    impl Cast {
        fn new(condition: i32, roll_id: u8, first_total: i32, first_answer: bool) -> Self {
            let mut cast = Self {
                condition,
                answer: vec![0; ANSWER_SIZE],
                component: vec![0; 0x80],
                context: vec![0; 0x190],
                hit: vec![0; 0x100],
            };
            let (answer, component) = (cast.answer.as_mut_ptr(), cast.component.as_mut_ptr());
            let (context, hit) = (cast.context.as_mut_ptr(), cast.hit.as_mut_ptr());
            unsafe {
                write(answer, 0, EFFECT);
                write(answer, ANSWER_TARGET, TARGET);
                write(answer, ANSWER_CONDITION, condition);
                write(answer, ANSWER_HOLDS, first_answer);
                let record = answer.add(ANSWER_RECORD);
                write(record, KIND, SAVING_THROW);
                write(record, ROLL_RESULT, first_total);
                write(record, DIFFICULTY, SAVE_DC);
                write(record, ROLL_ID, [roll_id; 16]);
                write(component, ANSWERS, answer);
                write(component, ANSWER_COUNT, 1i32);
                write(context, CONTEXT_TARGET, TARGET);
                write(context, CONTEXT_HIT, hit);
                write(context, CONTEXT_CAST_ID, CAST_ID);
                write(hit, HIT_ROLL_COUNT, 2i32);
            }
            cast
        }

        /// As `AdjustFunctorConditionRolls`: a flipped save flips the stored answer.
        fn react(&mut self, total: i32) {
            let record = unsafe { self.answer.as_mut_ptr().add(ANSWER_RECORD) };
            let flipped = unsafe { adjust_noting_flipped_save(total as usize, record) } != 0;
            self.answer[ANSWER_HOLDS] ^= u8::from(flipped);
        }

        /// Whether the effect applies.
        fn applies(&mut self) -> bool {
            ANSWERS_OF_CAST.store(self.component.as_ptr() as usize, Ordering::Relaxed);
            let world = [0usize; 0x80];
            let context = self.context.as_mut_ptr();
            let answer = unsafe {
                read_answer_for_changed_save(world.as_ptr() as usize, self.condition, &EFFECT, 0, context, 0, 0)
            };
            assert_eq!(unsafe { read::<i32>(self.hit.as_ptr(), HIT_ROLL_COUNT) }, 2, "the hit's rolls are as before");
            assert_eq!(unsafe { read::<u32>(self.hit.as_ptr(), HIT_FLAGS) }, 0, "the hit's flags are as before");
            assert_eq!(self.context[CONTEXT_UNLOGGED], 0, "the context is as before");
            assert_eq!(LOGGED_SAVES.load(Ordering::Relaxed), 0, "no second save in the combat log");
            answer != 0
        }
    }

    // One test, because the hooks and their state are process wide.
    #[test]
    fn a_changed_save_runs_the_whole_condition_again() {
        ORIGINAL_READ.store(read_answer as ReadAnswer as usize, Ordering::Release);
        ORIGINAL_ADJUST.store(adjust as Adjust as usize, Ordering::Release);
        ORIGINAL_ROLL.store(roll_three as Roll as usize, Ordering::Release);
        FIND_CAST.store(find_cast as FindCast as usize, Ordering::Release);
        GET_ANSWERS.store(get_answers as GetAnswers as usize, Ordering::Release);

        let mut unchanged = Cast::new(FALSE_AND_NOT_SAVE, 1, 10, false);
        assert!(!unchanged.applies(), "no reaction");
        assert_eq!(CONDITION_RUNS.load(Ordering::Relaxed), 0, "the stored answer is used");

        for (first_total, new_total) in [(10, 20), (20, 10)] {
            let id = first_total as u8;
            let what = format!("save {first_total} -> {new_total}");
            let mut cast = Cast::new(FALSE_AND_NOT_SAVE, id, first_total, false);
            cast.react(new_total);
            assert!(!cast.applies(), "false and not save, {what}");
            assert!(!cast.applies(), "read a second time, {what}");

            let mut cast = Cast::new(TRUE_OR_NOT_SAVE, id + 1, first_total, true);
            cast.react(new_total);
            assert!(cast.applies(), "true or not save, {what}");

            let mut cast = Cast::new(NOT_SAVE, id + 2, first_total, first_total < SAVE_DC);
            cast.react(new_total);
            assert_eq!(cast.applies(), new_total < SAVE_DC, "not save, {what}");
        }
        assert_eq!(NEW_ROLLS.load(Ordering::Relaxed), 0, "nothing was rolled again");

        let mut changed_back = Cast::new(FALSE_AND_NOT_SAVE, 30, 10, false);
        changed_back.react(20);
        changed_back.react(10);
        assert!(!changed_back.applies(), "two reactions that cancel out");

        let mut same_outcome = Cast::new(FALSE_AND_NOT_SAVE, 31, 10, false);
        same_outcome.react(12);
        assert!(!same_outcome.applies(), "a new die with the same outcome");

        let mut two_saves = Cast::new(NOT_SAVE_OR_NOT_OTHER_SAVE, 32, 10, true);
        two_saves.react(20);
        assert!(!two_saves.applies(), "with two saves the engine's answer stands");

        let mut no_save = Cast::new(NO_SAVE_ANY_MORE, 33, 10, true);
        no_save.react(20);
        assert!(!no_save.applies(), "with no save the engine's answer stands");

        ENABLED.store(false, Ordering::Relaxed);
        let mut switched_off = Cast::new(FALSE_AND_NOT_SAVE, 34, 10, false);
        switched_off.react(20);
        assert!(switched_off.applies(), "switched off");
        ENABLED.store(true, Ordering::Relaxed);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_functions_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        let read_function = Rva { dx11: 0x36d52a0, vulkan: 0x36d51d0 };
        for (site, rva) in [
            (READ_SITE, read_function),
            (ADJUST_SITE, Rva { dx11: 0x37b4a00, vulkan: 0x37b4930 }),
            (ROLL_SITE, Rva { dx11: 0x105b870, vulkan: 0x105c8e0 }),
        ] {
            assert_eq!(game.only_match(site), game.offset(rva), "{site}");
        }
        // Each call is followed by the code that uses what it returned.
        let read_start = game.offset(read_function);
        for (call, next) in [
            (FIND_CAST_CALL, [0x48, 0x8B, 0x7C, 0x24, 0x40]), // mov rdi, [rsp+40h]
            (GET_ANSWERS_CALL, [0x48, 0x85, 0xC0, 0x0F, 0x84]), // test rax, rax; je
        ] {
            let code = &game.file[read_start + call..];
            assert_eq!(code[0], 0xE8, "a call at +0x{call:x}");
            assert_eq!(code[5..10], next, "after the call at +0x{call:x}");
        }
    }
}
