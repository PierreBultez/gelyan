/**
 * Local mirror of the customer password policy (`crates/gelyan-core/src/accounts/password_policy.rs`,
 * spec §2). It only drives the checklist shown while typing and the form validity: the server
 * stays the judge (it alone knows the common-password list). Lengths are counted in Unicode
 * scalar values, like Rust's `chars().count()`, never in UTF-16 code units.
 */

export const MAX_PASSWORD_CHARS = 128;
export const MIN_CLASS_BRANCH_CHARS = 8;
export const MIN_ENTROPY_BITS = 50;
/** A local part shorter than this is not searched for (spec §2). */
export const MIN_LOCAL_PART_CHARS = 3;

const LOWER = 26n;
const UPPER = 26n;
const DIGIT = 10n;
const SPECIAL = 33n;
const OTHER = 1000n;

/** ASCII punctuation (the 32 characters of Rust's `is_ascii_punctuation`) and the space. */
const ASCII_SPECIAL = /^[ !-\/:-@\[-`{-~]$/;

export interface LocalPolicy {
  /** Length in Unicode scalar values. */
  length: number;
  /** 8 characters or more from 3 of the 4 classes. */
  classBranch: boolean;
  /** Estimate of at least 50 bits. */
  entropyBranch: boolean;
  /** One of the two CNIL branches holds. */
  strong: boolean;
  tooLong: boolean;
  /** `null` when no address is known yet. */
  containsEmail: boolean | null;
}

export function localPolicy(password: string, email?: string | null): LocalPolicy {
  const chars = Array.from(password);
  let lower = false;
  let upper = false;
  let digit = false;
  let special = false;
  let other = false;
  for (const ch of chars) {
    if (ch >= 'a' && ch <= 'z') lower = true;
    else if (ch >= 'A' && ch <= 'Z') upper = true;
    else if (ch >= '0' && ch <= '9') digit = true;
    else if (ASCII_SPECIAL.test(ch)) special = true;
    else other = true;
  }
  const classes = [lower, upper, digit, special || other].filter(Boolean).length;
  const alphabet =
    (lower ? LOWER : 0n) + (upper ? UPPER : 0n) + (digit ? DIGIT : 0n) + (special ? SPECIAL : 0n) + (other ? OTHER : 0n);
  const length = chars.length;
  const classBranch = length >= MIN_CLASS_BRANCH_CHARS && classes >= 3;
  const entropyBranch = entropyAtLeast(alphabet, length, MIN_ENTROPY_BITS);
  return {
    length,
    classBranch,
    entropyBranch,
    strong: classBranch || entropyBranch,
    tooLong: length > MAX_PASSWORD_CHARS,
    containsEmail: email ? containsLocalPart(password, email) : null,
  };
}

/** API reasons (`password_policy_violation.rules`) that can be decided locally, in API order. */
export function localViolations(password: string, email?: string | null): string[] {
  const p = localPolicy(password, email);
  const rules: string[] = [];
  if (!p.strong) rules.push('too_weak');
  if (p.tooLong) rules.push('too_long');
  if (p.containsEmail) rules.push('contains_email');
  return rules;
}

/** `alphabet^length >= 2^bits`, with exact integers. */
function entropyAtLeast(alphabet: bigint, length: number, bits: number): boolean {
  if (alphabet < 2n) return false;
  const target = 1n << BigInt(bits);
  let acc = 1n;
  for (let i = 0; i < length; i++) {
    acc *= alphabet;
    if (acc >= target) return true;
  }
  return false;
}

function containsLocalPart(password: string, email: string): boolean {
  const at = email.trim().lastIndexOf('@');
  if (at <= 0) return false;
  const local = email.trim().slice(0, at).toLowerCase();
  const fragments = [local];
  const plus = local.indexOf('+');
  if (plus >= 0) fragments.push(local.slice(0, plus));
  const lowered = password.toLowerCase();
  return fragments
    .filter((f) => Array.from(f).length >= MIN_LOCAL_PART_CHARS)
    .some((f) => lowered.includes(f));
}
