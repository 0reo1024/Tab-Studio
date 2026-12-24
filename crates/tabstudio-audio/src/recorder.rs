//! The always-on recorder (instrument input): keeps the last few minutes in memory, appends
//! everything to rotating WAV segments on disk (so a crash loses at most a few seconds) and
//! writes takes on request. Runs on its own thread; the audio threads only feed it rings
//! (live.rs).
//!
//! Timeline: frame k is the k-th dry (DI) frame recorded since the recorder started. The
//! dry input is mono or a stereo pair (`RecorderConfig::channels`; its ring carries
//! interleaved frames); the wet ("heard") stream is mono, stored 1:1 beside it; it trails
//! the dry one by the monitor delay (a few ms), which is left as is. The backing
//! ("伴奏": the score and/or the desktop's audio) is a stereo stream kept the same way; its
//! memory is only taken once something was recorded into it.
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// 32-bit float WAV (mono or interleaved stereo), sizes patched as it grows.
pub struct WavWriter {
    file: File,
    channels: u16,
    frames: u64,
    pub path: PathBuf,
    patched: Instant,
}

impl WavWriter {
    pub fn create(path: &Path, rate: u32, channels: u16) -> std::io::Result<WavWriter> {
        let channels = channels.max(1);
        let mut file = File::create(path)?;
        file.write_all(&header(rate, channels, 0))?;
        Ok(WavWriter { file, channels, frames: 0, path: path.to_path_buf(), patched: Instant::now() })
    }

    fn stereo_silence(&mut self, mut frames: u64) -> std::io::Result<()> {
        const SILENCE: [f32; 8192] = [0.0; 8192];
        while frames > 0 {
            let n = frames.min(4096);
            self.append(&SILENCE[..n as usize * 2])?;
            frames -= n;
        }
        Ok(())
    }

    /// `samples`: whole frames, interleaved.
    pub fn append(&mut self, samples: &[f32]) -> std::io::Result<()> {
        let mut bytes = Vec::with_capacity(samples.len() * 4);
        for v in samples {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        self.file.write_all(&bytes)?;
        self.frames += (samples.len() / self.channels as usize) as u64;
        if self.patched.elapsed() > Duration::from_secs(5) {
            self.patch()?;
        }
        Ok(())
    }

    /// Rewrites the sizes so the file is valid up to here (also done on drop).
    pub fn patch(&mut self) -> std::io::Result<()> {
        self.patched = Instant::now();
        let data = (self.frames * 4 * self.channels as u64).min(u32::MAX as u64 - 64) as u32;
        self.file.seek(SeekFrom::Start(4))?;
        self.file.write_all(&(data + 36).to_le_bytes())?;
        self.file.seek(SeekFrom::Start(40))?;
        self.file.write_all(&data.to_le_bytes())?;
        self.file.seek(SeekFrom::End(0))?;
        self.file.flush()
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }
}

impl Drop for WavWriter {
    fn drop(&mut self) {
        let _ = self.patch();
    }
}

fn header(rate: u32, channels: u16, data: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&3u16.to_le_bytes()); // IEEE float
    h[22..24].copy_from_slice(&channels.to_le_bytes());
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * 4 * channels as u32).to_le_bytes());
    h[32..34].copy_from_slice(&(4 * channels).to_le_bytes());
    h[34..36].copy_from_slice(&32u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

/// Reads a float WAV written by WavWriter (tests and recovery): the samples, interleaved.
pub fn read_wav(path: &Path) -> std::io::Result<Vec<f32>> {
    let bytes = std::fs::read(path)?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" {
        return Err(std::io::Error::other("not a WAV file"));
    }
    Ok(bytes[44..].chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect())
}

/// The local date and time for file names (YYYYMMDD-HHMMSS).
pub fn local_stamp() -> String {
    #[cfg(windows)]
    unsafe {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        return format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
    #[allow(unreachable_code)]
    stamp(SystemTime::now())
}

/// A UTC date-time as YYYYMMDD-HHMMSS.
pub fn stamp(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rest) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Civil from days (H. Hinnant).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rest / 3600, rest / 60 % 60, rest % 60)
}

/// A point on the timeline: wall clock and, if the song was playing, its position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub frame: u64,
    pub unix_ms: u64,
    /// Song seconds (at speed 1) when the score was playing.
    pub song: Option<f64>,
}

/// Left and right as one interleaved run (just `left` when there is no right).
fn interleave(left: &[f32], right: &[f32]) -> Vec<f32> {
    if right.is_empty() {
        return left.to_vec();
    }
    left.iter().zip(right).flat_map(|(l, r)| [*l, *r]).collect()
}

/// A stretch of playing between silences (frames on the timeline).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Phrase {
    pub start: u64,
    pub end: u64,
}

pub struct RecorderConfig {
    /// Segment files go to `dir/segments`, takes to `takes`.
    pub dir: PathBuf,
    pub takes: PathBuf,
    pub rate: u32,
    /// Dry channels: 1, or 2 for a stereo pair.
    pub channels: u16,
    pub history_seconds: usize,
    pub segment_seconds: u64,
    /// Total size of the segment files kept (oldest removed first).
    pub disk_cap: u64,
}

/// A take being written: its files are written by their own thread, so the history lock
/// is only held to copy samples, never for disk writes.
/// What goes to a take's writer.
struct Block {
    /// Dry left (or mono), dry right (empty when mono).
    dry: Vec<f32>,
    dry_r: Vec<f32>,
    wet: Vec<f32>,
    /// The backing, interleaved stereo (empty when none was recorded).
    back: Vec<f32>,
}

struct Take {
    tx: std::sync::mpsc::SyncSender<(Instant, Block)>,
    missing: Option<u64>,
    /// Answers (DI frames written, whether the monitor file has any sound, error).
    thread: std::thread::JoinHandle<(u64, bool, Option<String>, Duration)>,
    start: u64,
    meta: serde_like::Meta,
    dry_path: PathBuf,
    wet_path: PathBuf,
}

/// The backing file beside a take's DI file.
pub fn backing_path(dry_path: &Path) -> PathBuf {
    PathBuf::from(dry_path.to_string_lossy().replace(" DI.wav", " 伴奏.wav"))
}

impl Take {
    // On overload keep a contiguous prefix, never splice later audio over lost time.
    fn enqueue(&mut self, block: Block) -> Result<(), String> {
        let frames = block.dry.len() as u64;
        if let Some(lost) = &mut self.missing {
            *lost += frames;
        } else if self.tx.try_send((Instant::now(), block)).is_err() {
            self.missing = Some(frames);
        } else {
            return Ok(());
        }
        Err(format!("テイク書き込み停止: DI 欠落 {} フレーム", self.missing.unwrap()))
    }

    /// Ends the writer; removes a silent monitor file (monitor off / not recorded).
    fn finish(self, marks: &[Mark], rate: u32) -> Result<(PathBuf, u64), String> {
        let Take { tx, thread, start, mut meta, dry_path, wet_path, missing } = self;
        drop(tx);
        let (frames, wet_sound, error, delay) = thread.join().map_err(|_| "テイクの書き込みが止まりました。".to_string())?;
        let overload = missing.map(|n| format!("DI 欠落 {n} フレーム (最大待ち時間 {} ms)", delay.as_millis()));
        if !wet_sound {
            let _ = std::fs::remove_file(&wet_path);
        }
        // With a backing, also what a replay plays: the take (heard, else the DI) plus it.
        let mixed = write_mix(&dry_path, wet_sound.then_some(wet_path.as_path()), rate).err().map(|e| e.to_string());
        meta.finish(start, frames, marks, rate);
        let metadata = std::fs::write(dry_path.with_extension("json"), meta.json()).err();
        let failures = [error, overload, mixed.map(|e| format!("ミックス: {e}")), metadata.map(|e| format!("録音情報: {e}"))]
            .into_iter().flatten().collect::<Vec<_>>();
        if !failures.is_empty() {
            return Err(format!("テイクの保存が完了しませんでした。{} (DI 保存先: {})", failures.join(" / "), dry_path.display()));
        }
        Ok((dry_path, frames))
    }
}

