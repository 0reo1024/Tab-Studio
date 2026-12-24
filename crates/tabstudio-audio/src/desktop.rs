//! The desktop's audio for Rewind's backing: a WASAPI process loopback of every process
//! except Tab Studio's own tree (Windows 10 2004+), so the score and the instrument monitor
//! the engine plays are not recorded a second time. Runs on its own thread and pushes
//! interleaved stereo f32 at the engine's rate into a ring the live stage reads
//! (live.rs). WASAPI sends nothing while nothing plays; the stage fills that with silence.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// A running capture; `stop` gives the ring back.
pub struct DesktopCapture {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<rtrb::Producer<f32>>,
}

impl DesktopCapture {
    pub fn finished(&self) -> bool {
        self.thread.is_finished()
    }

    /// Starts capturing at `rate`. On failure the ring comes back with the reason.
    pub fn start(ring: rtrb::Producer<f32>, rate: u32) -> Result<DesktopCapture, (String, rtrb::Producer<f32>)> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let flag = stop.clone();
        let thread = std::thread::Builder::new().name("tabstudio-desktop-audio".into()).spawn(move || run(ring, rate, flag, ready_tx));
        let thread = match thread {
            Ok(t) => t,
            Err(e) => return Err((e.to_string(), rtrb::RingBuffer::new(2).0)),
        };
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(DesktopCapture { stop, thread }),
            Ok(Err(e)) => match thread.join() {
                Ok(ring) => Err((e, ring)),
                Err(_) => Err((e, rtrb::RingBuffer::new(2).0)),
            },
            Err(_) => Err(("デスクトップ音声の取り込みが止まりました。".into(), thread.join().unwrap_or_else(|_| rtrb::RingBuffer::new(2).0))),
        }
    }

    pub fn stop(self) -> rtrb::Producer<f32> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().unwrap_or_else(|_| rtrb::RingBuffer::new(2).0)
    }
}

// An empty queue is normal. Only a successful read proves a failing reader recovered.
#[derive(Default)]
struct ReadFailures(u8);

impl ReadFailures {
    fn failed(&mut self) -> bool {
        self.0 += 1;
        self.0 >= 3
    }

    fn received(&mut self) {
        self.0 = 0;
    }
}

#[cfg(windows)]
fn run(mut ring: rtrb::Producer<f32>, rate: u32, stop: Arc<AtomicBool>, ready: std::sync::mpsc::Sender<Result<(), String>>) -> rtrb::Producer<f32> {
    use wasapi::{AudioClient, Direction, SampleType, StreamMode, WaveFormat};
    let _ = wasapi::initialize_mta();
    let opened = (|| {
        // include_tree false: everything but this process and its children.
        let mut client = AudioClient::new_application_loopback_client(std::process::id(), false)?;
        let format = WaveFormat::new(32, 32, SampleType::Float, rate as usize, 2, None);
        client.initialize_client(&format, Direction::Capture, StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 }, None)?;
        let event = client.set_get_eventhandle()?;
        let capture = client.get_audiocaptureclient()?;
        client.start_stream()?;
        Ok::<_, wasapi::WasapiError>((client, event, capture))
    })();
    let (client, event, capture) = match opened {
        Ok(parts) => parts,
        Err(e) => {
            let _ = ready.send(Err(format!("デスクトップ音声を取り込めません（{e}）。")));
            return ring;
        }
    };
    let _ = ready.send(Ok(()));
    let mut bytes = vec![0u8; 8 * 4800];
    let mut failures = ReadFailures::default();
    'stream: while !stop.load(Ordering::Relaxed) {
        // A timeout only means nothing is playing.
        let _ = event.wait_for_event(100);
        while !stop.load(Ordering::Relaxed) {
            let frames = match capture.get_next_packet_size() {
                Ok(Some(n)) if n > 0 => n as usize,
                Ok(_) => break,
                Err(_) if failures.failed() => break 'stream,
                Err(_) => break,
            };
            if bytes.len() < frames * 8 {
                bytes.resize(frames * 8, 0);
            }
            let read = match capture.read_from_device(&mut bytes) {
                Ok((0, _)) => break,
                Ok((n, _)) => n as usize,
                Err(_) if failures.failed() => break 'stream,
                Err(_) => break,
            };
            failures.received();
            // Whole frames only; what does not fit is dropped (the stage is not reading).
            let samples = (read * 2).min(ring.slots() / 2 * 2);
            for v in bytes[..samples * 4].chunks_exact(4) {
                let _ = ring.push(f32::from_le_bytes([v[0], v[1], v[2], v[3]]));
            }
        }
    }
    let _ = client.stop_stream();
    ring
}

#[cfg(not(windows))]
fn run(ring: rtrb::Producer<f32>, _rate: u32, _stop: Arc<AtomicBool>, ready: std::sync::mpsc::Sender<Result<(), String>>) -> rtrb::Producer<f32> {
    let _ = ready.send(Err("デスクトップ音声の録音はWindowsでのみ使えます。".into()));
    ring
}

#[cfg(test)]
mod tests {
    #[test]
    fn repeated_failures_stop_the_stream_but_success_resets_the_counter() {
        let mut failures = super::ReadFailures::default();
        assert!(!failures.failed());
        assert!(!failures.failed());
        failures.received();
        assert!(!failures.failed());
        assert!(!failures.failed());
        assert!(failures.failed());
    }
}
