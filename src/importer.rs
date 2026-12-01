//! Pure, bounded Virgin CSV parsing. Storage decides which rows are new.
use std::collections::HashSet;

use chrono::NaiveDate;

use crate::{Error, Result};

pub const MAX_UPLOAD: usize = 10 * 1024 * 1024;
const HEADERS: [&str; 14] = [
    "Transaction Date",
    "Posting Date",
    "Billing Amount",
    "Merchant",
    "Merchant City",
    "Merchant State",
    "Merchant Postcode",
    "Reference Number",
    "Debit or Credit",
    "SICMCC Code",
    "Status",
    "Transaction Currency",
    "Additional Card Holder",
    "Card Used",
];

/// A billed card transaction. Credits have a negative amount.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transaction {
    pub reference: String,
    pub kind: &'static str,
    pub transaction_date: String,
    pub posting_date: String,
    pub amount_pence: i64,
    pub merchant: String,
    pub card: String,
    pub original_currency: String,
}

#[derive(Debug)]
pub enum Row {
    Transaction(Transaction),
    /// Pending rows and card payments: never stored. Pending rows return once billed.
    Skipped,
    Unreadable {
        record: i64,
        reason: &'static str,
        line: String,
    },
}

/// Positive decimal GBP with exactly two decimal places; optional valid grouping.
pub fn pennies(text: &str) -> Option<i64> {
    let (whole, fractional) = text.split_once('.')?;
    if fractional.len() != 2 || !fractional.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let groups: Vec<_> = whole.split(',').collect();
    if groups
        .iter()
        .any(|g| g.is_empty() || !g.bytes().all(|b| b.is_ascii_digit()))
        || (groups.len() > 1 && (groups[0].len() > 3 || groups[1..].iter().any(|g| g.len() != 3)))
    {
        return None;
    }
    let whole: i64 = groups.concat().parse().ok()?;
    let result = whole
        .checked_mul(100)?
        .checked_add(fractional.parse().ok()?)?;
    (result > 0).then_some(result)
}

pub fn date(text: &str) -> bool {
    text.len() == 10
        && NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .is_ok_and(|date| date.format("%Y-%m-%d").to_string() == text)
}

pub fn parse(bytes: &[u8]) -> Result<Vec<Row>> {
    if bytes.len() > MAX_UPLOAD {
        return Err(Error::Invalid("CSV exceeds the 10 MiB limit.".into()));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::Invalid("CSV must use UTF-8 encoding.".into()))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(text.as_bytes());
    let header = reader
        .headers()
        .map_err(|_| Error::Invalid("Cannot read CSV headers.".into()))?
        .clone();
    let actual: HashSet<_> = header.iter().collect();
    if header.len() != HEADERS.len()
        || actual.len() != HEADERS.len()
        || HEADERS.iter().any(|h| !actual.contains(h))
    {
        return Err(Error::Invalid(
            "Expected the 14 original Virgin export columns, including Reference Number.".into(),
        ));
    }
    let indices: Vec<_> = HEADERS
        .iter()
        .map(|h| header.iter().position(|x| x == *h).unwrap())
        .collect();
    let standard = header.iter().eq(HEADERS);
    let mut rows = Vec::new();
    let mut record = csv::StringRecord::new();
    loop {
        let start = reader.position().byte() as usize;
        match reader.read_record(&mut record) {
            Ok(false) => break,
            Err(_) => {
                return Err(Error::Invalid(
                    "CSV contains unreadable records; nothing was imported.".into(),
                ));
            }
            Ok(true) => {}
        }
        let end = reader.position().byte() as usize;
        let number = rows.len() as i64 + 2;
        let line = || text[start..end].trim_end().chars().take(2000).collect();
        let row = if record.len() == HEADERS.len() {
            let values: Vec<_> = indices.iter().map(|&i| &record[i]).collect();
            classify(&values)
        } else if standard && let Some(fields) = repair_extra_columns(&record) {
            classify(&fields.iter().map(String::as_str).collect::<Vec<_>>())
        } else {
            Err("Unexpected number of columns.")
        };
        rows.push(match row {
            Ok(row) => row,
            Err(reason) => Row::Unreadable {
                record: number,
                reason,
                line: line(),
            },
        });
    }
    Ok(rows)
}

