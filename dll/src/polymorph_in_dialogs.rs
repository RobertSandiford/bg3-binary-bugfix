//! Disguised and Starry Form characters are shown in dialogs when they are not the active one.
//!
//! The game leaves out any such character with a status in SG_Polymorph. With this fix the status
//! must also be in SG_DropForNonMutingDialog, which the forms that cannot take part are in. Wild
//! Shapes stay hidden either way, because the game tests the two beast shape groups separately.
//! This only narrows the game's test, so it never hides a character that the game shows.

use crate::detour::{absolute_jump, Detour};
use crate::pattern::{self, B};

// `mov eax,[rax+18h]; bt rax,0Fh; jnc next; test byte [rsi+0A4h],1; jz hidden; next: add rbx,8`
// with the status prototype in rax and the status in rsi.
const SITE: &str = "8B 40 18 48 0F BA E0 0F 73 09 F6 86 A4 00 00 00 01 74 ?? 48 83 C3 08";
/// The length of the site up to `next`.
const TEST_LENGTH: usize = 19;

// The prototype's 64-bit status group mask is at 18h.
const TEST_POLYMORPH: [u8; 4] = [0xF6, 0x40, 0x19, 0x80]; // test byte [rax+19h],80h (bit 15)
const TEST_DROP_FOR_DIALOG: [u8; 4] = [0xF6, 0x40, 0x1C, 0x20]; // test byte [rax+1Ch],20h (bit 37)
const TEST_STATUS_FLAG: [u8; 7] = [0xF6, 0x86, 0xA4, 0x00, 0x00, 0x00, 0x01]; // test byte [rsi+0A4h],1
const JUMP_IF_ZERO: u8 = 0x74;

pub struct Hook {
    detour: Detour,
}

impl Hook {
    /// None, with nothing patched, unless the test is found exactly once.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let mut parsed = [B::Any; 32];
        let parsed_length = pattern::parse(SITE, &mut parsed)?;
        let haystack = std::slice::from_raw_parts(image, length);
        let (count, first) = pattern::find_all(haystack, &parsed[..parsed_length]);
        let test = image.add(first.filter(|_| count == 1)?);

        let next = test as usize + TEST_LENGTH;
        let to_hidden = test.add(TEST_LENGTH - 1).cast::<i8>().read();
        let hidden = next.wrapping_add_signed(isize::from(to_hidden));
        let replacement = crate::win::executable_copy(&narrower_test(next, hidden))?;
        let detour = Detour::replace_at(test, TEST_LENGTH, replacement as usize)?;
        Some(Self { detour })
    }

    pub fn address(&self) -> usize {
        self.detour.address()
    }

    pub fn remove(&self) {
        self.detour.remove();
    }
}

/// Code that goes on at `hidden` if the status hides its character, and at `next` if not.
fn narrower_test(next: usize, hidden: usize) -> Vec<u8> {
    let to_next = absolute_jump(next);
    let to_hidden = absolute_jump(hidden);
    let flag_test_length = TEST_STATUS_FLAG.len() + 2;
    let drop_test_length = TEST_DROP_FOR_DIALOG.len() + 2;

    let mut code = Vec::new();
    code.extend(TEST_POLYMORPH);
    code.extend([JUMP_IF_ZERO, (drop_test_length + flag_test_length) as u8]);
    code.extend(TEST_DROP_FOR_DIALOG);
    code.extend([JUMP_IF_ZERO, flag_test_length as u8]);
    code.extend(TEST_STATUS_FLAG);
    code.extend([JUMP_IF_ZERO, to_next.len() as u8]);
    code.extend(to_next);
    code.extend(to_hidden);
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use crate::win;

    const POLYMORPH: u64 = 1 << 15;
    const DISGUISE: u64 = 1 << 18;
    const DROP_FOR_NON_MUTING_DIALOG: u64 = 1 << 37;
    const REMOVE_ON_RESPEC: u64 = 1 << 44;

    type IsShown = unsafe extern "system" fn(prototype: *const u8, status: *const u8) -> u32;

    /// A function around the game's test of one status, and its length.
    fn stand_in() -> (*mut u8, usize) {
        let test = SITE.replace("??", "0C");
        let code: Vec<u8> = ["56 53 48 89 C8 48 89 D6", &test, "B8 01 00 00 00 5B 5E C3", "31 C0 5B 5E C3"]
            .join(" ")
            .split(' ')
            .map(|byte| u8::from_str_radix(byte, 16).unwrap())
            .collect();
        (win::executable_copy(&code).unwrap(), code.len())
    }

    unsafe fn is_shown(function: *mut u8, groups: u64, status_flag: u8) -> bool {
        let mut prototype = [0u8; 0x40];
        prototype[0x18..0x20].copy_from_slice(&groups.to_le_bytes());
        let mut status = [0u8; 0xB0];
        status[0xA4] = status_flag;
        let function: IsShown = std::mem::transmute(function);
        function(prototype.as_ptr(), status.as_ptr()) == 1
    }

    #[test]
    fn only_a_polymorph_that_is_dropped_for_dialogs_hides_its_character() {
        let (function, length) = stand_in();
        unsafe {
            assert!(!is_shown(function, POLYMORPH, 0), "the game hides every polymorph");
            let hook = Hook::install(function, length).expect("site");
            for (name, groups, status_flag, shown) in [
                ("Starry Form", POLYMORPH | REMOVE_ON_RESPEC, 0, true),
                ("Disguise Self", POLYMORPH | DISGUISE | REMOVE_ON_RESPEC, 0, true),
                ("Gaseous Form", POLYMORPH | DROP_FOR_NON_MUTING_DIALOG | REMOVE_ON_RESPEC, 0, false),
                ("Gaseous Form with the status flag", POLYMORPH | DROP_FOR_NON_MUTING_DIALOG, 1, true),
                ("Silenced", DROP_FOR_NON_MUTING_DIALOG, 0, true),
                ("no groups", 0, 0, true),
                ("every other group", !(POLYMORPH | DROP_FOR_NON_MUTING_DIALOG), 0, true),
            ] {
                assert_eq!(is_shown(function, groups, status_flag), shown, "{name}");
            }
            hook.remove();
            assert!(!is_shown(function, POLYMORPH, 0), "removing the hook brings the game's test back");
        }
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_site_in_the_game_exe_is_the_one_we_read() {
        let game = GameExe::open();
        assert_eq!(game.only_match(SITE), game.offset(Rva { dx11: 0x2054038, vulkan: 0x2055178 }));
    }
}
