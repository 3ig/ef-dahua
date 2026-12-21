//! Find out how a device answers questions about moving cameras and about
//! events. Only asks: nothing is moved or changed.

use std::collections::BTreeMap;

use dh_client::{Device, Motion, Time, TimeForm, Way};
use serde_json::{json, Value};

const DAYS: i64 = 3;

/// A value without texts, which could identify the device or its owner.
fn hide(v: &Value) -> Value {
    match v {
        Value::String(_) => "(text)".into(),
        Value::Array(a) => a.iter().map(hide).collect(),
        Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), hide(v))).collect(),
        other => other.clone(),
    }
}

fn short(v: &Value) -> String {
    let text = hide(v).to_string();
    match text.char_indices().nth(900) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text,
    }
}

/// Make a call and show the answer. Returns its result and its content.
async fn ask(
    device: &Device,
    method: &str,
    object: Option<u64>,
    params: Value,
    show: bool,
) -> Option<(Value, Value)> {
    let params = Some(params).filter(|p| !p.is_null());
    match device.call_object(method, object, params).await {
        Ok(r) => {
            let result = r.result.clone().unwrap_or(Value::Null);
            let error = r.error.as_ref().map(|e| format!(", error {}", e.code));
            let content = r.params.unwrap_or(Value::Null);
            let shown = if show { short(&content) } else { "…".into() };
            let error = error.unwrap_or_default();
            println!("  {method}: result {}{error}, {shown}", short(&result));
            Some((result, content))
        }
        Err(e) => {
            println!("  {method}: {e}");
            None
        }
    }
}

async fn movement(device: &Device) {
    println!("Which cameras can be moved:");
    let params = json!({ "type": "Input" });
    let method = "LogicDeviceManager.getVideoChannelsInfo";
    ask(device, method, None, params, true).await;
    for channel in 0..device.channels().min(16) {
        println!(" camera {}", channel + 1);
        let about = json!({ "channel": channel });
        let made = ask(device, "ptz.factory.instance", None, about.clone(), true).await;
        let object = made.and_then(|m| m.0.as_u64()).filter(|o| *o > 0);
        let caps = "ptz.getCurrentProtocolCaps";
        if object.is_some() {
            ask(device, caps, object, Value::Null, true).await;
        }
        ask(device, caps, object, about.clone(), true).await;
        ask(device, "ptz.getPresets", object, about.clone(), true).await;
        ask(device, "ptz.getStatus", object, about, true).await;
        if object.is_some() {
            ask(device, "ptz.destroy", object, Value::Null, false).await;
        }
    }
}

/// Count what the given members of some entries say.
fn tally(entries: &[Value], members: &[&str], counts: &mut BTreeMap<String, usize>) {
    for e in entries {
        let text: Vec<String> = members
            .iter()
            .map(|m| format!("{m} {}", e.get(*m).unwrap_or(&Value::Null)))
            .collect();
        *counts.entry(text.join(", ")).or_default() += 1;
    }
}

fn print(counts: &BTreeMap<String, usize>) {
    for (what, count) in counts.iter().take(30) {
        println!("  {count} × {what}");
    }
}

fn list<'a>(content: &'a Value, name: &str) -> &'a [Value] {
    let list = content.get(name).and_then(Value::as_array);
    list.map(Vec::as_slice).unwrap_or_default()
}

async fn files(device: &Device, form: TimeForm, from: Time, to: Time) {
    println!("Why recordings were made, in {DAYS} days:");
    let mut counts = BTreeMap::new();
    let names = match form {
        TimeForm::Utc => ("StartTimeRealUTC", "EndTimeRealUTC"),
        TimeForm::Local => ("StartTime", "EndTime"),
    };
    let text = |t: Time| match form {
        TimeForm::Utc => t.utc_text(),
        TimeForm::Local => t.local_text(),
    };
    for channel in 0..device.channels().min(16) {
        let create = "mediaFileFind.factory.create";
        let made = device.call(create, None).await;
        let Some(finder) = made.ok().and_then(|r| r.object_id()) else {
            return println!("  no search possible");
        };
        let condition = json!({ "Channel": channel, "Types": ["dav"],
            names.0: text(from), names.1: text(to) });
        let find = Some(json!({ "condition": condition }));
        let _ = device
            .call_object("mediaFileFind.findFile", Some(finder), find)
            .await;
        for _ in 0..20 {
            let params = Some(json!({ "count": 32 }));
            let next = "mediaFileFind.findNextFile";
            let Ok(page) = device.call_object(next, Some(finder), params).await else {
                break;
            };
            let content = page.params.unwrap_or_default();
            let infos = list(&content, "infos");
            tally(infos, &["Flags", "Events"], &mut counts);
            if infos.len() < 32 {
                break;
            }
        }
        for method in ["mediaFileFind.close", "mediaFileFind.destroy"] {
            let _ = device.call_object(method, Some(finder), None).await;
        }
    }
    print(&counts);
}

