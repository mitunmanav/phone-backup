# Languages

The window speaks the system's language when it has it, or the one chosen in Settings, under
Look. English is the source: its words stand in the code. Every other language is one file in
`assets/lang/`, in the gettext format (`.po`) that Poedit, Weblate and any text editor can open.

| Language | File |
|---|---|
| Spanish | `es.po` |
| Portuguese (Brazil) | `pt-BR.po` |
| French | `fr.po` |
| German | `de.po` |
| Indonesian | `id.po` |
| Hindi | `hi.po` |

These translations are new. No native speaker has read them whole yet, so corrections are welcome,
even of a single word.

## Correct a word

1. Find the sentence in the language's file and change its `msgstr` line.
2. Open a pull request, or tell us in an issue.

Keep these as they are in the English:

- Each hole, `{}`, which a name or a number fills. To change their order, number them from 0:
  `{1} / {0}`. A hole may be left out where the language needs no word for it.
- The spaces at the start and end of a sentence, and `\n`, a line break.
- Names: Phone Backup, Phone Backup Helper, adb, WhatsApp, file and folder names.

A sentence that names a button or a page must use that button's own translation. Names of the
phone's settings are the ones the phone shows in that language.

## Add a language

1. Copy `assets/lang/es.po`, name the copy after the language's code, and change its first lines.
2. Add the language to `LANGS` in `src/app/lang.rs`.
3. Translate. What has no translation yet is shown in English, so a file may come in parts.
4. Run `cargo quick`. It says which sentence has a wrong hole, and which translation is too long
   for its place in a window 960 points wide. `PB_FIXTURE="many lang=xx" cargo run` shows it.

Languages written from right to left wait until egui, which draws the window, supports them.

## Words in the code

- `tr("…")` translates a sentence. `tf!("… {}", x)` also fills its holes. `msg!("…")` marks words
  in a `const`, for `tr` where they are shown.
- Write whole sentences. Pieces joined in code cannot be put in another order.
- The library returns English sentences, ready-made. `lang::translate` finds them by their
  pattern, and `src/app/lang/library.rs` lists the ones to translate. The details of rare problems
  are not in it and stay in English, as do reports and logs.
- After changing any words, run `PB_WORDS=1 cargo test --bins language_files`. It brings every file
  up to date: a new sentence comes in without a translation, and one the app no longer says goes.
  CI fails when that was not done.
