//! An attacker without line of sight to the target has disadvantage, and a target without line of
//! sight to the attacker gives advantage.
//!
//! The game only asks whether either side is hidden by darkness, when it lists the reasons for
//! advantage and disadvantage on an attack roll. We answer that question instead, so a side that is
//! both hidden and out of sight still adds one reason.

use crate::detour::{only_match, Detour};
use crate::win;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Lists the reasons for advantage and disadvantage on an attack roll.
const REASONS_SITE: &str = "48 8B C4 55 53 56 57 41 54 41 55 41 56 41 57 48 8D A8 68 FE FF FF \
    48 81 EC 58 02 00 00 0F 29 70 A8 0F 29 78 98 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 85 20 01 00 00";
const REASONS_STOLEN: usize = 13;
/// `CanEntitySeeEntityAtPosition`
const CAN_SEE_SITE: &str = "48 8B C4 55 53 56 57 41 54 41 55 41 56 41 57 48 8D A8 A8 FE FF FF \
    48 81 EC 18 02 00 00 0F 29 70 A8 0F 29 78 98 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 85 E0 00 00 00";

// Offsets in the function that lists the reasons.
/// Calls the lookup of an entity's level component.
const GET_LEVEL_CALL: usize = 0x90;
const CALL_OPCODE: u8 = 0xE8;
/// Compares "target can't see attacker" in al with "attacker can't see target" in cl.
const COMPARE: usize = 0xe21;
const COMPARE_CODE: [u8; 16] =
    [0x3A, 0xC1, 0x0F, 0x84, 0x8E, 0x01, 0x00, 0x00, 0x84, 0xC0, 0x0F, 0x84, 0xC5, 0x00, 0x00, 0x00];
/// Loads the text "Attacking from shadows" into rax, then adds it to the advantages.
const ADD_SHADOWS: usize = 0xe41;
const ADD_ADVANTAGE: usize = 0xe48;
/// The end of that, then code that only `COMPARE_CODE` jumps to.
const ADVANTAGE_ADDED: usize = 0xef1;
const ADVANTAGE_ADDED_CODE: [u8; 14] =
    [0xE9, 0xC1, 0x00, 0x00, 0x00, 0x48, 0x8B, 0x44, 0x24, 0x60, 0xC6, 0x00, 0x01, 0x4D];
/// Loads the text "Too dark" into rax, then adds it to the disadvantages.
const ADD_TOO_DARK: usize = 0xf07;
const ADD_DISADVANTAGE: usize = 0xf0e;
const REASONS_DONE: usize = 0xfb7;

// Handles of the texts that `sight_texts` adds.
pub const CANT_SEE: &str = "h3519226eg7cfdg494egbce3gd0568fb55981\0";
pub const TARGET_CANT_SEE_ATTACKER: &str = "h61f1bda4gaf74g4016g959eg13e299b84cae\0";

/// What can block sight: walls, objects and clouds.
const ANYTHING: u16 = 0x1055;
const CLOUDS: u16 = 0x40;

// Offsets in the level manager, its list of levels by name, and a level.
const BUCKET_COUNT: usize = 0x98;
const BUCKETS: usize = 0xa0;
const ENTRY_NAME: usize = 0x8;
const ENTRY_LEVEL: usize = 0x10;
const LEVEL_GRID: usize = 0x80;
const LEVEL_COVER: usize = 0x88;
/// Offset in an entity's level component.
const LEVEL_NAME: usize = 0x8;

type ListReasons = unsafe extern "system" fn(
    *const usize, *const usize, *const u64, *const u64, usize, *const Position, *const Position,
    usize, usize, *mut u8, *mut u8, usize, usize,
) -> u64;
type GetLevelComponent = unsafe extern "system" fn(usize, u64) -> *const u8;
type CanSee = unsafe extern "system" fn(
    *const Observer, *const Position, *const Observed, *const Position, usize, usize,
    u8, u8, u16, u8, u8,
) -> u8;

static ORIGINAL_LIST_REASONS: AtomicUsize = AtomicUsize::new(0);
static GET_LEVEL_COMPONENT: AtomicUsize = AtomicUsize::new(0);
static CAN_SEE: AtomicUsize = AtomicUsize::new(0);
/// The start of the hooked function.
static REASONS: AtomicUsize = AtomicUsize::new(0);
static CANT_SEE_TEXT: AtomicUsize = AtomicUsize::new(0);
static TARGET_CANT_SEE_TEXT: AtomicUsize = AtomicUsize::new(0);

