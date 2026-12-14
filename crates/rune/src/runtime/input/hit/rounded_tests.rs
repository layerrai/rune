//! [`crate::El::hit_rounded`]: picks, presses and descendants follow the painted rounded corners.

use crate::{Env, Runtime, col, el, row};

fn key_at(rt: &Runtime<u32>, x: f32, y: f32) -> Option<String> {
    rt.element_at(x, y).and_then(|p| p.key().map(str::to_owned))
}

#[test]
fn rounded_hits_skip_the_corners_for_picks_and_presses() {
    let mut rt = Runtime::new(
        0_u32,
        |_: &u32, _| {
            row().size(200.0, 100.0).padding(10.0).child(
                el().key("pill").size(80.0, 28.0).radius(14.0).hit_rounded().on_press(|n: &mut u32| *n += 1),
            )
        },
        (200.0, 100.0),
        Env::new(true, 2.0),
    );
    rt.frame(0.0);
    assert_eq!(key_at(&rt, 50.0, 24.0).as_deref(), Some("pill"));
    assert_ne!(key_at(&rt, 11.0, 11.0).as_deref(), Some("pill"), "top-left corner");
    assert_ne!(key_at(&rt, 89.0, 37.0).as_deref(), Some("pill"), "bottom-right corner");
    assert_eq!(key_at(&rt, 11.0, 24.0).as_deref(), Some("pill"), "the round end's middle");
    for (x, y) in [(11.0, 11.0), (50.0, 24.0)] {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }
    assert_eq!(rt.state, 1, "only the press inside the shape counts");
}

#[test]
fn a_rounded_box_trims_its_childrens_hits_and_squares_stay_rectangular() {
    let mut rt = Runtime::new(
        0_u32,
        |_: &u32, _| {
            col()
                .size(200.0, 200.0)
                .padding(10.0)
                .gap(10.0)
                .child(el().key("box").size(100.0, 40.0).radius(20.0).hit_rounded().child(el().key("field").size(100.0, 40.0)))
                .child(el().key("square").size(100.0, 40.0).radius(20.0))
        },
        (200.0, 200.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    assert_eq!(key_at(&rt, 60.0, 30.0).as_deref(), Some("field"));
    let corner = key_at(&rt, 11.0, 11.0);
    assert!(corner.as_deref() != Some("field") && corner.as_deref() != Some("box"), "{corner:?}");
    assert_eq!(key_at(&rt, 11.0, 61.0).as_deref(), Some("square"), "no opt-in, no trim");
}

#[test]
fn many_rounded_pills_keep_their_corners_through_the_pick_grid() {
    // More hit entries than the grid threshold, so picks and presses take the indexed paths.
    let mut rt = Runtime::new(
        0_u32,
        |_: &u32, _| {
            let mut c = col().size(200.0, 1000.0).padding(10.0).gap(4.0);
            for k in 0..30_u32 {
                c = c.child(
                    el().key(format!("pill-{k}")).size(80.0, 28.0).radius(14.0).hit_rounded().on_press(move |n: &mut u32| *n += k + 1),
                );
            }
            c
        },
        (200.0, 1000.0),
        Env::new(true, 2.0),
    );
    rt.frame(0.0);
    // Pill k spans y in [10 + 32k, 38 + 32k], x in [10, 90].
    let top = |k: f32| 10.0 + 32.0 * k;
    assert_eq!(key_at(&rt, 50.0, top(20.0) + 14.0).as_deref(), Some("pill-20"));
    assert_ne!(key_at(&rt, 11.0, top(20.0) + 1.0).as_deref(), Some("pill-20"), "top-left corner");
    assert_ne!(key_at(&rt, 89.0, top(20.0) + 27.0).as_deref(), Some("pill-20"), "bottom-right corner");
    for (x, y) in [(89.0, top(25.0) + 1.0), (50.0, top(25.0) + 14.0)] {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }
    assert_eq!(rt.state, 26, "only the press inside pill-25 counts");
}
