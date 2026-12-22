use crate::date::Date;
use crate::tests::{server, server_with, Server};
use reqwest::Method;
use serde_json::{json, Value};

async fn send(s: &Server, cookie: &str, method: Method, path: &str, body: Value) -> Value {
    let (status, answer, _) = s.call(cookie, method, path, body).await;
    assert_eq!(status, 200, "{path}: {answer}");
    answer
}

async fn status(s: &Server, cookie: &str, method: Method, path: &str, body: Value) -> u16 {
    s.call(cookie, method, path, body).await.0
}

async fn add_client(s: &Server, cookie: &str) -> u64 {
    let body = json!({ "name": "Müller & Söhne", "address": "Hafenstraße 1\n20457 Hamburg", "email": "office@example.com" });
    send(s, cookie, Method::POST, "/api/clients", body).await["id"].as_u64().unwrap()
}

fn draft(client: u64, changes: Value) -> Value {
    let mut body = json!({
        "client_id": client, "currency": "EUR", "tax_rate": "19",
        "lines": [{ "description": "Consulting", "quantity": "1.5", "price": "100.00" }],
    });
    body.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
    body
}

async fn add_draft(s: &Server, cookie: &str, client: u64, changes: Value) -> u64 {
    send(s, cookie, Method::POST, "/api/invoices", draft(client, changes)).await["id"].as_u64().unwrap()
}

async fn add_issued(s: &Server, cookie: &str, client: u64, changes: Value) -> (u64, Value) {
    let id = add_draft(s, cookie, client, changes).await;
    (id, send(s, cookie, Method::POST, &format!("/api/invoices/{id}/issue"), Value::Null).await)
}

async fn load(s: &Server, cookie: &str, id: u64) -> Value {
    send(s, cookie, Method::GET, &format!("/api/invoices/{id}"), Value::Null).await
}

#[tokio::test]
async fn totals_are_exact() {
    let s = server().await;
    let admin = s.setup().await;
    let client = add_client(&s, &admin).await;
    let cases = [
        // 3 x 0.10 is 0.30, which fractions would get wrong.
        (json!({ "tax_rate": "0", "lines": [{ "description": "a", "quantity": "3", "price": "0.10" }] }), [30, 0, 30]),
        // 19% of 150.00
        (json!({}), [15_000, 2850, 17_850]),
        // Half a cent rounds up: 7.5% of 0.20 is 1.5 cents.
        (json!({ "tax_rate": "7.5", "lines": [{ "description": "a", "price": "0.20" }] }), [20, 2, 22]),
        // A discount, and a currency without cents.
        (json!({ "currency": "JPY", "tax_rate": "10", "lines": [
            { "description": "a", "price": "1000" }, { "description": "discount", "price": "-105" }] }), [895, 90, 985]),
    ];
    for (changes, [subtotal, tax, total]) in cases {
        let id = add_draft(&s, &admin, client, changes).await;
        let totals = load(&s, &admin, id).await["totals"].clone();
        assert_eq!(totals, json!({ "subtotal": subtotal, "tax": tax, "total": total, "paid": 0, "due": total }));
    }
}

#[tokio::test]
async fn mistakes_are_refused() {
    let s = server().await;
    let admin = s.setup().await;
    let client = add_client(&s, &admin).await;
    let line = |quantity: &str, price: &str| json!({ "lines": [{ "description": "a", "quantity": quantity, "price": price }] });
    for bad in [
        json!({ "client_id": 99 }), json!({ "lines": [] }), json!({ "currency": "XXX" }), json!({ "tax_rate": "101" }),
        json!({ "tax_rate": "-1" }), json!({ "date": "2026-02-30" }), json!({ "date": "2026-02-10", "due": "2026-02-09" }),
        line("0", "1"), line("-1", "1"), line("1", "1,50"), line("1", "1.505"), line("1", ""), line("1", "-5"),
        line("1000000", "999999999999"), json!({ "lines": [{ "description": " ", "price": "1" }] }),
    ] {
        assert_eq!(status(&s, &admin, Method::POST, "/api/invoices", draft(client, bad.clone())).await, 422, "{bad}");
    }
}

