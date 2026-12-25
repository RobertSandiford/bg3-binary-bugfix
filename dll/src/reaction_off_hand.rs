//! Attacks started by UseAttack() and UseSpell() never strike with the off-hand.
//!
//! The game picks the dual wield animation, whose events make the off-hand strike, from the dual
//! wield toggle alone. Both functors cast through the REACTION status, which marks the cast as a
//! reaction. While the game works on such a cast, its caster seems to have no dual wield state.

use crate::detour::Detour;
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Starts the prepare animation. Takes the dual wield state as an argument.
pub const PREPARE_SITE: &str = "48 89 5C 24 08 55 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 80 FD FF FF \
    48 81 EC 80 03 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 85 70 02 00 00 48 89 54 24 40 48 8B F9";
/// `TriggerCastAnimationEvent`: starts the cast animation.
pub const ANIMATE_SITE: &str = "40 55 53 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 68 FC FF FF \
    48 81 EC C8 04 00 00 48 8B 05 ?? ?? ?? ??";
/// Ends the cast animation.
pub const END_SITE: &str = "40 53 55 56 57 48 81 EC C8 01 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 \
    48 89 84 24 B0 01 00 00 49 8B D8";
/// Rolls the attacks that the cast's animation events will need.
pub const ROLL_SITE: &str = "48 89 5C 24 08 55 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 A0 F4 FF FF \
    48 81 EC 60 0C 00 00 48 8B 05 ?? ?? ?? ??";
/// Counts the events a cast should get.
pub const EXPECT_SITE: &str = "48 89 5C 24 08 55 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 30 F9 FF FF \
    48 81 EC D0 07 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 85 C0 06 00 00 4D 8B F1 4D 8B E8 4C 8B D2";
/// Checks whether the cast's animation has a certain event.
pub const CHECK_SITE: &str = "48 89 5C 24 08 55 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 40 F9 FF FF \
    48 81 EC C0 07 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 85 B0 06 00 00 49 8B F9 4C 89 44 24 48";
/// Sends every event at once for a cast without an animation, on the server.
pub const SERVER_EVENTS_SITE: &str = "48 89 5C 24 08 48 89 6C 24 10 48 89 74 24 18 57 41 54 41 55 41 56 \
    41 57 48 83 EC 50 4D 8B F9 4D 8B E0";
/// The same on the client.
pub const CLIENT_EVENTS_SITE: &str = "48 89 5C 24 10 48 89 6C 24 18 48 89 74 24 20 48 89 4C 24 08 57 41 \
    54 41 55 41 56 41 57 48 83 EC 50 4D 8B F1 4D 8B F8 48 8B EA 49 8B 59 50";

/// Where `END_SITE` calls the lookup of a character's dual wield state. The lookup is one of many
/// functions that differ only in an address, so its own bytes cannot identify it.
const LOOK_UP_CALL: usize = 0x49;
const LOOK_UP_CALL_OPCODE: u8 = 0xE8;

// Offsets in a cast, the same on server and client apart from the caster.
const SERVER_CASTER: usize = 0x8;
const CLIENT_CASTER: usize = 0x0;
const SPELL_ID: usize = 0x10;
const SPELL_NAME: usize = 0x40;
const SERVER_GUID: usize = 0xa0;
const CLIENT_GUID: usize = 0x90;
/// The cast options follow the spell name.
const OPTIONS_AFTER_NAME: usize = 0x8;
const IS_REACTION: u32 = 0x8;

/// Where the arguments of the event functions keep their cast.
const SERVER_CAST: usize = 0x60;
const CLIENT_CAST: usize = 0x50;

/// An animation request, of which the dual wield flag is one byte.
type AnimationRequest = [u8; 0x30];
const REQUEST_DUAL_WIELDING: usize = 0x2c;

// Offsets in the dual wield state.
const MELEE_TOGGLE: usize = 0;
const RANGED_TOGGLE: usize = 3;

const NO_ENTITY: u64 = 0xffc0_0000_0000_0000;

thread_local! {
    /// The caster of the reaction cast that this thread is working on.
    static REACTING_CASTER: Cell<u64> = const { Cell::new(NO_ENTITY) };
}
/// How many times the toggle was on and left out for a reaction.
pub static LEFT_OUT: AtomicUsize = AtomicUsize::new(0);

