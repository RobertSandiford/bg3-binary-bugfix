//! "Hide Failed Perception Rolls" also hides failed passive rolls in dialogs, everywhere.
//!
//! The game only did this in the dialog log, so a failed roll was still in the popup and the combat
//! log. It also hid failed rolls there that were not passive. The combat log is in `failed_roll_log`,
//! with the skills. "Hide Passive Rolls in Dialogues" still hides every passive roll.

use crate::detour::{absolute_jump, call_target, only_match, Detour};
use crate::failed_roll_log::HIDDEN_SKILLS;
use crate::win;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The dialog log's check: `cmp byte [roll+4Ch],0; jnz SHOWN`, then it looks up the perception setting.
/// The roll is at [rbp-40h], and dil is 1 if it is passive.
const LOG_SITE: &str = "80 78 4C 00 0F 85 ?? ?? ?? ?? 48 8B 86 10 02 00 00 48 89 75 10 48 89 75 18 48 89 45 20";
const FIND_SETTINGS_CALL: usize = 0x37;
const DEFAULT_VALUE_LOAD: usize = 0x45; // lea r8,[default]
const SETTING_ID_LOAD: usize = 0x4C; // lea rdx,[id]
const READ_SETTING_CALL: usize = 0x56;
/// `mov rax,[rbp-40h]; movzx ecx,byte [rax+0A1h]`, then the comparisons, which end at `LOG_HIDDEN`.
const SKILL_CHECK: usize = 0x63;
const LOG_HIDDEN: usize = 0x7E;
const LOG_SHOWN: usize = 0x10D;
const LOAD_SKILL: [u8; 11] = [0x48, 0x8B, 0x45, 0xC0, 0x0F, 0xB6, 0x88, 0xA1, 0x00, 0x00, 0x00];

/// The popup in dialogs. It ends with `mov rcx,[client]; mov rcx,[rcx+1A8h]`.
const POPUP_SITE: &str = "48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 85 A0 00 00 00 4D 8B F0 4C 8B E9 45 33 FF \
    41 80 78 54 01 75 1B 48 8B 0D ?? ?? ?? ?? 48 8B 89 A8 01 00 00 E8";
const POPUP_START: [u8; 12] = [0x48, 0x89, 0x5C, 0x24, 0x10, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55];
/// From the start of the function.
const POPUP_SITE_OFFSET: usize = 0x1F;
const POPUP_CLIENT_LOAD: usize = 0x40;
const CLIENT_WORLD: usize = 0x1A8;

/// `eoc::RequestedRollComponent`.
const ROLL_SUCCEEDED: usize = 0x4C;
const ROLL_SKILL: usize = 0xA1;

/// Keeps failed passive rolls of the hidden skills out of the dialog log.
pub struct LogFix {
    detour: Detour,
}

impl LogFix {
    /// None, with nothing patched, unless the code is what we read.
    ///
    /// # Safety
    /// As for `Detour::replace_at`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let site = image.add(find_log_check(std::slice::from_raw_parts(image, length))?);
        let check = passive_skill_check(site as usize + LOG_SHOWN, site as usize + LOG_HIDDEN);
        let check = win::executable_copy(&check)?;
        let detour = Detour::replace_at(site.add(SKILL_CHECK), LOG_HIDDEN - SKILL_CHECK, check as usize)?;
        Some(Self { detour })
    }

    pub fn address(&self) -> usize {
        self.detour.address()
    }

    pub fn remove(&self) {
        self.detour.remove();
    }
}

fn find_log_check(code: &[u8]) -> Option<usize> {
    let site = only_match(code, LOG_SITE)?;
    let check = site + SKILL_CHECK;
    let jump_to_shown = |jump: usize| {
        let distance = code.get(jump + 2..jump + 6)?.try_into().ok()?;
        (jump + 6).checked_add_signed(i32::from_le_bytes(distance) as isize)
    };
    let is_as_read = code.get(check..check + LOAD_SKILL.len())? == LOAD_SKILL
        && jump_to_shown(site + 4)? == site + LOG_SHOWN
        && jump_to_shown(site + LOG_HIDDEN - 6)? == site + LOG_SHOWN;
    is_as_read.then_some(site)
}