#[tokio::test]
async fn an_issued_invoice_is_frozen() {
    let s = server().await;
    let admin = s.setup().await;
    let client = add_client(&s, &admin).await;
    let (id, issued) = add_issued(&s, &admin, client, json!({})).await;
    assert_eq!(issued["issued"]["number"], "INV-0001");
    let path = format!("/api/invoices/{id}");
    assert_eq!(status(&s, &admin, Method::PUT, &path, draft(client, json!({}))).await, 409);
    assert_eq!(status(&s, &admin, Method::DELETE, &path, Value::Null).await, 409);
    assert_eq!(status(&s, &admin, Method::POST, &format!("{path}/issue"), Value::Null).await, 409);
    assert_eq!(status(&s, &admin, Method::DELETE, &format!("/api/clients/{client}"), Value::Null).await, 409);

    send(&s, &admin, Method::PUT, &format!("/api/clients/{client}"), json!({ "name": "New name" })).await;
    assert_eq!(load(&s, &admin, id).await["client_name"], "Müller & Söhne");
}

#[tokio::test]
async fn numbers_never_repeat_or_skip() {
    let s = server().await;
    let admin = s.setup().await;
    let client = add_client(&s, &admin).await;
    // A draft that can't be issued must not use up a number.
    let free = add_draft(&s, &admin, client, json!({ "lines": [{ "description": "a", "price": "0" }] })).await;
    assert_eq!(status(&s, &admin, Method::POST, &format!("/api/invoices/{free}/issue"), Value::Null).await, 422);

    let mut paths = vec![];
    for _ in 0..8 {
        paths.push(format!("/api/invoices/{}/issue", add_draft(&s, &admin, client, json!({})).await));
    }
    let (a, b, c, d) = tokio::join!(
        async { [send(&s, &admin, Method::POST, &paths[0], Value::Null).await, send(&s, &admin, Method::POST, &paths[1], Value::Null).await] },
        async { [send(&s, &admin, Method::POST, &paths[2], Value::Null).await, send(&s, &admin, Method::POST, &paths[3], Value::Null).await] },
        async { [send(&s, &admin, Method::POST, &paths[4], Value::Null).await, send(&s, &admin, Method::POST, &paths[5], Value::Null).await] },
        async { [send(&s, &admin, Method::POST, &paths[6], Value::Null).await, send(&s, &admin, Method::POST, &paths[7], Value::Null).await] },
    );
    let mut numbers: Vec<_> = [a, b, c, d].iter().flatten().map(|i| i["issued"]["number"].as_str().unwrap().to_owned()).collect();
    numbers.sort();
    assert_eq!(numbers, (1..=8).map(|n| format!("INV-{n:04}")).collect::<Vec<_>>());

    // Going back to a used number is refused.
    let mut settings = send(&s, &admin, Method::GET, "/api/invoice-settings", Value::Null).await;
    assert_eq!(settings["next_number"], 9);
    settings["next_number"] = json!(3);
    assert_eq!(status(&s, &admin, Method::PUT, "/api/invoice-settings", settings).await, 409);
}

#[tokio::test]
async fn payments_settle_an_invoice() {
    let s = server().await;
    let admin = s.setup().await;
    let client = add_client(&s, &admin).await;
    let (id, _) = add_issued(&s, &admin, client, json!({})).await;
    let path = format!("/api/invoices/{id}/payments");
    let pay = |amount: &str| json!({ "amount": amount });
    for bad in ["0", "-5", "178.51", "abc"] {
        assert_eq!(status(&s, &admin, Method::POST, &path, pay(bad)).await, 422, "{bad}");
    }
    send(&s, &admin, Method::POST, &path, pay("100")).await;
    assert_eq!(load(&s, &admin, id).await["stage"], "partly_paid");
    assert_eq!(status(&s, &admin, Method::POST, &format!("/api/invoices/{id}/void"), Value::Null).await, 409);
    send(&s, &admin, Method::POST, &path, pay("78.50")).await;
    assert_eq!(load(&s, &admin, id).await["stage"], "paid");
    send(&s, &admin, Method::DELETE, &format!("{path}/2"), Value::Null).await;
    assert_eq!(load(&s, &admin, id).await["totals"]["due"], 7850);
}

