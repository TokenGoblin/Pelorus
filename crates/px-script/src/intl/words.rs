//! What money, units, places and languages are called in English.

pub(crate) struct Currency {
    pub code: &'static str,
    /// What it is written with among others; empty for its code.
    pub symbol: &'static str,
    pub narrow: &'static str,
    pub one: &'static str,
    pub many: &'static str,
}

const fn money(
    code: &'static str,
    symbol: &'static str,
    narrow: &'static str,
    one: &'static str,
    many: &'static str,
) -> Currency {
    Currency {
        code,
        symbol,
        narrow,
        one,
        many,
    }
}

const CURRENCIES: &[Currency] = &[
    money("AED", "", "", "UAE dirham", "UAE dirhams"),
    money("ARS", "", "$", "Argentine peso", "Argentine pesos"),
    money("AUD", "A$", "$", "Australian dollar", "Australian dollars"),
    money("BGN", "", "", "Bulgarian lev", "Bulgarian leva"),
    money("BHD", "", "", "Bahraini dinar", "Bahraini dinars"),
    money("BRL", "R$", "R$", "Brazilian real", "Brazilian reals"),
    money("CAD", "CA$", "$", "Canadian dollar", "Canadian dollars"),
    money("CHF", "", "", "Swiss franc", "Swiss francs"),
    money("CLP", "", "$", "Chilean peso", "Chilean pesos"),
    money("CNY", "CN¥", "¥", "Chinese yuan", "Chinese yuan"),
    money("COP", "", "$", "Colombian peso", "Colombian pesos"),
    money("CZK", "", "Kč", "Czech koruna", "Czech korunas"),
    money("DKK", "", "kr", "Danish krone", "Danish kroner"),
    money("EGP", "", "E£", "Egyptian pound", "Egyptian pounds"),
    money("EUR", "€", "€", "euro", "euros"),
    money("GBP", "£", "£", "British pound", "British pounds"),
    money("HKD", "HK$", "$", "Hong Kong dollar", "Hong Kong dollars"),
    money("HUF", "", "Ft", "Hungarian forint", "Hungarian forints"),
    money("IDR", "", "Rp", "Indonesian rupiah", "Indonesian rupiahs"),
    money("ILS", "₪", "₪", "Israeli new shekel", "Israeli new shekels"),
    money("INR", "₹", "₹", "Indian rupee", "Indian rupees"),
    money("ISK", "", "kr", "Icelandic króna", "Icelandic krónur"),
    money("JOD", "", "", "Jordanian dinar", "Jordanian dinars"),
    money("JPY", "¥", "¥", "Japanese yen", "Japanese yen"),
    money("KRW", "₩", "₩", "South Korean won", "South Korean won"),
    money("KWD", "", "", "Kuwaiti dinar", "Kuwaiti dinars"),
    money("MXN", "MX$", "$", "Mexican peso", "Mexican pesos"),
    money("MYR", "", "RM", "Malaysian ringgit", "Malaysian ringgits"),
    money("NOK", "", "kr", "Norwegian krone", "Norwegian kroner"),
    money(
        "NZD",
        "NZ$",
        "$",
        "New Zealand dollar",
        "New Zealand dollars",
    ),
    money("OMR", "", "", "Omani rial", "Omani rials"),
    money("PEN", "", "", "Peruvian sol", "Peruvian soles"),
    money("PHP", "₱", "₱", "Philippine peso", "Philippine pesos"),
    money("PLN", "", "zł", "Polish zloty", "Polish zlotys"),
    money("QAR", "", "", "Qatari riyal", "Qatari riyals"),
    money("RON", "", "lei", "Romanian leu", "Romanian lei"),
    money("RSD", "", "", "Serbian dinar", "Serbian dinars"),
    money("RUB", "", "₽", "Russian ruble", "Russian rubles"),
    money("SAR", "", "", "Saudi riyal", "Saudi riyals"),
    money("SEK", "", "kr", "Swedish krona", "Swedish kronor"),
    money("SGD", "", "$", "Singapore dollar", "Singapore dollars"),
    money("THB", "", "฿", "Thai baht", "Thai baht"),
    money("TRY", "", "₺", "Turkish lira", "Turkish Lira"),
    money("TWD", "NT$", "$", "New Taiwan dollar", "New Taiwan dollars"),
    money("UAH", "", "₴", "Ukrainian hryvnia", "Ukrainian hryvnias"),
    money("USD", "$", "$", "US dollar", "US dollars"),
    money("VND", "₫", "₫", "Vietnamese dong", "Vietnamese dong"),
    money("ZAR", "", "R", "South African rand", "South African rand"),
];

pub(crate) fn currency(code: &str) -> Option<&'static Currency> {
    CURRENCIES.iter().find(|c| c.code == code)
}

pub(crate) fn currencies() -> impl Iterator<Item = &'static str> {
    CURRENCIES.iter().map(|c| c.code)
}

pub(crate) fn currency_name(code: &str, one: bool) -> String {
    match currency(code) {
        Some(c) if one => c.one,
        Some(c) => c.many,
        None => code,
    }
    .to_owned()
}

