//! The texts that `attack_sight` shows, in the player's language.
//!
//! When the game has loaded the texts of the player's language, we add ours. A mod can still replace
//! them: we never replace a text that is already there, and the game replaces ours if it loads another.

use crate::attack_sight::{CANT_SEE, TARGET_CANT_SEE_ATTACKER};
use crate::detour::{call_target, only_match, Detour};
use crate::win;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

const FALLBACK_LANGUAGE: &str = "English";

macro_rules! localizations {
    ($($language:literal),+ $(,)?) => {
        [$(($language, include_str!(concat!("../localization/", $language, ".xml")))),+]
    };
}

/// The game's name for each language, and our texts in it.
const LOCALIZATIONS: [(&str, &str); 15] = localizations![
    "English",
    "BrazilianPortuguese",
    "Chinese",
    "ChineseTraditional",
    "French",
    "German",
    "Italian",
    "Japanese",
    "Korean",
    "LatinSpanish",
    "Polish",
    "Russian",
    "Spanish",
    "Turkish",
    "Ukrainian",
];

/// `ls::TranslatedStringRepository::LoadFromContextFolder`.
const LOAD_FOLDER_SITE: &str = "48 89 5C 24 18 55 56 57 41 54 41 55 41 56 41 57 48 8D 6C 24 D9 48 81 EC 00 01 00 00 \
    48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 45 1F 44 88 4C 24 31 44 88 44 24 32";
const LOAD_FOLDER_STOLEN: usize = 16;

/// Where `LoadFromXmlFile` adds a text, up to the call to `AddTranslatedString`.
const ADD_TEXT_SITE: &str = "89 5C 24 28 48 8B 44 24 50 48 89 44 24 20 4C 8D 4C 24 70 4C 8D 44 24 58 48 8D 54 24 68 \
    49 8B CD E8";
const ADD_TEXT_CALL: usize = 0x20;
/// Before that it makes the handle: `mov rcx,[string table]; add rcx,0C600h; ...; call`.
const BEFORE_STRING_TABLE: usize = 0x80;
const BEFORE_MAKE_HANDLE_CALL: usize = 0x69;
const LOAD_STRING_TABLE_CODE: [u8; 3] = [0x48, 0x8B, 0x0D];
const STRING_TABLE_HANDLES: usize = 0xC600;

/// Where the game loads the texts of the mods again: is it English?; `mov r14,[repository]`; ...
const RELOAD_SITE: &str = "E8 ?? ?? ?? ?? 44 0F B6 F8 4C 8B 35 ?? ?? ?? ?? 49 8D B6 F0 00 00 00 83 7E 04 FF";
const RELOAD_REPOSITORY: usize = 9;
/// `mov r9,[localization]`
const RELOAD_LOCALIZATION: usize = 0x8B;
const LOAD_LOCALIZATION_CODE: [u8; 3] = [0x4C, 0x8B, 0x0D];
const LOCALIZATION_LANGUAGE: usize = 0xC0;

const REPOSITORY_TEXTS: usize = 8;
const REPOSITORY_IS_LOADED: usize = 0xFC;

/// Leaves a text that is already there alone.
const KEEP_EXISTING: u32 = 0;

type LoadFolder = unsafe extern "system" fn(usize, *const GameString, bool, bool) -> bool;
type MakeHandle = unsafe extern "system" fn(table: usize, made: *mut u32, text: *const TextView) -> *mut u32;
type AddText = unsafe extern "system" fn(
    repository: usize,
    added: *mut TextHandle,
    handle: *mut TextHandle,
    text: *mut TextView,
    texts: usize,
    flags: u32,
) -> *mut TextHandle;

static ORIGINAL_LOAD_FOLDER: AtomicUsize = AtomicUsize::new(0);
static ENGINE: OnceLock<Engine> = OnceLock::new();
/// For the log: how many times the texts were added.
pub static TIMES_ADDED: AtomicUsize = AtomicUsize::new(0);

/// `ls::STDString`: up to 15 characters are inside it, more are behind a pointer.
#[repr(C)]
struct GameString {
    characters: [u8; 16],
    length: u32,
    capacity: u32,
}

impl GameString {
    unsafe fn as_str(&self) -> Option<&str> {
        let start = if self.capacity < 16 {
            self.characters.as_ptr()
        } else {
            self.characters.as_ptr().cast::<*const u8>().read_unaligned()
        };
        std::str::from_utf8(std::slice::from_raw_parts(start, self.length as usize)).ok()
    }
}

/// `ls::RuntimeStringHandle`. The function that adds a text takes over the string id.
#[repr(C)]
struct TextHandle {
    string_id: u32,
    version: u16,
    unknown: u32,
}

