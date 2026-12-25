//! Engine functions and globals that the development tools use, found from the exe on disk.
//!
//! The file is searched instead of memory, because other mods may have changed the code in memory.

use crate::pattern::{self, B};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy)]
pub enum Id {
    GStatusManager,
    GGlobalStringTable,
    FsCreateFromString,
}

struct Symbol {
    id: Id,
    pattern: &'static str,
    /// Where in the pattern the four byte distance to the symbol is. The instruction ends after it.
    distance_at: usize,
}

/// Makes a FixedString from a literal: loads the string table, then calls the function.
const MAKE_FIXED_STRING: &str = "48 8D 05 ?? ?? ?? ?? 48 89 44 24 28 C7 44 24 30 25 00 00 00 \
    C7 44 24 60 FF FF FF FF C7 44 24 20 02 00 00 00 48 8B 0D ?? ?? ?? ?? 48 81 C1 00 C6 00 00 \
    4C 8D 44 24 28 48 8D 54 24 58 E8 ?? ?? ?? ??";

const SYMBOLS: [Symbol; 3] = [
    Symbol {
        id: Id::GStatusManager,
        pattern: "48 8B 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? 48 8B 35 ?? ?? ?? ?? 80 7E 18 00 0F 85 ?? ?? ?? ?? \
            4C 8B 35 ?? ?? ?? ?? 49 8D 4E 60",
        distance_at: 3,
    },
    Symbol { id: Id::GGlobalStringTable, pattern: MAKE_FIXED_STRING, distance_at: 39 },
    Symbol { id: Id::FsCreateFromString, pattern: MAKE_FIXED_STRING, distance_at: 61 },
];

static ADDRESSES: [AtomicUsize; SYMBOLS.len()] = [const { AtomicUsize::new(0) }; SYMBOLS.len()];

/// The address of a symbol, or 0 before `resolve` has succeeded.
pub fn get(id: Id) -> usize {
    ADDRESSES[id as usize].load(Ordering::Relaxed)
}

/// Finds every symbol in the exe's `file`, for a game loaded at `base`. Fails with the pattern it could not find.
pub fn resolve(file: &[u8], base: usize) -> Result<(), &'static str> {
    let mut found = [0; SYMBOLS.len()];
    for symbol in &SYMBOLS {
        let rva = find(file, symbol).ok_or(symbol.pattern)?;
        found[symbol.id as usize] = base + rva;
    }
    for (address, found) in ADDRESSES.iter().zip(found) {
        address.store(found, Ordering::Relaxed);
    }
    Ok(())
}

/// The symbol's rva. The pattern may match in several places, if they all lead to the same symbol.
fn find(file: &[u8], symbol: &Symbol) -> Option<usize> {
    let mut parsed = [B::Any; 128];
    let length = pattern::parse(symbol.pattern, &mut parsed)?;
    let mut found = None;
    let mut searched = 0;
    while let (_, Some(offset)) = pattern::find_all(&file[searched..], &parsed[..length]) {
        let distance_offset = searched + offset + symbol.distance_at;
        let distance = i32::from_le_bytes(file[distance_offset..distance_offset + 4].try_into().ok()?);
        let target = rva_for_file_off(file, distance_offset + 4)?.checked_add_signed(distance as isize)?;
        if found.is_some_and(|other| other != target) {
            return None;
        }
        found = Some(target);
        searched += offset + 1;
    }
    found
}

/// A part of the exe, in the file and once loaded.
struct Section {
    rva: usize,
    file_offset: usize,
    file_size: usize,
}

fn sections(file: &[u8]) -> Option<Vec<Section>> {
    let u16_at = |offset: usize| Some(u16::from_le_bytes(file.get(offset..offset + 2)?.try_into().ok()?) as usize);
    let u32_at = |offset: usize| Some(u32::from_le_bytes(file.get(offset..offset + 4)?.try_into().ok()?) as usize);
    let header = u32_at(0x3C)?;
    if file.get(header..header + 4)? != b"PE\0\0" {
        return None;
    }
    let count = u16_at(header + 6)?;
    let table = header + 24 + u16_at(header + 20)?;
    (0..count)
        .map(|index| table + index * 40)
        .map(|entry| {
            Some(Section { rva: u32_at(entry + 12)?, file_size: u32_at(entry + 16)?, file_offset: u32_at(entry + 20)? })
        })
        .collect()
}

fn rva_for_file_off(file: &[u8], offset: usize) -> Option<usize> {
    sections(file)?
        .iter()
        .find(|section| (section.file_offset..section.file_offset + section.file_size).contains(&offset))
        .map(|section| section.rva + offset - section.file_offset)
}

/// The exe laid out as it is once loaded.
#[cfg(test)]
pub fn loaded_image(file: &[u8]) -> Option<Vec<u8>> {
    let sections = sections(file)?;
    let end = sections.iter().map(|section| section.rva + section.file_size).max()?;
    let mut image = vec![0; end];
    let headers = file.get(..sections.iter().map(|section| section.file_offset).min()?)?;
    image[..headers.len()].copy_from_slice(headers);
    for section in &sections {
        let contents = file.get(section.file_offset..section.file_offset + section.file_size)?;
        image[section.rva..section.rva + section.file_size].copy_from_slice(contents);
    }
    Some(image)
}

#[cfg(test)]
pub fn file_off_for_rva(file: &[u8], rva: u32) -> Option<usize> {
    let rva = rva as usize;
    sections(file)?
        .iter()
        .find(|section| (section.rva..section.rva + section.file_size).contains(&rva))
        .map(|section| section.file_offset + rva - section.rva)
}