/// Code that goes to `hidden` for a passive roll of a hidden skill, and to `shown` for any other.
fn passive_skill_check(shown: usize, hidden: usize) -> Vec<u8> {
    let skills = HIDDEN_SKILLS.iter().fold(0u32, |skills, skill| skills | 1 << skill);
    let to_hidden = absolute_jump(hidden);

    let mut hide_if_skill_matches = LOAD_SKILL.to_vec();
    hide_if_skill_matches.push(0xB8); // mov eax,skills
    hide_if_skill_matches.extend(skills.to_le_bytes());
    hide_if_skill_matches.extend([0x0F, 0xA3, 0xC8]); // bt eax,ecx
    hide_if_skill_matches.extend([0x73, to_hidden.len() as u8]); // jnc shown
    hide_if_skill_matches.extend(to_hidden);

    let mut code = vec![0x40, 0x80, 0xFF, 0x01]; // cmp dil,1
    code.extend([0x75, hide_if_skill_matches.len() as u8]); // jne shown
    code.extend(hide_if_skill_matches);
    code.extend(absolute_jump(shown));
    code
}

/// Keeps failed rolls of the hidden skills out of the popup in dialogs, which is only for passive rolls.
pub struct PopupHook {
    detour: Detour,
}

/// For the log: how many popups were hidden, how many were left to the game, and the last roll's skill.
pub static HIDDEN_POPUPS: AtomicUsize = AtomicUsize::new(0);
pub static OTHER_POPUPS: AtomicUsize = AtomicUsize::new(0);
pub static LAST_SKILL: AtomicUsize = AtomicUsize::new(0);

type ShowPopup = unsafe extern "system" fn(popups: usize, entity: usize, roll: *const u8);
static ORIGINAL_SHOW_POPUP: AtomicUsize = AtomicUsize::new(0);
/// The address of the game's pointer to its client.
static CLIENT: AtomicUsize = AtomicUsize::new(0);

type FindSettings = unsafe extern "system" fn(view: *const [usize; 5]) -> usize;
type ReadSetting = unsafe extern "system" fn(settings: usize, id: usize, default: usize) -> bool;
static FIND_SETTINGS: AtomicUsize = AtomicUsize::new(0);
static READ_SETTING: AtomicUsize = AtomicUsize::new(0);
static SETTING_ID: AtomicUsize = AtomicUsize::new(0);
static DEFAULT_VALUE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn show_popup(popups: usize, entity: usize, roll: *const u8) {
    let has_failed = roll.add(ROLL_SUCCEEDED).read() == 0;
    let skill = roll.add(ROLL_SKILL).read();
    LAST_SKILL.store(skill.into(), Ordering::Relaxed);
    if has_failed && HIDDEN_SKILLS.contains(&skill) && hides_failed_perception() {
        HIDDEN_POPUPS.fetch_add(1, Ordering::Relaxed);
        return;
    }
    OTHER_POPUPS.fetch_add(1, Ordering::Relaxed);
    let original: ShowPopup = std::mem::transmute(ORIGINAL_SHOW_POPUP.load(Ordering::Acquire));
    original(popups, entity, roll);
}

