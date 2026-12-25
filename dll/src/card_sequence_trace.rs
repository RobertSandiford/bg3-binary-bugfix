//! Traces how the UI shows the cards of a list one after the other, and can slow down the frame in
//! which it starts. See `card_sequence` for the bug this is for, which must be installed first.

use crate::card_sequence::{self, generator, sequence, Entry};
use crate::detour::Detour;
use crate::win;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Longer than the 200 ms after which a sequence without cards completes.
const SLOW_FRAME: Duration = Duration::from_millis(400);

const START_STOLEN: usize = 15;

const COMPLETE_SITE: &str = "40 53 48 83 EC 30 80 B9 18 01 00 00 00 48 8B D9 0F 84 ?? ?? ?? ?? 48 89 7C 24 48 48 8B 3D";
const COMPLETE_STOLEN: usize = 13;

/// Makes the frame slow in which a sequence starts before its cards are made.
pub static SLOW_START: AtomicBool = AtomicBool::new(false);
/// Lines for the log, written by the DLL's own thread.
pub static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);
static START: AtomicUsize = AtomicUsize::new(0);
static COMPLETE: AtomicUsize = AtomicUsize::new(0);

type Handler = unsafe extern "system" fn(usize, usize) -> usize;

pub struct Hooks([Detour; 2]);

impl Hooks {
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let hook = |site, stolen, replacement: Handler, original| unsafe {
            Detour::install(image, length, site, stolen, replacement as usize, original)
        };
        let start_hook = hook(card_sequence::START_SITE, START_STOLEN, start, &START)?;
        let Some(complete_hook) = hook(COMPLETE_SITE, COMPLETE_STOLEN, complete, &COMPLETE) else {
            start_hook.remove();
            return None;
        };
        Some(Self([start_hook, complete_hook]))
    }

    pub fn remove(&self) {
        for hook in &self.0 {
            hook.remove();
        }
    }
}

unsafe extern "system" fn start(sequence: usize, view: usize) -> usize {
    let result = traced("start", &START, sequence, view);
    if SLOW_START.load(Ordering::Relaxed) && !cards_are_made(sequence) {
        std::thread::sleep(SLOW_FRAME);
    }
    result
}

unsafe fn cards_are_made(sequence: usize) -> bool {
    let list = win::read::<usize>(sequence + sequence::LIST).unwrap_or(0);
    list != 0
        && win::read::<i32>(card_sequence::generator_of(list) + generator::STATUS) == Some(generator::CARDS_ARE_MADE)
}

unsafe extern "system" fn complete(sequence: usize, second: usize) -> usize {
    traced("complete", &COMPLETE, sequence, second)
}

unsafe fn traced(step: &str, original: &AtomicUsize, sequence: usize, second: usize) -> usize {
    let time = STARTED.elapsed().as_millis();
    let before = describe(sequence);
    let original: Handler = std::mem::transmute(original.load(Ordering::Acquire));
    let result = original(sequence, second);
    let after = describe(sequence);
    if let Ok(mut events) = EVENTS.lock() {
        events.push(format!("cards {time} ms, {sequence:x} {step}: {before} -> {after}"));
    }
    result
}

/// Where the sequence is, and whether its list and each of its cards could be played.
unsafe fn describe(sequence: usize) -> String {
    let next = win::read::<i32>(sequence + sequence::NEXT_CARD).unwrap_or(-9);
    let last_played = win::read::<i32>(sequence + sequence::LAST_PLAYED).unwrap_or(-9);
    let list = win::read::<usize>(sequence + sequence::LIST).unwrap_or(0);
    if list == 0 {
        return format!("[next {next}, played {last_played}, no list]");
    }
    let generator = card_sequence::generator_of(list);
    let status = win::read::<i32>(generator + generator::STATUS).unwrap_or(-9);
    let entries = win::read::<usize>(generator + generator::ENTRIES).unwrap_or(0);
    let count = win::read::<u32>(generator + generator::ENTRY_COUNT).unwrap_or(0).min(12) as usize;
    let cards: Vec<&str> = (0..count).map(|index| card_state(entries + index * size_of::<Entry>())).collect();
    format!(
        "[next {next}, played {last_played}, list {}, generator status {status}, cards {}]",
        visibility(list),
        cards.join(",")
    )
}

fn card_state(entry: usize) -> &'static str {
    let is_used = win::read::<i32>(entry + std::mem::offset_of!(Entry, is_used)).unwrap_or(0) != 0;
    let card = win::read::<usize>(entry + std::mem::offset_of!(Entry, card)).unwrap_or(0);
    if is_used && card != 0 { visibility(card) } else { "none" }
}

fn visibility(element: usize) -> &'static str {
    match win::read::<u32>(element + card_sequence::ELEMENT_FLAGS) {
        Some(flags) if flags & card_sequence::IS_VISIBLE != 0 => "visible",
        Some(_) => "hidden",
        None => "unreadable",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_site_is_in_the_game_exe() {
        let exe = GameExe::open();
        assert_eq!(exe.only_match(COMPLETE_SITE), exe.offset(Rva { dx11: 0x2182400, vulkan: 0x2182330 }));
    }
}
