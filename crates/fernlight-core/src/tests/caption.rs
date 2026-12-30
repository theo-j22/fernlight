use super::*;

fn boxed() -> SubtitleStyle {
    SubtitleStyle { background_percent: 60, color: 0xFFD700, ..SubtitleStyle::default() }
}

#[test]
fn only_plain_text_on_a_round_background_is_drawn_here() {
    assert!(Caption::suits(&boxed(), Some("subrip")));
    assert!(!Caption::suits(&boxed(), Some("ass")));
    assert!(!Caption::suits(&boxed(), None));
    assert!(!Caption::suits(&SubtitleStyle { corner_percent: 0, ..boxed() }, Some("subrip")));
    assert!(!Caption::suits(&SubtitleStyle::default(), Some("subrip")));
}

#[test]
fn text_stands_at_the_bottom_above_the_controls_or_where_the_subtitle_says() {
    assert!(Caption::new(&boxed(), "a", 1280, false).to_measure().starts_with(r"{\an2\pos(640,686)"));
    assert!(Caption::new(&boxed(), "a", 1280, true).to_measure().starts_with(r"{\an2\pos(640,542)"));
    let top = Caption::new(&boxed(), "{\\an8\\pos(1,2)}a\nb", 1280, true).to_measure();
    assert!(top.starts_with(r"{\an8\pos(640,34)"), "{top}");
    assert!(top.ends_with(r"{}a\Nb"), "{top}");
    assert!(top.contains(r"\1c&H00D7FF&"), "{top}");
}

#[test]
fn background_is_as_high_as_its_lines_whatever_the_letters() {
    let caption = Caption::new(&boxed(), "a", 1280, false);
    let low = caption.with_background(600.0, 670.0, 684.0);
    assert_eq!(caption.with_background(600.0, 650.0, 686.0), low);
    assert!(low.starts_with(r"{\an7\pos(586.7,644.2)"), "{low}");
    assert!(low.contains(r"\1a&H66&"), "{low}");
    assert_ne!(caption.with_background(600.0, 612.0, 686.0), low); // Wrapped into two lines.

    // Text at the right edge ends where it should, measured in the middle.
    let right = Caption::new(&boxed(), r"{\an3}a", 1280, false).with_background(600.0, 670.0, 684.0);
    assert!(right.contains(r"\an3\pos(1240,686)"), "{right}");
    assert!(right.starts_with(r"{\an7\pos(1146.7,"), "{right}");
}
