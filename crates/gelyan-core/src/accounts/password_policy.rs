//! Customer password policy — CNIL deliberation 2022-100, case 2 (50 bits with an access
//! restriction mechanism). Spec: `docs/specs/customer-accounts-and-order-tracking.md §2`.
//!
//! The server is the only judge; the storefront checklist only mirrors these rules. The entropy
//! estimate is computed with integers (`alphabet^length >= 2^50`), never with floating point.

use std::collections::HashSet;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// Longest accepted password, in characters (bounds the Argon2 work per request).
pub const MAX_PASSWORD_CHARS: usize = 128;
/// Minimum length of the first CNIL branch (8 characters from 3 of the 4 classes).
pub const MIN_CLASS_BRANCH_CHARS: usize = 8;
/// Minimum entropy of the second branch, in bits.
pub const MIN_ENTROPY_BITS: u32 = 50;
/// The e-mail local part is only searched for when it has at least this many characters, so a
/// one- or two-letter address does not forbid every password containing those letters.
pub const MIN_LOCAL_PART_CHARS: usize = 3;

const LOWER_ALPHABET: u128 = 26;
const UPPER_ALPHABET: u128 = 26;
const DIGIT_ALPHABET: u128 = 10;
const SPECIAL_ALPHABET: u128 = 33;
const OTHER_ALPHABET: u128 = 1_000;

/// One failed rule, in the stable order of the API contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyViolation {
    /// Neither 8 characters from 3 classes nor an estimate of at least 50 bits.
    TooWeak,
    /// More than 128 characters.
    TooLong,
    /// Listed among common passwords (case ignored).
    CommonPassword,
    /// Contains the local part of the account's e-mail address (case ignored).
    ContainsEmail,
}

impl PolicyViolation {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TooWeak => "too_weak",
            Self::TooLong => "too_long",
            Self::CommonPassword => "common_password",
            Self::ContainsEmail => "contains_email",
        }
    }
}

/// Character classes actually used by a password.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CharClasses {
    pub lower: bool,
    pub upper: bool,
    pub digit: bool,
    /// Printable ASCII special characters, space included.
    pub special: bool,
    /// Any other Unicode character (counted as a special for the class rule).
    pub other: bool,
}

impl CharClasses {
    #[must_use]
    pub fn of(password: &str) -> Self {
        let mut c = Self::default();
        for ch in password.chars() {
            if ch.is_ascii_lowercase() {
                c.lower = true;
            } else if ch.is_ascii_uppercase() {
                c.upper = true;
            } else if ch.is_ascii_digit() {
                c.digit = true;
            } else if ch == ' ' || ch.is_ascii_punctuation() {
                c.special = true;
            } else {
                c.other = true;
            }
        }
        c
    }

    /// Number of the four CNIL classes used (lower, upper, digits, specials).
    #[must_use]
    pub fn count(self) -> usize {
        [
            self.lower,
            self.upper,
            self.digit,
            self.special || self.other,
        ]
        .into_iter()
        .filter(|used| *used)
        .count()
    }

    /// Sum of the alphabets of the classes used.
    #[must_use]
    pub fn alphabet(self) -> u128 {
        let mut size = 0;
        if self.lower {
            size += LOWER_ALPHABET;
        }
        if self.upper {
            size += UPPER_ALPHABET;
        }
        if self.digit {
            size += DIGIT_ALPHABET;
        }
        if self.special {
            size += SPECIAL_ALPHABET;
        }
        if self.other {
            size += OTHER_ALPHABET;
        }
        size
    }
}

/// `length × log2(alphabet) >= bits`, computed as `alphabet^length >= 2^bits` with integers.
#[must_use]
pub fn entropy_at_least(alphabet: u128, length: usize, bits: u32) -> bool {
    if alphabet < 2 {
        return false;
    }
    let target = 1_u128 << bits;
    let mut acc: u128 = 1;
    for _ in 0..length {
        acc = acc.saturating_mul(alphabet);
        if acc >= target {
            return true;
        }
    }
    false
}

