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

/// Adds a deal and its client.
async fn add_deal(s: &Server, cookie: &str, changes: Value) -> Value {
    let mut body = json!({ "title": "Website", "currency": "EUR", "value": "1500.50" });
    body.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
    if body.get("client_id").is_none() {
        body["new_client"] = json!("Acme");
    }
    send(s, cookie, Method::POST, "/api/deals", body).await
}

#[tokio::test]
async fn a_deal_moves_from_new_to_won_to_invoice() {
    let s = server().await;
    let admin = s.setup().await;
    let deal = add_deal(&s, &admin, json!({})).await;
    assert_eq!((&deal["stage"], &deal["value"], &deal["outcome"]), (&json!("New"), &json!(150_050), &json!("open")));
    let stage = |name: &str| json!({ "stage": name });
    assert_eq!(status(&s, &admin, Method::PUT, "/api/deals/1/stage", stage("Nope")).await, 422);
    assert_eq!(send(&s, &admin, Method::PUT, "/api/deals/1/stage", stage("Contacted")).await["stage"], "Contacted");
    assert_eq!(status(&s, &admin, Method::POST, "/api/deals/1/invoice", Value::Null).await, 409, "not won yet");

    let won = send(&s, &admin, Method::PUT, "/api/deals/1/outcome", json!({ "outcome": "won" })).await;
    assert!(won["closed"].is_string());
    assert_eq!(status(&s, &admin, Method::PUT, "/api/deals/1/stage", stage("New")).await, 409, "closed");
    let id = send(&s, &admin, Method::POST, "/api/deals/1/invoice", Value::Null).await["invoice_id"].as_u64().unwrap();
    let invoice = send(&s, &admin, Method::GET, &format!("/api/invoices/{id}"), Value::Null).await;
    assert_eq!((&invoice["totals"]["total"], &invoice["client_name"], &invoice["stage"]), (&json!(150_050), &json!("Acme"), &json!("draft")));

    // One invoice per deal, unless the draft was deleted.
    assert_eq!(status(&s, &admin, Method::POST, "/api/deals/1/invoice", Value::Null).await, 409);
    send(&s, &admin, Method::DELETE, &format!("/api/invoices/{id}"), Value::Null).await;
    send(&s, &admin, Method::POST, "/api/deals/1/invoice", Value::Null).await;
}

#[tokio::test]
async fn a_lost_deal_keeps_its_reason_until_reopened() {
    let s = server().await;
    let admin = s.setup().await;
    add_deal(&s, &admin, json!({})).await;
    let lost = send(&s, &admin, Method::PUT, "/api/deals/1/outcome", json!({ "outcome": "lost", "reason": "Too expensive" })).await;
    assert_eq!(lost["lost_reason"], "Too expensive");
    assert!(s.page(&admin, "/deals?show=lost").await.1.contains("Too expensive"));
    let open = send(&s, &admin, Method::PUT, "/api/deals/1/outcome", json!({ "outcome": "open" })).await;
    assert_eq!((&open["lost_reason"], &open["closed"]), (&json!(""), &Value::Null));
}

#[tokio::test]
async fn mistakes_are_refused_and_save_nothing() {
    let s = server().await;
    let admin = s.setup().await;
    s.add_user(&admin, "viewer").await;
    let good = json!({ "title": "A", "currency": "EUR", "new_client": "Acme" });
    for bad in [
        json!({ "title": " " }), json!({ "currency": "XXX" }), json!({ "value": "-1" }), json!({ "value": "1,50" }),
        json!({ "new_client": "" }), json!({ "client_id": 9, "new_client": "" }), json!({ "person_id": 9 }),
        json!({ "owner": 9 }), json!({ "owner": 2 }), json!({ "stage": "Nope" }), json!({ "expected": "soon" }),
    ] {
        let mut body = good.clone();
        body.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
        assert_eq!(status(&s, &admin, Method::POST, "/api/deals", body).await, 422, "{bad}");
    }
    assert_eq!(send(&s, &admin, Method::GET, "/api/clients", Value::Null).await, json!([]), "no half-saved clients");
}