/// The mixdown beside a take's DI file.
pub fn mix_path(dry_path: &Path) -> PathBuf {
    PathBuf::from(dry_path.to_string_lossy().replace(" DI.wav", " ミックス.wav"))
}

/// Channels in a WAV written by WavWriter.
fn wav_channels(bytes: &[u8]) -> usize {
    bytes.get(22..24).map_or(1, |c| u16::from_le_bytes([c[0], c[1]]).max(1) as usize)
}

/// Writes "… ミックス.wav" (stereo) when the take has a backing: the take as a replay plays
/// it (`wet`, what was heard, when it has sound; otherwise the DI, a stereo pair keeping its
/// sides) with the backing added, both at their recorded level. Nothing without a backing.
fn write_mix(dry_path: &Path, wet: Option<&Path>, rate: u32) -> std::io::Result<()> {
    let back_path = backing_path(dry_path);
    if !back_path.exists() {
        return Ok(());
    }
    // Our writer always emits a canonical 44-byte header. Use actual payload sizes
    // like read_wav, and pad a backing that stopped before the DI with silence.
    fn open(path: &Path) -> std::io::Result<(File, usize, u64)> {
        let mut f = File::open(path)?;
        let mut header = [0; 44];
        f.read_exact(&mut header)?;
        let channels = wav_channels(&header);
        let bytes = f.metadata()?.len().saturating_sub(44);
        if channels > 2 || bytes % (4 * channels as u64) != 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "WAV フレームが不正です"));
        }
        Ok((f, channels, bytes / (4 * channels as u64)))
    }
    let (mut backing, back_channels, mut remaining) = open(&back_path)?;
    if back_channels != 2 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "伴奏はステレオではありません"));
    }
    let (mut source, channels, mut frames) = open(wet.unwrap_or(dry_path))?;
    let mut writer = WavWriter::create(&mix_path(dry_path), rate, 2)?;
    const N: usize = 4096;
    let (mut take, mut back, mut out) = (vec![0; N * 8], vec![0; N * 8], vec![0.0; N * 2]);
    let sample = |data: &[u8], i: usize| f32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap());
    while frames > 0 {
        let n = frames.min(N as u64) as usize;
        let b = remaining.min(n as u64) as usize;
        source.read_exact(&mut take[..n * channels * 4])?;
        backing.read_exact(&mut back[..b * 8])?;
        for i in 0..n * 2 {
            out[i] = sample(&take, i * channels / 2) + if i < b * 2 { sample(&back, i) } else { 0.0 };
        }
        writer.append(&out[..n * 2])?;
        frames -= n as u64;
        remaining -= b as u64;
    }
    writer.patch()
}

/// A take's name from a YYYYMMDD-HHMMSS stamp: "2026-11-27 03.07.20" (no colons in a file
/// name). None when `stamp` does not start with one.
pub fn take_name(stamp: &str) -> Option<String> {
    let b = stamp.as_bytes();
    let digits = |r: std::ops::Range<usize>| b.get(r.clone()).is_some_and(|d| d.iter().all(u8::is_ascii_digit));
    if !(digits(0..8) && b.get(8) == Some(&b'-') && digits(9..15)) {
        return None;
    }
    let s = &stamp[..15];
    Some(format!("{}-{}-{} {}.{}.{}", &s[0..4], &s[4..6], &s[6..8], &s[9..11], &s[11..13], &s[13..15]))
}