async fn detections(device: &Device, from: Time, to: Time) {
    println!("Persons and vehicles:");
    let channels: Vec<u8> = (0..device.channels().min(16)).collect();
    let condition = json!({ "Channels": channels, "Order": "ascOrder",
        "StartTime": from.local_text(), "EndTime": to.local_text(),
        "SmdType": ["smdTypeHuman", "smdTypeVehicle"] });
    let params = json!({ "Condition": condition });
    let started = ask(device, "SmdDataFinder.startFind", None, params, true).await;
    let token = started.map_or(Value::Null, |s| s.1["Token"].clone());
    if token.as_u64().unwrap_or(0) > 0 {
        let params = json!({ "Token": token, "Offset": 0, "Count": 100 });
        let page = ask(device, "SmdDataFinder.doFind", None, params, false).await;
        if let Some((_, content)) = page {
            let entries = list(&content, "SmdInfo");
            let mut counts = BTreeMap::new();
            tally(entries, &["Type", "Channel"], &mut counts);
            print(&counts);
            if let Some(e) = entries.first() {
                println!("  one: {}", short(e));
                println!("  from {} to {}", e["StartTime"], e["EndTime"]);
            }
        }
        let params = json!({ "Token": token });
        ask(device, "SmdDataFinder.stopFind", None, params, false).await;
    }
}

async fn log(device: &Device, what: &str, types: Value, from: Time, to: Time) {
    println!("Device log, {what}:");
    let mut condition = json!({ "StartTime": from.local_text(), "EndTime": to.local_text(),
        "Order": "Descent", "Translate": true });
    if !types.is_null() {
        condition["Types"] = types;
    }
    let params = json!({ "condition": condition });
    let started = ask(device, "log.startFind", None, params, true).await;
    let token = started.map_or(Value::Null, |s| s.1["token"].clone());
    if token.as_u64().unwrap_or(0) == 0 {
        return;
    }
    let about = json!({ "token": token });
    ask(device, "log.getCount", None, about.clone(), true).await;
    let mut counts = BTreeMap::new();
    let mut offset = 0;
    while offset < 2000 {
        let params = Some(json!({ "token": token, "offset": offset, "count": 100 }));
        let Ok(page) = device.call("log.doSeekFind", params).await else {
            break;
        };
        let content = page.params.unwrap_or_default();
        let items = list(&content, "items");
        // Other members can hold user names and addresses.
        tally(items, &["Type", "Code", "Channel", "Channels"], &mut counts);
        offset += items.len();
        if items.is_empty() {
            break;
        }
    }
    println!("  read: {offset}");
    print(&counts);
    ask(device, "log.stopFind", None, about, false).await;
}

/// Whether the cameras look for events at all.
async fn settings(device: &Device) {
    println!("What the cameras look for:");
    for name in [
        "MotionDetect",
        "SmartMotionDetect",
        "VideoAnalyseRule",
        "RecordMode",
    ] {
        let params = Some(json!({ "name": name }));
        let reply = match device.call("configManager.getConfig", params).await {
            Ok(r) => r,
            Err(e) => {
                println!("  {name}: {e}");
                continue;
            }
        };
        if let Some(e) = &reply.error {
            println!("  {name}: error {}", e.code);
        }
        let content = reply.params.unwrap_or_default();
        for (i, table) in list(&content, "table").iter().enumerate().take(16) {
            // A camera has one set of settings, or a list of rules.
            let rules = table.as_array().cloned();
            let mut counts = BTreeMap::new();
            for rule in rules.unwrap_or_else(|| vec![table.clone()]) {
                let handler = &rule["EventHandler"];
                let human = &rule["ObjectTypes"]["Human"];
                let text =
                    format!(
                    "on {}, type {}, mode {}, records {}, writes log {}, human {human}, vehicle {}",
                    rule["Enable"], rule["Type"], rule["Mode"],
                    handler["RecordEnable"], handler["LogEnable"], rule["ObjectTypes"]["Vehicle"]
                );
                *counts.entry(text.replace("null", "-")).or_default() += 1;
            }
            println!("  {name}, camera {}:", i + 1);
            print(&counts);
        }
    }
}

