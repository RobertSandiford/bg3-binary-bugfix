//! The beast shape tests inside the engine's check of who is shown in a dialog.

use crate::pattern::{self, B};
use crate::win;

// `bt rax,<group bit>; jnc; test byte [rsi+0xa4],1; jz; add rbx,8`
pub const BEAST_SHAPE_SITE: &str =
    "48 0F BA E0 15 73 0D F6 86 A4 00 00 00 01 0F 84 ?? ?? ?? ?? 48 83 C3 08";
pub const NPC_BEAST_SHAPE_SITE: &str =
    "48 0F BA E0 16 73 0D F6 86 A4 00 00 00 01 0F 84 ?? ?? ?? ?? 48 83 C3 08";
const BRANCH_OFFSET: usize = 5;
const JNC: u8 = 0x73;
const JMP: u8 = 0xEB;

/// One status group test. Switched off, its branch always skips the rejection.
pub struct GroupTest {
    branch: *mut u8,
}

impl GroupTest {
    /// None unless the site occurs exactly once.
    ///
    /// # Safety
    /// `image..image+length` must be readable for as long as the result is used.
    pub unsafe fn find(site: &str, image: *mut u8, length: usize) -> Option<Self> {
        let mut parsed = [B::Any; 32];
        let parsed_length = pattern::parse(site, &mut parsed)?;
        let haystack = std::slice::from_raw_parts(image, length);
        let (count, first) = pattern::find_all(haystack, &parsed[..parsed_length]);
        let start = first.filter(|_| count == 1)?;
        Some(Self { branch: image.add(start + BRANCH_OFFSET) })
    }

    pub fn address(&self) -> usize {
        self.branch as usize
    }

    pub fn is_off(&self) -> bool {
        win::read::<u8>(self.address()) == Some(JMP)
    }

    /// False if the byte is neither original nor ours, or cannot be written.
    pub fn set_off(&self, off: bool) -> bool {
        if !matches!(win::read::<u8>(self.address()), Some(JNC | JMP)) {
            return false;
        }
        let byte = if off { JMP } else { JNC };
        unsafe { win::write_code(self.branch, &[byte]) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};

    fn bytes(site: &str) -> Vec<u8> {
        site.split(' ').map(|byte| u8::from_str_radix(byte, 16).unwrap_or(0x35)).collect()
    }

    fn image_with(sites: &[&str]) -> Vec<u8> {
        let mut image = vec![0xCC; 64];
        for site in sites {
            image.extend(bytes(site));
            image.extend([0xCC; 16]);
        }
        image
    }

    fn find_in(site: &str, image: &mut [u8]) -> Option<GroupTest> {
        unsafe { GroupTest::find(site, image.as_mut_ptr(), image.len()) }
    }

    #[test]
    fn switching_off_turns_the_branch_into_a_jump_and_back() {
        let mut image = image_with(&[BEAST_SHAPE_SITE]);
        let test = find_in(BEAST_SHAPE_SITE, &mut image).expect("site");
        assert!(test.set_off(true));
        assert!(test.is_off());
        assert_eq!(win::read::<u8>(test.address()), Some(0xEB));
        assert!(test.set_off(false));
        assert_eq!(win::read::<u8>(test.address()), Some(0x73));
    }

    #[test]
    fn a_site_that_is_not_unique_is_not_used() {
        assert!(find_in(BEAST_SHAPE_SITE, &mut image_with(&[])).is_none());
        let twice = [BEAST_SHAPE_SITE, BEAST_SHAPE_SITE];
        assert!(find_in(BEAST_SHAPE_SITE, &mut image_with(&twice)).is_none());
    }

    #[test]
    fn a_byte_someone_else_changed_is_left_alone() {
        let mut image = image_with(&[BEAST_SHAPE_SITE]);
        let test = find_in(BEAST_SHAPE_SITE, &mut image).expect("site");
        unsafe { (test.address() as *mut u8).write_volatile(0x90) };
        assert!(!test.set_off(true));
        assert_eq!(win::read::<u8>(test.address()), Some(0x90));
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_sites_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        for (site, branch) in [
            (BEAST_SHAPE_SITE, Rva { dx11: 0x2053fa0, vulkan: 0x20550e0 }),
            (NPC_BEAST_SHAPE_SITE, Rva { dx11: 0x2053ff0, vulkan: 0x2055130 }),
        ] {
            assert_eq!(game.only_match(site) + BRANCH_OFFSET, game.offset(branch), "{site}");
        }
    }
}
