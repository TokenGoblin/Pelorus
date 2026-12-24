//! The 2D context of a canvas: what a script can set, what it is told, and what it has
//! drawn. That it comes out right is for `px_paint::board` and `px-shell`'s tests.

mod page;

use page::Page;

#[cfg(test)]
fn canvas() -> Page {
    let mut p = Page::new("<canvas id=c width=100 height=50></canvas>");
    p.run("var x = document.getElementById('c').getContext('2d'); 0");
    p.drawn.borrow_mut().clear();
    p
}

#[track_caller]
fn says(js: &str, expected: &str) {
    let mut p = canvas();
    assert_eq!(p.run(js), expected, "{js}");
    assert_eq!(p.host.uncaught_errors(), Vec::<String>::new());
}

#[track_caller]
fn draws(js: &str, expected: &[&str]) {
    let mut p = canvas();
    p.run(js);
    assert_eq!(p.host.uncaught_errors(), Vec::<String>::new());
    assert_eq!(*p.drawn.borrow(), expected, "{js}");
}

#[test]
fn there_is_one_context_and_only_for_the_plane() {
    says("String(c.getContext('webgl'))", "null");
    says("String(c.getContext('2d') === x) + x.canvas.id", "truec");
    says("x instanceof CanvasRenderingContext2D", "true");
    let mut p = Page::new("<canvas id=c></canvas>");
    p.run("c.getContext('2d', {alpha: false}).fillStyle");
    assert_eq!(*p.drawn.borrow(), ["new 300x150 solid"]);
    assert_eq!(
        p.run("c.getContext('2d').getContextAttributes().alpha"),
        "false"
    );
}

#[test]
fn what_is_set_stays_unless_it_makes_no_sense() {
    says(
        "x.fillStyle = 'red'; x.fillStyle = 'no'; x.fillStyle",
        "#ff0000",
    );
    says(
        "x.strokeStyle = 'thin'; x.strokeStyle",
        "rgba(0, 0, 0, 0.2)",
    );
    says(
        "x.lineWidth = 3; x.lineWidth = -1; x.lineWidth = NaN; x.lineWidth",
        "3",
    );
    says(
        "x.globalAlpha = .5; x.globalAlpha = 2; x.globalAlpha",
        "0.5",
    );
    says(
        "x.lineCap = 'round'; x.lineCap = 'wavy'; x.lineCap",
        "round",
    );
    says(
        "x.globalCompositeOperation = 'xor'; x.globalCompositeOperation = 'nor';\
         x.globalCompositeOperation",
        "xor",
    );
    says(
        "x.setLineDash([1, 2, 3]); x.getLineDash().join()",
        "1,2,3,1,2,3",
    );
    says("x.setLineDash([1, -2]); x.getLineDash().join()", "");
    says("x.filter = 'blur(2px)'; x.filter", "none");
    says(
        "x.save(); x.fillStyle = 'red'; x.translate(3, 4); x.restore(); x.restore();\
         x.fillStyle + x.getTransform()",
        "#000000matrix(1, 0, 0, 1, 0, 0)",
    );
}

#[test]
fn a_new_size_starts_again() {
    draws(
        "x.fillStyle = 'red'; c.width = 100; x.fillRect(0, 0, 1, 1); c.setAttribute('height', 7)",
        &[
            "new 100x50",
            "M0,0 L1,0 L1,1 L0,1 Z M0,0 with [0, 0, 0, 255] 1 source-over",
            "new 100x7",
        ],
    );
    says("x.lineWidth = 9; x.reset(); x.lineWidth", "1");
}

#[test]
fn a_path_is_where_the_matrix_was() {
    draws(
        "x.fillStyle = '#00f'; x.scale(2, 2); x.moveTo(1, 1); x.translate(10, 0);\
         x.lineTo(1, 1); x.closePath(); x.setTransform(1, 0, 0, 1, 0, 0); x.fill()",
        &["M2,2 L22,2 Z with [0, 0, 255, 255] 1 source-over"],
    );
    draws(
        "x.beginPath(); x.moveTo(NaN, 1); x.lineTo(3, 4); x.arc(5, 5, 2, 0, Math.PI); x.stroke()",
        &["M3,4 L7,5 C5,7 C3,5 pen 1 with [0, 0, 0, 255] 1 source-over"],
    );
    says(
        "try { x.arc(0, 0, -1, 0, 1) } catch (e) { e.name }",
        "IndexSizeError",
    );
    says(
        "x.moveTo(4, 5); x.isPointInPath(4, 5) + ',' + x.isPointInPath(9, 9)",
        "true,false",
    );
    says(
        "x.isPointInPath(new Path2D('M1 2'), 1, 2, 'evenodd')",
        "true",
    );
    says("try { x.fill('odd') } catch (e) { e.name }", "TypeError");
}