/// Makes a new folder in `parent` named `stem`, or "stem (2)" and so on when that is taken;
/// returns it and the name used.
fn new_folder(parent: &Path, stem: &str) -> std::io::Result<(PathBuf, String)> {
    let mut name = stem.to_string();
    for n in 2.. {
        let folder = parent.join(&name);
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok((folder, name)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => name = format!("{stem} ({n})"),
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// File names for a take, named by when it was saved, in a folder of its own named the same.
fn take_paths(config: &RecorderConfig) -> std::io::Result<(PathBuf, PathBuf)> {
    let stamp = local_stamp();
    let (folder, base) = new_folder(&config.takes, &take_name(&stamp).unwrap_or(stamp))?;
    Ok((folder.join(format!("{base} DI.wav")), folder.join(format!("{base} モニタ.wav"))))
}

/// The files of one take, by the end of their names.
const TAKE_FILES: [&str; 5] = [" DI.wav", " DI.json", " モニタ.wav", " 伴奏.wav", " ミックス.wav"];

/// Moves takes saved loose in `takes` (before each had a folder) into folders of their own,
/// renamed by when they were saved like new ones ("20261127-030720 DI.wav" →
/// "2026-11-27 03.07.206-11-27 03.07.20 DI.wav"). Returns how many were moved.
pub fn tidy_takes(takes: &Path) -> std::io::Result<usize> {
    let mut groups: std::collections::BTreeMap<String, Vec<(PathBuf, &str)>> = Default::default();
    for entry in std::fs::read_dir(takes)?.filter_map(|e| e.ok()) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(end) = TAKE_FILES.iter().find(|end| name.ends_with(**end)) {
            groups.entry(name[..name.len() - end.len()].to_string()).or_default().push((path, end));
        }
    }
    let mut moved = 0;
    for (old, files) in groups {
        // Only whole takes (a DI file), so nothing else lying there is touched.
        if !files.iter().any(|(_, end)| *end == " DI.wav") {
            continue;
        }
        let stem = take_name(&old).unwrap_or_else(|| old.clone());
        let (folder, base) = new_folder(takes, &stem)?;
        for (path, end) in files {
            std::fs::rename(&path, folder.join(format!("{base}{end}")))?;
        }
        moved += 1;
    }
    Ok(moved)
}

fn spawn_take(config: &RecorderConfig, rate: u32, start: u64, meta: &str) -> Result<Take, String> {
    std::fs::create_dir_all(&config.takes).map_err(|e| e.to_string())?;
    let (dry_path, wet_path) = take_paths(config).map_err(|e| e.to_string())?;
    let mut dry = WavWriter::create(&dry_path, rate, config.channels).map_err(|e| e.to_string())?;
    let mut wet = WavWriter::create(&wet_path, rate, 1).map_err(|e| e.to_string())?;
    let back_path = backing_path(&dry_path);
    // 64 pump periods (~1.3 s normally); one initial snapshot can span the history.
    let (tx, rx) = std::sync::mpsc::sync_channel::<(Instant, Block)>(64);
    let thread = std::thread::Builder::new()
        .name("tabstudio-take".into())
        .spawn(move || {
            let (mut sound, mut error) = (false, None);
            // The backing file is only made once it has sound, starting with the silence
            // before it (so it lines up with the DI from the take's first frame): the
            // backing frames seen so far or, when none came yet (no backing until now, its
            // first frames go with this block's DI), the DI frames before this block.
            let (mut back, mut back_seen) = (None::<WavWriter>, 0u64);
            let mut delay = Duration::ZERO;
            for (sent, Block { dry: d, dry_r: r, wet: w, back: b }) in rx {
                delay = delay.max(sent.elapsed());
                sound |= w.iter().any(|v| v.abs() > 1e-5);
                let dry_before = dry.frames();
                let mut result = dry.append(&interleave(&d, &r)).map_err(|e| format!("DI: {e}"))
                    .and_then(|_| wet.append(&w).map_err(|e| format!("モニタ: {e}")));
                if back.is_none() && b.iter().any(|v| v.abs() > 1e-5) {
                    let before = if back_seen > 0 { back_seen } else { dry_before };
                    result = result.and_then(|_| (|| -> std::io::Result<()> {
                        let mut writer = WavWriter::create(&back_path, rate, 2)?;
                        writer.stereo_silence(before)?;
                        back = Some(writer);
                        Ok(())
                    })().map_err(|e| format!("伴奏: {e}")));
                }
                match back.as_mut() {
                    Some(writer) => result = result.and_then(|_| writer.append(&b).map_err(|e| format!("伴奏: {e}"))),
                    None => back_seen += (b.len() / 2) as u64,
                }
                if let Err(e) = result {
                    error.get_or_insert(e.to_string());
                    break;
                }
            }
            for (name, writer) in [("DI", Some(&mut dry)), ("モニタ", Some(&mut wet)), ("伴奏", back.as_mut())] {
                if let Some(Err(e)) = writer.map(WavWriter::patch) {
                    error.get_or_insert_with(|| format!("{name} WAV: {e}"));
                }
            }
            (dry.frames(), sound, error, delay)
        })
        .map_err(|e| e.to_string())?;
    Ok(Take { tx, thread, start, meta: serde_like::Meta::new(meta), dry_path, wet_path, missing: None })
}

struct History {
    rate: u32,
    dry: Vec<f32>,
    /// The right channel of a stereo pair (empty when mono).
    dry_r: Vec<f32>,
    wet: Vec<f32>,
    /// The backing, interleaved stereo (2 x capacity); empty until it first gets samples.
    back: Vec<f32>,
    desktop: Vec<f32>,
    desktop_total: u64,
    desktop_gain: f32,
    /// Dry frames recorded (the timeline end).
    total: u64,
    wet_total: u64,
    back_total: u64,
    marks: std::collections::VecDeque<Mark>,
    segment: Option<(WavWriter, WavWriter)>,
    /// The current segment's backing file (made once there is a backing).
    back_segment: Option<WavWriter>,
    segment_started: u64,
    segment_id: String,
    disk_cap: u64,
    take: Option<Take>,
    last_error: Option<String>,
}

impl History {
    fn capacity(&self) -> usize {
        self.dry.len()
    }
    fn oldest(&self) -> u64 {
        self.total.saturating_sub(self.capacity() as u64)
    }
    /// The dry level at a slot (the louder channel of a pair).
    fn dry_abs(&self, at: usize) -> f32 {
        match self.dry_r.get(at) {
            Some(r) => self.dry[at].abs().max(r.abs()),
            None => self.dry[at].abs(),
        }
    }
    /// [from, to) of the dry history: (left or mono, right or empty).
    fn dry_range(&self, from: u64, to: u64) -> (Vec<f32>, Vec<f32>) {
        let cap = self.capacity() as u64;
        let left = (from..to).map(|f| self.dry[(f % cap) as usize]).collect();
        let right = if self.dry_r.is_empty() { Vec::new() } else { (from..to).map(|f| self.dry_r[(f % cap) as usize]).collect() };
        (left, right)
    }
    fn wet_range(&self, from: u64, to: u64) -> Vec<f32> {
        let cap = self.capacity() as u64;
        (from..to).map(|f| if f < self.wet_total { self.wet[(f % cap) as usize] } else { 0.0 }).collect()
    }
    /// [from, to) of the backing, interleaved (empty when there never was one).
    fn back_range(&self, from: u64, to: u64) -> Vec<f32> {
        if self.back.is_empty() {
            return Vec::new();
        }
        let cap = self.capacity() as u64;
        (from..to)
            .flat_map(|f| {
                let at = 2 * (f % cap) as usize;
                if f < self.back_total { [self.back[at], self.back[at + 1]] } else { [0.0, 0.0] }
            })
            .collect()
    }
    /// [from, to) of the backing, interleaved (empty when there never was one).
    fn desktop_range(&self, from: u64, to: u64) -> Vec<f32> {
        if self.desktop.is_empty() {
            return Vec::new();
        }
        let cap = self.capacity() as u64;
        (from..to)
            .flat_map(|f| {
                let at = 2 * (f % cap) as usize;
                if f < self.desktop_total { [self.desktop[at], self.desktop[at + 1]] } else { [0.0, 0.0] }
            })
            .collect()
    }
}

/// A copy of part of the history.
pub struct Snapshot {
    /// Timeline frame of the first sample.
    pub origin: u64,
    pub dry: Vec<f32>,
    /// The right channel of a stereo pair (empty when mono).
    pub dry_r: Vec<f32>,
    pub wet: Vec<f32>,
    /// The backing, interleaved stereo (empty when none was recorded).
    pub back: Vec<f32>,
    pub desktop: Vec<f32>,
}

/// The recorder (control side).
pub struct Recorder {
    history: Arc<Mutex<History>>,
    config: Arc<RecorderConfig>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// How the recorder learns the song position for its marks.
pub type SongClock = Box<dyn Fn() -> Option<f64> + Send>;

impl Recorder {
    pub fn new(config: RecorderConfig) -> Recorder {
        let capacity = config.rate as usize * config.history_seconds;
        let history = History {
            rate: config.rate,
            dry: vec![0.0; capacity],
            dry_r: if config.channels >= 2 { vec![0.0; capacity] } else { Vec::new() },
            wet: vec![0.0; capacity],
            back: Vec::new(),
            desktop: Vec::new(),
            desktop_total: 0,
            desktop_gain: 1.0,
            total: 0,
            wet_total: 0,
            back_total: 0,
            marks: Default::default(),
            segment: None,
            back_segment: None,
            segment_started: 0,
            segment_id: String::new(),
            disk_cap: config.disk_cap,
            take: None,
            last_error: None,
        };
        Recorder { history: Arc::new(Mutex::new(history)), config: Arc::new(config), stop: Arc::new(AtomicBool::new(false)), thread: None }
    }

    /// Starts taking samples from a live input's rings (replacing earlier ones); `back`
    /// carries interleaved stereo frames.
    pub fn attach(&mut self, dry: rtrb::Consumer<f32>, wet: rtrb::Consumer<f32>, back: rtrb::Consumer<f32>, clock: SongClock) {
        if let Err(e) = self.try_attach(dry, wet, back, clock) {
            self.lock().last_error = Some(e);
        }
    }

    pub fn try_attach(&mut self, dry: rtrb::Consumer<f32>, wet: rtrb::Consumer<f32>, back: rtrb::Consumer<f32>, clock: SongClock) -> Result<(), String> {
        self.attach_sources(dry, wet, back, None, clock)
    }
    pub fn try_attach_sources(&mut self, dry: rtrb::Consumer<f32>, wet: rtrb::Consumer<f32>, back: rtrb::Consumer<f32>, desktop: rtrb::Consumer<f32>, clock: SongClock) -> Result<(), String> {
        self.attach_sources(dry, wet, back, Some(desktop), clock)
    }
    fn attach_sources(&mut self, mut dry: rtrb::Consumer<f32>, mut wet: rtrb::Consumer<f32>, mut back: rtrb::Consumer<f32>, mut desktop: Option<rtrb::Consumer<f32>>, clock: SongClock) -> Result<(), String> {
        self.detach();
        let stop = Arc::new(AtomicBool::new(false));
        self.stop = stop.clone();
        let (history, config) = (self.history.clone(), self.config.clone());
        self.thread = Some(std::thread::Builder::new()
            .name("tabstudio-recorder".into())
            .spawn(move || {
                let mut buffer = vec![0f32; crate::live::RECORD_RING * 2];
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(20));
                    let song = clock();
                    let mut h = history.lock().unwrap_or_else(|e| e.into_inner());
                    pump(&mut h, &config, &mut dry, &mut wet, &mut back, desktop.as_mut(), &mut buffer, song);
                }
                let mut h = history.lock().unwrap_or_else(|e| e.into_inner());
                pump(&mut h, &config, &mut dry, &mut wet, &mut back, desktop.as_mut(), &mut buffer, None);
            })
            .map_err(|e| format!("録音スレッドを開始できません: {e}"))?);
        Ok(())
    }

    /// Stops the thread (what was recorded stays in memory; the segment is closed).
    pub fn detach(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            if t.join().is_err() {
                self.lock().last_error = Some("録音スレッドが異常終了しました。".into());
            }
        }
        let mut h = self.lock();
        if h.segment.is_some() {
            close_segment(&mut h, &self.config);
        }
    }

    pub fn rate(&self) -> u32 {
        self.config.rate
    }

    pub fn channels(&self) -> u16 {
        self.config.channels
    }

    /// (oldest frame kept, end of the timeline).
    pub fn range(&self) -> (u64, u64) {
        let h = self.lock();
        (h.oldest(), h.total)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, History> {
        self.history.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn last_error(&self) -> Option<String> {
        self.lock().last_error.clone()
    }

    /// Copies [from, to) of the history (clamped to what is kept).
    pub fn snapshot(&self, from: u64, to: u64) -> Snapshot {
        let h = self.lock();
        let (from, to) = (from.max(h.oldest()), to.min(h.total));
        if to <= from {
            return Snapshot { origin: from, dry: Vec::new(), dry_r: Vec::new(), wet: Vec::new(), back: Vec::new(), desktop: Vec::new() };
        }
        let (dry, dry_r) = h.dry_range(from, to);
        Snapshot { origin: from, dry, dry_r, wet: h.wet_range(from, to), back: h.back_range(from, to), desktop: h.desktop_range(from, to) }
    }

    /// Peak per bucket over [from, to) (dry, wet), for the timeline drawing.
    pub fn overview(&self, from: u64, to: u64, buckets: usize) -> (Vec<f32>, Vec<f32>) {
        let h = self.lock();
        let buckets = buckets.clamp(1, 4000);
        let (mut dry, mut wet) = (vec![0f32; buckets], vec![0f32; buckets]);
        let (lo, hi) = (from.max(h.oldest()), to.min(h.total));
        if hi <= lo || to <= from {
            return (dry, wet);
        }
        let cap = h.capacity() as u64;
        let span = (to - from) as f64;
        // Sample at most ~200 points per bucket: the drawing needs the shape, not every peak.
        let step = (((hi - lo) / (buckets as u64 * 200)).max(1)) as usize;
        for f in (lo..hi).step_by(step) {
            let b = (((f - from) as f64 / span) * buckets as f64) as usize;
            let b = b.min(buckets - 1);
            let at = (f % cap) as usize;
            dry[b] = dry[b].max(h.dry_abs(at));
            if f < h.wet_total {
                wet[b] = wet[b].max(h.wet[at].abs());
            }
        }
        (dry, wet)
    }

    /// Playing between silences: 100 ms windows louder than `threshold_db` (RMS), joined
    /// across gaps shorter than `gap` seconds; shorter than 0.5 s dropped.
    pub fn phrases(&self, threshold_db: f32, gap: f64) -> Vec<Phrase> {
        let h = self.lock();
        let window = (h.rate / 10).max(1) as u64;
        let cap = h.capacity() as u64;
        let threshold = 10f32.powf(threshold_db / 20.0);
        let mut active: Vec<(u64, u64)> = Vec::new();
        let mut start = h.oldest() / window * window;
        start = start.max(h.oldest());
        while start + window <= h.total {
            let sum: f32 = (start..start + window).map(|f| h.dry_abs((f % cap) as usize).powi(2)).sum();
            if (sum / window as f32).sqrt() > threshold {
                match active.last_mut() {
                    Some(last) if start - last.1 <= (gap * h.rate as f64) as u64 => last.1 = start + window,
                    _ => active.push((start, start + window)),
                }
            }
            start += window;
        }
        active.into_iter().filter(|(s, e)| e - s >= h.rate as u64 / 2).map(|(start, end)| Phrase { start, end }).collect()
    }

    /// Marks within [from, to).
    pub fn marks(&self, from: u64, to: u64) -> Vec<Mark> {
        self.lock().marks.iter().filter(|m| m.frame >= from && m.frame < to).copied().collect()
    }

    /// The song position heard at `frame` (if the score was playing then).
    pub fn song_at(&self, frame: u64) -> Option<f64> {
        let h = self.lock();
        let before = h.marks.iter().rev().find(|m| m.frame <= frame)?;
        let after = h.marks.iter().find(|m| m.frame > frame);
        let song = before.song?;
        match after.and_then(|a| a.song.map(|s| (a.frame, s))) {
            Some((af, asong)) if asong >= song && af > before.frame => Some(song + (asong - song) * (frame - before.frame) as f64 / (af - before.frame) as f64),
            _ => Some(song + (frame - before.frame) as f64 / h.rate as f64),
        }
    }

    /// Starts a take with the last `back` frames; it keeps growing until `stop_take`.
    /// `meta` is stored beside it (device, amp, plugins). Returns the DI file's path.
    pub fn start_take(&self, back: u64, meta: &str) -> Result<PathBuf, String> {
        let mut h = self.lock();
        if h.take.is_some() {
            return Err("保存中のテイクがあります。".into());
        }
        let from = h.total.saturating_sub(back).max(h.oldest());
        let mut take = spawn_take(&self.config, h.rate, from, meta)?;
        // The backlog is copied here (memory only) and written by the take's thread;
        // later samples follow it in order through the same channel.
        let (dry, dry_r) = h.dry_range(from, h.total);
        // The backing only as far as it came: the rest follows through `append`.
        let back = mix_sources(h.back_range(from, h.back_total.clamp(from, h.total)), &h.desktop_range(from, h.desktop_total.clamp(from, h.total)), h.desktop_gain);
        take.enqueue(Block { dry, dry_r, wet: h.wet_range(from, h.total), back })?;
        let path = take.dry_path.clone();
        h.take = Some(take);
        Ok(path)
    }

    /// Ends the take; returns (DI path, frames).
    pub fn stop_take(&self) -> Result<Option<(PathBuf, u64)>, String> {
        self.detach_take().map(|finish| finish()).transpose()
    }

    /// Remove the current take under the lock. Run the returned job outside any host locks.
    pub fn detach_take(&self) -> Option<impl FnOnce() -> Result<(PathBuf, u64), String> + Send + 'static> {
        let (take, marks, rate) = {
            let mut h = self.lock();
            let take = h.take.take()?;
            (take, h.marks.iter().copied().collect::<Vec<Mark>>(), h.rate)
        };
        Some(move || take.finish(&marks, rate))
    }

    /// Whether a take is being written, and since which frame.
    pub fn take_start(&self) -> Option<u64> {
        self.lock().take.as_ref().map(|t| t.start)
    }

    /// Writes [from, to) as a finished take (outside the history lock); returns the DI path.
    pub fn save_range(&self, from: u64, to: u64, meta: &str) -> Result<PathBuf, String> {
        self.prepare_save(from, to, meta)?()
    }

    pub fn prepare_save(&self, from: u64, to: u64, meta: &str) -> Result<impl FnOnce() -> Result<PathBuf, String> + Send + 'static, String> {
        let Snapshot { origin, dry, dry_r, wet, back, desktop } = self.snapshot(from, to);
        let back = mix_sources(back, &desktop, self.lock().desktop_gain);
        if dry.is_empty() {
            return Err("保存する範囲に音がありません。".into());
        }
        let marks: Vec<Mark> = self.lock().marks.iter().copied().collect();
        let (config, meta) = (self.config.clone(), meta.to_owned());
        Ok(move || {
            let mut take = spawn_take(&config, config.rate, origin, &meta)?;
            take.enqueue(Block { dry, dry_r, wet, back })?;
            take.finish(&marks, config.rate).map(|(path, _)| path)
        })
    }

    /// Feeds samples directly (tests, and the probe without an engine).
    pub fn feed(&self, dry: &[f32], wet: &[f32], song: Option<f64>) {
        self.feed_stereo(dry, &[], wet, song);
    }

    /// `dry_r`: the right channel of a stereo recorder (as long as `dry`).
    pub fn feed_stereo(&self, dry: &[f32], dry_r: &[f32], wet: &[f32], song: Option<f64>) {
        self.feed_with_backing(dry, dry_r, wet, &[], song);
    }

    pub fn set_desktop_gain(&self, gain: f32) {
        self.lock().desktop_gain = if gain.is_finite() { gain.clamp(0.0, 2.0) } else { 1.0 };
    }
    pub fn feed_with_sources(&self, dry: &[f32], dry_r: &[f32], wet: &[f32], back: &[f32], desktop: &[f32], song: Option<f64>) {
        let mut h = self.lock();
        append(&mut h, &self.config, dry, dry_r, wet, back, desktop, song);
    }
    /// `back`: interleaved stereo backing frames.
    pub fn feed_with_backing(&self, dry: &[f32], dry_r: &[f32], wet: &[f32], back: &[f32], song: Option<f64>) {
        let mut h = self.lock();
        append(&mut h, &self.config, dry, dry_r, wet, back, &[], song);
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.detach();
    }
}

