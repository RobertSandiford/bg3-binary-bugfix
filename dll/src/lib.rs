//! BinaryBugfix: fixes for engine bugs that game data cannot reach.
//!
//! Reactions that change an attack roll keep crit immunity and forced crits, and the new die hits or
//! misses on a natural 20 or 1 as a first roll does. Reactions that change a save run the rest of the
//! effect's condition again instead of reversing it. Items and scrolls cast with the highest class
//! stat. The combat log names the ability a spell save DC was rolled with.
//! Reaction attacks do not strike with the off-hand. Attacks without line of sight have disadvantage,
//! or advantage if the target is the one that cannot see, with texts in every language of the game.
//! Ignoring one kind of cloud does not let a character see through fog. An ignored surface has no
//! effect on a character who is also in another surface.
//! Disguised and Starry Form characters are shown in dialogs.
//! Thrown Finesse weapons roll to hit with Dexterity when it is higher than Strength.
//! Sneaking and invisible party members join a fight nearby, and stay hidden.
//! An action resource left over from a removed mod does not hide a character's other resources.
//! Hide Failed Perception Rolls also hides combat log lines of rolls with advantage or disadvantage.
//! It also hides failed passive Perception and Insight rolls in dialogs, in both logs and the popup.
//! The dice screen of a dialog roll shows every bonus, also after a slow frame.
//! Take All closes the window of a body that still has equipment which cannot be looted.
//! Undiscovered objects stay hidden while the game unloads.
//! A popup names the mod and line when a comment in a localization file is about to crash the game.
//! Another does the same for a syntax error in a script.
//!
//! The `dev-tools` feature adds hotkeys and investigation tools. build.ps1 builds without it.
#![allow(non_snake_case)] // the crate is named after the DLL it produces

mod attack_sight;
mod bad_localization;
mod bad_script;
mod card_sequence;
#[cfg(feature = "dev-tools")]
mod card_sequence_trace;
mod cloud_sight;
mod crit_rules;
mod detour;
#[cfg(feature = "dev-tools")]
mod dev_tools;
mod effect_conditions;
mod failed_dialog_rolls;
mod failed_roll_log;
mod finesse_throws;
#[cfg(test)]
mod game_exe;
mod game_string;
mod game_version;
mod hidden_join;
mod hidden_on_unload;
mod ignored_surfaces;
mod mod_path;
mod packages;
mod pattern;
#[cfg(feature = "dev-tools")]
mod polymorph_check;
mod polymorph_in_dialogs;
mod reaction_off_hand;
mod save_dc_log;
mod sight_texts;
mod spell_ability;
#[cfg(feature = "dev-tools")]
mod status_prototype;
#[cfg(any(test, feature = "dev-tools"))]
#[cfg_attr(not(feature = "dev-tools"), allow(dead_code))]
mod symbols;
mod take_all;
mod undefined_resources;
#[cfg(feature = "dev-tools")]
mod watch;
#[cfg_attr(not(feature = "dev-tools"), allow(dead_code))]
mod win;

use std::ffi::c_void;
use std::io::Write;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[no_mangle]
pub extern "system" fn DllMain(module: win::Module, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == win::DLL_PROCESS_ATTACH {
        // Work happens off the loader lock. A Module is a plain address, so it crosses threads.
        let module = module as usize;
        std::thread::spawn(move || run(module as win::Module));
    }
    1
}

