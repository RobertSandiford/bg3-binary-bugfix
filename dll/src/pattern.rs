//! Finds code in the game by byte pattern.
//!
//! The game has two exes, built separately, and addresses differ between them and between game
//! versions. A pattern leaves out the bytes that move.

/// One byte of a pattern: an exact match, or a wildcard.
#[derive(Clone, Copy)]
pub enum B {
    X(u8),
    Any,
}

/// Parses an IDA-style pattern such as `"48 8B ?? E8 ?? ?? ?? ??"` into `out`, and returns its length.
pub fn parse(src: &str, out: &mut [B]) -> Option<usize> {
    let mut n = 0;
    for tok in src.split_ascii_whitespace() {
        if n >= out.len() {
            return None;
        }
        out[n] = if tok == "??" || tok == "?" {
            B::Any
        } else {
            B::X(u8::from_str_radix(tok, 16).ok()?)
        };
        n += 1;
    }
    if n == 0 {
        None
    } else {
        Some(n)
    }
}

/// The number of matches in `hay`, counted no further than two, and the offset of the first.
///
/// Use the offset only when the count is 1: a second match means it may be the wrong code.
pub fn find_all(hay: &[u8], pat: &[B]) -> (usize, Option<usize>) {
    if pat.is_empty() || hay.len() < pat.len() {
        return (0, None);
    }
    // Anchor on the first non-wildcard byte to skip most positions cheaply.
    let (anchor_i, anchor_b) = match pat.iter().enumerate().find_map(|(i, b)| match b {
        B::X(v) => Some((i, *v)),
        B::Any => None,
    }) {
        Some(v) => v,
        None => return (0, None), // all-wildcard: refuse
    };

    let mut count = 0usize;
    let mut first = None;
    let last = hay.len() - pat.len();
    let mut i = 0usize;
    while i <= last {
        if hay[i + anchor_i] != anchor_b {
            i += 1;
            continue;
        }
        let mut ok = true;
        for (j, p) in pat.iter().enumerate() {
            if let B::X(v) = p {
                if hay[i + j] != *v {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            count += 1;
            if first.is_none() {
                first = Some(i);
            }
            if count > 1 {
                return (count, first);
            }
        }
        i += 1;
    }
    (count, first)
}
