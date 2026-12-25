//! The installed game exe that the ignored tests check, taken from BG3_EXE.

use crate::pattern::{self, B};
use crate::symbols;

/// Where the same thing is in each of the game's two exes.
#[derive(Clone, Copy)]
pub struct Rva {
    pub dx11: u32,
    pub vulkan: u32,
}

pub struct GameExe {
    pub file: Vec<u8>,
    is_vulkan: bool,
}

impl GameExe {
    pub fn open() -> Self {
        let path = std::path::PathBuf::from(std::env::var_os("BG3_EXE").expect("BG3_EXE"));
        let is_vulkan = match path.file_name().and_then(|name| name.to_str()) {
            Some("bg3.exe") => true,
            Some("bg3_dx11.exe") => false,
            _ => panic!("BG3_EXE is not a game exe: {}", path.display()),
        };
        Self { file: std::fs::read(path).unwrap(), is_vulkan }
    }

    pub fn rva(&self, rva: Rva) -> u32 {
        if self.is_vulkan { rva.vulkan } else { rva.dx11 }
    }

    pub fn offset(&self, rva: Rva) -> usize {
        symbols::file_off_for_rva(&self.file, self.rva(rva)).expect("rva outside the exe")
    }

    /// The exe laid out as it is once loaded, so an offset in it is an rva.
    pub fn image(&self) -> Vec<u8> {
        symbols::loaded_image(&self.file).expect("not an exe")
    }

    /// The file offset of the one place that matches `site`.
    pub fn only_match(&self, site: &str) -> usize {
        let mut parsed = [B::Any; 64];
        let length = pattern::parse(site, &mut parsed).unwrap();
        let (count, first) = pattern::find_all(&self.file, &parsed[..length]);
        assert_eq!(count, 1, "{site}");
        first.unwrap()
    }
}
