//! Silence in the place of a camera's sound that stops.
//!
//! A camera that sends sound may stop doing so while its video goes on: the microphone is switched off in its settings, it
//! is quiet while its speaker talks, or its sound hangs. Whoever takes the video waits for the sound that belongs to it
//! then: the picture came ten seconds late, and a recording that began meanwhile failed each time ("sample rate not set").
//! So silence is put where sound is missing, in the MPEG-TS that the camera's connection hands on (relay.rs): AAC at
//! 16 kHz, 64 ms of it in each packet. As long as the camera sends its sound, nothing is touched.

use bytes::{Bytes, BytesMut};
use std::time::{Duration, Instant};

const TS: usize = 188;
/// The streams' clocks count 90,000 a second, and start again from 0 every 26½ hours.
const SECOND: i64 = 90_000;
const CLOCK: i64 = 1 << 33;
/// How long one packet of sound lasts: 1024 samples.
const PACKET: i64 = 1024 * SECOND / 16_000;
/// Sound is missing once so much video came without any. (Some cameras send it in bursts, or pause for a moment.)
const MISSING: i64 = 5 * SECOND;
/// Silence stays so far behind the video, so that sound that comes back isn't too late for its place.
const BEHIND: i64 = SECOND / 2;
/// The log says so when it is missing for longer than this.
const WORTH_SAYING: Duration = Duration::from_secs(30);

/// What ffmpeg's encoder makes of silence, for one channel and for two.
const ONE: &[u8] = &[0x01, 0x18, 0x20, 0x07];
const TWO: &[u8] = &[0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c];

#[derive(Default)]
pub struct Silence {
    /// The video's clock.
    video: Option<i64>,
    last: Option<Sound>,
    /// Since when silence takes the sound's place, and what of that the log was told.
    since: Option<Instant>,
    told: Option<Instant>,
    /// Sound that came back doesn't fit in, by its clock: since when (on the video's clock).
    misfit: Option<i64>,
    /// So much is added to the sound's clock, as it stood still while no sound came.
    shift: i64,
    /// So many of its packets were put in (their numbers go from 0 to 15, and again).
    added: u8,
}

/// The sound that was handed on last.
struct Sound {
    /// The end of it, and of the silence after it.
    end: i64,
    /// Where its clock should be now, and how much video came since.
    due: i64,
    since: i64,
    /// What it began with: how the sound is encoded.
    head: [u8; 7],
    /// The number of its last packet.
    number: u8,
}

/// What there is to say about a camera's sound.
#[derive(Debug, PartialEq)]
pub enum News {
    Stopped,
    IsBack(Duration),
}

impl Silence {
    /// Go through what the connection hands on (whole packets), and put silence where sound is missing. (`video`, `sound`:
    /// which packets are theirs, once that is known.)
    pub fn fill(&mut self, video: Option<u16>, sound: Option<u16>, mut data: BytesMut) -> Bytes {
        let (Some(video), Some(sound)) = (video, sound) else { return data.freeze() };
        let mut silence: Vec<(usize, Vec<u8>)> = Vec::new();
        for i in (0..data.len()).step_by(TS) {
            let p = &mut data[i..i + TS];
            let pid = u16::from_be_bytes([p[1] & 0x1f, p[2]]);
            if pid == video {
                if let Some((time, _)) = begins(p) {
                    let to = self.picture(time);
                    silence.push((i, self.silent(sound, to)));
                }
            } else if pid == sound {
                if let Some((time, at)) = begins(p) {
                    let to = self.sound(time);
                    if self.misfit.is_none() {
                        silence.push((i, self.silent(sound, to)));
                        if self.shift != 0 {
                            p[at..at + 5].copy_from_slice(&stamp(time + self.shift));
                        }
                        self.is_there(time + self.shift, p.get(at + p[at - 1] as usize..));
                    }
                }
                if self.misfit.is_some() {
                    // Left out: a packet of nothing.
                    p[1..3].copy_from_slice(&[0x1f, 0xff]);
                    self.added = self.added.wrapping_sub(1);
                } else {
                    p[3] = (p[3] & 0xf0) | (p[3].wrapping_add(self.added) & 0x0f);
                    if let Some(s) = &mut self.last {
                        s.number = p[3] & 0x0f;
                    }
                }
            }
        }
        if silence.iter().all(|s| s.1.is_empty()) {
            return data.freeze();
        }
        let mut out = BytesMut::with_capacity(data.len() + silence.iter().map(|s| s.1.len()).sum::<usize>());
        let mut from = 0;
        for (i, silence) in silence {
            out.extend_from_slice(&data[from..i]);
            out.extend_from_slice(&silence);
            from = i;
        }
        out.extend_from_slice(&data[from..]);
        out.freeze()
    }

