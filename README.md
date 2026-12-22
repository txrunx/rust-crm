# Rust CRM

Contacts, deals, follow-ups and invoices in one small Rust program with a web dashboard and sign-in.

![Deals on a board, from new to negotiation](/docs/crm.jpg)

## What it does

- Shows deals on a board with their value, expected date and who is responsible. You choose the stages in `client.toml`.
- Keeps people and clients, with search, notes and spreadsheet export.
- Reminds you of follow-ups: what is late, due today and coming up.
- Records why deals were lost.
- Turns a won deal into a draft invoice with one click, when invoicing is on.

It is inspired by Twenty and written from scratch.

## Know the limits

- It doesn't read or send emails, and follow-ups show up only in the dashboard.
- It can't import a spreadsheet of contacts yet.
- It holds personal data, so viewers can't open it. Local privacy rules, like GDPR, apply to whoever runs it.

# Included: invoices

![Invoices with their status and what is owed](/docs/invoices.jpg)

## What it does

- Keeps clients, drafts and numbered invoices, with tax, discounts and 34 currencies.
- Makes PDFs, and gives each client a private link to view and download their invoice.
- Records part payments and shows what is unpaid, overdue and received this month.
- Freezes issued invoices: they can be paid or voided, never edited.
- Exports everything as a spreadsheet.

It is inspired by Invoice Ninja and written from scratch. Fill in **Invoices → Settings** (business details, currency, tax, numbering) before issuing the first invoice.

## Know the limits

- It records payments, but it doesn't take card payments or send emails.
- Each invoice has one tax rate. It isn't certified accounting software and doesn't create the electronic invoices some countries require, so check local rules with an accountant.
- PDFs cover Western European letters. For others, such as Hindi, Arabic or Polish, print the invoice page from the browser and save it as a PDF.

## Run it on Windows

You need [Rust](https://rustup.rs) and nothing else. The first build downloads the right toolchain and takes a few minutes.

```powershell
cargo run --release
```

Open <http://127.0.0.1:8080> and create the admin account.

## Run it on Linux

The Linux build has not been tested yet. It needs a C compiler, `pkg-config` and the OpenSSL headers.

```sh
RUSTUP_TOOLCHAIN=stable cargo run --release
```

## Set it up for a client

1. Copy this repository.
2. Edit `client.toml`: name, colours, time zone, and which apps are on.
3. Replace `branding/logo.svg`.
4. Start it and create the admin account **before** the site is reachable from the internet. Until then, the first visitor could create it.
5. Put it behind a web server that provides HTTPS, pass on the original `Host` header, and set `secure_cookies = true`.

Back up the `data` folder while the program is stopped. It holds everything.

## Test it

```powershell
cargo test
```

The tests start the real server on a free port and use it like a browser would.

## More apps

This project is made from [rust-client-starter](https://github.com/txrunx/rust-client-starter), which has all apps together in one dashboard.
