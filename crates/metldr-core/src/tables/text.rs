// MIT License
//
// Copyright (c) 2026 Context.dev
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

#[rustfmt::skip]
const INTL_TOTAL: &[&str] = &[
    "ara toplam", "celkem", "celkový součet", "delsumma", "endsumme", "genel toplam", "gesamt",
    "gesamtbetrag", "gesamtsumme", "i alt", "insgesamt", "kaikki yhteensä", "ogółem", "razem", "soma",
    "somme", "sous-total", "sous-totaux", "součet", "subtotaal", "suma", "suma total", "summa", "summe",
    "toplam", "toplamı", "totaal", "totaal generaal", "total général", "totale", "totales", "totali",
    "totalt", "totaux", "yhteensä", "zwischensumme", "úhrnem", "всего", "всього", "итог", "итого",
    "общий итог", "підсумок", "разом", "усього", "סה\"כ", "סה''כ", "סה׳׳כ", "סה״כ", "סך הכול", "סך הכל",
    "إجمالي", "اجمالي", "الإجمالي", "الاجمالي", "المجموع", "مجموع", "कुल", "कुल योग", "योग",
];
#[rustfmt::skip]
const INTL_TOTAL_END: &[&str] = &[
    "celkem", "gesamt", "i alt", "insgesamt", "ogółem", "razem", "toplam", "toplamı", "totaal",
    "totale", "totales", "totali", "totalt", "totaux", "yhteensä", "úhrnem", "всего", "всього", "итого",
    "разом", "усього", "الإجمالي", "المجموع",
];
#[rustfmt::skip]
const CJK_TOTAL: &[&str] = &[
    "共計", "共计", "合計", "合计", "小計", "小计", "总计", "総計", "總計", "소계", "총계", "합계",
];
#[rustfmt::skip]
const INTL_AVERAGE: &[&str] = &[
    "durchschnitt", "gemiddeld", "gemiddelde", "gennemsnit", "genomsnitt", "gjennomsnitt", "keskiarvo",
    "medelvärde", "mittelwert", "moyenne", "média", "ortalama", "promedio", "průměr", "średnia",
    "в среднем", "середнє", "среднее", "ממוצע", "المتوسط", "متوسط", "औसत",
];
#[rustfmt::skip]
const INTL_NOTE: &[&str] = &[
    "anmerkung", "anmerkungen", "anmärkning", "açıklama", "bronnen", "erläuterung", "fuente", "fuentes",
    "fussnote", "fußnote", "huomautus", "kaynak", "kaynaklar", "källa", "källor", "lähde", "lähteet",
    "observaciones", "observación", "opmerking", "poznámka", "poznámky", "quelle", "quellen", "uwaga",
    "uwagi", "źródła", "źródło", "джерела", "джерело", "источник", "источники", "примечание",
    "примечания", "примітка", "примітки", "הערה", "הערות", "מקור", "מקורות", "المصادر", "المصدر",
    "ملاحظات", "ملاحظة", "टिप्पणी", "स्रोत",
];
#[rustfmt::skip]
const INTL_NOTE_COLON: &[&str] = &[
    "anm", "bron", "fonte", "fontes", "hinweis", "hinweise", "huom", "kilde", "kilder", "merknad",
    "noot", "not", "nota", "notas", "notlar", "remarque", "remarques", "zdroj", "прим", "مصدر", "नोट",
    "來源", "備註", "出典", "出所", "备注", "来源", "注", "注記", "說明", "说明", "資料", "資料來源", "资料来源", "附注", "비고", "자료",
    "주", "출처",
];
#[rustfmt::skip]
const INTL_UNIT: &[&str] = &[
    "em milhares", "em milhões", "en miles", "en milliards", "en milliers", "en millions",
    "en millones", "in duizenden", "in migliaia", "in milioni", "in miljoenen", "in milliarden",
    "in millionen", "in mio", "in tausend", "in tsd", "kč", "k€", "migliaia di", "miles de",
    "milhares de", "milhões de", "milioni di", "miljoner", "miljoonaa", "millioner", "millones de",
    "milyar", "milyon", "mio", "mkr", "mld", "mln", "mrd", "m€", "teur", "tis", "tkr", "tsd", "tuhatta",
    "tusen", "tusinde", "tys", "t€", "zł", "грн", "млн", "млрд", "руб", "тис", "тыс", "באלפי",
    "במיליוני", "ש\"ח", "ש״ח", "ألف", "بالآلاف", "بالملايين", "مليون", "करोड़", "रुपये", "लाख",
];
#[rustfmt::skip]
const CJK_UNIT: &[&str] = &[
    "万元", "万円", "人民币", "亿元", "億円", "千元", "千円", "单位", "単位", "單位", "百万元", "百万円", "단위", "백만원", "억원", "천원",
];
#[rustfmt::skip]
const INTL_HEADER: &[&str] = &[
    "#", "%", "aantal", "address", "adı", "age", "aika", "alder", "alter", "alue", "amount", "anno",
    "année", "ano", "antal", "antall", "anzahl", "area", "arvo", "açıklama", "año", "başlık", "bedrag",
    "befolkning", "belopp", "beløb", "beløp", "beschreibung", "beskrivelse", "beskrivning", "betrag",
    "bezeichnung", "body", "brand", "bölge", "candidate", "cantidad", "categoria", "categorie",
    "category", "categoría", "catégorie", "cena", "change", "cidade", "città", "city", "ciudad",
    "class", "club", "code", "company", "count", "country", "czas", "date", "dato", "datum", "day",
    "descripción", "description", "descrizione", "descrição", "değer", "drużyna", "durum", "edad",
    "einwohner", "email", "equipe", "equipo", "ergebnis", "estado", "età", "fecha", "fiyat", "fläche",
    "from", "giocatore", "group", "gruppe", "height", "hinta", "hodnota", "hráč", "id", "idade", "ikä",
    "ilość", "imię", "importe", "importo", "inwoners", "isim", "item", "jaar", "jahr", "jméno",
    "jogador", "joueur", "joukkue", "jugador", "kategori", "kategorie", "kaupunki", "kausi", "kraj",
    "kuvaus", "kwota", "lag", "land", "leeftijd", "level", "liczba", "location", "ludność", "luokka",
    "maa", "mannschaft", "menge", "miasto", "miejsce", "miktar", "množství", "model", "montant",
    "month", "määrä", "město", "naam", "name", "namn", "navn", "nazwa", "nimi", "no", "no.", "nom",
    "nombre", "nome", "note", "notes", "nr.", "number", "n°", "název", "nüfus", "obyvatelstvo",
    "omschrijving", "opis", "oppervlakte", "oyuncu", "paese", "party", "pays", "país", "pelaaja",
    "percent", "period", "phone", "pisteet", "placering", "plassering", "player", "ploeg", "población",
    "poeng", "pontos", "popis", "popolazione", "population", "população", "pos", "positie", "position",
    "posizione", "posição", "powierzchnia", "poäng", "počet", "pořadí", "precio", "preis", "prezzo",
    "preço", "price", "prijs", "prix", "product", "puan", "puesto", "punkte", "punkty", "punten",
    "punti", "puntos", "päivämäärä", "qty", "quantidade", "quantity", "quantità", "quantité", "quelle",
    "rang", "rank", "rate", "regio", "region", "regione", "região", "región", "result", "resultado",
    "resultat", "risultato", "rok", "round", "rozloha", "région", "résultat", "saison", "sayı", "score",
    "season", "seizoen", "series", "sesong", "sezon", "sezóna", "sijoitus", "size", "sonuç", "soort",
    "source", "spelare", "speler", "spieler", "spiller", "squadra", "stad", "stadt", "stagione",
    "state", "stato", "status", "statut", "stav", "superficie", "säsong", "sæson", "süre", "sıra",
    "takım", "tarih", "team", "temporada", "temps", "tid", "tiempo", "tijd", "time", "tipo", "titel",
    "title", "titolo", "titre", "tittel", "to", "total", "tulos", "tutar", "typ", "type", "tytuł",
    "tyyppi", "título", "tür", "tým", "uitslag", "unit", "units", "valeur", "valor", "valore", "value",
    "verdi", "version", "ville", "vote", "votes", "vuosi", "väkiluku", "värde", "værdi", "výsledek",
    "věk", "waarde", "wartość", "weight", "wert", "wiek", "winner", "wynik", "yaş", "year", "yıl",
    "zawodnik", "zeit", "země", "âge", "ålder", "år", "équipe", "ülke", "čas", "částka", "şehir",
    "возраст", "время", "вік", "год", "город", "гравець", "дата", "значение", "значення", "игрок",
    "имя", "категория", "категорія", "количество", "команда", "країна", "кількість", "место", "місто",
    "місце", "назва", "название", "население", "населення", "опис", "описание", "очки", "площа",
    "площадь", "регион", "регіон", "результат", "рік", "сезон", "статус", "страна", "сума", "сумма",
    "тип", "цена", "ціна", "час", "ім'я", "імʼя", "אוכלוסייה", "אזור", "גיל", "זמן", "כותרת", "כמות",
    "מדינה", "מחיר", "מספר", "מקום", "נקודות", "סוג", "סטטוס", "סכום", "עונה", "עיר", "ערך", "קבוצה",
    "קטגוריה", "שחקן", "שטח", "שם", "שנה", "תאריך", "תוצאה", "תיאור", "الاسم", "التاريخ", "الحالة",
    "الدولة", "السعر", "السكان", "السنة", "العدد", "العمر", "العنوان", "الفئة", "الفريق", "القيمة",
    "الكمية", "اللاعب", "المبلغ", "المدينة", "المرتبة", "المساحة", "المنطقة", "الموسم", "النتيجة",
    "النقاط", "النوع", "الوصف", "الوقت", "आयु", "कीमत", "क्षेत्र", "क्षेत्रफल", "खिलाड़ी", "जनसंख्या",
    "टीम", "तिथि", "दिनांक", "देश", "नाम", "परिणाम", "प्रकार", "मात्रा", "मूल्य", "राशि", "वर्ष",
    "विवरण", "शहर", "शीर्षक", "श्रेणी", "संख्या", "समय", "साल", "स्थान", "स्थिति", "№", "シーズン", "タイトル",
    "チーム", "人口", "价格", "価格", "値", "價格", "区分", "名前", "名称", "名稱", "国", "国家", "國家", "地区", "地區", "地域", "城市",
    "姓名", "年", "年份", "年度", "年齡", "年齢", "年龄", "序号", "得分", "得点", "排名", "描述", "数", "数值", "数量", "日付", "日期",
    "时间", "時間", "标题", "標題", "氏名", "状态", "状態", "狀態", "球员", "球員", "球队", "球隊", "番号", "種類", "类别", "类型",
    "結果", "结果", "說明", "説明", "说明", "賽季", "赛季", "選手", "都市", "金額", "金额", "面积", "面積", "項目", "順位", "類別",
    "類型", "项目", "가격", "값", "결과", "국가", "금액", "나이", "날짜", "년도", "도시", "면적", "번호", "분류", "상태", "선수", "설명",
    "수량", "순위", "시간", "시즌", "연도", "유형", "이름", "인구", "점수", "제목", "지역", "팀", "항목",
];
#[rustfmt::skip]
const BOOL: &[&str] = &[
    "ano", "ei", "evet", "hayır", "ja", "kyllä", "n", "nao", "nein", "nie", "no", "non", "não", "oui",
    "si", "sim", "sí", "tak", "y", "yes", "да", "нет", "ні", "так", "כן", "לא", "لا", "نعم", "नहीं",
    "हाँ", "○", "●", "◯", "☑", "☒", "✅", "✓", "✔", "✕", "✖", "✗", "✘", "❌", "いいえ", "はい", "否", "无", "是",
    "有", "無", "아니오", "예",
];
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Empty,
    Num,
    Null,
    Year,
    Date,
    Symbol,
    Text,
    Bool,
}
use Kind::*;
impl Kind {
    pub fn numeric(self) -> bool {
        matches!(self, Num | Null | Symbol)
    }
    pub fn legacy(self) -> Self {
        if self == Bool { Text } else { self }
    }
    pub fn body(self) -> Self {
        if self.numeric() { Num } else { self.legacy() }
    }
    pub fn label(self) -> bool {
        matches!(self, Text | Bool | Year | Date)
    }
}