    /// A picture comes. If there is no sound: silence up to where?
    fn picture(&mut self, time: i64) -> Option<i64> {
        let step = self.video.replace(time).map_or(0, |last| from_to(last, time));
        let s = self.last.as_mut()?;
        s.due += step;
        if !(0..=MISSING).contains(&step) {
            // Its clock was set anew, and the sound's with it.
            s.end += step;
            return None;
        }
        s.since += step;
        if self.since.is_none() && s.since <= MISSING {
            return None;
        }
        self.since.get_or_insert_with(Instant::now);
        Some(s.due - BEHIND)
    }

    /// Sound comes. After a pause: silence up to where? (Or it doesn't fit in.)
    fn sound(&mut self, time: i64) -> Option<i64> {
        let s = self.last.as_ref().filter(|_| self.since.is_some() || self.shift != 0)?;
        let fits = |time: i64| (-PACKET / 2..2 * MISSING).contains(&from_to(s.end, time));
        if fits(time) {
            self.shift = 0;
        } else if !fits(time + self.shift) {
            // What is still from before the pause is left out. If it goes on like that, its clock stood still meanwhile.
            let now = self.video.unwrap_or_default();
            if from_to(*self.misfit.get_or_insert(now), now) < SECOND {
                return None;
            }
            self.shift = from_to(time, s.due);
        }
        self.misfit = None;
        Some(time + self.shift)
    }

    /// Sound is handed on that begins at this time, with this.
    fn is_there(&mut self, time: i64, data: Option<&[u8]>) {
        self.since = None;
        let Some(head) = data.and_then(|d| d.first_chunk::<7>()).filter(|h| h[0] == 0xff) else { return };
        self.last = Some(Sound { end: time + PACKET, due: time, since: 0, head: *head, number: 0 });
    }

    /// Silence that follows the last sound, up to there (or a little less).
    fn silent(&mut self, pid: u16, to: Option<i64>) -> Vec<u8> {
        let mut out = Vec::new();
        let (Some(s), Some(to)) = (&mut self.last, to) else { return out };
        // (relay.rs lets no more than two channels through.)
        let sound = if s.head[3] >> 6 == 1 { ONE } else { TWO };
        while from_to(s.end, to) >= PACKET {
            s.number = (s.number + 1) & 0x0f;
            out.extend_from_slice(&packet(pid, s.number, s.end, s.head, sound));
            s.end += PACKET;
            self.added = self.added.wrapping_add(1);
        }
        out
    }

    /// Is there anything new to say about it? (Asked now and then.)
    pub fn news(&mut self) -> Option<News> {
        match (self.since, self.told) {
            (Some(t), None) if t.elapsed() >= WORTH_SAYING => {
                self.told = Some(t);
                Some(News::Stopped)
            }
            (None, Some(t)) => {
                self.told = None;
                Some(News::IsBack(t.elapsed()))
            }
            _ => None,
        }
    }
}

/// How far it is from one time on the streams' clock to another (less than 0: back).
fn from_to(a: i64, b: i64) -> i64 {
    (b - a + CLOCK / 2).rem_euclid(CLOCK) - CLOCK / 2
}

