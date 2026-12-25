//! Letters that keys have by numbers of their own, from before X11 took those of Unicode, and
//! what an accent makes of the letter that is typed after it. Both are lists of the X Window
//! System (`keysymdef.h`, and `Compose` for UTF-8), without what no keyboard has.

/// The letters of a set, from this number on. A zero is none.
const SETS: [(u32, &str); 14] = [
    // Latin 2.
    (
        0x1a1,
        "Ą˘Ł\0ĽŚ\0\0ŠŞŤŹ\0ŽŻ\0ą˛ł\0ľśˇ\0šşťź˝žżŔ\0\0Ă\0ĹĆ\0Č\0Ę\0Ě\0\0ĎĐŃŇ\0\0Ő\0\0ŘŮ\0Ű\0\0Ţ\
        \0ŕ\0\0ă\0ĺć\0č\0ę\0ě\0\0ďđńň\0\0ő\0\0řů\0ű\0\0ţ˙",
    ),
    // Latin 3.
    (
        0x2a1,
        "Ħ\0\0\0\0Ĥ\0\0İ\0ĞĴ\0\0\0\0ħ\0\0\0\0ĥ\0\0ı\0ğĵ\0\0\0\0\0\0\0\0ĊĈ\0\0\0\0\0\0\0\0\0\0\
        \0\0\0\0Ġ\0\0Ĝ\0\0\0\0ŬŜ\0\0\0\0\0\0ċĉ\0\0\0\0\0\0\0\0\0\0\0\0\0\0ġ\0\0ĝ\0\0\0\0ŭŝ",
    ),
    // Latin 4.
    (
        0x3a2,
        "ĸŖ\0ĨĻ\0\0\0ĒĢŦ\0\0\0\0\0\0ŗ\0ĩļ\0\0\0ēģŧŊ\0ŋĀ\0\0\0\0\0\0Į\0\0\0\0Ė\0\0Ī\0ŅŌĶ\0\0\0\
        \0\0Ų\0\0\0ŨŪ\0ā\0\0\0\0\0\0į\0\0\0\0ė\0\0ī\0ņōķ\0\0\0\0\0ų\0\0\0ũū",
    ),
    // Katakana.
    (
        0x47e,
        "‾\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0。「」、・ヲァ\
        ィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミム\
        メモヤユヨラリルレロワン゛゜",
    ),
    // Arabic.
    (
        0x5ac,
        "،\0\0\0\0\0\0\0\0\0\0\0\0\0\0\u{61b}\0\0\0\u{61f}\0\u{621}\u{622}\u{623}\u{624}\
        \u{625}\u{626}\u{627}\u{628}\u{629}\u{62a}\u{62b}\u{62c}\u{62d}\u{62e}\u{62f}\u{630}\
        \u{631}\u{632}\u{633}\u{634}\u{635}\u{636}\u{637}\u{638}\u{639}\u{63a}\0\0\0\0\0\
        \u{640}\u{641}\u{642}\u{643}\u{644}\u{645}\u{646}\u{647}\u{648}\u{649}\u{64a}\u{64b}\
        \u{64c}\u{64d}\u{64e}\u{64f}\u{650}\u{651}\u{652}",
    ),
    // Cyrillic.
    (
        0x6a1,
        "ђѓёєѕіїјљњћќґўџ№ЂЃЁЄЅІЇЈЉЊЋЌҐЎЏюабцдефгхийклмнопярстужвьызшэщчъЮАБЦДЕФГХИЙКЛМНОПЯРСТ\
        УЖВЬЫЗШЭЩЧЪ",
    ),
    // Greek.
    (
        0x7a1,
        "ΆΈΉΊΪ\0ΌΎΫ\0Ώ\0\0΅―\0άέήίϊΐόύϋΰώ\0\0\0\0\0ΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣ\0ΤΥΦΧΨΩ\0\0\0\0\0\0\0αβ\
        γδεζηθικλμνξοπρσςτυφχψω",
    ),
    // Signs of mathematics.
    (
        0x8a1,
        "⎷┌─⌠⌡│⎡⎣⎤⎦⎛⎝⎞⎠⎨⎬\0\0\0\0\0\0\0\0\0\0\0≤≠≥∫∴∝∞\0\0∇\0\0∼≃\0\0\0⇔⇒≡\0\0\0\0\0\0√\0\0\0\
        ⊂⊃∩∪∧∨\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0∂\0\0\0\0\0\0ƒ\0\0\0\0←↑→↓",
    ),
    // Signs of print.
    (
        0xaa1,
        "\u{2003}\u{2002}\u{2004}\u{2005}\u{2007}\u{2008}\u{2009}\u{200a}—–\0␣\0…‥⅓⅔⅕⅖⅗⅘⅙⅚℅\0\
        \0‒⟨.⟩\0\0\0\0⅛⅜⅝⅞\0\0™☓\0◁▷○▯‘’“”℞‰′″\0✝\0▬◀▶●▮◦▫▭△▽☆•▪▲▼☜☞♣♦♥\0✠†‡✓✗♯♭♂♀☎⌕℗‸‚„",
    ),
    // Hebrew.
    (
        0xcdf,
        "‗\u{5d0}\u{5d1}\u{5d2}\u{5d3}\u{5d4}\u{5d5}\u{5d6}\u{5d7}\u{5d8}\u{5d9}\u{5da}\
        \u{5db}\u{5dc}\u{5dd}\u{5de}\u{5df}\u{5e0}\u{5e1}\u{5e2}\u{5e3}\u{5e4}\u{5e5}\u{5e6}\
        \u{5e7}\u{5e8}\u{5e9}\u{5ea}",
    ),
    // Thai.
    (
        0xda1,
        "กขฃคฅฆงจฉชซฌญฎฏฐฑฒณดตถทธนบปผฝพฟภมยรฤลฦวศษสหฬอฮฯะ\u{e31}าำ\u{e34}\u{e35}\u{e36}\
        \u{e37}\u{e38}\u{e39}\u{e3a}\0\0\0\u{e3e}฿เแโใไๅๆ\u{e47}\u{e48}\u{e49}\u{e4a}\u{e4b}\
        \u{e4c}\u{e4d}\0\0๐๑๒๓๔๕๖๗๘๙",
    ),
    // Hangul.
    (
        0xea1,
        "ㄱㄲㄳㄴㄵㄶㄷㄸㄹㄺㄻㄼㄽㄾㄿㅀㅁㅂㅃㅄㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎㅏㅐㅑㅒㅓㅔㅕㅖㅗㅘㅙㅚ\
        ㅛㅜㅝㅞㅟㅠㅡㅢㅣᆨᆩᆪᆫᆬᆭᆮᆯᆰᆱᆲᆳᆴᆵᆶᆷᆸᆹᆺᆻᆼᆽᆾᆿᇀᇁᇂㅭㅱㅸㅿㆁㆄㆆㆍㆎᇫᇰᇹ\0\0\0\0₩",
    ),
    // Latin 9.
    (0x13bc, "ŒœŸ"),
    // Money.
    (0x20ac, "€"),
];