fn pump(h: &mut History, config: &RecorderConfig, dry: &mut rtrb::Consumer<f32>, wet: &mut rtrb::Consumer<f32>, back: &mut rtrb::Consumer<f32>, desktop: Option<&mut rtrb::Consumer<f32>>, buffer: &mut [f32], song: Option<f64>) {
    // Whole frames only (the tap pushes a stereo frame's two samples together).
    let channels = config.channels.max(1) as usize;
    let n = dry.slots().min(buffer.len()) / channels * channels;
    if let Ok(chunk) = dry.read_chunk(n) {
        let (a, b) = chunk.as_slices();
        buffer[..a.len()].copy_from_slice(a);
        buffer[a.len()..a.len() + b.len()].copy_from_slice(b);
        chunk.commit_all();
    }
    let (dry_samples, dry_r): (Vec<f32>, Vec<f32>) = if channels >= 2 {
        buffer[..n].chunks_exact(channels).map(|f| (f[0], f[1])).unzip()
    } else {
        (buffer[..n].to_vec(), Vec::new())
    };
    let wet_samples = drain(wet, buffer, 1);
    let (back_samples, desktop_samples) = match desktop {
        Some(desktop) => {
            let count = back.slots().min(desktop.slots()).min(buffer.len()) / 2 * 2;
            (drain(back, &mut buffer[..count], 2), drain(desktop, &mut buffer[..count], 2))
        }
        None => (drain(back, buffer, 2), Vec::new()),
    };
    append(h, config, &dry_samples, &dry_r, &wet_samples, &back_samples, &desktop_samples, song);
}

