//! Redirects a function to a replacement that can still call the original.

use crate::pattern::{self, B};
use crate::win;
use std::sync::atomic::{AtomicUsize, Ordering};

const ABSOLUTE_JUMP: usize = 14;

/// A jump that keeps every register.
pub fn absolute_jump(target: usize) -> [u8; ABSOLUTE_JUMP] {
    let mut jump = [0; ABSOLUTE_JUMP];
    jump[..2].copy_from_slice(&[0xFF, 0x25]);
    jump[6..].copy_from_slice(&(target as u64).to_le_bytes());
    jump
}

/// The jump written over the start of a function, where rax holds nothing yet.
const ENTRY_JUMP: usize = 12;

fn entry_jump(target: usize) -> [u8; ENTRY_JUMP] {
    let mut jump = [0; ENTRY_JUMP];
    jump[..2].copy_from_slice(&[0x48, 0xB8]); // mov rax, target
    jump[2..10].copy_from_slice(&(target as u64).to_le_bytes());
    jump[10..].copy_from_slice(&[0xFF, 0xE0]); // jmp rax
    jump
}

/// The offset of the one place that matches `site`.
pub fn only_match(haystack: &[u8], site: &str) -> Option<usize> {
    let mut parsed = [B::Any; 64];
    let length = pattern::parse(site, &mut parsed)?;
    let (count, first) = pattern::find_all(haystack, &parsed[..length]);
    first.filter(|_| count == 1)
}

/// The function a `call` instruction goes to.
///
/// # Safety
/// Five bytes at `instruction` must be readable.
pub unsafe fn call_target(instruction: *const u8) -> Option<usize> {
    let distance = instruction.add(1).cast::<i32>().read_unaligned();
    (instruction.read() == 0xE8).then(|| (instruction as usize + 5).wrapping_add_signed(distance as isize))
}

/// The address in a 7-byte instruction that ends with its distance.
///
/// # Safety
/// Seven bytes at `instruction` must be readable.
pub unsafe fn loaded_address(instruction: *const u8) -> usize {
    let distance = instruction.add(3).cast::<i32>().read_unaligned();
    (instruction as usize + 7).wrapping_add_signed(distance as isize)
}

pub struct Detour {
    function: *mut u8,
    replaced: Vec<u8>,
}

impl Detour {
    /// None unless `site` occurs exactly once and can be patched. `original` receives the address
    /// that runs the unhooked function. `stolen` is the length of the whole, position independent
    /// instructions moved from the start of the function, at least 12.
    ///
    /// # Safety
    /// `image..image+length` must be readable, `replacement` must have the function's signature, and
    /// no thread may be in the first bytes of the function while they are replaced.
    pub unsafe fn install(
        image: *mut u8,
        length: usize,
        site: &str,
        stolen: usize,
        replacement: usize,
        original: &AtomicUsize,
    ) -> Option<Self> {
        let function = image.add(only_match(std::slice::from_raw_parts(image, length), site)?);
        Self::install_at(function, stolen, replacement, original)
    }

    /// As `install`, for a function whose address is already known.
    ///
    /// # Safety
    /// As for `install`.
    pub unsafe fn install_at(
        function: *mut u8,
        stolen: usize,
        replacement: usize,
        original: &AtomicUsize,
    ) -> Option<Self> {
        let replaced = std::slice::from_raw_parts(function, stolen).to_vec();
        let mut trampoline = replaced.clone();
        trampoline.extend(absolute_jump(function as usize + stolen));
        original.store(win::executable_copy(&trampoline)? as usize, Ordering::Release);

        let mut patch = vec![0x90; stolen];
        patch[..ENTRY_JUMP].copy_from_slice(&entry_jump(replacement));
        win::write_code(function, &patch).then_some(Self { function, replaced })
    }

    /// Jumps to `replacement` from the middle of a function, with every register kept. Nothing runs
    /// the replaced code any more. `length` is at least 14.
    ///
    /// # Safety
    /// `replacement` must go on from there as the function would, nothing may jump into the replaced
    /// code after its first byte, and no thread may be in it while it is replaced.
    pub unsafe fn replace_at(address: *mut u8, length: usize, replacement: usize) -> Option<Self> {
        let replaced = std::slice::from_raw_parts(address, length).to_vec();
        let mut patch = vec![0x90; length];
        patch[..ABSOLUTE_JUMP].copy_from_slice(&absolute_jump(replacement));
        win::write_code(address, &patch).then_some(Self { function: address, replaced })
    }

    pub fn address(&self) -> usize {
        self.function as usize
    }

    /// The trampoline stays allocated, for a call that is still inside it.
    pub fn remove(&self) -> bool {
        unsafe { win::write_code(self.function, &self.replaced) }
    }
}