/// Whole bits of the estimate (`floor(length × log2(alphabet))`), for display and tests.
#[must_use]
pub fn entropy_bits(password: &str) -> u32 {
    let alphabet = CharClasses::of(password).alphabet();
    let length = password.chars().count();
    let mut bits = 0;
    while bits < 1_024 && entropy_at_least(alphabet, length, bits + 1) {
        bits += 1;
        if bits >= 127 {
            break;
        }
    }
    bits
}

const BURNETT_LIST: &str = include_str!("../../data/passwords/burnett-zxcvbn-ts.txt");
const GELYAN_FR_BASES: &str = include_str!("../../data/passwords/gelyan-fr-bases.txt");

/// Suffixes appended to every Gelyan French base (digits, years, department numbers, "!").
fn french_suffixes() -> Vec<String> {
    let mut out: Vec<String> = [
        "", "1", "12", "123", "1234", "12345", "!", "123!", "01", "0",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    out.extend((0..100).map(|n| format!("{n:02}")));
    out.extend((1950..=2030).map(|y| y.to_string()));
    out.extend((971..=976).map(|d| d.to_string()));
    out
}

/// The bundled common-password list (lower-case): Burnett's public-domain corpus as shipped by
/// zxcvbn-ts, plus the Gelyan French supplement expanded with its suffixes.
fn common_passwords() -> &'static HashSet<String> {
    static LIST: OnceLock<HashSet<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut set: HashSet<String> = BURNETT_LIST
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_lowercase)
            .collect();
        let suffixes = french_suffixes();
        for base in GELYAN_FR_BASES
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            let base = base.to_lowercase();
            for suffix in &suffixes {
                set.insert(format!("{base}{suffix}"));
            }
        }
        set
    })
}

/// Whether `password` is in the bundled common-password list (case ignored).
#[must_use]
pub fn is_common_password(password: &str) -> bool {
    common_passwords().contains(&password.to_lowercase())
}

/// Number of distinct entries in the bundled list (documentation and tests).
#[must_use]
pub fn common_password_count() -> usize {
    common_passwords().len()
}

fn local_part_fragments(email: &str) -> Vec<String> {
    let Some((local, _)) = email.trim().rsplit_once('@') else {
        return Vec::new();
    };
    let local = local.to_lowercase();
    let mut out = vec![local.clone()];
    if let Some((before_tag, _)) = local.split_once('+') {
        out.push(before_tag.to_owned());
    }
    out.retain(|f| f.chars().count() >= MIN_LOCAL_PART_CHARS);
    out.dedup();
    out
}

