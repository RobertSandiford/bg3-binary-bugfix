//! Sneaking and invisible party members join combat by the same rules as everyone else.
//!
//! The game looks for characters that should join combat, but skips hidden ones. We let hidden
//! player characters through, and the game's own ally rules decide. They stay hidden.
//!
//! A hidden character in combat has a last known position, where enemies go and search. Nobody has
//! seen one that joined this way, so we mark that position as already checked.

use crate::detour::{absolute_jump, only_match, Detour};
use crate::spell_ability::log_once;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Skips a character that is hidden and not in combat. The columns of the query are in rax, and
/// whether the character is in combat is in dl.
const SEARCH_SITE: &str = "48 83 78 20 00 75 0D 48 8D 4D 38 E8 ?? ?? ?? ?? 84 C0 74 02 B0 01 84 D2 75 08 84 C0 \
    0F 85 ?? ?? ?? ??";
const SEARCH_LENGTH: usize = 34;
/// How far before the site the character is stored, with `mov [rbp+offset],r10`.
const STORE_CHARACTER: usize = 0x43;
const STORE_CHARACTER_START: [u8; 3] = [0x4C, 0x89, 0x95];

/// Decides whether one character joins the combat of another. The site is where it reads its arguments.
const VERDICT_SITE: &str = "4D 8B E9 49 8B F0 4C 89 85 F8 00 00 00 4C 8B F2 48 8B D9 48 89 4D 90 \
    4C 8B BD E0 01 00 00 48 8B 85 F8 01 00 00 48 89 44 24 70";
/// How far the site is into the function.
const VERDICT_ARGUMENTS: usize = 0x4B;
const VERDICT_START: [u8; 13] = [0x48, 0x8B, 0xC4, 0x55, 0x53, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56];

/// Looks up whether someone checked the last known position of a hidden character.
const POSITION_SITE: &str = "48 63 85 08 02 00 00 48 8B 8D F8 01 00 00 48 8B 0C C1 49 63 46 18 85 C0 \
    0F 84 ?? ?? ?? ?? 4C 8B C0 33 D2 48 8B C1 49 F7 F0";
/// Its first three instructions, which load the character into rcx.
const LOAD_CHARACTER_LENGTH: usize = 18;
/// Where it goes on if someone did.
const POSITION_CHECKED: usize = 0x5B;
const POSITION_CHECKED_START: [u8; 6] = [0x83, 0x7D, 0x50, 0x00, 0x7F, 0x10];

// Columns of the search query. A column is null if the character lacks the component.
const INVISIBILITY: usize = 1;
const PLAYER: usize = 2;
const SNEAKING: usize = 4;

const JOINS_PARTY_MEMBER_NEARBY: u32 = 0xd;
const JOINS_ALLY_IN_SIGHT: u32 = 0xf;

/// Long enough for a verdict to take effect, and too short to join, be revealed and hide again.
const JOIN_TIME: Duration = Duration::from_secs(2);

type MaySearch = unsafe extern "system" fn(*const usize, u8, u64) -> u8;
type IsPositionChecked = unsafe extern "system" fn(u64) -> u8;
type JudgeJoin = unsafe extern "system" fn(
    usize, *mut Verdict, *const u64, *const u64, usize, u8, u8, usize, usize,
) -> *mut Verdict;

#[repr(C)]
struct Verdict {
    reason: u32,
    unused: u32,
    refused: u8,
}

static ORIGINAL_JUDGE_JOIN: AtomicUsize = AtomicUsize::new(0);
static HIDDEN_PLAYERS: Mutex<HiddenPlayers> = Mutex::new(HiddenPlayers::new());

struct HiddenPlayers {
    /// Those outside combat that we let search.
    searching: Vec<u64>,
    /// Those that an ally rule let join, and when.
    joined: Vec<(u64, Instant)>,
}

impl HiddenPlayers {
    const fn new() -> Self {
        Self { searching: Vec::new(), joined: Vec::new() }
    }

    fn note_search(&mut self, character: u64, is_hidden_outside_combat: bool) {
        let known = self.searching.iter().position(|&other| other == character);
        match (known, is_hidden_outside_combat) {
            (None, true) => self.searching.push(character),
            (Some(index), false) => {
                self.searching.swap_remove(index);
            }
            _ => {}
        }
    }

