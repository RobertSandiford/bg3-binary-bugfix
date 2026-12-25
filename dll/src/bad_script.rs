//! A popup that names the mod when a script with a syntax error is about to crash the game.
//!
//! The game compiles every `.khn` file in the `Scripts/thoth/helpers` folder of each active mod, and in
//! the one in `Data`. If one does not compile, the game throws an exception that nothing catches, and
//! the error text is lost. We do not prevent the crash: the mod would still crash the game of everyone
//! without this DLL.

use crate::detour::{absolute_jump, call_target, only_match, Detour};
use crate::game_string::GameString;
use crate::mod_path::mod_line;
use crate::packages::package_line;
use crate::win;
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// `lua_load`, which compiles a script or a condition.
const COMPILE_SITE: &str = "48 89 5C 24 10 57 48 83 EC 50 49 8B D9 48 8B F9 4D 8B C8 4C 8B C2 48 8D 54 24 20 E8";
const COMPILE_STOLEN: usize = 13;
/// `LUA_ERRSYNTAX`
const SYNTAX_ERROR: i32 = 3;

/// Where the game reads the error text from the top of the Lua stack, with `lua_tolstring`.
const READ_ERROR_SITE: &str =
    "48 C7 44 24 30 00 00 00 00 48 8B CB E8 ?? ?? ?? ?? 48 8B C8 4C 8D 44 24 30 BA FF FF FF FF E8";
const READ_TEXT_CALL: usize = 30;
const TOP_OF_STACK: i32 = -1;

/// The loop over a folder's files, up to the check whether one was loaded. rbx is the file's path.
const LOAD_FILES_SITE: &str = "4C 8B C3 48 8D 55 BF 49 8B CE E8 ?? ?? ?? ?? 90 48 8D 4D BF 80 7D DF 00 \
    0F 85 ?? ?? ?? ?? 48 8B D6 E8";
const CHECK: usize = 15;
const CHECK_LENGTH: usize = 15;
const FAILED_DISTANCE: usize = 26;
const LOAD_RESULT: [u8; 4] = [0x48, 0x8D, 0x4D, 0xBF]; // lea rcx, [rbp-41h]
const COMPARE_HAS_FAILED: [u8; 4] = [0x80, 0x7D, 0xDF, 0x00]; // cmp byte [rbp-21h], 0

const POPUP_TITLE: &str = "Invalid Script File (reported by Binary Bugfix)";

type Compile = unsafe extern "system" fn(state: usize, reader: usize, data: usize, name: usize, mode: usize) -> i32;
type ReadText = unsafe extern "system" fn(state: usize, index: i32, length: *mut usize) -> *const u8;

static ORIGINAL_COMPILE: AtomicUsize = AtomicUsize::new(0);
static READ_TEXT: AtomicUsize = AtomicUsize::new(0);
/// Lines for the log, written by the DLL's own thread.
pub static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

thread_local! {
    /// The error of the last script this thread compiled, if it had one.
    static SYNTAX_ERROR_TEXT: RefCell<Option<String>> = const { RefCell::new(None) };
}

unsafe extern "system" fn compile(state: usize, reader: usize, data: usize, name: usize, mode: usize) -> i32 {
    let original: Compile = std::mem::transmute(ORIGINAL_COMPILE.load(Ordering::Acquire));
    let status = original(state, reader, data, name, mode);
    let error = if status == SYNTAX_ERROR { text_on_top_of_stack(state) } else { None };
    SYNTAX_ERROR_TEXT.set(error);
    status
}

unsafe fn text_on_top_of_stack(state: usize) -> Option<String> {
    let read_text: ReadText = std::mem::transmute(READ_TEXT.load(Ordering::Relaxed));
    let mut length = 0;
    let text = read_text(state, TOP_OF_STACK, &mut length);
    (!text.is_null()).then(|| String::from_utf8_lossy(std::slice::from_raw_parts(text, length)).into_owned())
}

