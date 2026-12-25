//! Name order computed once per entry in Rust, so the web layer sorts big folders with plain
//! string compares instead of a locale collator per comparison.
//!
//! `sort_key(a) < sort_key(b)` (compared as plain strings) orders names the way Explorer does:
//! case and accents are ignored, digit runs compare by value ("img2" before "img10"), and spaces
//! and punctuation come before digits, which come before letters.

use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Globalization::{NormalizationKD, NormalizeString};

/// Never in a Windows file name, so it can mark punctuation without colliding with a name's own
/// characters. It sorts before the digits.
const PUNCT_MARK: char = '/';
/// Starts an encoded digit run; followed by a char that grows with the run's length, then the
/// digits without leading zeros. Longer numbers are larger, equal lengths compare digit by digit.
const DIGIT_MARK: char = '0';
/// Longest digit run whose length is encoded exactly (longer ones tie on length).
const MAX_RUN: usize = 4000;

/// Lower case without accents: compatibility decomposition, combining marks dropped.
fn fold(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    let wide: Vec<u16> = name.encode_utf16().collect();
    let decomposed = match normalize_kd(&wide) {
        Some(d) => d,
        None => {
            static WARNED: AtomicBool = AtomicBool::new(false);
            if !WARNED.swap(true, Ordering::Relaxed) {
                eprintln!("lumen: could not normalise a file name for sorting; accents count in its order");
            }
            name.to_string()
        }
    };
    decomposed.chars().filter(|c| !is_combining(*c)).flat_map(char::to_lowercase).collect()
}

fn normalize_kd(wide: &[u16]) -> Option<String> {
    // SAFETY: plain Win32 calls on slices that outlive them.
    let estimate = unsafe { NormalizeString(NormalizationKD, wide, None) };
    if estimate <= 0 {
        return None;
    }
    let mut buf = vec![0u16; estimate as usize];
    let n = unsafe { NormalizeString(NormalizationKD, wide, Some(&mut buf)) };
    if n <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..n as usize]))
}

/// Combining marks of the scripts whose accents a user would ignore when looking for a name.
fn is_combining(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// The order key of a file or folder name (see the module comment).
pub fn sort_key(name: &str) -> String {
    let folded = fold(name);
    let mut out = String::with_capacity(folded.len() + 8);
    let mut chars = folded.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            let mut run = String::from(c);
            while let Some(&d) = chars.peek() {
                if !d.is_ascii_digit() {
                    break;
                }
                run.push(d);
                chars.next();
            }
            let digits = run.trim_start_matches('0');
            let digits = if digits.is_empty() { "0" } else { digits };
            out.push(DIGIT_MARK);
            // 0x31 ('1') upward; capped well below the surrogate range.
            out.push(char::from_u32(0x30 + digits.len().min(MAX_RUN) as u32).unwrap_or(char::MAX));
            out.push_str(digits);
        } else if c.is_alphanumeric() {
            out.push(c);
        } else if (c as u32) < DIGIT_MARK as u32 {
            // Space and ASCII punctuation below the digits keep their own order.
            out.push(c);
        } else {
            // Other punctuation and symbols (_ ~ [ © ...) also sort before digits and letters.
            out.push(PUNCT_MARK);
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(names: &[&str]) -> Vec<String> {
        let mut v: Vec<&str> = names.to_vec();
        v.sort_by_key(|n| sort_key(n));
        v.into_iter().map(String::from).collect()
    }

    #[test]
    fn digit_runs_compare_by_value() {
        assert_eq!(sorted(&["img10.jpg", "img2.jpg", "img1.jpg", "img02b.jpg"]), ["img1.jpg", "img2.jpg", "img02b.jpg", "img10.jpg"]);
        assert_eq!(sorted(&["IMG_20261126_9.jpg", "IMG_20261126_10.jpg"]), ["IMG_20261126_9.jpg", "IMG_20261126_10.jpg"]);
        assert_eq!(sort_key("a007"), sort_key("a7"));
        assert!(sort_key("a0") < sort_key("a1"));
    }

    #[test]
    fn case_and_accents_are_ignored() {
        assert_eq!(sort_key("Ferie.JPG"), sort_key("ferie.jpg"));
        assert_eq!(sort_key("Été.png"), sort_key("ete.png"));
        assert_eq!(sort_key("Ångström"), sort_key("angstrom"));
        assert!(sort_key("Ølstue") > sort_key("zebra"), "ø is its own letter, after the Latin ones");
    }

    #[test]
    fn punctuation_before_digits_before_letters() {
        assert_eq!(sorted(&["b", "1", "_x", "a", " y", "~z", "-w"]), [" y", "-w", "_x", "~z", "1", "a", "b"]);
        assert!(sort_key("a b") < sort_key("ab"));
        assert!(sort_key("a.jpg") < sort_key("a1.jpg"), "the dot of the extension comes before a digit");
    }

    #[test]
    fn keys_are_plain_text_for_json() {
        for n in ["photo 1.jpg", "Été_2026 (3).png", "日本 12.mp4", ""] {
            assert!(sort_key(n).chars().all(|c| c >= ' '), "{n}");
        }
        assert_eq!(sort_key(""), "");
    }
}