#[test]
fn paths_are_things_of_their_own() {
    draws(
        "let a = new Path2D(); a.rect(0, 0, 2, 3); let b = new Path2D(a);\
         b.addPath(new Path2D('M1 2'), {e: 10}); x.translate(100, 0); x.fill(b); x.fill(a)",
        &[
            "M100,0 L102,0 L102,3 L100,3 Z M100,0 M111,2 with [0, 0, 0, 255] 1 source-over",
            "M100,0 L102,0 L102,3 L100,3 Z M100,0 with [0, 0, 0, 255] 1 source-over",
        ],
    );
}

#[test]
fn colours_of_more_than_one_kind() {
    draws(
        "let g = x.createLinearGradient(0, 0, 9, 0); g.addColorStop(1, 'red');\
         g.addColorStop(0, '#00f'); x.fillStyle = g; x.fillRect(0, 0, 5, 5)",
        &[
            "M0,0 L5,0 L5,5 L0,5 Z M0,0 with Linear([0.0, 0.0, 9.0, 0.0], \
             [(0.0, [0, 0, 255, 255]), (1.0, [255, 0, 0, 255])]) 1 source-over",
        ],
    );
    says(
        "let g = x.createRadialGradient(0, 0, 1, 0, 0, 2);\
         try { g.addColorStop(2, 'red') } catch (e) { e.name }",
        "IndexSizeError",
    );
    says(
        "x.fillStyle = x.createPattern(c, ''); String(x.fillStyle)",
        "[object CanvasPattern]",
    );
    says(
        "try { x.createPattern(c, 'often') } catch (e) { e.name }",
        "SyntaxError",
    );
}

#[test]
fn words_go_where_they_are_aligned() {
    draws(
        "x.font = '12px serif'; x.textAlign = 'right'; x.textBaseline = 'top';\
         x.fillText('a\\nbc', 50, 10); x.fillText('', 0, 0)",
        &["words \"a bc\" in 12px serif at 10,18 with [0, 0, 0, 255] 1 source-over"],
    );
    says(
        "x.textAlign = 'center'; let m = x.measureText('abcd');\
         [m.width, m.actualBoundingBoxLeft, m.actualBoundingBoxRight, m.fontBoundingBoxAscent]\
         .join()",
        "40,19,19,8",
    );
}

#[test]
fn pictures_go_into_rectangles() {
    draws(
        "x.drawImage(c, 1, 2); x.drawImage(c, 1, 2, 3, 4); x.drawImage(c, 1, 2, 3, 4, 5, 6, 7, 8)",
        &[
            "picture [0.0, 0.0, 100.0, 50.0] [1.0, 2.0, 100.0, 50.0] \
             with [0, 0, 0, 255] 1 source-over",
            "picture [0.0, 0.0, 100.0, 50.0] [1.0, 2.0, 3.0, 4.0] \
             with [0, 0, 0, 255] 1 source-over",
            "picture [1.0, 2.0, 3.0, 4.0] [5.0, 6.0, 7.0, 8.0] with [0, 0, 0, 255] 1 source-over",
        ],
    );
    says(
        "try { x.drawImage(document.body, 0, 0) } catch (e) { e.name }",
        "TypeError",
    );
    says(
        "let e = document.createElement('canvas'); e.width = 0;\
         try { x.drawImage(e, 0, 0) } catch (e) { e.name }",
        "InvalidStateError",
    );
}

#[test]
fn pixels_are_taken_out_and_put_in() {
    says(
        "let d = x.getImageData(0, 0, -2, 3); [d.width, d.height, d.data.length, d.data[0]].join()",
        "2,3,24,7",
    );
    says(
        "try { x.getImageData(0, 0, 0, 3) } catch (e) { e.name }",
        "IndexSizeError",
    );
    says(
        "let a = new Uint8ClampedArray(16); let d = new ImageData(a, 2);\
         [d.height, d.data === a, x.createImageData(d).width].join()",
        "2,true,2",
    );
    says(
        "try { new ImageData(new Uint8ClampedArray(12), 2) } catch (e) { e.name }",
        "IndexSizeError",
    );
    draws(
        "x.putImageData(new ImageData(4, 2), 5, 6); x.putImageData(new ImageData(4, 2), 0, 0, 3, 1, -2, 9)",
        &[
            "put 32 bytes at (5, 6) in rows of 4, [0, 0, 4, 2]",
            "put 32 bytes at (0, 0) in rows of 4, [1, 1, 3, 2]",
        ],
    );
    says("c.toDataURL('image/webp')", "data:image/png;base64,UE5H");
    // How good it is to be, and what goes for something else.
    for (given, is) in [
        ("'image/jpeg', .8", 80),
        ("'image/jpeg'", 92),
        ("'IMAGE/JPEG', 0", 1),
        ("'image/jpeg', 80", 92),
        ("'image/jpeg', '.5'", 92),
    ] {
        says(
            &format!("let u = c.toDataURL({given}); u.slice(0, 23) + atob(u.slice(23))"),
            &format!("data:image/jpeg;base64,JPG{is}"),
        );
    }
}

