//! Generated wholesale data for the workbench. All names and numbers are made up; the UI labels them as such.

use undertow::{Engine, Result, Value};

pub const SCHEMA: &str = "
CREATE TABLE kunden (id INT PRIMARY KEY, name TEXT, region TEXT, segment TEXT);
CREATE TABLE produkte (id INT PRIMARY KEY, name TEXT, warengruppe TEXT, preis DECIMAL(10,2));
CREATE TABLE bestellungen (id INT PRIMARY KEY, kunde_id INT, datum DATE, status TEXT);
CREATE TABLE positionen (id INT PRIMARY KEY, bestellung_id INT, produkt_id INT, menge INT, preis DECIMAL(10,2));";

const REGIONS: [&str; 6] = ["Nord", "Ost", "Süd", "West", "Mitte", "Küste"];
const SEGMENTS: [&str; 3] = ["Handwerk", "Industrie", "Handel"];
const FIRST: [&str; 20] = [
    "Ahrens", "Behrend", "Claasen", "Dierks", "Eilers", "Focken", "Gerdes", "Harms", "Ihnen", "Janssen", "Kruse",
    "Lüken", "Meinders", "Nannen", "Oltmanns", "Peters", "Reents", "Siebels", "Tammen", "Wilts",
];
const SECOND: [&str; 10] =
    ["Bau", "Metall", "Elektro", "Holz", "Technik", "Montage", "Garten", "Sanitär", "Dach", "Handel"];
const GROUPS: [(&str, [&str; 5]); 6] = [
    ("Werkzeug", ["Akkuschrauber", "Bohrhammer", "Winkelschleifer", "Stichsäge", "Drehmomentschlüssel"]),
    ("Elektro", ["Kabeltrommel", "Schaltschrank", "LED-Strahler", "Sicherung", "Steckdose"]),
    ("Garten", ["Rasenmäher", "Heckenschere", "Schlauchwagen", "Vertikutierer", "Laubbläser"]),
    ("Sanitär", ["Mischbatterie", "Siphon", "Kugelhahn", "Druckrohr", "Spülkasten"]),
    ("Farbe", ["Wandfarbe", "Holzlasur", "Grundierung", "Lackspray", "Rostschutz"]),
    ("Befestigung", ["Schwerlastdübel", "Gewindestange", "Holzschraube", "Winkelverbinder", "Kabelbinder"]),
];
pub const PRODUCTS: u64 = 240;
/// 2026-01-01 as days since 1970.
const FIRST_DAY: u64 = 20_454;
const DAYS: u64 = 358;

/// Stable pseudo-random number below `n` for row `id` and stream `salt` (splitmix64).
fn random(id: u64, salt: u64, n: u64) -> u64 {
    let mut z = id.wrapping_mul(16).wrapping_add(salt).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)) % n
}

/// Skewed towards small numbers, so that some customers and products matter more than others.
fn skewed(id: u64, salt: u64, n: u64) -> u64 {
    random(id, salt, n) * random(id, salt + 7, 1000) / 1000
}

fn price(product: u64) -> u64 {
    495 + random(product, 1, 380) * (100 + product % 5 * 90)
}

fn int(v: u64) -> Value {
    Value::Int(v.into())
}

fn text(s: impl Into<std::borrow::Cow<'static, str>>) -> Value {
    Value::Text(s.into())
}

/// Fills the four tables; `lines` is the size of the largest one.
pub fn load(db: &mut Engine, lines: u64) -> Result<()> {
    db.execute(SCHEMA)?;
    let orders = (lines / 3).max(1);
    let customers = (lines / 100).clamp(40, 5000);
    fill(db, "kunden", customers, |i| {
        let name = format!("{} {} {}", FIRST[random(i, 0, 20) as usize], SECOND[random(i, 1, 10) as usize], 100 + i);
        vec![int(i), text(name), text(REGIONS[skewed(i, 2, 6) as usize]), text(SEGMENTS[random(i, 3, 3) as usize])]
    })?;
    fill(db, "produkte", PRODUCTS, |i| {
        let (group, names) = GROUPS[(i % 6) as usize];
        vec![int(i), text(format!("{} {}", names[(i / 6 % 5) as usize], 10 + i)), text(group), int(price(i))]
    })?;
    fill(db, "bestellungen", orders, |i| {
        let status = ["bezahlt", "bezahlt", "bezahlt", "offen", "storniert"][random(i, 4, 5) as usize];
        // Every 50th customer has never ordered, for the "who is missing" scenario.
        let customer = skewed(i, 2, customers);
        let customer = if customer % 50 == 49 { customer - 1 } else { customer };
        vec![int(i), int(customer), int(FIRST_DAY + i * DAYS / orders), text(status)]
    })?;
    fill(db, "positionen", lines, |i| {
        let product = skewed(i, 5, PRODUCTS);
        vec![int(i), int(i % orders), int(product), int(1 + skewed(i, 6, 24)), int(price(product))]
    })
}

fn fill(db: &mut Engine, table: &str, n: u64, row: impl Fn(u64) -> Vec<Value>) -> Result<()> {
    const CHUNK: usize = 50_000;
    for start in (0..n).step_by(CHUNK) {
        let rows: Vec<Vec<Value>> = (start..(start + CHUNK as u64).min(n)).map(&row).collect();
        db.insert(table, &rows)?;
    }
    Ok(())
}
