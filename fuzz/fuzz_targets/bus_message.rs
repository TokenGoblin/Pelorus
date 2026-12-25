#![no_main]

//! What another program on the reader's bus sends to the window on Linux (ADR 101, 102). Whatever
//! it is, it is read or refused, and what is answered is a message whose values are those that it
//! says it has.

use libfuzzer_sys::fuzz_target;

#[cfg(unix)]
mod bus {
    use px_display::bus::{atspi, ibus, wire};
    use px_ui::geom::Rect;
    use px_ui::tell::{Amount, Id, Kind, Marks, PAGE, Thing, Told, Tri, WINDOW};

    fn told() -> Told {
        let own = |key| Id { whose: 1, key };
        let thing = |id, parent, kind, name: &str| Thing {
            id,
            parent,
            kind,
            name: name.into(),
            place: Rect::new(1, 2, 30, 40),
            ..Thing::default()
        };
        let mut all = vec![
            thing(WINDOW, WINDOW, Kind::Window, ""),
            thing(PAGE, WINDOW, Kind::Group, ""),
            thing(own(1), PAGE, Kind::Document, "Shop"),
            thing(own(2), own(1), Kind::Heading(1), "Good shoes. New!"),
            thing(own(3), own(1), Kind::Field, "Name"),
            thing(own(4), own(1), Kind::Slider, "Price"),
            thing(own(5), own(1), Kind::List, ""),
            thing(own(6), own(5), Kind::Item, "M"),
        ];
        for t in &mut all {
            t.is = Marks::PRESSED.with(Marks::STOP);
            match t.id.key {
                3 => (t.value, t.caret) = (Some("A\u{f1}n\nb".into()), Some([1, 3])),
                4 => {
                    t.amount = Some(Amount {
                        now: 5,
                        least: 0,
                        most: 10,
                    });
                    t.check = Some(Tri::Partly);
                }
                6 => t.chosen = Some(true),
                _ => {}
            }
        }
        Told {
            all,
            focus: Some(own(3)),
        }
    }

    pub fn hear(data: &[u8]) {
        let _ = wire::length(data);
        if let Some(m) = wire::message(data) {
            let _ = m.read().skip(&m.signature);
            let _ = ibus::came(&m);
        }
        if let Some(answer) = atspi::answer_to(data, told()) {
            let mut all = answer.read();
            assert!(all.skip(&answer.signature).is_some() && all.is_over(), "{answer:?}");
            let bytes = answer.bytes().expect("an answer is not long");
            let back = wire::message(&bytes).expect("an answer is a message");
            assert_eq!(back.body, answer.body);
        }
    }
}

/// Windows has no such bus, and the window there no part that reads it.
#[cfg(not(unix))]
mod bus {
    pub fn hear(_: &[u8]) {}
}

fuzz_target!(|data: &[u8]| bus::hear(data));