    fn note_verdict(&mut self, character: u64, verdict: &Verdict, now: Instant) {
        let joins_ally = matches!(verdict.reason, JOINS_PARTY_MEMBER_NEARBY | JOINS_ALLY_IN_SIGHT);
        if verdict.refused == 0 && joins_ally && self.searching.contains(&character) {
            self.joined.retain(|&(other, _)| other != character);
            self.joined.push((character, now));
        }
    }

    /// Whether the character joined while hidden just now. True once for each time it joins.
    fn take_joined(&mut self, character: u64, now: Instant) -> bool {
        self.joined.retain(|&(_, joined)| now.duration_since(joined) < JOIN_TIME);
        let count = self.joined.len();
        self.joined.retain(|&(other, _)| other != character);
        self.joined.len() < count
    }
}

fn hidden_players() -> MutexGuard<'static, HiddenPlayers> {
    HIDDEN_PLAYERS.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe extern "system" fn may_search(columns: *const usize, is_in_combat: u8, character: u64) -> u8 {
    let has = |column: usize| columns.add(column).read() != 0;
    let is_hidden_outside_combat = (has(INVISIBILITY) || has(SNEAKING)) && is_in_combat == 0;
    if has(PLAYER) {
        hidden_players().note_search(character, is_hidden_outside_combat);
    }
    u8::from(!is_hidden_outside_combat || has(PLAYER))
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn judge_join_noting_hidden(
    system: usize,
    verdict: *mut Verdict,
    character: *const u64,
    found: *const u64,
    view: usize,
    uses_leave_range: u8,
    ignores_hiding: u8,
    a8: usize,
    a9: usize,
) -> *mut Verdict {
    let original: JudgeJoin = std::mem::transmute(ORIGINAL_JUDGE_JOIN.load(Ordering::Acquire));
    let returned = original(system, verdict, character, found, view, uses_leave_range, ignores_hiding, a8, a9);
    hidden_players().note_verdict(*character, &*verdict, Instant::now());
    returned
}

unsafe extern "system" fn is_position_checked(character: u64) -> u8 {
    let joined_hidden = hidden_players().take_joined(character, Instant::now());
    if joined_hidden {
        log_once(format!("character {character:x} joined combat while hidden"));
    }
    u8::from(joined_hidden)
}

pub struct Hooks {
    /// The search comes last, because it needs the others.
    detours: [Detour; 3],
}

impl Hooks {
    /// None, with nothing patched, unless every site is found and patched.
    ///
    /// # Safety
    /// As for `Detour::install`.
    pub unsafe fn install(image: *mut u8, length: usize) -> Option<Self> {
        let haystack = std::slice::from_raw_parts(image, length);
        let search = image.add(only_match(haystack, SEARCH_SITE)?);
        let verdict = image.add(only_match(haystack, VERDICT_SITE)?.checked_sub(VERDICT_ARGUMENTS)?);
        if verdict.cast::<[u8; VERDICT_START.len()]>().read() != VERDICT_START {
            return None;
        }
        let position = image.add(only_match(haystack, POSITION_SITE)?);

        let position = replace_position_lookup(position)?;
        let replacement = judge_join_noting_hidden as JudgeJoin as usize;
        let verdict = Detour::install_at(verdict, VERDICT_START.len(), replacement, &ORIGINAL_JUDGE_JOIN);
        let Some(verdict) = verdict else {
            position.remove();
            return None;
        };
        let Some(search) = replace_search_test(search) else {
            verdict.remove();
            position.remove();
            return None;
        };
        Some(Self { detours: [position, verdict, search] })
    }

    pub fn addresses(&self) -> [usize; 3] {
        self.detours.each_ref().map(Detour::address)
    }

    pub fn remove(&self) {
        for detour in self.detours.iter().rev() {
            detour.remove();
        }
    }
}

/// Asks `may_search` in place of the game's test.
unsafe fn replace_search_test(test: *mut u8) -> Option<Detour> {
    let store = test.sub(STORE_CHARACTER);
    if store.cast::<[u8; 3]>().read() != STORE_CHARACTER_START {
        return None;
    }
    let character_offset = store.add(STORE_CHARACTER_START.len()).cast::<[u8; 4]>().read();
    let next = test as usize + SEARCH_LENGTH;
    let to_skip = (next as *const u8).sub(4).cast::<i32>().read_unaligned();
    let skip = next.wrapping_add_signed(to_skip as isize);

    let mut code = vec![0x48, 0x89, 0xC1]; // mov rcx,rax
    code.extend([0x4C, 0x8B, 0x85]); // mov r8,[rbp+character_offset]
    code.extend(character_offset);
    code.extend(call(may_search as MaySearch as usize));
    code.extend(jump_if_true(next));
    code.extend(absolute_jump(skip));
    Detour::replace_at(test, SEARCH_LENGTH, crate::win::executable_copy(&code)? as usize)
}

/// Asks `is_position_checked` before the game's lookup.
unsafe fn replace_position_lookup(lookup: *mut u8) -> Option<Detour> {
    let checked = lookup.add(POSITION_CHECKED);
    if checked.cast::<[u8; 6]>().read() != POSITION_CHECKED_START {
        return None;
    }
    let load_character = lookup.cast::<[u8; LOAD_CHARACTER_LENGTH]>().read();

    let mut code = load_character.to_vec();
    code.extend(call(is_position_checked as IsPositionChecked as usize));
    code.extend(jump_if_true(checked as usize));
    code.extend(load_character);
    code.extend(absolute_jump(lookup as usize + LOAD_CHARACTER_LENGTH));
    Detour::replace_at(lookup, LOAD_CHARACTER_LENGTH, crate::win::executable_copy(&code)? as usize)
}

fn call(function: usize) -> Vec<u8> {
    let mut code = vec![0x48, 0xB8]; // mov rax,function
    code.extend((function as u64).to_le_bytes());
    code.extend([0xFF, 0xD0]); // call rax
    code
}

/// Goes to `target` if the function just called returned true.
fn jump_if_true(target: usize) -> Vec<u8> {
    let jump = absolute_jump(target);
    let mut code = vec![0x84, 0xC0, 0x74, jump.len() as u8]; // test al,al; jz past the jump
    code.extend(jump);
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_exe::{GameExe, Rva};
    use crate::win;

    const COMPONENT: usize = 1;

    fn assemble(parts: &[&str]) -> *mut u8 {
        let code: Vec<u8> =
            parts.join(" ").split_whitespace().map(|byte| u8::from_str_radix(byte, 16).unwrap()).collect();
        win::executable_copy(&code).unwrap()
    }

    fn verdict(reason: u32, refused: u8) -> Verdict {
        Verdict { reason, unused: 0, refused }
    }

    #[test]
    fn a_hidden_player_outside_combat_searches_and_other_hidden_characters_do_not() {
        type Searches = unsafe extern "system" fn(*const usize, u8, u64) -> u32;
        // The game's test, in a function that keeps the character at [rbp+1D0h].
        let start = "55 48 81 EC 40 02 00 00 48 8D 6C 24 40 48 89 C8 4D 89 C2 4C 89 95 D0 01 00 00";
        let fill = "90 ".repeat(STORE_CHARACTER - 7);
        let test = SEARCH_SITE.replacen("?? ?? ?? ??", "2B 00 00 00", 1).replace("?? ?? ?? ??", "0E 00 00 00");
        let searches = "B8 01 00 00 00 48 81 C4 40 02 00 00 5D C3";
        let skipped = "31 C0 48 81 C4 40 02 00 00 5D C3";
        let has_invisibility = "48 83 78 08 00 0F 95 C0 C3";
        let function = assemble(&[start, &fill, &test, searches, skipped, has_invisibility]);

        let columns = |present: &[usize]| {
            let mut columns = [0; 6];
            present.iter().for_each(|&column| columns[column] = COMPONENT);
            columns
        };
        unsafe {
            let searches: Searches = std::mem::transmute(function);
            let sneaking_player = columns(&[PLAYER, SNEAKING]);
            assert_eq!(searches(sneaking_player.as_ptr(), 0, 1), 0, "the game skips a sneaking player");

            let site = function.add(26 + STORE_CHARACTER - 7);
            let detour = replace_search_test(site).expect("site");
            for (name, present, is_in_combat, expected) in [
                ("sneaking player", &[PLAYER, SNEAKING][..], 0, 1),
                ("invisible player", &[PLAYER, INVISIBILITY], 0, 1),
                ("player", &[PLAYER], 0, 1),
                ("sneaking player in combat", &[PLAYER, SNEAKING], 1, 1),
                ("sneaking enemy", &[SNEAKING], 0, 0),
                ("invisible enemy", &[INVISIBILITY], 0, 0),
                ("sneaking enemy in combat", &[SNEAKING], 1, 1),
                ("enemy", &[], 0, 1),
            ] {
                assert_eq!(searches(columns(present).as_ptr(), is_in_combat, 1), expected, "{name}");
            }
            detour.remove();
            assert_eq!(searches(sneaking_player.as_ptr(), 0, 1), 0, "removing the hook brings the test back");
        }
    }

    #[test]
    fn the_position_of_a_player_that_joined_hidden_counts_as_checked_once() {
        type Looks = unsafe extern "system" fn(*const u64, *const u8, usize) -> u32;
        // The game's lookup with nothing requested, in a function around it.
        let start = "55 41 56 48 81 EC 48 02 00 00 48 8D 6C 24 20 49 89 D6 48 89 8D F8 01 00 00 4C 89 85 08 02 00 00";
        let lookup = POSITION_SITE.replace("?? ?? ?? ??", "5A 00 00 00");
        let fill = "90 ".repeat(POSITION_CHECKED - lookup.split_whitespace().count());
        let checked = "83 7D 50 00 7F 10 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 90 \
            B8 01 00 00 00 EB 02 31 C0 48 81 C4 48 02 00 00 41 5E 5D C3";
        let function = assemble(&[start, &lookup, &fill, checked]);

        let characters = [0x100, 0x101, 0x102];
        let no_requests = [0u8; 0x40];
        unsafe {
            let looks: Looks = std::mem::transmute(function);
            let is_checked = |index| looks(characters.as_ptr(), no_requests.as_ptr(), index) == 1;
            let detour = replace_position_lookup(function.add(32)).expect("site");

            hidden_players().note_search(characters[1], true);
            hidden_players().note_verdict(characters[1], &verdict(JOINS_PARTY_MEMBER_NEARBY, 0), Instant::now());
            assert!(!is_checked(0), "a character that did not join");
            assert!(is_checked(1), "the character that joined");
            assert!(!is_checked(1), "the same character, when it hides again");
            detour.remove();
        }
    }

    #[test]
    fn only_a_hidden_player_that_an_ally_rule_lets_in_counts_as_joined_hidden() {
        let now = Instant::now();
        for (name, is_hidden, reason, refused, expected) in [
            ("near a party member", true, JOINS_PARTY_MEMBER_NEARBY, 0, true),
            ("ally in sight", true, JOINS_ALLY_IN_SIGHT, 0, true),
            ("not hidden", false, JOINS_PARTY_MEMBER_NEARBY, 0, false),
            ("enemy in sight", true, 0x16, 0, false),
            ("refused", true, JOINS_PARTY_MEMBER_NEARBY, 1, false),
        ] {
            let mut players = HiddenPlayers::new();
            players.note_search(1, true);
            players.note_search(1, is_hidden);
            players.note_verdict(1, &verdict(reason, refused), now);
            assert_eq!(players.take_joined(1, now), expected, "{name}");
        }

        let mut players = HiddenPlayers::new();
        players.note_search(1, true);
        players.note_verdict(1, &verdict(JOINS_PARTY_MEMBER_NEARBY, 0), now);
        assert!(!players.take_joined(1, now + JOIN_TIME), "hiding again later");
    }

    #[test]
    #[ignore = "needs the installed game; run with BG3_EXE set"]
    fn the_sites_in_the_game_exe_are_the_ones_we_read() {
        let game = GameExe::open();
        let search = game.only_match(SEARCH_SITE);
        assert_eq!(search, game.offset(Rva { dx11: 0x320701c, vulkan: 0x3206f8c }));
        let store = search - STORE_CHARACTER;
        assert_eq!(game.file[store..store + 3], STORE_CHARACTER_START);

        let verdict = game.only_match(VERDICT_SITE) - VERDICT_ARGUMENTS;
        assert_eq!(verdict, game.offset(Rva { dx11: 0x320fc10, vulkan: 0x320fb80 }));
        assert_eq!(game.file[verdict..verdict + VERDICT_START.len()], VERDICT_START);

        let position = game.only_match(POSITION_SITE);
        assert_eq!(position, game.offset(Rva { dx11: 0x2d7f40d, vulkan: 0x2d7f26d }));
        let checked = position + POSITION_CHECKED;
        assert_eq!(game.file[checked..checked + 6], POSITION_CHECKED_START);
    }
}
