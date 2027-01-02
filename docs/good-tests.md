# Tests that caught a mistake

Each test here failed between 2026-12-03 and 2027-01-02, in GitHub's checks or while working on
a computer, because the app or the release set-up was wrong, and that was then fixed. Kept as a
list so that a clean-up of the tests does not take one of them: think twice before deleting or
loosening one, however slow or odd it looks. `the_tests_that_caught_a_mistake_are_still_there`
in `tests/it/layout.rs` fails when one is gone. Add a test when it catches something; rename it
here when it is renamed.

Left out: tests written for a bug that was already known (about 140), and phone tests that
failed while the emulators were being set up, as those told little about the app.

| Test | What it caught |
|---|---|
| `password::protect::tests::a_password_turned_on_and_killed_at_any_step_can_be_finished_or_undone` | The password and its "unfinished" mark were saved apart; later, a signature file left behind |
| `password::protect::tests::a_password_turned_off_and_killed_at_any_step_can_be_finished_or_undone` | An unlocked copy left behind when the app is killed |
| `password::protect::tests::a_password_turned_on_with_any_write_failing_loses_nothing_and_finishes_next_time` | A signature file left in a new backup |
| `password::protect::tests::two_copies_of_a_file_both_stay_when_finishing_a_password_is_killed_at_any_step` | One of two copies lost when the app is killed |
| `password::protect::tests::a_new_password_or_scope_is_unfinished_until_the_files_are_sealed` | A password counted as finished before the files were sealed |
| `password::lock::tests::a_new_recovery_key_for_an_old_file_keeps_it_all_of_a_kind` | A change that broke new keys for old password files |
| `password::lock::tests::a_new_password_for_an_old_file_with_a_recovery_key_keeps_it_all_of_a_kind` | The same change |
| `password::lock::tests::an_old_file_opened_by_its_recovery_key_is_signed_once_the_password_is_changed` | The same change |
| `password::lock::tests::an_old_file_opened_by_password_is_signed_once_a_new_recovery_key_is_made` | The same change |
| `password::lock::tests::every_save_leaves_both_copies_alike_and_no_side_files` | A side file left by a change to how lists are signed |
| `password::lock::tests::a_change_made_by_hand_while_unlocked_stops_files_going_plain` | On Linux, a password file changed within seconds was not read again |
| `restore::publish::tests::a_restore_killed_at_any_step_leaves_no_folder_the_next_one_does_not_remove` | A folder left behind when a restore is killed |
| `restore::publish::tests::a_restores_own_folders_are_all_remembered_and_no_others` | A folder left on the phone when a name holds `..` |
| `restore::a_folder_swapped_for_a_link_mid_restore_sends_nothing_from_elsewhere` | A restore that read through a swapped folder |
| `backup::pull::tests::a_junction_swapped_in_mid_batch_refuses_the_later_files` | A backup that wrote through a swapped folder |
| `backup::mtp::tests::a_run_cut_off_while_replacing_every_listed_file_leaves_checksums_sha256sum_accepts` | An empty checksum file after a cut-off run, in a released version |
| `backup::names::tests::a_new_file_never_takes_the_copy_of_one_whose_name_differs_only_in_case` | Two files swapped their backup copies |
| `backup::names::tests::two_greek_names_windows_takes_for_one_get_their_own_paths` | Two Greek names that Windows takes for one |
| `backup::names::tests::many::every_phone_file_gets_its_own_windows_name_and_keeps_it` | A name numbered when it did not need to be |
| `disk::path::tests::names_windows_takes_for_one_fold_to_one` | The same Greek names |
| `disk::tests::inside_reads_a_name_ending_in_sigma_asked_for_in_small_letters` | The same Greek names, when read back |
| `library::history::tests::many::pruning_takes_only_the_oldest_and_changes_no_kept_version` | Pruning that made an old version show newer files |
| `library::history::tests::a_prune_that_fails_part_way_leaves_no_half_run` | A half deleted run still listed |
| `library::history::tests::a_pruned_run_leaves_no_signature_behind` | A signature left after pruning |
| `library::history::tests::a_batch_is_on_the_drive_before_any_of_its_files_change` | Files changed before their record was saved |
| `library::history::tests::a_run_writes_its_record_once_at_its_end_and_its_log_meanwhile` | A record that named a missing copy |
| `export::photos::tests::an_export_never_writes_over_a_file_that_took_its_name` | An export that wrote over another file |
| `export::photos::tests::a_photo_damaged_since_the_backup_is_not_exported` | A damaged photo exported as good |
| `export::time::tests::a_utc_offset_follows_the_rules_of_its_own_year` | Old dates an hour off |
| `export::an_unreadable_mms_txt_keeps_the_last_messages_export` | The last export lost when a file cannot be read |
| `tools::contacts::tests::a_card_with_no_name_first_does_not_take_the_merged_name` | A merged contact that lost its name |
| `tools::dupes::tests::a_copy_that_cannot_be_removed_and_whose_name_was_taken_is_kept_under_another_name` | A move that failed on an NTFS drive under Linux |
| `phone::link::tests::a_folder_with_fewer_small_files_than_a_stream_is_worth_copies_them_alone` | Six streams opened for a few small files |
| `backup::a_size_reading_ended_for_a_job_lists_nothing_more` | Two readings of the phone at once |
| `events::tests::a_step_that_counts_nothing_shows_no_time_left` | "One minute left" that never ended |
| `lifecycle::tests::closing_from_settings_during_a_transfer_asks_to_stop_the_transfer` | The wrong question when the window closes |
| `ui::picker::tests::a_preview_copy_gets_a_name_windows_takes` | A preview name Windows refuses |
| `layout::only_store_decides_whether_a_file_is_sealed` | A second place that decided whether a file is sealed |
| `layout::stop_and_pause_belong_to_one_job_not_the_whole_app` | A stop button shared by the whole app |
| `layout::a_change_to_anything_the_release_is_built_from_starts_a_release` | A change that would not have been released |
| `layout::a_release_runs_every_check_ci_runs_on_the_code` | A check the release did not run |
| `layout::the_fuzz_targets_lock_the_same_crate_versions_as_the_app` | Fuzz targets on other crate versions than the app |
| `layout::a_jobs_reason_is_told_by_its_kind_not_its_words` | A job's reason read from words that change |
