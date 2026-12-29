//! Which files a test restore reads back: a spread of phone files from every folder, the
//! biggest one, every personal-data file and some app installers.

use std::collections::BTreeMap;

/// How many phone files a test restore reads back, besides the biggest one.
pub const SAMPLE: usize = 50;

/// One app installer is read back for every this many apps.
const APPS_PER_CHECK: usize = 20;

/// A small random number maker, the same numbers for the same seed, so a sample can be
/// repeated in a test.
struct Shuffle(u64);

impl Shuffle {
    fn next(&mut self) -> u64 {
        // xorshift64*: enough to spread a sample, nothing here is secret.
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn mix<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = (self.next() % (i as u64 + 1)) as usize;
            items.swap(i, j);
        }
    }
}

/// What a test restore reads back from a backup.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sample {
    /// Phone files, by their path in the backup.
    pub files: Vec<String>,
    /// Personal-data files: every one the backup holds.
    pub data: Vec<String>,
    /// App installers.
    pub apps: Vec<String>,
}

/// The sample of a backup whose checksum list holds `listed`, each path with its size. The
/// same `seed` picks the same sample.
pub fn pick(listed: &[(String, u64)], seed: u64) -> Sample {
    let mut shuffle = Shuffle(seed | 1);
    let mut sample = Sample::default();
    // Phone files grouped by their first folder, such as DCIM or Download.
    let mut folders: BTreeMap<&str, Vec<&(String, u64)>> = BTreeMap::new();
    let mut apps: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for entry in listed {
        let path = entry.0.as_str();
        let mut parts = path.split('/');
        let top = parts.next().unwrap_or_default();
        let next = parts.next().unwrap_or_default();
        match top {
            "data" => sample.data.push(path.to_string()),
            "apps" if path.ends_with(".apk") || path.ends_with(".apk.pbenc") => {
                apps.entry(next).or_default().push(path)
            }
            "apps" => {}
            "files" => folders.entry(next).or_default().push(entry),
            // A memory card's files.
            t if t.starts_with("sdcard_") || t.starts_with("storage_") => {
                folders.entry(next).or_default().push(entry)
            }
            _ => {}
        }
    }
    let biggest = folders
        .values()
        .flatten()
        .max_by_key(|e| (e.1, &e.0))
        .map(|e| e.0.clone());
    // Each folder gives one file in turn, so a folder with many files does not crowd out the
    // others.
    let mut lists: Vec<Vec<&(String, u64)>> = folders.into_values().collect();
    for list in &mut lists {
        shuffle.mix(list);
    }
    // Shuffle the folder order too, so it is not always the first folders that fill the sample.
    shuffle.mix(&mut lists);
    let mut turn = 0;
    while sample.files.len() < SAMPLE && lists.iter().any(|l| l.len() > turn) {
        for list in &lists {
            if let Some(e) = list.get(turn)
                && sample.files.len() < SAMPLE
            {
                sample.files.push(e.0.clone());
            }
        }
        turn += 1;
    }
    if let Some(big) = biggest
        && !sample.files.contains(&big)
    {
        sample.files.push(big);
    }
    let mut packages: Vec<Vec<&str>> = apps.into_values().collect();
    shuffle.mix(&mut packages);
    let wanted = packages.len().div_ceil(APPS_PER_CHECK);
    for installers in packages.into_iter().take(wanted) {
        sample
            .apps
            .extend(installers.into_iter().map(str::to_string));
    }
    sample
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(paths: &[(&str, u64)]) -> Vec<(String, u64)> {
        paths.iter().map(|(p, n)| (p.to_string(), *n)).collect()
    }

    #[test]
    fn every_folder_gives_files_before_any_gives_a_second() {
        let mut paths: Vec<(String, u64)> = (0..200)
            .map(|i| (format!("files/DCIM/{i}.jpg"), 10))
            .collect();
        paths.push(("files/Download/a.pdf".into(), 10));
        paths.push(("files/Music/b.mp3".into(), 10));

        let sample = pick(&paths, 7);

        assert_eq!(sample.files.len(), SAMPLE);
        assert!(sample.files.contains(&"files/Download/a.pdf".to_string()));
        assert!(sample.files.contains(&"files/Music/b.mp3".to_string()));
    }

    #[test]
    fn the_same_seed_picks_the_same_files_and_another_seed_others() {
        let paths: Vec<(String, u64)> = (0..500)
            .map(|i| (format!("files/DCIM/{i}.jpg"), 10))
            .collect();

        assert_eq!(pick(&paths, 1), pick(&paths, 1));
        assert_ne!(pick(&paths, 1).files, pick(&paths, 2).files);
    }

    #[test]
    fn the_biggest_file_is_always_read_back() {
        let mut paths: Vec<(String, u64)> = (0..500)
            .map(|i| (format!("files/DCIM/{i}.jpg"), 10))
            .collect();
        paths.push(("files/Movies/trip.mp4".into(), 4_000_000_000));

        for seed in 1..20 {
            assert!(
                pick(&paths, seed)
                    .files
                    .contains(&"files/Movies/trip.mp4".to_string())
            );
        }
    }

    #[test]
    fn every_personal_data_file_and_one_app_in_twenty_are_read_back() {
        let mut paths = listing(&[
            ("data/contacts.txt", 5),
            ("data/sms.txt.pbenc", 5),
            ("files/DCIM/a.jpg", 5),
            ("apps/com.a/pieces.txt", 5),
            ("report.txt", 5),
            ("exports/contacts.vcf", 5),
        ]);
        for i in 0..21 {
            paths.push((format!("apps/com.app{i}/base.apk"), 100));
        }

        let sample = pick(&paths, 3);

        assert_eq!(sample.data, ["data/contacts.txt", "data/sms.txt.pbenc"]);
        assert_eq!(sample.files, ["files/DCIM/a.jpg"]);
        assert_eq!(sample.apps.len(), 2);
        assert!(sample.apps.iter().all(|a| a.ends_with("base.apk")));
    }

    #[test]
    fn a_backup_with_only_a_few_files_reads_back_all_of_them() {
        let paths = listing(&[("files/DCIM/a.jpg", 5), ("files/DCIM/b.jpg", 6)]);

        let mut files = pick(&paths, 9).files;
        files.sort();

        assert_eq!(files, ["files/DCIM/a.jpg", "files/DCIM/b.jpg"]);
    }

    #[test]
    fn every_folder_can_be_sampled_not_only_the_first_fifty() {
        let mut paths: Vec<(String, u64)> = (0..60)
            .map(|i| (format!("files/f{i:02}/a.jpg"), 10))
            .collect();
        paths[0].1 = 20;
        let last = "files/f59/a.jpg".to_string();

        assert!(
            (1..40).any(|seed| pick(&paths, seed).files.contains(&last)),
            "the last folder was never sampled"
        );
    }
}
