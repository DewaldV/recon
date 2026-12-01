//! Merchant defaults, exact aliases, account rules and categories.
//!
//! Defaults only fill in blank fields. They apply when a transaction is imported,
//! and to open, unfunded transactions when a default or rule is saved.
use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, params};

use crate::{Error, Result, importer::MAX_UPLOAD, storage::Store};

/// Lowercase with collapsed whitespace; punctuation and digits stay significant.
pub fn normalize(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[derive(Clone, Debug)]
pub struct MerchantDefault {
    pub key: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub aliases: Vec<Alias>,
}

#[derive(Clone, Debug)]
pub struct Alias {
    pub key: String,
    pub name: String,
}

pub struct RuleChoices {
    pub merchants: Vec<String>,
    pub cards: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub key: String,
    pub merchant: String,
    pub card: String,
    pub account: String,
}

/// What a new transaction inherits from merchant defaults and account rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Defaults {
    pub account: Option<String>,
    pub category: Option<String>,
    pub description: String,
}

#[derive(Debug, Default)]
pub struct CatalogueResult {
    pub added: usize,
    pub existing: usize,
}

pub(crate) fn valid_account(account: &str) -> Result<()> {
    if matches!(account, "" | "personal" | "joint") {
        Ok(())
    } else {
        Err(Error::Invalid("Choose Personal or Joint.".into()))
    }
}

fn text(value: &str, limit: usize, label: &str) -> Result<String> {
    let value = value.trim();
    if value.len() > limit {
        return Err(Error::Invalid(format!(
            "{label} is limited to {limit} bytes."
        )));
    }
    Ok(value.to_owned())
}

/// Returns the canonical category name, creating the category if it is new.
pub(crate) fn category_name(db: &Connection, value: &str) -> Result<Option<String>> {
    let value = text(value, 200, "Category")?;
    if value.is_empty() {
        return Ok(None);
    }
    let key = normalize(&value);
    if let Some(existing) = db
        .query_row(
            "SELECT name FROM categories WHERE normalized=?1",
            [&key],
            |r| r.get(0),
        )
        .optional()?
    {
        return Ok(Some(existing));
    }
    db.execute(
        "INSERT INTO categories(name,normalized) VALUES(?1,?2)",
        params![value, key],
    )?;
    Ok(Some(value))
}

pub(crate) fn description(value: &str) -> Result<String> {
    text(value, 4000, "Description")
}