/// `ls::StringView`, which the game reads with an instruction that needs the alignment.
#[repr(C, align(16))]
struct TextView {
    start: *const u8,
    length: u32,
}

impl TextView {
    fn new(text: &str) -> Self {
        Self { start: text.as_ptr(), length: text.len() as u32 }
    }
}

/// The parts of the game that we call.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Engine {
    /// The address of the game's pointer to its string table.
    string_table: usize,
    make_handle: usize,
    add_text: usize,
}

impl Engine {
    unsafe fn add(&self, repository: usize, language: &str) {
        for (handle, text) in texts_in(language) {
            let table = (self.string_table as *const usize).read_volatile() + STRING_TABLE_HANDLES;
            let make_handle: MakeHandle = std::mem::transmute(self.make_handle);
            let mut string_id = u32::MAX;
            make_handle(table, &mut string_id, &TextView::new(handle));

            let add_text: AddText = std::mem::transmute(self.add_text);
            let mut handle = TextHandle { string_id, version: 1, unknown: u32::MAX };
            let mut added = TextHandle { string_id: u32::MAX, version: 0, unknown: u32::MAX };
            let texts = ((repository + REPOSITORY_TEXTS) as *const usize).read();
            add_text(repository, &mut added, &mut handle, &mut TextView::new(text), texts, KEEP_EXISTING);
        }
        TIMES_ADDED.fetch_add(1, Ordering::Relaxed);
    }
}

unsafe extern "system" fn load_folder(
    repository: usize,
    folder: *const GameString,
    is_fallback: bool,
    is_mod: bool,
) -> bool {
    let original: LoadFolder = std::mem::transmute(ORIGINAL_LOAD_FOLDER.load(Ordering::Acquire));
    let loaded = original(repository, folder, is_fallback, is_mod);
    // The fallback is English, loaded before the player's own language.
    if !is_fallback {
        if let (Some(engine), Some(language)) = (ENGINE.get(), (*folder).as_str().and_then(language_of)) {
            engine.add(repository, language);
        }
    }
    loaded
}

/// The language of a folder such as `Data/Localization/French`.
fn language_of(folder: &str) -> Option<&str> {
    let (parent, language) = folder.trim_end_matches('/').rsplit_once('/')?;
    let parent_name = parent.rsplit('/').next()?;
    parent_name.eq_ignore_ascii_case("Localization").then_some(language)
}

/// Our two handles with their texts, in English if we do not have the language.
fn texts_in(language: &str) -> [(&'static str, &'static str); 2] {
    let localization = |wanted: &str| LOCALIZATIONS.iter().find(|(name, _)| name.eq_ignore_ascii_case(wanted));
    let (_, xml) = localization(language).or_else(|| localization(FALLBACK_LANGUAGE)).expect("English");
    [CANT_SEE, TARGET_CANT_SEE_ATTACKER].map(|handle| {
        let handle = handle.trim_end_matches('\0');
        (handle, text_of(xml, handle).unwrap_or_default())
    })
}

/// The text of `<content contentuid="handle" ...>text</content>`.
fn text_of<'a>(xml: &'a str, handle: &str) -> Option<&'a str> {
    let (_, from_handle) = xml.split_once(handle)?;
    let (_, from_text) = from_handle.split_once('>')?;
    from_text.split_once("</content>").map(|(text, _)| text)
}

/// The addresses that we need, as offsets into the image.
#[derive(Debug, PartialEq)]
struct Sites {
    load_folder: usize,
    engine: Engine,
    /// The game's pointers to its texts and to the player's language.
    repository: usize,
    localization: usize,
}

impl Sites {
    fn find(image: &[u8]) -> Option<Self> {
        let add_text = only_match(image, ADD_TEXT_SITE)?;
        let reload = only_match(image, RELOAD_SITE)?;
        let load_string_table = add_text.checked_sub(BEFORE_STRING_TABLE)?;
        let load_localization = reload + RELOAD_LOCALIZATION;
        let has_code = |offset: usize, code: &[u8]| image.get(offset..offset + code.len()) == Some(code);
        if !has_code(load_string_table, &LOAD_STRING_TABLE_CODE) || !has_code(load_localization, &LOAD_LOCALIZATION_CODE) {
            return None;
        }
        let start = image.as_ptr() as usize;
        let called = |offset: usize| unsafe { call_target(image[offset..offset + 5].as_ptr()) }.map(|address| address.wrapping_sub(start));
        let global = |offset: usize| {
            let distance = i32::from_le_bytes(image[offset + 3..offset + 7].try_into().unwrap());
            (offset + 7).wrapping_add_signed(distance as isize)
        };
        Some(Self {
            load_folder: only_match(image, LOAD_FOLDER_SITE)?,
            engine: Engine {
                string_table: global(load_string_table),
                make_handle: called(add_text - BEFORE_MAKE_HANDLE_CALL)?,
                add_text: called(add_text + ADD_TEXT_CALL)?,
            },
            repository: global(reload + RELOAD_REPOSITORY),
            localization: global(load_localization),
        })
    }