/// Runs the game's code for a cast, without the caster's dual wield state if it is a reaction.
unsafe fn handle_cast(caster: *const u64, spell_name: *const u8, run: impl FnOnce() -> u64) -> u64 {
    let reacting = if is_reaction(spell_name) { caster.read() } else { NO_ENTITY };
    let outer = REACTING_CASTER.replace(reacting);
    let result = run();
    REACTING_CASTER.set(outer);
    result
}

unsafe fn is_reaction(spell_name: *const u8) -> bool {
    spell_name.add(OPTIONS_AFTER_NAME).cast::<u32>().read() & IS_REACTION != 0
}

type LookUp = unsafe extern "system" fn(usize, u64) -> *const u8;
static ORIGINAL_LOOK_UP: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn look_up_dual_wield_state(world: usize, character: u64) -> *const u8 {
    let original: LookUp = std::mem::transmute(ORIGINAL_LOOK_UP.load(Ordering::Acquire));
    let state = original(world, character);
    if character == NO_ENTITY || REACTING_CASTER.get() != character {
        return state;
    }
    if !state.is_null() && (state.add(MELEE_TOGGLE).read() != 0 || state.add(RANGED_TOGGLE).read() != 0) {
        LEFT_OUT.fetch_add(1, Ordering::Relaxed);
    }
    std::ptr::null()
}

type Prepare = unsafe extern "system" fn(*const u8, usize, usize, *const u8, *const u8, usize, usize) -> u64;
static ORIGINAL_PREPARE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn prepare(
    dual_wield_state: *const u8,
    animations: usize,
    spells: usize,
    spell_name: *const u8,
    cast_guid: *const u8,
    caster: usize,
    flag: usize,
) -> u64 {
    let original: Prepare = std::mem::transmute(ORIGINAL_PREPARE.load(Ordering::Acquire));
    // A spell preview also comes here, with a name and guid that are not in a cast.
    let name_to_guid = (cast_guid as usize).wrapping_sub(spell_name as usize);
    let is_cast = [SERVER_GUID - SPELL_NAME, CLIENT_GUID - SPELL_NAME].contains(&name_to_guid);
    let state = if is_cast && is_reaction(spell_name) { std::ptr::null() } else { dual_wield_state };
    original(state, animations, spells, spell_name, cast_guid, caster, flag)
}

type Animate = unsafe extern "system" fn(
    usize, usize, usize, usize, usize, *const u8, *const AnimationRequest, *const u64,
    usize, usize, usize, usize, usize,
) -> u64;
static ORIGINAL_ANIMATE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn animate(
    world: usize,
    animations: usize,
    spells: usize,
    a4: usize,
    a5: usize,
    spell_id: *const u8,
    request: *const AnimationRequest,
    caster: *const u64,
    a9: usize,
    a10: usize,
    a11: usize,
    a12: usize,
    a13: usize,
) -> u64 {
    let original: Animate = std::mem::transmute(ORIGINAL_ANIMATE.load(Ordering::Acquire));
    let spell_name = spell_id.add(SPELL_NAME - SPELL_ID);
    let mut request = request.read();
    if is_reaction(spell_name) {
        request[REQUEST_DUAL_WIELDING] = 0;
    }
    handle_cast(caster, spell_name, || {
        original(world, animations, spells, a4, a5, spell_id, &request, caster, a9, a10, a11, a12, a13)
    })
}

type End = unsafe extern "system" fn(usize, *const u64, usize, usize, *const u8) -> u64;
static ORIGINAL_END: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn end(
    animations: usize,
    caster: *const u64,
    world: usize,
    spells: usize,
    spell_name: *const u8,
) -> u64 {
    let original: End = std::mem::transmute(ORIGINAL_END.load(Ordering::Acquire));
    handle_cast(caster, spell_name, || original(animations, caster, world, spells, spell_name))
}

/// A replacement for a function that has the cast inside one of its arguments.
macro_rules! cast_function {
    ($name:ident, $original:ident, ($($argument:ident),+), $holder:ident + $cast:ident, $caster:ident) => {
        static $original: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "system" fn $name($($argument: usize),+) -> u64 {
            let original: unsafe extern "system" fn($(cast_function!(@type $argument)),+) -> u64 =
                std::mem::transmute($original.load(Ordering::Acquire));
            let cast = (($holder + $cast) as *const *const u8).read();
            handle_cast(cast.add($caster).cast(), cast.add(SPELL_NAME), || original($($argument),+))
        }
    };
    (@type $argument:ident) => { usize };
}

