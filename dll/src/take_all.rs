//! Take All closes the window of a body that still has equipment of its own.
//!
//! Some characters keep their equipment when they die, and it cannot be looted. The window does not show
//! it, but Take All tried to take it too, and any item that it cannot take keeps the window open. Now
//! only an item that the window shows does that.

use crate::detour::{absolute_jump, call_target, only_match, Detour};
use crate::win;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// `test al,al; jz NOT_TAKEN`, then taking the item. The container is at [rdi], the item at [rsp+0C8h].
const SITE: &str = "84 C0 74 6E 49 8B 04 24 4C 8D 84 24 C8 00 00 00 4D 8B 4D 00 48 8D 54 24 58 C6 44 24 48 00";
const REPLACED: usize = 16;
/// `mov byte [r15],0`, which keeps the window open, then `inc ebx`, which goes on to the next item.
const NOT_TAKEN: usize = 0x72;
const NEXT_ITEM: usize = 0x76;
const NOT_TAKEN_CODE: [u8; 6] = [0x41, 0xC6, 0x07, 0x00, 0xFF, 0xC3];
/// Earlier in the same loop, from the site: the calls that count an inventory's slots and get one.
const COUNT_CALL_BEFORE: usize = 0xA5;
const GET_SLOT_CALL_BEFORE: usize = 0x86;

/// The inventory that the window shows.
const CONTAINER_LOOT: usize = 0x3A8;
const INVENTORY_SLOT_OWNER: usize = 0xB0;
const INVENTORY_SLOTS: usize = 0xC8;
const SLOTS_LIST: usize = 0x10;
const SLOT_ITEM: usize = 0x48;
const OBJECT_ENTITY: usize = 0xA8;

/// How many hidden items Take All has ignored.
pub static IGNORED: AtomicU32 = AtomicU32::new(0);

type CountSlots = unsafe extern "system" fn(list: usize) -> i32;
type GetSlot = unsafe extern "system" fn(slot_owner: usize, index: i32) -> usize;
static COUNT_SLOTS: AtomicUsize = AtomicUsize::new(0);
static GET_SLOT: AtomicUsize = AtomicUsize::new(0);

pub struct Fix {
    detour: Detour,
}

impl Fix {
    /// None, with nothing patched, unless the code is what we read.
    ///
    /// # Safety
    /// As for `Detour::replace_at`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let site = image.add(find(std::slice::from_raw_parts(image, length))?);
        COUNT_SLOTS.store(call_target(site.sub(COUNT_CALL_BEFORE))?, Ordering::Release);
        GET_SLOT.store(call_target(site.sub(GET_SLOT_CALL_BEFORE))?, Ordering::Release);
        let replacement = win::executable_copy(&take_or_ignore(site as usize))?;
        let detour = Detour::replace_at(site, REPLACED, replacement as usize)?;
        Some(Self { detour })
    }

    pub fn address(&self) -> usize {
        self.detour.address()
    }

    pub fn remove(&self) {
        self.detour.remove();
    }
}

fn find(code: &[u8]) -> Option<usize> {
    let site = only_match(code, SITE)?;
    code.get(site + NOT_TAKEN..)?.starts_with(&NOT_TAKEN_CODE).then_some(site)
}

/// The replaced code, but an item that was not taken only counts if the window shows it.
fn take_or_ignore(site: usize) -> Vec<u8> {
    let mut take = vec![0x49, 0x8B, 0x04, 0x24]; // mov rax,[r12]
    take.extend([0x4C, 0x8D, 0x84, 0x24, 0xC8, 0x00, 0x00, 0x00]); // lea r8,[rsp+0C8h]
    take.extend(absolute_jump(site + REPLACED));
    let to_not_taken = absolute_jump(site + NOT_TAKEN);

    let mut code = vec![0x84, 0xC0]; // test al,al
    code.extend([0x74, take.len() as u8]); // jz not taken
    code.extend(take);
    code.extend([0x48, 0x8B, 0x0F]); // mov rcx,[rdi]
    code.extend([0x48, 0x8B, 0x94, 0x24, 0xC8, 0x00, 0x00, 0x00]); // mov rdx,[rsp+0C8h]
    code.extend([0x48, 0xB8]); // mov rax,keeps_window_open
    code.extend((keeps_window_open as *const () as u64).to_le_bytes());
    code.extend([0xFF, 0xD0]); // call rax
    code.extend([0x84, 0xC0]); // test al,al
    code.extend([0x74, to_not_taken.len() as u8]); // jz next item
    code.extend(to_not_taken);
    code.extend(absolute_jump(site + NEXT_ITEM));
    code
}