pub(super) fn lower(s: &str) -> Cow<'_, str> {
    if s.chars().any(char::is_uppercase) { Cow::Owned(s.to_lowercase()) } else { Cow::Borrowed(s) }
}
pub(super) fn header(s: &str) -> bool {
    INTL_HEADER.binary_search(&lower(s).as_ref()).is_ok()
}
fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|x| x.is_ascii_digit())
}

fn year(s: &str) -> bool {
    let y =
        |t: &str| t.len() == 4 && digits(t) && matches!(t.as_bytes(), [b'1', b'8' | b'9', ..] | [b'2', b'0', ..]);
    let quarter = |t: &str| matches!(t.as_bytes(), [b'q', b'1'..=b'4']);
    if y(s) {
        return true;
    }
    if let Some(q) = s.get(..2).filter(|t| quarter(t)) {
        return y(s[q.len()..].trim_start());
    }
    let s = s.strip_prefix("fy").or_else(|| s.strip_prefix("cy")).unwrap_or(s).trim_start();
    let Some(base) = s.get(..4).filter(|t| y(t)) else { return false };
    let rest = s[base.len()..].trim_start();
    if quarter(rest) {
        return true;
    }
    let t = rest.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    if rest.len() - t.len() > 2 {
        return false;
    }
    t.is_empty()
        || t.strip_prefix(['-', '–', '/']).is_some_and(|x| {
            let x = x.trim();
            y(x) || x.len() == 2 && digits(x)
        })
}
fn date(s: &str) -> bool {
    let mut parts = s.split(['.', '/', '-']);
    if let (Some(a), Some(b), Some(c), None) = (parts.next(), parts.next(), parts.next(), parts.next()) {
        return a.len() <= 4 && b.len() <= 2 && c.len() <= 4 && [a, b, c].into_iter().all(digits);
    }
    let month = |m: &str| {
        matches!(
            m.get(..3),
            Some("jan" | "feb" | "mar" | "apr" | "may" | "jun" | "jul" | "aug" | "sep" | "oct" | "nov" | "dec")
        ) && m.trim_end_matches('.').bytes().all(|x| x.is_ascii_alphabetic())
    };
    let day = |d: &str| d.len() <= 2 && digits(d);
    let mut w = s.split_whitespace();
    let (Some(a), Some(b)) = (w.next(), w.next()) else { return false };
    (month(a) && day(b.trim_end_matches(',')) || day(a) && month(b))
        && w.next().is_none_or(|y| (2..=4).contains(&y.len()) && digits(y))
        && w.next().is_none()
}
pub(super) fn currency(c: char) -> bool {
    "$€£¥₹".contains(c)
}

