//! Throwaway timings of the window.
use crate::*;
use eframe::egui::pos2;
use phone_backup::export::{Book, Said, Thread};

pub(crate) static PROTO: AtomicBool = AtomicBool::new(false);

thread_local! {
    static NEW: std::cell::RefCell<Option<(Pick, usize, usize, estimate::New)>> = const { std::cell::RefCell::new(None) };
}

/// What a kept count would cost: worked out again only for other choices or lists.
pub(crate) fn cached_new(files: &[(String, u64)], held: &estimate::Held, pick: &Pick) -> estimate::New {
    let at = (files.as_ptr() as usize, std::ptr::from_ref(held) as usize);
    NEW.with_borrow_mut(|kept| {
        if let Some((p, a, b, new)) = kept
            && (*a, *b) == at
            && p == pick
        {
            return *new;
        }
        let new = estimate::new_since(files, held, pick);
        *kept = Some((pick.clone(), at.0, at.1, new));
        new
    })
}

const SIZES: [usize; 3] = [5_000, 50_000, 200_000];

fn app() -> App {
    let ctx = egui::Context::default();
    ui::test_fonts(&ctx);
    let mut app = App::with(ctx, prefs::Prefs::from_kv(|_| None, env::temp_dir()));
    app.intro = None;
    app.motion = false;
    app.tab_at = Instant::now() - Duration::from_secs(60);
    app.fixture = Fixture::Pixel;
    app
}

/// A path as phones have them.
fn rel(i: usize) -> String {
    match i % 10 {
        0..=5 => format!("DCIM/Camera/IMG_20240817_{i:09}.jpg"),
        6 | 7 => format!("Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/IMG-2024-WA{i:08}.jpg"),
        8 => format!("Music/Artist {}/Album/track {i}.mp3", i % 400),
        _ => format!("Download/document {i}.pdf"),
    }
}

fn input(at: (f32, f32), size: (f32, f32)) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(size.0, size.1))),
        events: vec![egui::Event::PointerMoved(pos2(at.0, at.1))],
        ..Default::default()
    }
}

/// One whole frame as eframe draws it: `logic`, `ui`, and the shapes made into triangles.
fn frame_in(app: &mut App, input: egui::RawInput) -> Duration {
    let ctx = app.ctx.clone();
    let mut f = eframe::Frame::_new_kittest();
    let t = Instant::now();
    eframe::App::logic(app, &ctx, &mut f);
    let mut out = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut f));
    out.textures_delta.clear();
    let tris = ctx.tessellate(out.shapes, out.pixels_per_point);
    let took = t.elapsed();
    std::hint::black_box(tris);
    took
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// The median frame while the mouse moves, after ten to settle.
fn frames_sized(app: &mut App, size: (f32, f32)) -> f64 {
    for k in 0..10 {
        frame_in(app, input((300.0 + k as f32, 300.0), size));
    }
    median(
        (0..9)
            .map(|k| ms(frame_in(app, input((310.0 + k as f32, 301.0), size))))
            .collect(),
    )
}

fn frames(app: &mut App) -> f64 {
    frames_sized(app, (1280.0, 800.0))
}

fn once(f: impl FnOnce()) -> f64 {
    let t = Instant::now();
    f();
    ms(t.elapsed())
}

fn phone_app(n: usize, held: bool) -> App {
    let mut app = app();
    app.phones = Some(vec![Phone::Adb {
        serial: "R58M".into(),
        model: "Galaxy A14".into(),
        wifi: false,
        battery: None,
        level: None,
        charging: None,
        form: phone::Form::Phone,
    }]);
    let list: Vec<(String, u64)> = (0..n).map(|i| (rel(i), 1_000 + i as u64)).collect();
    if held {
        let mut h = estimate::Held::new();
        for (r, b) in &list {
            h.entry(r.clone()).or_default().insert(*b);
        }
        app.held = Some((
            "R58M".into(),
            app.dest.clone(),
            Some(Ok(Some((
                app.dest.join("Galaxy A14_R58M"),
                Some(Some(h)),
                Some(Some(0)),
            )))),
        ));
    }
    app.sizes = Some((
        "R58M".into(),
        Some(Measured {
            files: Some(list),
            apps: 1_000_000,
        }),
    ));
    app
}