/// The letter of one of the older numbers.
pub fn letter(number: u32) -> Option<char> {
    let (first, all) = SETS.iter().rev().find(|(first, _)| *first <= number)?;
    let n = usize::try_from(number - first).ok()?;
    all.chars().nth(n).filter(|c| *c != '\0')
}

/// An accent, by the number of its key, how it is by itself, and what it makes: a letter, and that
/// letter with it, and so on.
const ACCENTS: [(u32, char, &str); 33] = [
    // grave.
    (
        0xfe50,
        '`',
        "AÀEÈIÌOÒUÙaàeèiìoòuùÜǛüǜNǸnǹЕЀИЍеѐиѝĒḔēḕŌṐōṑWẀwẁÂẦâầĂẰăằÊỀêềÔỒôồƠỜơờƯỪưừYỲyỳαὰεὲηὴιὶ\
        οὸυὺωὼΑᾺΕῈΗῊΙῚΥῪΟῸΩῺVǛvǜ",
    ),
    // acute.
    (
        0xfe51,
        '\'',
        "AÁEÉIÍOÓUÚYÝaáeéiíoóuúyýCĆcćLĹlĺNŃnńRŔrŕSŚsśZŹzźÜǗüǘGǴgǵÅǺåǻÆǼæǽØǾøǿΑΆΕΈΗΉΙΊΟΌΥΎΩΏαά\
        εέηήιίοόυύωώГЃКЌгѓкќÇḈçḉĒḖēḗÏḮïḯKḰkḱMḾmḿÕṌõṍŌṒōṓPṔpṕŨṸũṹWẂwẃÂẤâấĂẮăắÊẾêếÔỐôốƠỚơớƯỨưứ\
        VǗvǘ",
    ),
    // circumflex.
    (
        0xfe52,
        '^',
        ".·1¹1¹2²2²3³3³AÂEÊIÎOÔUÛaâeêiîoôuûCĈcĉGĜgĝHĤhĥJĴjĵSŜsŝWŴwŵYŶyŷZẐzẑẸỆẹệỌỘọộ0⁰0⁰4⁴4⁴5⁵\
        5⁵6⁶6⁶7⁷7⁷8⁸8⁸9⁹9⁹+⁺+⁺-⁻−⁻=⁼=⁼(⁽)⁾一㆒二㆓三㆔四㆕上㆖中㆗下㆘甲㆙乙㆚丙㆛丁㆜天㆝地\
        ㆞人㆟ÁẤáấÀẦàầÃẪãẫÉẾéếÈỀèềẼỄẽễÓỐóốÒỒòồÕỖõỗ",
    ),
    // tilde.
    (
        0xfe53,
        '~',
        "AÃNÑOÕaãnñoõIĨiĩUŨuũVṼvṽÂẪâẫĂẴăẵEẼeẽÊỄêễÔỖôỗƠỠơỡƯỮưữYỸyỹαᾶηῆιῖυῦωῶÓṌóṍÖṎöṏÚṸúṹ=≃<≲>≳",
    ),
    // macron.
    (
        0xfe54,
        '¯',
        "AĀaāEĒeēIĪiīOŌoōUŪuūÜǕüǖÄǞäǟȦǠȧǡÆǢæǣÖȪöȫÕȬõȭYȲyȳИӢиӣУӮуӯGḠgḡḶḸḷḹṚṜṛṝαᾱΑᾹιῑΙῙυῡΥῩÉḖéḗ\
        ÈḔèḕÓṒóṓÒṐòṑVǕvǖ",
    ),
    // breve.
    (
        0xfe55,
        '˘',
        "AĂaăEĔeĕGĞgğIĬiĭOŎoŏUŬuŭУЎИЙийуўЖӁжӂАӐаӑЕӖеӗαᾰΑᾸιῐΙῘυῠΥῨÁẮáắÀẰàằÃẴãẵ",
    ),
    // abovedot.
    (
        0xfe56,
        '˙',
        "CĊcċEĖeėGĠgġIİiıZŻzżAȦaȧOȮoȯBḂbḃDḊdḋFḞfḟHḢhḣMṀmṁNṄnṅPṖpṗRṘrṙSṠsṡŚṤśṥŠṦšṧṢṨṣṩTṪtṫWẆwẇ\
        XẊxẋYẎyẏſẛjȷLĿlŀ",
    ),
    // diaeresis.
    (
        0xfe57,
        '\"',
        "AÄEËIÏOÖUÜaäeëiïoöuüyÿYŸ´\u{344}'\u{344}ΙΪΥΫιϊυϋЕЁІЇеёіїАӒаӓӘӚәӛЖӜжӝЗӞзӟИӤиӥОӦоӧӨӪөӫ\
        ЭӬэӭУӰуӱЧӴчӵЫӸыӹHḦhḧÕṎõṏŪṺūṻWẄwẅXẌxẍtẗÍḮíḯÚǗúǘÙǛùǜ",
    ),
    // abovering.
    (0xfe58, '°', "AÅaåUŮuůwẘyẙÁǺáǻ"),
    // doubleacute.
    (0xfe59, '˝', "OŐoőUŰuűУӲуӳ"),
    // caron.
    (
        0xfe5a,
        'ˇ',
        "CČcčDĎdďEĚeěLĽlľNŇnňRŘrřSŠsšTŤtťZŽzžAǍaǎIǏiǐOǑoǒUǓuǔÜǙüǚGǦgǧKǨkǩƷǮʒǯjǰHȞhȟ0₀1₁2₂3₃4₄\
        5₅6₆7₇8₈9₉+₊-₋=₌(₍)₎ǲǅVǙvǚ",
    ),
    // cedilla.
    (
        0xfe5b,
        '¸',
        "CÇcçGĢgģKĶkķLĻlļNŅnņRŖrŗSŞsşTŢtţEȨeȩDḐdḑHḨhḩĆḈćḉĔḜĕḝ",
    ),
    // ogonek.
    (0xfe5c, '˛', "AĄaąEĘeęIĮiįUŲuųOǪoǫ"),
    // iota.
    (0xfe5d, 'ͺ', "αᾳΑᾼηῃΗῌωῳΩῼ"),
    // voiced sound.
    (
        0xfe5e,
        '゛',
        "かがきぎくぐけげこごさざしじすずせぜそぞただちぢつづてでとどはばひびふぶへべほぼうゔ\
        ゝゞカガキギクグケゲコゴサザシジスズセゼソゾタダチヂツヅテデトドハバヒビフブヘベホボ\
        ウヴワヷヰヸヱヹヲヺヽヾ",
    ),
    // semivoiced sound.
    (0xfe5f, '゜', "はぱひぴふぷへぺほぽハパヒピフプヘペホポ"),
    // belowdot.
    (
        0xfe60,
        '\u{323}',
        "BḄbḅDḌdḍHḤhḥKḲkḳLḶlḷMṂmṃNṆnṇRṚrṛSṢsṣTṬtṭVṾvṿWẈwẉZẒzẓAẠaạÂẬâậĂẶăặEẸeẹÊỆêệIỊiịOỌoọÔỘôộ\
        ƠỢơợUỤuụƯỰưựYỴyỵ+⨥-⨪=⩦",
    ),
    // hook.
    (
        0xfe61,
        '\u{309}',
        "AẢaảÂẨâẩĂẲăẳEẺeẻÊỂêểIỈiỉOỎoỏÔỔôổƠỞơởUỦuủƯỬưửYỶyỷBƁbɓCƇcƈDƊdɗFƑfƒGƓgɠhɦKƘkƙMⱮmɱNƝnɲPƤ\
        pƥqʠrɼsʂəɚTƬtƭVƲvʋWⱲwⱳZȤzȥ",
    ),
    // horn.
    (0xfe62, '\u{31b}', "OƠoơUƯuưÓỚóớÒỜòờÚỨúứÙỪùừ"),
    // stroke.
    (
        0xfe63,
        '/',
        "OØoøDĐdđHĦhħLŁlłTŦtŧbƀIƗZƵzƶGǤgǥBɃiɨ2ƻ=≠AȺaⱥCȻcȼEɆeɇ>≯≥≱JɈjɉɩᵼȷɟ<≮≤≰ÓǾóǿPⱣpᵽRɌrɍUɄuʉ\
        YɎyɏ",
    ),
    // abovecomma.
    (0xfe64, '᾿', "αἀΑἈεἐΕἘηἠΗἨιἰΙἸοὀΟὈυὐωὠΩὨρῤ"),
    // abovereversedcomma.
    (0xfe65, '῾', "αἁΑἉεἑΕἙηἡΗἩιἱΙἹοὁΟὉυὑΥὙωὡΩὩρῥΡῬ"),
    // doublegrave.
    (0xfe66, '˵', "AȀaȁEȄeȅIȈiȉOȌoȍRȐrȑUȔuȕѴѶѵѷ"),
    // belowring.
    (0xfe67, '˳', "AḀaḁ|⫰"),
    // belowmacron.
    (0xfe68, 'ˍ', "BḆbḇDḎdḏKḴkḵLḺlḻNṈnṉRṞrṟTṮtṯZẔzẕhẖ"),
    // belowcircumflex.
    (0xfe69, '\u{32d}', "DḒdḓEḘeḙLḼlḽNṊnṋTṰtṱUṶuṷ"),
    // belowtilde.
    (0xfe6a, '˷', "EḚeḛIḬiḭUṴuṵ+⨦"),
    // belowbreve.
    (0xfe6b, '\u{32e}', "HḪhḫ"),
    // belowdiaeresis.
    (0xfe6c, '\u{324}', "UṲuṳ"),
    // invertedbreve.
    (0xfe6d, '\u{311}', "AȂaȃEȆeȇIȊiȋOȎoȏRȒrȓUȖuȗ"),
    // belowcomma.
    (0xfe6e, ',', "SȘsșTȚtț"),
    // currency.
    (
        0xfe6f,
        '¤',
        "A₳a\u{60b}B₱b฿C₡c¢Ç₵ç₵D₯d₫E₠e€F₣fƒG₲g₲H₴h₴I៛i\u{fdfc}K₭k₭L₤l£Mℳm₥N₦n₦O૱o௹P₧p₰r₢R₨S$s\
        ₪T₮t৳Þ৲þ৲U圓u元W₩w₩Y円y¥",
    ),
    // greek.
    (
        0xfe8c,
        'µ',
        "AΑaαBΒbβDΔdδEΕeεFΦfφGΓgγHΗhηIΙiιJΘjθKΚkκLΛlλMΜmμNΝnνOΟoοPΠpπQΧqχRΡrρSΣsσTΤtτUΥuυWΩwω\
        XΞxξYΨyψZΖzζ",
    ),
];

