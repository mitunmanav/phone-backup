//! The tunes played when a job ends, and playing them on Windows and Linux.

/// Notes: pitch in Hz, then start and length in seconds.
pub type Tune = &'static [(f32, f32, f32)];

/// When a job ends with a problem, whatever tune is picked: a soft step down, so it never
/// sounds like success.
pub const PROBLEM: Tune = &[(523.3, 0.0, 0.3), (392.0, 0.16, 0.8)];

/// The tunes for the end of a job.
pub const SOUNDS: [(&str, Tune); 6] = [
    (
        msg!("Chime"),
        &[(523.3, 0.0, 0.5), (659.3, 0.12, 0.5), (784.0, 0.24, 0.9)],
    ),
    (msg!("Bell"), &[(880.0, 0.0, 1.6)]),
    (
        msg!("Two notes"),
        &[(784.0, 0.0, 0.35), (1046.5, 0.18, 0.9)],
    ),
    (
        msg!("Marimba"),
        &[
            (523.3, 0.0, 0.22),
            (587.3, 0.1, 0.22),
            (784.0, 0.2, 0.22),
            (1046.5, 0.3, 0.6),
        ],
    ),
    (
        msg!("Soft rise"),
        &[
            (349.2, 0.0, 0.8),
            (440.0, 0.22, 0.8),
            (523.3, 0.44, 0.8),
            (698.5, 0.66, 1.2),
        ],
    ),
    (
        msg!("Little tune"),
        &[
            (659.3, 0.0, 0.25),
            (784.0, 0.14, 0.25),
            (880.0, 0.28, 0.25),
            (784.0, 0.42, 0.25),
            (1046.5, 0.56, 0.9),
        ],
    ),
];

/// Samples a second.
#[cfg(any(windows, target_os = "linux", test))]
const RATE: usize = 22050;

