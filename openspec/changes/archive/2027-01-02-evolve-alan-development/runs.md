# Model usage during the development trial

One row per live session, including interruptions and discarded attempts.
The table uses the [controller's accounting](controller.md) on the
reviewer's Observer ledgers. Input includes repeated context. The last
event marks the end of the interval. Sessions may overlap. They exclude
time in the build queue before the first call, verifier-only work,
the operator's work and GitHub. Amounts are relay estimates in USD,
not invoices. Calls without a settlement would leave cost unknown.

| Author and step | Seconds | Calls | Input | Output | Est. USD | Unconfirmed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A · first relay | 11.4 | 1 | 11987 | 225 | 0.0057 | 0 |
| A · broad diagnosis | 123.7 | 3 | 65474 | 566 | 0.0303 | 0 |
| A · narrow diagnosis | 96.4 | 6 | 111885 | 2224 | 0.0537 | 0 |
| A · namespace edit | 1205.7 | 100 | 6073295 | 118100 | 2.9102 | 0 |
| A · Host route | 481.2 | 14 | 629018 | 48483 | 0.3558 | 0 |
| A · retry | 207.2 | 19 | 820424 | 18369 | 0.3968 | 0 |
| A · ordinary route | 592.0 | 21 | 1043309 | 60413 | 0.5601 | 0 |
| A · review | 195.5 | 14 | 474737 | 18134 | 0.2408 | 0 |
| A · tests and build attempts | 1855.3 | 38 | 1043992 | 10450 | 0.4855 | 0 |
| A · first request | 718.7 | 12 | 137207 | 3383 | 0.0668 | 0 |
| A · test correction | 34.2 | 5 | 86625 | 1205 | 0.0408 | 0 |
| A · reviewed request | 532.9 | 9 | 102076 | 2320 | 0.0494 | 0 |
| B · implementation | 719.5 | 95 | 5874970 | 48408 | 2.7164 | 0 |
| B · correction | 803.3 | 49 | 3006936 | 78823 | 1.4714 | 0 |
| B · test attempts | 552.3 | 48 | 1476101 | 22538 | 0.6981 | 0 |
| B · test correction | 801.5 | 60 | 4019679 | 45182 | 1.8767 | 0 |
| B · final tests and request | 146.0 | 10 | 130087 | 2896 | 0.0629 | 0 |
| B · Linux lint | 29.0 | 5 | 63460 | 1523 | 0.0308 | 0 |
| B · corrected request | 121.3 | 12 | 150860 | 3083 | 0.0725 | 0 |
| B · regression task | 57.4 | 8 | 105565 | 3906 | 0.0534 | 0 |
| B · duration task | 56.1 | 9 | 122182 | 4589 | 0.0619 | 0 |
| C · regression task | 42.4 | 8 | 106871 | 3912 | 0.0540 | 0 |
| C · duration task | 43.7 | 8 | 103147 | 3648 | 0.0519 | 0 |
| C · regression repeat | 42.2 | 8 | 105411 | 3446 | 0.0526 | 0 |
| Total session time and usage | 9469.0 | 562 | 25865298 | 505826 | 12.3985 | 0 |
