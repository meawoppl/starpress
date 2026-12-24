//! Video from the Pi camera, as the JPEG frames `rpicam-vid` writes.

use bytes::Bytes;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// The full sensor, binned. The exposure bias keeps the work light from washing out marks.
const COMMAND: &str = "rpicam-vid -n --mode 2028:1520:12 --width 2028 --height 1520 --ev -1.65 \
                       --framerate 10 --codec mjpeg --quality 85 -t 0 -o -";
const LARGEST: usize = 8_000_000;

#[derive(Clone)]
pub struct Frame {
    pub at: Instant,
    pub jpeg: Bytes,
}

pub type Frames = watch::Sender<Option<Arc<Frame>>>;

pub fn publish(frames: &Frames, jpeg: Vec<u8>) {
    let frame = Frame {
        at: Instant::now(),
        jpeg: jpeg.into(),
    };
    frames.send_replace(Some(Arc::new(frame)));
}

/// Takes the first complete JPEG out of the buffer.
fn next_jpeg(buffer: &mut Vec<u8>) -> Option<Vec<u8>> {
    let find = |b: &[u8], mark: [u8; 2]| b.windows(2).position(|w| w == mark);
    let start = find(buffer, [0xff, 0xd8])?;
    let end = start + find(&buffer[start..], [0xff, 0xd9])? + 2;
    let jpeg = buffer[start..end].to_vec();
    buffer.drain(..end);
    Some(jpeg)
}

pub fn run(frames: Frames) {
    loop {
        if let Err(e) = stream(&frames) {
            tracing::warn!("camera: {e}");
        }
        sleep(Duration::from_secs(2));
    }
}

fn stream(frames: &Frames) -> std::io::Result<()> {
    let mut words = COMMAND.split_whitespace();
    let mut child = Command::new(words.next().unwrap_or_default())
        .args(words)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut buffer = Vec::new();
    let mut chunk = vec![0; 1 << 16];
    if let Some(mut out) = child.stdout.take() {
        loop {
            let n = out.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..n]);
            while let Some(jpeg) = next_jpeg(&mut buffer) {
                publish(frames, jpeg);
            }
            if buffer.len() > LARGEST {
                buffer.clear();
            }
        }
    }
    let status = child.wait()?;
    Err(std::io::Error::other(format!("rpicam-vid ended, {status}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_cut_from_the_stream() {
        let mut b = vec![9, 0xff, 0xd8, 1, 2, 0xff, 0xd9, 0xff, 0xd8, 3];
        assert_eq!(next_jpeg(&mut b), Some(vec![0xff, 0xd8, 1, 2, 0xff, 0xd9]));
        assert_eq!(next_jpeg(&mut b), None);
        b.extend([0xff, 0xd9]);
        assert_eq!(next_jpeg(&mut b), Some(vec![0xff, 0xd8, 3, 0xff, 0xd9]));
        assert!(b.is_empty());
    }
}
