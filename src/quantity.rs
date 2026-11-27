const VULGAR_FRACTIONS: [(char, i64, i64); 15] = [
    ('½', 1, 2),
    ('⅓', 1, 3),
    ('⅔', 2, 3),
    ('¼', 1, 4),
    ('¾', 3, 4),
    ('⅕', 1, 5),
    ('⅖', 2, 5),
    ('⅗', 3, 5),
    ('⅘', 4, 5),
    ('⅙', 1, 6),
    ('⅚', 5, 6),
    ('⅛', 1, 8),
    ('⅜', 3, 8),
    ('⅝', 5, 8),
    ('⅞', 7, 8),
];

#[derive(Debug, Clone, Copy, PartialEq)]
struct Fraction {
    num: i64,
    den: i64,
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 {
        a.abs()
    } else {
        gcd(b, a % b)
    }
}

impl Fraction {
    fn new(num: i64, den: i64) -> Option<Self> {
        if den == 0 {
            return None;
        }
        let g = gcd(num, den).max(1);
        Some(Self {
            num: num / g,
            den: den / g,
        })
    }

    fn checked_add(self, other: Self) -> Option<Self> {
        let num = self
            .num
            .checked_mul(other.den)?
            .checked_add(other.num.checked_mul(self.den)?)?;
        Self::new(num, self.den.checked_mul(other.den)?)
    }

    fn format(self) -> String {
        let whole = self.num / self.den;
        let rem = self.num % self.den;
        if rem == 0 {
            return whole.to_string();
        }
        let glyph = VULGAR_FRACTIONS
            .iter()
            .find(|(_, n, d)| *n == rem && *d == self.den)
            .map(|(glyph, _, _)| *glyph);
        match glyph {
            Some(glyph) if whole == 0 => glyph.to_string(),
            Some(glyph) => format!("{whole}{glyph}"),
            None => {
                let decimal = format!("{:.2}", self.num as f64 / self.den as f64);
                decimal
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_string()
            }
        }
    }
}

fn parse_decimal(token: &str) -> Option<Fraction> {
    let (int, frac) = token.split_once('.').unwrap_or((token, ""));
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    let digits = format!("{int}{frac}");
    if !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let den = 10i64.checked_pow(u32::try_from(frac.len()).ok()?)?;
    Fraction::new(digits.parse().ok()?, den)
}

fn parse_term(token: &str) -> Option<Fraction> {
    if let Some((num, den)) = token.split_once('/') {
        return Fraction::new(num.parse().ok()?, den.parse().ok()?);
    }
    let mut chars = token.chars();
    let last = chars.next_back()?;
    match VULGAR_FRACTIONS.iter().find(|(glyph, _, _)| *glyph == last) {
        Some(&(_, num, den)) => {
            let vulgar = Fraction::new(num, den)?;
            let whole = chars.as_str();
            if whole.is_empty() {
                Some(vulgar)
            } else {
                parse_decimal(whole)?.checked_add(vulgar)
            }
        }
        None => parse_decimal(token),
    }
}

fn is_number_char(c: char) -> bool {
    c.is_ascii_digit() || c == '.' || c == '/' || VULGAR_FRACTIONS.iter().any(|(g, _, _)| *g == c)
}

fn parse(quantity: &str) -> Option<(Fraction, &str)> {
    let mut total: Option<Fraction> = None;
    let mut rest = quantity.trim_start();
    loop {
        let end = rest.find(|c| !is_number_char(c)).unwrap_or(rest.len());
        if end == 0 {
            break;
        }
        let term = parse_term(&rest[..end])?;
        total = Some(match total {
            Some(total) => total.checked_add(term)?,
            None => term,
        });
        rest = rest[end..].trim_start();
    }
    let unit = rest.trim();
    let unit_ok = unit.is_empty() || unit.starts_with(char::is_alphabetic);
    unit_ok.then_some((total?, unit))
}

enum Part<'a> {
    Sum(Fraction, &'a str),
    Text(&'a str),
}

pub fn combine<'a>(quantities: impl IntoIterator<Item = &'a str>) -> String {
    let mut parts: Vec<Part> = Vec::new();
    for quantity in quantities.into_iter().map(str::trim) {
        if quantity.is_empty() {
            continue;
        }
        let Some((amount, unit)) = parse(quantity) else {
            parts.push(Part::Text(quantity));
            continue;
        };
        let existing = parts.iter_mut().find_map(|part| match part {
            Part::Sum(total, u) if u.eq_ignore_ascii_case(unit) => Some(total),
            _ => None,
        });
        match existing.and_then(|total| total.checked_add(amount).map(|sum| (total, sum))) {
            Some((total, sum)) => *total = sum,
            None => parts.push(Part::Sum(amount, unit)),
        }
    }
    parts
        .iter()
        .map(|part| match part {
            Part::Sum(amount, "") => amount.format(),
            Part::Sum(amount, unit) => format!("{} {unit}", amount.format()),
            Part::Text(text) => text.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(quantities: &[&str]) -> String {
        combine(quantities.iter().copied())
    }

    #[test]
    fn matching_units_are_summed() {
        assert_eq!(sum(&["20 g", "20 g"]), "40 g");
        assert_eq!(sum(&["600 g", "600 G"]), "1200 g");
        assert_eq!(sum(&["2", "3"]), "5");
        assert_eq!(sum(&["20g", "20 g"]), "40 g");
    }

    #[test]
    fn vulgar_and_slash_fractions_are_summed() {
        assert_eq!(sum(&["½", "½"]), "1");
        assert_eq!(sum(&["½", "¼"]), "¾");
        assert_eq!(sum(&["1 ½ cups", "1/2 cups"]), "2 cups");
        assert_eq!(sum(&["1½ tsp", "1 tsp"]), "2½ tsp");
        assert_eq!(sum(&["1/3", "1/5"]), "0.53");
        assert_eq!(sum(&["0.5 kg", "0.25 kg"]), "¾ kg");
    }

    #[test]
    fn unsummable_quantities_are_joined() {
        assert_eq!(sum(&["zest", "zest"]), "zest + zest");
        assert_eq!(sum(&["20 g", "1 cup", "20 g"]), "40 g + 1 cup");
        assert_eq!(
            sum(&["1-2 cloves", "1-2 cloves"]),
            "1-2 cloves + 1-2 cloves"
        );
    }

    #[test]
    fn empty_quantities_are_ignored() {
        assert_eq!(sum(&["", " "]), "");
        assert_eq!(sum(&["", "2"]), "2");
    }
}
