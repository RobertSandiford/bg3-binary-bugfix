//! An action resource left over from a removed mod does not hide a character's other resources.
//!
//! The UI goes through a character's resources and looks up the definition of each. If there is none
//! it leaves the function, so the resources after it are never shown or updated. With this fix it
//! goes on with the next one, as the game does for a removed resource that was not shown.

use crate::detour::only_match;
use crate::win;

/// In `ViewModelProvider::UpdateAllCharacterActionResources`: look up the definition of the resource
/// at rsi, leave if there is none, and go to `REMOVED_SITE` if the resource was removed.
const LOOKUP_SITE: &str = "49 8B 8D 80 02 00 00 48 8B 01 48 8B D6 FF 50 28 4C 8B F8 48 89 45 48 48 85 C0 \
    0F 84 ?? ?? ?? ?? 80 7E 10 00 0F 85 ?? ?? ?? ??";
const LEAVE_DISTANCE: usize = 28;
const REMOVED_DISTANCE: usize = 38;

/// `test rdi,rdi; jz NEXT_RESOURCE`, where rdi is what the UI shows for the resource.
const REMOVED_SITE: [u8; 5] = [0x48, 0x85, 0xFF, 0x0F, 0x84];
/// `mov r12,[rsp+48h]; add rsi,18h`
const NEXT_RESOURCE: [u8; 9] = [0x4C, 0x8B, 0x64, 0x24, 0x48, 0x48, 0x83, 0xC6, 0x18];

pub struct Fix {
    leave_distance: *mut u8,
    replaced: [u8; 4],
}

impl Fix {
    /// None, with nothing patched, unless the code is what we read.
    ///
    /// # Safety
    /// `image..image+length` must be readable, and no thread may be in the patched jump.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let code = std::slice::from_raw_parts(image, length);
        let (leave_distance, next_resource) = find(code)?;
        let replaced = code[leave_distance..leave_distance + 4].try_into().ok()?;
        let to_next_resource = i32::try_from(next_resource as isize - (leave_distance + 4) as isize).ok()?;
        let leave_distance = image.add(leave_distance);
        win::write_code(leave_distance, &to_next_resource.to_le_bytes()).then_some(Self { leave_distance, replaced })
    }

    pub fn address(&self) -> usize {
        self.leave_distance as usize
    }

    pub fn remove(&self) {
        unsafe { win::write_code(self.leave_distance, &self.replaced) };
    }
}

/// The offsets of the distance of the jump that leaves, and of the step to the next resource.
fn find(code: &[u8]) -> Option<(usize, usize)> {
    let lookup = only_match(code, LOOKUP_SITE)?;
    let removed = jump_target(code, lookup + REMOVED_DISTANCE)?;
    let next_resource_distance = removed + REMOVED_SITE.len();
    if code.get(removed..next_resource_distance)? != REMOVED_SITE {
        return None;
    }
    let next_resource = jump_target(code, next_resource_distance)?;
    let step = code.get(next_resource..next_resource + NEXT_RESOURCE.len())?;
    (step == NEXT_RESOURCE).then_some((lookup + LEAVE_DISTANCE, next_resource))
}