#[tokio::test]
async fn unpaid_invoices_become_overdue_the_day_after() {
    let s = server().await;
    let admin = s.setup().await;
    let client = add_client(&s, &admin).await;
    let today = Date::today(&s.app.config);
    let (due_today, _) = add_issued(&s, &admin, client, json!({ "date": "2026-01-01", "due": today.iso() })).await;
    let (late, _) = add_issued(&s, &admin, client, json!({ "date": "2026-01-01", "due": "2026-01-15" })).await;
    assert_eq!(load(&s, &admin, due_today).await["stage"], "sent");
    assert_eq!(load(&s, &admin, late).await["stage"], "overdue");
    send(&s, &admin, Method::POST, &format!("/api/invoices/{late}/void"), Value::Null).await;
    assert_eq!(load(&s, &admin, late).await["stage"], "void");
}

#[tokio::test]
async fn only_editors_see_invoices() {
    let s = server().await;
    let admin = s.setup().await;
    let client = add_client(&s, &admin).await;
    let id = add_draft(&s, &admin, client, json!({})).await;
    let (viewer, editor) = (s.add_user(&admin, "viewer").await, s.add_user(&admin, "editor").await);
    let paths = [
        "/invoices", "/invoices/new", "/invoices/export.csv", "/clients", "/clients/new", "/api/invoices", "/api/clients",
        "/api/invoice-settings", &format!("/invoices/{id}"), &format!("/invoices/{id}/pdf"), &format!("/invoices/{id}/edit"),
        &format!("/invoices/{id}/issue"), &format!("/invoices/{id}/delete"), &format!("/api/invoices/{id}"),
        &format!("/clients/{client}/edit"), &format!("/clients/{client}/delete"),
    ];
    for path in paths {
        assert_eq!(s.page(&viewer, path).await.0, 403, "{path}");
        assert_eq!(s.page(&editor, path).await.0, 200, "{path}");
    }
    assert_eq!(s.page(&editor, "/invoices/settings").await.0, 403);
    assert!(!s.page(&viewer, "/").await.1.contains("href=\"/invoices\""));
}

#[tokio::test]
async fn the_private_link_shows_only_its_invoice() {
    let s = server().await;
    let admin = s.setup().await;
    let client = add_client(&s, &admin).await;
    let (_, issued) = add_issued(&s, &admin, client, json!({ "notes": "<script>alert(1)</script>" })).await;
    let token = issued["issued"]["token"].as_str().unwrap();
    let (code, html) = s.page("", &format!("/i/{token}")).await;
    assert_eq!(code, 200);
    assert!(html.contains("INV-0001") && html.contains("EUR 178.50") && html.contains("Müller &amp; Söhne"), "{html}");
    assert!(html.contains("&lt;script&gt;") && !html.contains("<script"));
    assert!(!html.contains("/invoices"), "no way into the dashboard");
    for wrong in ["x".to_owned(), token[1..].to_owned(), format!("{}0", &token[..token.len() - 1]), format!("{token}0")] {
        if wrong != token {
            assert_eq!(s.page("", &format!("/i/{wrong}")).await.0, 404);
        }
    }
}

#[tokio::test]
async fn the_pdf_has_the_invoice() {
    let s = server().await;
    let admin = s.setup().await;
    let client = add_client(&s, &admin).await;
    let lines: Vec<_> = (1..=90).map(|n| json!({ "description": format!("Item {n}"), "price": "10" })).collect();
    let (id, issued) = add_issued(&s, &admin, client, json!({ "lines": lines })).await;
    let token = issued["issued"]["token"].as_str().unwrap();
    for (cookie, path) in [(admin.as_str(), format!("/invoices/{id}/pdf")), ("", format!("/i/{token}/pdf"))] {
        let response = s.request(cookie, Method::GET, &path).send().await.unwrap();
        assert_eq!(response.headers()["content-type"], "application/pdf");
        assert_eq!(response.headers()["content-disposition"], "attachment; filename=\"Invoice-INV-0001.pdf\"");
        let pdf = String::from_utf8_lossy(&response.bytes().await.unwrap()).into_owned();
        assert!(pdf.starts_with("%PDF-") && pdf.trim_end().ends_with("%%EOF"));
        assert!(pdf.contains("(Item 1)") && pdf.contains("(Item 90)") && pdf.contains("(EUR 1,071.00)"));
        assert!(pdf.contains("(Page 1 of 3)") && pdf.contains("(Page 3 of 3)"));
    }
    // Letters the built-in fonts lack are named instead of printed wrong.
    let polish = json!({ "lines": [{ "description": "Łódź", "price": "1" }] });
    let id = add_draft(&s, &admin, client, polish).await;
    let (code, html) = s.page(&admin, &format!("/invoices/{id}/pdf")).await;
    assert!(code == 422 && html.contains("Łź"), "{html}");
}