fn number(mut t: &str) -> Option<f64> {
    let mut flip = t.starts_with(['▼', '▽', '↓']) || t.ends_with(['▼', '▽', '↓']);
    t = t.trim_matches(['▲', '△', '↑', '▼', '▽', '↓']).trim();
    for suffix in ["cr", "dr"] {
        if let Some(x) = t.trim_end_matches('.').strip_suffix(suffix) {
            t = x.trim_end();
            flip = suffix == "dr"
        }
    }
    if let Some(x) = t.strip_suffix(['-', '−']) {
        t = x.trim_end();
        flip = true;
        if year(t) {
            return None;
        }
    }
    let neg = t.starts_with(['(', '-', '−', '–']);
    let mut s = t
        .trim_start_matches(|x: char| x.is_whitespace() || "(-−–+".contains(x) || currency(x))
        .trim_end_matches(|x: char| x.is_whitespace() || ")%‰$€£".contains(x));
    let mut scale = 1.;
    if s.ends_with(|c: char| c.is_ascii_alphabetic() || c == '.') {
        s = s.trim_end_matches('.');
        let base = s.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let suffix = &s[base.len()..];
        if suffix.len() == 1 && !t.contains(currency) {
            return None;
        }
        scale = match suffix {
            "k" | "thousand" | "thousands" => 1e3,
            "m" | "mn" | "mio" | "mln" | "million" | "millions" => 1e6,
            "b" | "bn" | "mrd" | "mld" | "billion" | "billions" => 1e9,
            "tn" | "trillion" | "trillions" => 1e12,
            _ => return None,
        };
        s = base.trim_end()
    }
    let mut core = Cow::Borrowed(s);
    if s.contains(|x: char| x.is_whitespace() || x == '\'') {
        let mut groups = s.split(['.', ',']).next()?.split(|x: char| x.is_whitespace() || x == '\'');
        if groups.next()?.len() > 3 || !groups.all(|g| g.len() == 3 && digits(g)) {
            return None;
        }
        core = Cow::Owned(s.replace(|x: char| x.is_whitespace() || x == '\'', ""));
    }
    if core.contains(',') || core.matches('.').count() > 1 {
        let grouped = |sep| {
            let mut groups = core.split(sep);
            groups.next().is_some_and(|x: &str| x.len() <= 3 && digits(x))
                && groups.all(|g| g.len() == 3 && digits(g))
        };
        core = Cow::Owned(match (core.rfind('.'), core.rfind(',')) {
            (Some(d), Some(c)) if d > c => core.replace(',', ""),
            (Some(_), Some(_)) => core.replace('.', "").replace(',', "."),
            (None, Some(_)) if grouped(',') => core.replace(',', ""),
            (Some(_), None) if grouped('.') => core.replace('.', ""),
            _ => core.replace(',', "."),
        });
    }
    if let Some((mantissa, exp)) = core.split_once(['×', 'x', '*', '·']) {
        let exp = exp.trim_start().strip_prefix("10")?.trim_start_matches('^').trim();
        let mut e = String::new();
        for c in exp.chars() {
            e.push(match c {
                '⁻' | '−' => '-',
                '⁺' => '+',
                '⁰' => '0',
                '¹' => '1',
                '²' => '2',
                '³' => '3',
                '⁴'..='⁹' => char::from(b'4' + (c as u32 - '⁴' as u32) as u8),
                _ => c,
            })
        }
        core = Cow::Owned(format!("{}e{e}", mantissa.trim_end()));
    }
    let v = core.parse::<f64>().ok()? * scale;
    v.is_finite().then_some(if neg || flip { -v } else { v })
}