/// An accent that waits for its letter, or two of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accent {
    pub alone: char,
    makes: &'static str,
    /// The one that is put on after it.
    then: Option<&'static str>,
}

/// What an accent makes of a letter, if there is such a one.
fn made(makes: &str, letter: char) -> Option<char> {
    let mut pairs = makes.chars();
    while let (Some(plain), Some(with)) = (pairs.next(), pairs.next()) {
        if plain == letter {
            return Some(with);
        }
    }
    None
}

impl Accent {
    pub fn of(number: u32) -> Option<Accent> {
        let (_, alone, makes) = ACCENTS.iter().find(|(n, ..)| *n == number)?;
        Some(Accent {
            alone: *alone,
            makes,
            then: None,
        })
    }

    /// This one and another, which is typed after it. Not the same twice, nor three.
    pub fn with(self, other: Accent) -> Option<Accent> {
        let is_new = self.then.is_none() && self.makes != other.makes;
        is_new.then_some(Accent {
            then: Some(other.makes),
            ..self
        })
    }

    /// The letter with it on, if there is such a one. Of two, whichever goes on first.
    pub fn on(self, letter: char) -> Option<char> {
        let Some(then) = self.then else {
            return made(self.makes, letter);
        };
        let by = |first, second| made(first, letter).and_then(|c| made(second, c));
        by(self.makes, then).or_else(|| by(then, self.makes))
    }
}
