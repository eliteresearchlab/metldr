//! A page's own statements, quoted alongside its visible text. Never follow linked data.
use serde_json::{Value, json};

use super::Capture;

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Measurements {
    text: f64,
    html: f64,
    linked: f64,
    paragraphs: f64,
    controls: f64,
    forms: f64,
    drawn: u32,
    has_article_tag: bool,
    has_main: bool,
    h1_count: u32,
}

fn items(value: &Value) -> &[Value] {
    match value {
        Value::Null => &[],
        Value::Array(list) => list,
        _ => std::slice::from_ref(value),
    }
}

fn nodes(root: &Value) -> impl Iterator<Item = &Value> {
    items(&root["@graph"]).iter().chain([root])
}

fn schema(value: &str) -> &str {
    value.strip_prefix("https://schema.org/").or_else(|| value.strip_prefix("http://schema.org/")).unwrap_or(value)
}

// No markup, links or extra lines in a statement. Never shorten an identifier or an amount.
fn plain(value: &Value) -> Option<String> {
    if let Some(number) = value.as_number() {
        return Some(number.to_string());
    }
    let s = value.as_str()?.trim();
    if s.is_empty() || s.len() > 200 || s.contains(['<', '>', '[', ']', '`', '*', '|', ';', '@'])
        || s.contains("//") || s.to_ascii_lowercase().contains("www.")
    {
        return None;
    }
    Some(s.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn name(value: &Value) -> Option<String> {
    let first = items(value).first()?;
    plain(&first["name"]).or_else(|| plain(first))
}

fn kind(item: &Value) -> Option<&str> {
    items(&item["@type"]).iter().find_map(|value| {
        let t = schema(value.as_str()?);
        match t {
            "Product" | "Recipe" | "Event" | "JobPosting" | "VideoObject" | "SoftwareApplication" => Some(t),
            "Article" | "NewsArticle" | "BlogPosting" | "TechArticle" => Some("Article"),
            "LocalBusiness" | "Place" | "Restaurant" | "Store" => Some("Place"),
            _ => None,
        }
    })
}

impl Capture {
    // Use the captured address, even if the tab has navigated since the DOM was read.
    fn page_signals(&self) -> Value {
        const DASHBOARD: [&str; 4] = ["dashboard", "admin", "console", "panel"];
        const SOCIAL: [&str; 5] = ["twitter.com", "facebook.com", "instagram.com", "tiktok.com", "linkedin.com"];
        let m = &self.signals;
        let text = m.text.max(1.0);
        let ratio = m.controls / m.paragraphs.max(1.0);
        let address = self.url.split('#').next().unwrap_or_default();
        let (base, query) = address.split_once('?').unwrap_or((address, ""));
        let authority = base.split_once("://").map_or(base, |(_, rest)| rest);
        let path = authority.find('/').map_or("", |i| &authority[i..]).to_ascii_lowercase();
        let host = self.meta["hostname"].as_str().unwrap_or_default();
        let search = query.split(['?', '&']).any(|pair| {
            let Some((key, _)) = pair.split_once('=') else { return false };
            ["q", "query", "search"].iter().any(|k| key.eq_ignore_ascii_case(k))
        });
        json!({
            "isNotThePage": !self.instead.is_empty(),
            "isSPA": self.url.contains("#/") || ratio > 1.4 || m.forms > m.paragraphs * 0.6,
            "isDashboard": DASHBOARD.iter().any(|word| path.contains(word)),
            "isSearch": path.contains("search") || search,
            "isCart": path.contains("cart") || path.contains("checkout"),
            "isFeed": path.contains("/feed") || path.contains("/rss"),
            "isSocialFeed": SOCIAL.iter().any(|site| host.contains(site)),
            "canvasHeavy": m.drawn >= 3,
            "hasArticleTag": m.has_article_tag,
            "hasMain": m.has_main,
            "h1Count": m.h1_count,
            "textDensity": text / m.html.max(text),
            "linkDensity": m.linked / text,
            "buttonToParagraphRatio": ratio,
        })
    }

    pub(super) fn describe(&self) -> (String, Value) {
        let mut facts = String::new();
        let mut byline = None;
        for raw in self.ld.iter().take(20).filter(|s| s.len() <= 256 * 1024) {
            let Ok(data) = serde_json::from_str::<Value>(raw.trim().trim_end_matches(';')) else { continue };
            let entries = items(&data).iter().flat_map(nodes);
            for item in entries.flat_map(|node| items(&node["mainEntity"]).iter().chain([node])) {
                if byline.is_none() && (item.get("author").is_some() || item.get("datePublished").is_some()) {
                    byline = Some((name(&item["author"]), name(&item["publisher"]), plain(&item["datePublished"])));
                }
                if facts.is_empty() {
                    facts = self.statement(item);
                }
            }
            if !facts.is_empty() && (self.meta.is_null() || byline.is_some()) {
                break;
            }
        }
        if facts.is_empty() {
            for item in &self.micro {
                facts = self.statement(item);
                if !facts.is_empty() { break; }
            }
        }
        if facts.is_empty() {
            facts = self.statement(&open_graph(&self.graph));
        }
        if self.meta.is_null() { return (facts, json!({})); }
        let (author, publisher, date) = byline.unwrap_or_default();
        let field = |key: &str, linked: Option<String>, fallback: &str| {
            plain(&self.meta[key]).or(linked).or_else(|| plain(&self.meta[fallback]))
        };
        (facts, json!({
            "pageSignals": self.page_signals(),
            "author": field("author", author, "byline"),
            "publication": field("publication", publisher, "hostname"),
            "publishDate": field("publishDate", date, "date"),
        }))
    }

    fn statement(&self, item: &Value) -> String {
        let Some(kind) = kind(item) else { return String::new() };
        let mut text = String::new();
        let mut add = |label: &str, value: Option<String>| {
            let Some(value) = value else { return };
            let prefix = if text.is_empty() { "Stated by the page: " } else { "; " };
            // One line, including room for the space after the label and the paragraph break.
            if text.len() + prefix.len() + label.len() + value.len() + 3 <= 1200 {
                text.push_str(prefix);
                text.push_str(label);
                text.push(' ');
                text.push_str(&value);
            }
        };
        if matches!(kind, "Product" | "Event" | "SoftwareApplication") {
            self.offer(item, &mut add);
        }
        let fields: &[(&str, &str)] = match kind {
            "Product" => &[("sku", "SKU"), ("mpn", "MPN"), ("brand", "brand")],
            "Recipe" => &[("recipeYield", "yield"), ("prepTime", "prep time"), ("cookTime", "cook time"), ("totalTime", "total time"), ("recipeCuisine", "cuisine")],
            "Event" => &[("startDate", "starts"), ("endDate", "ends"), ("location", "location"), ("organizer", "organizer")],
            "JobPosting" => &[("title", "job"), ("hiringOrganization", "employer"), ("employmentType", "employment"), ("jobLocationType", "workplace"), ("datePosted", "posted"), ("validThrough", "valid through")],
            "Article" => &[("author", "author"), ("publisher", "publisher"), ("datePublished", "published"), ("dateModified", "updated")],
            "Place" => &[("name", "place"), ("address", "address"), ("telephone", "phone"), ("openingHours", "hours")],
            "VideoObject" => &[("name", "video"), ("duration", "duration"), ("uploadDate", "uploaded")],
            "SoftwareApplication" => &[("applicationCategory", "category"), ("operatingSystem", "operating system"), ("softwareVersion", "version")],
            _ => &[],
        };
        for &(key, label) in fields { add(label, name(&item[key])); }
        if kind == "Product" {
            add("GTIN", ["gtin", "gtin8", "gtin12", "gtin13", "gtin14"].iter().find_map(|key| plain(&item[*key])));
        }
        if matches!(kind, "Place" | "JobPosting" | "Event") {
            let address = match kind {
                "JobPosting" => &item["jobLocation"]["address"],
                "Event" => &item["location"]["address"],
                _ => &item["address"],
            };
            add("city", plain(&address["addressLocality"]));
            add("region", plain(&address["addressRegion"]));
            add("country", name(&address["addressCountry"]));
        }
        let rating = &item["aggregateRating"];
        if let Some(mut value) = plain(&rating["ratingValue"]) {
            if let Some(count) = plain(&rating["reviewCount"]) {
                value.push_str(&format!(" from {count} reviews"));
            } else if let Some(count) = plain(&rating["ratingCount"]) {
                value.push_str(&format!(" from {count} ratings"));
            }
            add("rating", Some(value));
        }
        if !text.is_empty() { text.push_str("\n\n"); }
        text
    }

    fn offer(&self, item: &Value, add: &mut impl FnMut(&str, Option<String>)) {
        let offers = items(item.get("offers").unwrap_or(item));
        let [offer] = offers else {
            if offers.len() > 1 { add("offers", Some(offers.len().to_string())); }
            return;
        };
        if item.get("sku").is_some() && offer.get("sku").is_some() && item["sku"] != offer["sku"] {
            return;
        }
        if offer["@type"] == "AggregateOffer" || offer.get("offerCount").is_some() || offer.get("lowPrice").is_some() {
            if let Some(count) = plain(&offer["offerCount"]).and_then(|n| n.parse::<usize>().ok()) {
                add("offers", Some(count.to_string()));
            } else if let Some(range) = self.price(offer, true) {
                add("price range", Some(range));
            }
            return;
        }
        add("price", self.price(offer, false));
        let stock = match schema(offer["availability"].as_str().unwrap_or("")) {
            "InStock" | "in stock" => "in stock",
            "OutOfStock" | "out of stock" => "out of stock",
            "PreOrder" | "preorder" => "preorder",
            "SoldOut" => "sold out",
            "LimitedAvailability" => "limited availability",
            _ => return,
        };
        let conflicts = self.blocks.iter().any(|(_, _, text)| {
            let shown = text.to_ascii_lowercase();
            match stock {
                "in stock" => shown.contains("out of stock") || shown.contains("sold out"),
                "sold out" | "out of stock" => shown.contains("in stock"),
                _ => false,
            }
        });
        if !conflicts { add("availability", Some(stock.into())); }
    }

    fn price(&self, offer: &Value, range: bool) -> Option<String> {
        let spec = &offer["priceSpecification"];
        let amount = if !range && offer["price"].is_null() && spec["priceType"].is_null()
            && matches!(spec["@type"].as_str(), None | Some("UnitPriceSpecification" | "PriceSpecification"))
        { spec } else { offer };
        let currency = plain(amount.get("priceCurrency").unwrap_or(&offer["priceCurrency"]))?.to_ascii_uppercase();
        if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
        let number = |key: &str| {
            let value = plain(&amount[key])?;
            let n = value.parse::<f64>().ok()?;
            value.bytes().all(|b| b.is_ascii_digit() || b == b'.').then_some((value, n))
        };
        let (price, low) = number(if range { "lowPrice" } else { "price" })?;
        let (price, high) = if range {
            let (end, high) = number("highPrice")?;
            (format!("{price} to {end}"), high)
        } else {
            (price, low)
        };
        if low > high || self.blocks.iter().any(|(_, _, text)| contradicts(text, &currency, low, high)) {
            return None;
        }
        Some(format!("{price} {currency}"))
    }
}

fn contradicts(text: &str, currency: &str, low: f64, high: f64) -> bool {
    let symbol = match currency {
        "USD" | "CAD" | "AUD" | "NZD" => "$",
        "EUR" => "€", "GBP" => "£", "JPY" | "CNY" => "¥", "INR" => "₹",
        _ => currency,
    };
    let separator = |c: char| !c.is_ascii_digit() && c != '.' && c != ',';
    for (at, unit) in text.match_indices(currency).chain(text.match_indices(symbol)) {
        let before = text[..at].trim_end();
        let after = text[at + unit.len()..].trim_start();
        let left = before.rsplit_once(separator).map_or(before, |(_, amount)| amount);
        let right = after.split_once(separator).map_or(after, |(amount, _)| amount);
        for raw in [right, left] {
            let raw = raw.trim_matches(['.', ',']);
            if raw.is_empty() { continue; }
            let value = if raw.rsplit_once(',').is_some_and(|(_, cents)| cents.len() == 2) {
                raw.replace('.', "").replace(',', ".")
            } else {
                raw.replace(',', "")
            };
            if value.parse::<f64>().is_ok_and(|n| !(low..=high).contains(&n)) { return true; }
            break;
        }
    }
    false
}

fn open_graph(g: &Value) -> Value {
    match g["og:type"].as_str() {
        Some("product" | "product.item") => {
            let prefix = if g.get("product:price:amount").is_some() { "product" } else { "og" };
            json!({"@type":"Product","sku":g.get("product:sku").unwrap_or(&g["product:retailer_item_id"]),
                "price":g[format!("{prefix}:price:amount")],"priceCurrency":g[format!("{prefix}:price:currency")],
                "availability":g["product:availability"]})
        }
        Some("article") => json!({"@type":"Article","author":g["article:author"],"publisher":g["article:publisher"],
            "datePublished":g["article:published_time"],"dateModified":g["article:modified_time"]}),
        Some("video" | "video.other" | "video.movie") => json!({"@type":"VideoObject","name":g["og:title"],"duration":g["video:duration"]}),
        Some("place") => json!({"@type":"Place","name":g["og:title"]}),
        _ => Value::Null,
    }
}
