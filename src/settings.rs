//! Saved Monzo destinations. Tokens are never stored.
use rusqlite::params;

use crate::{Error, Result, storage::Store};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub allocation: String,
    pub account_id: String,
    pub pot_id: String,
}

pub fn valid_id(value: &str, prefix: &str) -> bool {
    value.starts_with(prefix)
        && value.len() > prefix.len()
        && value.len() < 100
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub version: i64,
    pub personal_account: String,
    pub personal_pot: String,
    pub joint_account: String,
    pub joint_pot: String,
}

impl Settings {
    pub fn destination(&self, allocation: &str) -> Option<Destination> {
        let (account, pot) = match allocation {
            "personal" => (&self.personal_account, &self.personal_pot),
            "joint" => (&self.joint_account, &self.joint_pot),
            _ => return None,
        };
        (!account.is_empty()).then(|| Destination {
            allocation: allocation.into(),
            account_id: account.clone(),
            pot_id: pot.clone(),
        })
    }

    fn validate(&self) -> Result<()> {
        for (account, pot) in [
            (&self.personal_account, &self.personal_pot),
            (&self.joint_account, &self.joint_pot),
        ] {
            if account.is_empty() && pot.is_empty() {
                continue;
            }
            if !valid_id(account, "acc_") || !valid_id(pot, "pot_") {
                return Err(Error::Invalid(
                    "Enter a valid Monzo account ID (acc_…) and pot ID (pot_…), or leave both empty."
                        .into(),
                ));
            }
        }
        if !self.personal_account.is_empty()
            && !self.joint_account.is_empty()
            && (self.personal_account == self.joint_account || self.personal_pot == self.joint_pot)
        {
            return Err(Error::Invalid(
                "Personal and Joint must use different accounts and pots.".into(),
            ));
        }
        Ok(())
    }
}

impl Store {
    pub fn settings(&self) -> Result<Settings> {
        Ok(self.db.query_row(
            "SELECT version,personal_account,personal_pot,joint_account,joint_pot FROM settings WHERE id=1",
            [],
            |r| {
                Ok(Settings {
                    version: r.get(0)?,
                    personal_account: r.get(1)?,
                    personal_pot: r.get(2)?,
                    joint_account: r.get(3)?,
                    joint_pot: r.get(4)?,
                })
            },
        )?)
    }

    pub fn save_settings(&mut self, mut settings: Settings) -> Result<()> {
        for value in [
            &mut settings.personal_account,
            &mut settings.personal_pot,
            &mut settings.joint_account,
            &mut settings.joint_pot,
        ] {
            *value = value.trim().to_owned();
        }
        settings.validate()?;
        self.atomic(|s| {
            let changed = s.db.execute(
                "UPDATE settings SET version=version+1,personal_account=?2,personal_pot=?3,joint_account=?4,joint_pot=?5 WHERE id=1 AND version=?1",
                params![
                    settings.version,
                    settings.personal_account,
                    settings.personal_pot,
                    settings.joint_account,
                    settings.joint_pot
                ],
            )?;
            if changed == 0 {
                return Err(Error::Stale);
            }
            // Pots used by runs never count towards budgets.
            crate::bank::reclassify(&s.db)
        })
    }
}