pub async fn run(device: &Device, only_events: bool) -> anyhow::Result<()> {
    let form = device.time_form().await?;
    let clock = device.clock().await?;
    println!(
        "times: {form:?}, device clock: {}",
        clock.map_or("unknown".into(), |c| c.local_text())
    );
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let now = clock.unwrap_or(Time(i64::try_from(since.as_secs())?));
    let from = Time(now.0 - DAYS * 86_400);
    if !only_events {
        movement(device).await;
    }
    settings(device).await;
    files(device, form, from, now).await;
    detections(device, from, now).await;
    let types = json!(["Event.VideoMotion.Start", "Event.VideoMotion.Stop"]);
    log(device, "movement", types, from, now).await;
    log(device, "all entries", Value::Null, from, now).await;
    Ok(())
}

const HOLD: std::time::Duration = std::time::Duration::from_millis(1500);

/// Let the user answer with yes or no.
fn yes(question: &str) -> bool {
    eprint!("{question} [y/n] ");
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    line.trim().to_lowercase().starts_with('y')
}

/// Where a camera says that it points: across, up, and its zoom.
async fn position(device: &Device, object: Option<u64>, channel: u8) -> Value {
    let params = Some(json!({ "channel": channel }));
    let reply = device.call_object("ptz.getStatus", object, params).await;
    let content = reply.ok().and_then(|r| r.params).unwrap_or_default();
    content["status"]["AbsPosition"].clone()
}

/// Move one camera left and right in each known way, and ask what happened.
pub async fn moves(device: &Device, camera: u8, zoom: bool) {
    let channel = camera - 1;
    let about = json!({ "channel": channel });
    let made = ask(device, "ptz.factory.instance", None, about.clone(), true).await;
    let object = made.and_then(|m| m.0.as_u64()).filter(|o| *o > 0);
    let caps = "ptz.getCurrentProtocolCaps";
    ask(device, caps, object, about, true).await;
    let (codes, motions, what) = if zoom {
        let motions = [Motion::ZoomIn, Motion::ZoomOut];
        (["ZoomTele", "ZoomWide"], motions, "in, then out")
    } else {
        let motions = [Motion::Left, Motion::Right];
        (["Left", "Right"], motions, "left, then right")
    };
    println!("  position: {}", position(device, object, channel).await);
    println!("Watch camera {camera}. Each try goes {what}, for 1.5 seconds each.");
    for (name, arg1, arg2) in [("A", 0, 5), ("B", 5, 5), ("C", 5, 0)] {
        if !yes(&format!("Start try {name}?")) {
            return;
        }
        for code in codes {
            let params = json!({ "channel": channel, "code": code,
                "arg1": arg1, "arg2": arg2, "arg3": 0, "arg4": 0 });
            ask(device, "ptz.start", object, params.clone(), true).await;
            tokio::time::sleep(HOLD).await;
            ask(device, "ptz.stop", object, params, true).await;
            println!("  position: {}", position(device, object, channel).await);
        }
        if yes("Did it move?") {
            return println!("Try {name} works.");
        }
        println!("Try {name} does not work.");
    }
    println!(
        "The last try uses an older command, which others use with such recorders. They report \
         that a wrong form of it once restarted a recorder. This is the form that worked."
    );
    if !yes("Start try D?") {
        return;
    }
    let Ok(Some(ptz)) = device.ptz(channel).await else {
        return println!("The device says that this camera cannot move.");
    };
    for motion in motions {
        for _ in 0..10 {
            if let Err(e) = device.start_moving(&ptz, motion, 5, Way::Older).await {
                return println!("  {e}");
            }
            tokio::time::sleep(HOLD / 10).await;
        }
        for _ in 0..2 {
            let _ = device.stop_moving(&ptz, motion, 5, Way::Older).await;
        }
        println!("  position: {}", position(device, object, channel).await);
    }
    let outcome = if yes("Did it move?") {
        "works"
    } else {
        "does not work"
    };
    println!("Try D {outcome}.");
}
