//! One TXT record in a zone at Cloudflare.
//!
//! Prior art: lego `1da5445c`, `providers/dns/cloudflare/`, MIT, read and not copied. It looks the zone up by its name,
//! which needs one more right. Here the ID stands in the file. It also remembers the ID of the record that it made. We
//! look for our own text each time, so a restart forgets nothing.
use super::*;
use kermanich_acme::{Ask, Wire};
use kermanich_proto::secrets::Hidden;
use serde_json::{Value as Json, json};

const API: &str = "https://api.cloudflare.com/client/v4/zones";

fn bad(t: String) -> Fault {
    Fault::new("Cloudflare", t)
}
async fn ask(
    wire: &dyn Wire,
    token: &Hidden,
    method: &'static str,
    path: &str,
    body: &Json,
) -> Result<Json, Fault> {
    let body = if body.is_null() { vec![] } else { body.to_string().into_bytes() };
    let q = Ask { method, url: format!("{API}/{path}"), body, token: Some(token.clone()) };
    let a = wire.send(q).await.map_err(|e| bad(format!("Cloudflare does not answer: {e}")))?;
    let j: Json = serde_json::from_slice(&a.body).unwrap_or(Json::Null);
    if a.status / 100 == 2 && j["success"] == json!(true) {
        return Ok(j);
    }
    // Its words, but no more than a line of them.
    let said: String = j["errors"][0]["message"].as_str().unwrap_or_default().chars().take(200).collect();
    Err(bad(match a.status {
        401 | 403 => format!(
            "Cloudflare refuses the token. It needs the right Zone / DNS / Edit for this zone. {said}"
        ),
        404 => format!("Cloudflare does not know this zone. Is `cloudflare.zone` its ID? {said}"),
        429 => "Cloudflare wants fewer requests for now".into(),
        s => format!("Cloudflare says {s}. {said}"),
    }))
}
/// Adds this text to a name, or takes exactly this one away. It can be repeated.
pub async fn change(
    wire: &dyn Wire,
    token: &Hidden,
    zone: &str,
    name: &str,
    text: &str,
    there: bool,
) -> Result<(), Fault> {
    // Both are checked: 32 hexadecimal signs, and a name in small letters without anything else.
    let path = format!("{zone}/dns_records?type=TXT&name={name}&per_page=100");
    let list = ask(wire, token, "GET", &path, &Json::Null).await?;
    let all = list["result"].as_array().ok_or_else(|| bad("Cloudflare gives no list".into()))?;
    let is = |r: &&Json| {
        let content = r["content"].as_str().unwrap_or_default().trim_matches('"');
        content == text
            && r["type"] == "TXT"
            && r["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))
    };
    let mine: Vec<&str> = all.iter().filter(is).filter_map(|r| r["id"].as_str()).collect();
    if there {
        if mine.is_empty() {
            let r = json!({"type": "TXT", "name": name, "content": format!("\"{text}\""), "ttl": 60});
            ask(wire, token, "POST", &format!("{zone}/dns_records"), &r).await?;
        }
        return Ok(());
    }
    for id in mine.into_iter().filter(|id| hex(id)) {
        ask(wire, token, "DELETE", &format!("{zone}/dns_records/{id}"), &Json::Null).await?;
    }
    Ok(())
}
/// As all IDs there look.
pub fn hex(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
/// The key of a whole account, which may do everything. A token looks different.
pub fn is_global(key: &str) -> bool {
    key.len() == 37 && key.bytes().all(|b| b.is_ascii_hexdigit())
}