#[test]
fn a_canvas_with_another_sites_picture_is_not_read() {
    let mut p = canvas();
    let js = "let own = new Image(); own.src = '/a.png'; let away = new Image();\
              away.src = 'https://other.test/a.png'; let out = [];\
              let may = f => { try { f(); out.push('yes') } catch (e) { out.push(e.name) } };\
              x.drawImage(own, 0, 0); may(() => x.getImageData(0, 0, 1, 1));\
              let second = document.createElement('canvas'), y = second.getContext('2d');\
              x.fillStyle = x.createPattern(away, 'repeat'); x.fillRect(0, 0, 1, 1);\
              may(() => x.getImageData(0, 0, 1, 1)); may(() => c.toDataURL());\
              may(() => c.toBlob(() => 0));\
              may(() => second.toDataURL()); y.drawImage(c, 0, 0); may(() => second.toDataURL());\
              c.width = 9; may(() => c.toDataURL()); out.join()";
    assert_eq!(
        p.run(js),
        "yes,SecurityError,SecurityError,SecurityError,yes,SecurityError,yes"
    );
}

#[test]
fn a_canvas_becomes_a_file() {
    let mut p = canvas();
    p.run("var got = 'nothing'; c.toBlob(b => { got = b.type + b.size }); 0");
    assert_eq!(p.run("got"), "nothing");
    while p.host.step() != px_script::Step::Idle {}
    assert_eq!(p.run("got"), "image/png3");
}

#[test]
fn matrices_and_points() {
    says(
        "let m = new DOMMatrix('translate(10px, 20px) scale(2)'); [m.a, m.e, m.f, m.is2D].join()",
        "2,10,20,true",
    );
    says(
        "let p = new DOMMatrix([1, 0, 0, 1, 5, 6]).transformPoint({x: 1}); p.x + ',' + p.y",
        "6,6",
    );
    says(
        "let m = new DOMMatrix(); m.translateSelf(3, 4).scaleSelf(2); m.toString()",
        "matrix(2, 0, 0, 2, 3, 4)",
    );
    says(
        "new WebKitCSSMatrix(getComputedStyle(c).transform || 'none').m41",
        "0",
    );
    says(
        "DOMMatrix.fromFloat64Array(new Float64Array([1, 2, 3, 4, 5, 6])).e",
        "5",
    );
    says(
        "new DOMMatrix().multiply({a: 3}).inverse().a.toFixed(3)",
        "0.333",
    );
    says(
        "try { new DOMMatrix([1, 2]) } catch (e) { e.name }",
        "TypeError",
    );
    says("DOMPoint.fromPoint({y: 2}).matrixTransform({f: 1}).y", "3");
}

#[test]
fn a_canvas_need_not_be_in_a_page() {
    let mut p = canvas();
    let js = "let o = new OffscreenCanvas(30, 20), y = o.getContext('2d'); y.fillRect(1, 2, 3, 4);\
              let had = o.width; o.width = 40; var got = '';\
              o.convertToBlob({ type: 'image/jpeg', quality: .5 }).then(b => got += b.type + b.size);\
              let b = o.transferToImageBitmap(); x.drawImage(b, 5, 6); x.drawImage(o, 0, 0);\
              [o, y, y.canvas === o, y instanceof CanvasRenderingContext2D, o instanceof EventTarget,\
               o instanceof Node, o.nodeType, had, o.width, o.height, b, b.width, b.height,\
               o.getContext('webgl')].join()";
    assert_eq!(
        p.run(js),
        "[object OffscreenCanvas],[object OffscreenCanvasRenderingContext2D],true,true,true,\
         false,,30,40,20,[object ImageBitmap],40,20,"
    );
    while p.host.step() != px_script::Step::Idle {}
    assert_eq!(p.run("got"), "image/jpeg5");
    assert_eq!(
        *p.drawn.borrow(),
        [
            "new 30x20",
            "M1,2 L4,2 L4,6 L1,6 Z M1,2 with [0, 0, 0, 255] 1 source-over",
            "new 40x20",
            "new 40x20",
            "picture [0.0, 0.0, 40.0, 20.0] [5.0, 6.0, 40.0, 20.0] with [0, 0, 0, 255] 1 source-over",
            "picture [0.0, 0.0, 40.0, 20.0] [0.0, 0.0, 40.0, 20.0] with [0, 0, 0, 255] 1 source-over",
        ]
    );
}

