//! Sound on MetalliumOS: a stream into the loudspeaker, through the audio service every program can reach (its endpoint is in slot 14).
//!
//! ```ignore
//! use std::io::Write;
//! use std::os::metallium::audio::AudioStream;
//! let mut s = AudioStream::open(44_100, 2)?;   // 44.1 kHz, two channels
//! s.write_all(&pcm_bytes)?;                    // interleaved 16-bit little-endian samples
//! s.flush()?;                                  // waits until it has all been played
//! ```
//!
//! The service mixes the streams of every program, each at its own volume, and the system volume (the user's: the volume keys and Settings) on top. A stream takes 8000 to
//! 192000 Hz, one or two channels, and is converted to the speaker's 48 kHz stereo here, so a program plays what it has. The service gives each stream its own ring (a page of
//! counters and 32 pages of sound: 0.68 s); a program that ends loses its streams.
#![unstable(feature = "metallium_ext", issue = "none")]

use crate::io;
use crate::sys::abi;
use crate::time::Duration;
use crate::vec::Vec;

/// The slot of the service's endpoint (send only), and of the control endpoint that only SystemUI and Settings hold.
const EP_SLOT: u64 = 14;
const CTL_SLOT: u64 = 16;
const MEM_MAP: u64 = 4;
const OP_KICK: u64 = 1;
const OP_OPEN: u64 = 2;
const OP_CLOSE: u64 = 3;
const OP_VOLUME: u64 = 4;
const OP_MASTER: u64 = 5;
const OP_MASTER_GET: u64 = 6;
const NOT_YOURS: u64 = 3;
/// The ring's size in frames, and where its sound starts.
const RING_FRAMES: u32 = 32 * 4096 / 4;
const DATA_OFF: usize = 4096;
// the ring's control words (u32), as the service has them
const C_WRITE: usize = 0;
const C_READ: usize = 1;
const C_STATE: usize = 2;
const C_FLUSH: usize = 3;
const C_UNDERRUNS: usize = 4;
/// The speaker's rate.
const SPEAKER_RATE: u32 = 48_000;
/// How much unplayed sound `write` keeps: it waits while more than this is held back.
const HOLD: usize = 16 * 1024;

fn call(slot: u64, w: [u64; 3]) -> (i64, [u64; 3]) {
    let r = abi::svc(abi::IPC_CALL, slot, w[0], w[1], w[2], 0);
    (r[0] as i64, [r[1], r[2], r[3]])
}

fn pause(ms: u64) {
    crate::thread::sleep(Duration::from_millis(ms));
}

/// One program's stream into the loudspeaker. It ends when it is dropped. It is a [`Write`](io::Write): the bytes are interleaved signed 16-bit little-endian samples
/// (one sample per channel to a frame), at the rate and channel count given to `open`.
#[unstable(feature = "metallium_ext", issue = "none")]
pub struct AudioStream {
    ring: usize,
    id: u64,
    rate: u32,
    channels: u16,
    /// The converter's place between the last two input frames (1/65536) and the last frame read.
    phase: u32,
    last: [i16; 2],
    first: bool,
    /// Bytes written and not yet given to the ring.
    pending: Vec<u8>,
}

