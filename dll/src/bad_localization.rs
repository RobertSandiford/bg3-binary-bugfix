//! A popup that names the mod when a localization file is about to crash the game.
//!
//! The game takes everything in the `<contentList>` of a mod's XML file for a `<content>` element. A
//! comment or loose text there is not an element, so it uses a null pointer and crashes. We do not
//! prevent the crash: the mod would still crash the game of everyone without this DLL.

use crate::detour::{absolute_jump, only_match, Detour};
use crate::game_string::GameString;
use crate::mod_path::mod_line;
use crate::packages::package_line;
use crate::win;
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// `ls::TranslatedStringRepository::LoadFromXmlFile`.
const LOAD_FILE_SITE: &str = "48 89 5C 24 10 48 89 74 24 18 48 89 7C 24 20 55 41 54 41 55 41 56 41 57 \
    48 8D AC 24 B0 FC FF FF 48 81 EC 50 04 00 00 41 0F B6 F1 45 0F B6 F8";
const LOAD_FILE_STOLEN: usize = 15;

/// Where it takes each XML node in r15 as an element, which it keeps in rsi, and reads its contentuid.
const TAKE_ELEMENT_SITE: &str = "49 8B 07 49 8B CF FF 10 48 8B F0 49 8B FC 48 8D 15 ?? ?? ?? ?? 48 8B C8 E8";
const TAKE_ELEMENT_LENGTH: usize = 14;

/// The line that a `tinyxml2::XMLNode` starts on.
const NODE_LINE: usize = 0x30;

const POPUP_TITLE: &str = "Invalid Mod Localization File (reported by Binary Bugfix)";

type LoadFile = unsafe extern "system" fn(usize, *const GameString, u8, u8, u8) -> bool;

static ORIGINAL_LOAD_FILE: AtomicUsize = AtomicUsize::new(0);
/// Lines for the log, written by the DLL's own thread.
pub static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

thread_local! {
    static FILE_BEING_LOADED: Cell<*const GameString> = const { Cell::new(std::ptr::null()) };
}

unsafe extern "system" fn load_file(
    repository: usize,
    path: *const GameString,
    unknown_1: u8,
    unknown_2: u8,
    is_fallback: u8,
) -> bool {
    let original: LoadFile = std::mem::transmute(ORIGINAL_LOAD_FILE.load(Ordering::Acquire));
    let outer = FILE_BEING_LOADED.replace(path);
    let loaded = original(repository, path, unknown_1, unknown_2, is_fallback);
    FILE_BEING_LOADED.set(outer);
    loaded
}

/// Called when `node` is not an element. The game crashes as soon as we return.
unsafe extern "system" fn explain_crash(node: usize) {
    let line = ((node + NODE_LINE) as *const u32).read();
    let path = FILE_BEING_LOADED.get().as_ref().and_then(|path| path.as_str()).unwrap_or("(unknown file)");
    if let Ok(mut events) = EVENTS.lock() {
        events.push(format!("the game crashes on a comment or loose text in {path}, line {line}"));
    }
    if !cfg!(test) {
        win::show_error(POPUP_TITLE, &explanation(path, &package_line(path), line));
    }
}

fn explanation(path: &str, package_line: &str, line: u32) -> String {
    let mod_line = mod_line(path, "Localization");
    format!(
        "A mod contains an invalid localization file. The game cannot continue and will close when this \
        message is dismissed.\n\n\
        {mod_line}{package_line}File: {path}\nLine: {line}\n\n\
        The <contentList> element contains a comment or text outside a <content> element. The game \
        supports only <content> elements at this location.\n\n\
        Mod users: disable this mod and report the issue to its author.\n\
        Mod authors: remove the comment or text at the line shown above."
    )
}

pub struct Hooks {
    load_file: Detour,
    take_element: Detour,
}

impl Hooks {
    /// None, with nothing patched, unless both places are found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let code = std::slice::from_raw_parts(image, length);
        let load_file_site = image.add(only_match(code, LOAD_FILE_SITE)?);
        let take_element_site = image.add(only_match(code, TAKE_ELEMENT_SITE)?);

        let take_element_code = std::slice::from_raw_parts(take_element_site, TAKE_ELEMENT_LENGTH);
        let resume = take_element_site as usize + TAKE_ELEMENT_LENGTH;
        let replacement = win::executable_copy(&explain_after(take_element_code, resume))? as usize;

        let load_file =
            Detour::install_at(load_file_site, LOAD_FILE_STOLEN, load_file as LoadFile as usize, &ORIGINAL_LOAD_FILE)?;
        let Some(take_element) = Detour::replace_at(take_element_site, TAKE_ELEMENT_LENGTH, replacement) else {
            load_file.remove();
            return None;
        };
        Some(Self { load_file, take_element })
    }

    pub fn addresses(&self) -> [usize; 2] {
        [self.load_file.address(), self.take_element.address()]
    }

    pub fn remove(&self) {
        self.take_element.remove();
        self.load_file.remove();
    }
}