#[tokio::test]
async fn deleting_leaves_nothing_dangling() {
    let s = server().await;
    let admin = s.setup().await;
    let person = json!({ "name": "Maya", "new_client": "Acme" });
    let client = send(&s, &admin, Method::POST, "/api/people", person).await["client_id"].clone();
    add_deal(&s, &admin, json!({ "client_id": client, "person_id": 1 })).await;
    for (kind, id) in [("client", 1), ("person", 1), ("deal", 1)] {
        let about = json!({ "kind": kind, "id": id });
        send(&s, &admin, Method::POST, "/api/notes", json!({ "text": kind, "about": about })).await;
        send(&s, &admin, Method::POST, "/api/tasks", json!({ "text": kind, "about": about })).await;
    }
    assert_eq!(status(&s, &admin, Method::DELETE, "/api/clients/1", Value::Null).await, 409, "has a deal");
    let left = async || {
        let notes = send(&s, &admin, Method::GET, "/api/notes", Value::Null).await;
        let tasks = send(&s, &admin, Method::GET, "/api/tasks", Value::Null).await;
        (notes.as_array().unwrap().len(), tasks.as_array().unwrap().len())
    };
    send(&s, &admin, Method::DELETE, "/api/people/1", Value::Null).await;
    assert_eq!(send(&s, &admin, Method::GET, "/api/deals/1", Value::Null).await["person_id"], Value::Null);
    assert_eq!(left().await, (2, 2));
    send(&s, &admin, Method::DELETE, "/api/deals/1", Value::Null).await;
    assert_eq!(left().await, (1, 1));

    send(&s, &admin, Method::POST, "/api/people", json!({ "name": "Sam", "client_id": 1 })).await;
    send(&s, &admin, Method::DELETE, "/api/clients/1", Value::Null).await;
    assert_eq!(send(&s, &admin, Method::GET, "/api/people/2", Value::Null).await["client_id"], Value::Null);
    assert_eq!(left().await, (0, 0));
}

#[tokio::test]
async fn follow_ups_are_sorted_and_finished() {
    let s = server().await;
    let admin = s.setup().await;
    for (text, due) in [("later", "2027-05-01"), ("late", "2026-01-01"), ("today", "")] {
        send(&s, &admin, Method::POST, "/api/tasks", json!({ "text": text, "due": due })).await;
    }
    let texts = async |path: &str| -> Vec<String> {
        let tasks = send(&s, &admin, Method::GET, path, Value::Null).await;
        tasks.as_array().unwrap().iter().map(|t| t["text"].as_str().unwrap().to_owned()).collect()
    };
    let open = texts("/api/tasks").await;
    assert_eq!(open[0], "late");
    send(&s, &admin, Method::PUT, "/api/tasks/2", json!({ "done": true })).await;
    assert_eq!(texts("/api/tasks").await.len(), 2);
    assert_eq!(texts("/api/tasks?done=true").await, ["late"]);
}

#[tokio::test]
async fn viewers_see_no_personal_data() {
    let s = server().await;
    let admin = s.setup().await;
    send(&s, &admin, Method::POST, "/api/people", json!({ "name": "Maya", "new_client": "Acme" })).await;
    add_deal(&s, &admin, json!({ "client_id": 1 })).await;
    let (viewer, editor) = (s.add_user(&admin, "viewer").await, s.add_user(&admin, "editor").await);
    for path in [
        "/deals", "/deals/new", "/deals/1", "/deals/1/edit", "/deals/1/lost", "/deals/1/delete", "/deals/export.csv",
        "/people", "/people/new", "/people/1", "/people/1/edit", "/people/1/delete", "/people/export.csv", "/tasks",
        "/clients", "/clients/1", "/api/people", "/api/people/1", "/api/deals", "/api/deals/1", "/api/notes", "/api/tasks",
    ] {
        assert_eq!(s.page(&viewer, path).await.0, 403, "{path}");
        assert_eq!(s.page(&editor, path).await.0, 200, "{path}");
    }
    let note = json!({ "text": "x", "about": { "kind": "deal", "id": 1 } });
    assert_eq!(status(&s, &viewer, Method::POST, "/api/notes", note).await, 403);
}