    fn at(self, image: usize) -> Self {
        Self {
            load_folder: image + self.load_folder,
            engine: Engine {
                string_table: image + self.engine.string_table,
                make_handle: image + self.engine.make_handle,
                add_text: image + self.engine.add_text,
            },
            repository: image + self.repository,
            localization: image + self.localization,
        }
    }
}

pub struct Hook {
    detour: Detour,
}

impl Hook {
    /// None, with nothing patched, unless everything is found.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let sites = Sites::find(std::slice::from_raw_parts(image, length))?.at(image as usize);
        Self::install_at(&sites)
    }

    unsafe fn install_at(sites: &Sites) -> Option<Self> {
        let engine = *ENGINE.get_or_init(|| sites.engine);
        let detour = Detour::install_at(
            sites.load_folder as *mut u8,
            LOAD_FOLDER_STOLEN,
            load_folder as LoadFolder as usize,
            &ORIGINAL_LOAD_FOLDER,
        )?;
        if let Some((repository, language)) = already_loaded(sites) {
            engine.add(repository, language);
        }
        Some(Self { detour })
    }

    pub fn address(&self) -> usize {
        self.detour.address()
    }

    pub fn remove(&self) {
        self.detour.remove();
    }
}

/// The game's texts and the player's language, if the game loaded them before we were here.
unsafe fn already_loaded(sites: &Sites) -> Option<(usize, &'static str)> {
    let repository = win::read::<usize>(sites.repository).filter(|&address| address != 0)?;
    if win::read::<u8>(repository + REPOSITORY_IS_LOADED)? == 0 {
        return None;
    }
    let localization = win::read::<usize>(sites.localization).filter(|&address| address != 0)?;
    let language = &*((localization + LOCALIZATION_LANGUAGE) as *const GameString);
    Some((repository, language.as_str()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use std::sync::Mutex;

    const CANT_SEE_HANDLE: &str = "h3519226eg7cfdg494egbce3gd0568fb55981";
    const TARGET_CANT_SEE_HANDLE: &str = "h61f1bda4gaf74g4016g959eg13e299b84cae";
    const TEXTS: usize = 0x7E87;

    static HANDLES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static ADDED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

    unsafe fn read(view: *const TextView) -> String {
        let bytes = std::slice::from_raw_parts((*view).start, (*view).length as usize);
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    unsafe extern "system" fn make_handle(table: usize, made: *mut u32, text: *const TextView) -> *mut u32 {
        assert_eq!(table, 0x1000 + STRING_TABLE_HANDLES);
        let mut handles = HANDLES.lock().unwrap();
        handles.push(read(text));
        *made = handles.len() as u32 - 1;
        made
    }

    unsafe extern "system" fn add_text(
        _repository: usize,
        added: *mut TextHandle,
        handle: *mut TextHandle,
        text: *mut TextView,
        texts: usize,
        flags: u32,
    ) -> *mut TextHandle {
        assert_eq!((texts, flags, (*handle).version), (TEXTS, 0, 1));
        assert_eq!(text as usize % 16, 0);
        let handle = HANDLES.lock().unwrap()[(*handle).string_id as usize].clone();
        ADDED.lock().unwrap().push((handle, read(text)));
        added
    }

    fn game_string(text: &str) -> GameString {
        let mut characters = [0; 16];
        let capacity = if text.len() < 16 {
            characters[..text.len()].copy_from_slice(text.as_bytes());
            15
        } else {
            let heap = text.to_owned().leak().as_ptr() as u64;
            characters[..8].copy_from_slice(&heap.to_le_bytes());
            text.len() as u32
        };
        GameString { characters, length: text.len() as u32, capacity }
    }

    fn added() -> Vec<String> {
        let added = std::mem::take(&mut *ADDED.lock().unwrap());
        if !added.is_empty() {
            let handles: Vec<&str> = added.iter().map(|(handle, _)| handle.as_str()).collect();
            assert_eq!(handles, [CANT_SEE_HANDLE, TARGET_CANT_SEE_HANDLE]);
        }
        added.into_iter().map(|(_, text)| text).collect()
    }

    const FRENCH: [&str; 2] = ["Cible hors de vue", "La cible ne vous voit pas"];
    const GERMAN: [&str; 2] = ["Ziel nicht zu sehen", "Ziel sieht dich nicht"];
    const ENGLISH: [&str; 2] = ["Can't see target", "Target can't see attacker"];

    // One test, because the hook is process wide.
    #[test]
    fn our_texts_are_added_in_the_language_that_was_loaded() {
        // The start of the game's function, then its end: restore the registers and return true.
        let mut code: Vec<u8> = LOAD_FOLDER_SITE
            .split_whitespace()
            .take(LOAD_FOLDER_STOLEN)
            .map(|byte| u8::from_str_radix(byte, 16).unwrap())
            .collect();
        code.extend([0x41, 0x5F, 0x41, 0x5E, 0x41, 0x5D, 0x41, 0x5C, 0x5F, 0x5E, 0x5D, 0xB0, 0x01, 0xC3]);
        let function = win::executable_copy(&code).unwrap();

        let string_table = Box::leak(Box::new(0x1000usize));
        let repository = Box::leak(Box::new([0usize; 0x20]));
        repository[REPOSITORY_TEXTS / 8] = TEXTS;
        let localization = Box::leak(Box::new([0u8; LOCALIZATION_LANGUAGE + 0x18]));
        let german = game_string("German");
        localization[LOCALIZATION_LANGUAGE..][..16].copy_from_slice(&german.characters);
        localization[LOCALIZATION_LANGUAGE + 16..][..4].copy_from_slice(&german.length.to_le_bytes());
        localization[LOCALIZATION_LANGUAGE + 20..][..4].copy_from_slice(&german.capacity.to_le_bytes());
        let repository_address = repository.as_ptr() as usize;
        let repository_pointer = Box::leak(Box::new(repository_address));
        let localization_pointer = Box::leak(Box::new(localization.as_ptr() as usize));
        let sites = Sites {
            load_folder: function as usize,
            engine: Engine {
                string_table: string_table as *const usize as usize,
                make_handle: make_handle as MakeHandle as usize,
                add_text: add_text as AddText as usize,
            },
            repository: repository_pointer as *const usize as usize,
            localization: localization_pointer as *const usize as usize,
        };

        let hook = unsafe { Hook::install_at(&sites) }.expect("hook");
        assert!(added().is_empty(), "nothing is loaded yet");
        let load: LoadFolder = unsafe { std::mem::transmute(function) };
        let after_loading = |folder: &str, is_fallback: bool, is_mod: bool| {
            assert!(unsafe { load(repository_address, &game_string(folder), is_fallback, is_mod) });
            added()
        };

        assert!(after_loading("Data/Localization/English", true, false).is_empty(), "French comes after it");
        assert_eq!(after_loading("Data/Localization/French", false, false), FRENCH);
        assert_eq!(after_loading("Localization/French/", false, false), FRENCH);
        assert_eq!(after_loading("Mods/Some Mod/Localization/German", false, true), GERMAN);
        assert_eq!(after_loading("Data/Localization/Czech", false, false), ENGLISH, "a language we do not have");
        assert!(after_loading("Data/Text/French", false, false).is_empty(), "not a language folder");

        hook.remove();
        assert!(after_loading("Data/Localization/French", false, false).is_empty());
        assert_eq!(unsafe { std::slice::from_raw_parts(function, code.len()) }, code);

        unsafe { (repository_address as *mut u8).add(REPOSITORY_IS_LOADED).write_volatile(1) };
        let hook = unsafe { Hook::install_at(&sites) }.expect("hook");
        assert_eq!(added(), GERMAN, "the game had loaded its texts before the hook");
        hook.remove();
    }

    #[test]
    fn every_language_has_both_texts() {
        for (language, xml) in LOCALIZATIONS {
            for handle in [CANT_SEE_HANDLE, TARGET_CANT_SEE_HANDLE] {
                let text = text_of(xml, handle).unwrap_or_else(|| panic!("{language} has no {handle}"));
                assert!(!text.trim().is_empty(), "{language} {handle}");
                assert!(!text.contains(['&', '<']), "{language} {handle}: we do not decode XML entities");
            }
        }
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_functions_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        // Laid out as the game loads it, so that distances between sections are right.
        let image = game.image();
        let sites = Sites::find(&image).unwrap();
        let rva = |dx11, vulkan| game.rva(Rva { dx11, vulkan }) as usize;
        assert_eq!(sites.load_folder, rva(0x412f020, 0x41655b0));
        assert_eq!(sites.engine.add_text, rva(0x4130ab0, 0x4167040));
        assert_eq!(sites.engine.make_handle, rva(0x4195070, 0x41cb590));
        assert_eq!(sites.engine.string_table, rva(0x604c320, 0x62d5ad0));
        assert_eq!(sites.repository, rva(0x604c2c0, 0x62d5a70));
        assert_eq!(sites.localization, rva(0x604c1f0, 0x62d59a0));
    }
}