#[test]
#[ignore = "timing run"]
fn hunt_backup_page() {
    for n in SIZES {
        let mut without = phone_app(n, false);
        let a = frames(&mut without);
        let mut app = phone_app(n, true);
        let b = frames(&mut app);
        let e = median((0..5).map(|_| once(|| { std::hint::black_box(app.estimate(true, true)); })).collect());
        app.choosing = true;
        let c = frames(&mut app);
        app.choosing = false;
        // Half the files picked by hand.
        app.pick.only = (0..n / 2).map(|i| rel(i * 2)).collect();
        let d = frames(&mut app);
        PROTO.store(true, Ordering::Relaxed);
        let fixed_half = frames(&mut app);
        app.pick.only.clear();
        let fixed = frames(&mut app);
        app.choosing = true;
        let fixed_choose = frames(&mut app);
        app.choosing = false;
        PROTO.store(false, Ordering::Relaxed);
        app.pick.only = (0..n / 2).map(|i| rel(i * 2)).collect();
        println!("   with the estimate kept: page {fixed:.2} ms, choose dialog {fixed_choose:.2}, half picked by hand {fixed_half:.2}");
        let pick = app.pick.clone();
        let same = median((0..5).map(|_| once(|| assert!(std::hint::black_box(&pick) == std::hint::black_box(&app.pick)))).collect());
        app.held = None;
        let d0 = frames(&mut app);
        println!("backup page n={n}: frame without estimate {a:.2} ms, with {b:.2} ms (estimate alone {e:.2}), choose dialog {c:.2}, half picked by hand {d:.2} (no estimate {d0:.2}, pick compared {same:.2})");
        let kv = median((0..3).map(|_| once(|| { std::hint::black_box(app.prefs().to_kv()); })).collect());
        println!("   settings gathered every 30 s with {} picked: {kv:.2} ms", n / 2);
    }
}

#[test]
#[ignore = "timing run"]
fn hunt_phone_picker() {
    for n in SIZES {
        let mut app = phone_app(n, true);
        app.choosing = true;
        frames(&mut app);
        let open = median((0..3).map(|_| once(|| app.open_phone_picker())).collect());
        let b = frames(&mut app);
        app.held = None;
        let b0 = frames(&mut app);
        let p = app.picker.as_mut().unwrap();
        let mid = p.files.as_ref().unwrap().as_ref().unwrap()[p.rows[n / 2]].0.clone();
        let big = |p: &mut Picker, path: PathBuf| p.big = Some((path, Some(None)));
        big(p, mid);
        let c = frames(&mut app);
        let p = app.picker.as_mut().unwrap();
        let last = p.files.as_ref().unwrap().as_ref().unwrap()[p.rows[n - 1]].0.clone();
        big(p, last);
        let c2 = frames(&mut app);
        let p = app.picker.as_mut().unwrap();
        p.big = None;
        let key = egui::RawInput {
            events: vec![egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND }],
            modifiers: egui::Modifiers::COMMAND,
            ..input((300.0, 300.0), (1280.0, 800.0))
        };
        let all = ms(frame_in(&mut app, key));
        // Unticks one, so the choice is kept by name on closing.
        let p = app.picker.as_mut().unwrap();
        let one = p.files.as_ref().unwrap().as_ref().unwrap()[0].0.clone();
        p.chosen.remove(&one);
        let esc = egui::RawInput {
            events: vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
            ..input((300.0, 300.0), (1280.0, 800.0))
        };
        let close = ms(frame_in(&mut app, esc));
        let closed = app.picker.is_none();
        let after = ms(frame_in(&mut app, input((300.0, 300.0), (1280.0, 800.0))));
        println!("phone picker n={n}: opens in {open:.1} ms on the window's thread; frame {b:.2} ms ({b0:.2} without the estimate); large photo in the middle {c:.2}, last {c2:.2}; Ctrl+A {all:.1}; close {close:.1} (closed {closed}), next frame {after:.1}");
    }
}

fn backup_list(n: usize) -> Vec<(PathBuf, u64, i64)> {
    let root = PathBuf::from(r"D:\Phone backups\Galaxy A14_R58M\files");
    (0..n)
        .map(|i| (root.join(rel(i).replace('/', "\\")), 1_000 + i as u64, 1_700_000_000 + i as i64))
        .collect()
}