cast_function!(roll, ORIGINAL_ROLL, (a, b, c, d, e, f, g), d + SERVER_CAST, SERVER_CASTER);
cast_function!(expect, ORIGINAL_EXPECT, (a, b, c, d, e, f, g), c + SERVER_CAST, SERVER_CASTER);
cast_function!(check, ORIGINAL_CHECK, (a, b, c, d, e, f), e + SERVER_CAST, SERVER_CASTER);
cast_function!(server_events, ORIGINAL_SERVER_EVENTS, (a, b, c, d, e, f, g), d + SERVER_CAST, SERVER_CASTER);
cast_function!(client_events, ORIGINAL_CLIENT_EVENTS, (a, b, c, d, e, f, g), d + CLIENT_CAST, CLIENT_CASTER);

pub struct Hooks {
    detours: Vec<Detour>,
}

impl Hooks {
    /// None, with nothing patched, unless every function is found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let functions: [(&str, usize, usize, &AtomicUsize); 8] = [
            (END_SITE, 12, end as End as usize, &ORIGINAL_END),
            (PREPARE_SITE, 16, prepare as Prepare as usize, &ORIGINAL_PREPARE),
            (ANIMATE_SITE, 13, animate as Animate as usize, &ORIGINAL_ANIMATE),
            (ROLL_SITE, 16, roll as *const () as usize, &ORIGINAL_ROLL),
            (EXPECT_SITE, 16, expect as *const () as usize, &ORIGINAL_EXPECT),
            (CHECK_SITE, 16, check as *const () as usize, &ORIGINAL_CHECK),
            (SERVER_EVENTS_SITE, 15, server_events as *const () as usize, &ORIGINAL_SERVER_EVENTS),
            (CLIENT_EVENTS_SITE, 15, client_events as *const () as usize, &ORIGINAL_CLIENT_EVENTS),
        ];
        let mut hooks = Self { detours: Vec::new() };
        for (site, stolen, replacement, original) in functions {
            let Some(detour) = Detour::install(image, length, site, stolen, replacement, original) else {
                hooks.remove();
                return None;
            };
            hooks.detours.push(detour);
        }
        let look_up = called_at(hooks.detours[0].address() + LOOK_UP_CALL).and_then(|function| {
            let replacement = look_up_dual_wield_state as LookUp as usize;
            Detour::install_at(function as *mut u8, 13, replacement, &ORIGINAL_LOOK_UP)
        });
        let Some(look_up) = look_up else {
            hooks.remove();
            return None;
        };
        hooks.detours.push(look_up);
        Some(hooks)
    }

    pub fn addresses(&self) -> impl Iterator<Item = usize> + '_ {
        self.detours.iter().map(Detour::address)
    }

    pub fn remove(&self) {
        for detour in &self.detours {
            detour.remove();
        }
    }
}

