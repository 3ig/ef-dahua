//! Decode a recording and report how fast that went: `decode_file FILE`.

use bytes::BytesMut;
use dh_media::{decode::VideoDecoder, dhav::DhavReader};

fn main() {
    let path = std::env::args().nth(1).expect("give a file");
    let mut buf = BytesMut::from(&std::fs::read(path).expect("readable file")[..]);
    let (mut reader, mut decoder) = (DhavReader::new(), None);
    let (mut frames, mut pictures, mut errors) = (0, 0, 0);
    let start = std::time::Instant::now();
    while let Some(f) = reader.read(&mut buf) {
        if let (None, Some(c)) = (&decoder, f.extensions.video_codec) {
            decoder = Some(VideoDecoder::new(c).expect("known format"));
        }
        let Some(d) = decoder.as_mut().filter(|_| f.kind.is_video()) else {
            continue;
        };
        frames += 1;
        match d.decode(&f.payload, (1280, 720), true) {
            Ok(p) => pictures += u32::from(p.is_some()),
            Err(_) => errors += 1,
        }
    }
    println!(
        "{frames} video frames, {pictures} pictures, {errors} errors, {:?}",
        start.elapsed()
    );
}