/// What waits in a ring, whole frames of `channels` only.
fn drain(ring: &mut rtrb::Consumer<f32>, buffer: &mut [f32], channels: usize) -> Vec<f32> {
    let n = ring.slots().min(buffer.len()) / channels * channels;
    match ring.read_chunk(n) {
        Ok(chunk) => {
            let (a, b) = chunk.as_slices();
            buffer[..a.len()].copy_from_slice(a);
            buffer[a.len()..a.len() + b.len()].copy_from_slice(b);
            chunk.commit_all();
            buffer[..n].to_vec()
        }
        Err(_) => Vec::new(),
    }
}

fn append(h: &mut History, config: &RecorderConfig, dry: &[f32], dry_r: &[f32], wet: &[f32], back: &[f32], desktop: &[f32], song: Option<f64>) {
    let cap = h.capacity() as u64;
    if cap == 0 {
        return;
    }
    let dry_start = h.total;
    if !dry.is_empty() {
        let at = h.total;
        h.marks.push_back(Mark { frame: at, unix_ms: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0), song });
        let oldest = h.oldest();
        while h.marks.front().is_some_and(|m| m.frame < oldest) {
            h.marks.pop_front();
        }
    }
    // A stereo history fed mono (tests, the probe) keeps both sides equal.
    let stereo = !h.dry_r.is_empty();
    let dry_r = if stereo && dry_r.len() == dry.len() { dry_r } else if stereo { dry } else { &[][..] };
    for (i, v) in dry.iter().enumerate() {
        let at = (h.total % cap) as usize;
        h.dry[at] = *v;
        if stereo {
            h.dry_r[at] = dry_r[i];
        }
        h.total += 1;
    }
    // Wet stays 1:1 with dry; if it fell far behind (no monitor stage), pad with silence.
    if h.total > h.wet_total + h.rate as u64 && wet.is_empty() {
        while h.wet_total + (h.rate as u64 / 10) < h.total {
            let at = (h.wet_total % cap) as usize;
            h.wet[at] = 0.0;
            h.wet_total += 1;
        }
    }
    for v in wet {
        if h.wet_total >= h.total + h.rate as u64 {
            break; // wet ahead of dry by more than a second: not from this input
        }
        let at = (h.wet_total % cap) as usize;
        h.wet[at] = *v;
        h.wet_total += 1;
    }
    // Both source rings share a clock, including their first audible block.
    let source_start = if !h.back.is_empty() { h.back_total } else if !h.desktop.is_empty() { h.desktop_total } else { dry_start };
    let back = append_back(h, back, source_start);
    let desktop = append_desktop(h, desktop, source_start);
    let back = mix_sources(back, &desktop, h.desktop_gain);
    if let Err(e) = write_disk(h, config, dry, dry_r, wet, &back) {
        h.last_error = Some(e.to_string());
        h.segment = None;
        h.back_segment = None;
    }
}

/// The backing into the history, 1:1 with dry like wet; while none comes (switched off)
/// it falls in as silence, so a backing switched on later still lines up. Returns the
/// frames added (interleaved, that silence included) for the files: nothing while there
/// never was a backing (no memory, no files). `dry_start`: where this call's dry began
/// (a first backing goes with it).
fn append_back(h: &mut History, back: &[f32], dry_start: u64) -> Vec<f32> {
    let cap = h.capacity() as u64;
    if h.back.is_empty() {
        if back.iter().all(|v| *v == 0.0) {
            h.back_total = h.total;
            return Vec::new();
        }
        h.back = vec![0.0; 2 * cap as usize];
        h.back_total = dry_start;
    }
    let start = h.back_total;
    // Still far behind dry with what came now (nothing came for a while): the gap before it
    // is silence.
    let incoming = (back.len() / 2) as u64;
    let gap = if h.total > h.back_total + incoming + h.rate as u64 { h.total - h.rate as u64 / 10 - incoming - h.back_total } else { 0 };
    for f in start..start + gap.min(cap) {
        let at = 2 * (f % cap) as usize;
        h.back[at] = 0.0;
        h.back[at + 1] = 0.0;
    }
    h.back_total += gap;
    let mut taken = 0;
    for frame in back.chunks_exact(2) {
        if h.back_total >= h.total + h.rate as u64 {
            break; // ahead of dry by more than a second: not from this input
        }
        let at = 2 * (h.back_total % cap) as usize;
        h.back[at] = frame[0];
        h.back[at + 1] = frame[1];
        h.back_total += 1;
        taken += 2;
    }
    let mut out = vec![0.0; gap as usize * 2];
    out.extend_from_slice(&back[..taken]);
    out
}

fn append_desktop(h: &mut History, back: &[f32], dry_start: u64) -> Vec<f32> {
    let cap = h.capacity() as u64;
    if h.desktop.is_empty() {
        if back.iter().all(|v| *v == 0.0) {
            h.desktop_total = h.total;
            return Vec::new();
        }
        h.desktop = vec![0.0; 2 * cap as usize];
        h.desktop_total = dry_start;
    }
    let start = h.desktop_total;
    // Still far behind dry with what came now (nothing came for a while): the gap before it
    // is silence.
    let incoming = (back.len() / 2) as u64;
    let gap = if h.total > h.desktop_total + incoming + h.rate as u64 { h.total - h.rate as u64 / 10 - incoming - h.desktop_total } else { 0 };
    for f in start..start + gap.min(cap) {
        let at = 2 * (f % cap) as usize;
        h.desktop[at] = 0.0;
        h.desktop[at + 1] = 0.0;
    }
    h.desktop_total += gap;
    let mut taken = 0;
    for frame in back.chunks_exact(2) {
        if h.desktop_total >= h.total + h.rate as u64 {
            break; // ahead of dry by more than a second: not from this input
        }
        let at = 2 * (h.desktop_total % cap) as usize;
        h.desktop[at] = frame[0];
        h.desktop[at + 1] = frame[1];
        h.desktop_total += 1;
        taken += 2;
    }
    let mut out = vec![0.0; gap as usize * 2];
    out.extend_from_slice(&back[..taken]);
    out
}

