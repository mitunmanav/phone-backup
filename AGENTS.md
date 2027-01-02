# Working on Phone Backup

For any person or AI starting here cold. The checks enforce the rules: when one fails, read its
message, which says what to fix. Each rule below names the check that enforces it; a rule no
check enforces does not belong here (`tests/it/layout.rs` checks this file too).

## Commands

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo quick     # unit tests in src/: seconds
cargo medium    # quick + scenario tests in tests/it/ and the layout checks: before every commit
cargo full      # everything but phone and timing tests: before a release
cargo phone     # tests that change a phone or emulator you can wipe; set PB_E2E_SERIAL first
```

What each level runs and where each kind of test goes: [TESTING.md](TESTING.md). Code map:
[CONTRIBUTING.md](CONTRIBUTING.md). Adding a feature: [docs/ADDING-A-FEATURE.md](docs/ADDING-A-FEATURE.md).

## Where the checks are

- `tests/it/layout.rs`: the layout and test rules, part of `cargo medium`.
- `clippy.toml` and `clippy/backup-paths/`: lints, run by `cargo clippy` and by CI.
- `.github/workflows/ci.yml`: on every push to any branch, Windows and Linux tests, commit
  authors and branch names, line coverage, fuzz targets built, the Store package and Microsoft's app check.
- `.github/workflows/phone.yml`: the phone tests on Android 6 and 14 emulators.
- `.github/workflows/release.yml`: `main` is the released app; a merge there that changes the
  app publishes it, only after every check passes again.
- `docs/PHONE-CHECKLIST.md`: what only a real phone can show; runs are recorded in
  `docs/checklist-runs/`.

## Rules

- Code is formatted: `Check formatting`.
- Clippy gives no warnings: `Run Clippy`.
- A path inside a backup is made with `BackupRoot::at`, never by joining text: `Check paths inside backups`.
- Only `src/disk` writes files plainly: `only_src_disk_writes_files_plainly`.
- Guarded lints are set aside no more often than today: `the_app_sets_its_guarded_lints_aside_no_more_than_before`.
- Each feature is a folder in `src/` with a scenario file in `tests/it/` and a code map row: `every_library_module_is_a_feature_folder_or_a_shared_file`, `every_feature_has_a_scenario_file_listed_in_main`, `every_feature_is_in_the_code_map`.
- An ignored test says why: `every_ignored_test_says_why`.
- Tests do not wait on a timer: `tests_do_not_wait_on_a_timer`.
- A test that caught a real mistake ([docs/good-tests.md](docs/good-tests.md)) stays: `the_tests_that_caught_a_mistake_are_still_there`.
- A test that needs a phone sits in `on_phone` and is named in the checklist: `phone_tests_sit_in_on_phone`, `every_phone_test_waits_for_a_phone_and_has_a_checklist_step`.
- Each checklist step is marked auto or manual: `every_checklist_step_is_marked_auto_or_manual`.
- Commits are by the owner and name no co-author or tool; Dependabot's only change dependency versions: `Check each new commit's author and message`.
- Branches are `main`, `dev/X.Y.Z`, `claude/...` or `dependabot/...` ([CONTRIBUTING.md](CONTRIBUTING.md#branches-and-releases)): `Check the branch name`.
- Workflow actions are pinned to a commit: `Check that every action is pinned to a commit`.
- Workflow scripts take step values from `env`: `workflow_scripts_take_step_values_from_env_not_their_text`.
- Every branch is checked; only Release is tied to `main`: `every_branch_push_runs_the_checks`.
- Nothing is published until every release check passed: `nothing_is_published_until_every_release_check_passed`.
- A release raises the version first: `Check the version`.
- Dependencies have no known security advisory: `Check dependencies for advisories`.

## Pushing back

When a request looks wrong, risky or against these rules, say so with the reason and suggest a
better way. Don't agree just to agree. The owner decides.
