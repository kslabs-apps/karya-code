use super::*;

/// Where the sound goes up through nothing, as a measure of its pitch.
fn rises(sound: &[i16]) -> usize {
    sound.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count()
}

// issue: CD-122
#[test]
fn the_chime_is_short_soft_and_without_a_click() {
    for chime in [Chime::Start, Chime::End] {
        let sound = chime.sound();
        assert!((0.12..0.16).contains(&chime.length().as_secs_f32()), "{chime:?}");
        let loudest = sound.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!(loudest > 1000 && f32::from(loudest) <= LOUDEST * 1.2 * f32::from(i16::MAX), "{loudest}");
        // It begins and ends at nothing, so no click is heard.
        assert!(sound[0].unsigned_abs() < 50 && sound.last().unwrap().unsigned_abs() < 50);
    }
    let half = |c: Chime| {
        let s = c.sound();
        let (a, b) = s.split_at(s.len() / 2);
        (rises(a), rises(b))
    };
    let (start, end) = (half(Chime::Start), half(Chime::End));
    assert!(start.0 < start.1, "it rises when it begins: {start:?}");
    assert!(end.0 > end.1, "and falls when it ends: {end:?}");
}