/// Combine independent sources only for an ordinary stereo WAV.
fn mix_sources(mut score: Vec<f32>, desktop: &[f32], gain: f32) -> Vec<f32> {
    if desktop.is_empty() { return score; }
    score.resize(score.len().max(desktop.len()), 0.0);
    for (out, sample) in score.iter_mut().zip(desktop) { *out += sample * gain; }
    score
}

fn write_disk(h: &mut History, config: &RecorderConfig, dry: &[f32], dry_r: &[f32], wet: &[f32], back: &[f32]) -> std::io::Result<()> {
    if dry.is_empty() && wet.is_empty() && back.is_empty() {
        return Ok(());
    }
    if let Some(take) = &mut h.take {
        if let Err(e) = take.enqueue(Block { dry: dry.to_vec(), dry_r: dry_r.to_vec(), wet: wet.to_vec(), back: back.to_vec() }) {
            h.last_error = Some(e);
        }
    }
    let rotate = h.segment.as_ref().is_some_and(|(d, _)| d.frames() >= config.segment_seconds * h.rate as u64);
    if rotate || h.segment.is_none() {
        close_segment(h, config);
        let dir = config.dir.join("segments");
        std::fs::create_dir_all(&dir)?;
        // The segment's first dry frame (this block's, already counted in `total`).
        h.segment_started = h.total - (dry.len() as u64);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().subsec_nanos();
        h.segment_id = format!("{}-{nanos:09}-{:012}", local_stamp(), h.segment_started);
        let d = WavWriter::create(&dir.join(format!("{}-dry.wav", h.segment_id)), h.rate, config.channels)?;
        let w = WavWriter::create(&dir.join(format!("{}-wet.wav", h.segment_id)), h.rate, 1)?;
        h.segment = Some((d, w));
    }
    if h.back_segment.is_none() && back.iter().any(|v| *v != 0.0) {
        let dir = config.dir.join("segments");
        let mut b = WavWriter::create(&dir.join(format!("{}-back.wav", h.segment_id)), h.rate, 2)?;
        // Lined up with the segment's first dry frame.
        let end = if !h.back.is_empty() { h.back_total } else { h.desktop_total };
        let first = end.saturating_sub((back.len() / 2) as u64);
        b.stereo_silence(first.saturating_sub(h.segment_started))?;
        h.back_segment = Some(b);
    }
    if let Some((d, w)) = &mut h.segment {
        d.append(&interleave(dry, dry_r))?;
        w.append(wet)?;
    }
    if let Some(b) = &mut h.back_segment {
        b.append(back)?;
    }
    Ok(())
}

fn close_segment(h: &mut History, config: &RecorderConfig) {
    h.segment = None;
    h.back_segment = None;
    h.segment_id.clear();
    if let Err(e) = segment_storage(&config.dir.join("segments"), h.disk_cap, None) {
        h.last_error = Some(format!("Rewind 整理: {e}"));
    }
}

// Only our own generated WAV names; no arbitrary .wav files, links, or take folders.
// Older versions lacked the subsecond field and cannot reliably pair late backing.
fn segment_id(name: &str) -> Option<&str> {
    let (id, kind) = name.rsplit_once('-')?;
    if !matches!(kind, "dry.wav" | "wet.wav" | "back.wav") { return None; }
    let parts: Vec<_> = id.split('-').collect();
    if parts.iter().any(|s| !s.bytes().all(|b| b.is_ascii_digit())) { return None; }
    match parts.as_slice() {
        [day, time, frame] if day.len() == 8 && time.len() == 6 && frame.len() == 12 => Some(id),
        [day, time, ns, frame] if day.len() == 8 && time.len() == 6 && ns.len() == 9 && frame.len() == 12 => Some(id),
        _ => None,
    }
}

fn segment_storage(dir: &Path, cap: u64, active: Option<&str>) -> std::io::Result<u64> {
    if let Ok(meta) = std::fs::symlink_metadata(dir) {
        if !meta.is_dir() || meta.is_symlink() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Rewind フォルダが不正です"));
        }
    }
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        other => other?,
    };
    let mut groups = std::collections::BTreeMap::<String, Vec<(PathBuf, u64)>>::new();
    let mut total = 0;
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_file() { continue; }
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(segment_id) else { continue };
        // On Windows directory enumeration can report the pre-write length while
        // the file is open. Query the handle for the current segment instead.
        let len = if active == Some(id) {
            File::open(entry.path())?.metadata()?.len()
        } else {
            entry.metadata()?.len()
        };
        total += len;
        if active != Some(id) {
            groups.entry(id.into()).or_default().push((entry.path(), len));
        }
    }
    for files in groups.into_values() {
        if total <= cap { break; }
        for (path, size) in files {
            std::fs::remove_file(path)?;
            total -= size;
        }
    }
    Ok(total)
}

impl Recorder {
    /// Apply changes at the next segment boundary, without restarting the input.
    pub fn set_disk_cap(&self, bytes: u64) {
        self.lock().disk_cap = bytes;
    }

    /// Total remaining segment bytes. Explicit cleanup never touches an open group.
    pub fn rewind_storage(&self, clear_closed: bool) -> std::io::Result<u64> {
        let h = self.lock();
        segment_storage(&self.config.dir.join("segments"), if clear_closed { 0 } else { u64::MAX }, Some(&h.segment_id))
    }

    /// Caller holds the live lock and has no recorder attached to this directory.
    pub fn offline_rewind_storage(dir: &Path, clear_closed: bool) -> std::io::Result<u64> {
        segment_storage(&dir.join("segments"), if clear_closed { 0 } else { u64::MAX }, None)
    }
}