/// Whether any side has had no line of sight yet, for the log. Previews are checked all the time, so
/// this does not count them.
pub static HAS_BLOCKED: AtomicBool = AtomicBool::new(false);

type Position = [f32; 3];

/// An observer as `CAN_SEE` takes it. Components that are left out are looked up by the game.
#[repr(C, align(16))]
struct Observer {
    entity: u64,
    world: usize,
    bound: [usize; 2],
    transform: [usize; 2],
    sight_base: [*const u8; 2],
    ignored_surfaces: [usize; 2],
    sight_data: [usize; 2],
    can_sense: [usize; 2],
    index: i32,
    look_up_components: u8,
}

/// The other side, as `CAN_SEE` takes it.
#[repr(C, align(16))]
struct Observed {
    entity: u64,
    world: usize,
    bound: [usize; 2],
    transform: [usize; 2],
    index: i32,
    look_up_components: u8,
}

/// Stands in for an observer's sight component, so that only line of sight decides.
static HAS_EYES: u8 = 1;

/// Where the game goes on, and the text for it to add there.
#[repr(C)]
#[derive(Clone, Copy)]
struct Step {
    resume: usize,
    text: usize,
}

impl Step {
    fn at(offset: usize, text: usize) -> Self {
        Self { resume: REASONS.load(Ordering::Acquire) + offset, text }
    }

    fn done() -> Self {
        Self::at(REASONS_DONE, 0)
    }
}

/// The arguments of the running call, and what is left to add.
struct Call {
    world: usize,
    level_manager: usize,
    attacker: u64,
    target: u64,
    attacker_position: *const Position,
    target_position: *const Position,
    advantage: *mut u8,
    disadvantage: *mut u8,
    has_list: bool,
    next: Step,
    disadvantage_step: Option<Step>,
}