/// What it is of, which part, and how large.
#[test]
fn a_picture_is_made_of_anything_that_has_pixels() {
    let of = |js: &str| {
        let mut p = canvas();
        p.run(&format!(
            "var got = '', of = (...a) => createImageBitmap(...a).then(\
               b => got += [b.width, b.height], e => got += e.name); {js}; 0"
        ));
        while p.host.step() != px_script::Step::Idle {}
        let drawn = p.drawn.borrow().join(";");
        (p.run("got"), drawn)
    };
    let one = |js: &str| of(js).0;
    let file = "new Blob([new Uint8Array([8, 6])])";
    assert_eq!(one(&format!("of({file})")), "8,6");
    assert_eq!(one("of(new Blob(['']))"), "InvalidStateError");
    assert_eq!(one("of(new ImageData(3, 2))"), "3,2");
    assert_eq!(one("of(c)"), "100,50");
    assert_eq!(one("of(new OffscreenCanvas(0, 2))"), "InvalidStateError");
    assert_eq!(one("of({})"), "TypeError");
    assert_eq!(one("of(c, 0, 0, 0, 1)"), "RangeError");
    assert_eq!(one("of(c, { resizeWidth: 0 })"), "InvalidStateError");
    assert_eq!(
        of("of(c, 10, 5, 20, 30)"),
        (
            "20,30".to_owned(),
            "(20, 30): picture [10.0, 5.0, 20.0, 30.0] [0.0, 0.0, 20.0, 30.0] \
             with [0, 0, 0, 0] 1 source-over"
                .to_owned()
        )
    );
    // From the other side, and the side that is not said.
    assert_eq!(
        of("of(c, 30, 35, -20, -30, { resizeHeight: 15 })"),
        (
            "10,15".to_owned(),
            "(10, 15): picture [10.0, 5.0, 20.0, 30.0] [0.0, 0.0, 10.0, 15.0] \
             with [0, 0, 0, 0] 1 source-over"
                .to_owned()
        )
    );
}

#[test]
fn pictures_are_copied_with_what_they_are_in() {
    let mut p = canvas();
    let js = "var got; createImageBitmap(new ImageData(2, 1)).then(b => {\
                let i = new ImageData(new Uint8ClampedArray([1, 2, 3, 4]), 1);\
                let copy = structuredClone({ b, i });\
                let given = structuredClone([b], { transfer: [b] });\
                let shut = []; for (let f of [() => x.drawImage(b, 0, 0), () => structuredClone(b)])\
                  try { f(); shut.push('drawn') } catch (e) { shut.push(e.name) }\
                given[0].close();\
                got = [copy.b.width, copy.i.data.join('/'), copy.i.data === i.data, b.width,\
                  given[0].height, shut].join() }); 0";
    p.run(js);
    while p.host.step() != px_script::Step::Idle {}
    assert_eq!(p.host.uncaught_errors(), Vec::<String>::new());
    assert_eq!(
        p.run("got"),
        "2,1/2/3/4,false,0,0,InvalidStateError,DataCloneError"
    );
}

#[test]
fn a_picture_of_another_site_stays_one() {
    let mut p = canvas();
    let js = "var got = []; let away = new Image(); away.src = 'https://other.test/a.png';\
              createImageBitmap(away, 0, 0, 1, 1).then(b => {\
                try { structuredClone(b) } catch (e) { got.push(e.name) }\
                x.drawImage(b, 0, 0);\
                try { c.toDataURL() } catch (e) { got.push(e.name) } }); 0";
    p.run(js);
    while p.host.step() != px_script::Step::Idle {}
    assert_eq!(p.run("got.join()"), "DataCloneError,SecurityError");
}

/// Pictures are large, and the collector sees only the small object that script has of one.
#[test]
fn pictures_that_nobody_holds_go() {
    let mut p = canvas();
    p.run("var kept; for (let i = 0; i < 9; i++) createImageBitmap(new ImageData(2000, 2)).then(b => kept = b); 0");
    while p.host.step() != px_script::Step::Idle {}
    let there = |p: &Page| {
        p.pictures
            .borrow()
            .iter()
            .filter(|w| w.strong_count() > 0)
            .count()
    };
    assert_eq!(there(&p), 9);
    p.run(
        "for (let i = 0; i < 5; i++) createImageBitmap(new Blob([new Uint8Array([255, 255])]), \
           { resizeWidth: 2000, resizeHeight: 2000 }); 0",
    );
    while p.host.step() != px_script::Step::Idle {}
    p.run("setTimeout(() => 0); 0");
    while p.host.step() != px_script::Step::Idle {}
    assert!(there(&p) <= 2, "{}", there(&p));
    assert_eq!(p.run("kept.width"), "2000");
}
