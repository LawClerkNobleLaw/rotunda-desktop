# Rotunda test data — what's here and how to use it

**The clients are made up. The bills are real.** Every bill number is a real bill from the
2027–28 session, taken from the Legislature's own data file of Dec 14, 2026. The clients are
invented. Every client name ends in **"(test)"**, so they're easy to find and delete later.

> **Before you start:** this goes into whatever firm you're signed in to. If you can,
> create a separate test firm at myrotunda.com/signup (a different email) so the made-up
> clients never mix with real ones.

| File | What it's for |
|---|---|
| `1-clients.csv` | 13 made-up clients, with city, interests, fee and agencies |
| `2-bill-list.csv` | 57 rows: 51 real bills, assigned to 12 of the clients, with positions, dates and notes |
| `3-messy-paste.txt` | A deliberately messy list, to see how the import handles mistakes |
| `4-quick-add.txt` | One line for the quick "Add bills" box |

---

## 1. Import the clients
**Clients › Import clients** → choose `1-clients.csv`.

- You should see **13 names**. The import only adds names; city, fee and so on are ignored.
- Run it again. All 13 should now say **"already your client"** with no tick box.
- Open one client (try *Golden Bear Health Plan Alliance (test)*) and fill in the rest of the
  form by hand from the other columns of the CSV: compensation (Retainer, $15,000/month),
  interests and agencies. This tests the full client form.
- **Sunrise Senior Care Network (test)** has no bills in the main list. Use it to see what an
  empty client page looks like.

## 2. Import the bill list
Use the bill-list import and choose `2-bill-list.csv`.

What you should see on the preview, before you confirm:
- **57 rows**, columns read as Bill / Client / Position / Position date / Notes.
- All **7 position types** appear: Watch, Sponsor, Support, Support if amended, Neutral,
  Oppose unless amended, Oppose.
- **Conflicts:** two clients are on opposite sides of the same bill. **AB 3**: Bayline Renters
  Union *sponsors* it, Central Valley Home Builders *opposes* it. **AB 69**: the reverse.
  **AB 34**: one client watches it, another is "oppose unless amended". Check that these show
  up anywhere the app compares clients on a bill.
- Bills shared between clients: AB 10 and AB 76 (data centers and power co-op), AB 6.

The whole list counts toward the import's limit of 100 bill lookups, so it fits in one go.

## 3. The messy list
Paste the contents of `3-messy-paste.txt` into the bill import box. Here's what the app does
with each line. I checked this against the app's own import code.

| Line | What it tests | What happens |
|---|---|---|
| "Bill list from the old tracker…" | A note, not a bill | Skipped and listed ✅ |
| `ab-59` + tab + Support | Lower case, a dash | Read as AB 59, Support ✅ |
| `AB 64 … Oppose unless amended` | Spaces only, no commas | Read correctly ✅ |
| `sb 001; Mesa Verde…; Watch; Dec 9, 2026` | Semicolons and a date with a comma | ⚠️ **Problem:** the client is read as **"2026"**, and the real client name and position are lost |
| `AB 70, AB 15, SB 24 Bayline… Support` | Several bills on one line | ⚠️ **Problem:** AB 70 and AB 15 are read, but **SB 24 is lost** and the client becomes "SB 24 Bayline Renters Union (test) Support" |
| `AB 23 … Westside Transit Riders (test)` | A client you don't have | Offered as a new client to tick ✅ |
| `SB 40 … Strongly oppose` | A position word it doesn't know | Quietly becomes **Watch**, with no warning (minor) |
| `AB 12` twice | A duplicate | Kept once ✅ |
| `AB 950` | A bill that doesn't exist yet | Should say it couldn't be found |
| `SB 30 … 13/45/2026` | An impossible date | The date is quietly dropped (minor) |
| "Call the client back…" | A note | Skipped ✅ |
| `ACA 1` | A constitutional amendment | Read correctly ✅ |

The two ⚠️ lines are real problems a firm could run into. Worth fixing.

## 4. Quick "Add bills" box
Paste `4-quick-add.txt`. It should find **AB 1, SB 27, AB 12, SB 2, AB 28, SB 4, ACA 1** and
**AB 1621**, and say **"Not read: 1621, xyz"**. AB 1621 hasn't been introduced yet this
session, so it should come back not found.

## 5. Everything else to try with this data
- **Bill pages and AI:** open **AB 1** or **SB 27** (the big AI bills) and try the briefing, the
  explainer and Ask Mike ("What does SB 27 require of AI developers?").
- **Saved searches:** search "artificial intelligence", "data centers", "Medi-Cal" or
  "insurance". There are several real bills for each.
- **Client report:** run one for *Pacific Frontier AI Labs (test)*. It has the most bills (8)
  and the widest mix of positions.
- **Position history:** change a position (say SB 13, Support if amended → Support) and check
  that the history keeps both, with dates.
- **Position letters:** draft one (try *Bayline Renters Union (test)* sponsoring AB 3) and
  download the PDF. **Don't press email.** A letter emailed from a test firm would go to a
  real committee's inbox.
- **Daily change email / alerts:** most of these bills will be **referred to committee in early
  January** (the data says "Pending Referral" until about Jan 7). That's the first real change,
  so check your alert email around then.
- **Payments received (for quarterly reports):** enter a few for Q4 2026 (Oct–Dec), dated no later
  than today:
  - Golden Bear Health Plan Alliance (test): $15,000.00 fees on Oct 1, Nov 1 and Dec 1
  - Redwood Coast Insurance Group (test): $3,150.00 fees on Nov 15; $212.40 reimbursement on Dec 2
  - Delta Film Workers Guild (test): nothing, to check that a $0 client still appears
- **Contributions:** enter one under $100 ($75) and one over ($250) to check that only the
  second counts as reportable. Use a recipient like "Test Committee A" and tick nothing as
  checked, to see the lobbyist warning. These are records only; nothing gets filed.
- **Forms:** tick "Represented this session" on 3–4 test clients and open a Form 601 draft.
  Only those clients should be listed. (Prepared only, never filed.)

## What this data **can't** test yet
In the new session no bill has been to a committee yet: no hearings, votes or analyses. So
**hearing prep, whip counts, roll calls and the hearing-day board** will have nothing to show
until about February. To test those now you'd need bills from the 2025–26 session, which
the import doesn't let you choose. (The import looks up bill numbers without a session, so
"AB 1" means the new session's AB 1.)

---
Bill source: California Legislature public data, `pubinfo_2027.zip`
(downloads.leginfo.legislature.ca.gov), dated Dec 14, 2026.
