#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! Forms as data: owners, defaults, what the reader's actions change, and what is sent.

use px_dom::NodeId;
use px_dom::form::{Flaw, Forms, Kind, Send, TextKind};

struct Page {
    dom: px_dom::Dom,
    forms: Forms,
}

fn page(html: &str) -> Page {
    let dom = px_dom::parse_with(
        html,
        px_dom::ParseOptions {
            scripting: false,
            ..Default::default()
        },
    );
    let forms = Forms::read(&dom.arena);
    Page { dom, forms }
}

impl Page {
    fn id(&self, id: &str) -> NodeId {
        self.dom
            .arena
            .descendants(self.dom.arena.document())
            .find(|n| {
                self.dom.arena.get(*n).is_some_and(|n| {
                    n.attrs().is_some_and(|a| {
                        a.iter().any(|a| &*a.name.local == "id" && &*a.value == id)
                    })
                })
            })
            .expect("an element with that id")
    }

    fn sent(&self, form: &str, button: Option<&str>) -> String {
        let s = self
            .forms
            .submission(self.id(form), button.map(|b| self.id(b)), (3, 4))
            .expect("a submission");
        match s.send {
            Send::Get { query } => query,
            Send::Post { body, .. } => String::from_utf8(body).unwrap(),
        }
    }
}

#[test]
fn a_search_form_sends_its_text_in_the_address() {
    let mut p = page(
        "<form id=f action='/search'><input name=q id=q><input type=submit id=b value=Go></form>",
    );
    let q = p.id("q");
    p.forms
        .get_mut(q)
        .unwrap()
        .set_text("caf\u{e9} & cr\u{e8}me\n");
    let s = p.forms.submission(p.id("f"), None, (0, 0)).unwrap();
    assert_eq!(s.action, "/search");
    assert_eq!(
        s.send,
        Send::Get {
            query: "q=caf%C3%A9+%26+cr%C3%A8me".into()
        }
    );
    // Enter presses the button there is.
    assert_eq!(p.forms.on_enter(q), Some(Some(p.id("b"))));
}

#[test]
fn enter_sends_a_form_without_a_button_only_when_it_has_one_field() {
    let p = page("<form id=f><input id=a></form><form><input id=b><input></form><input id=c>");
    assert_eq!(p.forms.on_enter(p.id("a")), Some(None));
    assert_eq!(p.forms.on_enter(p.id("b")), None);
    assert_eq!(p.forms.on_enter(p.id("c")), None);
    let p = page("<form><input id=a><button disabled>x</button></form>");
    assert_eq!(p.forms.on_enter(p.id("a")), None, "its button is disabled");
}

#[test]
fn only_what_counts_is_sent() {
    let p = page(
        "<form id=f>\
         <input name=t value=1><input value=noname>\
         <input name=off value=2 disabled>\
         <fieldset disabled><legend><input name=inlegend value=3></legend>\
           <input name=inset value=4></fieldset>\
         <input type=checkbox name=c1 checked><input type=checkbox name=c2>\
         <input type=radio name=r value=a checked><input type=radio name=r value=b checked>\
         <select name=s><option value=x disabled><option>second <b>one</b></select>\
         <select name=m multiple><option selected>1<option>2<option selected>3</select>\
         <textarea name=ta>\none\ntwo</textarea>\
         <datalist><input name=dl value=no></datalist>\
         <input type=hidden name=_charset_>\
         <input type=file name=up>\
         <button name=b1 value=1 id=b1>x</button><button name=b2 value=2 id=b2>y</button>\
         <input type=image name=pic id=pic>\
         </form><input name=late value=5 form=f>",
    );
    assert_eq!(
        p.sent("f", Some("b2")),
        "t=1&inlegend=3&c1=on&r=b&s=second+one&m=1&m=3&ta=one%0D%0Atwo\
         &_charset_=UTF-8&up=&b2=2&late=5"
    );
    let with_picture = p.sent("f", Some("pic"));
    assert!(with_picture.contains("&pic.x=3&pic.y=4"), "{with_picture}");
}

#[test]
fn a_form_broken_by_a_table_keeps_its_fields() {
    let p = page(
        "<table><form id=f action=x><tr><td><input name=a value=1></td></tr>\
         <tr><td><button id=b name=go>Go</button></td></tr></form></table>",
    );
    assert_eq!(p.sent("f", Some("b")), "a=1&go=");
}

