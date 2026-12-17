//! Single producer and single reader for one explicitly authorized microphone.
//! A new session owns new storage. Neither handle can reopen a retired queue.
use peerglide_protocol::audio::{CHANNELS, SAMPLES};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    Arc,
};

const PAIRS: usize = SAMPLES / CHANNELS;
const CAPACITY: usize = (4 * PAIRS).next_power_of_two();

struct Queue {
    live: AtomicBool,
    read: AtomicUsize,
    written: AtomicUsize,
    stereo: [AtomicU32; CAPACITY],
}

impl Queue {
    fn retire(&self) {
        self.live.store(false, Ordering::Release);
        self.clear();
    }

    fn clear(&self) {
        for pair in &self.stereo {
            pair.store(0, Ordering::Relaxed);
        }
    }
}

pub struct Producer(Arc<Queue>);
pub struct Device(Arc<Queue>);

/// Called off the audio thread, after separate local virtual output consent.
pub fn open_after_consent() -> (Producer, Device) {
    let queue = Arc::new(Queue {
        live: AtomicBool::new(true),
        read: AtomicUsize::new(0),
        written: AtomicUsize::new(0),
        stereo: [const { AtomicU32::new(0) }; CAPACITY],
    });
    (Producer(queue.clone()), Device(queue))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Submission {
    Queued,
    Full,
    Removed,
}

impl Producer {
    pub fn submit(&mut self, pcm: &[i16; SAMPLES]) -> Submission {
        let queue = &self.0;
        if !queue.live.load(Ordering::Acquire) {
            return Submission::Removed;
        }
        let start = queue.written.load(Ordering::Relaxed);
        let used = start.wrapping_sub(queue.read.load(Ordering::Acquire));
        if used > CAPACITY - PAIRS {
            return Submission::Full;
        }
        let (pairs, _) = pcm.as_chunks::<2>();
        for (offset, pair) in pairs.iter().enumerate() {
            let bits = u32::from(pair[0] as u16) | (u32::from(pair[1] as u16) << 16);
            queue.stereo[start.wrapping_add(offset) % CAPACITY].store(bits, Ordering::Relaxed);
        }
        queue
            .written
            .store(start.wrapping_add(PAIRS), Ordering::Release);
        if !queue.live.load(Ordering::Acquire) {
            // Device removal could have cleared the queue mid-write.
            queue.clear();
            return Submission::Removed;
        }
        Submission::Queued
    }

    pub fn stop(&mut self) {
        self.0.retire();
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Device {
    /// Real-time stereo i16 callback. Partial reads retain the next sample pair.
    pub fn read(&mut self, output: &mut [i16]) {
        output.fill(0);
        let queue = &self.0;
        if !queue.live.load(Ordering::Acquire) || !output.len().is_multiple_of(CHANNELS) {
            return;
        }
        let start = queue.read.load(Ordering::Relaxed);
        let ready = queue.written.load(Ordering::Acquire).wrapping_sub(start);
        let count = ready.min(output.len() / CHANNELS);
        let (pairs, _) = output.as_chunks_mut::<2>();
        for (offset, pair) in pairs.iter_mut().take(count).enumerate() {
            let slot = &queue.stereo[start.wrapping_add(offset) % CAPACITY];
            let bits = slot.swap(0, Ordering::Relaxed);
            pair[0] = bits as i16;
            pair[1] = (bits >> 16) as i16;
        }
        queue
            .read
            .store(start.wrapping_add(count), Ordering::Release);
        if !queue.live.load(Ordering::Acquire) {
            output.fill(0);
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.0.retire();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_reads_underflow_and_full_queue_preserve_stereo() {
        let (mut writer, mut device) = open_after_consent();
        let mut samples = [0; SAMPLES];
        for (index, sample) in samples.iter_mut().enumerate() {
            *sample = index as i16 - 241;
        }
        for _ in 0..4 {
            assert_eq!(writer.submit(&samples), Submission::Queued);
        }
        assert_eq!(writer.submit(&samples), Submission::Full);
        let mut out = [1; 4 * SAMPLES + 8];
        device.read(&mut out[..6]);
        device.read(&mut out[6..]);
        assert_eq!(out[..4 * SAMPLES], samples.repeat(4));
        assert_eq!(out[4 * SAMPLES..], [0; 8]);
    }

    #[test]
    fn concurrent_callback_reads_complete_pairs_across_wraparound() {
        let (mut writer, mut device) = open_after_consent();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for i in 1..=64 {
                    let mut frame = [0; SAMPLES];
                    for pair in frame.as_chunks_mut::<2>().0 {
                        *pair = [i, -i];
                    }
                    while writer.submit(&frame) != Submission::Queued {
                        assert!(std::time::Instant::now() < end);
                        std::thread::yield_now();
                    }
                }
            });
            for i in 1..=64 {
                let mut frame = [0; SAMPLES];
                while frame[0] == 0 {
                    assert!(std::time::Instant::now() < end);
                    device.read(&mut frame);
                    std::thread::yield_now();
                }
                for pair in frame.as_chunks::<2>().0 {
                    assert_eq!(*pair, [i, -i]);
                }
            }
        });
    }

    #[test]
    fn retirement_disconnect_and_removal_cannot_reopen_old_audio() {
        let (mut old, mut reader) = open_after_consent();
        assert_eq!(old.submit(&[3; SAMPLES]), Submission::Queued);
        old.stop();
        assert_eq!(old.submit(&[4; SAMPLES]), Submission::Removed);
        let (mut new, mut current) = open_after_consent();
        assert_eq!(new.submit(&[5; SAMPLES]), Submission::Queued);
        let mut out = [7; SAMPLES];
        reader.read(&mut out);
        assert_eq!(out, [0; SAMPLES]);
        current.read(&mut out[..2]);
        assert_eq!(out[..2], [5; 2]);
        drop(new);
        current.read(&mut out);
        assert_eq!(out, [0; SAMPLES]);
        let (mut sender, device) = open_after_consent();
        drop(device);
        assert_eq!(sender.submit(&[1; SAMPLES]), Submission::Removed);
    }
}