#[test]
#[ignore = "timing run"]
fn hunt_backup_picker() {
    let root = PathBuf::from(r"D:\Phone backups\Galaxy A14_R58M");
    for n in SIZES {
        let list = backup_list(n);
        let remotes: Vec<String> = (0..n).map(|i| format!("/sdcard/{}", rel(i))).collect();
        let mut worker = 0.0;
        let mut found = || {
            let mut made = None;
            worker = once(|| made = Some(Made::of(&list, &remotes, &root, Sort::Name, 1_800_000_000)));
            let listing = restore::Listing {
                files: list.clone(), remotes: remotes.clone(), unreadable: 0, links: 0,
                unsafe_names: vec![], missing_old: vec![], case_twins: vec![], renamed_bad: 0,
            };
            Found::List(Ok(Box::new(FoundList { listing, made: made.unwrap() })))
        };
        let mut app = app();
        app.tab = Tab::Restore;
        let mut open = |app: &mut App| {
            app.open_picker(&egui::Context::default(), root.clone(), false);
            let (tx, rx) = mpsc::channel();
            app.picker.as_mut().unwrap().rx = rx;
            tx.send(found()).unwrap();
            ms(frame_in(app, input((300.0, 300.0), (1280.0, 800.0))))
        };
        let first = open(&mut app);
        let b = frames(&mut app);
        let four = frames_sized(&mut app, (3200.0, 1800.0));
        let p = app.picker.as_mut().unwrap();
        // More shown than kept, previews all in.
        let ctx = app.ctx.clone();
        let list2: Vec<PathBuf> = p.rows.iter().take(2_000).map(|&i| list[i].0.clone()).collect();
        let tex = ctx.load_texture("x", egui::ColorImage::filled([8, 8], Color32::RED), Default::default());
        for path in &list2 { p.thumbs.insert(path.clone(), Some(tex.clone())); }
        let four_full = frames_sized(&mut app, (3840.0, 2160.0));
        let kept = app.picker.as_ref().unwrap().thumbs.len();
        let p = app.picker.as_mut().unwrap();
        let mid = list[p.rows[n / 2]].0.clone();
        p.big = Some((mid, Some(None)));
        let big = frames(&mut app);
        let p = app.picker.as_mut().unwrap();
        p.big = None;
        // One unticked, closed, opened again.
        let gone = list[0].0.clone();
        p.chosen.remove(&gone);
        let esc = egui::RawInput {
            events: vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }],
            ..input((300.0, 300.0), (1280.0, 800.0))
        };
        let close = ms(frame_in(&mut app, esc));
        let again = open(&mut app);
        println!("backup picker n={n}: worker {worker:.0} ms; list arrives {first:.1} ms (with a choice {again:.1}); frame {b:.2} ms, 3200x1800 {four:.2}, 3840x2160 with {kept} previews {four_full:.2}; large photo {big:.2}; close {close:.1}");
    }
}

fn saved(path: &str) -> library::Saved {
    library::Saved {
        path: PathBuf::from(path), name: "Galaxy A14".into(), files: true, older_files: false,
        apps: true, personal: [true; 4], age_days: Some(1), bytes: Some(1), password: false,
    }
}

#[test]
#[ignore = "timing run"]
fn hunt_tools_page() {
    let root = r"D:\Phone backups\Galaxy A14_R58M";
    for n in SIZES {
        let list = backup_list(n);
        let mut app = app();
        app.tab = Tab::Tools;
        app.backups = vec![saved(root)];
        app.chosen = Some(PathBuf::from(root));
        app.tool = 0;
        let plain = frames(&mut app);
        // n copies in groups of two.
        let groups: Vec<Vec<(PathBuf, u64)>> = list.chunks(2).map(|c| c.iter().map(|f| (f.0.clone(), f.1)).collect()).collect();
        let mut groups = Some(groups);
        let arrive = once(|| app.show_dupes(groups.take().unwrap(), None));
        app.tool = (0..ui::TOOL_COUNT).find(|&i| { app.tool = i; shows(&mut app, "saved more than once") }).unwrap();
        let dupes = frames(&mut app);
        app.dupes = None;
        app.free_pick = Some((PathBuf::from(root), list.iter().map(|f| f.0.clone()).collect()));
        let mut worst: Vec<String> = vec![];
        for i in 0..ui::TOOL_COUNT { app.tool = i; worst.push(format!("{:.2}", frames(&mut app))); }
        println!("tools n={n}: plain {plain:.2} ms; duplicates {dupes:.2} (arrive {arrive:.1}); with files chosen to free, each tool: {worst:?}");
    }
}