/// Called when the script at `path` was not loaded. The game crashes as soon as we return.
unsafe extern "system" fn explain_crash(path: *const GameString) {
    let path = path.as_ref().and_then(|path| path.as_str()).unwrap_or("(unknown file)");
    let error = SYNTAX_ERROR_TEXT.take();
    if let Ok(mut events) = EVENTS.lock() {
        let error = error.as_deref().unwrap_or("no error text");
        events.push(format!("the game crashes on the script {path}: {error}"));
    }
    if !cfg!(test) {
        win::show_error(POPUP_TITLE, &explanation(path, &package_line(path), error.as_deref()));
    }
}

fn explanation(path: &str, package_line: &str, error: Option<&str>) -> String {
    let mod_line = mod_line(path, "Scripts");
    let error_lines = match error.map(|error| (split_error(error), error)) {
        Some((Some((line, description)), _)) => format!("Line: {line}\nError: {description}\n"),
        Some((None, error)) => format!("Error: {error}\n"),
        None => String::new(),
    };
    let advice = if !mod_line.is_empty() {
        "Mod users: disable this mod and report the issue to its author.\n\
        Mod authors: correct the error in the file shown above."
    } else if !package_line.is_empty() {
        "This file does not belong to a mod folder and is loaded regardless of which mods are active.\n\n\
        Mod users: remove the package shown above and report the issue to its author.\n\
        Mod authors: correct the error in the file shown above."
    } else {
        "This file does not belong to a mod folder and is loaded regardless of which mods are active. \
        Remove the file or correct the error."
    };
    format!(
        "A script file could not be loaded. The game cannot continue and will close when this message is \
        dismissed.\n\n\
        {mod_line}{package_line}File: {path}\n{error_lines}\n{advice}"
    )
}

/// The line number and the description in an error such as `...helpers/a.khn:12: unexpected symbol`.
fn split_error(error: &str) -> Option<(u32, &str)> {
    error.match_indices(':').find_map(|(colon, _)| {
        let (line, description) = error[colon + 1..].split_once(": ")?;
        Some((line.parse().ok()?, description))
    })
}

pub struct Hooks {
    compile: Detour,
    check: Detour,
}

impl Hooks {
    /// None, with nothing patched, unless every place is found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let code = std::slice::from_raw_parts(image, length);
        let compile_site = image.add(only_match(code, COMPILE_SITE)?);
        let read_error_site = image.add(only_match(code, READ_ERROR_SITE)?);
        let load_files_site = image.add(only_match(code, LOAD_FILES_SITE)?);
        READ_TEXT.store(call_target(read_error_site.add(READ_TEXT_CALL))?, Ordering::Relaxed);

        let loaded = load_files_site as usize + CHECK + CHECK_LENGTH;
        let failed_distance = load_files_site.add(FAILED_DISTANCE).cast::<i32>().read_unaligned();
        let failed = loaded.wrapping_add_signed(failed_distance as isize);
        let replacement = win::executable_copy(&explain_if_failed(loaded, failed))? as usize;

        let compile =
            Detour::install_at(compile_site, COMPILE_STOLEN, compile as Compile as usize, &ORIGINAL_COMPILE)?;
        let Some(check) = Detour::replace_at(load_files_site.add(CHECK), CHECK_LENGTH, replacement) else {
            compile.remove();
            return None;
        };
        Some(Self { compile, check })
    }

    pub fn addresses(&self) -> [usize; 2] {
        [self.compile.address(), self.check.address()]
    }

    pub fn remove(&self) {
        self.check.remove();
        self.compile.remove();
    }
}