/// The merchant key after following an exact alias.
pub(crate) fn merchant_key(db: &Connection, merchant: &str) -> Result<String> {
    let key = normalize(merchant);
    Ok(db
        .query_row("SELECT target FROM aliases WHERE key=?1", [&key], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or(key))
}

pub(crate) fn defaults(db: &Connection, merchant: &str, card: &str) -> Result<Defaults> {
    let key = merchant_key(db, merchant)?;
    let (category, description) = db
        .query_row(
            "SELECT category,description FROM merchants WHERE key=?1",
            [&key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or_default();
    // A card-specific rule wins over the merchant-wide rule.
    let account = db
        .query_row(
            "SELECT account FROM rules WHERE merchant_key=?1 AND card IN ('',?2) ORDER BY card DESC LIMIT 1",
            params![key, card],
            |r| r.get(0),
        )
        .optional()?;
    Ok(Defaults {
        account,
        category,
        description,
    })
}

/// Fill blank fields of open, unfunded transactions for this merchant key.
fn apply_defaults(db: &Connection, key: &str) -> Result<usize> {
    let rows: Vec<(i64, String, String)> = db
        .prepare(
            "SELECT id,merchant,card FROM transactions
             WHERE transfer_id IS NULL AND handling='open'
             AND (account IS NULL OR category IS NULL OR description='')",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut changed = 0;
    for (id, merchant, card) in rows {
        if merchant_key(db, &merchant)? != key {
            continue;
        }
        let d = defaults(db, &merchant, &card)?;
        changed += db.execute(
            "UPDATE transactions SET
               account=coalesce(account,?2),
               category=coalesce(category,?3),
               description=CASE WHEN description='' THEN ?4 ELSE description END,
               version=version+1
             WHERE id=?1 AND (
               (account IS NULL AND ?2 IS NOT NULL) OR (category IS NULL AND ?3 IS NOT NULL)
               OR (description='' AND ?4!=''))",
            params![id, d.account, d.category, d.description],
        )?;
    }
    Ok(changed)
}

impl Store {
    pub fn categories(&self) -> Result<Vec<String>> {
        Ok(self
            .db
            .prepare("SELECT name FROM categories ORDER BY normalized")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn merchant_defaults(&self) -> Result<Vec<MerchantDefault>> {
        let mut aliases: BTreeMap<String, Vec<Alias>> = BTreeMap::new();
        for row in self
            .db
            .prepare("SELECT target,key,name FROM aliases ORDER BY key")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)))?
        {
            let (target, key, name) = row?;
            aliases.entry(target).or_default().push(Alias { key, name });
        }
        Ok(self
            .db
            .prepare(
                "SELECT key,name,coalesce(category,''),description FROM merchants ORDER BY key",
            )?
            .query_map([], |r| {
                let key: String = r.get(0)?;
                Ok(MerchantDefault {
                    aliases: aliases.get(&key).cloned().unwrap_or_default(),
                    key,
                    name: r.get(1)?,
                    category: r.get(2)?,
                    description: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn merchant_default(&self, merchant: &str) -> Result<Option<MerchantDefault>> {
        let key = merchant_key(&self.db, merchant)?;
        Ok(self.merchant_defaults()?.into_iter().find(|m| m.key == key))
    }

    /// Merchants with open transactions that still need a category.
    pub fn uncategorised_merchants(&self) -> Result<Vec<(String, usize)>> {
        let mut counts = BTreeMap::new();
        for merchant in self
            .db
            .prepare(
                "SELECT merchant FROM transactions WHERE category IS NULL AND handling='open' AND transfer_id IS NULL",
            )?
            .query_map([], |r| r.get::<_, String>(0))?
        {
            *counts.entry(merchant?).or_insert(0) += 1;
        }
        Ok(counts.into_iter().collect())
    }

    /// Save a default and fill blanks on matching open transactions.
    pub fn save_merchant_default(
        &mut self,
        merchant: &str,
        category: &str,
        description: &str,
    ) -> Result<usize> {
        let name = text(merchant, 1000, "Merchant")?;
        if name.is_empty() {
            return Err(Error::Invalid("Enter the merchant name.".into()));
        }
        self.atomic(|s| save_default(&s.db, &name, category, description))
    }

    pub fn delete_merchant_default(&mut self, key: &str) -> Result<()> {
        self.atomic(|s| {
            s.db.execute("DELETE FROM aliases WHERE target=?1", [key])?;
            if s.db.execute("DELETE FROM merchants WHERE key=?1", [key])? == 0 {
                return Err(Error::NotFound);
            }
            Ok(())
        })
    }

    /// Edit a merchant's name, category and description in place.
    ///
    /// A rename to a different name keeps the old name as an alias, so existing
    /// transactions still match; aliases and account rules move with the merchant.
    pub fn update_merchant(
        &mut self,
        key: &str,
        name: &str,
        category: &str,
        description_text: &str,
    ) -> Result<usize> {
        let name = text(name, 1000, "Merchant")?;
        let new_key = normalize(&name);
        if new_key.is_empty() {
            return Err(Error::Invalid("Enter the merchant name.".into()));
        }
        self.atomic(|s| {
            let old_name: String = s
                .db
                .query_row("SELECT name FROM merchants WHERE key=?1", [key], |r| r.get(0))
                .optional()?
                .ok_or(Error::NotFound)?;
            if new_key != key {
                let taken: bool = s.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM merchants WHERE key=?1)
                     OR EXISTS(SELECT 1 FROM aliases WHERE key=?1 AND target!=?2)",
                    params![new_key, key],
                    |r| r.get(0),
                )?;
                if taken {
                    return Err(Error::Invalid(
                        "Another merchant or alias already uses that name.".into(),
                    ));
                }
                // If the new name was one of this merchant's aliases, it becomes the main name.
                s.db.execute("DELETE FROM aliases WHERE key=?1", [&new_key])?;
                s.db.execute(
                    "INSERT INTO merchants(key,name,category,description) SELECT ?2,name,category,description FROM merchants WHERE key=?1",
                    params![key, new_key],
                )?;
                s.db.execute(
                    "UPDATE aliases SET target=?2 WHERE target=?1",
                    params![key, new_key],
                )?;
                s.db.execute("DELETE FROM merchants WHERE key=?1", [key])?;
                s.db.execute(
                    "INSERT INTO aliases(key,target,name) VALUES(?1,?2,?3)",
                    params![key, new_key, old_name],
                )?;
                // A rule keyed by the new name would collide; the moved merchant's rules win.
                s.db.execute(
                    "DELETE FROM rules WHERE merchant_key=?2 AND card IN (SELECT card FROM rules WHERE merchant_key=?1)",
                    params![key, new_key],
                )?;
                s.db.execute(
                    "UPDATE rules SET merchant_key=?2,merchant=?3 WHERE merchant_key=?1",
                    params![key, new_key, name],
                )?;
            }
            let category = category_name(&s.db, category)?;
            let description = description(description_text)?;
            s.db.execute(
                "UPDATE merchants SET name=?2,category=?3,description=?4 WHERE key=?1",
                params![new_key, name, category, description],
            )?;
            apply_defaults(&s.db, &new_key)
        })
    }

    pub fn save_alias(&mut self, variant: &str, target: &str) -> Result<usize> {
        let name = text(variant, 1000, "Merchant")?;
        let key = normalize(&name);
        let target = normalize(target);
        self.atomic(|s| {
            let target_exists: bool = s.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM merchants WHERE key=?1)",
                [&target],
                |r| r.get(0),
            )?;
            let conflict: bool = s.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM merchants WHERE key=?1) OR EXISTS(SELECT 1 FROM aliases WHERE key=?1 OR target=?1 OR key=?2)",
                params![key, target],
                |r| r.get(0),
            )?;
            if key.is_empty() || key == target || !target_exists || conflict {
                return Err(Error::Invalid(
                    "An alias needs a new merchant name and an existing merchant default. Aliases cannot chain.".into(),
                ));
            }
            s.db.execute(
                "INSERT INTO aliases(key,target,name) VALUES(?1,?2,?3)",
                params![key, target, name],
            )?;
            apply_defaults(&s.db, &target)
        })
    }

    pub fn delete_alias(&mut self, key: &str) -> Result<()> {
        if self.db.execute("DELETE FROM aliases WHERE key=?1", [key])? == 0 {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    pub fn rules(&self) -> Result<Vec<Rule>> {
        Ok(self
            .db
            .prepare(
                "SELECT merchant_key,merchant,card,account FROM rules ORDER BY merchant_key,card",
            )?
            .query_map([], |r| {
                Ok(Rule {
                    key: r.get(0)?,
                    merchant: r.get(1)?,
                    card: r.get(2)?,
                    account: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Merchants a rule can name: defaults plus merchants seen on transactions,
    /// one name per merchant key, without aliases. Cards seen on transactions.
    pub fn rule_choices(&self) -> Result<RuleChoices> {
        let aliases: BTreeSet<String> = self
            .db
            .prepare("SELECT key FROM aliases")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut merchants: BTreeMap<String, String> = BTreeMap::new();
        for row in self
            .db
            .prepare(
                "SELECT name,0 FROM merchants UNION ALL SELECT merchant,1 FROM rules
                 UNION ALL SELECT DISTINCT merchant,2 FROM transactions ORDER BY 2,1",
            )?
            .query_map([], |r| r.get::<_, String>(0))?
        {
            let name = row?;
            let key = normalize(&name);
            if !key.is_empty() && !aliases.contains(&key) {
                merchants.entry(key).or_insert(name);
            }
        }
        let cards = self
            .db
            .prepare(
                "SELECT card FROM transactions WHERE card!='' UNION SELECT card FROM rules WHERE card!='' ORDER BY 1",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(RuleChoices {
            merchants: merchants.into_values().collect(),
            cards,
        })
    }

    /// Replace one rule with an edited version (merchant, card or account).
    pub fn update_rule(
        &mut self,
        key: &str,
        card: &str,
        merchant: &str,
        new_card: &str,
        account: &str,
    ) -> Result<usize> {
        valid_account(account)?;
        if account.is_empty() {
            return Err(Error::Invalid("Choose Personal or Joint.".into()));
        }
        self.atomic(|s| {
            if s.db.execute(
                "DELETE FROM rules WHERE merchant_key=?1 AND card=?2",
                params![key, card],
            )? == 0
            {
                return Err(Error::NotFound);
            }
            let new_key = merchant_key(&s.db, merchant)?;
            let taken: bool = s.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM rules WHERE merchant_key=?1 AND card=?2)",
                params![new_key, new_card.trim()],
                |r| r.get(0),
            )?;
            if taken {
                return Err(Error::Invalid(
                    "A rule for that merchant and card already exists. Edit that one instead."
                        .into(),
                ));
            }
            save_rule(&s.db, merchant, new_card, account)
        })
    }

    /// Save a rule (or delete it with an empty account) and fill blank accounts.
    pub fn save_rule(&mut self, merchant: &str, card: &str, account: &str) -> Result<usize> {
        self.atomic(|s| save_rule(&s.db, merchant, card, account))
    }

    /// Import `Merchant,Category,Description` rows. Existing defaults are kept.
    pub fn import_catalogue(&mut self, bytes: &[u8]) -> Result<CatalogueResult> {
        let rows = parse_catalogue(bytes)?;
        self.atomic(|s| {
            let mut result = CatalogueResult::default();
            for (merchant, category, description) in rows {
                let exists: bool = s.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM merchants WHERE key=?1) OR EXISTS(SELECT 1 FROM aliases WHERE key=?1)",
                    [normalize(&merchant)],
                    |r| r.get(0),
                )?;
                if exists {
                    result.existing += 1;
                } else {
                    save_default(&s.db, &merchant, &category, &description)?;
                    result.added += 1;
                }
            }
            Ok(result)
        })
    }
}

pub(crate) fn save_default(
    db: &Connection,
    merchant: &str,
    category: &str,
    description_text: &str,
) -> Result<usize> {
    let key = normalize(merchant);
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM aliases WHERE key=?1)",
        [&key],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(Error::Invalid(
            "This name is an alias. Edit the merchant it points to instead.".into(),
        ));
    }
    let category = category_name(db, category)?;
    let description = description(description_text)?;
    db.execute(
        "INSERT INTO merchants(key,name,category,description) VALUES(?1,?2,?3,?4)
         ON CONFLICT(key) DO UPDATE SET name=excluded.name,category=excluded.category,description=excluded.description",
        params![key, merchant.trim(), category, description],
    )?;
    apply_defaults(db, &key)
}

pub(crate) fn save_rule(
    db: &Connection,
    merchant: &str,
    card: &str,
    account: &str,
) -> Result<usize> {
    valid_account(account)?;
    let name = text(merchant, 1000, "Merchant")?;
    let card = text(card, 200, "Card")?;
    let key = merchant_key(db, &name)?;
    if key.is_empty() {
        return Err(Error::Invalid("Enter the merchant name.".into()));
    }
    if account.is_empty() {
        db.execute(
            "DELETE FROM rules WHERE merchant_key=?1 AND card=?2",
            params![key, card],
        )?;
        return Ok(0);
    }
    db.execute(
        "INSERT INTO rules(merchant_key,card,merchant,account) VALUES(?1,?2,?3,?4)
         ON CONFLICT(merchant_key,card) DO UPDATE SET merchant=excluded.merchant,account=excluded.account",
        params![key, card, name, account],
    )?;
    apply_defaults(db, &key)
}

fn parse_catalogue(bytes: &[u8]) -> Result<Vec<(String, String, String)>> {
    if bytes.len() > MAX_UPLOAD {
        return Err(Error::Invalid("Catalogue exceeds the 10 MiB limit.".into()));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::Invalid("Catalogue must be UTF-8.".into()))?
        .trim_start_matches('\u{feff}');
    let mut reader = csv::Reader::from_reader(text.as_bytes());
    let header = reader
        .headers()
        .map_err(|_| Error::Invalid("Invalid catalogue header.".into()))?
        .clone();
    let expected = ["Merchant", "Category", "Description"];
    if header.len() != 3
        || expected
            .iter()
            .any(|h| header.iter().filter(|x| x == h).count() != 1)
    {
        return Err(Error::Invalid(
            "Expected Merchant, Category, Description columns.".into(),
        ));
    }
    let ix: Vec<_> = expected
        .iter()
        .map(|h| header.iter().position(|x| x == *h).unwrap())
        .collect();
    let mut rows = Vec::new();
    let mut seen: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut conflicts = BTreeSet::new();
    for row in reader.records() {
        let row =
            row.map_err(|_| Error::Invalid("Invalid catalogue row; nothing was saved.".into()))?;
        let merchant = row[ix[0]].trim().to_owned();
        let key = normalize(&merchant);
        if key.is_empty() {
            return Err(Error::Invalid(
                "Every catalogue row needs a merchant name.".into(),
            ));
        }
        let value = (row[ix[1]].trim().to_owned(), row[ix[2]].trim().to_owned());
        match seen.get(&key) {
            Some(previous) if *previous != value => {
                conflicts.insert(merchant.clone());
            }
            Some(_) => continue,
            None => {
                seen.insert(key, value.clone());
                rows.push((merchant, value.0, value.1));
            }
        }
        if rows.len() > 10_000 {
            return Err(Error::Invalid(
                "Catalogue is limited to 10,000 merchants.".into(),
            ));
        }
    }
    if !conflicts.is_empty() {
        return Err(Error::Invalid(format!(
            "These merchants appear more than once with different details: {}. Keep one row for each and upload again.",
            conflicts.into_iter().collect::<Vec<_>>().join(", ")
        )));
    }
    Ok(rows)
}