thread_local! {
    static CURRENT: Cell<*mut Call> = const { Cell::new(std::ptr::null_mut()) };
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn list_reasons(
    world_view: *const usize,
    managers: *const usize,
    attacker: *const u64,
    target: *const u64,
    a5: usize,
    attacker_position: *const Position,
    target_position: *const Position,
    a8: usize,
    a9: usize,
    advantage: *mut u8,
    disadvantage: *mut u8,
    list: usize,
    a13: usize,
) -> u64 {
    let original: ListReasons = std::mem::transmute(ORIGINAL_LIST_REASONS.load(Ordering::Acquire));
    let mut call = Call {
        world: world_view.read(),
        level_manager: managers.add(1).read(),
        attacker: attacker.read(),
        target: target.read(),
        attacker_position,
        target_position,
        advantage,
        disadvantage,
        has_list: list != 0,
        next: Step::done(),
        disadvantage_step: None,
    };
    let outer = CURRENT.replace(&mut call);
    let result = original(
        world_view, managers, attacker, target, a5, attacker_position, target_position, a8, a9,
        advantage, disadvantage, list, a13,
    );
    CURRENT.set(outer);
    result
}

impl Call {
    /// Sets advantage and disadvantage, and works out the texts to add.
    unsafe fn decide(&mut self, attacker_hidden: bool, target_hidden: bool) -> Step {
        let blocked = self.blocked_sides();
        let mut advantage_step = None;
        if blocked.target {
            advantage_step = Some(Step::at(ADD_ADVANTAGE, TARGET_CANT_SEE_TEXT.load(Ordering::Acquire)));
        } else if attacker_hidden && (blocked.attacker || !target_hidden) {
            advantage_step = Some(Step::at(ADD_SHADOWS, 0));
        }
        if blocked.attacker {
            self.disadvantage_step = Some(Step::at(ADD_DISADVANTAGE, CANT_SEE_TEXT.load(Ordering::Acquire)));
        } else if target_hidden && (blocked.target || !attacker_hidden) {
            self.disadvantage_step = Some(Step::at(ADD_TOO_DARK, 0));
        }

        if advantage_step.is_some() {
            self.advantage.write(1);
        }
        if self.disadvantage_step.is_some() {
            self.disadvantage.write(1);
        }
        if !self.has_list {
            return Step::done();
        }
        advantage_step.or_else(|| self.disadvantage_step.take()).unwrap_or_else(Step::done)
    }

    unsafe fn blocked_sides(&self) -> Blocked {
        let Some(level) = self.level() else {
            return Blocked { attacker: false, target: false };
        };
        let attacker = (self.attacker, self.attacker_position);
        let target = (self.target, self.target_position);
        let attacker_blocked = self.is_blocked(level, attacker, target, ANYTHING);
        // The rays can miss an attacker who looks over a low wall, so a wall only counts for the
        // target if it blocks the attacker too.
        let blockers = if attacker_blocked { ANYTHING } else { CLOUDS };
        let target_blocked = self.is_blocked(level, target, attacker, blockers);

        if attacker_blocked || target_blocked {
            HAS_BLOCKED.store(true, Ordering::Relaxed);
        }
        Blocked { attacker: attacker_blocked, target: target_blocked }
    }

    unsafe fn is_blocked(&self, level: Level, from: Side, to: Side, blockers: u16) -> bool {
        let observer = Observer {
            entity: from.0,
            world: self.world,
            bound: [0; 2],
            transform: [0; 2],
            sight_base: [&HAS_EYES, std::ptr::null()],
            ignored_surfaces: [0; 2],
            sight_data: [0; 2],
            can_sense: [0; 2],
            index: NO_INDEX,
            look_up_components: 1,
        };
        let observed = Observed {
            entity: to.0,
            world: self.world,
            bound: [0; 2],
            transform: [0; 2],
            index: NO_INDEX,
            look_up_components: 1,
        };
        let can_see: CanSee = std::mem::transmute(CAN_SEE.load(Ordering::Acquire));
        // In order: use the longest range, also try a point higher up, and do not check the range.
        can_see(&observer, from.1, &observed, to.1, level.cover, level.grid, 1, 1, blockers, 1, 0) == 0
    }

    /// The level that the attacker is in.
    unsafe fn level(&self) -> Option<Level> {
        let get_component: GetLevelComponent = std::mem::transmute(GET_LEVEL_COMPONENT.load(Ordering::Acquire));
        let component = get_component(self.world, self.attacker);
        if component.is_null() || self.level_manager == 0 {
            return None;
        }
        let name = component.add(LEVEL_NAME).cast::<u32>().read();
        let manager = self.level_manager as *const u8;
        let bucket_count = manager.add(BUCKET_COUNT).cast::<u32>().read();
        let buckets = manager.add(BUCKETS).cast::<*const *const u8>().read();
        let mut entry = buckets.add(name.checked_rem(bucket_count)? as usize).read();
        while !entry.is_null() && entry.add(ENTRY_NAME).cast::<u32>().read() != name {
            entry = entry.cast::<*const u8>().read();
        }
        if entry.is_null() {
            return None;
        }
        let level = entry.add(ENTRY_LEVEL).cast::<*const u8>().read();
        if level.is_null() {
            return None;
        }
        let grid = level.add(LEVEL_GRID).cast::<usize>().read();
        let cover = level.add(LEVEL_COVER).cast::<usize>().read();
        (grid != 0 && cover != 0).then_some(Level { grid, cover })
    }
}

/// An entity and where it attacks from or is attacked.
type Side = (u64, *const Position);

const NO_INDEX: i32 = -1;

#[derive(Clone, Copy)]
struct Level {
    grid: usize,
    cover: usize,
}

/// Which sides have no line of sight to the other.
struct Blocked {
    attacker: bool,
    target: bool,
}

/// Called at `COMPARE`.
unsafe extern "system" fn decide(attacker_hidden: u8, target_hidden: u8) -> *const Step {
    let call = &mut *CURRENT.get();
    call.next = call.decide(attacker_hidden != 0, target_hidden != 0);
    &call.next
}

/// Called at `ADVANTAGE_ADDED`.
unsafe extern "system" fn after_advantage() -> *const Step {
    let call = &mut *CURRENT.get();
    call.next = call.disadvantage_step.take().unwrap_or_else(Step::done);
    &call.next
}

/// Code that calls `function` and goes on at the step it returns, with the step's text in rax.
fn take_step(load_arguments: &[u8], function: usize) -> Vec<u8> {
    let mut code = load_arguments.to_vec();
    code.extend([0x48, 0xB8]); // mov rax, function
    code.extend((function as u64).to_le_bytes());
    code.extend([0xFF, 0xD0]); // call rax
    code.extend([0x48, 0x8B, 0x08]); // mov rcx, [rax]
    code.extend([0x48, 0x8B, 0x40, 0x08]); // mov rax, [rax+8]
    code.extend([0xFF, 0xE1]); // jmp rcx
    code
}

/// movzx edx, cl; movzx ecx, al
const HIDDEN_SIDES_TO_ARGUMENTS: [u8; 6] = [0x0F, 0xB6, 0xD1, 0x0F, 0xB6, 0xC8];

pub struct Hooks {
    detours: Vec<Detour>,
}

impl Hooks {
    /// None, with nothing patched, unless every function is found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let haystack = std::slice::from_raw_parts(image, length);
        let reasons = image.add(only_match(haystack, REASONS_SITE)?);
        let can_see = image.add(only_match(haystack, CAN_SEE_SITE)?);
        Self::install_at(reasons, can_see as usize)
    }

    unsafe fn install_at(reasons: *mut u8, can_see: usize) -> Option<Self> {
        let code_at = |offset: usize, length: usize| std::slice::from_raw_parts(reasons.add(offset), length);
        if code_at(COMPARE, COMPARE_CODE.len()) != COMPARE_CODE
            || code_at(ADVANTAGE_ADDED, ADVANTAGE_ADDED_CODE.len()) != ADVANTAGE_ADDED_CODE
            || code_at(GET_LEVEL_CALL, 1) != [CALL_OPCODE]
        {
            return None;
        }
        let distance = reasons.add(GET_LEVEL_CALL + 1).cast::<i32>().read_unaligned();
        let get_level_component = (reasons as usize + GET_LEVEL_CALL + 5).wrapping_add_signed(distance as isize);
        GET_LEVEL_COMPONENT.store(get_level_component, Ordering::Release);
        CAN_SEE.store(can_see, Ordering::Release);
        REASONS.store(reasons as usize, Ordering::Release);
        CANT_SEE_TEXT.store(lasting_text(CANT_SEE), Ordering::Release);
        TARGET_CANT_SEE_TEXT.store(lasting_text(TARGET_CANT_SEE_ATTACKER), Ordering::Release);

        let at_compare = take_step(&HIDDEN_SIDES_TO_ARGUMENTS, decide as *const () as usize);
        let at_compare = win::executable_copy(&at_compare)? as usize;
        let at_advantage_added = take_step(&[], after_advantage as *const () as usize);
        let at_advantage_added = win::executable_copy(&at_advantage_added)? as usize;

        // The entry goes first, because the other two need the call that it notes.
        let mut hooks = Self { detours: Vec::new() };
        let entry = list_reasons as ListReasons as usize;
        hooks.detours.push(Detour::install_at(reasons, REASONS_STOLEN, entry, &ORIGINAL_LIST_REASONS)?);
        for (offset, length, replacement) in [
            (ADVANTAGE_ADDED, ADVANTAGE_ADDED_CODE.len(), at_advantage_added),
            (COMPARE, COMPARE_CODE.len(), at_compare),
        ] {
            let Some(detour) = Detour::replace_at(reasons.add(offset), length, replacement) else {
                hooks.remove();
                return None;
            };
            hooks.detours.push(detour);
        }
        Some(hooks)
    }

    pub fn address(&self) -> usize {
        self.detours[0].address()
    }

    /// Takes the hooks out in the reverse order, so the entry is the last to go.
    pub fn remove(&self) {
        for detour in self.detours.iter().rev() {
            detour.remove();
        }
    }
}

