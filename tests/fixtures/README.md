# Synthetic CSV fixtures

All names, references, cards, and amounts are invented. Keep fixtures synthetic.

- `virgin-first.csv`: two genuine distinct references with otherwise identical
  purchase details, plus one missing-reference purchase to quarantine.
- `virgin-overlap.csv`: one reference from the first file and one new purchase
  with a quoted comma in its merchant name.

Importing `virgin-first.csv` adds two transactions and reports the
missing-reference row as unreadable. Importing it again adds nothing.

`merchants.csv` is a synthetic UTF-8 catalogue with whitespace/case duplicates,
quoted commas, and emoji.
