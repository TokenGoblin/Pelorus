//! What a page reads and writes the attributes of a drawing through.

mod page;

use page::Page;

#[track_caller]
fn check(html: &str, js: &str, expected: &str) {
    assert_eq!(Page::new(html).run(js), expected, "{js}");
}

const DRAWING: &str = "<svg id=s viewBox='0 0 200 100' width=400 class='icon big'>\
    <a id=a xlink:href='/bikes' target=_top><rect id=r width='50%' height=1in x=4 rx=2 /></a>\
    <polygon id=p points='0,0 10,0 10,10' /><g id=g transform='translate(10 20) rotate(90)'/>\
    <linearGradient id=l><stop /></linearGradient><circle id=c r='10%' /></svg>";

#[test]
fn elements_of_a_drawing_have_interfaces_of_their_own() {
    check(
        DRAWING,
        "[a, l, l.firstChild, c, p].map(e => e.constructor.name).join()",
        "SVGAElement,SVGLinearGradientElement,SVGStopElement,SVGCircleElement,SVGPolygonElement",
    );
    check(
        DRAWING,
        "[a instanceof SVGGraphicsElement, l instanceof SVGGradientElement, \
         SVGTextElement.prototype instanceof SVGTextContentElement].join()",
        "true,true,true",
    );
}

#[test]
fn what_is_written_in_an_attribute_is_read_through_a_value() {
    check(
        DRAWING,
        "s.className.baseVal + '|' + s.className.animVal + '|' + a.href.baseVal + '|' + \
         a.target.baseVal",
        "icon big|icon big|/bikes|_top",
    );
    check(
        DRAWING,
        "s.className.baseVal = 'small'; a.href.baseVal = '/cart'; \
         s.getAttribute('class') + a.getAttribute('xlink:href') + a.hasAttribute('href')",
        "small/cartfalse",
    );
    check(
        DRAWING,
        "let b = s.viewBox.baseVal; [b.x, b.y, b.width, b.height].join()",
        "0,0,200,100",
    );
}

#[test]
fn lengths_come_in_units() {
    check(
        DRAWING,
        "[r.width, r.height, r.x, r.y, c.r, l.x1, l.x2].map(l => l.baseVal.valueAsString + '=' + \
         l.baseVal.unitType).join()",
        "50%=2,1in=8,4=1,0=1,10%=2,0=1,100%=2",
    );
    check(
        DRAWING,
        "[r.width.baseVal.value, r.height.baseVal.value, r.x.animVal.value].join()",
        "100,96,4",
    );
    check(
        DRAWING,
        "r.width.baseVal.value = 40; r.x.baseVal.value = 7; r.height.baseVal.valueAsString = \
         '3px'; [r.getAttribute('width'), r.getAttribute('x'), r.getAttribute('height')].join()",
        "20%,7,3px",
    );
    check(
        DRAWING,
        "let l = s.createSVGLength(); l.newValueSpecifiedUnits(8, 2); \
         l.convertToSpecifiedUnits(5); l.valueAsString + l.valueInSpecifiedUnits",
        "192px192",
    );
    check(
        DRAWING,
        "r.x.baseVal.valueAsString = 'wide'",
        "threw SyntaxError: that is no length",
    );
}

#[test]
fn points_and_transforms_are_lists() {
    check(
        DRAWING,
        "let at = s.createSVGPoint(); at.x = 3; at.y = 4; p.points.appendItem(at); \
         p.points.numberOfItems + ' ' + p.points[1].x + ' ' + p.getAttribute('points')",
        "4 10 0,0 10,0 10,10 3,4",
    );
    check(
        DRAWING,
        "let t = g.transform.baseVal, m = t.getItem(0).matrix; \
         [t.numberOfItems, t[0].type, t[1].type, t[1].angle, m.e, m.f].join()",
        "2,2,4,90,10,20",
    );
    // What the most used library for charts reads a transform with.
    check(
        DRAWING,
        "let m = g.transform.baseVal.consolidate().matrix; \
         [m.a, m.b, m.c, m.d, m.e, m.f].map(Math.round).join() + g.transform.baseVal.length",
        "0,1,-1,0,10,201",
    );
    check(
        DRAWING,
        "let t = s.createSVGTransform(), all = g.transform.baseVal; all.initialize(t); \
         t.setTranslate(5, 6); g.getAttribute('transform')",
        "translate(5 6)",
    );
    check(
        DRAWING,
        "g.removeAttribute('transform'); String(g.transform.baseVal.consolidate())",
        "null",
    );
    check(
        DRAWING,
        "p.points.getItem(3)",
        "threw IndexSizeError: there are not that many",
    );
}
