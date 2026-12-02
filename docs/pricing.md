# Optional pricing estimates

Pricing is disabled by default. `--pricing published` opts into the dated USD
retail cards embedded from `shared/retail-prices.json`. Reports include their
source and verification date; these are not live prices, invoice amounts, or
customer-negotiated rates.

`--pricing-file <path>` replaces the entire pricing configuration. Example:

```json
{
  "schemaVersion": 1,
  "currency": "USD",
  "hours": 730,
  "rateCards": {
    "regional-us": {"hourly": 2, "monthly": 286, "yearly": 2916},
    "regional-au-in": {"hourly": 2.28, "monthly": 326, "yearly": 3324},
    "regional-236": {"hourly": 2.36, "monthly": 338, "yearly": 3444},
    "regional-jp-kr": {"hourly": 2.46, "monthly": 352, "yearly": 3588},
    "regional-fr-no-uk": {"hourly": 2.54, "monthly": 363, "yearly": 3708},
    "regional-272": {"hourly": 2.72, "monthly": 389, "yearly": 3972},
    "global": {"hourly": 1, "monthly": 260, "yearly": 2652},
    "datazone-us": {"hourly": 1.1, "monthly": 286, "yearly": 2916},
    "datazone-international": {"hourly": 1.2, "monthly": 312, "yearly": 3180}
  }
}
```

Every embedded card ID is required, with nonnegative finite hourly, monthly,
and yearly rates no greater than 1,000,000. Currency codes are normalized to
three uppercase letters. Unknown fields/cards and unsupported versions are
rejected. The embedded catalog fixes each card's supported region/SKU
combinations; custom files cannot redefine them. Unmatched deployments remain
unpriced rather than receiving guessed rates.

Hourly is the per-PTU hourly rate; monthly and yearly are total per-PTU
one-month and one-year commitment amounts, not hourly reservation rates.
Use rates in the selected currency consistently; a non-USD currency requires
replacing every card's published rates. `--hours` can override the
modeled hours (greater than zero and at most 8,784). Reports distinguish edited rates from
embedded published rates.

```bash
ptu report --pricing-file customer-pricing.json --html priced.html
ptu report --pricing published --hours 744 --format json
```

Pricing is supported for text, JSON, and HTML, not deployment CSV. Missing
coverage evidence and unsupported models/regions remain qualified; estimates
must not be treated as purchase instructions.
