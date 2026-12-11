# ADR 0005: English interface text is the translation key; pt-BR is a table

- **Status:** accepted
- **Date:** 2026-11-20 (English default), 2026-11-22 (pt-BR option) (recorded 2026-12-11)

## Context

The user decided that the interface is in American English by default (texts, states, failure
causes, help, numbers with a decimal point), with Brazilian Portuguese as an option. A
translation layer had to be added without making the drawing code harder to read or letting a
new text ship untranslated.

## Decision

- Visible text is written in English; the English text itself is the key into the `PT_BR` table
  in `src/i18n.rs`, translated when the screen is drawn (`tr`). Prefixes, suffixes and ` · `
  joined parts are translated piece by piece.
- `language = "pt-BR"` in `config.toml` switches the language; pt-BR also uses a decimal comma.
- Literal hardware and game names are not translated (`boxed_subject`, `raw_tail`).
- `ui::tests::pt_br_sem_texto_esquecido` draws the screens in pt-BR and fails on a text without a
  translation; neutral states have their own test. Rejected: message IDs and an external catalog
  (Fluent, gettext), which add a dependency and make the code harder to read for two languages.

## Consequences

- Changing an English text changes its key; its pt-BR entry has to move with it.
- A translation longer than the English text widens label columns (`col_w`); aligned headers
  must have translations of the same length (tested).

## When to revisit

Reopen when a third language is needed, or when translators who do not read Rust need to work
on the texts.
