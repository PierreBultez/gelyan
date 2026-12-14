# Common-password lists (P1.4a)

- `burnett-zxcvbn-ts.txt`: the 49,233 entries of `passwords.json` from the npm package
  `@zxcvbn-ts/language-common` 4.2.0 (MIT, `LICENSE-zxcvbn-ts.txt`), one per line, order kept.
  The data comes from Mark Burnett's ten million passwords release; the package notice
  `NOTICE-zxcvbn-ts.md` is kept unchanged, as it requires. Only `passwords.json` is used:
  the package's `diceware.json` (EFF word list) is **not** shipped.
- `gelyan-fr-bases.txt`: original French supplement written for Gelyan (project licence).

Provenance, hashes and the review of rejected sources are in `docs/third-party-assets.md`.