/// Where a jump goes, from the offset of the 4-byte distance that ends it.
fn jump_target(code: &[u8], distance: usize) -> Option<usize> {
    let bytes = code.get(distance..distance + 4)?.try_into().ok()?;
    (distance + 4).checked_add_signed(i32::from_le_bytes(bytes) as isize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};

    /// A resource as the UI goes through them.
    #[repr(C)]
    struct Resource {
        id: u64,
        rest_of_uuid: u64,
        was_removed: u8,
    }
    const UNDEFINED: u64 = 0;

    /// Returns the address of the id in place of a definition, for the stand-in to write to `shown`.
    unsafe extern "system" fn find_definition(_definitions: usize, resource: *const Resource) -> *const u64 {
        if (*resource).id == UNDEFINED { std::ptr::null() } else { &(*resource).id }
    }

    type ShowResources = unsafe extern "system" fn(
        provider: *const usize, first: *const Resource, end: *const Resource, shown: *mut u32,
    ) -> usize;

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap_or(0)).collect()
    }

    /// Writes the distance from the end of a 4-byte field to `target`.
    fn aim(code: &mut [u8], distance: usize, target: usize) {
        code[distance..distance + 4].copy_from_slice(&(target as i32 - distance as i32 - 4).to_le_bytes());
    }

    /// A loop around the game's lookup that writes the ids it shows, and returns how many.
    fn stand_in() -> Vec<u8> {
        let mut code = bytes(
            "55 56 57 41 54 41 55 41 57 53 48 81 EC A0 00 00 00 48 8D 6C 24 40 \
            4C 8B E9 48 8B F2 4C 89 45 10 4C 89 4C 24 48 33 DB", // r13, rsi, end, shown, count
        );
        let start = code.len();
        code.extend(bytes("33 FF 45 33 E4")); // nothing shown yet; the game uses r12 for a flag here
        let lookup = code.len();
        code.extend(bytes(LOOKUP_SITE));
        // mov r12,[rsp+48h]; mov eax,[r15]; mov [r12+rbx*4],eax; inc ebx; jmp next
        code.extend(bytes("4C 8B 64 24 48 41 8B 07 41 89 04 9C FF C3 E9 ?? ?? ?? ??"));
        let shown_to_next = code.len() - 4;
        let removed = code.len();
        code.extend(REMOVED_SITE);
        let removed_to_next = code.len();
        code.extend([0; 4]);
        code.push(0xCC);
        let next = code.len();
        code.extend(NEXT_RESOURCE);
        code.extend(bytes("48 3B 75 10 0F 85 ?? ?? ?? ??")); // cmp rsi,end; jne start
        let next_to_start = code.len() - 4;
        let leave = code.len();
        code.extend(bytes("8B C3 48 81 C4 A0 00 00 00 5B 41 5F 41 5D 41 5C 5F 5E 5D C3"));

        aim(&mut code, lookup + LEAVE_DISTANCE, leave);
        aim(&mut code, lookup + REMOVED_DISTANCE, removed);
        aim(&mut code, shown_to_next, next);
        aim(&mut code, removed_to_next, next);
        aim(&mut code, next_to_start, start);
        code
    }

    unsafe fn shown(function: *const u8, ids: &[u64]) -> Vec<u32> {
        let show_resources: ShowResources = std::mem::transmute(function);
        let mut functions = [0usize; 6];
        functions[0x28 / 8] = find_definition as *const () as usize;
        let definitions = [functions.as_ptr() as usize];
        let mut provider = [0usize; 0x51];
        provider[0x280 / 8] = definitions.as_ptr() as usize;

        let resources: Vec<Resource> =
            ids.iter().map(|&id| Resource { id, rest_of_uuid: 0, was_removed: 0 }).collect();
        let range = resources.as_ptr_range();
        let mut shown = vec![0; ids.len()];
        let count = show_resources(provider.as_ptr(), range.start, range.end, shown.as_mut_ptr());
        shown.truncate(count);
        shown
    }

    #[test]
    fn a_resource_without_a_definition_does_not_hide_the_others() {
        let code = stand_in();
        assert_eq!(std::mem::size_of::<Resource>(), 0x18);
        let function = win::executable_copy(&code).unwrap();
        unsafe {
            assert_eq!(shown(function, &[1, UNDEFINED, 2, 3]), [1], "the game stops at it");
            let fix = Fix::install(function, code.len()).expect("site");

            assert_eq!(shown(function, &[1, 2, 3]), [1, 2, 3]);
            assert_eq!(shown(function, &[1, UNDEFINED, 2, 3]), [1, 2, 3], "in the middle");
            assert_eq!(shown(function, &[UNDEFINED, UNDEFINED, 1]), [1], "at the start");
            assert_eq!(shown(function, &[1, UNDEFINED]), [1], "at the end");
            assert_eq!(shown(function, &[UNDEFINED]), [0; 0], "alone");

            fix.remove();
            assert_eq!(std::slice::from_raw_parts(function, code.len()), code);
        }
    }

    #[test]
    fn nothing_is_patched_if_the_next_step_is_not_the_one_we_read() {
        let mut code = stand_in();
        let step = find(&code).unwrap().1;
        code[step] ^= 1;
        assert!(find(&code).is_none());
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_lookup_in_the_game_exe_is_the_one_we_read() {
        let game = GameExe::open();
        let (leave_distance, next_resource) = find(&game.file).expect("site");
        let lookup = game.offset(Rva { dx11: 0x131f85e, vulkan: 0x13208be });
        assert_eq!(leave_distance, lookup + LEAVE_DISTANCE);
        assert_eq!(next_resource, game.offset(Rva { dx11: 0x1320534, vulkan: 0x1321594 }));
        // Before the fix it leaves the function.
        let leave = game.offset(Rva { dx11: 0x1320906, vulkan: 0x1321966 });
        assert_eq!(jump_target(&game.file, leave_distance), Some(leave));
    }
}