pub(super) fn classify(s: &str) -> (Kind, Option<f64>) {
    let s = s.trim();
    if s.is_empty() {
        return (Empty, None);
    }
    if digits(s) {
        return if year(s) { (Year, None) } else { (Num, s.parse().ok()) };
    }
    let low = lower(s);
    let t = low.as_ref();
    if t.chars().all(|x| "-–—−‒~*".contains(x))
        || matches!(t, "n/a" | "na" | "nm" | "n.m." | "none" | "nil" | "null" | "tbd" | "tba" | "?" | "…" | "x")
    {
        return (Null, None);
    }
    if t.chars().all(|x| currency(x) || "%()‰".contains(x)) {
        return (Symbol, None);
    }
    if BOOL.binary_search(&t).is_ok() {
        return (Bool, None);
    }
    if !t.bytes().any(|x| x.is_ascii_digit()) {
        return (Text, None);
    }
    if year(t) {
        return (Year, None);
    }
    if date(t) {
        return (Date, None);
    }
    if let Some(v) = number(t) {
        return (Num, Some(v));
    }
    let core = t.trim_end_matches(']').trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let suffix = &t[core.len()..];
    let numeric = !core.ends_with('.')
        && matches!(
            suffix,
            "" | "]"
                | "k"
                | "m"
                | "b"
                | "bn"
                | "mn"
                | "million"
                | "billion"
                | "thousand"
                | "x"
                | "pt"
                | "pts"
                | "bps"
        )
        && core
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_whitespace() || currency(c) || ".,()[]%‰+-−–—'~*±/;".contains(c));
    (if numeric { Num } else { Text }, None)
}
fn starts(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.strip_prefix(w).is_some_and(|r| !r.starts_with(char::is_alphanumeric)))
}
pub(super) fn total(s: &str) -> bool {
    let mut words = s.split_whitespace();
    let first = words.next().unwrap_or_default();
    let short = words.nth(1).is_none();
    starts(
        s,
        &[
            "total",
            "totals",
            "subtotal",
            "sub-total",
            "sub total",
            "subtotals",
            "sub-totals",
            "sub totals",
            "grand total",
            "career total",
            "overall total",
            "sum",
        ],
    ) || matches!(s.split_whitespace().next_back(), Some("total" | "totals"))
        || s == "both sexes"
        || s.starts_with("all ") && short
        || short && (matches!(first, "average" | "mean" | "median") || INTL_AVERAGE.contains(&first))
        || starts(s, INTL_TOTAL)
        || INTL_TOTAL_END.iter().any(|w| s.strip_suffix(w).is_some_and(|l| !l.ends_with(char::is_alphanumeric)))
        || matches!(s, "計" | "计" | "계" | "ensemble")
        || CJK_TOTAL.iter().chain(["平均", "평균"].iter()).any(|w| s.starts_with(w) || s.ends_with(w))
}
pub(super) fn total_word(s: &str) -> bool {
    total(s) || starts(s, &["net", "all", "overall", "average", "avg", "mean", "median"])
}
pub(super) fn narrative(t: &str) -> bool {
    let n = t.split_whitespace().count();
    n >= 8 || t.encode_utf16().count() > 60 || n >= 4 && t.ends_with(['.', '!', '?'])
}
pub(super) fn note(s: &str) -> bool {
    starts(
        s,
        &[
            "note",
            "notes",
            "source",
            "sources",
            "footnote",
            "n.b.",
            "nb:",
            "data:",
            "figure in",
            "figures in",
            "all figures",
            "amount in",
            "amounts in",
            "unaudited",
            "see note",
            "in thousands",
            "in millions",
            "in billions",
        ],
    ) || s.starts_with(['*', '†', '‡', '※'])
        || s.starts_with("(in ")
        || s.starts_with('[') && s.contains(']')
        || s.trim_start_matches('(').get(1..).is_some_and(|r| r.starts_with(") "))
        || starts(s, INTL_NOTE)
        || INTL_NOTE_COLON
            .iter()
            .any(|w| s.strip_prefix(w).is_some_and(|r| r.is_empty() || r.trim_start().starts_with([':', '：'])))
}
pub(super) fn units(s: &str) -> bool {
    s.split(|x: char| !x.is_alphanumeric()).any(|w| {
        matches!(w, "usd" | "eur" | "gbp" | "percent" | "000s" | "unit" | "units" | "kg" | "km" | "mph")
            || INTL_UNIT.binary_search(&w).is_ok()
    }) || ["in thousands", "in millions", "in billions", "per cent", "$000", "£000", "€000", "°c", "°f", "(%)"]
        .iter()
        .chain(CJK_UNIT.iter())
        .any(|w| s.contains(w))
}
pub(super) fn subtotal(s: &str) -> bool {
    [
        "gross profit",
        "gross margin",
        "operating income",
        "operating loss",
        "operating profit",
        "income before",
        "loss before",
        "earnings before",
        "from operations",
        "net income",
        "net loss",
        "net earnings",
        "net cash",
        "net increase",
        "net decrease",
        "net revenue",
        "net sales",
        "net assets",
        "end of period",
        "end of year",
        "end of the period",
        "end of the year",
    ]
    .iter()
    .any(|w| s.contains(w))
        || s.split(|c: char| !c.is_alphanumeric()).any(|w| w == "total")
}
pub(super) fn election(s: &str) -> bool {
    starts(
        s,
        &[
            "invalid",
            "blank",
            "null",
            "spoilt",
            "turnout",
            "turn-out",
            "registered voters",
            "registered electors",
            "eligible voters",
            "electorate",
            "votes cast",
            "absentee",
            "absentees",
            "abstention",
            "abstentions",
            "majority",
        ],
    ) || starts(s, &["valid", "spoiled", "rejected", "void"]) && (s.contains("vote") || s.contains("ballot"))
}
pub(super) fn caption(s: &str) -> bool {
    starts(
        s,
        &[
            "table",
            "tab.",
            "figure",
            "fig.",
            "exhibit",
            "schedule",
            "chart",
            "appendix",
            "tabelle",
            "tableau",
            "tabla",
            "tabella",
            "tabel",
            "tabell",
            "taulukko",
            "tabulka",
            "таблица",
            "tablo",
            "表",
            "図",
            "图",
            "표",
            "그림",
        ],
    ) && s.split_whitespace().nth(1).is_some_and(|x| {
        let id = x.split(['.', ':', '-', '–', '—']).next().unwrap_or_default();
        id.starts_with(|c: char| c.is_ascii_digit())
            || !id.is_empty() && id.chars().all(|c| "ivxlc".contains(c))
            || id.len() == 1 && x.len() > 1 && id.starts_with(|c: char| c.is_ascii_alphabetic())
    })
}
pub(super) fn join(above: &str, s: &str) -> bool {
    s.starts_with(char::is_lowercase)
        || s.strip_prefix('(').is_some_and(|t| t.starts_with(char::is_alphabetic))
        || above.ends_with([',', ';', '(', '[', '-', '–', '—', '/', '&'])
        || above.matches('(').count() > above.matches(')').count()
        || matches!(
            lower(above.split_whitespace().next_back().unwrap_or_default()).as_ref(),
            "and"
                | "or"
                | "of"
                | "the"
                | "to"
                | "for"
                | "in"
                | "with"
                | "a"
                | "an"
                | "by"
                | "on"
                | "at"
                | "from"
                | "per"
                | "as"
                | "than"
                | "including"
                | "excluding"
                | "de"
                | "la"
                | "le"
                | "des"
                | "du"
                | "et"
                | "und"
                | "der"
                | "die"
                | "das"
                | "von"
                | "für"
                | "del"
                | "y"
                | "e"
                | "di"
                | "en"
                | "van"
                | "het"
                | "och"
                | "og"
                | "i"
                | "w"
                | "z"
                | "na"
                | "и"
                | "в"
                | "на"
        )
}