#[test]
fn a_button_can_say_where_and_how() {
    let p = page(
        "<form id=f action=/a method=post><input name=x value='1 2'>\
         <button id=b formaction=/b formmethod=get formtarget=_blank>x</button>\
         <button id=d formmethod=dialog>x</button></form>",
    );
    let f = p.id("f");
    let s = p.forms.submission(f, Some(p.id("b")), (0, 0)).unwrap();
    assert_eq!((s.action.as_str(), s.target.as_str()), ("/b", "_blank"));
    assert_eq!(
        s.send,
        Send::Get {
            query: "x=1+2".into()
        }
    );
    assert!(p.forms.submission(f, Some(p.id("d")), (0, 0)).is_none());
    let s = p.forms.submission(f, None, (0, 0)).unwrap();
    assert_eq!(
        s.send,
        Send::Post {
            content_type: "application/x-www-form-urlencoded".into(),
            body: b"x=1+2".to_vec()
        }
    );
}

#[test]
fn multipart_and_plain_bodies() {
    let p = page(
        "<form id=f method=post enctype=multipart/form-data>\
         <input name='a\"b' value=----form-boundary-00000000><input type=file name=up></form>",
    );
    let s = p.forms.submission(p.id("f"), None, (0, 0)).unwrap();
    let Send::Post { content_type, body } = s.send else {
        panic!("not a post")
    };
    assert_eq!(
        content_type,
        "multipart/form-data; boundary=----form-boundary-00000001"
    );
    assert_eq!(
        String::from_utf8(body).unwrap(),
        "------form-boundary-00000001\r\nContent-Disposition: form-data; name=\"a%22b\"\r\n\r\n\
         ----form-boundary-00000000\r\n\
         ------form-boundary-00000001\r\nContent-Disposition: form-data; name=\"up\"; \
         filename=\"\"\r\nContent-Type: application/octet-stream\r\n\r\n\r\n\
         ------form-boundary-00000001--\r\n"
    );
    let p = page("<form id=f method=post enctype=text/plain><input name=a value='1 &'></form>");
    assert_eq!(p.sent("f", None), "a=1 &\r\n");
}

#[test]
fn labels_and_what_is_inside_controls_lead_to_them() {
    let p = page(
        "<label id=l1 for=c>words <b id=w>bold</b> <a href=x id=link>link</a></label>\
         <input type=checkbox id=c>\
         <label id=l2><i id=i>text</i><input id=t><input id=u></label>\
         <button id=b><span id=s>x</span></button>",
    );
    let f = &p.forms;
    for (node, control) in [("l1", "c"), ("w", "c"), ("l2", "t"), ("i", "t"), ("s", "b")] {
        assert_eq!(f.touched_by(p.id(node)), Some(p.id(control)), "{node}");
    }
    assert_eq!(f.control_of(p.id("s")), Some(p.id("b")));
    assert_eq!(f.control_of(p.id("w")), None);
    // The second field in a label is itself.
    assert_eq!(f.touched_by(p.id("u")), Some(p.id("u")));
}

#[test]
fn ticking_and_picking() {
    let mut p = page(
        "<form id=f><input type=checkbox id=c name=c>\
         <input type=radio name=r id=r1 checked><input type=radio name=r id=r2>\
         <select id=s name=s><option>a<option disabled>b<option selected>c</select></form>\
         <input type=radio name=r id=other checked>",
    );
    let (c, r1, r2, s) = (p.id("c"), p.id("r1"), p.id("r2"), p.id("s"));
    assert!(p.forms.toggle(c) && p.forms.toggle(r2));
    assert!(!p.forms.toggle(r2), "it is on already");
    let on = |p: &Page, n| p.forms.get(n).unwrap().checked;
    assert!(on(&p, c) && !on(&p, r1) && on(&p, r2));
    assert!(on(&p, p.id("other")), "another form's group");
    assert!(!p.forms.choose(s, 1, false), "disabled");
    assert!(p.forms.choose(s, 0, false));
    assert_eq!(p.forms.get(s).unwrap().chosen(), Some(0));
    p.forms.reset(p.id("f"));
    assert!(!on(&p, c) && on(&p, r1) && !on(&p, r2));
    assert_eq!(p.forms.get(s).unwrap().chosen(), Some(2));
}

#[test]
fn tab_goes_in_order_and_once_through_a_radio_group() {
    let p = page(
        "<a href=x id=a>a</a><input id=i><input type=hidden><input disabled>\
         <input type=radio name=r id=r1><input type=radio name=r id=r2 checked>\
         <input tabindex=-1><button tabindex=2 id=b2>x</button><button tabindex=1 id=b1>x</button>\
         <div tabindex=0 id=d></div>",
    );
    let want: Vec<_> = ["b1", "b2", "a", "i", "r2", "d"].map(|i| p.id(i)).into();
    assert_eq!(p.forms.stops(), want);
}

