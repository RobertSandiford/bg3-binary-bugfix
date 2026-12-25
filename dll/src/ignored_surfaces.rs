//! A surface that a character ignores has no effect on them in another surface either.
//!
//! The game leaves out ignored surfaces when it decides whether a character is in any surface. It
//! then evaluates the ground and cloud layers one by one, without asking again, so a second surface
//! brought the ignored one back. We ask again for each layer, and leave an ignored one as the game
//! leaves the ground layer for a character who floats.

use crate::detour::{absolute_jump, call_target, only_match, Detour};
use crate::win;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// `esv::StatusInSurface::EvaluateSurface`: leaves if the layer has no surface, then reads its type.
const SURFACE_TYPE_SITE: &str = "0F 84 ?? ?? ?? ?? 49 8B 95 A8 00 00 00 48 89 55 38 0F B7 C8 \
    48 8B 82 90 01 00 00 48 8B 14 C8 48 89 55 A0 0F B6 42 10 88 44 24 70 4C 63 AB F4 01 00 00";
const LEAVE_DISTANCE: usize = 2;
const LEAVE_NEXT: usize = 6;
/// Loads the surface, then its type into al. Nothing jumps into the middle of it.
const READ_TYPE: usize = 0x1b;
const READ_TYPE_LENGTH: usize = 16;

/// `esv::StatusInSurface::PrepareEval`: calls `eoc::sight::GetIgnoredSurfaces`.
const GET_IGNORED_SITE: &str = "48 8D 55 D0 48 8D 4D 98 E8 ?? ?? ?? ?? 90 45 32 C0 45 84 F6 0F 84";
const GET_IGNORED_CALL: usize = 8;
/// Where that function looks up the entity's component.
const LOOK_UP: usize = 0x55;
const LOOK_UP_CODE: [u8; 8] = [0x48, 0x8B, 0xD1, 0x49, 0x8B, 0x48, 0x08, 0xE8];
const LOOK_UP_CALL: usize = LOOK_UP + 7;

/// For the log.
pub static HAS_LEFT_OUT: AtomicBool = AtomicBool::new(false);

/// `eoc::sight::IgnoreSurfacesComponent`, a hash set of surface types.
#[repr(C)]
struct IgnoredSurfaces {
    hash: [usize; 4],
    types: *const u8,
    capacity: u32,
    count: u32,
}

type GetIgnoredSurfaces = unsafe extern "system" fn(world: usize, entity: u64) -> *const IgnoredSurfaces;
static GET_IGNORED_SURFACES: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
struct EntityRef {
    entity: u64,
    world: usize,
}

unsafe extern "system" fn is_ignored(surface_type: u8, owner: *const EntityRef) -> bool {
    let get_ignored_surfaces: GetIgnoredSurfaces =
        std::mem::transmute(GET_IGNORED_SURFACES.load(Ordering::Acquire));
    let Some(ignored) = get_ignored_surfaces((*owner).world, (*owner).entity).as_ref() else {
        return false;
    };
    let is_ignored = (0..ignored.count as usize).any(|index| ignored.types.add(index).read() == surface_type);
    if is_ignored {
        HAS_LEFT_OUT.store(true, Ordering::Relaxed);
    }
    is_ignored
}

pub struct Hook {
    detour: Detour,
}

impl Hook {
    /// None, with nothing patched, unless both functions are found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let code = std::slice::from_raw_parts(image, length);
        let site = image.add(only_match(code, SURFACE_TYPE_SITE)?);
        let get_ignored = call_target(image.add(only_match(code, GET_IGNORED_SITE)? + GET_IGNORED_CALL))? as *const u8;
        if std::slice::from_raw_parts(get_ignored.add(LOOK_UP), LOOK_UP_CODE.len()) != LOOK_UP_CODE {
            return None;
        }
        GET_IGNORED_SURFACES.store(call_target(get_ignored.add(LOOK_UP_CALL))?, Ordering::Release);

        let read_type = site.add(READ_TYPE);
        let leave_distance = site.add(LEAVE_DISTANCE).cast::<i32>().read_unaligned();
        let leave = (site as usize + LEAVE_NEXT).wrapping_add_signed(leave_distance as isize);
        let read_type_code = std::slice::from_raw_parts(read_type, READ_TYPE_LENGTH);
        let replacement = ask_after(read_type_code, read_type as usize + READ_TYPE_LENGTH, leave);
        let replacement = win::executable_copy(&replacement)? as usize;
        Detour::replace_at(read_type, READ_TYPE_LENGTH, replacement).map(|detour| Self { detour })
    }

    pub fn address(&self) -> usize {
        self.detour.address()
    }

    pub fn remove(&self) {
        self.detour.remove();
    }
}