/// The function that the call instruction at this address calls.
unsafe fn called_at(call: usize) -> Option<usize> {
    if (call as *const u8).read() != LOOK_UP_CALL_OPCODE {
        return None;
    }
    let distance = ((call + 1) as *const i32).read_unaligned();
    Some((call + 5).wrapping_add_signed(distance as isize))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use crate::win;
    use std::sync::Mutex;

    /// The start of the dual wield state lookup, then one that returns `TOGGLED_ON`.
    const LOOK_UP_START: &str = "48 89 5C 24 18 56 48 81 EC 80 00 00 00 48 8B 05 00 00 00 00 48 33 C4";
    const LOOK_UP_END: &str = "48 81 C4 80 00 00 00 5E 48 8B 5C 24 18 C3";
    /// `END_SITE` up to its lookup call: keep the caster and the world, then load both.
    const END_TO_CALL: &str = "48 8B F2 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 \
        90 90 90 90 90 90 90 90 48 8B 16 48 8B 0B E8";

    const POP_ALL: &str = "41 5F 41 5E 41 5D 41 5C 5F 5E 5D 48 8B 5C 24 08 C3";
    const REQUEST_TO_RCX: &str = "48 8B 8C 24 40 05 00 00";

    const CASTER: u64 = 0x0100_0000_0000_0001;
    const BYSTANDER: u64 = 0x0100_0000_0000_0002;
    static TOGGLED_ON: [u8; 8] = [1, 0, 0, 1, 0, 0, 0, 0];

    const ORDINARY: u32 = 0x4_0000;
    const REACTION: u32 = 0x4_0008;

    /// What a stand-in function saw.
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    struct Seen {
        caster_dual_wields: bool,
        bystander_dual_wields: bool,
        first_argument: usize,
        last_argument: usize,
        request_flag: u8,
    }
    const LAST_ARGUMENT: usize = 0x1A57;
    static LOOK_UP: AtomicUsize = AtomicUsize::new(0);
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

    /// Called by every stand-in, with its first argument or, for `ANIMATE_SITE`, its request. Then
    /// where its last argument is.
    unsafe extern "system" fn record(first_argument: usize, last_argument: *const usize) {
        let look_up: LookUp = std::mem::transmute(LOOK_UP.load(Ordering::Acquire));
        *SEEN.lock().unwrap() = Some(Seen {
            caster_dual_wields: !look_up(0, CASTER).is_null(),
            bystander_dual_wields: !look_up(0, BYSTANDER).is_null(),
            first_argument,
            last_argument: last_argument.read(),
            request_flag: 0,
        });
    }

    unsafe extern "system" fn record_request(request: *const AnimationRequest, last_argument: *const usize) {
        record(0, last_argument);
        let flag = (*request)[REQUEST_DUAL_WIELDING];
        SEEN.lock().unwrap().as_mut().unwrap().request_flag = flag;
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap_or(0)).collect()
    }

    fn call(function: usize) -> Vec<u8> {
        [&[0x48, 0xB8][..], &(function as u64).to_le_bytes(), &[0xFF, 0xD0]].concat()
    }

    /// Points rdx at an argument on the stack, for a function whose prologue moved rsp by `frame`.
    fn point_to_argument(number: usize, frame: usize) -> Vec<u8> {
        let distance = (frame + 8 * number) as u32;
        [&[0x48, 0x8D, 0x94, 0x24][..], &distance.to_le_bytes()].concat()
    }

    /// Where each stand-in is in the code, in the order they are added.
    struct StandIns {
        code: Vec<u8>,
        starts: Vec<usize>,
    }

    impl StandIns {
        fn add(&mut self, parts: &[&[u8]]) {
            self.starts.push(self.code.len());
            self.code.extend(parts.concat());
        }
    }

    /// The lookup, then the hooked functions in the order `Hooks::install` lists them.
    fn stand_ins() -> StandIns {
        let call_record = call(record as unsafe extern "system" fn(_, _) as usize);
        let record = |last, frame| [point_to_argument(last, frame), call_record.clone()].concat();
        let record_request = call(record_request as unsafe extern "system" fn(_, _) as usize);
        let load_state = [&[0x48, 0xB8][..], &(TOGGLED_ON.as_ptr() as u64).to_le_bytes()].concat();
        let mut made = StandIns { code: Vec::new(), starts: Vec::new() };
        made.add(&[&bytes(LOOK_UP_START), &load_state, &bytes(LOOK_UP_END)]);

        let end_start = made.code.len();
        let to_look_up = -((end_start + LOOK_UP_CALL + 5) as i32);
        made.add(&[
            &bytes(END_SITE), &bytes(END_TO_CALL), &to_look_up.to_le_bytes(), &record(5, 0x1e8),
            &bytes("48 81 C4 C8 01 00 00 5F 5E 5D 5B C3"),
        ]);
        made.add(&[&bytes(PREPARE_SITE), &record(7, 0x3b8), &bytes("48 81 C4 80 03 00 00"), &bytes(POP_ALL)]);
        made.add(&[
            &bytes(ANIMATE_SITE), &bytes(REQUEST_TO_RCX), &point_to_argument(13, 0x508), &record_request,
            &bytes("48 81 C4 C8 04 00 00 41 5F 41 5E 41 5D 41 5C 5F 5E 5B 5D C3"),
        ]);
        made.add(&[&bytes(ROLL_SITE), &record(7, 0xc98), &bytes("48 81 C4 60 0C 00 00"), &bytes(POP_ALL)]);
        made.add(&[&bytes(EXPECT_SITE), &record(7, 0x808), &bytes("48 81 C4 D0 07 00 00"), &bytes(POP_ALL)]);
        made.add(&[&bytes(CHECK_SITE), &record(6, 0x7f8), &bytes("48 81 C4 C0 07 00 00"), &bytes(POP_ALL)]);
        made.add(&[
            &bytes(SERVER_EVENTS_SITE), &record(7, 0x78),
            &bytes("48 83 C4 50 41 5F 41 5E 41 5D 41 5C 5F 48 8B 5C 24 08 48 8B 6C 24 10 48 8B 74 24 18 C3"),
        ]);
        made.add(&[
            &bytes(CLIENT_EVENTS_SITE), &record(7, 0x78),
            &bytes("48 83 C4 50 41 5F 41 5E 41 5D 41 5C 5F 48 8B 5C 24 10 48 8B 6C 24 18 48 8B 74 24 20 C3"),
        ]);
        made
    }

    #[repr(align(8))]
    struct Memory([u8; 0x100]);

    fn cast(caster_at: usize, options: u32) -> Memory {
        let mut cast = Memory([0; 0x100]);
        cast.0[caster_at..caster_at + 8].copy_from_slice(&CASTER.to_le_bytes());
        let options_at = SPELL_NAME + OPTIONS_AFTER_NAME;
        cast.0[options_at..options_at + 4].copy_from_slice(&options.to_le_bytes());
        cast
    }

    /// An argument that points to a cast.
    fn holder(at: usize, cast: &Memory) -> Memory {
        let mut holder = Memory([0; 0x100]);
        holder.0[at..at + 8].copy_from_slice(&(cast.0.as_ptr() as u64).to_le_bytes());
        holder
    }

    /// Calls each hooked function for a cast with these options and returns what each one saw.
    unsafe fn run_all(functions: &[usize], options: u32) -> Vec<(&'static str, Seen)> {
        let server = cast(SERVER_CASTER, options);
        let client = cast(CLIENT_CASTER, options);
        let (server_holder, client_holder) = (holder(SERVER_CAST, &server), holder(CLIENT_CAST, &client));
        let held = server_holder.0.as_ptr() as usize;
        let on_server = |offset: usize| server.0.as_ptr().add(offset);
        let on_client = |offset: usize| client.0.as_ptr().add(offset);
        let spare = Memory([0; 0x100]);
        let spare = spare.0.as_ptr() as usize;
        let toggled_on = TOGGLED_ON.as_ptr();
        let mut request: AnimationRequest = [0; 0x30];
        request[REQUEST_DUAL_WIELDING] = 1;

        type Seven = unsafe extern "system" fn(usize, usize, usize, usize, usize, usize, usize) -> u64;
        let seven = |index: usize| std::mem::transmute::<usize, Seven>(functions[index]);
        let end: End = std::mem::transmute(functions[0]);
        let prepare: Prepare = std::mem::transmute(functions[1]);
        let animate: Animate = std::mem::transmute(functions[2]);

        let mut results = Vec::new();
        let mut note = |name, last_argument| {
            let seen = SEEN.lock().unwrap().take().expect(name);
            assert_eq!(seen.last_argument, last_argument, "{name}: the last argument");
            results.push((name, seen));
        };
        end(0, on_server(SERVER_CASTER).cast(), spare, 0, on_server(SPELL_NAME));
        note("end", on_server(SPELL_NAME) as usize);
        prepare(toggled_on, 0, 0, on_server(SPELL_NAME), on_server(SERVER_GUID), 0, LAST_ARGUMENT);
        note("prepare on the server", LAST_ARGUMENT);
        prepare(toggled_on, 0, 0, on_client(SPELL_NAME), on_client(CLIENT_GUID), 0, LAST_ARGUMENT);
        note("prepare on the client", LAST_ARGUMENT);
        let caster = on_server(SERVER_CASTER).cast();
        animate(0, 0, 0, 0, 0, on_server(SPELL_ID), &request, caster, 0, 0, 0, 0, LAST_ARGUMENT);
        note("animate", LAST_ARGUMENT);
        seven(3)(0, 0, 0, held, 0, 0, LAST_ARGUMENT);
        note("roll", LAST_ARGUMENT);
        seven(4)(0, 0, held, 0, 0, 0, LAST_ARGUMENT);
        note("expect", LAST_ARGUMENT);
        seven(5)(0, 0, 0, 0, held, LAST_ARGUMENT, 0);
        note("check", LAST_ARGUMENT);
        seven(6)(0, 0, 0, held, 0, 0, LAST_ARGUMENT);
        note("server events", LAST_ARGUMENT);
        seven(7)(0, 0, 0, client_holder.0.as_ptr() as usize, 0, 0, LAST_ARGUMENT);
        note("client events", LAST_ARGUMENT);
        results
    }

    // One test, because the hooks are process wide.
    #[test]
    fn a_reaction_never_strikes_with_the_off_hand() {
        let made = stand_ins();
        let image = win::executable_copy(&made.code).unwrap();
        let addresses: Vec<usize> = made.starts.iter().map(|start| image as usize + start).collect();
        LOOK_UP.store(addresses[0], Ordering::Release);
        let hooks = unsafe { Hooks::install(image, made.code.len()) }.expect("hooks");
        let hooked: Vec<usize> = hooks.addresses().collect();
        assert_eq!(hooked[..8], addresses[1..]);
        assert_eq!(hooked[8], addresses[0], "the lookup");

        let state = TOGGLED_ON.as_ptr() as usize;
        for (name, seen) in unsafe { run_all(&addresses[1..], ORDINARY) } {
            assert!(seen.caster_dual_wields, "{name}: an ordinary attack keeps its off-hand strike");
            if name.starts_with("prepare") {
                assert_eq!(seen.first_argument, state, "{name}");
            }
            assert_eq!(seen.request_flag, u8::from(name == "animate"), "{name}");
        }
        assert_eq!(LEFT_OUT.load(Ordering::Relaxed), 0);

        for (name, seen) in unsafe { run_all(&addresses[1..], REACTION) } {
            if name.starts_with("prepare") {
                assert_eq!(seen.first_argument, 0, "{name}");
            } else {
                assert!(!seen.caster_dual_wields, "{name}: the reaction would use the off-hand");
            }
            assert!(seen.bystander_dual_wields, "{name}: someone else's toggle is untouched");
            assert_eq!(seen.request_flag, 0, "{name}");
        }
        assert!(LEFT_OUT.load(Ordering::Relaxed) > 0);

        // A preview's name is followed by something other than cast options.
        let preview = cast(SERVER_CASTER, REACTION);
        let elsewhere = Memory([0; 0x100]);
        let prepare: Prepare = unsafe { std::mem::transmute(addresses[2]) };
        unsafe { prepare(TOGGLED_ON.as_ptr(), 0, 0, preview.0.as_ptr().add(SPELL_NAME), elsewhere.0.as_ptr(), 0, 0) };
        assert_eq!(SEEN.lock().unwrap().take().unwrap().first_argument, state, "a preview is untouched");

        let look_up: LookUp = unsafe { std::mem::transmute(addresses[0]) };
        assert!(!unsafe { look_up(0, CASTER) }.is_null(), "nothing is hidden once the cast is handled");

        hooks.remove();
        assert_eq!(unsafe { std::slice::from_raw_parts(image, made.code.len()) }, made.code);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_cast_functions_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        let expected = [
            (END_SITE, Rva { dx11: 0x4209270, vulkan: 0x423fae0 }),
            (PREPARE_SITE, Rva { dx11: 0x4208010, vulkan: 0x423e880 }),
            (ANIMATE_SITE, Rva { dx11: 0x4208400, vulkan: 0x423ec70 }),
            (ROLL_SITE, Rva { dx11: 0x37cfe80, vulkan: 0x37cfdb0 }),
            (EXPECT_SITE, Rva { dx11: 0x37bdba0, vulkan: 0x37bdad0 }),
            (CHECK_SITE, Rva { dx11: 0x35de290, vulkan: 0x35de1c0 }),
            (SERVER_EVENTS_SITE, Rva { dx11: 0x37baf80, vulkan: 0x37baeb0 }),
            (CLIENT_EVENTS_SITE, Rva { dx11: 0x4240ce0, vulkan: 0x4277550 }),
        ];
        for (site, rva) in expected {
            assert_eq!(game.only_match(site), game.offset(rva), "{site}");
        }

        let call = game.offset(expected[0].1) + LOOK_UP_CALL;
        assert_eq!(game.file[call], LOOK_UP_CALL_OPCODE);
        let distance = i32::from_le_bytes(game.file[call + 1..call + 5].try_into().unwrap());
        let next_instruction = game.rva(expected[0].1) + LOOK_UP_CALL as u32 + 5;
        let look_up = Rva { dx11: 0xb22570, vulkan: 0xb23610 };
        assert_eq!(next_instruction.wrapping_add_signed(distance), game.rva(look_up));
        let start = game.offset(look_up);
        assert_eq!(game.file[start..start + 13], bytes(LOOK_UP_START)[..13]);
    }
}