/// Whether the window should stay open for an item that could not be taken.
unsafe extern "system" fn keeps_window_open(container: usize, item: u64) -> bool {
    let is_shown = shows(container, item);
    if !is_shown {
        IGNORED.fetch_add(1, Ordering::Relaxed);
    }
    is_shown
}

unsafe fn shows(container: usize, item: u64) -> bool {
    let loot = pointer(container + CONTAINER_LOOT);
    if loot == 0 {
        return false;
    }
    let count_slots: CountSlots = std::mem::transmute(COUNT_SLOTS.load(Ordering::Acquire));
    let get_slot: GetSlot = std::mem::transmute(GET_SLOT.load(Ordering::Acquire));
    (0..count_slots(pointer(loot + INVENTORY_SLOTS) + SLOTS_LIST)).any(|index| {
        let slot = get_slot(loot + INVENTORY_SLOT_OWNER, index);
        let object = if slot == 0 { 0 } else { pointer(slot + SLOT_ITEM) };
        object != 0 && *((object + OBJECT_ENTITY) as *const u64) == item
    })
}

unsafe fn pointer(address: usize) -> usize {
    *(address as *const usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};

    const HIDDEN_ITEM: u64 = 7;
    const SHOWN_ITEM: u64 = 8;
    const OTHER_SHOWN_ITEM: u64 = 9;

    /// In the test, a list is its length and then its slots.
    unsafe extern "system" fn count_slots(list: usize) -> i32 {
        *(list as *const i32)
    }
    unsafe extern "system" fn get_slot(slot_owner: usize, index: i32) -> usize {
        let slots = pointer(slot_owner + INVENTORY_SLOTS - INVENTORY_SLOT_OWNER);
        pointer(slots + SLOTS_LIST + 8 + 8 * index as usize)
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap()).collect()
    }

    /// One turn of the game's loop, as `fn(&container, item, was_taken, &all_taken) -> bool`, which
    /// returns whether it went on to take the item. Also returns where it starts.
    fn stand_in() -> (Vec<u8>, usize) {
        let site = 0xB0;
        let start = 0x40;
        let mut code = vec![0xCC; site + NOT_TAKEN];
        let mut put = |at: usize, part: &[u8]| code[at..at + part.len()].copy_from_slice(part);
        for before in [COUNT_CALL_BEFORE, GET_SLOT_CALL_BEFORE] {
            put(site - before, &[0xE8]);
        }
        let enter = [
            bytes("57 41 54 41 55 41 57 53 48 81 EC E0 00 00 00"), // push rdi,r12,r13,r15,rbx; sub rsp,0E0h
            bytes("48 8B F9 4C 8B E1 4C 8B E9 4D 8B F9"), // rdi, r12 and r13 = &container, r15 = &all_taken
            bytes("48 89 94 24 C8 00 00 00 41 8A C0"),    // [rsp+0C8h] = item, al = was_taken
        ]
        .concat();
        put(start, &enter);
        let to_site = site - (start + enter.len() + 2);
        put(start + enter.len(), &[0xEB, to_site as u8]);
        put(site, &bytes(SITE));
        let leave = bytes("48 81 C4 E0 00 00 00 5B 41 5F 41 5D 41 5C 5F C3");
        let taken = site + bytes(SITE).len();
        put(taken, &[bytes("B8 01 00 00 00"), leave.clone()].concat());
        code.extend(NOT_TAKEN_CODE);
        code.extend([bytes("33 C0"), leave].concat());

        let functions = [count_slots as *const () as usize, get_slot as *const () as usize];
        for (before, function) in [COUNT_CALL_BEFORE, GET_SLOT_CALL_BEFORE].into_iter().zip(functions) {
            let call = site - before;
            let distance = (code.len() - (call + 5)) as i32;
            code[call + 1..call + 5].copy_from_slice(&distance.to_le_bytes());
            code.extend(absolute_jump(function));
        }
        (code, start)
    }

    /// Runs the loop's turn for an item, and returns whether it was taken and whether the window closes.
    fn take_all(function: *const u8, item: u64, was_taken: bool, shows_loot: bool) -> (bool, bool) {
        let mut objects = [[0u64; 0x20]; 2];
        objects[0][OBJECT_ENTITY / 8] = SHOWN_ITEM;
        objects[1][OBJECT_ENTITY / 8] = OTHER_SHOWN_ITEM;
        let slots = objects.each_ref().map(|object| {
            let mut slot = [0u64; 0x10];
            slot[SLOT_ITEM / 8] = object.as_ptr() as u64;
            slot
        });
        let empty_slot = [0u64; 0x10];
        let list = [
            0,
            0,
            4,
            0, // a slot that is not there
            empty_slot.as_ptr() as u64,
            slots[0].as_ptr() as u64,
            slots[1].as_ptr() as u64,
        ];
        let mut loot = [0u64; 0x20];
        loot[INVENTORY_SLOTS / 8] = list.as_ptr() as u64;
        let mut container = [0u64; 0x80];
        container[CONTAINER_LOOT / 8] = if shows_loot { loot.as_ptr() as u64 } else { 0 };

        let container = container.as_ptr() as usize;
        let mut all_taken = 1u8;
        let goes_on_to_take = unsafe {
            let function: unsafe extern "system" fn(*const usize, u64, bool, *mut u8) -> i32 =
                std::mem::transmute(function);
            function(&container, item, was_taken, &mut all_taken) == 1
        };
        (goes_on_to_take, unsafe { std::ptr::read_volatile(&all_taken) } == 1)
    }

    #[test]
    fn only_an_item_that_the_window_shows_keeps_it_open() {
        let (code, start) = stand_in();
        let image = win::executable_copy(&code).unwrap();
        unsafe {
            let function = image.add(start);
            assert_eq!(take_all(function, HIDDEN_ITEM, false, true), (false, false), "the game's own way");

            let fix = Fix::install(image, code.len()).expect("site");
            assert_eq!(take_all(function, HIDDEN_ITEM, false, true), (false, true));
            assert_eq!(take_all(function, HIDDEN_ITEM, false, false), (false, true), "a window without loot");
            assert_eq!(IGNORED.load(Ordering::Relaxed), 2);
            for shown in [SHOWN_ITEM, OTHER_SHOWN_ITEM] {
                assert_eq!(take_all(function, shown, false, true), (false, false), "item {shown}");
            }
            for item in [HIDDEN_ITEM, SHOWN_ITEM] {
                assert_eq!(take_all(function, item, true, true), (true, true), "item {item}, taken");
            }
            assert_eq!(IGNORED.load(Ordering::Relaxed), 2);

            fix.remove();
            assert_eq!(std::slice::from_raw_parts(image, code.len()), code);
        }
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_loop_in_the_game_exe_is_the_one_we_read() {
        let game = GameExe::open();
        let site = find(&game.file).unwrap();
        assert_eq!(site, game.offset(Rva { dx11: 0x164ef1f, vulkan: 0x164ff8f }));
        for call in [COUNT_CALL_BEFORE, GET_SLOT_CALL_BEFORE] {
            assert_eq!(game.file[site - call], 0xE8);
        }
    }
}
