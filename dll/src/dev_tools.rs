//! Hotkeys and investigation tools for development. Only in builds with the `dev-tools` feature.
//!
//! All with Ctrl+Shift:
//! - F6 switches the highest class stat fix off and back
//! - F7 switches the crit immunity and forced crit fix off and back
//! - F9 writes which code read the watched status groups
//! - F10 removes the hooks and unloads, as unload.ps1 does
//! - F11 goes through: slow frames when roll bonuses appear without the fix, with the fix, and neither
//! - F12 switches the two beast shape dialog tests off and back (the game's own from load)

use crate::polymorph_check::{GroupTest, BEAST_SHAPE_SITE, NPC_BEAST_SHAPE_SITE};
use crate::{card_sequence, card_sequence_trace, crit_rules, image_size, log, spell_ability, status_prototype, symbols, watch, win};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const DEFAULT_STATUSES: &str = "WILDSHAPE_STARRY_ARCHER_PLAYER\nDISGUISE_SELF_TIEFLING_MALE";
const CONTROL: i32 = 0x11;
const SHIFT: i32 = 0x10;
const F6: i32 = 0x75;
const F7: i32 = 0x76;
const F9: i32 = 0x78;
const F10: i32 = 0x79;
const F11: i32 = 0x7A;
const F12: i32 = 0x7B;

pub struct DevTools {
    module: win::Module,
    base: usize,
    highest_stat_key: Hotkey,
    crit_rules_key: Hotkey,
    report_key: Hotkey,
    unload_key: Hotkey,
    slow_cards_key: Hotkey,
    beast_shape_tests: DialogTests,
    status_watch: Option<StatusWatch>,
    card_trace: Option<card_sequence_trace::Hooks>,
}

impl DevTools {
    pub fn start(module: win::Module, base: usize) -> Self {
        log(module, "development build: hotkeys are on");
        let status_watch = match resolve_symbols(base) {
            Ok(()) => Some(StatusWatch::start(module)),
            Err(problem) => {
                log(module, &format!("not watching: {problem}"));
                None
            }
        };
        let card_trace = unsafe { card_sequence_trace::Hooks::install(base as *mut u8, image_size(base) as usize) };
        log(module, if card_trace.is_some() { "tracing card sequences" } else { "card sequence trace: a site was not found" });
        Self {
            module,
            base,
            highest_stat_key: Hotkey::new(F6),
            crit_rules_key: Hotkey::new(F7),
            report_key: Hotkey::new(F9),
            unload_key: Hotkey::new(F10),
            slow_cards_key: Hotkey::new(F11),
            beast_shape_tests: DialogTests::find(module, base, "beast shape", F12, &[BEAST_SHAPE_SITE, NPC_BEAST_SHAPE_SITE]),
            status_watch,
            card_trace,
        }
    }

    /// Handles the hotkeys. True when asked to unload.
    pub fn poll(&mut self) -> bool {
        if self.highest_stat_key.pressed() {
            let state = if toggle(&spell_ability::ENABLED) { "the highest class stat" } else { "the game's choice (unchanged)" };
            log(self.module, &format!("items and scrolls now cast with {state}"));
        }
        if self.crit_rules_key.pressed() {
            let state = if toggle(&crit_rules::ENABLED) { "kept" } else { "lost (unchanged game)" };
            log(self.module, &format!("crit immunity and forced crits are now {state}"));
        }
        self.beast_shape_tests.poll(self.module);
        if self.slow_cards_key.pressed() {
            log(self.module, next_slow_cards_mode());
        }
        let card_events = card_sequence_trace::EVENTS.lock().map(|mut events| std::mem::take(&mut *events));
        for event in card_events.unwrap_or_default() {
            log(self.module, &event);
        }
        let report_wanted = self.report_key.pressed();
        if let Some(status_watch) = &mut self.status_watch {
            status_watch.refresh(self.module);
            if report_wanted {
                status_watch.report(self.module, self.base);
            }
        }
        self.unload_key.pressed()
    }

    pub fn stop(self) {
        self.beast_shape_tests.restore();
        if let Some(card_trace) = self.card_trace {
            card_trace.remove();
        }
        if let Some(status_watch) = self.status_watch {
            status_watch.stop();
        }
    }
}

/// Flips a switch and returns its new state.
fn toggle(switch: &AtomicBool) -> bool {
    !switch.fetch_xor(true, Ordering::Relaxed)
}

fn next_slow_cards_mode() -> &'static str {
    let is_slow = card_sequence_trace::SLOW_START.load(Ordering::Relaxed);
    let is_fixed = card_sequence::ENABLED.load(Ordering::Relaxed);
    let (slow, fixed, description) = match (is_slow, is_fixed) {
        (false, _) => (true, false, "roll bonuses: slow frames, fix OFF"),
        (true, false) => (true, true, "roll bonuses: slow frames, fix on"),
        (true, true) => (false, true, "roll bonuses: no slow frames, fix on"),
    };
    card_sequence_trace::SLOW_START.store(slow, Ordering::Relaxed);
    card_sequence::ENABLED.store(fixed, Ordering::Relaxed);
    description
}

/// A key that counts once per press, together with Ctrl+Shift.
struct Hotkey {
    key: i32,
    was_down: bool,
}

impl Hotkey {
    fn new(key: i32) -> Self {
        Self { key, was_down: false }
    }

