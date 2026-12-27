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

### Monzo transactions

Budgets also include spending from your Monzo accounts once you sync it. These
transactions are only for budgets; runs never include them.

1. Save the account IDs in **Settings**, then open **Monzo** and connect.
2. Approve Recon in the Monzo app and click **Sync now** straight away. The first
   sync goes back to your earliest card transaction, and Monzo only allows history
   older than 90 days in the first 5 minutes after connecting. Later syncs can
   happen any time, unless you leave it about two months.
3. Categories come from your merchant defaults, then from Monzo when its category
   matches one of yours. Categorise the rest under **Needs a category**. **Same for this payee** applies your choice to that payee's other
   payments, now and on later syncs, except ones you edited individually.
4. If you set money aside in pots for cards you don't import, tick those pots under
   **Settings → Other credit cards**. Money moved into them counts as spending under
   the category you give the transfer in Monzo. Transfers still tagged Savings wait
   under **Needs a category**. This applies to history you've already synced.
5. Set any other repayments and transfers to savings to **Don't count**. These card
   repayments are left out already: payments to Virgin Money or to the number of a
   card you import, and payments matching a withdrawal from a card's pot by amount
   and day.

Money out, card pot deposits and card refunds count. Other pot transfers, card repayments and other
money in don't, but you can change any of them. Pending payments are included and updated by later syncs.

## Run

1. In **Settings**, save the source account ID (`acc_…`) and credit-card pot ID
   (`pot_…`) for Personal and Joint. Leave both empty for an account you don't use.
2. Open **Run**. It shows each account's total, its destination, and anything
   that stops it from running.
3. Click **Connect to Monzo**. Monzo emails you a login link: open it in the same
   browser. Recon then asks you to approve it in the Monzo app; Monzo refuses
   access until you do.
4. Click **Send transfers**.
5. Open each pending transfer and confirm its matching Monzo transaction. An
   unlabelled match needs confirmation even when only one candidate is listed.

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
**Transfers** and click **Retry** (connecting to Monzo first if needed).
Retrying repeats the same steps safely:

| Monzo shows | Recon |
| --- | --- |
| A transaction labelled with this transfer | Confirms it. |
| One or more unlabelled pot transfers of this amount since creation | Asks you to confirm the correct transaction. |
| A transaction you already chose, but labelling failed | Retries the label on that saved transaction. |
| Nothing | Sends the deposit again with the same deduplication ID, then looks again. |

Recon saves your choice before labelling. If that transaction disappears from the
list, Recon keeps the choice and waits rather than sending another deposit.

**Cancel** is available only before a deposit has been attempted and before a
Monzo transaction has been chosen. Recon also checks that Monzo shows no matching
pot transfer. Its transactions become ready again. Once submission has been
attempted, its ID stays available for retries, including after a timeout or
restart. A new run can't start while a transfer is pending.

### Monzo connection

Recon uses a Monzo OAuth client. Put its ID and secret in
`~/.config/recon/monzo.json` (or pass `--monzo-client-file`), readable only by
you:

```json
{"client_id": "oauth2client_…", "client_secret": "…"}
```

```sh
chmod 600 ~/.config/recon/monzo.json
```

Register `<Recon's address>/monzo/callback` as the client's redirect URL in the
Monzo developer portal, for example `http://127.0.0.1:7310/monzo/callback` when
running locally. Recon refuses a client file that other users can read.

The access token is kept in memory only. It's never written to disk, the refresh
token is discarded, and the connection ends when it expires, when Recon restarts,
or when you click **Disconnect**. You only need to connect when you're about to
run or retry.

## Upgrading from the earlier versioned schema

The first start after upgrading converts the database once and takes a backup
first. See [the simplification plan](simplification-plan.md#migration) for how
each record is converted. The upgrade refuses to run while an old-style run is in
progress; finish it with the previous version first.