/// The game's check whether a file was loaded, with a call to `explain_crash` before it goes to `failed`.
fn explain_if_failed(loaded: usize, failed: usize) -> Vec<u8> {
    let to_loaded = absolute_jump(loaded);
    let mut code = LOAD_RESULT.to_vec();
    code.extend(COMPARE_HAS_FAILED);
    code.extend([0x75, to_loaded.len() as u8]); // jne over it
    code.extend(to_loaded);
    code.extend([0x48, 0x8B, 0xCB]); // mov rcx, rbx (the path)
    code.extend([0x48, 0xB8]); // mov rax, explain_crash
    code.extend((explain_crash as *const () as u64).to_le_bytes());
    code.extend([0xFF, 0xD0]); // call rax
    code.extend(LOAD_RESULT);
    code.extend(absolute_jump(failed));
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};

    const PATH: &str = "Mods/Some Mod/Scripts/thoth/helpers/Some.khn";
    const PACKAGE_LINE: &str = "Package: SomeMod.pak\n";
    const ERROR: &str = "...Some Mod/Scripts/thoth/helpers/Some.khn:12: unexpected symbol near '!'";

    /// Stands in for the Lua state.
    #[repr(C)]
    struct State {
        status: i32,
        error: &'static str,
    }

    unsafe extern "system" fn read_text(state: *const State, index: i32, length: *mut usize) -> *const u8 {
        assert_eq!(index, TOP_OF_STACK);
        let error = (*state).error;
        length.write(error.len());
        error.as_ptr()
    }

    fn bytes(text: &str) -> Vec<u8> {
        text.split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap_or(0)).collect()
    }

    /// Where the parts of the stand-in code start.
    struct StandIn {
        code: Vec<u8>,
        compile: usize,
        load_file: usize,
    }

    fn aim(code: &mut [u8], distance: usize, target: usize) {
        let value = target as i32 - (distance + 4) as i32;
        code[distance..distance + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn stand_in() -> StandIn {
        let mut code = bytes("C3"); // a function that does nothing
        let nothing = 0;

        // Returns the state's status.
        let compile = code.len();
        code.extend(bytes(COMPILE_SITE));
        let compile_call = code.len();
        code.extend(bytes("00 00 00 00 8B 07 48 8B 5C 24 60 48 83 C4 50 5F C3"));
        aim(&mut code, compile_call, nothing);

        code.extend(bytes(READ_ERROR_SITE));
        let read_text_call = code.len();
        code.extend([0; 4]);
        let read_text_jump = code.len();
        code.extend(absolute_jump(read_text as *const () as usize));
        aim(&mut code, read_text_call, read_text_jump);

        // For a path and a load result, returns null if it was loaded and otherwise the load result.
        let load_file = code.len();
        code.extend(bytes("55 53 48 83 EC 28 48 8B D9 48 8D 6A 41")); // rbx = path, rbp = result + 41h
        let site = code.len();
        code.extend(bytes(LOAD_FILES_SITE));
        let run_call = code.len();
        code.extend(bytes("00 00 00 00 33 C0 48 83 C4 28 5B 5D C3"));
        let failed = code.len();
        code.extend(bytes("48 8B C1 48 83 C4 28 5B 5D C3"));
        aim(&mut code, site + 11, nothing);
        aim(&mut code, site + FAILED_DISTANCE, failed);
        aim(&mut code, run_call, nothing);
        StandIn { code, compile, load_file }
    }

    fn events() -> Vec<String> {
        std::mem::take(&mut *EVENTS.lock().unwrap())
    }

    // One test, because the hooks are process wide.
    #[test]
    fn a_script_that_is_not_loaded_is_reported_with_its_syntax_error() {
        let StandIn { code, compile, load_file } = stand_in();
        let image = win::executable_copy(&code).unwrap();
        let hooks = unsafe { Hooks::install(image, code.len()) }.expect("hooks");

        let run_compile = |status, error| unsafe {
            let compile: Compile = std::mem::transmute(image.add(compile));
            let state = State { status, error };
            assert_eq!(compile(&state as *const State as usize, 0, 0, 0, 0), status);
        };
        let path = GameString::new(PATH);
        let run_load = |has_failed: bool| unsafe {
            let load_file: unsafe extern "system" fn(*const GameString, *const u8) -> *const u8 =
                std::mem::transmute(image.add(load_file));
            let mut result = [0u8; 0x28];
            result[0x20] = has_failed.into();
            let returned = load_file(&path, result.as_ptr());
            assert_eq!(returned, if has_failed { result.as_ptr() } else { std::ptr::null() });
        };

        run_compile(0, "");
        run_load(false);
        assert!(events().is_empty());

        run_compile(SYNTAX_ERROR, ERROR);
        run_load(true);
        assert_eq!(events(), [format!("the game crashes on the script {PATH}: {ERROR}")]);

        run_compile(SYNTAX_ERROR, ERROR);
        run_compile(0, "");
        run_load(true);
        assert_eq!(events(), [format!("the game crashes on the script {PATH}: no error text")]);

        hooks.remove();
        assert_eq!(unsafe { std::slice::from_raw_parts(image, code.len()) }, code);
    }

    #[test]
    fn the_popup_names_the_mod_file_line_and_error() {
        let file = format!("\n\nMod: Some Mod\nFile: {PATH}\n");
        let text = explanation(PATH, "", Some(ERROR));
        assert!(text.contains(&format!("{file}Line: 12\nError: unexpected symbol near '!'\n\n")), "{text}");
        let text = explanation(PATH, "", Some("not enough memory"));
        assert!(text.contains(&format!("{file}Error: not enough memory\n\n")), "{text}");
        let text = explanation(PATH, "", None);
        assert!(text.contains(&format!("{file}\n")), "{text}");
        let text = explanation(PATH, PACKAGE_LINE, None);
        assert!(text.contains(&format!("\n\nMod: Some Mod\n{PACKAGE_LINE}File: {PATH}\n")), "{text}");
    }

    #[test]
    fn the_popup_only_mentions_disabling_a_mod_for_a_file_in_a_mod() {
        const GLOBAL_PATH: &str = "Data/Scripts/thoth/helpers/Some.khn";
        assert!(explanation(PATH, "", Some(ERROR)).contains("disable this mod"));
        assert!(explanation(PATH, PACKAGE_LINE, Some(ERROR)).contains("disable this mod"));

        let loose = explanation(GLOBAL_PATH, "", Some(ERROR));
        let packed = explanation(GLOBAL_PATH, PACKAGE_LINE, Some(ERROR));
        for text in [&loose, &packed] {
            assert!(!text.contains("Mod: ") && !text.contains("disable this mod"), "{text}");
            assert!(text.contains("does not belong to a mod folder"), "{text}");
        }
        assert!(loose.contains("Remove the file") && !loose.contains("package"), "{loose}");
        assert!(packed.contains("remove the package") && !packed.contains("Remove the file"), "{packed}");
    }

    #[test]
    fn the_line_is_found_after_a_path_with_a_drive() {
        assert_eq!(split_error("D:/Mods/a.khn:7: '=' expected near ':3: '"), Some((7, "'=' expected near ':3: '")));
        assert_eq!(split_error("D:/Mods/a.khn: no line"), None);
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_functions_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        let image = game.image();
        let site = |pattern| only_match(&image, pattern).unwrap();
        let rva = |rva| game.rva(rva) as usize;
        let calls = |call: usize| {
            assert_eq!(image[call], 0xE8);
            let distance = i32::from_le_bytes(image[call + 1..call + 5].try_into().unwrap());
            (call + 5).wrapping_add_signed(distance as isize)
        };
        assert_eq!(site(COMPILE_SITE), rva(Rva { dx11: 0x4d74380, vulkan: 0x4d8e7a0 }));
        assert_eq!(calls(site(READ_ERROR_SITE) + READ_TEXT_CALL), rva(Rva { dx11: 0x4d751f0, vulkan: 0x4d8f610 }));
        let load_files = site(LOAD_FILES_SITE);
        assert_eq!(load_files, rva(Rva { dx11: 0xefe650, vulkan: 0xeff6c0 }));

        // The game goes to the function that throws, straight after the loop.
        let distance = i32::from_le_bytes(image[load_files + 26..load_files + 30].try_into().unwrap());
        let failed = (load_files + CHECK + CHECK_LENGTH).wrapping_add_signed(distance as isize);
        assert_eq!(calls(failed), rva(Rva { dx11: 0xf07940, vulkan: 0xf089b0 }));
    }
}