fn shows(app: &mut App, what: &str) -> bool {
    let ctx = app.ctx.clone();
    let mut f = eframe::Frame::_new_kittest();
    let mut out = ctx.run_ui(input((1.0, 1.0), (1280.0, 800.0)), |ui| eframe::App::ui(app, ui, &mut f));
    out.textures_delta.clear();
    let mut text = String::new();
    for c in &out.shapes { ui::add_text(&c.shape, &mut text); }
    text.contains(what)
}

#[test]
#[ignore = "timing run"]
fn hunt_restore_page() {
    let root = r"D:\Phone backups\Galaxy A14_R58M";
    for n in SIZES {
        let list = backup_list(n);
        let mut app = phone_app(10, false);
        app.tab = Tab::Restore;
        app.backups = (0..50).map(|k| if k == 0 { saved(root) } else { saved(&format!("{root}{k}")) }).collect();
        app.chosen = Some(PathBuf::from(root));
        let plain = frames(&mut app);
        let picked: HashSet<PathBuf> = list.iter().skip(1).map(|f| f.0.clone()).collect();
        let one = Arc::new(picked.clone());
        app.only = Some((PathBuf::from(root), one.clone(), n));
        let plan: Plan = ("R58M".into(), PathBuf::from(root), true, true, Some(one), [true; 4]);
        app.preview = Some((plan.clone(), Ok("Files: all".into())));
        app.rows = Some((plan, vec![]));
        let same = frames(&mut app);
        // Choose filesâ€¦ opened and closed with Done, nothing changed.
        app.only = Some((PathBuf::from(root), Arc::new(picked.clone()), n));
        let again = frames(&mut app);
        // One file more left out.
        let mut fewer = picked; fewer.remove(&list[n / 2].0);
        app.only = Some((PathBuf::from(root), Arc::new(fewer), n));
        let other = frames(&mut app);
        println!("restore page n={n}, 50 backups: {plain:.2} ms; checked {same:.2}; same files chosen again {again:.2}; other files {other:.2}");
    }
}

#[test]
#[ignore = "timing run"]
fn hunt_read_page() {
    for n in [10_000usize, 100_000, 300_000] {
        let one = n / 2; // half in one conversation, the rest in 300 others
        let said = |i: usize| Said {
            when: "2024-08-17 18:34".into(), me: i % 2 == 0,
            text: format!("Message {i}: see you at the station tomorrow at half past eight, don't forget the tickets and Ãœmit's coat"),
            files: vec![],
        };
        let mut threads = vec![Thread { who: "Ann".into(), messages: (0..one).map(said).collect() }];
        for k in 0..300 { threads.push(Thread { who: format!("Person {k}"), messages: (0..one / 300).map(|i| said(i + k)).collect() }); }
        let book = Book { threads, contacts: vec![], calls: (0..n / 10).map(|i| [format!("Person {i}"), "Yesterday, 3 minutes".into()]).collect(), events: vec![], note: None };
        let mut app = app();
        app.tab = Tab::Read;
        let mut made = None;
        let mut book = Some(book);
        let open = once(|| made = Some(Reading::new("x".into(), book.take().unwrap())));
        app.reading = Some(made.unwrap());
        app.reading.as_mut().unwrap().open(0);
        let plain = frames(&mut app);
        let mut lim = vec![];
        for l in [2_000, 20_000, one] {
            app.reading.as_mut().unwrap().limit = l;
            let first = ms(frame_in(&mut app, input((800.0, 300.0), (1280.0, 800.0))));
            lim.push(format!("{l}: {:.2} (first {first:.1})", frames(&mut app)));
        }
        let r = app.reading.as_mut().unwrap();
        r.query = "zebra".into();
        let t = Instant::now();
        while r.searching() { r.refilter(); }
        let wait = ms(t.elapsed());
        let mut keys = vec![];
        for q in ["t", "tickets", "zebra", "coat ann half"] { r.query = q.into(); keys.push(format!("{q}: {:.1}", median((0..3).map(|_| once(|| r.refilter())).collect()))); }
        let close = once(|| app.go(Tab::Tools));
        println!("read page n={n}: opens {open:.2} ms, frame {plain:.2}, with this many messages drawn on {lim:?}; first search ready after {wait:.0}; a key press {keys:?}; leaving the page {close:.1}");
    }
}