/// The JSON beside a take, without a serde dependency.
mod serde_like {
    use super::Mark;
    pub struct Meta {
        extra: String,
        body: String,
    }
    impl Meta {
        pub fn new(extra: &str) -> Meta {
            Meta { extra: extra.to_string(), body: String::new() }
        }
        pub fn finish(&mut self, start: u64, frames: u64, marks: &[Mark], rate: u32) {
            let created = marks.iter().find(|m| m.frame >= start).map_or(0, |m| m.unix_ms);
            let songs: Vec<String> = marks
                .iter()
                .filter(|m| m.frame >= start && m.frame < start + frames)
                .filter_map(|m| m.song.map(|s| format!("[{:.3},{:.3}]", (m.frame - start) as f64 / rate as f64, s)))
                .collect();
            self.body = format!("\"recordedAt\":{created},\"sampleRate\":{rate},\"seconds\":{:.3},\"songPositions\":[{}]", frames as f64 / rate as f64, songs.join(","));
        }
        pub fn json(&self) -> String {
            let extra = self.extra.trim();
            let extra = if extra.starts_with('{') && extra.ends_with('}') && extra.len() > 2 { format!("{},", &extra[1..extra.len() - 1]) } else { String::new() };
            format!("{{{extra}{}}}", self.body)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tabstudio-recorder-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn recorder(dir: &Path, seconds: usize) -> Recorder {
        recorder_with(dir, seconds, 1)
    }

    fn recorder_with(dir: &Path, seconds: usize, channels: u16) -> Recorder {
        Recorder::new(RecorderConfig { dir: dir.to_path_buf(), takes: dir.join("takes"), rate: 100, channels, history_seconds: seconds, segment_seconds: 3, disk_cap: 1 << 30 })
    }

    #[test]
    fn history_keeps_only_the_last_minutes_and_snapshots_wrap() {
        let dir = temp("wrap");
        let r = recorder(&dir, 10); // 1000 frames
        let data: Vec<f32> = (0..2500).map(|i| i as f32).collect();
        for chunk in data.chunks(100) {
            r.feed(chunk, chunk, None);
        }
        assert_eq!(r.range(), (1500, 2500));
        let Snapshot { origin, dry, dry_r, wet, .. } = r.snapshot(0, 3000);
        assert!(dry_r.is_empty());
        assert_eq!(origin, 1500);
        assert_eq!(dry.len(), 1000);
        assert_eq!(dry[0], 1500.0);
        assert_eq!(dry[999], 2499.0);
        assert_eq!(wet, dry);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn segments_rotate_on_disk_and_are_readable_mid_write() {
        let dir = temp("segments");
        let r = recorder(&dir, 10);
        let data: Vec<f32> = (0..750).map(|i| i as f32 / 1000.0).collect();
        for chunk in data.chunks(50) {
            r.feed(chunk, &[], None);
        }
        drop(r);
        let mut files: Vec<_> = std::fs::read_dir(dir.join("segments")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.to_string_lossy().ends_with("-dry.wav")).collect();
        files.sort();
        // 300 frames per segment: 300 + 300 + 150.
        assert_eq!(files.len(), 3);
        let all: Vec<f32> = files.iter().flat_map(|f| read_wav(f).unwrap()).collect();
        assert_eq!(all, data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_disk_cap_removes_the_oldest_segments() {
        let dir = temp("prune");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..6 {
            std::fs::write(dir.join(format!("2026101{i}-123456-000000000000-dry.wav")), vec![0u8; 1000]).unwrap();
        }
        segment_storage(&dir, 2500, None).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, vec!["20261014-123456-000000000000-dry.wav", "20261015-123456-000000000000-dry.wav"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closed_groups_are_pruned_at_shutdown_and_active_group_survives_explicit_cleanup() {
        let dir = temp("group-cap");
        let mut r = recorder(&dir, 10);
        r.set_disk_cap(2000);
        r.feed(&[0.1; 300], &[], None);
        let saved = r.save_range(0, 10, "").unwrap();
        r.feed(&[0.2; 100], &[], None);
        r.feed_with_backing(&[0.3; 100], &[], &[], &[0.4; 200], None);
        let segments = dir.join("segments");
        let other = segments.join("untouched.wav");
        std::fs::write(&other, b"other").unwrap();
        let id = r.lock().segment_id.clone();
        let usage = r.rewind_storage(false).unwrap();
        let kept = r.rewind_storage(true).unwrap();
        assert!(usage > kept && kept > 2000, "usage={usage} kept={kept}");
        for kind in ["dry", "wet", "back"] {
            assert!(segments.join(format!("{id}-{kind}.wav")).is_file());
        }
        r.detach();
        assert_eq!(r.rewind_storage(false).unwrap(), 0);
        assert!(saved.exists() && other.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn full_queue_stops_at_contiguous_prefix_and_reports_loss() {
        let dir = temp("full-queue");
        let r = recorder(&dir, 10);
        let mut t = spawn_take(&r.config, 100, 0, "").unwrap();
        let (tx, _rx) = std::sync::mpsc::sync_channel(1);
        t.tx = tx;
        let block = || Block { dry: vec![0.2; 5], dry_r: vec![], wet: vec![], back: vec![] };
        t.enqueue(block()).unwrap();
        assert!(t.enqueue(block()).is_err());
        assert!(t.enqueue(block()).is_err());
        assert!(t.finish(&[], 100).unwrap_err().contains("欠落 10 フレーム"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn streamed_mix_crosses_block_boundary_and_pads_short_backing() {
        let dir = temp("mix-block");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test DI.wav");
        WavWriter::create(&path, 48000, 1).unwrap().append(&vec![0.25; 8200]).unwrap();
        WavWriter::create(&backing_path(&path), 48000, 2).unwrap().append(&vec![0.5; 8194]).unwrap();
        write_mix(&path, None, 48000).unwrap();
        let mix = read_wav(&mix_path(&path)).unwrap();
        assert_eq!(mix.len(), 16400);
        assert!(mix[..8194].iter().all(|&x| x == 0.75));
        assert!(mix[8194..].iter().all(|&x| x == 0.25));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_mix_keeps_di_and_reports_destination() {
        let dir = temp("blocked-mix");
        let r = recorder(&dir, 10);
        let path = r.start_take(0, "{}").unwrap();
        std::fs::create_dir(mix_path(&path)).unwrap();
        r.feed_with_backing(&[0.1; 100], &[], &[], &[0.5; 200], None);
        let error = r.stop_take().unwrap_err();
        assert!(error.contains("ミックス") && error.contains(&path.display().to_string()));
        assert_eq!(read_wav(&path).unwrap().len(), 100);
        assert!(path.with_extension("json").exists());
        drop(r);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_distinguishes_missing_take_from_failed_metadata() {
        let dir = temp("blocked-meta");
        let r = recorder(&dir, 10);
        assert!(r.stop_take().unwrap().is_none());
        r.feed(&[0.1; 100], &[0.0; 100], None);
        let path = r.start_take(100, "{}").unwrap();
        std::fs::create_dir(path.with_extension("json")).unwrap();
        let error = r.stop_take().unwrap_err();
        assert!(error.contains("録音情報") && error.contains(&path.display().to_string()));
        assert_eq!(read_wav(&path).unwrap().len(), 100);
        assert!(r.stop_take().unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_take_starts_in_the_past_and_keeps_growing_until_stopped() {
        let dir = temp("take");
        let r = recorder(&dir, 10);
        r.feed(&vec![0.1; 500], &vec![0.2; 500], Some(4.0));
        let path = r.start_take(200, "{\"device\":\"x\"}").unwrap();
        r.feed(&vec![0.3; 100], &vec![0.4; 100], Some(9.0));
        let (done, frames) = r.stop_take().unwrap().unwrap();
        assert_eq!(done, path);
        assert_eq!(frames, 300);
        let dry = read_wav(&path).unwrap();
        assert_eq!(dry.len(), 300);
        assert_eq!(dry[0], 0.1);
        assert_eq!(dry[299], 0.3);
        let wet = read_wav(&PathBuf::from(path.to_string_lossy().replace(" DI.wav", " モニタ.wav"))).unwrap();
        assert_eq!(wet[299], 0.4);
        let json = std::fs::read_to_string(path.with_extension("json")).unwrap();
        assert!(json.starts_with("{\"device\":\"x\",\"recordedAt\":"), "{json}");
        assert!(json.contains("\"songPositions\":[[2.000,9.000]]"), "{json}");
        // After stopping, new samples do not reach the take.
        r.feed(&vec![0.5; 100], &[], None);
        assert_eq!(read_wav(&path).unwrap().len(), 300);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phrases_split_playing_at_silences_and_song_positions_interpolate() {
        let dir = temp("phrases");
        let r = recorder(&dir, 60);
        let tone = |n: usize| (0..n).map(|i| if i % 2 == 0 { 0.3 } else { -0.3 }).collect::<Vec<f32>>();
        r.feed(&vec![0.0; 100], &[], None); // 1 s silence
        r.feed(&tone(200), &[], Some(10.0)); // 2 s playing (song 10 s..)
        r.feed(&vec![0.0; 50], &[], Some(12.0)); // 0.5 s gap: joined
        r.feed(&tone(100), &[], Some(12.5));
        r.feed(&vec![0.0; 300], &[], None); // 3 s silence: split
        r.feed(&tone(80), &[], None);
        let phrases = r.phrases(-40.0, 1.0);
        assert_eq!(phrases, vec![Phrase { start: 100, end: 450 }, Phrase { start: 750, end: 830 }]);
        assert_eq!(r.song_at(200), Some(11.0));
        assert_eq!(r.song_at(50), None);
        let (dry, _) = r.overview(0, 830, 83);
        assert_eq!(dry[0], 0.0);
        assert!((dry[20] - 0.3).abs() < 1e-6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_take_gets_a_folder_of_its_own_named_like_its_files() {
        let dir = temp("folders");
        let r = recorder_with(&dir, 10, 1);
        r.feed(&vec![0.2; 500], &[], None);
        let a = r.save_range(100, 200, "").unwrap();
        let b = r.save_range(100, 200, "").unwrap();
        drop(r);
        for path in [&a, &b] {
            let folder = path.parent().unwrap();
            assert_eq!(folder.parent().unwrap(), dir.join("takes"));
            let name = folder.file_name().unwrap().to_string_lossy().into_owned();
            assert_eq!(path.file_name().unwrap().to_string_lossy(), format!("{name} DI.wav"));
            assert!(path.with_extension("json").exists());
        }
        // Named by when it was saved; within the same second the second gets " (2)".
        let name = a.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(take_name(&local_stamp()).map(|n| n.len()), Some(name.len()));
        assert!(name.as_bytes()[4] == b'-' && name.as_bytes()[10] == b' ' && &name[13..14] == ".", "{name}");
        assert_eq!(b.parent().unwrap().file_name().unwrap().to_string_lossy(), format!("{name} (2)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loose_takes_from_before_move_into_folders_named_by_their_time() {
        assert_eq!(take_name("20261127-030720").as_deref(), Some("2026-11-27 03.07.20"));
        assert_eq!(take_name("20261127-030720 Amp").as_deref(), Some("2026-11-27 03.07.20"));
        assert_eq!(take_name("練習"), None);
        let dir = temp("tidy");
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["20261127-030720 DI.wav", "20261127-030720 DI.json", "20261127-030720 伴奏.wav", "20261127-030720 ミックス.wav", "古い DI.wav", "メモ.txt", "20261127-040000 伴奏.wav"] {
            std::fs::write(dir.join(f), f).unwrap();
        }
        assert_eq!(tidy_takes(&dir).unwrap(), 2);
        let folder = dir.join("2026-11-27 03.07.20");
        let mut inside: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        inside.sort();
        assert_eq!(inside, ["2026-11-27 03.07.20 DI.json", "2026-11-27 03.07.20 DI.wav", "2026-11-27 03.07.20 ミックス.wav", "2026-11-27 03.07.20 伴奏.wav"]);
        assert_eq!(std::fs::read_to_string(folder.join("2026-11-27 03.07.20 伴奏.wav")).unwrap(), "20261127-030720 伴奏.wav");
        assert!(dir.join("古い").join("古い DI.wav").exists(), "a name without a time keeps its name");
        // What is not a whole take stays where it was; a second pass changes nothing.
        assert!(dir.join("メモ.txt").exists() && dir.join("20261127-040000 伴奏.wav").exists());
        assert_eq!(tidy_takes(&dir).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stereo_pair_keeps_its_sides_through_history_segments_and_takes() {
        let dir = temp("stereo");
        let r = recorder_with(&dir, 10, 2); // 1000 frames per side
        let left: Vec<f32> = (0..1250).map(|i| i as f32 / 10000.0).collect();
        let right: Vec<f32> = left.iter().map(|v| -v).collect();
        for (l, rr) in left.chunks(50).zip(right.chunks(50)) {
            r.feed_stereo(l, rr, &[], None);
        }
        // The history wrapped: both sides keep the same last 1000 frames.
        let Snapshot { origin, dry, dry_r, .. } = r.snapshot(0, 2000);
        assert_eq!((origin, dry.len(), dry_r.len()), (250, 1000, 1000));
        assert_eq!((dry[0], dry_r[999]), (left[250], right[1249]));
        // Louder of the two sides on the timeline.
        let (overview, _) = r.overview(1000, 1250, 1);
        assert_eq!(overview[0], left[1249]);
        let path = r.save_range(1100, 1200, "").unwrap();
        drop(r);
        // A stereo float WAV: 2 channels, 8-byte frames, 800 bytes/s at 100 Hz.
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(u16::from_le_bytes([bytes[22], bytes[23]]), 2);
        assert_eq!(u32::from_le_bytes(bytes[28..32].try_into().unwrap()), 800);
        assert_eq!(u16::from_le_bytes([bytes[32], bytes[33]]), 8);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 100 * 8);
        let take = read_wav(&path).unwrap();
        assert_eq!(take.len(), 200);
        assert_eq!((take[0], take[1], take[199]), (left[1100], right[1100], right[1199]));
        // Segments rotate every 300 frames and hold interleaved frames, sizes in frames.
        let mut files: Vec<_> = std::fs::read_dir(dir.join("segments")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.to_string_lossy().ends_with("-dry.wav")).collect();
        files.sort();
        assert_eq!(files.len(), 5); // 300 * 4 + 50
        let all: Vec<f32> = files.iter().flat_map(|f| read_wav(f).unwrap()).collect();
        let expected: Vec<f32> = left.iter().zip(&right).flat_map(|(l, r)| [*l, *r]).collect();
        assert_eq!(all, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_backing_switched_on_later_lines_up_with_the_di_in_history_takes_and_segments() {
        let dir = temp("backing");
        let r = recorder(&dir, 10); // 1000 frames, 100 Hz
        // No backing yet: no memory, no file.
        r.feed(&vec![0.1; 200], &[], None);
        assert!(r.snapshot(0, 200).back.is_empty());
        let path = r.start_take(100, "").unwrap();
        r.feed(&vec![0.1; 200], &[], None);
        // Switched on: frames 400.. carry the backing (left 0.5, right -0.5).
        let back: Vec<f32> = (0..100).flat_map(|_| [0.5, -0.5]).collect();
        r.feed_with_backing(&vec![0.1; 100], &[], &[], &back, None);
        // Off again for two seconds: silence keeps it lined up.
        r.feed(&vec![0.1; 200], &[], None);
        r.feed(&vec![0.1; 100], &[], None);
        let Snapshot { back: kept, .. } = r.snapshot(300, 500);
        assert_eq!(kept.len(), 400);
        assert_eq!((kept[2 * 99], kept[2 * 100], kept[2 * 100 + 1]), (0.0, 0.5, -0.5));
        let (_, frames) = r.stop_take().unwrap().unwrap();
        let take = read_wav(&backing_path(&path)).unwrap();
        // The take began at frame 100: the backing starts 300 frames in.
        assert_eq!((take[2 * 299], take[2 * 300], take[2 * 300 + 1]), (0.0, 0.5, -0.5));
        assert!(take.len() / 2 <= frames as usize && take.len() / 2 >= frames as usize - 100, "{} {frames}", take.len() / 2);
        // The mix: the heard take (none here: the DI) plus the backing, as a replay plays it.
        let mix = read_wav(&mix_path(&path)).unwrap();
        assert_eq!(mix.len() / 2, frames as usize);
        assert!((mix[2 * 300] - 0.6).abs() < 1e-6 && (mix[2 * 300 + 1] + 0.4).abs() < 1e-6, "{:?}", &mix[600..602]);
        assert!((mix[0] - 0.1).abs() < 1e-6);
        // A take without any backing has no backing or mix file.
        let quiet = r.save_range(0, 300, "").unwrap();
        assert!(!backing_path(&quiet).exists() && !mix_path(&quiet).exists());
        drop(r);
        let mut files: Vec<_> = std::fs::read_dir(dir.join("segments")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.to_string_lossy().ends_with("-back.wav")).collect();
        files.sort();
        // The first backing file lines up with its segment's first dry frame (in its name).
        let name = files[0].file_name().unwrap().to_string_lossy().into_owned();
        let started: usize = name.rsplit('-').nth(1).unwrap().parse().unwrap();
        let first = read_wav(&files[0]).unwrap();
        let at = 400 - started;
        assert_eq!((first[2 * at], first[2 * at + 1]), (0.5, -0.5));
        assert!(at == 0 || first[2 * at - 2] == 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_mix_uses_what_was_heard_when_there_is_any() {
        let dir = temp("mix");
        let r = recorder(&dir, 10);
        let back: Vec<f32> = (0..200).flat_map(|_| [0.25, 0.5]).collect();
        r.feed_with_backing(&vec![0.1; 200], &[], &vec![0.3; 200], &back, None);
        let path = r.save_range(0, 200, "").unwrap();
        let mix = read_wav(&mix_path(&path)).unwrap();
        assert_eq!(mix.len(), 400);
        assert!((mix[10] - 0.55).abs() < 1e-6 && (mix[11] - 0.8).abs() < 1e-6, "{:?}", &mix[10..12]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stamps_are_utc_dates() {
        assert_eq!(stamp(UNIX_EPOCH + Duration::from_secs(1_760_486_400 + 3661)), "20251015-010101");
    }
}