/// A picture or some sound begins in this packet: its time (when it is to be decoded), and where that is written.
fn begins(p: &[u8]) -> Option<(i64, usize)> {
    if p[1] & 0x40 == 0 || p[3] & 0x10 == 0 {
        return None;
    }
    let start = if p[3] & 0x20 != 0 { 5 + p[4] as usize } else { 4 };
    let head = p.get(start..start + 9)?;
    let at = match head[7] >> 6 {
        _ if head[..3] != [0, 0, 1] => return None,
        2 => start + 9,
        3 => start + 14,
        _ => return None,
    };
    let [a, b, c, d, e] = p.get(at..at + 5)?.try_into().ok()?;
    let [a, b, c, d, e]: [i64; 5] = [a, b, c, d, e].map(|x: u8| x as i64);
    Some((((a >> 1 & 7) << 30) | (b << 22) | ((c >> 1) << 15) | (d << 7) | (e >> 1), at))
}

/// A time, as it is written.
fn stamp(time: i64) -> [u8; 5] {
    let t = time.rem_euclid(CLOCK);
    [0x21 | ((t >> 29) as u8 & 0x0e), (t >> 22) as u8, 1 | ((t >> 14) as u8 & 0xfe), (t >> 7) as u8, 1 | (t << 1) as u8]
}