fn classify(v: &[&str]) -> std::result::Result<Row, &'static str> {
    if v[10] == "PENDING" {
        return Ok(Row::Skipped);
    }
    if v[9] == "PY" {
        return Ok(Row::Skipped);
    }
    if !date(v[0])
        || !date(v[1])
        || pennies(v[2]).is_none()
        || !matches!(v[8], "DBIT" | "CRDT")
        || !matches!(v[9], "PR" | "FE" | "" | "null")
        || v[10] != "BILLED"
        || !matches!(v[12], "true" | "false")
        || v[3].trim().is_empty()
    {
        return Err("Invalid date, amount, or export field value.");
    }
    if v[11].len() != 3 || !v[11].bytes().all(|b| b.is_ascii_uppercase()) {
        return Err("Unsupported original transaction currency code.");
    }
    let reference = v[7].trim();
    if reference.is_empty() || reference.eq_ignore_ascii_case("null") {
        return Err("Transaction has no reference number.");
    }
    let credit = v[8] == "CRDT";
    let amount = pennies(v[2]).unwrap();
    Ok(Row::Transaction(Transaction {
        reference: reference.to_owned(),
        kind: if v[9] == "FE" {
            "fee"
        } else if credit {
            "credit"
        } else {
            "purchase"
        },
        transaction_date: v[0].into(),
        posting_date: v[1].into(),
        amount_pence: if credit { -amount } else { amount },
        merchant: v[3].into(),
        card: v[13].into(),
        original_currency: v[11].into(),
    }))
}

/// Like monzo-cli, fold surplus middle fields into Merchant, retaining the final
/// ten columns. This intentionally preserves its merchant naming convention,
/// including city fragments. Only the standard layout with validated anchors
/// qualifies; already-correct CSV quoting is handled by the CSV reader above.
fn repair_extra_columns(record: &csv::StringRecord) -> Option<Vec<String>> {
    if !(15..=32).contains(&record.len()) {
        return None;
    }
    let tail = record.len() - 10;
    let mut fields: Vec<String> = record.iter().take(3).map(str::to_owned).collect();
    fields.push(
        record
            .iter()
            .skip(3)
            .take(tail - 3)
            .collect::<Vec<_>>()
            .join(" "),
    );
    fields.extend(record.iter().skip(tail).map(str::to_owned));
    let country = &fields[5];
    let reference = &fields[7];
    let card = &fields[13];
    if country.len() != 3
        || !country.bytes().all(|c| c.is_ascii_uppercase())
        || reference.is_empty()
        || !reference.bytes().all(|c| c.is_ascii_digit())
        || card.len() != 4
        || !card.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some(fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "Transaction Date,Posting Date,Billing Amount,Merchant,Merchant City,Merchant State,Merchant Postcode,Reference Number,Debit or Credit,SICMCC Code,Status,Transaction Currency,Additional Card Holder,Card Used\n";

    fn rows(body: &str) -> Vec<Row> {
        parse(format!("{HEADER}{body}").as_bytes()).unwrap()
    }

    #[test]
    fn classifies_purchases_credits_fees_and_skips_pending_and_payments() {
        let parsed = rows(concat!(
            "2026-10-01,2026-10-02,12.34,SHOP,CITY,GBR,PC,0001,DBIT,PR,BILLED,GBP,false,1234\n",
            "2026-10-01,2026-10-02,5.00,SHOP,CITY,GBR,PC,0002,CRDT,PR,BILLED,GBP,false,1234\n",
            "2026-10-01,2026-10-02,1.50,FEE,CITY,GBR,PC,0003,DBIT,FE,BILLED,GBP,false,1234\n",
            "2026-10-01,,9.99,SHOP,CITY,GBR,PC,,DBIT,PR,PENDING,GBP,false,1234\n",
            "2026-10-01,2026-10-02,100.00,PAYMENT,CITY,GBR,PC,0004,CRDT,PY,BILLED,GBP,false,1234\n",
            "2026-10-01,2026-10-02,7.00,SHOP,CITY,GBR,PC,,DBIT,PR,BILLED,GBP,false,1234\n",
        ));
        let Row::Transaction(purchase) = &parsed[0] else {
            panic!()
        };
        assert_eq!((purchase.kind, purchase.amount_pence), ("purchase", 1234));
        let Row::Transaction(credit) = &parsed[1] else {
            panic!()
        };
        assert_eq!((credit.kind, credit.amount_pence), ("credit", -500));
        let Row::Transaction(fee) = &parsed[2] else {
            panic!()
        };
        assert_eq!((fee.kind, fee.amount_pence), ("fee", 150));
        assert!(matches!(parsed[3], Row::Skipped));
        assert!(matches!(parsed[4], Row::Skipped));
        assert!(matches!(parsed[5], Row::Unreadable { record: 7, .. }));
    }

    #[test]
    fn repairs_extra_unquoted_merchant_columns() {
        let parsed = rows(
            "2026-10-01,2026-10-02,12.34,SHOP,EXTRA,CITY,GBR,PC,0001,DBIT,PR,BILLED,GBP,false,1234\n",
        );
        let Row::Transaction(t) = &parsed[0] else {
            panic!()
        };
        assert_eq!(t.merchant, "SHOP EXTRA");
    }

    #[test]
    fn rejects_files_without_the_virgin_header() {
        assert!(parse(b"a,b\n1,2\n").is_err());
    }
}
