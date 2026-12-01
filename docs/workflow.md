# Workflow

**Import → Review → Run.** Recon keeps one row per Virgin transaction. You give
each one an account (Personal or Joint) and a category. A run moves the total for
each account into its Monzo credit-card pot in one deposit.

## Import

Open Recon and sign in (hosted) or open the startup link (local). On **Import**,
upload the original Virgin CSV, or share it from Android.

- Transactions are identified by their Virgin reference number. New references
  are added; known ones are skipped. Importing the same or an overlapping file
  again is safe and never asks you to decide anything twice.
- Purchases, fees and credits are imported. Credits have negative amounts.
- Pending transactions and card payments are skipped. Pending ones come in once
  they're billed.
- Rows that can't be read (for example, no reference number) are listed on the
  import result with their original text. They aren't stored. Fix the CSV and
  import it again if one is a real charge.
- A known reference whose details differ is listed too. The stored transaction is
  kept.
- Extra unquoted commas in a merchant name are repaired automatically, using the
  `monzo batch vcc` naming convention.
- To bring in old history that's already settled, tick **mark its new
  transactions as done** before importing. Transactions Recon already has keep
  their status. Recon never funds done transactions, but they count in budgets.

## Review

**Review** opens on **Needs review**. Each transaction has one status:

| Status | Meaning |
| --- | --- |
| Needs review | Missing an account or a category. |
| Ready | Complete and waiting for the next run. |
| Transfer pending | On a transfer that Monzo hasn't confirmed yet. |
| Funded | On a confirmed transfer. |
| Done | Settled outside Recon: a partner paid it, or it was reconciled before Recon. |
| Ignored | Recon should never fund it. |

The totals at the top are what the next run would transfer for each account:
everything ready, with credits taken off. If credits outweigh purchases for an
account, the page says so and that account is skipped until purchases catch up.

- Set the account and category on each row and click **Save**. The list and
  totals update in place.
- Select rows and use **Apply to selected** to set an account, category or
  handling on several at once.
- Open a transaction to edit its description or handling. Tick **Always use this
  account** to save an account rule, or **Save this category and description as
  the default** to save a merchant default.

Once a transaction is on a transfer, its account and handling are fixed. Its
category and description stay editable, because budgets use them.

## Merchant defaults and account rules

**Merchants** holds a category and description per merchant. **Account rules**
holds Personal or Joint per merchant, optionally for one card; a card rule wins
over a rule for any card. Matching ignores case and repeated spaces.

Rules pick the merchant from a list of your merchant defaults and every merchant
seen on transactions (aliases resolve to their merchant), and the card from the
cards seen on transactions. **Edit** on a rule row changes its merchant, card or
account in place.

Defaults only fill blanks. They apply to new transactions on import, and to open
transactions that aren't on a transfer when you save a default or rule. They never
overwrite a value you've set.

To add a merchant, enter its exact name and choose **A new merchant** (then a
category and description) or **Another name for an existing merchant** (then pick
the merchant). The second creates an alias, so that spelling uses the existing
merchant's default and rules. Remove an alias from the Aliases column.

**Edit** on a row makes its name, category and description editable in place.
Renaming a merchant keeps the old name as an alias, so transactions with the old
spelling still match, and its aliases and account rules move with it.
A **catalogue** CSV with `Merchant,Category,Description` columns adds merchants
that don't have a default yet; existing defaults are kept.

## Budgets

1. Open **Budgets → Configure Personal budget** (or **Joint**). Each budget has
   its own monthly start day and recurring GBP allowance per category.
2. Choose a day from 1–31. Shorter months use their last day; a period ends the
   day before the next start. For example, day 31 gives 28 February–30 March in 2026.
3. Enter category amounts or add a category. Blank means not budgeted; zero is an
   explicit zero allowance. Save each budget separately.
4. On **Budgets**, switch between Personal and Joint and choose any date within
   the period you want, or use previous/current/next period links.

Spending counts each transaction once, by **transaction date**, using its account
and category. Every status counts, including funded, done and ignored:
whether Recon funds a transaction doesn't change whether it was spent. Credits
reduce their category. Uncategorised spending is unbudgeted; transactions without
an account appear under **Unallocated purchases**.

The current plan applies to every period you view, including past ones; there is
no rollover.

## Run

1. In **Settings**, save the source account ID (`acc_…`) and credit-card pot ID
   (`pot_…`) for Personal and Joint. Leave both empty for an account you don't use.
2. Open **Run**. It shows each account's total, its destination, and anything
   that stops it from running.
3. Enter a temporary Monzo access token and click **Send transfers**.

Recon then:

1. Checks the accounts, pots and available balance with Monzo.
2. Checks recent Monzo transactions for Recon transfers this database doesn't
   know about, and stops if it finds one. That happens if an older backup was
   restored after a run.
3. Records one transfer per account, each with a new ID, and links its ready
   transactions.
4. Deposits each total into its pot, using the transfer ID as Monzo's
   deduplication ID.
5. Finds the resulting Monzo transaction and labels it with the transfer ID
   (`recon_transfer` metadata) and a summary note.

A transfer is **confirmed** once Monzo has a transaction labelled with its ID.

### If something goes wrong

A transfer that isn't confirmed stays **pending**, with a message. Open it from
**Transfers** and click **Retry** with a fresh token. Retrying repeats the same
steps safely:

| Monzo shows | Recon |
| --- | --- |
| A transaction labelled with this transfer | Confirms it. |
| One unlabelled pot transfer of this amount since the transfer was created | Labels it and confirms. |
| Several such transfers | Asks you to choose one. |
| Nothing | Sends the deposit again with the same deduplication ID, then looks again. |

**Cancel** removes a pending transfer, but only after Monzo shows no matching pot
transfer. Its transactions become ready again. A new run can't start while a
transfer is pending.

Tokens stay in backend memory for one request and are never saved.

## Upgrading from the earlier versioned schema

The first start after upgrading converts the database once and takes a backup
first. See [the simplification plan](simplification-plan.md#migration) for how
each record is converted. The upgrade refuses to run while an old-style run is in
progress; finish it with the previous version first.