#[tokio::test]
async fn the_forms_work_like_in_a_browser() {
    let s = server().await;
    let admin = s.setup().await;
    let (code, _) = s.send_form(&admin, "/clients/new", "name=Acme&address=Main+St+1%0D%0ATown&email=&tax_id=").await;
    assert_eq!(code, 303);
    let good = "client_id=1&currency=USD&date=2026-03-01&due=&tax_rate=10&notes=&description=One&quantity=2&price=5\
        &description=&quantity=&price=&description=Two&quantity=&price=1.50";
    assert_eq!(s.send_form(&admin, "/invoices/new", good).await.0, 303);
    let saved = load(&s, &admin, 1).await;
    assert_eq!((saved["totals"]["total"].as_i64(), saved["due"].as_str()), (Some(1265), Some("2026-03-15")));

    // A mistake, and "Add more rows", both keep what was typed and save nothing.
    let post = |form: &'static str| s.request(&admin, Method::POST, "/invoices/new")
        .header("content-type", "application/x-www-form-urlencoded").body(form).send();
    let wrong = post("client_id=1&currency=USD&date=2026-03-01&description=Keep+me&quantity=1&price=1,50").await.unwrap();
    assert_eq!(wrong.status(), 422);
    let html = wrong.text().await.unwrap();
    assert!(html.contains("Keep me") && html.contains("Line 1: price must be a number like 1234.56, without commas"), "{html}");
    let more = post("client_id=1&description=Keep+me&quantity=1&price=2&more=1").await.unwrap();
    assert_eq!(more.status(), 200);
    assert_eq!(more.text().await.unwrap().matches("name=\"description\"").count(), 5);
    assert_eq!(send(&s, &admin, Method::GET, "/api/invoices", Value::Null).await.as_array().unwrap().len(), 1);

    assert_eq!(s.send_form(&admin, "/invoices/1/issue", "").await.0, 303);
    assert_eq!(s.send_form(&admin, "/invoices/1/payments", "amount=12.65&date=2026-03-05&note=Bank").await.0, 303);
    let (_, html) = s.page(&admin, "/invoices/1").await;
    assert!(html.contains("Paid") && html.contains("5 Mar 2026"), "{html}");
}

#[tokio::test]
async fn the_spreadsheet_is_safe_to_open() {
    let s = server().await;
    let admin = s.setup().await;
    let client = send(&s, &admin, Method::POST, "/api/clients", json!({ "name": "=1+1, \"Ltd\"" })).await["id"].as_u64().unwrap();
    add_draft(&s, &admin, client, json!({ "date": "2026-03-01", "due": "2026-03-02" })).await;
    let (_, csv) = s.page(&admin, "/invoices/export.csv").await;
    let row = csv.lines().nth(1).unwrap();
    assert_eq!(row, "\"Draft\",\"'=1+1, \"\"Ltd\"\"\",Draft,2026-03-01,2026-03-02,EUR,150.00,28.50,178.50,0.00,0.00");
}

#[tokio::test]
async fn invoicing_can_be_switched_off() {
    let s = server_with("[apps]\ninvoices = false").await;
    let admin = s.setup().await;
    assert_eq!(s.page(&admin, "/invoices").await.0, 404);
    assert_eq!(s.page(&admin, "/").await.0, 200);
}
