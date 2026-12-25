//! Shows every bonus on the dice screen of a dialog roll.
//!
//! The screen shows the cards of a list one after the other. The game starts this before the list has
//! any cards. Making the cards starts it over, but not once it has completed, 0.2 seconds later: after
//! a slow frame, the cards stayed invisible. Now a sequence that showed nothing starts over then too.

use crate::detour::{call_target, only_match, Detour};
#[cfg(feature = "dev-tools")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// Shows the next card. Called by a timer.
const PLAY_NEXT_SITE: &str = "48 89 5C 24 10 48 89 6C 24 18 48 89 74 24 20 57 41 54 41 55 41 56 41 57 48 81 EC C0 00 00 00 \
     48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 84 24 B8 00 00 00 4C 8B F9 48 89 4C 24 70 80 B9 18 01 00 00 00";
const PLAY_NEXT_STOLEN: usize = 15;

/// Called when the generator of a list's cards starts and finishes making them.
const CARDS_CHANGED_SITE: &str = "48 89 5C 24 10 56 48 83 EC 20 48 8B D9 48 81 C1 D0 00 00 00 E8 ?? ?? ?? ?? \
     48 8B F0 48 85 C0 0F 84 ?? ?? ?? ?? 48 8B C8 E8 ?? ?? ?? ?? 48 8B C8 E8 ?? ?? ?? ?? 83 F8 02";
const CARDS_CHANGED_STOLEN: usize = 13;
const GET_GENERATOR_CALL: usize = 40;
const GET_VIEW_CALL: usize = 70;

/// Plays a sequence from its first card. Does nothing while the sequence's timer runs.
pub const START_SITE: &str = "48 89 5C 24 18 48 89 74 24 20 57 48 83 EC 70 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 44 24 68 \
     48 8B F2 48 8B F9 83 B9 08 01 00 00 FF";

pub mod sequence {
    pub const LIST: usize = 0xE0;
    pub const NEXT_CARD: usize = 0x110;
    pub const LAST_PLAYED: usize = 0x114;
    pub const IS_ATTACHED: usize = 0x118;
}

pub mod generator {
    pub const ENTRIES: usize = 0x20;
    pub const ENTRY_COUNT: usize = 0x28;
    pub const STATUS: usize = 0x48;
    pub const CARDS_ARE_MADE: i32 = 2;
}

/// What a generator knows about one item of its list.
#[repr(C)]
pub struct Entry {
    pub is_used: i32,
    pub item: usize,
    pub card: usize,
}

pub const ELEMENT_FLAGS: usize = 0x118;
pub const IS_VISIBLE: u32 = 1 << 23;

#[cfg(feature = "dev-tools")]
pub static ENABLED: AtomicBool = AtomicBool::new(true);
/// How often a sequence that showed nothing was started over.
pub static STARTED_OVER: AtomicU32 = AtomicU32::new(0);

static PLAY_NEXT: AtomicUsize = AtomicUsize::new(0);
static CARDS_CHANGED: AtomicUsize = AtomicUsize::new(0);
static START: AtomicUsize = AtomicUsize::new(0);
static GET_GENERATOR: AtomicUsize = AtomicUsize::new(0);
static GET_VIEW: AtomicUsize = AtomicUsize::new(0);

type PlayNext = unsafe extern "system" fn(usize) -> usize;
type CardsChanged = unsafe extern "system" fn(usize);
type Start = unsafe extern "system" fn(usize, usize);
type Getter = unsafe extern "system" fn(usize) -> usize;

pub struct Hooks([Detour; 2]);

impl Hooks {
    /// None if a function was not found; nothing stays patched then.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let game = std::slice::from_raw_parts(image, length);
        let cards_changed_site = image.add(only_match(game, CARDS_CHANGED_SITE)?);
        GET_GENERATOR.store(call_target(cards_changed_site.add(GET_GENERATOR_CALL))?, Ordering::Release);
        GET_VIEW.store(call_target(cards_changed_site.add(GET_VIEW_CALL))?, Ordering::Release);
        START.store(image as usize + only_match(game, START_SITE)?, Ordering::Release);

        let replacement = play_next as PlayNext as usize;
        let play_hook = Detour::install(image, length, PLAY_NEXT_SITE, PLAY_NEXT_STOLEN, replacement, &PLAY_NEXT)?;
        let replacement = cards_changed as CardsChanged as usize;
        match Detour::install_at(cards_changed_site, CARDS_CHANGED_STOLEN, replacement, &CARDS_CHANGED) {
            Some(changed_hook) => Some(Self([play_hook, changed_hook])),
            None => {
                play_hook.remove();
                None
            }
        }
    }

    pub fn addresses(&self) -> [usize; 2] {
        [self.0[0].address(), self.0[1].address()]
    }

    pub fn remove(&self) {
        for hook in &self.0 {
            hook.remove();
        }
    }
}