fn run(module: win::Module) {
    log(module, concat!("version ", env!("CARGO_PKG_VERSION"), " loaded"));
    let base = unsafe { win::GetModuleHandleW(std::ptr::null()) } as usize;
    // First, because the game loads its texts early.
    let text_hook = unsafe { sight_texts::Hook::install(base as *mut u8, image_size(base) as usize) };
    match &text_hook {
        Some(hook) => log(module, &format!("sight text hook at rva 0x{:x}", hook.address() - base)),
        None => log(module, "sight text hook: a function was not found, nothing patched"),
    }
    match unsafe { packages::find_manager(base as *const u8, image_size(base) as usize) } {
        Some(manager) => log(module, &format!("package manager at rva 0x{:x}", manager - base)),
        None => log(module, "package manager: not found, messages do not name packages"),
    }
    let bad_localization_hooks =
        unsafe { bad_localization::Hooks::install(base as *mut u8, image_size(base) as usize) };
    match &bad_localization_hooks {
        Some(hooks) => {
            let [file, element] = hooks.addresses().map(|address| address - base);
            log(module, &format!("bad localization hooks at rva 0x{file:x}, 0x{element:x}"));
        }
        None => log(module, "bad localization hooks: a site was not found, nothing patched"),
    }
    let bad_script_hooks = unsafe { bad_script::Hooks::install(base as *mut u8, image_size(base) as usize) };
    match &bad_script_hooks {
        Some(hooks) => {
            let [compile, check] = hooks.addresses().map(|address| address - base);
            log(module, &format!("bad script hooks at rva 0x{compile:x}, 0x{check:x}"));
        }
        None => log(module, "bad script hooks: a site was not found, nothing patched"),
    }
    let game = unsafe { std::slice::from_raw_parts(base as *const u8, image_size(base) as usize) };
    log(module, &game_version::describe(game));
    let crit_hooks = unsafe { crit_rules::Hooks::install(base as *mut u8, image_size(base) as usize) };
    match &crit_hooks {
        Some(hooks) => {
            let [first, record, adjust] = hooks.addresses().map(|address| address - base);
            log(module, &format!("crit hooks at rva 0x{first:x}, 0x{record:x}, 0x{adjust:x}"));
        }
        None => log(module, "crit hooks: a function was not found, nothing patched"),
    }
    let effect_hooks = unsafe { effect_conditions::Hooks::install(base as *mut u8, image_size(base) as usize) };
    match &effect_hooks {
        Some(hooks) => {
            let [adjust, roll, read] = hooks.addresses().map(|address| address - base);
            log(module, &format!("effect condition hooks at rva 0x{adjust:x}, 0x{roll:x}, 0x{read:x}"));
        }
        None => log(module, "effect condition hooks: a function was not found, nothing patched"),
    }
    let spell_hook = unsafe { spell_ability::Hook::install(base as *mut u8, image_size(base) as usize) };
    match &spell_hook {
        Some(hook) => log(module, &format!("spellcasting stat hook at rva 0x{:x}", hook.address() - base)),
        None => log(module, "spellcasting stat hook: the function was not found, nothing patched"),
    }
    let save_dc_hooks = unsafe { save_dc_log::Hooks::install(base as *mut u8, image_size(base) as usize) };
    match &save_dc_hooks {
        Some(hooks) => {
            let [calculate, log_line] = hooks.addresses().map(|address| address - base);
            log(module, &format!("save DC log hooks at rva 0x{calculate:x}, 0x{log_line:x}"));
        }
        None => log(module, "save DC log hooks: a function was not found, nothing patched"),
    }
    let off_hand_hooks = unsafe { reaction_off_hand::Hooks::install(base as *mut u8, image_size(base) as usize) };
    match &off_hand_hooks {
        Some(hooks) => {
            let addresses: Vec<String> = hooks.addresses().map(|address| format!("0x{:x}", address - base)).collect();
            log(module, &format!("reaction off-hand hooks at rva {}", addresses.join(", ")));
        }
        None => log(module, "reaction off-hand hooks: a function was not found, nothing patched"),
    }
    let sight_hooks = unsafe { attack_sight::Hooks::install(base as *mut u8, image_size(base) as usize) };
    match &sight_hooks {
        Some(hooks) => log(module, &format!("attack sight hooks at rva 0x{:x}", hooks.address() - base)),
        None => log(module, "attack sight hooks: a function was not found, nothing patched"),
    }
    let cloud_hook = unsafe { cloud_sight::Hook::install(base as *mut u8, image_size(base) as usize) };
    match &cloud_hook {
        Some(hook) => log(module, &format!("cloud sight hook at rva 0x{:x}", hook.address() - base)),
        None => log(module, "cloud sight hook: the function was not found, nothing patched"),
    }
    let surface_hook = unsafe { ignored_surfaces::Hook::install(base as *mut u8, image_size(base) as usize) };
    match &surface_hook {
        Some(hook) => log(module, &format!("ignored surface hook at rva 0x{:x}", hook.address() - base)),
        None => log(module, "ignored surface hook: a function was not found, nothing patched"),
    }
    let dialog_hook = unsafe { polymorph_in_dialogs::Hook::install(base as *mut u8, image_size(base) as usize) };
    match &dialog_hook {
        Some(hook) => log(module, &format!("polymorph dialog hook at rva 0x{:x}", hook.address() - base)),
        None => log(module, "polymorph dialog hook: the test was not found, nothing patched"),
    }
    let throw_hooks = unsafe { finesse_throws::Hooks::install(base as *mut u8, image_size(base) as usize) };
    match &throw_hooks {
        Some(hooks) => {
            let [roll, ability] = hooks.addresses().map(|address| address - base);
            log(module, &format!("finesse throw hooks at rva 0x{roll:x}, 0x{ability:x}"));
        }
        None => log(module, "finesse throw hooks: a function was not found, nothing patched"),
    }
    let join_hooks = unsafe { hidden_join::Hooks::install(base as *mut u8, image_size(base) as usize) };
    match &join_hooks {
        Some(hooks) => {
            let [position, verdict, search] = hooks.addresses().map(|address| address - base);
            log(module, &format!("hidden join hooks at rva 0x{position:x}, 0x{verdict:x}, 0x{search:x}"));
        }
        None => log(module, "hidden join hooks: a site was not found, nothing patched"),
    }
    let resource_fix = unsafe { undefined_resources::Fix::install(base as *mut u8, image_size(base) as usize) };
    match &resource_fix {
        Some(fix) => log(module, &format!("undefined resource fix at rva 0x{:x}", fix.address() - base)),
        None => log(module, "undefined resource fix: the lookup was not found, nothing patched"),
    }
    let roll_log_fix = unsafe { failed_roll_log::Fix::install(base as *mut u8, image_size(base) as usize) };
    match &roll_log_fix {
        Some(fix) => log(module, &format!("failed roll log fix at rva 0x{:x}", fix.address() - base)),
        None => log(module, "failed roll log fix: the check was not found, nothing patched"),
    }
    let dialog_popup_hook =
        unsafe { failed_dialog_rolls::PopupHook::install(base as *mut u8, image_size(base) as usize) };
    match &dialog_popup_hook {
        Some(hook) => log(module, &format!("failed dialog roll popup hook at rva 0x{:x}", hook.address() - base)),
        None => log(module, "failed dialog roll popup hook: the game's code was not found, nothing patched"),
    }
    let dialog_log_fix = unsafe { failed_dialog_rolls::LogFix::install(base as *mut u8, image_size(base) as usize) };
    match &dialog_log_fix {
        Some(fix) => log(module, &format!("failed dialog roll log fix at rva 0x{:x}", fix.address() - base)),
        None => log(module, "failed dialog roll log fix: the check was not found, nothing patched"),
    }
    let unload_hook = unsafe { hidden_on_unload::Hook::install(base as *mut u8, image_size(base) as usize) };
    match &unload_hook {
        Some(hook) => log(module, &format!("hidden on unload hook at rva 0x{:x}", hook.address() - base)),
        None => log(module, "hidden on unload hook: a site was not found, nothing patched"),
    }
    let card_hooks = unsafe { card_sequence::Hooks::install(base as *mut u8, image_size(base) as usize) };
    match &card_hooks {
        Some(hooks) => {
            let [play, changed] = hooks.addresses().map(|address| address - base);
            log(module, &format!("roll bonus card hooks at rva 0x{play:x}, 0x{changed:x}"));
        }
        None => log(module, "roll bonus card hooks: a function was not found, nothing patched"),
    }
    let take_all_fix = unsafe { take_all::Fix::install(base as *mut u8, image_size(base) as usize) };
    match &take_all_fix {
        Some(fix) => log(module, &format!("take all fix at rva 0x{:x}", fix.address() - base)),
        None => log(module, "take all fix: the loop was not found, nothing patched"),
    }
    #[cfg(feature = "dev-tools")]
    let mut dev_tools = dev_tools::DevTools::start(module, base);

    let unload_request = named_event("Local\\BinaryBugfixUnload");
    let mut rolls_seen = (0, 0, 0);
    let mut left_out_seen = 0;
    let mut blocked_logged = false;
    let mut left_out_surface_logged = false;
    let mut visibility_seen = (0, 0);
    let mut popups_seen = (0, 0);
    let mut texts_added_seen = 0;
    let mut started_over_seen = 0;
    let mut ignored_items_seen = 0;
    loop {
        std::thread::sleep(Duration::from_millis(50));

        let queues = [
            &bad_localization::EVENTS,
            &bad_script::EVENTS,
            &crit_rules::EVENTS,
            &effect_conditions::EVENTS,
            &spell_ability::EVENTS,
        ];
        for queue in queues {
            let events = queue.lock().map(|mut events| std::mem::take(&mut *events));
            for event in events.unwrap_or_default() {
                log(module, &event);
            }
        }

        let rolls = (
            crit_rules::FILED.load(Ordering::Relaxed),
            crit_rules::ADJUSTED.load(Ordering::Relaxed),
            crit_rules::CORRECTED.load(Ordering::Relaxed),
        );
        if rolls != rolls_seen {
            let (filed, adjusted, corrected) = rolls;
            log(module, &format!("{filed} attacks with a crit rule, {adjusted} rolls adjusted, {corrected} corrected"));
            rolls_seen = rolls;
        }

        let texts_added = sight_texts::TIMES_ADDED.load(Ordering::Relaxed);
        if texts_added != texts_added_seen {
            log(module, &format!("sight texts offered to the game {texts_added} times"));
            texts_added_seen = texts_added;
        }

        let left_out = reaction_off_hand::LEFT_OUT.load(Ordering::Relaxed);
        if left_out != left_out_seen {
            log(module, &format!("dual wield toggle ignored for a reaction, {left_out} checks so far"));
            left_out_seen = left_out;
        }

        if !blocked_logged && attack_sight::HAS_BLOCKED.load(Ordering::Relaxed) {
            log(module, "first attack or preview without line of sight");
            blocked_logged = true;
        }

        if !left_out_surface_logged && ignored_surfaces::HAS_LEFT_OUT.load(Ordering::Relaxed) {
            log(module, "first ignored surface left out beside another surface");
            left_out_surface_logged = true;
        }

        let visibility = (
            hidden_on_unload::KEPT_HIDDEN.load(Ordering::Relaxed),
            hidden_on_unload::SHOWN_IN_STATES.load(Ordering::Relaxed),
        );
        if visibility != visibility_seen {
            let (kept_hidden, shown_in) = visibility;
            log(module, &format!("{kept_hidden} kept hidden in unloads, others shown in game states {shown_in:#x}"));
            visibility_seen = visibility;
        }

        let popups = (
            failed_dialog_rolls::HIDDEN_POPUPS.load(Ordering::Relaxed),
            failed_dialog_rolls::OTHER_POPUPS.load(Ordering::Relaxed),
        );
        if popups != popups_seen {
            let (hidden, others) = popups;
            let skill = failed_dialog_rolls::LAST_SKILL.load(Ordering::Relaxed);
            log(module, &format!("dialog roll popups: {hidden} hidden, {others} others, last skill {skill}"));
            popups_seen = popups;
        }

        let started_over = card_sequence::STARTED_OVER.load(Ordering::Relaxed);
        if started_over != started_over_seen {
            log(module, &format!("bonus cards that were missed are shown, {started_over} times so far"));
            started_over_seen = started_over;
        }

        let ignored_items = take_all::IGNORED.load(Ordering::Relaxed);
        if ignored_items != ignored_items_seen {
            log(module, &format!("take all ignored items that the window does not show, {ignored_items} so far"));
            ignored_items_seen = ignored_items;
        }

        #[cfg(feature = "dev-tools")]
        if dev_tools.poll() {
            break;
        }
        if unsafe { win::WaitForSingleObject(unload_request, 0) } == 0 {
            break;
        }
    }
    unsafe { win::CloseHandle(unload_request) };
    if let Some(hook) = &text_hook {
        hook.remove();
    }
    if let Some(hooks) = &bad_localization_hooks {
        hooks.remove();
    }
    if let Some(hooks) = &bad_script_hooks {
        hooks.remove();
    }
    if let Some(hooks) = &crit_hooks {
        hooks.remove();
    }
    if let Some(hooks) = &effect_hooks {
        hooks.remove();
    }
    if let Some(hook) = &spell_hook {
        hook.remove();
    }
    if let Some(hooks) = &save_dc_hooks {
        hooks.remove();
    }
    if let Some(hooks) = &off_hand_hooks {
        hooks.remove();
    }
    if let Some(hooks) = &sight_hooks {
        hooks.remove();
    }
    if let Some(hook) = &cloud_hook {
        hook.remove();
    }
    if let Some(hook) = &surface_hook {
        hook.remove();
    }
    if let Some(hook) = &dialog_hook {
        hook.remove();
    }
    if let Some(hooks) = &throw_hooks {
        hooks.remove();
    }
    if let Some(hooks) = &join_hooks {
        hooks.remove();
    }
    if let Some(fix) = &resource_fix {
        fix.remove();
    }
    if let Some(fix) = &roll_log_fix {
        fix.remove();
    }
    if let Some(fix) = &dialog_log_fix {
        fix.remove();
    }
    if let Some(hook) = &dialog_popup_hook {
        hook.remove();
    }
    if let Some(hook) = &unload_hook {
        hook.remove();
    }
    if let Some(hooks) = &card_hooks {
        hooks.remove();
    }
    if let Some(fix) = &take_all_fix {
        fix.remove();
    }
    #[cfg(feature = "dev-tools")]
    dev_tools.stop();
    std::thread::sleep(Duration::from_millis(200)); // let a hook already running finish
    log(module, "unloading");
    unsafe { win::FreeLibraryAndExitThread(module, 0) }
}

/// An event that resets itself once seen, for `unload.ps1` to set.
fn named_event(name: &str) -> win::Handle {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    unsafe { win::CreateEventW(std::ptr::null(), 0, 0, wide.as_ptr()) }
}

fn image_size(base: usize) -> u64 {
    let pe_header = win::read::<u32>(base + 0x3c).unwrap_or(0) as usize;
    u64::from(win::read::<u32>(base + pe_header + 24 + 56).unwrap_or(0))
}

/// Appends a line to BinaryBugfix.log beside the DLL.
fn log(module: win::Module, line: &str) {
    let Some(dll_path) = win::module_path(module) else { return };
    let log_path = dll_path.with_extension("log");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(file, "{line}");
    }
}