/// A 16-bit mono WAV in memory, ready for Windows or Linux's sound player to play.
#[cfg(any(windows, target_os = "linux", test))]
fn wav(notes: &[(f32, f32, f32)]) -> Vec<u8> {
    let end = notes.iter().map(|n| n.1 + n.2).fold(0.0, f32::max);
    let mut mixed = vec![0.0f32; (end * RATE as f32) as usize + 1];
    for (pitch, start, len) in notes {
        let first = (start * RATE as f32) as usize;
        for k in 0..(len * RATE as f32) as usize {
            let at = k as f32 / RATE as f32;
            // Quick attack, long fade, a quiet octave on top: a struck sound, not a beep.
            let shape = (at / 0.006).min(1.0) * (-4.5 * at / len).exp();
            let phase = std::f32::consts::TAU * pitch * at;
            mixed[first + k] += shape * (phase.sin() + 0.22 * (phase * 2.0).sin());
        }
    }
    let data = (mixed.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(RATE as u32).to_le_bytes());
    out.extend_from_slice(&(RATE as u32 * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for v in mixed {
        out.extend_from_slice(&(((v * 0.35).clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    out
}

/// Builds every tune ahead of time, so the first sound is not late. Call once at start.
pub fn warm() {
    #[cfg(any(windows, target_os = "linux"))]
    let _ = player();
}

/// Plays without the window waiting; a new sound cuts off the last one.
pub fn play_sound(tune: Tune) {
    #[cfg(any(windows, target_os = "linux"))]
    let _ = player().send(tune);
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = tune;
}

/// A sound player Linux desktops come with: the program, the words that have it read a WAV from
/// its input, and the file its sound server keeps in the user's runtime folder while it runs
/// (none for ALSA, which needs no server).
#[cfg(any(target_os = "linux", test))]
type Player = (&'static str, &'static [&'static str], Option<&'static str>);

/// The players, newest sound system first: PipeWire's, then PulseAudio's (which PipeWire also
/// answers), then ALSA's.
#[cfg(any(target_os = "linux", test))]
const PLAYERS: [Player; 3] = [
    ("/usr/bin/pw-play", &["-"], Some("pipewire-0")),
    ("/usr/bin/paplay", &[], Some("pulse/native")),
    ("/usr/bin/aplay", &["-q"], None),
];

/// The players to try, in order: each that this computer has (`has`) and whose sound server
/// runs (`runs`, given the server's file). A player whose server does not run plays nothing,
/// even though it is there.
#[cfg(any(target_os = "linux", test))]
fn players(has: impl Fn(&str) -> bool, runs: impl Fn(&str) -> bool) -> Vec<Player> {
    PLAYERS
        .into_iter()
        .filter(|(program, _, server)| has(program) && server.is_none_or(&runs))
        .collect()
}

/// Starts the first of `players` that starts, with `start`; those that do not are dropped, so
/// the next sound goes straight to one that works.
#[cfg(any(target_os = "linux", test))]
fn start_first<T>(
    players: &mut Vec<Player>,
    mut start: impl FnMut(&Player) -> Option<T>,
) -> Option<T> {
    while let Some(player) = players.first() {
        if let Some(started) = start(player) {
            return Some(started);
        }
        players.remove(0);
    }
    None
}

/// The player's thread on Linux, started on first use, which holds every tune built. Each sound
/// is handed to the desktop's own sound player (see [`players`]); a new one stops the last. A
/// player that fails is dropped and the sound plays again on the next.
#[cfg(target_os = "linux")]
fn player() -> &'static std::sync::mpsc::Sender<Tune> {
    use std::io::Write;
    use std::process::{Child, Command, Stdio};
    use std::sync::{OnceLock, mpsc};
    static PLAYER: OnceLock<mpsc::Sender<Tune>> = OnceLock::new();
    PLAYER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Tune>();
        std::thread::spawn(move || {
            let built: Vec<(Tune, std::sync::Arc<Vec<u8>>)> = SOUNDS
                .iter()
                .map(|s| s.1)
                .chain([PROBLEM])
                .map(|t| (t, std::sync::Arc::new(wav(t))))
                .collect();
            let runtime = std::env::var_os("XDG_RUNTIME_DIR")
                .map(std::path::PathBuf::from)
                .filter(|p| p.is_absolute());
            let mut players = players(
                |p| std::path::Path::new(p).is_file(),
                |server| runtime.as_ref().is_some_and(|r| r.join(server).exists()),
            );
            let mut playing: Option<Child> = None;
            // The sound playing now, to play again on the next player if this one fails.
            let mut current: Option<Tune> = None;
            loop {
                // While a sound plays, its player is looked at a few times a second, and waited
                // for once it ends: a player never waited for stays behind as a dead process.
                let tune = if let Some(child) = playing.as_mut() {
                    match rx.recv_timeout(std::time::Duration::from_millis(250)) {
                        Ok(tune) => tune,
                        Err(mpsc::RecvTimeoutError::Timeout) => match child.try_wait() {
                            Ok(None) => continue,
                            Ok(Some(ended)) if ended.success() => {
                                playing = None;
                                continue;
                            }
                            // It could not play here, as when its sound server went away.
                            _ => {
                                playing = None;
                                players.remove(0);
                                match current {
                                    Some(tune) => tune,
                                    None => continue,
                                }
                            }
                        },
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    match rx.recv() {
                        Ok(tune) => tune,
                        Err(_) => break,
                    }
                };
                if let Some(mut last) = playing.take() {
                    let _ = last.kill();
                    let _ = last.wait();
                }
                let Some((_, bytes)) = built.iter().find(|(t, _)| *t == tune) else {
                    continue;
                };
                current = Some(tune);
                // With no player left the app stays quiet.
                playing = start_first(&mut players, |(program, words, _)| {
                    let mut child = Command::new(program)
                        .args(*words)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                        .ok()?;
                    if let Some(mut input) = child.stdin.take() {
                        let bytes = std::sync::Arc::clone(bytes);
                        // Fed on a thread of its own: the next sound may stop this one first.
                        std::thread::spawn(move || {
                            let _ = input.write_all(&bytes);
                        });
                    }
                    Some(child)
                });
            }
        });
        tx
    })
}

/// The player's thread, started on first use, which holds every tune built and the sound
/// device. The device opens on the first sound and stays open while sounds keep coming, and
/// closes after a quiet spell so an idle app holds no sound stream.
#[cfg(windows)]
fn player() -> &'static std::sync::mpsc::Sender<Tune> {
    use std::sync::{OnceLock, mpsc};
    static PLAYER: OnceLock<mpsc::Sender<Tune>> = OnceLock::new();
    PLAYER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Tune>();
        std::thread::spawn(move || {
            // Built once and kept for the life of the app, so the device may play from them.
            let built: Vec<(Tune, &'static [u8])> = SOUNDS
                .iter()
                .map(|s| s.1)
                .chain([PROBLEM])
                .map(|t| (t, &*wav(t).leak()))
                .collect();
            let mut out = Device::default();
            loop {
                let tune = if out.is_open() {
                    match rx.recv_timeout(std::time::Duration::from_secs(30)) {
                        Ok(t) => t,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            out.close();
                            continue;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    match rx.recv() {
                        Ok(t) => t,
                        Err(_) => break,
                    }
                };
                if let Some((_, bytes)) = built.iter().find(|(t, _)| *t == tune) {
                    // The samples, after the 44-byte WAV header.
                    out.play(&bytes[44..]);
                }
            }
            out.close();
        });
        tx
    })
}

/// A Windows wave-out device and the one buffer it may be playing.
#[cfg(windows)]
struct Device {
    handle: windows_sys::Win32::Media::Audio::HWAVEOUT,
    buffer: windows_sys::Win32::Media::Audio::WAVEHDR,
    prepared: bool,
}

#[cfg(windows)]
impl Default for Device {
    fn default() -> Self {
        Self {
            handle: std::ptr::null_mut(),
            buffer: Default::default(),
            prepared: false,
        }
    }
}

#[cfg(windows)]
impl Device {
    const HDR: u32 = std::mem::size_of::<windows_sys::Win32::Media::Audio::WAVEHDR>() as u32;

    fn is_open(&self) -> bool {
        !self.handle.is_null()
    }

    /// Stops what is playing and plays `samples`, which must outlive the next stop or close.
    fn play(&mut self, samples: &'static [u8]) {
        use windows_sys::Win32::Media::Audio::*;
        // SAFETY: the buffer lives in `self`, which stays put on the player's thread, and is
        // unprepared (after a reset returns it) before it is pointed at other samples.
        unsafe {
            if self.is_open() {
                self.stop();
            } else {
                let format = WAVEFORMATEX {
                    wFormatTag: WAVE_FORMAT_PCM as u16,
                    nChannels: 1,
                    nSamplesPerSec: RATE as u32,
                    nAvgBytesPerSec: RATE as u32 * 2,
                    nBlockAlign: 2,
                    wBitsPerSample: 16,
                    cbSize: 0,
                };
                if waveOutOpen(&mut self.handle, WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL) != 0 {
                    // No sound device: nothing to play on, and the next sound tries again.
                    self.handle = std::ptr::null_mut();
                    return;
                }
            }
            self.buffer = WAVEHDR {
                lpData: samples.as_ptr().cast_mut(),
                dwBufferLength: samples.len() as u32,
                ..Default::default()
            };
            if waveOutPrepareHeader(self.handle, &mut self.buffer, Self::HDR) == 0 {
                self.prepared = true;
                waveOutWrite(self.handle, &mut self.buffer, Self::HDR);
            }
        }
    }

    /// Cuts off what is playing and hands its buffer back.
    unsafe fn stop(&mut self) {
        use windows_sys::Win32::Media::Audio::*;
        unsafe {
            waveOutReset(self.handle);
            if self.prepared {
                waveOutUnprepareHeader(self.handle, &mut self.buffer, Self::HDR);
                self.prepared = false;
            }
        }
    }

    fn close(&mut self) {
        if self.is_open() {
            // SAFETY: the handle came from waveOutOpen and is closed once.
            unsafe {
                self.stop();
                windows_sys::Win32::Media::Audio::waveOutClose(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays the chime, cut off by the problem sound, on this PC's speakers.
    #[test]
    #[ignore = "needs a sound device and someone listening"]
    #[cfg(windows)]
    fn a_new_sound_cuts_off_the_last() {
        let mut out = Device::default();
        out.play(wav(SOUNDS[0].1).leak());
        assert!(out.is_open(), "no sound device");
        std::thread::sleep(std::time::Duration::from_millis(300));
        out.play(wav(PROBLEM).leak());
        std::thread::sleep(std::time::Duration::from_millis(1500));
        out.close();
        assert!(!out.is_open());
    }

    #[test]
    fn linux_plays_through_the_sound_server_that_runs() {
        let all = ["/usr/bin/aplay", "/usr/bin/paplay", "/usr/bin/pw-play"];
        let order = |has: &[&str], running: &[&str]| -> Vec<&str> {
            players(|p| has.contains(&p), |s| running.contains(&s))
                .into_iter()
                .map(|(p, ..)| p)
                .collect()
        };
        // PipeWire also answers PulseAudio's players.
        assert_eq!(
            order(&all, &["pipewire-0", "pulse/native"]),
            ["/usr/bin/pw-play", "/usr/bin/paplay", "/usr/bin/aplay"]
        );
        // pw-play installed, but PulseAudio is the server that runs: pw-play would stay silent.
        assert_eq!(
            order(&all, &["pulse/native"]),
            ["/usr/bin/paplay", "/usr/bin/aplay"]
        );
        assert_eq!(order(&all, &[]), ["/usr/bin/aplay"]);
        assert!(order(&[], &["pipewire-0"]).is_empty());
    }

    #[test]
    fn a_player_that_does_not_start_is_dropped_for_the_next() {
        let mut players = PLAYERS.to_vec();

        let started = start_first(&mut players, |(p, ..)| {
            (*p != "/usr/bin/pw-play").then_some(*p)
        });

        assert_eq!(started, Some("/usr/bin/paplay"));
        assert_eq!(players.len(), 2);
        assert_eq!(start_first(&mut players, |_| None::<()>), None);
        assert!(players.is_empty());
    }

    #[test]
    fn sounds_are_valid_wav() {
        for notes in SOUNDS.iter().map(|s| s.1).chain([PROBLEM]) {
            let w = wav(notes);
            assert_eq!(&w[..4], b"RIFF");
            assert_eq!(
                u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize,
                w.len() - 8
            );
            assert_eq!(
                u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize,
                w.len() - 44
            );
        }
    }
}