/// Evaluate the policy. An empty vector means the password is accepted.
#[must_use]
pub fn evaluate(password: &str, email: Option<&str>) -> Vec<PolicyViolation> {
    let mut violations = Vec::new();
    let length = password.chars().count();
    if length > MAX_PASSWORD_CHARS {
        violations.push(PolicyViolation::TooLong);
    }
    let classes = CharClasses::of(password);
    let class_branch = length >= MIN_CLASS_BRANCH_CHARS && classes.count() >= 3;
    let entropy_branch = entropy_at_least(classes.alphabet(), length, MIN_ENTROPY_BITS);
    if !class_branch && !entropy_branch {
        violations.push(PolicyViolation::TooWeak);
    }
    if length <= MAX_PASSWORD_CHARS && is_common_password(password) {
        violations.push(PolicyViolation::CommonPassword);
    }
    if let Some(email) = email {
        let lowered = password.to_lowercase();
        if local_part_fragments(email)
            .iter()
            .any(|fragment| lowered.contains(fragment.as_str()))
        {
            violations.push(PolicyViolation::ContainsEmail);
        }
    }
    violations.sort();
    violations.dedup();
    violations
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn spec_a2_examples() {
        // Common list (and only that).
        assert_eq!(
            evaluate("Azerty123", None),
            vec![PolicyViolation::CommonPassword]
        );
        // 8 characters, 3 classes.
        assert!(evaluate("Kopang12", None).is_empty());
        // 13 lower-case letters: about 61 bits.
        assert!(evaluate("motdepassesur", None).is_empty());
        assert_eq!(entropy_bits("motdepassesur"), 61);
        // 2 classes and about 41 bits (and also common).
        assert!(evaluate("abc12345", None).contains(&PolicyViolation::TooWeak));
        assert_eq!(entropy_bits("abc12345"), 41);
    }

    #[test]
    fn cnil_second_branch_examples() {
        assert!(
            evaluate("qhzrkvmlpxw", None).is_empty(),
            "11 lower-case letters"
        );
        assert!(
            evaluate("qhz4kvm7px", None).is_empty(),
            "10 lower-case and digits"
        );
        assert!(evaluate("8402917365018294", None).is_empty(), "16 digits");
        assert!(evaluate("840291736501829", None).contains(&PolicyViolation::TooWeak));
    }

    #[test]
    fn length_email_and_french_supplement() {
        let long = format!("Aa1!{}", "x".repeat(MAX_PASSWORD_CHARS));
        assert_eq!(evaluate(&long, None), vec![PolicyViolation::TooLong]);
        assert_eq!(
            evaluate("Lea.Martin-2026", Some("lea.martin@example.invalid")),
            vec![PolicyViolation::ContainsEmail]
        );
        // A tag is ignored; a two-letter local part does not forbid everything.
        assert!(
            evaluate("Jojo+Shop-2026", Some("jojo+shop@example.invalid"))
                .contains(&PolicyViolation::ContainsEmail)
        );
        assert!(evaluate("Kopang12", Some("ko@example.invalid")).is_empty());
        for french in [
            "Doudou2024",
            "MOTDEPASSE",
            "Marseille13",
            "jetaime!",
            "Soleil974",
        ] {
            assert!(is_common_password(french), "{french}");
        }
        assert!(common_password_count() > 49_000);
    }

    /// Shared vectors with the storefront checklist (`password-policy.spec.ts`).
    #[test]
    fn shared_conformance_vectors() {
        let doc: serde_json::Value =
            serde_json::from_str(include_str!("../../data/passwords/policy-vectors.json")).unwrap();
        let vectors = doc["vectors"].as_array().unwrap();
        assert!(vectors.len() >= 15);
        for v in vectors {
            let password = v["password"].as_str().unwrap();
            let email = v["email"].as_str();
            let got: Vec<&str> = evaluate(password, email)
                .into_iter()
                .filter(|r| *r != PolicyViolation::CommonPassword)
                .map(PolicyViolation::as_str)
                .collect();
            let want: Vec<&str> = v["rules"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r.as_str().unwrap())
                .collect();
            assert_eq!(got, want, "{}", v["note"]);
        }
    }

    proptest! {
        /// The common list is checked whatever the letter case.
        #[test]
        fn common_check_ignores_case(mask in proptest::collection::vec(any::<bool>(), 9)) {
            let flipped: String = "azerty123".chars().zip(mask).map(|(c, up)| {
                if up { c.to_ascii_uppercase() } else { c }
            }).collect();
            prop_assert!(evaluate(&flipped, None).contains(&PolicyViolation::CommonPassword));
        }

        /// 8+ characters from 3 classes always pass the strength rule.
        #[test]
        fn three_classes_of_eight_are_strong(lower in "[a-z]{3,10}", upper in "[A-Z]{3,10}", digits in "[0-9]{2,10}") {
            let pw = format!("{lower}{upper}{digits}");
            prop_assert!(!evaluate(&pw, None).contains(&PolicyViolation::TooWeak));
        }

        /// Fewer than 8 characters from at most two classes never reach 50 bits.
        #[test]
        fn short_two_class_passwords_are_weak(pw in "[a-z0-9]{1,7}") {
            prop_assert!(evaluate(&pw, None).contains(&PolicyViolation::TooWeak));
        }

        /// The integer estimate agrees with the definition on lower-case passwords:
        /// 26^n >= 2^50 exactly from n = 11.
        #[test]
        fn lowercase_threshold_is_eleven(n in 1_usize..40) {
            prop_assert_eq!(entropy_at_least(26, n, 50), n >= 11);
        }
    }
}
