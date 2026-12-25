//! The game's own string type.

/// `ls::STDString`: up to 15 characters are inside it, more are behind a pointer.
#[repr(C)]
pub struct GameString {
    pub characters: [u8; 16],
    pub length: u32,
    pub capacity: u32,
}

impl GameString {
    /// # Safety
    /// It must be a string that the game made and still keeps.
    pub unsafe fn as_str(&self) -> Option<&str> {
        let start = if self.capacity < 16 {
            self.characters.as_ptr()
        } else {
            self.characters.as_ptr().cast::<*const u8>().read_unaligned()
        };
        std::str::from_utf8(std::slice::from_raw_parts(start, self.length as usize)).ok()
    }

    /// As the game would make it. The text of a long one is leaked.
    #[cfg(test)]
    pub fn new(text: &str) -> Self {
        let mut characters = [0; 16];
        let capacity = if text.len() < 16 {
            characters[..text.len()].copy_from_slice(text.as_bytes());
            15
        } else {
            let heap = text.to_owned().leak().as_ptr() as u64;
            characters[..8].copy_from_slice(&heap.to_le_bytes());
            text.len() as u32
        };
        Self { characters, length: text.len() as u32, capacity }
    }
}