/// A packet with so much sound at this time, encoded like the sound that began with `head`.
fn packet(pid: u16, number: u8, time: i64, mut head: [u8; 7], sound: &[u8]) -> [u8; TS] {
    let n = head.len() + sound.len();
    head[3] = (head[3] & 0xfc) | (n >> 11) as u8;
    head[4] = (n >> 3) as u8;
    head[5] = (head[5] & 0x1f) | (n << 5) as u8;
    let [high, low] = pid.to_be_bytes();
    // It is at the packet's end; what is before it is filled up.
    let mut p = [0xff; TS];
    let start = TS - 14 - n;
    p[..6].copy_from_slice(&[0x47, 0x40 | high, low, 0x30 | number, start as u8 - 5, 0]);
    let mut at = start;
    for part in [&[0, 0, 1, 0xc0, 0, n as u8 + 8, 0x80, 0x80, 5][..], &stamp(time), &head, sound] {
        p[at..at + part.len()].copy_from_slice(part);
        at += part.len();
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    const VIDEO: u16 = 0x100;
    const SOUND: u16 = 0x101;

    fn ffmpeg(args: &[&str]) -> Vec<u8> {
        let o = Command::new("ffmpeg").args(["-hide_banner", "-v", "warning", "-y"]).args(args).stdin(Stdio::null()).output().unwrap();
        // (It has to be content with all of it.)
        assert!(o.status.success() && o.stderr.is_empty(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        o.stdout
    }

    /// What a camera's connection hands on: 20 seconds of it, beginning at `start` on the streams' clock.
    fn camera(channels: &str, start: &str) -> Vec<Vec<u8>> {
        let tone = format!("sine=frequency=100:sample_rate=16000,volume=4,aformat=channel_layouts={channels}");
        let video = ffmpeg(
            &[
                &["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=10", "-f", "lavfi", "-i", &tone, "-t", "20"][..],
                &["-c:v", "libx264", "-g", "10", "-bf", "0", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "64k", "-ar", "16000"],
                &["-f", "mpegts", "-mpegts_flags", "+resend_headers", "-muxdelay", "0", "-muxpreload", "0", "-output_ts_offset", start, "pipe:1"],
            ]
            .concat(),
        );
        packets(&video).map(|p| p.to_vec()).collect()
    }

    fn packets(video: &[u8]) -> impl Iterator<Item = &[u8; TS]> {
        video.as_chunks::<TS>().0.iter()
    }

    fn of(p: &[u8]) -> u16 {
        u16::from_be_bytes([p[1] & 0x1f, p[2]])
    }

    /// The sound's packets go through `change`, with their time in seconds since the first (each one, or none, comes out),
    /// and are numbered anew.
    fn changed(video: &[Vec<u8>], mut change: impl FnMut(f64, Vec<u8>) -> Vec<Vec<u8>>) -> Vec<Vec<u8>> {
        let (mut first, mut time, mut number, mut out) = (None, 0.0, 0, Vec::new());
        for p in video {
            if of(p) != SOUND {
                out.push(p.clone());
                continue;
            }
            if let Some((t, _)) = begins(p) {
                time = seconds(*first.get_or_insert(t), t);
            }
            for mut p in change(time, p.clone()) {
                p[3] = (p[3] & 0xf0) | number;
                number = (number + 1) & 0x0f;
                out.push(p);
            }
        }
        out
    }

    fn seconds(a: i64, b: i64) -> f64 {
        from_to(a, b) as f64 / SECOND as f64
    }

    /// All of it through `Silence`, `n` packets at a time.
    fn filled(video: &[Vec<u8>], n: usize) -> (Silence, Vec<Vec<u8>>) {
        let mut silence = Silence::default();
        let out: Vec<_> = video.chunks(n).map(|part| silence.fill(Some(VIDEO), Some(SOUND), part.concat()[..].into())).collect();
        (silence, packets(&out.concat()).map(|p| p.to_vec()).collect())
    }

    /// The sound has to be there without a gap and in order, and ffmpeg content with it. Returns in which seconds of the
    /// video there is any (`#`), and in which there is silence.
    fn heard(out: &[Vec<u8>], what: &str) -> String {
        let numbers: Vec<_> = out.iter().filter(|p| of(p) == SOUND).map(|p| p[3] & 0x0f).collect();
        assert!(numbers.windows(2).all(|w| (w[0] + 1) & 0x0f == w[1]), "{what}: {numbers:?}");
        let times: Vec<_> = out.iter().filter(|p| of(p) == SOUND).filter_map(|p| begins(p)).map(|b| b.0).collect();
        let odd: Vec<_> = times.windows(2).map(|w| seconds(w[0], w[1])).filter(|s| !(0.03..0.13).contains(s)).collect();
        assert!(odd.is_empty(), "{what}: {odd:?}");
        let file = std::env::temp_dir().join(format!("gaze-silence-{}-{:?}.ts", std::process::id(), std::thread::current().id()));
        std::fs::write(&file, out.concat()).unwrap();
        let pcm = ffmpeg(&["-i", file.to_str().unwrap(), "-map", "0:v", "-f", "null", "-", "-map", "0:a", "-ac", "1", "-ar", "1000", "-f", "s16le", "pipe:1"]);
        let _ = std::fs::remove_file(&file);
        let loudest = pcm.as_chunks::<2000>().0.iter().map(|s| s.as_chunks().0.iter().map(|b| i16::from_le_bytes(*b).unsigned_abs()).max().unwrap());
        loudest
            .map(|l| {
                if l > 5000 {
                    '#'
                } else if l < 20 {
                    '.'
                } else {
                    '?'
                }
            })
            .take(20)
            .collect()
    }

    #[test]
    fn sound_that_comes_is_left_alone() {
        if !crate::ffmpeg::for_tests() {
            return;
        }
        let video = camera("mono", "0");
        assert!(filled(&video, 50).1 == video);
        // Also with a short pause, without sound, and while it isn't known which packets are the sound's.
        let pause = changed(&video, |t, p| if (6.0..10.0).contains(&t) { vec![] } else { vec![p] });
        assert!(pause.len() < video.len() && filled(&pause, 50).1 == pause);
        let video = video.concat();
        assert_eq!(Silence::default().fill(Some(VIDEO), None, video[..].into()), video);
    }

    #[test]
    fn silence_takes_the_place_of_missing_sound() {
        if !crate::ffmpeg::for_tests() {
            return;
        }
        // (The second one's clock starts again from 0 in the middle.)
        for (channels, start) in [("mono", "0"), ("stereo", "95435")] {
            let video = camera(channels, start);
            for n in [1, 7, 400] {
                let what = format!("{channels}, {n} at a time");
                // What ffmpeg still had when the sound stopped comes with the first when it is back.
                let mut kept = Vec::new();
                let pause = changed(&video, |t, p| match t {
                    3.8..3.92 => {
                        kept.push(p);
                        vec![]
                    }
                    3.92..14.0 => vec![],
                    _ => kept.drain(..).chain([p]).collect(),
                });
                let (mut silence, out) = filled(&pause, n);
                assert_eq!((silence.since, silence.shift, silence.news()), (None, 0, None), "{what}: it is back");
                assert_eq!(heard(&out, &what), "####..........######", "{what}");
            }
        }
        // Two seconds of it come late, and all at once: as much of that as still fits in.
        let mut late = Vec::new();
        let pause = changed(&camera("mono", "0"), |t, p| match t {
            3.8..12.0 => vec![],
            12.0..14.0 => {
                late.push(p);
                vec![]
            }
            _ => late.drain(..).chain([p]).collect(),
        });
        let (silence, out) = filled(&pause, 7);
        assert_eq!((silence.shift, heard(&out, "late").as_str()), (0, "####.........#######"));
    }

    #[test]
    fn sound_whose_clock_stood_still_goes_where_it_belongs() {
        if !crate::ffmpeg::for_tests() {
            return;
        }
        let video = camera("mono", "0");
        let back = |t: f64, by: f64, mut p: Vec<u8>| {
            if let Some((time, at)) = begins(&p).filter(|_| t >= 12.0) {
                p[at..at + 5].copy_from_slice(&stamp(time + (by * SECOND as f64) as i64));
            }
            if (3.8..12.0).contains(&t) { vec![] } else { vec![p] }
        };
        // (Its first second is lost: it could have been left from before.)
        let (silence, out) = filled(&changed(&video, |t, p| back(t, -8.0, p)), 7);
        assert!((silence.shift - 8 * SECOND).abs() < SECOND / 5, "{}", silence.shift);
        assert_eq!(heard(&out, "stood still"), "####.........#######");
        // The camera puts it right after a while; or it had been set to another time altogether.
        let (silence, out) = filled(&changed(&video, |t, p| back(t, if t < 16.0 { -8.0 } else { 0.0 }, p)), 7);
        assert_eq!(silence.shift, 0);
        assert_eq!(heard(&out, "put right"), "####.........#######");
        let (_, out) = filled(&changed(&video, |t, p| back(t, 5000.0, p)), 7);
        assert_eq!(heard(&out, "set anew"), "####.........#######");
    }

    #[test]
    fn it_goes_on_for_days() {
        // A picture every 2 seconds for three days, and only one packet of sound (whose clock is ahead).
        let head = [0xff, 0xf1, 0x60, 0x40, 0x01, 0x7f, 0xfc];
        let picture = |s: i64| packet(VIDEO, 0, s * SECOND, head, ONE);
        let mut silence = Silence::default();
        silence.fill(Some(VIDEO), Some(SOUND), picture(0)[..].into());
        silence.fill(Some(VIDEO), Some(SOUND), packet(SOUND, 0, SECOND, head, ONE)[..].into());
        let mut end = SECOND + PACKET;
        for s in (2..3 * 86400).step_by(2) {
            let out = silence.fill(Some(VIDEO), Some(SOUND), picture(s)[..].into());
            for p in packets(&out).filter(|p| of(*p) == SOUND) {
                assert_eq!(begins(p).unwrap().0, end % CLOCK);
                end += PACKET;
            }
            let behind = (s + 1) * SECOND - end;
            assert!(s <= 5 || (BEHIND..BEHIND + PACKET).contains(&behind), "{s}: {behind}");
        }
        // The video's clock is set anew: silence goes on there, with nothing for the hours between.
        let out = silence.fill(Some(VIDEO), Some(SOUND), [picture(7), picture(8)].concat()[..].into());
        let times: Vec<_> = packets(&out).filter(|p| of(*p) == SOUND).map(|p| begins(p).unwrap().0).collect();
        assert!(times.len() < 20 && times.iter().all(|t| (7 * SECOND..9 * SECOND).contains(t)), "{times:?}");
    }
}
