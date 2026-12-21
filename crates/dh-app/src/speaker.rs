//! Plays the sound of one camera on the computer's default output.

use std::collections::VecDeque;
use std::sync::{mpsc, Arc, Mutex, MutexGuard, Once, PoisonError};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Collected before anything is heard, in seconds, to even out the network.
const RESERVE: f32 = 0.2;
/// More than this means that the sound has fallen behind the picture.
const MAX: f32 = 1.0;

#[derive(Default)]
struct Queue {
    samples: VecDeque<f32>,
    /// Samples for each second.
    rate: u32,
    /// Position between the first two samples.
    part: f32,
    playing: bool,
}

impl Queue {
    fn push(&mut self, samples: &[f32], rate: u32) {
        if self.rate != rate {
            *self = Self {
                rate,
                ..Self::default()
            };
        }
        self.samples.extend(samples);
        let most = (rate as f32 * MAX) as usize;
        if self.samples.len() > most {
            let keep = (rate as f32 * RESERVE) as usize;
            self.samples.drain(..self.samples.len() - keep);
        }
    }

    /// The next sample for an output of `rate`.
    fn pull(&mut self, rate: u32) -> f32 {
        if !self.playing {
            self.playing = self.rate > 0 && self.samples.len() as f32 >= self.rate as f32 * RESERVE;
        }
        let (Some(a), Some(b), true) = (self.samples.front(), self.samples.get(1), self.playing)
        else {
            self.playing = false;
            return 0.0;
        };
        let value = a + (b - a) * self.part;
        self.part += self.rate as f32 / rate as f32;
        while self.part >= 1.0 {
            self.part -= 1.0;
            self.samples.pop_front();
        }
        value
    }
}

#[derive(Default)]
pub struct Speaker {
    queue: Arc<Mutex<Queue>>,
    started: Once,
}

fn lock(queue: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    queue.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Speaker {
    pub fn play(&self, samples: &[f32], rate: u32) {
        lock(&self.queue).push(samples, rate);
        // The output is opened only when there is something to hear.
        self.started.call_once(|| {
            let queue = Arc::downgrade(&self.queue);
            std::thread::spawn(move || {
                while let Some(queue) = queue.upgrade() {
                    let (tx, failed) = mpsc::channel();
                    let output = open(queue, tx);
                    // Until the output goes away, such as unplugged headphones,
                    // or nobody can send sound any more.
                    while output.is_some() && self::alive(&failed) {}
                    drop(output);
                    std::thread::sleep(Duration::from_secs(1));
                }
            });
        });
    }

    /// Forget what has not been heard yet.
    pub fn clear(&self) {
        *lock(&self.queue) = Queue::default();
    }
}

fn alive(failed: &mpsc::Receiver<()>) -> bool {
    matches!(
        failed.recv_timeout(Duration::from_secs(5)),
        Err(mpsc::RecvTimeoutError::Timeout)
    )
}

fn open(queue: Arc<Mutex<Queue>>, failed: mpsc::Sender<()>) -> Option<cpal::Stream> {
    let device = cpal::default_host().default_output_device()?;
    let config = device.default_output_config().ok()?.config();
    let (rate, channels) = (config.sample_rate.0, usize::from(config.channels));
    let fill = move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
        let mut queue = lock(&queue);
        for frame in out.chunks_mut(channels) {
            frame.fill(queue.pull(rate));
        }
    };
    let stream = device
        .build_output_stream(
            &config,
            fill,
            move |_| {
                let _ = failed.send(());
            },
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_a_reserve_then_fits_the_rate() {
        let mut q = Queue::default();
        assert_eq!(q.pull(16_000), 0.0);
        q.push(&[0.5; 100], 1_000);
        assert_eq!(q.pull(2_000), 0.0, "too little yet");
        q.push(&[0.5; 100], 1_000);
        for _ in 0..100 {
            assert_eq!(q.pull(2_000), 0.5);
        }
        assert_eq!(
            q.samples.len(),
            150,
            "half as many samples as at the output"
        );
        // Falling behind is caught up with.
        q.push(&[0.1; 5_000], 1_000);
        assert_eq!(q.samples.len(), 200);
        // Another format starts afresh.
        q.push(&[0.1; 10], 8_000);
        assert_eq!((q.samples.len(), q.playing), (10, false));
    }
}