#[unstable(feature = "metallium_ext", issue = "none")]
impl AudioStream {
    /// Open a stream of `channels` (1 or 2) interleaved 16-bit samples at `rate` Hz (8000 to 192000).
    pub fn open(rate: u32, channels: u16) -> io::Result<AudioStream> {
        if !(8_000..=192_000).contains(&rate) || !(1..=2).contains(&channels) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "audio: the rate must be 8000 to 192000 Hz and the channels 1 or 2"));
        }
        let (st, r) = call(EP_SLOT, [OP_OPEN, 0, 0]);
        if st < 0 {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "audio: this machine has no sound service for the program"));
        }
        match r[0] {
            0 => {}
            1 => return Err(io::Error::new(io::ErrorKind::Other, "audio: every stream of the service is taken")),
            _ => return Err(io::Error::new(io::ErrorKind::Other, "audio: the service could not make a stream")),
        }
        let at = abi::svc(MEM_MAP, r[1], 0, 1, 0, 0)[0] as i64;
        if at < 0 {
            let _ = call(EP_SLOT, [OP_CLOSE, r[2], 0]);
            return Err(io::Error::new(io::ErrorKind::Other, "audio: the stream's memory could not be mapped"));
        }
        Ok(AudioStream { ring: at as usize, id: r[2], rate, channels, phase: 0, last: [0; 2], first: true, pending: Vec::new() })
    }

    fn word(&self, i: usize) -> *mut u32 {
        (self.ring + i * 4) as *mut u32
    }

    fn get(&self, i: usize) -> u32 {
        // SAFETY: the control block of the ring mapped in `open` (the service made it one page and more), aligned; volatile because the service shares it.
        unsafe { crate::ptr::read_volatile(self.word(i)) }
    }

    fn set(&self, i: usize, v: u32) {
        // SAFETY: as `get`.
        unsafe { crate::ptr::write_volatile(self.word(i), v) }
    }

    fn put(&self, w: u32, frame: u32) {
        let at = self.ring + DATA_OFF + (w % RING_FRAMES) as usize * 4;
        // SAFETY: the index is reduced modulo the ring's frames, so it stays inside its data pages; the caller checked that the service has finished reading the slot.
        unsafe { crate::ptr::write_volatile(at as *mut u32, frame) }
    }

    /// Frames waiting to be played (at the speaker's rate).
    pub fn queued(&self) -> u32 {
        self.get(C_WRITE).wrapping_sub(self.get(C_READ))
    }

    /// How many times the speaker ran out of this stream's sound.
    pub fn underruns(&self) -> u32 {
        self.get(C_UNDERRUNS)
    }

    fn kick(&self) {
        crate::sync::atomic::fence(crate::sync::atomic::Ordering::SeqCst);
        if self.get(C_STATE) == 0 {
            let _ = call(EP_SLOT, [OP_KICK, 0, 0]);
        }
    }

    /// Queue samples without waiting (interleaved, as opened): how many *samples of the input* were taken; the ring may be full, call again with the rest.
    pub fn try_write_samples(&mut self, samples: &[i16]) -> usize {
        let ch = self.channels as usize;
        let (w0, r) = (self.get(C_WRITE), self.get(C_READ));
        let mut w = w0;
        let mut used = 0; // input frames consumed
        let frames = samples.len() / ch;
        let frame_at = |i: usize| -> [i16; 2] { if ch == 1 { [samples[i], samples[i]] } else { [samples[2 * i], samples[2 * i + 1]] } };
        if self.rate == SPEAKER_RATE {
            while used < frames && RING_FRAMES - w.wrapping_sub(r) > 0 {
                let f = frame_at(used);
                self.put(w, f[0] as u16 as u32 | (f[1] as u16 as u32) << 16);
                w = w.wrapping_add(1);
                used += 1;
            }
        } else {
            // each output frame advances the input position by rate / 48000 (16.16); between the last input frame and the next the output is the line between them
            let step = ((self.rate as u64) << 16) / SPEAKER_RATE as u64;
            if self.first && frames > 0 {
                self.last = frame_at(0);
                used = 1;
                self.first = false;
            }
            while RING_FRAMES - w.wrapping_sub(r) > 0 {
                while self.phase >= 1 << 16 {
                    if used >= frames {
                        break;
                    }
                    self.last = frame_at(used);
                    used += 1;
                    self.phase -= 1 << 16;
                }
                if self.phase >= 1 << 16 || used >= frames {
                    break;
                }
                let (a, b) = (self.last, frame_at(used));
                let t = self.phase as i64;
                let mix = |x: i16, y: i16| ((x as i64 * ((1 << 16) - t) + y as i64 * t) >> 16) as i16;
                let f = [mix(a[0], b[0]), mix(a[1], b[1])];
                self.put(w, f[0] as u16 as u32 | (f[1] as u16 as u32) << 16);
                w = w.wrapping_add(1);
                self.phase += step as u32;
            }
        }
        if w != w0 {
            crate::sync::atomic::fence(crate::sync::atomic::Ordering::SeqCst);
            self.set(C_WRITE, w);
            self.kick();
        }
        used * ch
    }

    /// Queue all of `samples`, waiting while the ring is full (it holds about 0.68 s).
    pub fn write_samples(&mut self, samples: &[i16]) {
        let mut at = 0;
        while samples.len() - at >= self.channels as usize {
            let n = self.try_write_samples(&samples[at..]);
            at += n;
            if n == 0 {
                self.kick();
                pause(10);
            }
        }
    }

    /// Give the ring what `write` has held back, until no more than `keep` bytes are left (and less than a frame at the most).
    fn feed(&mut self, keep: usize) {
        let frame = self.channels as usize * 2;
        while self.pending.len() >= frame && self.pending.len() > keep {
            let n = (self.pending.len() / frame).min(2048);
            let samples: Vec<i16> = self.pending[..n * frame].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            let took = self.try_write_samples(&samples);
            self.pending.drain(..took * 2);
            if took == 0 {
                self.kick();
                pause(10);
            }
        }
    }

    /// Wait until everything written has been played.
    pub fn drain(&mut self) {
        self.feed(0);
        while self.queued() != 0 {
            self.kick();
            pause(10);
        }
    }

    /// Throw away what has been written and not yet played (for a seek, or a stop that must be quick).
    pub fn discard(&mut self) {
        self.pending.clear();
        self.set(C_FLUSH, 1);
    }

    /// This stream's volume, 0 to 100 percent (default 100). The system volume is the user's and comes on top.
    pub fn set_volume(&self, percent: u32) {
        let _ = call(EP_SLOT, [OP_VOLUME, self.id, percent.min(100) as u64]);
    }
}