    fn pressed(&mut self) -> bool {
        let is_down = |key| unsafe { win::GetAsyncKeyState(key) } < 0;
        let down = is_down(CONTROL) && is_down(SHIFT) && is_down(self.key);
        let pressed = down && !self.was_down;
        self.was_down = down;
        pressed
    }
}

/// A hotkey that switches a set of group tests off and back.
struct DialogTests {
    name: &'static str,
    key: Hotkey,
    tests: Vec<GroupTest>,
}

impl DialogTests {
    fn find(module: win::Module, base: usize, name: &'static str, key: i32, sites: &[&str]) -> Self {
        let length = image_size(base) as usize;
        let found: Option<Vec<GroupTest>> = sites
            .iter()
            .map(|site| unsafe { GroupTest::find(site, base as *mut u8, length) })
            .collect();
        match &found {
            Some(tests) => {
                for test in tests {
                    log(module, &format!("{name} test at rva 0x{:x}", test.address() - base));
                }
            }
            None => log(module, &format!("{name} tests not found; its hotkey does nothing")),
        }
        Self { name, key: Hotkey::new(key), tests: found.unwrap_or_default() }
    }

    fn poll(&mut self, module: win::Module) {
        if !self.key.pressed() || self.tests.is_empty() {
            return;
        }
        let off = !self.tests.iter().all(GroupTest::is_off);
        let failed = self.tests.iter().filter(|test| !test.set_off(off)).count();
        let state = if off { "OFF" } else { "on (unchanged game)" };
        log(module, &format!("{} tests are now {state}, {failed} failed to write", self.name));
    }

    fn restore(&self) {
        for test in self.tests.iter().filter(|test| test.is_off()) {
            test.set_off(false);
        }
    }
}

/// Records which code reads the status groups of a few statuses.
struct StatusWatch {
    names: Vec<String>,
    handler: *mut c_void,
    armed: [usize; watch::SLOT_COUNT],
    last_arm: Option<Instant>,
    phase: u32,
}

impl StatusWatch {
    fn start(module: win::Module) -> Self {
        let names = watched_statuses(module);
        log(module, &format!("watching {}", names.join(", ")));
        Self { names, handler: watch::install(), armed: [0; watch::SLOT_COUNT], last_arm: None, phase: 1 }
    }

    /// Every second: prototypes move on a stats reload, and new threads need the watch.
    fn refresh(&mut self, module: win::Module) {
        if self.last_arm.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) {
            return;
        }
        let addresses = status_group_addresses(&self.names);
        if addresses != self.armed {
            log_addresses(module, &self.names, addresses);
            self.armed = addresses;
        }
        watch::arm(self.armed);
        self.last_arm = Some(Instant::now());
    }

    fn report(&mut self, module: win::Module, base: usize) {
        let lines = watch::take_report(base as u64, image_size(base));
        log(module, &format!("-- phase {}: {} distinct stacks", self.phase, lines.len()));
        for line in lines {
            log(module, &line);
        }
        self.phase += 1;
    }

    fn stop(self) {
        watch::arm([0; watch::SLOT_COUNT]);
        std::thread::sleep(Duration::from_millis(200)); // let a handler already running finish
        watch::uninstall(self.handler);
    }
}

fn resolve_symbols(base: usize) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let file = std::fs::read(&exe).map_err(|error| error.to_string())?;
    symbols::resolve(&file, base).map_err(|pattern| format!("pattern {pattern} not found in {}", exe.display()))
}

/// Status names from BinaryBugfix.watch beside the DLL, one per line.
fn watched_statuses(module: win::Module) -> Vec<String> {
    let text = win::module_path(module)
        .and_then(|path| std::fs::read_to_string(path.with_extension("watch")).ok())
        .unwrap_or_else(|| DEFAULT_STATUSES.to_string());
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(watch::SLOT_COUNT)
        .map(String::from)
        .collect()
}

fn status_group_addresses(names: &[String]) -> [usize; watch::SLOT_COUNT] {
    let mut addresses = [0; watch::SLOT_COUNT];
    let manager_global = symbols::get(symbols::Id::GStatusManager);
    let Some(manager) = win::read::<usize>(manager_global).filter(|&manager| manager != 0) else {
        return addresses;
    };
    for (address, name) in addresses.iter_mut().zip(names) {
        let prototype = status_prototype::fixed_string_id(name)
            .and_then(|id| status_prototype::find(manager, id));
        if let Some(prototype) = prototype {
            *address = prototype + status_prototype::PROTOTYPE_STATUS_GROUPS;
        }
    }
    addresses
}

fn log_addresses(module: win::Module, names: &[String], addresses: [usize; watch::SLOT_COUNT]) {
    for (slot, (name, address)) in names.iter().zip(addresses).enumerate() {
        let line = match win::read::<u64>(address) {
            Some(mask) => format!("slot {slot} {name}: status groups 0x{mask:x} at 0x{address:x}"),
            None => format!("slot {slot} {name}: prototype not found"),
        };
        log(module, &line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use symbols::Id;

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_symbols_we_use_resolve_in_the_game_exe() {
        let file = std::fs::read(std::env::var("BG3_EXE").expect("BG3_EXE")).unwrap();
        symbols::resolve(&file, 0).unwrap();
        for id in [Id::GStatusManager, Id::GGlobalStringTable, Id::FsCreateFromString] {
            println!("0x{:x}", symbols::get(id));
            assert_ne!(symbols::get(id), 0);
        }
    }
}
