//! "Hide Failed Perception Rolls" also hides the combat log line of a roll with advantage or in a dialog.
//!
//! The game hides a failed roll if its text is exactly "Perception", "Survival" or "Investigation".
//! Advantage, a changed ability and being in a dialog add to that text, so those rolls were shown.
//! With this fix the game compares the skill instead, and hides Insight too. In a dialog it only hides
//! Perception and Insight.

use crate::detour::only_match;
use crate::win;

/// `test al,al; jz SHOWN`, for the setting, then the first text comparison. The event is in r14.
const SITE: &str = "84 C0 0F 84 ?? ?? ?? ?? 49 8D B6 60 01 00 00 48 8D 15 ?? ?? ?? ?? 83 3D ?? ?? ?? ?? 10 \
    48 0F 43 15 ?? ?? ?? ?? 8B 7E 10 89 7C 24 48";
const SHOWN_DISTANCE: usize = 4;
const TEXT_COMPARISONS: usize = 8;
/// Where the `jz HIDDEN` after each of the three comparisons has its distance.
const HIDDEN_DISTANCES: [usize; 3] = [0x77, 0xDC, 0x141];
/// The line is shown if none of the comparisons match.
const END: usize = 0x154;

const LOAD_SKILL: [u8; 4] = [0x41, 0x8A, 0x46, 0x10]; // mov al,[r14+10h]
const COMPARE_SKILL: u8 = 0x3C; // cmp al,imm8
const JUMP_IF_EQUAL: [u8; 2] = [0x0F, 0x84];
const JUMP: u8 = 0xE9;

const INVESTIGATION: u8 = 9;
const INSIGHT: u8 = 14;
const PERCEPTION: u8 = 16;
const SURVIVAL: u8 = 17;
/// The skills whose failed passive rolls the setting hides. In a dialog these are the ones that would
/// tell the player that there was something to notice. The game leaves out Insight.
pub const SKILLS_HIDDEN_EVERYWHERE: [u8; 2] = [PERCEPTION, INSIGHT];
const SKILLS_HIDDEN_OUTSIDE_DIALOGS: [u8; 2] = [SURVIVAL, INVESTIGATION];

const IS_IN_DIALOG: [u8; 8] = [0x41, 0x80, 0xBE, 0x58, 0x01, 0x00, 0x00, 0x00]; // cmp byte [r14+158h],0
const JUMP_IF_NOT_EQUAL: [u8; 2] = [0x0F, 0x85];

pub struct Fix {
    comparisons: *mut u8,
    replaced: Vec<u8>,
}

impl Fix {
    /// None, with nothing patched, unless the code is what we read.
    ///
    /// # Safety
    /// `image..image+length` must be readable, and no thread may be in the replaced comparisons.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let code = std::slice::from_raw_parts(image, length);
        let (comparisons, hidden) = find(code)?;
        let shown = comparisons - TEXT_COMPARISONS + END;
        let replacement = skill_comparisons(comparisons, shown, hidden);
        let replaced = code[comparisons..comparisons + replacement.len()].to_vec();
        let comparisons = image.add(comparisons);
        win::write_code(comparisons, &replacement).then_some(Self { comparisons, replaced })
    }

    pub fn address(&self) -> usize {
        self.comparisons as usize
    }

    pub fn remove(&self) {
        unsafe { win::write_code(self.comparisons, &self.replaced) };
    }
}

/// The offsets of the text comparisons, and of the code that skips the line.
fn find(code: &[u8]) -> Option<(usize, usize)> {
    let site = only_match(code, SITE)?;
    if jump_target(code, site + SHOWN_DISTANCE)? != site + END {
        return None;
    }
    let [first, second, third] = HIDDEN_DISTANCES.map(|distance| jump_target(code, site + distance));
    let hidden = first.filter(|_| first == second && second == third)?;
    Some((site + TEXT_COMPARISONS, hidden))
}

/// Where a `jz` goes, from the offset of the 4-byte distance that ends it.
fn jump_target(code: &[u8], distance: usize) -> Option<usize> {
    if code.get(distance - 2..distance)? != JUMP_IF_EQUAL {
        return None;
    }
    let bytes = code.get(distance..distance + 4)?.try_into().ok()?;
    (distance + 4).checked_add_signed(i32::from_le_bytes(bytes) as isize)
}

