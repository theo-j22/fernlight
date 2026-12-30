use super::*;

const WIDE: f64 = 16.0 / 9.0;
const SCREEN: Rect = Rect::new(0, 0, 1920, 1040);

#[test]
fn windows_come_back_onto_a_screen_that_is_there() {
    let place = |x, y, width, height| WindowPlace { x, y, width, height, maximized: true };
    let away = place(3000, -50, 1600, 1000);
    assert_eq!(away.within(SCREEN), place(320, 0, 1600, 1000));
    assert_eq!(away.within(Rect::new(0, 0, 1280, 700)), place(0, 0, 1280, 700));
}

#[test]
fn dragging_keeps_the_shape_and_the_opposite_side() {
    for (side, rect, expected) in [
        (2, Rect::new(0, 0, 1616, 500), Rect::new(0, 0, 1616, 909)), // Right: the top left corner stays.
        (6, Rect::new(0, 0, 900, 819), Rect::new(0, 0, 1456, 819)), // Bottom
        (4, Rect::new(0, 18, 1616, 918), Rect::new(0, 9, 1616, 918)), // Top left: the bottom right corner stays.
    ] {
        assert_eq!(shape::drag(rect, side, WIDE, (16, 9), 320, SCREEN), expected);
    }
    assert_eq!(shape::drag(Rect::new(0, 0, 100, 50), 8, WIDE, (0, 0), 320, SCREEN), Rect::new(0, 0, 320, 180));
    // An upright video stops at the height of the screen.
    assert_eq!(shape::drag(Rect::new(0, 0, 900, 700), 2, 9.0 / 16.0, (0, 0), 360, SCREEN), Rect::new(0, 0, 585, 1040));
}

#[test]
fn a_new_shape_stays_on_the_screen_and_around_the_middle() {
    assert_eq!(shape::around(Rect::new(100, 100, 500, 400), SCREEN, WIDE, (0, 0), 800).width(), 800);
    assert_eq!(shape::around(Rect::new(400, 55, 1520, 685), SCREEN, 1120.0 / 480.0, (0, 0), 0), Rect::new(400, 130, 1520, 610));
    let tall = shape::around(Rect::new(100, 100, 1700, 1000), SCREEN, 9.0 / 16.0, (0, 0), 0);
    assert_eq!((tall.width(), tall.height(), tall.top), (585, 1040, 0));
    assert_eq!(shape::corner(SCREEN, 480, 16, WIDE, (0, 0)), Rect::new(1424, 754, 1904, 1024));
}