#[test]
fn what_is_not_right_is_said() {
    let cases = [
        ("<input required>", "Fill this in."),
        ("<input type=checkbox required>", "Tick this box to go on."),
        ("<input type=radio name=r required>", "Pick one of these."),
        (
            "<select required><option value=''>Choose<option>a</select>",
            "Pick something from this list.",
        ),
        (
            "<input type=email value=me>",
            "This is not an email address, such as name@example.com.",
        ),
        (
            "<input type=url value=example.com>",
            "This is not a web address, such as https://example.com.",
        ),
        (
            "<input type=number min=3 value=2>",
            "This has to be 3 or more.",
        ),
        (
            "<input type=number min=0 step=0.5 value=1.2>",
            "This goes up in steps of 0.5.",
        ),
    ];
    for (html, says) in cases {
        let p = page(&format!(
            "<form id=f>{html}<button formnovalidate id=n></form>"
        ));
        let got = p.forms.unready(p.id("f"), None).first().copied();
        let got = got.and_then(|n| p.forms.flaws(n)).map(|f| f.1);
        assert_eq!(got.as_deref(), Some(says), "{html}");
        assert_eq!(p.forms.unready(p.id("f"), Some(p.id("n"))), []);
    }
    for fine in [
        "<input>",
        "<input required value=x>",
        "<input required disabled>",
        "<input required readonly>",
        "<input type=email value='me@example.co.uk'>",
        "<input type=number step=any value=1.23>",
        "<input type=number step=0.1 value=0.3>",
        "<select required><option>a</select>",
        "<input minlength=5 value=abc>",
    ] {
        let p = page(&format!("<form id=f>{fine}</form>"));
        assert_eq!(p.forms.unready(p.id("f"), None), [], "{fine}");
    }
    let mut p = page("<form id=f><input type=date id=d placeholder></form>");
    let d = p.id("d");
    p.forms.get_mut(d).unwrap().set_text("3/4/2027");
    let says = "Write this as yyyy-mm-dd.".to_string();
    assert_eq!(p.forms.flaws(d), Some((vec![Flaw::Unread], says.clone())));
    p.forms.get_mut(d).unwrap().wrong = "Not then.".to_string();
    let both = vec![Flaw::Said, Flaw::Unread];
    assert_eq!(p.forms.flaws(d), Some((both, "Not then.".to_string())));
    assert_eq!(p.forms.unready(p.id("f"), None), [d]);
}

#[test]
fn a_date_is_held_to_what_the_page_takes() {
    let of = |field: &str| {
        let p = page(&format!("<form><input id=d {field}></form>"));
        p.forms.flaws(p.id("d")).unwrap()
    };
    for (field, flaw, says) in [
        (
            "type=date min=2026-12-20 value=2026-12-19",
            Flaw::Under,
            "This has to be 2026-12-20 or later.",
        ),
        (
            "type=month max=2026-12 value=2027-01",
            Flaw::Over,
            "This has to be 2026-12 or earlier.",
        ),
        (
            "type=time max=17:00 value=17:01",
            Flaw::Over,
            "This has to be 17:00 or earlier.",
        ),
        (
            "type=date min=2026-12-20 step=7 value=2026-12-28",
            Flaw::Step,
            "This page doesn't take that one. Pick another.",
        ),
        (
            "type=datetime-local value=2026-12-24T18:30:01 min=2026-12-24T18:30",
            Flaw::Step,
            "This page doesn't take that one. Pick another.",
        ),
        // Over midnight: from ten in the evening to two.
        (
            "type=time min=22:00 max=02:00 value=03:00",
            Flaw::Under,
            "This has to be 22:00 or later.",
        ),
    ] {
        assert_eq!(of(field), (vec![flaw], says.to_string()), "{field}");
    }
    for fine in [
        "type=date min=2026-12-20 step=7 value=2026-12-27",
        "type=date min=soon max='' value=2026-12-27",
        "type=time min=22:00 max=02:00 value=01:00",
        "type=time min=22:00 max=02:00 value=23:00",
        "type=week value=2026-W52",
        "type=time step=1 value=10:00:07",
    ] {
        assert_eq!(of(fine), (vec![], String::new()), "{fine}");
    }
    let mut p = page("<input id=d type=date placeholder=dd/mm/yyyy max=2027-01-01 maxlength=2>");
    let c = p.forms.get_mut(p.id("d")).unwrap();
    // Not how it is typed here, and nothing for the page to say.
    assert_eq!((c.placeholder.as_str(), c.max_length), ("yyyy-mm-dd", None));
    c.set_text("2026-12-31");
    c.step_by(1);
    c.step_by(1);
    assert_eq!(c.value, "2027-01-01");
}