/// Code that runs `take_element`, calls `explain_crash` if there is no element, and goes on at `resume`.
/// The game calls a function itself here, so a call may change the same registers.
fn explain_after(take_element: &[u8], resume: usize) -> Vec<u8> {
    let mut explain = vec![0x49, 0x8B, 0xCF]; // mov rcx, r15 (the node)
    explain.extend([0x48, 0xB8]); // mov rax, explain_crash
    explain.extend((explain_crash as *const () as u64).to_le_bytes());
    explain.extend([0xFF, 0xD0]); // call rax
    explain.extend([0x48, 0x8B, 0xC6]); // mov rax, rsi (the element, null)

    let mut code = take_element.to_vec();
    code.extend([0x48, 0x85, 0xF6]); // test rsi, rsi
    code.extend([0x75, explain.len() as u8]); // jne over it
    code.extend(explain);
    code.extend(absolute_jump(resume));
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};

    const PATH: &str = "Mods/Some Mod/Localization/English/english.xml";

    #[repr(C)]
    struct Node {
        functions: *const [unsafe extern "system" fn(*const Node) -> *const Node; 1],
        others: [usize; 5],
        line: u32,
    }

    unsafe extern "system" fn is_element(node: *const Node) -> *const Node {
        node
    }

    unsafe extern "system" fn is_no_element(_node: *const Node) -> *const Node {
        std::ptr::null()
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap_or(0)).collect()
    }

    /// The game's function for a single node, given as the first argument. Instead of reading the
    /// contentuid it returns whether it has an element.
    fn stand_in() -> Vec<u8> {
        let end = bytes(
            "4C 8D 9C 24 50 04 00 00 49 8B 5B 38 49 8B 73 40 49 8B 7B 48 \
            49 8B E3 41 5F 41 5E 41 5D 41 5C 5D C3",
        );
        [
            bytes(LOAD_FILE_SITE),
            bytes("4C 8B F9 45 33 E4"), // mov r15, rcx; xor r12d, r12d
            bytes(TAKE_ELEMENT_SITE),
            (end.len() as u32).to_le_bytes().to_vec(), // the call goes to the code after the end
            end,
            bytes("48 85 C9 0F 95 C0 C3"), // test rcx, rcx; setne al; ret
        ]
        .concat()
    }

    fn events() -> Vec<String> {
        std::mem::take(&mut *EVENTS.lock().unwrap())
    }

    // One test, because the hooks are process wide.
    #[test]
    fn a_node_that_is_no_element_is_reported_with_its_file_and_line() {
        let code = stand_in();
        let function = win::executable_copy(&code).unwrap();
        let load: LoadFile = unsafe { std::mem::transmute(function) };
        let path = GameString::new(PATH);
        let finds_element = |node: &Node| unsafe { load(node as *const Node as usize, &path, 0, 0, 0) };
        let element = Node { functions: &[is_element], others: [0; 5], line: 56 };
        let comment = Node { functions: &[is_no_element], others: [0; 5], line: 57 };
        assert!(finds_element(&element), "without the hooks");
        assert!(!finds_element(&comment), "without the hooks");

        let hooks = unsafe { Hooks::install(function, code.len()) }.expect("hooks");
        assert!(finds_element(&element));
        assert!(events().is_empty());
        assert!(!finds_element(&comment), "the game must still get the null pointer");
        assert_eq!(events(), [format!("the game crashes on a comment or loose text in {PATH}, line 57")]);
        assert!(FILE_BEING_LOADED.get().is_null());

        hooks.remove();
        assert_eq!(unsafe { std::slice::from_raw_parts(function, code.len()) }, code);
    }

    #[test]
    fn the_popup_names_the_mod_file_and_line() {
        let text = explanation(PATH, "", 57);
        assert!(text.contains(&format!("\n\nMod: Some Mod\nFile: {PATH}\nLine: 57\n\n")), "{text}");
        let text = explanation(PATH, "Package: SomeMod.pak\n", 57);
        assert!(text.contains(&format!("Mod: Some Mod\nPackage: SomeMod.pak\nFile: {PATH}\n")), "{text}");
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_functions_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        let image = game.image();
        let load_file = only_match(&image, LOAD_FILE_SITE).unwrap();
        assert_eq!(load_file, game.rva(Rva { dx11: 0x412eaf0, vulkan: 0x4165080 }) as usize);
        let take_element = only_match(&image, TAKE_ELEMENT_SITE).unwrap();
        assert_eq!(take_element, game.rva(Rva { dx11: 0x412ec10, vulkan: 0x41651a0 }) as usize);

        // It reads the attribute with this name.
        let distance = i32::from_le_bytes(image[take_element + 17..take_element + 21].try_into().unwrap());
        let name = (take_element + 21).wrapping_add_signed(distance as isize);
        assert_eq!(&image[name..name + 11], b"contentuid\0");
    }
}
