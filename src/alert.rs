//! A soft synthesized chime. No audio files, nothing to load from disk.


const RATE: u32 = 44_100;

/// One bell-like "ding-dong": two notes, each a sine with a quiet overtone and an exponential tail.
fn chime(volume: f32) -> Vec<f32> {
    let notes: [(f32, f32); 2] = [(0.00, 987.77), (0.14, 1318.51)]; // B5 then E6
    let len = (RATE as f32 * 1.6) as usize;
    let mut out = vec![0.0f32; len];
    for (start, freq) in notes {
        let s0 = (start * RATE as f32) as usize;
        for i in s0..len {
            let t = (i - s0) as f32 / RATE as f32;
            let attack = (t / 0.006).min(1.0);
            let env = attack * (-t * 3.2).exp();
            let w = std::f32::consts::TAU * freq * t;
            let v = w.sin() * 0.82 + (2.0 * w).sin() * 0.12 * (-t * 6.0).exp() + (3.0 * w).sin() * 0.04;
            out[i] += v * env * volume;
        }
    }
    // gentle fade at the very end to avoid a click
    let fade = (RATE as f32 * 0.05) as usize;
    for k in 0..fade {
        out[len - 1 - k] *= k as f32 / fade as f32;
    }
    out
}

/// Play the chime `times` times, `gap` seconds apart, on a background thread.
/// Uses the OS player on an in-memory WAV: no audio library, no device kept open.
pub fn play(times: u32, gap: f32, volume: f32) {
    std::thread::spawn(move || {
        let one = chime(volume);
        let gap_samples = (gap * RATE as f32) as usize;
        let mut data = Vec::with_capacity(one.len() + gap_samples * times as usize);
        for k in 0..times {
            let base = k as usize * gap_samples;
            if data.len() < base + one.len() {
                data.resize(base + one.len(), 0.0);
            }
            for (i, s) in one.iter().enumerate() {
                data[base + i] += *s;
            }
        }
        let wav = wav16(&data);
        os_play(&wav);
    });
}

fn wav16(samples: &[f32]) -> Vec<u8> {
    let n = samples.len() as u32 * 2;
    let mut o = Vec::with_capacity(44 + n as usize);
    o.extend_from_slice(b"RIFF");
    o.extend_from_slice(&(36 + n).to_le_bytes());
    o.extend_from_slice(b"WAVEfmt ");
    o.extend_from_slice(&16u32.to_le_bytes());
    o.extend_from_slice(&1u16.to_le_bytes()); // PCM
    o.extend_from_slice(&1u16.to_le_bytes()); // mono
    o.extend_from_slice(&RATE.to_le_bytes());
    o.extend_from_slice(&(RATE * 2).to_le_bytes());
    o.extend_from_slice(&2u16.to_le_bytes());
    o.extend_from_slice(&16u16.to_le_bytes());
    o.extend_from_slice(b"data");
    o.extend_from_slice(&n.to_le_bytes());
    for s in samples {
        o.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32000.0) as i16).to_le_bytes());
    }
    o
}

#[cfg(windows)]
fn os_play(wav: &[u8]) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
    unsafe {
        PlaySoundW(wav.as_ptr() as _, std::ptr::null_mut(), SND_MEMORY | SND_SYNC | SND_NODEFAULT);
    }
}

/// NSSound straight from the in-memory WAV; kept alive until it has played out.
#[cfg(target_os = "macos")]
fn os_play(wav: &[u8]) {
    use objc2::AnyThread;
    use objc2_app_kit::NSSound;
    use objc2_foundation::NSData;
    let data = NSData::with_bytes(wav);
    let Some(sound) = NSSound::initWithData(NSSound::alloc(), &data) else { return };
    if sound.play() {
        let secs = (wav.len().saturating_sub(44)) as f32 / (RATE as f32 * 2.0);
        std::thread::sleep(std::time::Duration::from_secs_f32(secs + 0.2));
    }
    drop(sound);
}

#[cfg(not(any(windows, target_os = "macos")))]
fn os_play(_wav: &[u8]) {}