/// Code that runs `read_type`, then goes on at `leave` if the status's owner ignores that type of
/// surface, or else at `resume`. The game has nothing in the registers that a call may change.
fn ask_after(read_type: &[u8], resume: usize, leave: usize) -> Vec<u8> {
    let mut code = read_type.to_vec();
    code.extend([0x0F, 0xB6, 0xC8]); // movzx ecx, al
    code.extend([0x48, 0x8D, 0x55, 0x40]); // lea rdx, [rbp+0x40] (the owner)
    code.extend([0x48, 0xB8]); // mov rax, is_ignored
    code.extend((is_ignored as *const () as u64).to_le_bytes());
    code.extend([0xFF, 0xD0]); // call rax
    code.extend([0x84, 0xC0]); // test al, al
    let to_resume = absolute_jump(resume);
    code.extend([0x75, to_resume.len() as u8]); // jne leave
    code.extend(to_resume);
    code.extend(absolute_jump(leave));
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};

    const FIRE: u8 = 1;
    const DARKNESS: u8 = 2;
    const FOG: u8 = 3;
    const NO_SURFACE: u16 = 0xffff;

    const WORLD: usize = 0x1234;
    const WARLOCK: u64 = 10;
    const FIGHTER: u64 = 11;
    /// Has the component, with nothing in it.
    const FORMER_WARLOCK: u64 = 12;

    const STATUS_VALUE: i32 = 0x100;

    unsafe extern "system" fn get_ignored_surfaces(world: usize, entity: u64) -> *const IgnoredSurfaces {
        assert_eq!(world, WORLD);
        let types: &[u8] = match entity {
            WARLOCK => &[DARKNESS, FOG],
            FORMER_WARLOCK => &[],
            _ => return std::ptr::null(),
        };
        // Leaked, as the game keeps it too.
        let component =
            IgnoredSurfaces { hash: [0; 4], types: types.as_ptr(), capacity: 4, count: types.len() as u32 };
        Box::leak(Box::new(component))
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap_or(0)).collect()
    }

    /// The site in a function that returns the type plus the status's value, or 0 if it leaves.
    /// It is followed by the other site, and by the functions which that leads to.
    fn stand_in() -> Vec<u8> {
        let mut site = bytes(SURFACE_TYPE_SITE);
        let evaluated = bytes("0F B6 44 24 70 4C 01 E8 EB 02"); // movzx eax, [rsp+0x70]; add rax, r13; jmp over leave
        let leave_distance = (site.len() + evaluated.len() - LEAVE_NEXT) as i32;
        site[LEAVE_DISTANCE..LEAVE_NEXT].copy_from_slice(&leave_distance.to_le_bytes());

        let mut get_ignored = bytes(GET_IGNORED_SITE);
        let to_function = (get_ignored.len() - GET_IGNORED_CALL - 5) as i32;
        get_ignored[GET_IGNORED_CALL + 1..GET_IGNORED_CALL + 5].copy_from_slice(&to_function.to_le_bytes());

        [
            bytes("55 53 41 55 48 81 EC 80 00 00 00"), // push rbp, rbx, r13; sub rsp, 0x80
            bytes("48 8B EA 4D 8B E8 49 8B D9"),       // mov rbp, rdx; mov r13, r8; mov rbx, r9
            bytes("0F B7 C1 66 3D FF FF"),             // movzx eax, cx; cmp ax, NO_SURFACE
            site,
            evaluated,
            bytes("33 C0"),                               // leave: xor eax, eax
            bytes("48 81 C4 80 00 00 00 41 5D 5B 5D C3"), // add rsp, 0x80; pop r13, rbx, rbp; ret
            get_ignored,
            vec![0xCC; LOOK_UP],
            LOOK_UP_CODE.to_vec(),
            vec![0; 4], // to the next instruction
            bytes("48 B8"),
            (get_ignored_surfaces as *const () as u64).to_le_bytes().to_vec(),
            bytes("FF E0"),
        ]
        .concat()
    }

    /// What `function` returns for `entity` with a surface of this type on the layer.
    fn evaluate(function: *const u8, entity: u64, surface_type: Option<u8>) -> u64 {
        const SURFACE_ID: u16 = 3;
        let mut surface = [0u8; 0x20];
        surface[0x10] = surface_type.unwrap_or(0);
        let mut surfaces = [0usize; 4];
        surfaces[SURFACE_ID as usize] = surface.as_ptr() as usize;
        let mut manager = [0usize; 0x40];
        manager[0x190 / 8] = surfaces.as_ptr() as usize;
        let mut level = [0usize; 0x20];
        level[0xa8 / 8] = manager.as_ptr() as usize;
        let mut status = [0i32; 0x100];
        status[0x1f4 / 4] = STATUS_VALUE;
        let mut frame = [0usize; 0x20];
        let base = 0x10;
        frame[base + 0x40 / 8] = entity as usize;
        frame[base + 0x48 / 8] = WORLD;

        type Evaluate = unsafe extern "system" fn(u16, *mut usize, *const usize, *const i32) -> u64;
        let function: Evaluate = unsafe { std::mem::transmute(function) };
        let id = if surface_type.is_some() { SURFACE_ID } else { NO_SURFACE };
        let result = unsafe { function(id, frame.as_mut_ptr().add(base), level.as_ptr(), status.as_ptr()) };
        if result != 0 {
            assert_eq!(frame[base - 0x60 / 8], surface.as_ptr() as usize, "the game keeps the surface for later");
        }
        result
    }

    fn evaluated(surface_type: u8) -> u64 {
        STATUS_VALUE as u64 + u64::from(surface_type)
    }

    // One test, because the hook is process wide.
    #[test]
    fn a_layer_with_an_ignored_surface_is_left_out() {
        let code = stand_in();
        let function = win::executable_copy(&code).unwrap();
        assert_eq!(evaluate(function, WARLOCK, Some(DARKNESS)), evaluated(DARKNESS), "without the hook");
        assert_eq!(evaluate(function, WARLOCK, None), 0, "without the hook");

        let hook = unsafe { Hook::install(function, code.len()) }.expect("hook");
        assert_eq!(evaluate(function, WARLOCK, Some(FIRE)), evaluated(FIRE));
        assert_eq!(evaluate(function, WARLOCK, Some(DARKNESS)), 0);
        assert_eq!(evaluate(function, WARLOCK, Some(FOG)), 0);
        assert_eq!(evaluate(function, WARLOCK, None), 0);
        assert_eq!(evaluate(function, FIGHTER, Some(DARKNESS)), evaluated(DARKNESS));
        assert_eq!(evaluate(function, FORMER_WARLOCK, Some(DARKNESS)), evaluated(DARKNESS));

        hook.remove();
        assert_eq!(unsafe { std::slice::from_raw_parts(function, code.len()) }, code);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_functions_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        let image = game.image();
        let site = only_match(&image, SURFACE_TYPE_SITE).unwrap();
        assert_eq!(site, game.rva(Rva { dx11: 0x3718ede, vulkan: 0x3718e0e }) as usize);

        // It leaves at the function's end, which starts with `mov rcx, [rbp+0x4e0]` for the stack check.
        let distance = i32::from_le_bytes(image[site + LEAVE_DISTANCE..site + LEAVE_NEXT].try_into().unwrap());
        let leave = (site + LEAVE_NEXT).wrapping_add_signed(distance as isize);
        assert_eq!(image[leave..leave + 10], bytes("48 8B 8D E0 04 00 00 48 33 CC"));

        // The owner is in rbp+0x40, used earlier to ask whether it is in turn-based mode.
        let turn_based = site - 0x183;
        assert_eq!(image[turn_based..turn_based + 6], bytes("B2 01 48 8D 4D 40"));

        let call = only_match(&image, GET_IGNORED_SITE).unwrap() + GET_IGNORED_CALL;
        let get_ignored = unsafe { call_target(image.as_ptr().add(call)) }.unwrap() - image.as_ptr() as usize;
        assert_eq!(get_ignored, game.rva(Rva { dx11: 0xfe2dc0, vulkan: 0xfe3e30 }) as usize);
        assert_eq!(image[get_ignored + LOOK_UP..][..LOOK_UP_CODE.len()], LOOK_UP_CODE);
    }
}