/// Code for `start` that goes to `hidden` for the hidden skills. The dialog setting is checked at `shown`.
fn skill_comparisons(start: usize, shown: usize, hidden: usize) -> Vec<u8> {
    let hide = |code: &mut Vec<u8>, skills: [u8; 2]| {
        for skill in skills {
            code.extend([COMPARE_SKILL, skill]);
            jump_to(code, &JUMP_IF_EQUAL, start, hidden);
        }
    };
    let mut code = LOAD_SKILL.to_vec();
    hide(&mut code, SKILLS_HIDDEN_EVERYWHERE);
    code.extend(IS_IN_DIALOG);
    jump_to(&mut code, &JUMP_IF_NOT_EQUAL, start, shown);
    hide(&mut code, SKILLS_HIDDEN_OUTSIDE_DIALOGS);
    jump_to(&mut code, &[JUMP], start, shown);
    code
}

fn jump_to(code: &mut Vec<u8>, jump: &[u8], start: usize, target: usize) {
    code.extend(jump);
    let end = start + code.len() + 4;
    code.extend((target as i32 - end as i32).to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detour::absolute_jump;
    use crate::game_exe::{GameExe, Rva};

    const ARCANA: u8 = 7;
    const NO_SKILL: u8 = 18;

    /// The game's code from `SITE` to `END`, from dx11. The stand-in aims its jumps, calls and strings.
    const GAME_CHECK: &str = "84c00f844c010000498db660010000488d15e6ba0a03833df3ba0a0310480f4315d7ba0a03\
        8b7e10897c2448448b3dd9ba0a0344897c2440488d442440488d4c2448443bff480f4dc1488bce448b66144183fc10\
        7203488b0e4c6300e83b1902028bd3413bff0f9fc28bcb0f9cc12bd18d044285c00f8404050000\
        488d1592ba0a03833d9fba0a0310480f431583ba0a03897c2440448b3d88ba0a0344897c2448488d442448\
        488d4c2440443bff480f4dc1488bce4183fc107203488b0e4c6300e8d61802028bd3413bff0f9fc28bcb0f9cc1\
        2bd18d044285c00f849f040000488d15fdb90a03833d0aba0a0310480f4315eeb90a03897c2440448b3df3b90a03\
        44897c2448488d442448488d4c2440443bff480f4dc14183fc107203488b364c6300488bcee8711802028bd3\
        413bff0f9fc28bcb0f9cc12bd18d044285c00f843a0400004c8b7c24584c8b642460488b7c2450";
    /// Per comparison: text, capacity, heap text, size, and the call that compares.
    const STRING_DISTANCES: [[usize; 5]; 3] =
        [[0x12, 0x18, 0x21, 0x2F, 0x5D], [0x7E, 0x84, 0x8D, 0x98, 0xC2], [0xE3, 0xE9, 0xF2, 0xFD, 0x127]];

    // Saves what the game's code restores, then event to r14, 0 to ebx and the setting to al.
    const PROLOGUE: &str = "5356574154415641574883ec784c897c24584c8964246048897c24504c8bf133db8ac2";
    const SHOW: &str = "b801000000eb02";
    const HIDE: &str = "33c0";
    const EPILOGUE: &str = "4883c478415f415e415c5f5e5bc3";

    /// The game's string: 16 bytes of text or a pointer to it, the size, and the capacity.
    #[repr(C)]
    struct GameString {
        text: [u8; 16],
        size: u32,
        capacity: u32,
    }

    impl GameString {
        fn new(text: &str) -> Self {
            let mut bytes = [0; 16];
            let is_inline = text.len() < 16;
            if is_inline {
                bytes[..text.len()].copy_from_slice(text.as_bytes());
            } else {
                bytes[..8].copy_from_slice(&(text.as_ptr() as u64).to_le_bytes());
            }
            Self { text: bytes, size: text.len() as u32, capacity: if is_inline { 15 } else { text.len() as u32 } }
        }

        fn to_bytes(&self) -> Vec<u8> {
            [&self.text[..], &self.size.to_le_bytes(), &self.capacity.to_le_bytes()].concat()
        }
    }

    unsafe extern "system" fn compare_bytes(left: *const u8, right: *const u8, length: usize) -> i32 {
        let [left, right] = [left, right].map(|bytes| std::slice::from_raw_parts(bytes, length));
        left.cmp(right) as i32
    }

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap()).collect()
    }

    /// Writes the distance to `target` from the end of an instruction with `rest` bytes after the field.
    fn aim(code: &mut [u8], distance: usize, rest: usize, target: usize) {
        let value = target as i32 - (distance + 4 + rest) as i32;
        code[distance..distance + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// A function around the game's check that returns 1 if the line is shown.
    fn stand_in() -> Vec<u8> {
        let mut code = bytes(PROLOGUE);
        let check = code.len();
        code.extend(bytes(GAME_CHECK));
        assert_eq!(code.len() - check, END);
        code.extend(bytes(SHOW));
        let hide = code.len();
        code.extend(bytes(HIDE));
        code.extend(bytes(EPILOGUE));
        let compare = code.len();
        code.extend(absolute_jump(compare_bytes as *const () as usize));

        for (index, name) in ["Perception", "Survival", "Investigation"].into_iter().enumerate() {
            code.resize(code.len().next_multiple_of(8), 0xCC);
            let string = code.len();
            code.extend(GameString::new(name).to_bytes());
            let [text, capacity, heap_text, size, call] = STRING_DISTANCES[index].map(|distance| check + distance);
            aim(&mut code, text, 0, string);
            aim(&mut code, capacity, 1, string + 0x14);
            aim(&mut code, heap_text, 0, string);
            aim(&mut code, size, 0, string + 0x10);
            aim(&mut code, call, 0, compare);
            aim(&mut code, check + HIDDEN_DISTANCES[index], 0, hide);
        }
        code
    }

    unsafe fn is_shown(function: *const u8, setting: bool, skill: u8, in_dialog: bool, text: &str) -> bool {
        let function: unsafe extern "system" fn(event: *const u8, setting: bool) -> u32 = std::mem::transmute(function);
        let mut event = [0u64; 0x190 / 8];
        let start = event.as_mut_ptr().cast::<u8>();
        start.add(0x10).write(skill);
        start.add(0x158).write(in_dialog.into());
        start.add(0x160).cast::<GameString>().write(GameString::new(text));
        function(start, setting) == 1
    }

    #[test]
    fn a_failed_roll_is_hidden_by_its_skill() {
        let code = stand_in();
        let function = win::executable_copy(&code).unwrap();
        unsafe {
            assert!(!is_shown(function, true, PERCEPTION, false, "Perception"));
            assert!(is_shown(function, true, PERCEPTION, false, "PerceptionAdvantage"), "the game shows it");
            let fix = Fix::install(function, code.len()).expect("site");

            for (skill, text, shown) in [
                (PERCEPTION, "Perception", false),
                (PERCEPTION, "PerceptionAdvantage", false),
                (PERCEPTION, "PerceptionDisadvantage", false),
                (SURVIVAL, "Survival", false),
                (SURVIVAL, "SurvivalAdvantage", false),
                (INVESTIGATION, "Investigation", false),
                (INVESTIGATION, "InvestigationDisadvantage", false),
                (ARCANA, "Arcana", true),
                (ARCANA, "ArcanaAdvantage", true),
                (NO_SKILL, "Wisdom", true),
            ] {
                assert_eq!(is_shown(function, true, skill, false, text), shown, "{text}");
                assert!(is_shown(function, false, skill, false, text), "{text} with the setting off");
            }
            assert!(!is_shown(function, true, PERCEPTION, true, "PerceptionDialogueCheck"));
            assert!(!is_shown(function, true, INSIGHT, true, "InsightDialogueCheck"));
            assert!(is_shown(function, true, SURVIVAL, true, "SurvivalDialogueCheck"));
            assert!(is_shown(function, true, INVESTIGATION, true, "InvestigationDialogueCheck"));
            assert!(is_shown(function, true, ARCANA, true, "ArcanaDialogueCheck"));
            assert!(!is_shown(function, true, INSIGHT, false, "Insight"));

            fix.remove();
            assert_eq!(std::slice::from_raw_parts(function, code.len()), code);
        }
    }

    #[test]
    fn nothing_is_patched_if_a_comparison_goes_somewhere_else() {
        let mut code = stand_in();
        let site = find(&code).unwrap().0 - TEXT_COMPARISONS;
        code[site + HIDDEN_DISTANCES[2]] ^= 1;
        assert!(find(&code).is_none());
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_check_in_the_game_exe_is_the_one_we_read() {
        let game = GameExe::open();
        let (comparisons, hidden) = find(&game.file).expect("site");
        assert_eq!(comparisons, game.offset(Rva { dx11: 0x2e4633c, vulkan: 0x2e4619c }));
        assert_eq!(hidden, game.offset(Rva { dx11: 0x2e468b3, vulkan: 0x2e46713 }));
    }
}