/// Whether "Hide Failed Perception Rolls" is on. Reads it as the game does for the dialog log.
unsafe fn hides_failed_perception() -> bool {
    let client = (CLIENT.load(Ordering::Relaxed) as *const usize).read();
    if client == 0 {
        return false;
    }
    let world = ((client + CLIENT_WORLD) as *const usize).read();
    if world == 0 {
        return false;
    }
    let view = [world, world, ((world + 0x210) as *const usize).read(), world + 0x198, world + 0x308];
    let find_settings: FindSettings = std::mem::transmute(FIND_SETTINGS.load(Ordering::Relaxed));
    let settings = find_settings(&view);
    let read_setting: ReadSetting = std::mem::transmute(READ_SETTING.load(Ordering::Relaxed));
    settings != 0
        && read_setting(settings, SETTING_ID.load(Ordering::Relaxed), DEFAULT_VALUE.load(Ordering::Relaxed))
}

impl PopupHook {
    /// None, with nothing patched, unless the code is what we read. Install it before `LogFix`.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let code = std::slice::from_raw_parts(image, length);
        let log_check = image.add(find_log_check(code)?);
        FIND_SETTINGS.store(call_target(log_check.add(FIND_SETTINGS_CALL))?, Ordering::Relaxed);
        READ_SETTING.store(call_target(log_check.add(READ_SETTING_CALL))?, Ordering::Relaxed);
        DEFAULT_VALUE.store(loaded_address(log_check.add(DEFAULT_VALUE_LOAD)), Ordering::Relaxed);
        SETTING_ID.store(loaded_address(log_check.add(SETTING_ID_LOAD)), Ordering::Relaxed);

        let popup = image.add(find_popup(code)?);
        CLIENT.store(loaded_address(popup.add(POPUP_CLIENT_LOAD)), Ordering::Relaxed);
        let replacement = show_popup as *const () as usize;
        let detour = Detour::install_at(popup, POPUP_START.len(), replacement, &ORIGINAL_SHOW_POPUP)?;
        Some(Self { detour })
    }

    pub fn address(&self) -> usize {
        self.detour.address()
    }

    pub fn remove(&self) {
        self.detour.remove();
    }
}

fn find_popup(code: &[u8]) -> Option<usize> {
    let start = only_match(code, POPUP_SITE)?.checked_sub(POPUP_SITE_OFFSET)?;
    code[start..].starts_with(&POPUP_START).then_some(start)
}

