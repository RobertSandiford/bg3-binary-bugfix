//! The version of the running game, and whether it is the one the fixes were written for.
//!
//! Another version only gets a warning in the log: each fix checks the code it patches by itself.

const SUPPORTED: &str = include_str!("../supported-game-version.txt").trim_ascii();

/// The line for the log about the version of the game loaded as `image`.
pub fn describe(image: &[u8]) -> String {
    match product_version(image) {
        Some(version) if version == SUPPORTED => format!("game version {version}"),
        Some(version) => format!("WARNING: game version {version}, but the fixes were written for {SUPPORTED}"),
        None => format!("WARNING: game version not found; the fixes were written for {SUPPORTED}"),
    }
}

/// "Product version" on the Details page of the exe's properties.
fn product_version(image: &[u8]) -> Option<String> {
    let resources = resources(image)?;
    let key: Vec<u8> = "ProductVersion\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let after_key = resources.windows(key.len()).position(|bytes| bytes == key)? + key.len();
    let value: Vec<u16> = resources[after_key..]
        .chunks_exact(2)
        .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
        .skip_while(|&unit| unit == 0) // padding
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16(&value).ok().filter(|version| !version.is_empty())
}

/// The part of a loaded exe that holds its icons, version and so on.
fn resources(image: &[u8]) -> Option<&[u8]> {
    const RESOURCE_DIRECTORY: usize = 24 + 112 + 2 * 8; // from the PE header
    let number = |offset: usize| Some(u32::from_le_bytes(image.get(offset..offset + 4)?.try_into().ok()?) as usize);
    let directory = number(0x3c)? + RESOURCE_DIRECTORY;
    let start = number(directory)?;
    image.get(start..start + number(directory + 4)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::GameExe;

    /// An exe with nothing but a version, padded as in the game's.
    fn exe_with_version(version: &str) -> Vec<u8> {
        let mut image = vec![0; 0x200];
        let resources: Vec<u8> =
            format!("ProductVersion\0\0{version}\0").encode_utf16().flat_map(u16::to_le_bytes).collect();
        image[0x3c] = 0x40;
        image[0x40 + 152..][..4].copy_from_slice(&0x200u32.to_le_bytes());
        image[0x40 + 156..][..4].copy_from_slice(&(resources.len() as u32).to_le_bytes());
        image.extend(resources);
        image
    }

    #[test]
    fn only_the_supported_version_gets_no_warning() {
        assert_eq!(describe(&exe_with_version(SUPPORTED)), format!("game version {SUPPORTED}"));
        let other = describe(&exe_with_version("4.1.1.1"));
        assert_eq!(other, format!("WARNING: game version 4.1.1.1, but the fixes were written for {SUPPORTED}"));
        for unreadable in [vec![], vec![0; 0x200], exe_with_version("")] {
            assert!(describe(&unreadable).starts_with("WARNING: game version not found"));
        }
    }

    #[test]
    fn the_readme_names_the_supported_version() {
        assert!(include_str!("../../readme.md").contains(SUPPORTED));
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_installed_game_is_the_supported_version() {
        assert_eq!(product_version(&GameExe::open().image()).as_deref(), Some(SUPPORTED));
    }
}