#[tokio::test]
async fn the_forms_work_like_in_a_browser() {
    let s = server().await;
    let admin = s.setup().await;
    let person = "name=Maya+Lee&job=Buyer&email=maya%40acme.example&phone=%2B49+40+1234&client_id=0&new_client=Acme";
    assert_eq!(s.send_form(&admin, "/people/new", person).await.0, 303);
    let deal = "title=Website&client_id=1&new_client=&person_id=1&owner=1&value=900&currency=EUR&stage=New&expected=2027-01-15";
    assert_eq!(s.send_form(&admin, "/deals/new", deal).await.0, 303);
    let wrong = "title=Keep+me&client_id=0&new_client=&person_id=0&owner=0&value=&currency=EUR&stage=New&expected=";
    let answer = s.request(&admin, Method::POST, "/deals/new").header("content-type", "application/x-www-form-urlencoded").body(wrong).send().await.unwrap();
    assert_eq!(answer.status(), 422);
    let html = answer.text().await.unwrap();
    assert!(html.contains("Keep me") && html.contains("Choose a client or type a new one"), "{html}");

    assert_eq!(s.send_form(&admin, "/deals/1/stage", "stage=Contacted&back=board").await.0, 303);
    assert_eq!(s.send_form(&admin, "/tasks", "text=Call+back&due=2027-01-02&owner=1&about=deal%2F1").await.0, 303);
    assert_eq!(s.send_form(&admin, "/notes", "text=%3Cb%3EHello%3C%2Fb%3E&about=deal%2F1").await.0, 303);
    let (_, html) = s.page(&admin, "/deals/1").await;
    assert!(html.contains("Call back") && html.contains("&lt;b&gt;Hello") && html.contains("Maya Lee"), "{html}");
    let (_, client) = s.page(&admin, "/clients/1").await;
    assert!(client.contains("Call back") && client.contains("Website") && client.contains("Maya Lee"), "{client}");
    assert_eq!(s.send_form(&admin, "/tasks/1", "action=done&about=deal%2F1").await.0, 303);
    assert!(!s.page(&admin, "/deals/1").await.1.contains("Call back"));
    assert_eq!(s.send_form(&admin, "/deals/1/outcome", "outcome=won").await.0, 303);
    assert_eq!(s.send_form(&admin, "/deals/1/invoice", "").await.0, 303);
    assert!(s.page(&admin, "/deals/1").await.1.contains("Draft invoice"));
}

#[tokio::test]
async fn stages_come_from_the_settings_file() {
    let s = server_with("[crm]\nstages = [\"Lead\", \"Visit\"]\n[apps]\ninvoices = false").await;
    let admin = s.setup().await;
    assert_eq!(add_deal(&s, &admin, json!({})).await["stage"], "Lead");
    // A stage that was later removed from the settings still shows its deals.
    s.app.db.write(|w| {
        let mut deal: super::Deal = w.get(super::DEALS, 1)?.unwrap();
        deal.stage = "Old".into();
        w.put(super::DEALS, 1, &deal)
    }).unwrap();
    let (_, html) = s.page(&admin, "/deals").await;
    assert!(html.contains("Removed stages") && html.contains("→ Lead"), "{html}");
    assert_eq!(s.page(&admin, "/deals/1/edit").await.0, 200);
    for bad in ["[]", "[\"\"]", "[\"A\", \"A\"]"] {
        assert!(crate::config::Config::parse(&format!("[client]\nname = \"A\"\n[crm]\nstages = {bad}")).is_err(), "{bad}");
    }
}