#[test]
fn numbers_and_ranges_move_by_steps() {
    let mut p = page(
        "<input type=range id=r><input type=range id=s min=0 max=1 step=0.1 value=0.35>\
         <input type=number id=n min=10 step=5>",
    );
    let (r, s, n) = (p.id("r"), p.id("s"), p.id("n"));
    let mut at = |node, by| {
        let c = p.forms.get_mut(node).unwrap();
        if by != 0 {
            c.step_by(by);
        }
        c.value.clone()
    };
    assert_eq!(at(r, 0), "50");
    assert_eq!(at(r, 1), "51");
    assert_eq!(at(r, 100), "100");
    assert_eq!(at(s, 1), "0.5");
    assert_eq!(at(s, -2), "0.3");
    assert_eq!(at(n, 1), "15");
    assert_eq!(at(n, -5), "10");
    let c = p.forms.get_mut(r).unwrap();
    c.slide_to(250);
    assert_eq!((c.value.as_str(), c.permille()), ("25", 250));
}

#[test]
fn values_the_page_wrote_are_cleaned_and_kinds_told_apart() {
    let p = page(
        "<input id=a type=NUMBER value=abc><input id=b type=email value=' x@y '>\
         <input id=c type=nonsense value='a\nb'><input id=d type=date value=2027-13-01>\
         <select id=e size=3></select><select id=f multiple></select><button id=g type=reset>",
    );
    let c = |i: &str| p.forms.get(p.id(i)).unwrap();
    assert_eq!(
        (c("a").kind, c("a").value.as_str()),
        (Kind::Text(TextKind::Number), "")
    );
    assert_eq!(c("b").value, "x@y");
    assert_eq!(
        (c("c").kind, c("c").value.as_str()),
        (Kind::Text(TextKind::Text), "ab")
    );
    assert_eq!(c("d").value, "");
    assert_eq!(
        c("e").kind,
        Kind::List {
            rows: 3,
            multiple: false
        }
    );
    assert_eq!(
        c("f").kind,
        Kind::List {
            rows: 4,
            multiple: true
        }
    );
    assert_eq!(c("g").kind, Kind::Reset);
}

#[test]
fn traits_for_selectors() {
    let p = page(
        "<form><input id=a required placeholder=x><button id=b>go</button><button id=b2>x</button>\
         <input type=radio name=q id=r><select><option id=o>1</select>\
         <fieldset disabled id=s><input id=in></fieldset></form><p id=p>",
    );
    let t = |i: &str| p.forms.traits(p.id(i)).unwrap();
    let a = t("a");
    assert_eq!(
        (
            a.disabled,
            a.required,
            a.valid,
            a.placeholder_shown,
            a.writable
        ),
        (Some(false), Some(true), Some(false), true, true)
    );
    assert!(t("b").default && !t("b2").default);
    assert!(t("r").indeterminate && t("o").checked);
    assert_eq!(
        (t("s").disabled, t("in").disabled),
        (Some(true), Some(true))
    );
    assert_eq!(p.forms.traits(p.id("p")), None);
}

#[test]
fn bars_say_how_full_they_are_and_are_nothing_of_a_forms() {
    use px_dom::form::{Bar, Tone};
    let p = page(
        "<form id=f><label id=l>x<progress id=a name=n></progress></label>\
         <progress id=b value=3 max=4></progress><progress id=c value=9></progress>\
         <progress id=d value=x max=-1></progress>\
         <meter id=e value=.25></meter><meter id=g value=5 min=10 max=20></meter>\
         <meter id=h value=2 max=10 low=3 high=8 optimum=9></meter>\
         <meter id=i value=5 max=10 low=3 high=8 optimum=9></meter>\
         <meter id=j value=9 max=10 low=3 high=8 optimum=9></meter></form>",
    );
    let bar = |id: &str| match p.forms.drawn_at(p.id(id)).unwrap().kind {
        Kind::Bar(Bar { full, tone }) => (full, tone),
        k => unreachable!("{k:?}"),
    };
    assert_eq!(bar("a"), (None, Tone::Plain));
    assert_eq!(bar("b"), (Some(750), Tone::Plain));
    assert_eq!(bar("c"), (Some(1000), Tone::Plain));
    assert_eq!(bar("d"), (Some(0), Tone::Plain));
    assert_eq!(bar("e"), (Some(250), Tone::Good));
    assert_eq!(bar("g"), (Some(0), Tone::Good));
    assert_eq!(bar("h"), (Some(200), Tone::Poor));
    assert_eq!(bar("i"), (Some(500), Tone::Fair));
    assert_eq!(bar("j"), (Some(900), Tone::Good));
    assert_eq!(p.sent("f", None), "");
    assert!(p.forms.controls().is_empty() && p.forms.stops().is_empty());
    assert_eq!(p.forms.touched_by(p.id("l")), None);
}