/// The address of a copy that outlives this DLL, in case the game keeps it.
fn lasting_text(text: &str) -> usize {
    Box::leak(text.to_owned().into_boxed_str()).as_ptr() as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use std::sync::Mutex;

    const ATTACKER: u64 = 0x0100_0000_0000_0001;
    const TARGET: u64 = 0x0100_0000_0000_0002;
    const WORLD: usize = 0x1234;
    const GRID: usize = 0x5678;
    const COVER: usize = 0x9abc;
    const LEVEL: u32 = 7;
    const ATTACKER_POSITION: Position = [1.0, 2.0, 3.0];
    const TARGET_POSITION: Position = [4.0, 5.0, 6.0];

    const SHADOWS: &str = "shadows";
    const TOO_DARK: &str = "too dark";
    const CANT_SEE_HANDLE: &str = "h3519226eg7cfdg494egbce3gd0568fb55981";
    const TARGET_CANT_SEE_HANDLE: &str = "h61f1bda4gaf74g4016g959eg13e299b84cae";
    static SHADOWS_TEXT: [u8; 0x25] = *b"shadows                              ";
    static TOO_DARK_TEXT: [u8; 0x25] = *b"too dark                             ";

    /// What stands between the two sides, as the stand-in for `CAN_SEE` answers.
    #[derive(Clone, Copy, Default)]
    struct Scene {
        blocks_attacker: u16,
        blocks_target: u16,
        attacker_hidden: bool,
        target_hidden: bool,
    }
    static SCENE: Mutex<Scene> = Mutex::new(Scene {
        blocks_attacker: 0,
        blocks_target: 0,
        attacker_hidden: false,
        target_hidden: false,
    });
    static ADDED: Mutex<Vec<(&str, String)>> = Mutex::new(Vec::new());

    unsafe extern "system" fn can_see(
        observer: *const Observer,
        from: *const Position,
        observed: *const Observed,
        to: *const Position,
        cover: usize,
        grid: usize,
        _longest_range: u8,
        _try_higher: u8,
        blockers: u16,
        ignore_range: u8,
        _other_range: u8,
    ) -> u8 {
        let (observer, observed) = (&*observer, &*observed);
        assert_eq!((observer.world, observed.world, cover, grid), (WORLD, WORLD, COVER, GRID));
        assert_eq!((observer.look_up_components, observed.look_up_components, ignore_range), (1, 1, 1));
        assert_eq!(observer.sight_base[0].read() & 1, 1);
        let scene = *SCENE.lock().unwrap();
        let blocks = match (observer.entity, observed.entity) {
            (ATTACKER, TARGET) => {
                assert_eq!((*from, *to), (ATTACKER_POSITION, TARGET_POSITION));
                scene.blocks_attacker
            }
            (TARGET, ATTACKER) => {
                assert_eq!((*from, *to), (TARGET_POSITION, ATTACKER_POSITION));
                scene.blocks_target
            }
            other => panic!("unexpected sides {other:x?}"),
        };
        u8::from(blocks & blockers == 0)
    }

    unsafe extern "system" fn hidden_sides() -> u64 {
        let scene = *SCENE.lock().unwrap();
        u64::from(scene.attacker_hidden) | u64::from(scene.target_hidden) << 8
    }

    unsafe fn note(kind: &'static str, text: *const u8) {
        let text = String::from_utf8(std::slice::from_raw_parts(text, 0x25).to_vec()).unwrap();
        ADDED.lock().unwrap().push((kind, text.trim_end().to_owned()));
    }
    unsafe extern "system" fn add_advantage(text: *const u8) {
        note("advantage", text);
    }
    unsafe extern "system" fn add_disadvantage(text: *const u8) {
        note("disadvantage", text);
    }

    fn load_rax(value: usize) -> Vec<u8> {
        [&[0x48, 0xB8][..], &(value as u64).to_le_bytes()].concat()
    }

    fn call(function: usize) -> Vec<u8> {
        [load_rax(function), vec![0xFF, 0xD0]].concat()
    }

    /// A function with the code that the hooks rely on, at the same places as in the game. The
    /// texts are loaded with a relative lea, so they are kept behind the function.
    fn stand_in(level_component: usize) -> Vec<u8> {
        const GET_LEVEL: usize = 0x1000;
        const TEXTS: usize = 0x1040;
        let mut code = vec![0x90; 0x1100];
        let mut put = |at: usize, bytes: &[u8]| code[at..at + bytes.len()].copy_from_slice(bytes);

        // Push everything, make the frame, then go to the code that finds the hidden sides.
        put(0, &[0x48, 0x8B, 0xC4, 0x55, 0x53, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57]);
        put(0xf, &[0x48, 0x81, 0xEC, 0x58, 0x02, 0x00, 0x00]);
        put(0x16, &[0xE9, 0xE5, 0x00, 0x00, 0x00]); // jmp 0x100
        put(GET_LEVEL_CALL, &[CALL_OPCODE]);
        put(GET_LEVEL_CALL + 1, &((GET_LEVEL - GET_LEVEL_CALL - 5) as i32).to_le_bytes());

        let find_hidden = [call(hidden_sides as *const () as usize), vec![0x0F, 0xB6, 0xCC]].concat(); // movzx ecx, ah
        put(0x100, &find_hidden);
        put(COMPARE, &COMPARE_CODE);

        let load_text = |at: usize, text: usize| {
            [&[0x48, 0x8D, 0x05][..], &((text - at - 7) as i32).to_le_bytes()].concat()
        };
        let add = |function: usize| [vec![0x48, 0x8B, 0xC8], call(function)].concat(); // mov rcx, rax
        put(ADD_SHADOWS, &load_text(ADD_SHADOWS, TEXTS));
        put(ADD_ADVANTAGE, &add(add_advantage as *const () as usize));
        put(ADVANTAGE_ADDED, &ADVANTAGE_ADDED_CODE);
        put(ADD_TOO_DARK, &load_text(ADD_TOO_DARK, TEXTS + 0x30));
        put(ADD_DISADVANTAGE, &add(add_disadvantage as *const () as usize));
        put(REASONS_DONE, &[0x48, 0x81, 0xC4, 0x58, 0x02, 0x00, 0x00]);
        put(REASONS_DONE + 7, &[0x41, 0x5F, 0x41, 0x5E, 0x41, 0x5D, 0x41, 0x5C, 0x5F, 0x5E, 0x5B, 0x5D, 0xC3]);

        put(GET_LEVEL, &[load_rax(level_component), vec![0xC3]].concat());
        put(TEXTS, &SHADOWS_TEXT);
        put(TEXTS + 0x30, &TOO_DARK_TEXT);
        code
    }

    /// A level manager that knows one level, and the component that names it.
    struct Levels {
        manager: Vec<usize>,
        component: Vec<u32>,
        _parts: Vec<Vec<usize>>,
    }

    fn levels() -> Levels {
        let mut level = vec![0; 0x20];
        level[LEVEL_GRID / 8] = GRID;
        level[LEVEL_COVER / 8] = COVER;
        let entry = vec![0, LEVEL as usize, level.as_ptr() as usize];
        let mut buckets = vec![0; 5];
        buckets[LEVEL as usize % 5] = entry.as_ptr() as usize;
        let mut manager = vec![0; 0x20];
        manager[BUCKET_COUNT / 8] = buckets.len();
        manager[BUCKETS / 8] = buckets.as_ptr() as usize;
        Levels { manager, component: vec![0, 0, LEVEL, 0], _parts: vec![level, entry, buckets] }
    }

    /// Advantage, disadvantage and the texts that an attack in this scene gets.
    fn attack(function: *const u8, levels: &Levels, scene: Scene, with_list: bool) -> (bool, bool, Vec<(&'static str, String)>) {
        *SCENE.lock().unwrap() = scene;
        ADDED.lock().unwrap().clear();
        let list_reasons: ListReasons = unsafe { std::mem::transmute(function) };
        let managers = [0, levels.manager.as_ptr() as usize];
        let (mut advantage, mut disadvantage) = (0, 0);
        unsafe {
            list_reasons(
                &WORLD, managers.as_ptr(), &ATTACKER, &TARGET, 0, &ATTACKER_POSITION, &TARGET_POSITION,
                0, 0, &mut advantage, &mut disadvantage, usize::from(with_list), 0,
            )
        };
        (advantage != 0, disadvantage != 0, std::mem::take(&mut *ADDED.lock().unwrap()))
    }

    // One test, because the hooks are process wide.
    #[test]
    fn no_line_of_sight_gives_disadvantage_and_advantage() {
        let levels = levels();
        let code = stand_in(levels.component.as_ptr() as usize);
        let function = win::executable_copy(&code).unwrap();
        let hooks = unsafe { Hooks::install_at(function, can_see as CanSee as usize) }.expect("hooks");

        const WALL: u16 = 0x1;
        let clear = Scene::default();
        let advantage = |text: &str| ("advantage", text.to_owned());
        let disadvantage = |text: &str| ("disadvantage", text.to_owned());
        let cases = [
            ("clear view", clear, vec![]),
            ("attacker in the dark", Scene { attacker_hidden: true, ..clear }, vec![advantage(SHADOWS)]),
            ("target in the dark", Scene { target_hidden: true, ..clear }, vec![disadvantage(TOO_DARK)]),
            ("both in the dark", Scene { attacker_hidden: true, target_hidden: true, ..clear }, vec![]),
            (
                "a cloud that only the target sees through",
                Scene { blocks_attacker: CLOUDS, ..clear },
                vec![disadvantage(CANT_SEE_HANDLE)],
            ),
            (
                "a cloud that only the attacker sees through",
                Scene { blocks_target: CLOUDS, ..clear },
                vec![advantage(TARGET_CANT_SEE_HANDLE)],
            ),
            (
                "a cloud between them",
                Scene { blocks_attacker: CLOUDS, blocks_target: CLOUDS, ..clear },
                vec![advantage(TARGET_CANT_SEE_HANDLE), disadvantage(CANT_SEE_HANDLE)],
            ),
            (
                "a wall between them",
                Scene { blocks_attacker: WALL, blocks_target: WALL, ..clear },
                vec![advantage(TARGET_CANT_SEE_HANDLE), disadvantage(CANT_SEE_HANDLE)],
            ),
            ("the attacker looks over a low wall", Scene { blocks_target: WALL, ..clear }, vec![]),
            (
                "a cloud around a hidden target",
                Scene { blocks_attacker: CLOUDS, target_hidden: true, ..clear },
                vec![disadvantage(CANT_SEE_HANDLE)],
            ),
            (
                "a hidden attacker behind a cloud",
                Scene { blocks_target: CLOUDS, attacker_hidden: true, ..clear },
                vec![advantage(TARGET_CANT_SEE_HANDLE)],
            ),
            (
                "no line of sight to the target, which cannot see into the dark",
                Scene { blocks_attacker: CLOUDS, attacker_hidden: true, ..clear },
                vec![advantage(SHADOWS), disadvantage(CANT_SEE_HANDLE)],
            ),
        ];
        for (name, scene, expected) in cases {
            let has = |kind| expected.iter().any(|(expected_kind, _)| *expected_kind == kind);
            let sides = (has("advantage"), has("disadvantage"));
            let without_list = attack(function, &levels, scene, false);
            assert_eq!(without_list, (sides.0, sides.1, vec![]), "{name}, without a list");
            assert_eq!(attack(function, &levels, scene, true), (sides.0, sides.1, expected), "{name}");
        }
        assert!(CURRENT.get().is_null());

        hooks.remove();
        assert_eq!(unsafe { std::slice::from_raw_parts(function, code.len()) }, code);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_sight_functions_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        let reasons = Rva { dx11: 0x1069b30, vulkan: 0x106aba0 };
        let start = game.offset(reasons);
        assert_eq!(game.only_match(REASONS_SITE), start);
        assert_eq!(game.only_match(CAN_SEE_SITE), game.offset(Rva { dx11: 0xfe1ea0, vulkan: 0xfe2f10 }));

        assert_eq!(game.file[start + COMPARE..][..COMPARE_CODE.len()], COMPARE_CODE);
        assert_eq!(game.file[start + ADVANTAGE_ADDED..][..ADVANTAGE_ADDED_CODE.len()], ADVANTAGE_ADDED_CODE);
        let relative = |at: usize, next: usize| {
            let distance = i32::from_le_bytes(game.file[start + at..start + at + 4].try_into().unwrap());
            (game.rva(reasons) + next as u32).wrapping_add_signed(distance)
        };
        assert_eq!(game.file[start + GET_LEVEL_CALL], CALL_OPCODE);
        let get_level = relative(GET_LEVEL_CALL + 1, GET_LEVEL_CALL + 5);
        assert_eq!(get_level, game.rva(Rva { dx11: 0xf24010, vulkan: 0xf25080 }));

        // Both jumps of the replaced comparison, and the lea of each text with the code after it.
        assert_eq!(relative(COMPARE + 4, COMPARE + 8), game.rva(reasons) + REASONS_DONE as u32);
        assert_eq!(relative(ADVANTAGE_ADDED + 1, ADVANTAGE_ADDED + 5), game.rva(reasons) + REASONS_DONE as u32);
        for (load, text) in [
            (ADD_SHADOWS, "he8a17c98gf5ffg46d3g9d8fg8bbde5db260c"),
            (ADD_TOO_DARK, "h417aa2c7gbb63g4e50ga8ceg53dd99b293ba"),
        ] {
            assert_eq!(game.file[start + load..][..3], [0x48, 0x8D, 0x05]);
            let rva = relative(load + 3, load + 7);
            let at = game.offset(Rva { dx11: rva, vulkan: rva });
            assert_eq!(game.file[at..at + text.len()], *text.as_bytes());
            assert_eq!(game.file[start + load + 7..][..4], [0x48, 0x89, 0x45, 0x30], "keeps the text from rax");
        }
    }
}