#[unstable(feature = "metallium_ext", issue = "none")]
impl io::Write for AudioStream {
    /// Takes all of `buf` (interleaved 16-bit little-endian samples; a frame split between two writes is joined); waits while about 16 KiB of earlier sound is still held back.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        self.feed(HOLD);
        Ok(buf.len())
    }

    /// Waits until all of it has been played.
    fn flush(&mut self) -> io::Result<()> {
        self.drain();
        Ok(())
    }
}

#[unstable(feature = "metallium_ext", issue = "none")]
impl Drop for AudioStream {
    fn drop(&mut self) {
        let _ = call(EP_SLOT, [OP_CLOSE, self.id, 0]);
    }
}

/// The system volume (0 to 100 percent), or why it is not known.
#[unstable(feature = "metallium_ext", issue = "none")]
pub fn master_volume() -> io::Result<u32> {
    let (st, r) = call(EP_SLOT, [OP_MASTER_GET, 0, 0]);
    if st < 0 || r[0] != 0 {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "audio: no sound service"));
    }
    Ok(r[1] as u32)
}

/// Set the system volume. Only SystemUI and Settings may: any other program gets `PermissionDenied` (the user changes it with the volume keys).
#[unstable(feature = "metallium_ext", issue = "none")]
pub fn set_master_volume(percent: u32) -> io::Result<()> {
    let (st, r) = call(CTL_SLOT, [OP_MASTER, percent.min(100) as u64, 0]);
    if st < 0 || r[0] == NOT_YOURS {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "audio: only the system's own programs change the system volume"));
    }
    if r[0] != 0 {
        return Err(io::Error::new(io::ErrorKind::Other, "audio: the volume was not changed"));
    }
    Ok(())
}