/// Its name by itself, which is a title: `US Dollar`.
pub(crate) fn currency_title(code: &str) -> Option<String> {
    if code == "AED" {
        return Some("United Arab Emirates Dirham".to_owned());
    }
    let mut out = String::new();
    for c in currency(code)?.one.chars() {
        if out.is_empty() || out.ends_with([' ', '(']) {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// How many digits its small change has (ISO 4217).
pub(crate) fn minor_digits(code: &str) -> u32 {
    match code {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX"
        | "UYI" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        "CLF" | "UYW" => 4,
        _ => 2,
    }
}

pub(crate) struct Unit {
    pub name: &'static str,
    pub one: &'static str,
    pub many: &'static str,
    pub short: &'static str,
    /// For more than one, when that is another.
    pub shorts: &'static str,
    pub narrow: &'static str,
}

const fn unit_(
    name: &'static str,
    one: &'static str,
    many: &'static str,
    short: &'static str,
    shorts: &'static str,
    narrow: &'static str,
) -> Unit {
    Unit {
        name,
        one,
        many,
        short,
        shorts,
        narrow,
    }
}

/// The units a page may ask for (ECMA-402, "Sanctioned single unit identifiers").
const UNITS: &[Unit] = &[
    unit_("acre", "acre", "acres", "ac", "", "ac"),
    unit_("bit", "bit", "bits", "bit", "", "bit"),
    unit_("byte", "byte", "bytes", "byte", "", "B"),
    unit_(
        "celsius",
        "degree Celsius",
        "degrees Celsius",
        "°C",
        "",
        "°C",
    ),
    unit_("centimeter", "centimeter", "centimeters", "cm", "", "cm"),
    unit_("day", "day", "days", "day", "days", "d"),
    unit_("degree", "degree", "degrees", "deg", "", "°"),
    unit_(
        "fahrenheit",
        "degree Fahrenheit",
        "degrees Fahrenheit",
        "°F",
        "",
        "°",
    ),
    unit_(
        "fluid-ounce",
        "fluid ounce",
        "fluid ounces",
        "fl oz",
        "",
        "fl oz",
    ),
    unit_("foot", "foot", "feet", "ft", "", "′"),
    unit_("gallon", "gallon", "gallons", "gal", "", "gal"),
    unit_("gigabit", "gigabit", "gigabits", "Gb", "", "Gb"),
    unit_("gigabyte", "gigabyte", "gigabytes", "GB", "", "GB"),
    unit_("gram", "gram", "grams", "g", "", "g"),
    unit_("hectare", "hectare", "hectares", "ha", "", "ha"),
    unit_("hour", "hour", "hours", "hr", "", "h"),
    unit_("inch", "inch", "inches", "in", "", "″"),
    unit_("kilobit", "kilobit", "kilobits", "kb", "", "kb"),
    unit_("kilobyte", "kilobyte", "kilobytes", "kB", "", "kB"),
    unit_("kilogram", "kilogram", "kilograms", "kg", "", "kg"),
    unit_("kilometer", "kilometer", "kilometers", "km", "", "km"),
    unit_("liter", "liter", "liters", "L", "", "L"),
    unit_("megabit", "megabit", "megabits", "Mb", "", "Mb"),
    unit_("megabyte", "megabyte", "megabytes", "MB", "", "MB"),
    unit_("meter", "meter", "meters", "m", "", "m"),
    unit_("microsecond", "microsecond", "microseconds", "μs", "", "μs"),
    unit_("mile", "mile", "miles", "mi", "", "mi"),
    unit_(
        "mile-scandinavian",
        "mile-scandinavian",
        "miles-scandinavian",
        "smi",
        "",
        "smi",
    ),
    unit_("milliliter", "milliliter", "milliliters", "mL", "", "mL"),
    unit_("millimeter", "millimeter", "millimeters", "mm", "", "mm"),
    unit_("millisecond", "millisecond", "milliseconds", "ms", "", "ms"),
    unit_("minute", "minute", "minutes", "min", "", "m"),
    unit_("month", "month", "months", "mth", "mths", "m"),
    unit_("nanosecond", "nanosecond", "nanoseconds", "ns", "", "ns"),
    unit_("ounce", "ounce", "ounces", "oz", "", "oz"),
    unit_("percent", "percent", "percent", "%", "", "%"),
    unit_("petabyte", "petabyte", "petabytes", "PB", "", "PB"),
    unit_("pound", "pound", "pounds", "lb", "", "#"),
    unit_("second", "second", "seconds", "sec", "", "s"),
    unit_("stone", "stone", "stones", "st", "", "st"),
    unit_("terabit", "terabit", "terabits", "Tb", "", "Tb"),
    unit_("terabyte", "terabyte", "terabytes", "TB", "", "TB"),
    unit_("week", "week", "weeks", "wk", "wks", "w"),
    unit_("yard", "yard", "yards", "yd", "", "yd"),
    unit_("year", "year", "years", "yr", "yrs", "y"),
];

pub(crate) fn unit(name: &str) -> Option<&'static Unit> {
    UNITS.iter().find(|u| u.name == name)
}

pub(crate) fn units() -> impl Iterator<Item = &'static str> {
    UNITS.iter().map(|u| u.name)
}

/// Whether it is a unit, or one per another.
pub(crate) fn is_unit(name: &str) -> bool {
    match name.split_once("-per-") {
        Some((a, b)) => unit(a).is_some() && unit(b).is_some(),
        None => unit(name).is_some(),
    }
}

const REGIONS: &[(&str, &str)] = &[
    ("AE", "United Arab Emirates"),
    ("AR", "Argentina"),
    ("AT", "Austria"),
    ("AU", "Australia"),
    ("BE", "Belgium"),
    ("BG", "Bulgaria"),
    ("BR", "Brazil"),
    ("CA", "Canada"),
    ("CH", "Switzerland"),
    ("CL", "Chile"),
    ("CN", "China"),
    ("CO", "Colombia"),
    ("CR", "Costa Rica"),
    ("CY", "Cyprus"),
    ("CZ", "Czechia"),
    ("DE", "Germany"),
    ("DK", "Denmark"),
    ("DO", "Dominican Republic"),
    ("EC", "Ecuador"),
    ("EE", "Estonia"),
    ("EG", "Egypt"),
    ("ES", "Spain"),
    ("EU", "European Union"),
    ("FI", "Finland"),
    ("FR", "France"),
    ("GB", "United Kingdom"),
    ("GR", "Greece"),
    ("GT", "Guatemala"),
    ("HK", "Hong Kong SAR China"),
    ("HR", "Croatia"),
    ("HU", "Hungary"),
    ("ID", "Indonesia"),
    ("IE", "Ireland"),
    ("IL", "Israel"),
    ("IN", "India"),
    ("IS", "Iceland"),
    ("IT", "Italy"),
    ("JP", "Japan"),
    ("KR", "South Korea"),
    ("KW", "Kuwait"),
    ("LT", "Lithuania"),
    ("LU", "Luxembourg"),
    ("LV", "Latvia"),
    ("MT", "Malta"),
    ("MX", "Mexico"),
    ("MY", "Malaysia"),
    ("NL", "Netherlands"),
    ("NO", "Norway"),
    ("NZ", "New Zealand"),
    ("PA", "Panama"),
    ("PE", "Peru"),
    ("PH", "Philippines"),
    ("PL", "Poland"),
    ("PR", "Puerto Rico"),
    ("PT", "Portugal"),
    ("QA", "Qatar"),
    ("RO", "Romania"),
    ("RS", "Serbia"),
    ("RU", "Russia"),
    ("SA", "Saudi Arabia"),
    ("SE", "Sweden"),
    ("SG", "Singapore"),
    ("SI", "Slovenia"),
    ("SK", "Slovakia"),
    ("TH", "Thailand"),
    ("TR", "Türkiye"),
    ("TW", "Taiwan"),
    ("UA", "Ukraine"),
    ("US", "United States"),
    ("UY", "Uruguay"),
    ("VN", "Vietnam"),
    ("ZA", "South Africa"),
];

const LANGUAGES: &[(&str, &str)] = &[
    ("ar", "Arabic"),
    ("bg", "Bulgarian"),
    ("ca", "Catalan"),
    ("cs", "Czech"),
    ("da", "Danish"),
    ("de", "German"),
    ("el", "Greek"),
    ("en", "English"),
    ("es", "Spanish"),
    ("et", "Estonian"),
    ("fi", "Finnish"),
    ("fr", "French"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("hr", "Croatian"),
    ("hu", "Hungarian"),
    ("id", "Indonesian"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("lt", "Lithuanian"),
    ("lv", "Latvian"),
    ("ms", "Malay"),
    ("nb", "Norwegian Bokmål"),
    ("nl", "Dutch"),
    ("no", "Norwegian"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("sr", "Serbian"),
    ("sv", "Swedish"),
    ("th", "Thai"),
    ("tr", "Turkish"),
    ("uk", "Ukrainian"),
    ("vi", "Vietnamese"),
    ("zh", "Chinese"),
];

const SCRIPTS: &[(&str, &str)] = &[
    ("Arab", "Arabic"),
    ("Cyrl", "Cyrillic"),
    ("Grek", "Greek"),
    ("Hans", "Simplified Han"),
    ("Hant", "Traditional Han"),
    ("Hebr", "Hebrew"),
    ("Jpan", "Japanese"),
    ("Kore", "Korean"),
    ("Latn", "Latin"),
];

fn named(all: &[(&str, &'static str)], code: &str) -> Option<&'static str> {
    all.iter().find(|n| n.0 == code).map(|n| n.1)
}

pub(crate) fn region(code: &str) -> Option<&'static str> {
    named(REGIONS, code)
}

pub(crate) fn language(code: &str) -> Option<&'static str> {
    named(LANGUAGES, code)
}

pub(crate) fn script(code: &str) -> Option<&'static str> {
    named(SCRIPTS, code)
}
