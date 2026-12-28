//! Several hubs in one mesh, by priority (docs/protocol.md "Shared hubs").
//!
//! Every PC that holds the mesh root key can be the hub; the signed list names the one that is it now
//! (`hub.deviceId`). Their priority is their order in the list's `members`, so it is signed and travels
//! with the list, and devices that know nothing of shared hubs accept it as it is.
//!
//! `<home>/hub/hubs.json`: `{"hubs": [ids known to hold the root key], "own": [this PC's hub URLs]}`.
//! It is only a note about who may lead: what a device trusts is always the root-signed list.

use anyhow::Result;
use serde_json::{json, Value};
use std::path::Path;

fn file(home: &Path) -> std::path::PathBuf {
    home.join("hub").join("hubs.json")
}

fn read(home: &Path) -> Value {
    std::fs::read(file(home)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}))
}

fn write(home: &Path, v: &Value) -> Result<()> {
    crate::trust::write_file_atomic(&file(home), v.to_string().as_bytes(), false)
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn ids(list: &Value, key: &str) -> Vec<String> {
    list[key].as_array().map(|a| a.iter().filter_map(|m| m["deviceId"].as_str().map(String::from)).collect()).unwrap_or_default()
}

/// The devices known to hold the root key, besides this one.
pub fn known(home: &Path) -> Vec<String> {
    strings(&read(home)["hubs"])
}

pub fn remember(home: &Path, id: &str) {
    let mut v = read(home);
    let mut hubs = strings(&v["hubs"]);
    if !hubs.iter().any(|h| h == id) {
        hubs.push(id.into());
        v["hubs"] = json!(hubs);
        let _ = write(home, &v);
    }
}

/// This PC's own hub URLs; None until it shared its mesh (then all of the list's are its own).
pub fn own_urls(home: &Path) -> Option<Vec<String>> {
    Some(read(home)).filter(|v| v["own"].is_array()).map(|v| strings(&v["own"]))
}

pub fn set_own_urls(home: &Path, urls: &[String]) {
    let mut v = read(home);
    v["own"] = json!(urls);
    let _ = write(home, &v);
}

/// The hub changed its URLs from `before` to `after`: those that came from another hub stay not its own.
pub fn urls_changed(home: &Path, before: &[String], after: &[String]) {
    if let Some(own) = own_urls(home) {
        let own: Vec<String> = after.iter().filter(|u| own.contains(u) || !before.contains(u)).cloned().collect();
        set_own_urls(home, &own);
    }
}

pub fn forget_all(home: &Path) {
    let _ = std::fs::remove_file(file(home));
}

pub fn is_member(list: &Value, id: &str) -> bool {
    list["members"].as_array().is_some_and(|a| a.iter().any(|m| m["deviceId"] == id))
}

pub fn is_revoked(list: &Value, id: &str) -> bool {
    list["revoked"].as_array().is_some_and(|a| a.iter().any(|m| m["deviceId"] == id))
}

/// The members of `list` that can be the hub, the first choice first.
pub fn order(list: &Value, me: &str, known: &[String]) -> Vec<String> {
    let hub = list["hub"]["deviceId"].as_str().unwrap_or_default();
    ids(list, "members").into_iter().filter(|id| id == me || id == hub || known.contains(id)).collect()
}

/// Whether `a` comes before `b` in the priority. One that is not listed comes last.
pub fn before(order: &[String], a: &str, b: &str) -> bool {
    let at = |id: &str| order.iter().position(|x| x == id).unwrap_or(usize::MAX);
    at(a) < at(b)
}

/// One list out of two versions of it: members of either, revocations of either (a revocation wins),
/// `hub` as the hub. The newer list gives the order; `mine` wins for a member in both. The caller sets
/// version, time and URLs. None when `hub` is in neither list.
pub fn merge(mine: &Value, theirs: &Value, hub: &str, also_revoked: &[(String, u64)]) -> Option<Value> {
    let newer = if theirs["version"].as_f64() >= mine["version"].as_f64() { theirs } else { mine };
    let older = if std::ptr::eq(newer, theirs) { mine } else { theirs };
    let mut revoked: Vec<Value> = vec![];
    let extra: Vec<Value> = also_revoked.iter().map(|(d, at)| json!({ "deviceId": d, "revokedAt": at })).collect();
    for r in [mine, theirs].iter().flat_map(|l| l["revoked"].as_array().cloned().unwrap_or_default()).chain(extra) {
        if r["deviceId"] != hub && !revoked.iter().any(|x| x["deviceId"] == r["deviceId"]) {
            revoked.push(r);
        }
    }
    let mut members: Vec<Value> = vec![];
    for id in ids(newer, "members").into_iter().chain(ids(older, "members")) {
        if members.iter().any(|m| m["deviceId"] == id.as_str()) || revoked.iter().any(|r| r["deviceId"] == id.as_str()) {
            continue;
        }
        let find = |l: &Value| l["members"].as_array().and_then(|a| a.iter().find(|m| m["deviceId"] == id.as_str()).cloned());
        let mut m = find(mine).or_else(|| find(theirs))?;
        m["role"] = json!(if id == hub { "hub" } else { "member" });
        members.push(m);
    }
    if !members.iter().any(|m| m["deviceId"] == hub) {
        return None;
    }
    let mut list = newer.clone();
    list["hub"]["deviceId"] = json!(hub);
    list["members"] = Value::Array(members);
    list["revoked"] = Value::Array(revoked);
    Some(list)
}

/// The URLs of a list this PC (`own`) signs as the hub: its own first, then those of the other hubs, so a
/// device away from home finds whichever of them is on.
pub fn urls(own: &[String], list: &Value) -> Vec<String> {
    let others = strings(&list["hub"]["urls"]).into_iter().filter(|u| !own.contains(u));
    own.iter().cloned().chain(others).collect()
}

/// Whether both lists name the same members and revocations: nothing would be lost by taking either.
pub fn same_devices(a: &Value, b: &Value) -> bool {
    let set = |l: &Value, k: &str| ids(l, k).into_iter().collect::<std::collections::BTreeSet<_>>();
    set(a, "members") == set(b, "members") && set(a, "revoked") == set(b, "revoked")
}

/// The members in the wanted hub order: the hubs swap places among themselves, everyone else stays.
pub fn reorder(list: &Value, wanted: &[String]) -> Value {
    let all = list["members"].as_array().cloned().unwrap_or_default();
    let mut next = wanted.iter().filter_map(|id| all.iter().find(|m| m["deviceId"] == id.as_str()).cloned());
    let members: Vec<Value> = all.iter().map(|m| if wanted.iter().any(|w| m["deviceId"] == w.as_str()) { next.next().unwrap_or_else(|| m.clone()) } else { m.clone() }).collect();
    let mut out = list.clone();
    out["members"] = Value::Array(members);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(version: u64, hub: &str, members: &[&str], revoked: &[&str], urls: &[&str]) -> Value {
        json!({
            "version": version, "hub": { "deviceId": hub, "urls": urls },
            "members": members.iter().map(|m| json!({ "deviceId": m, "role": if *m == hub { "hub" } else { "member" } })).collect::<Vec<_>>(),
            "revoked": revoked.iter().map(|m| json!({ "deviceId": m, "revokedAt": 1 })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn merge_loses_nobody_and_revocations_win() {
        let u = list(5, "u", &["u", "w", "phone", "gone"], &[], &[]);
        let w = list(6, "w", &["w", "u", "phone", "tab", "gone"], &["gone"], &[]);
        let w = { let mut w = w; w["members"].as_array_mut().unwrap().pop(); w };
        for (a, b) in [(&u, &w), (&w, &u)] {
            let m = merge(a, b, "u", &[]).unwrap();
            assert_eq!(ids(&m, "members"), ["w", "u", "phone", "tab"], "the newer list gives the order");
            assert_eq!(ids(&m, "revoked"), ["gone"]);
            assert_eq!(m["members"].as_array().unwrap().iter().filter(|x| x["role"] == "hub").map(|x| x["deviceId"].clone()).collect::<Vec<_>>(), [json!("u")]);
        }
        assert!(merge(&u, &w, "nobody", &[]).is_none());
    }

    #[test]
    fn priority_is_the_member_order() {
        let l = list(1, "u", &["phone", "u", "tab", "w"], &[], &[]);
        let o = order(&l, "w", &[]);
        assert_eq!(o, ["u", "w"]);
        assert!(before(&o, "u", "w") && !before(&o, "w", "u") && before(&o, "w", "stranger"));
        assert_eq!(ids(&reorder(&l, &["w".into(), "u".into()]), "members"), ["phone", "w", "tab", "u"]);
    }

    #[test]
    fn urls_keep_both_hubs() {
        let l = list(1, "u", &["u"], &[], &["wss://u", "wss://w"]);
        assert_eq!(urls(&["wss://w".into()], &l), ["wss://w", "wss://u"]);
        let d = std::env::temp_dir().join(format!("md-hubs-{}", std::process::id()));
        std::fs::create_dir_all(d.join("hub")).unwrap();
        assert_eq!(own_urls(&d), None);
        urls_changed(&d, &[], &["wss://x".into()]);
        assert_eq!(own_urls(&d), None, "not shared: nothing to tell apart");
        set_own_urls(&d, &[]);
        urls_changed(&d, &["wss://u".into()], &["wss://w".into(), "wss://u".into()]);
        assert_eq!(own_urls(&d).unwrap(), ["wss://w"]);
        remember(&d, "u");
        remember(&d, "u");
        assert_eq!(known(&d), ["u"]);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
