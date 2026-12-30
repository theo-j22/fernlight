use super::*;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

const START: i64 = 600_000;

fn cue(from: i64, to: i64) -> Cue {
    Cue { from_ms: from, to_ms: to }
}

#[test]
fn subtitle_times_are_read() {
    let expected = [cue(1_500, 3_000), cue(3_661_000, 3_662_250)];
    for text in [
        "1\r\n00:00:01,500 --> 00:00:03,000\r\nHi\r\n\r\n2\r\n01:01:01,000 --> 01:01:02,250\r\nThere",
        "WEBVTT\n\n00:01.500 --> 00:03.000 align:start\nHi\n\n01:01:01.000 --> 01:01:02.250\nThere",
        "Dialogue: 0,0:00:01.50,0:00:03.00,Default,,0,0,0,,Hi\nDialogue: 0,1:01:01.00,1:01:02.25,Default,,0,0,0,,There",
    ] {
        assert_eq!(Cue::read(text.as_bytes()), expected, "{text}");
    }
}

/// Four minutes from minute ten on, with speech at uneven moments over music.
fn sound(speech: &[Cue], random: &mut StdRng) -> Vec<i16> {
    (0..SAMPLE_RATE * 240).map(|i| {
        let (at, i) = (START + (i * 1000 / SAMPLE_RATE) as i64, i as f64);
        let music = 900.0 * (i * 0.05).sin() + 500.0 * (i * 0.31).sin() + f64::from(random.random_range(-300..300));
        let next = speech.partition_point(|c| c.to_ms <= at);
        let talks = speech.get(next).is_some_and(|c| at >= c.from_ms);
        // Syllables.
        let voice = if talks { 2_500.0 * (0.55 + 0.45 * (i * 0.004).sin()) * ((i * 0.8).sin() + 0.5 * random.random::<f64>()) } else { 0.0 };
        (music + voice) as i16
    }).collect()
}

#[test]
fn late_or_early_subtitles_are_found() {
    for delay in [2_500, -17_000, 0] {
        let mut random = StdRng::seed_from_u64(5);
        let (mut speech, mut at) = (vec![], 540_000);
        while at < 900_000 {
            let length = random.random_range(900..4_500);
            speech.push(cue(at, at + length));
            at += length + random.random_range(300..7_000);
        }
        let samples = sound(&speech, &mut random);
        let shown: Vec<_> = speech.iter().map(|c| cue(c.from_ms - delay + random.random_range(-150..150), c.to_ms - delay + random.random_range(0..500))).collect();
        let found = i64::from(find_delay(&samples, START, &shown).unwrap());
        assert!((found - delay).abs() <= 250, "{found} instead of {delay}");
    }
}

#[test]
fn subtitles_of_something_else_are_not_shifted() {
    let mut random = StdRng::seed_from_u64(9);
    let [speech, other] = [(); 2].map(|()| {
        let (mut all, mut at) = (vec![], 500_000);
        while at < 920_000 {
            all.push(cue(at, at + random.random_range(700..1_400)));
            at += random.random_range(1_500..9_000);
        }
        all
    });
    assert_eq!(find_delay(&sound(&speech, &mut random), START, &other), None);
    assert_eq!(find_delay(&vec![0; SAMPLE_RATE * 20], START, &other), None);
}