/// A phone photo's worth of detail.
fn photo(w: u32, h: u32) -> image::DynamicImage {
    let mut s = 1u32;
    image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| {
        s ^= s << 13; s ^= s >> 17; s ^= s << 5;
        let n = (s & 15) as u8;
        image::Rgb([(x / 16) as u8 ^ n, (y / 16) as u8 ^ n, ((x + y) / 32) as u8 ^ n])
    }))
}

#[test]
#[ignore = "timing run"]
fn hunt_thumbs() {
    let dir = tempfile::tempdir().unwrap();
    {
        use ui::thumbs::tests::{encode_jpeg, exif_with_preview, with_exif};
        let small = encode_jpeg(&photo(160, 120).into_rgb8());
        let main = encode_jpeg(&photo(4000, 3000).into_rgb8());
        let whole = with_exif(&main, &exif_with_preview(&small, None, false));
        let paths: Vec<PathBuf> = (0..24).map(|k| dir.path().join(format!("exif{k}.jpg"))).collect();
        for p in &paths { fs::write(p, &whole).unwrap(); }
        let one = once(|| for p in &paths { assert!(ui::tile_picture(p).is_some()); });
        let read = once(|| for p in &paths { std::hint::black_box(fs::read(p).unwrap()); });
        println!("previews, camera 12 MP with its own small preview, {} bytes: 24 in {one:.0} ms ({:.2} each), {read:.0} of it reading the files whole (already in memory)", whole.len(), one / 24.0);
    }
    for (name, w, h, png) in [("camera 12 MP, no preview inside", 4000, 3000, false), ("WhatsApp 1600x1200", 1600, 1200, false), ("screenshot png 1080x2340", 1080, 2340, true)] {
        let img = photo(w, h);
        let ext = if png { "png" } else { "jpg" };
        let paths: Vec<PathBuf> = (0..24).map(|k| dir.path().join(format!("{name}{k}.{ext}"))).collect();
        img.save(&paths[0]).unwrap();
        for p in &paths[1..] { fs::copy(&paths[0], p).unwrap(); }
        let bytes = fs::metadata(&paths[0]).unwrap().len();
        let one = once(|| for p in &paths { assert!(ui::tile_picture(p).is_some()); });
        let mut many = vec![];
        for lanes in [2usize, 4, 8] {
            many.push(format!("{lanes} threads {:.0}", once(|| thread::scope(|s| for k in 0..lanes { let paths = &paths; s.spawn(move || for p in paths.iter().skip(k).step_by(lanes) { assert!(ui::tile_picture(p).is_some()); }); }))));
        }
        println!("previews, {name}, {bytes} bytes: 24 in {one:.0} ms on one thread ({:.1} each); {many:?}", one / 24.0);
    }
}

#[test]
#[ignore = "timing run"]
fn hunt_dialogs() {
    let mut app = phone_app(10, false);
    app.tab = Tab::Restore;
    app.backups = vec![saved(r"D:\b\Galaxy_1")];
    app.chosen = Some(app.backups[0].path.clone());
    let runs: Vec<library::Run> = (0..50).map(|k| library::Run { name: format!("2024-08-{:02}_18-34-55", k % 28 + 1), finished: true, ..Default::default() }).collect();
    app.ask = Some(Ask::History(app.backups[0].path.clone(), runs, None));
    println!("history of 50 versions: {:.2} ms a frame", frames(&mut app));
    app.ask = None;
    for n in SIZES {
        let list = backup_list(n);
        app.confirm = Some(Confirm::Copies(PathBuf::from("x"), list.iter().map(|f| (f.0.clone(), f.1, f.0.clone())).collect()));
        println!("delete question n={n}: {:.2} ms a frame", frames(&mut app));
        app.confirm = None;
    }
    app.tab = Tab::Backup;
    app.job = Job::Backup;
    for n in [100usize, 10_000] {
        app.result = Some(Ok(vec![Summary { name: "x".into(), root: PathBuf::from("x"), files: n, copied: 1, errors: (0..n).map(|i| format!("files/{}: could not be read", rel(i))).collect(), data: vec![], notes: vec![], problems: vec![], full: true, pick: Pick::default(), report_saved: false }]));
        println!("result with {n} failed files: {:.2} ms a frame", frames(&mut app));
    }
}