/// For a sequence whose timer still runs when its cards are made.
unsafe extern "system" fn play_next(sequence: usize) -> usize {
    if is_enabled() && has_missed_its_cards(sequence) {
        *((sequence + sequence::NEXT_CARD) as *mut i32) = 0;
        STARTED_OVER.fetch_add(1, Ordering::Relaxed);
    }
    let original: PlayNext = std::mem::transmute(PLAY_NEXT.load(Ordering::Acquire));
    original(sequence)
}

/// For a sequence whose timer has stopped by then.
unsafe extern "system" fn cards_changed(sequence: usize) {
    let original: CardsChanged = std::mem::transmute(CARDS_CHANGED.load(Ordering::Acquire));
    original(sequence);
    if is_enabled() && has_missed_its_cards(sequence) {
        let get_view: Getter = std::mem::transmute(GET_VIEW.load(Ordering::Acquire));
        let view = get_view(sequence);
        let start: Start = std::mem::transmute(START.load(Ordering::Acquire));
        start(sequence, view);
        if !has_missed_its_cards(sequence) {
            STARTED_OVER.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn is_enabled() -> bool {
    #[cfg(feature = "dev-tools")]
    return ENABLED.load(Ordering::Relaxed);
    #[cfg(not(feature = "dev-tools"))]
    true
}

/// True if the sequence has run without showing a card, and there is a card it can show now.
unsafe fn has_missed_its_cards(sequence: usize) -> bool {
    let list = *((sequence + sequence::LIST) as *const usize);
    let is_attached = *((sequence + sequence::IS_ATTACHED) as *const u8) != 0;
    let has_run = *((sequence + sequence::NEXT_CARD) as *const i32) > 0;
    let has_played = *((sequence + sequence::LAST_PLAYED) as *const i32) >= 0;
    is_attached && list != 0 && has_run && !has_played && has_visible_card(list)
}

unsafe fn has_visible_card(list: usize) -> bool {
    let generator = generator_of(list);
    if generator == 0 || *((generator + generator::STATUS) as *const i32) != generator::CARDS_ARE_MADE {
        return false;
    }
    let count = *((generator + generator::ENTRY_COUNT) as *const u32) as usize;
    let entries = *((generator + generator::ENTRIES) as *const *const Entry);
    (0..count)
        .map(|index| &*entries.add(index))
        .any(|entry| entry.is_used != 0 && entry.card != 0 && is_visible(entry.card))
}

unsafe fn is_visible(element: usize) -> bool {
    *((element + ELEMENT_FLAGS) as *const u32) & IS_VISIBLE != 0
}

/// The object that makes the cards of a list, once `Hooks` are installed.
pub unsafe fn generator_of(list: usize) -> usize {
    let get_generator: Getter = std::mem::transmute(GET_GENERATOR.load(Ordering::Acquire));
    get_generator(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use crate::win;

    const TIMER: usize = 0x108;
    const NO_TIMER: i32 = -1;
    const VIEW: usize = 0x1234;

    unsafe fn field(object: usize, offset: usize) -> *mut i32 {
        (object + offset) as *mut i32
    }

    /// As the game: plays the first card if it is next, else only counts on.
    unsafe extern "system" fn play_a_card(sequence: usize) -> usize {
        let next = field(sequence, sequence::NEXT_CARD);
        if *next == 0 && has_visible_card(*((sequence + sequence::LIST) as *const usize)) {
            *field(sequence, sequence::LAST_PLAYED) = 0;
        }
        *next += 1;
        200
    }

    unsafe extern "system" fn start_over(sequence: usize, view: usize) {
        assert_eq!(view, VIEW);
        if *field(sequence, TIMER) == NO_TIMER {
            *field(sequence, sequence::NEXT_CARD) = 0;
            play_a_card(sequence);
        }
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap_or(0)).collect()
    }

    fn call(function: usize) -> Vec<u8> {
        [bytes("48 B8"), (function as u64).to_le_bytes().to_vec(), bytes("FF D0")].concat()
    }

    /// The start of each of the game's functions, then what it does in the test.
    fn stand_in() -> Vec<u8> {
        let play_next = [
            bytes(PLAY_NEXT_SITE),
            call(play_a_card as *const () as usize),
            bytes("48 81 C4 C0 00 00 00 41 5F 41 5E 41 5D 41 5C 5F"),
            bytes("48 8B 5C 24 10 48 8B 6C 24 18 48 8B 74 24 20 C3"),
        ]
        .concat();
        let start = [
            bytes(START_SITE),
            call(start_over as *const () as usize),
            bytes("48 83 C4 70 5F 48 8B 5C 24 18 48 8B 74 24 20 C3"),
        ]
        .concat();
        [play_next, start, cards_changed_stand_in()].concat()
    }

    /// Returns without starting over, as the game's does for a completed sequence.
    fn cards_changed_stand_in() -> Vec<u8> {
        let mut code = [bytes(CARDS_CHANGED_SITE), bytes("48 83 C4 20 5E 48 8B 5C 24 10 C3")].concat();
        code.resize(GET_VIEW_CALL + 5, 0xCC);
        for (call, getter) in [
            (20, "48 8B 41 10 C3"),                 // the list: mov rax, [rcx+0x10]; ret
            (GET_GENERATOR_CALL, "48 8B 41 08 C3"), // mov rax, [rcx+8]; ret
            (48, "8B 41 48 C3"),                    // the status: mov eax, [rcx+0x48]; ret
            (GET_VIEW_CALL, "B8 34 12 00 00 C3"),   // mov eax, VIEW; ret
        ] {
            let distance = (code.len() - (call + 5)) as i32;
            code[call] = 0xE8;
            code[call + 1..call + 5].copy_from_slice(&distance.to_le_bytes());
            code.extend(bytes(getter));
        }
        code
    }

    #[derive(Clone, Copy)]
    struct State {
        is_attached: bool,
        next_card: i32,
        last_played: i32,
        timer: i32,
        generator_status: i32,
        card_is_visible: bool,
    }

    /// Completed on an empty list, which has a card now.
    const MISSED: State = State {
        is_attached: true,
        next_card: 1,
        last_played: -1,
        timer: NO_TIMER,
        generator_status: generator::CARDS_ARE_MADE,
        card_is_visible: true,
    };

    /// Calls the function at `function` for a sequence, and returns its last played card.
    fn last_played_after(function: usize, state: State) -> i32 {
        let mut card = [0u64; 0x24];
        card[ELEMENT_FLAGS / 8] = if state.card_is_visible { u64::from(IS_VISIBLE) } else { 0 };
        let entries = [
            Entry { is_used: 0, item: 1, card: 1 }, // left over, so not to be read
            Entry { is_used: 1, item: 1, card: card.as_ptr() as usize },
        ];
        let mut generator = [0u64; 0x10];
        generator[generator::ENTRIES / 8] = entries.as_ptr() as u64;
        generator[generator::ENTRY_COUNT / 8] = entries.len() as u64;
        generator[generator::STATUS / 8] = state.generator_status as u64;
        let list = [0, generator.as_ptr() as u64];
        let mut sequence = [0u64; 0x24];
        sequence[sequence::LIST / 8] = list.as_ptr() as u64;
        sequence[sequence::IS_ATTACHED / 8] = u64::from(state.is_attached);
        let object = sequence.as_mut_ptr() as usize;
        unsafe {
            *field(object, sequence::NEXT_CARD) = state.next_card;
            *field(object, sequence::LAST_PLAYED) = state.last_played;
            *field(object, TIMER) = state.timer;
            let function: PlayNext = std::mem::transmute(function);
            function(object);
            *field(object, sequence::LAST_PLAYED)
        }
    }

    // One test, because the hooks are process wide.
    #[test]
    fn a_sequence_that_showed_nothing_starts_over_when_there_is_a_card() {
        let code = stand_in();
        let image = win::executable_copy(&code).unwrap();
        let hooks = unsafe { Hooks::install(image, code.len()) }.expect("hooks");
        let [play_next, cards_changed] = hooks.addresses();

        assert_eq!(last_played_after(cards_changed, MISSED), 0, "its timer has stopped");
        let timer_runs = State { timer: 7, ..MISSED };
        assert_eq!(last_played_after(cards_changed, timer_runs), -1, "left to the timer");
        assert_eq!(last_played_after(play_next, timer_runs), 0);

        for function in [play_next, cards_changed] {
            let started_over = STARTED_OVER.load(Ordering::Relaxed);
            for left_alone in [
                State { is_attached: false, ..MISSED },
                State { generator_status: 1, ..MISSED },
                State { card_is_visible: false, ..MISSED },
            ] {
                assert_eq!(last_played_after(function, left_alone), -1);
            }
            assert_eq!(last_played_after(function, State { last_played: 3, ..MISSED }), 3);
            assert_eq!(STARTED_OVER.load(Ordering::Relaxed), started_over);
        }
        let not_started = State { next_card: 0, ..MISSED };
        assert_eq!(last_played_after(cards_changed, not_started), -1, "the game starts it later");

        hooks.remove();
        assert_eq!(unsafe { std::slice::from_raw_parts(image, code.len()) }, code);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_functions_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        assert_eq!(game.only_match(PLAY_NEXT_SITE), game.offset(Rva { dx11: 0x2181bd0, vulkan: 0x2181b00 }));
        assert_eq!(game.only_match(START_SITE), game.offset(Rva { dx11: 0x2181a70, vulkan: 0x21819a0 }));
        let cards_changed = game.only_match(CARDS_CHANGED_SITE);
        assert_eq!(game.file[cards_changed + GET_GENERATOR_CALL], 0xE8);
        assert_eq!(game.file[cards_changed + GET_VIEW_CALL - 8..=cards_changed + GET_VIEW_CALL], // for the sequence
            [0x48, 0x8B, 0xCB, 0x48, 0x89, 0x7C, 0x24, 0x30, 0xE8]);

        let image = game.image();
        let site = only_match(&image, CARDS_CHANGED_SITE).unwrap();
        let get_status = unsafe { call_target(image.as_ptr().add(site + 48)) }.unwrap() - image.as_ptr() as usize;
        assert_eq!(image[get_status..get_status + 4], [0x8B, 0x41, generator::STATUS as u8, 0xC3]);
    }
}