/// The address in a 7-byte instruction that ends with its distance.
unsafe fn loaded_address(instruction: *const u8) -> usize {
    let distance = instruction.add(3).cast::<i32>().read_unaligned();
    (instruction as usize + 7).wrapping_add_signed(distance as isize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use std::sync::atomic::AtomicBool;
    use std::sync::Mutex;

    const HISTORY: u8 = 8;
    const INVESTIGATION: u8 = 9;
    const INSIGHT: u8 = 14;
    const PERCEPTION: u8 = 16;
    const SURVIVAL: u8 = 17;
    const NO_SKILL: u8 = 18;
    const EVERY_KIND: [(u8, bool); 6] = [
        (PERCEPTION, true),
        (SURVIVAL, true),
        (INVESTIGATION, true),
        (INSIGHT, true),
        (HISTORY, false),
        (NO_SKILL, false),
    ];

    /// The dialog log's check, from dx11. The stand-in aims its two calls.
    const GAME_LOG_CHECK: &str = "80784c000f8503010000488b8610020000488975104889751848894520488d8698010000\
        48894528488d860803000048894530488d4d10e85f16ecfd4885c00f84c80000004c8d050b634f02488d15e077f802\
        488bc8e87017ecfd84c00f84aa000000488b45c00fb688a10000008d41f03c01760980f9090f858f000000";
    // Saves registers, then roll to rax and [rbp-40h], world to rsi, and whether it is passive to edi.
    const LOG_PROLOGUE: &str = "5556574881eca0000000488d6c246048894dc0488bc1488bf20fb67818";
    const LOG_EPILOGUE: &str = "4881c4a00000005f5e5dc3";
    const HIDE: &str = "33c0";
    const SHOW: &str = "b801000000";

    /// The start of the popup, from dx11, up to the jump that skips it. The stand-in aims all of it.
    const GAME_POPUP: &str = "48895c24105556574154415541564157488dac2450ffffff4881ecb0010000488b05aa40b104\
        4833c4488985a00000004d8bf04c8be94533ff4180785401751b488b0d99a5c204488b89a8010000e8ad09ffff84c0\
        0f8595040000";
    const POPUP_COOKIE_DISTANCE: usize = 0x22;
    const POPUP_CLIENT_DISTANCE: usize = 0x43;
    const POPUP_DIALOG_SETTING_DISTANCE: usize = 0x4F;
    const POPUP_SKIP_DISTANCE: usize = 0x57;
    const MARK_SHOWN: &str = "41c60601"; // mov byte [r14],1
    const POPUP_EPILOGUE: &str = "4881c4b0010000415f415e415d415c5f5e5d488b5c2410c3";

    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    static HIDES_FAILED_PERCEPTION: AtomicBool = AtomicBool::new(false);
    static HIDES_PASSIVE_IN_DIALOGS: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn find_settings(view: *const [usize; 5]) -> usize {
        let [world, same_world, ..] = *view;
        usize::from(world != 0 && world == same_world)
    }
    unsafe extern "system" fn read_setting(settings: usize) -> bool {
        settings == 1 && HIDES_FAILED_PERCEPTION.load(Ordering::Relaxed)
    }
    unsafe extern "system" fn read_dialog_setting() -> bool {
        HIDES_PASSIVE_IN_DIALOGS.load(Ordering::Relaxed)
    }

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap()).collect()
    }

    fn aim(code: &mut [u8], distance: usize, target: usize) {
        let value = target as i32 - (distance + 4) as i32;
        code[distance..distance + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn append_jump_to(code: &mut Vec<u8>, function: usize) -> usize {
        let start = code.len();
        code.extend(absolute_jump(function));
        start
    }

    /// Both functions, and where the popup and the pointer to the client are. The first is the log's,
    /// which returns 1 if it goes on to the dialog setting.
    fn stand_in() -> (Vec<u8>, usize, usize) {
        let mut code = bytes(LOG_PROLOGUE);
        let check = code.len();
        code.extend(bytes(GAME_LOG_CHECK));
        assert_eq!(code.len() - check, LOG_HIDDEN);
        code.extend([bytes(HIDE), bytes(LOG_EPILOGUE)].concat());
        code.resize(check + LOG_SHOWN, 0xCC);
        code.extend([bytes(SHOW), bytes(LOG_EPILOGUE)].concat());

        let popup = code.len();
        code.extend(bytes(GAME_POPUP));
        code.extend(bytes(MARK_SHOWN));
        let skip = code.len();
        code.extend(bytes(POPUP_EPILOGUE));

        let find = append_jump_to(&mut code, find_settings as *const () as usize);
        let read = append_jump_to(&mut code, read_setting as *const () as usize);
        let read_dialog = append_jump_to(&mut code, read_dialog_setting as *const () as usize);
        code.resize(code.len().next_multiple_of(8), 0xCC);
        let client = code.len();
        code.extend([0; 8]);

        aim(&mut code, check + FIND_SETTINGS_CALL + 1, find);
        aim(&mut code, check + READ_SETTING_CALL + 1, read);
        aim(&mut code, popup + POPUP_COOKIE_DISTANCE, client);
        aim(&mut code, popup + POPUP_CLIENT_DISTANCE, client);
        aim(&mut code, popup + POPUP_DIALOG_SETTING_DISTANCE, read_dialog);
        aim(&mut code, popup + POPUP_SKIP_DISTANCE, skip);
        (code, popup, client)
    }

    #[derive(Clone, Copy)]
    struct Roll {
        skill: u8,
        succeeded: bool,
        passive: bool,
    }

    impl Roll {
        fn component(self) -> [u8; 0x100] {
            let mut component = [0; 0x100];
            component[0x18] = self.passive.into();
            component[ROLL_SUCCEEDED] = self.succeeded.into();
            component[0x54] = 1; // in a dialog
            component[ROLL_SKILL] = self.skill;
            component
        }
    }

    unsafe fn is_in_log(function: *const u8, setting: bool, roll: Roll) -> bool {
        HIDES_FAILED_PERCEPTION.store(setting, Ordering::Relaxed);
        let function: unsafe extern "system" fn(roll: *const u8, world: *const u64) -> u32 =
            std::mem::transmute(function);
        let world = [0u64; 0x320 / 8];
        function(roll.component().as_ptr(), world.as_ptr()) == 1
    }

    unsafe fn has_popup(function: *const u8, setting: bool, dialog_setting: bool, roll: Roll) -> bool {
        HIDES_FAILED_PERCEPTION.store(setting, Ordering::Relaxed);
        HIDES_PASSIVE_IN_DIALOGS.store(dialog_setting, Ordering::Relaxed);
        let function: ShowPopup = std::mem::transmute(function);
        let mut component = roll.component();
        function(0, 0, component.as_mut_ptr());
        std::ptr::read_volatile(component.as_ptr()) == 1
    }

    #[test]
    fn the_dialog_log_hides_failed_passive_rolls_of_the_hidden_skills() {
        let _guard = ONE_AT_A_TIME.lock();
        let (code, ..) = stand_in();
        let function = win::executable_copy(&code).unwrap();
        unsafe {
            let fix = LogFix::install(function, code.len()).expect("site");
            for (skill, is_hidden) in EVERY_KIND {
                let failed = Roll { skill, succeeded: false, passive: true };
                assert_eq!(is_in_log(function, true, failed), !is_hidden, "skill {skill}");
                assert!(is_in_log(function, false, failed), "skill {skill} with the setting off");
                assert!(is_in_log(function, true, Roll { succeeded: true, ..failed }), "skill {skill}, success");
                assert!(is_in_log(function, true, Roll { passive: false, ..failed }), "skill {skill}, not passive");
            }
            fix.remove();
            assert_eq!(std::slice::from_raw_parts(function, code.len()), code);
        }
    }

    #[test]
    fn the_popup_hides_failed_rolls_of_the_hidden_skills() {
        let _guard = ONE_AT_A_TIME.lock();
        let (mut code, popup, client_pointer) = stand_in();
        let world = [0u64; 0x320 / 8];
        let mut client = [0usize; 0x200 / 8];
        client[CLIENT_WORLD / 8] = world.as_ptr() as usize;
        code[client_pointer..client_pointer + 8].copy_from_slice(&(client.as_ptr() as usize).to_le_bytes());
        let image = win::executable_copy(&code).unwrap();
        unsafe {
            let function = image.add(popup);
            let hook = PopupHook::install(image, code.len()).expect("site");
            for (skill, is_hidden) in EVERY_KIND {
                let failed = Roll { skill, succeeded: false, passive: true };
                let succeeded = Roll { succeeded: true, ..failed };
                assert_eq!(has_popup(function, true, false, failed), !is_hidden, "skill {skill}");
                assert!(has_popup(function, false, false, failed), "skill {skill} with the setting off");
                assert!(has_popup(function, true, false, succeeded), "skill {skill}, success");
                assert!(!has_popup(function, false, true, failed), "skill {skill}, dialog setting");
                assert!(!has_popup(function, true, true, succeeded), "skill {skill}, success, dialog setting");
            }
            hook.remove();
            assert_eq!(std::slice::from_raw_parts(image, code.len()), code);
        }
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_checks_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        assert_eq!(find_log_check(&game.file), Some(game.offset(Rva { dx11: 0x303b7c5, vulkan: 0x303b625 })));
        assert_eq!(find_popup(&game.file), Some(game.offset(Rva { dx11: 0x13b0c90, vulkan: 0x13b1ce0 })));
    }
}
