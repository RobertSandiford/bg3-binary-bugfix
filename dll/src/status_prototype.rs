//! Finds a status prototype by name in the engine's StatusPrototypeManager.
//! Layouts follow bg3se's `StatusPrototypeManager` and `StatusPrototype` (Stats/Prototype.h).

use crate::symbols::{self, Id};
use crate::win::read;

const MANAGER_KEYS: usize = 40;
const MANAGER_KEY_COUNT: usize = 52;
const MANAGER_VALUES: usize = 56;
const PROTOTYPE_NAME: usize = 0x8;
pub const PROTOTYPE_STATUS_GROUPS: usize = 0x18;

/// Where `gGlobalStringTable` keeps its main sub-table.
const MAIN_STRING_TABLE: usize = 0xC600;

#[repr(C)]
struct StringDescriptor {
    text: *const u8,
    length: i32,
    padding: i32,
}

/// The engine's FixedString id for `text`.
pub fn fixed_string_id(text: &str) -> Option<u32> {
    let create = symbols::get(Id::FsCreateFromString);
    let table_global = symbols::get(Id::GGlobalStringTable);
    if create == 0 || table_global == 0 {
        return None;
    }
    let table: usize = read(table_global).filter(|&table| table != 0)?;
    let descriptor = StringDescriptor { text: text.as_ptr(), length: text.len() as i32, padding: 0 };
    let mut id = u32::MAX;
    unsafe {
        let create: extern "system" fn(usize, *mut u32, *const StringDescriptor, usize, u32) -> usize =
            std::mem::transmute(create);
        create(table + MAIN_STRING_TABLE, &mut id, &descriptor, 0, 2);
    }
    (id != u32::MAX).then_some(id)
}

/// The address of the prototype named `name_id`, checked against the name the prototype holds.
pub fn find(manager: usize, name_id: u32) -> Option<usize> {
    let count: u32 = read(manager + MANAGER_KEY_COUNT).filter(|&count| count < 100_000)?;
    let keys: usize = read(manager + MANAGER_KEYS)?;
    let values: usize = read(manager + MANAGER_VALUES)?;
    let index = (0..count as usize).find(|&i| read::<u32>(keys + 4 * i) == Some(name_id))?;
    let prototype: usize = read(values + 8 * index)?;
    (read::<u32>(prototype + PROTOTYPE_NAME) == Some(name_id)).then_some(prototype)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_prototype_stored_beside_its_name() {
        let prototype_a = [0u32, 0, 11, 0];
        let prototype_b = [0u32, 0, 22, 0];
        let keys = [11u32, 22];
        let values = [prototype_a.as_ptr() as usize, prototype_b.as_ptr() as usize];
        let mut manager = [0u8; 72];
        manager[MANAGER_KEYS..MANAGER_KEYS + 8].copy_from_slice(&(keys.as_ptr() as usize).to_le_bytes());
        manager[MANAGER_KEY_COUNT..MANAGER_KEY_COUNT + 4].copy_from_slice(&2u32.to_le_bytes());
        manager[MANAGER_VALUES..MANAGER_VALUES + 8].copy_from_slice(&(values.as_ptr() as usize).to_le_bytes());

        let manager = manager.as_ptr() as usize;
        assert_eq!(find(manager, 22), Some(prototype_b.as_ptr() as usize));
        assert_eq!(find(manager, 33), None);
    }
}
