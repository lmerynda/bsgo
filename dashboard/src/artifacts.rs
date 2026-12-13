//! Inspectable request/effect traces, with a local HTML view of click coordinates (`artifacts.py`).
//!
//! Python's `plain()` turned dataclasses into JSON-shaped values; in Rust reports are
//! `serde_json::Value` already.

use crate::pyjson::{self, py_str};
use serde_json::Value;
use std::path::Path;

/// `html.escape(text)` (quotes included).
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            c => out.push(c),
        }
    }
    out
}

fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key).filter(|v| !v.is_null())
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(_) => true,
    }
}

/// Write `report.json` and `receiver.html` into `directory`.
pub fn save_report(directory: &Path, report: &Value) -> std::io::Result<()> {
    std::fs::create_dir_all(directory)?;
    let indented = pyjson::Options { indent: Some(2), allow_nan: false, ensure_ascii: true };
    let text = pyjson::dumps(report, indented).map_err(std::io::Error::other)?;
    std::fs::write(directory.join("report.json"), text)?;
    let empty = Vec::new();
    let actions = report.get("input_requests").and_then(Value::as_array).unwrap_or(&empty);
    let effects = report.get("receiver_effects").and_then(Value::as_array).unwrap_or(&empty);
    let discarded: Vec<&Value> = report.get("discarded_sequences").and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default();
    let received = |sequence: &Value| effects.iter().rev().find(|e| e.get("action_sequence") == Some(sequence)).map(|e| e["effect"].clone());
    let mut circles = String::new();
    for a in actions.iter().filter(|a| a["kind"] == "mouse_click") {
        let (x, y, s) = (py_str(&a["x"]), py_str(&a["y"]), py_str(&a["sequence"]));
        let x24 = match &a["x"] { Value::Number(n) if n.is_f64() => pyjson::float_repr(n.as_f64().unwrap() + 24.0), v => (v.as_i64().unwrap_or(0) + 24).to_string() };
        circles.push_str(&format!(r##"<circle cx="{x}" cy="{y}" r="18" fill="#ef5d73"/><text x="{x24}" y="{y}">{s}</text>"##));
    }
    let mut rows = String::new();
    for a in actions {
        let key = [get(a, "key"), get(a, "button")].into_iter().flatten().find(|v| truthy(Some(v))).map(py_str).unwrap_or_default();
        let coords = if get(a, "x").is_some() {
            format!("{}, {}", py_str(a.get("x").unwrap_or(&Value::String(String::new()))), a.get("y").map(py_str).unwrap_or_default())
        } else { String::new() };
        let result = if discarded.contains(&&a["sequence"]) { "Discarded before receipt".to_string() }
            else { received(&a["sequence"]).map(|v| py_str(&v)).unwrap_or_else(|| "Pending receipt".into()) };
        let at = pyjson::float_repr(pyjson::round_to(a["at"].as_f64().unwrap_or(0.0), 3));
        let cells = [py_str(&a["sequence"]), at, py_str(&a["kind"]), key, coords, result, a.get("reason").map(py_str).unwrap_or_default()];
        rows.push_str("<tr>");
        for cell in cells {
            rows.push_str("<td>");
            rows.push_str(&escape(&cell));
            rows.push_str("</td>");
        }
        rows.push_str("</tr>");
    }
    let effect_text = escape(&pyjson::dumps(&Value::Array(effects.clone()), pyjson::Options { indent: Some(2), ..pyjson::DEFAULT })
        .map_err(std::io::Error::other)?);
    let result = report.get("result").cloned().unwrap_or(Value::Object(Default::default()));
    let completed = truthy(result.get("completed"));
    let status = if completed && report.get("mode").and_then(Value::as_str) == Some("synthetic_mining") {
        "Synthetic mining cycle completed with an observed reward.".to_string()
    } else if completed {
        "Synthetic approach completed with a fresh observed stop.".to_string()
    } else {
        format!("Synthetic run ended: {}. Stop observed: {}",
                result.get("reason").map(py_str).unwrap_or_else(|| "recognition-only replay".into()),
                result.get("stop_observed").map(py_str).unwrap_or_else(|| "False".into()))
    };
    let mut out = String::new();
    out.push_str(r##"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>Offline bot input receiver</title><style>body{font:16px system-ui;background:#111824;color:#e7edf7;max-width:1100px;margin:32px auto;padding:0 24px}svg{width:100%;background:#172334;border:1px solid #41526b}svg text{fill:#e7edf7;font-size:34px}table{width:100%;border-collapse:collapse}td,th{text-align:left;padding:10px;border-bottom:1px solid #41526b}pre{white-space:pre-wrap}.status{color:#96e6b2}</style>
<h1>Offline input receiver</h1><p>Recorded requests and synthetic receiver effects from the offline harness.</p>
<p class="status">"##);
    out.push_str(&escape(&status));
    out.push_str(r##"</p>
<svg id="surface" tabindex="0" viewBox="0 0 2560 1440" role="img" aria-label="Recorded clicks in a simulated 2560 by 1440 frame"><rect x="1160" y="560" width="80" height="80" fill="#728db8"/><text x="1260" y="620">Synthetic target</text>"##);
    out.push_str(&circles);
    out.push_str(r##"</svg>
<h2>Recorded requests</h2><table><thead><tr><th>Sequence</th><th>Time</th><th>Action</th><th>Key or button</th><th>Frame coordinates</th><th>Receiver result</th><th>Reason</th></tr></thead><tbody>"##);
    out.push_str(&rows);
    out.push_str(r##"</tbody></table>
<h2>Receiver effects</h2><pre>"##);
    out.push_str(&effect_text);
    out.push_str(r##"</pre></html>"##);
    let document = out.replacen("</html>", &(RECEIVER.to_string() + "</html>"), 1);
    std::fs::write(directory.join("receiver.html"), document)
}

const RECEIVER: &str = r##"
<h2>Browser event receiver</h2>
<p>Click the frame above to focus it, then press keys or click. This records events delivered to this tab only, separately from the saved Python run. The frame coordinate space is 2560 by 1440.</p>
<button id="export">Download received events</button><button id="clear">Clear received events</button>
<p id="live-status">No new events received.</p><pre id="live-events"></pre>
<script>
(() => {
 const surface=document.getElementById('surface'), out=document.getElementById('live-events');
 const status=document.getElementById('live-status'); let events=[], held=new Set();
 const append=(kind,data={})=>{
  if(events.length>=256){status.textContent='Event limit reached. Export or clear the trace.';return false;}
  events.push({sequence:events.length+1,at_seconds:performance.now()/1000,source:'browser_tab_event',kind,...data});
  out.textContent=JSON.stringify(events,null,2);status.textContent=events.length+' received events; '+held.size+' keys held.';return true;
 };
 const point=e=>{const r=surface.getBoundingClientRect();return {x:Math.min(2559,Math.max(0,Math.round((e.clientX-r.left)*2560/r.width))),y:Math.min(1439,Math.max(0,Math.round((e.clientY-r.top)*1440/r.height)))};};
 surface.addEventListener('click',e=>{surface.focus();const p=point(e);if(!append('mouse_click',{...p,button:e.button,trusted:e.isTrusted}))return;
  const mark=document.createElementNS('http://www.w3.org/2000/svg','circle');mark.setAttribute('class','live-click');mark.setAttribute('cx',p.x);mark.setAttribute('cy',p.y);mark.setAttribute('r',14);mark.setAttribute('fill','#96e6b2');surface.appendChild(mark);
 });
 surface.addEventListener('contextmenu',e=>{e.preventDefault();surface.focus();append('mouse_click',{...point(e),button:2,trusted:e.isTrusted});});
 surface.addEventListener('keydown',e=>{e.preventDefault();held.add(e.code);append('key_down',{key:e.key,code:e.code,repeat:e.repeat,trusted:e.isTrusted});});
 surface.addEventListener('keyup',e=>{e.preventDefault();held.delete(e.code);append('key_up',{key:e.key,code:e.code,trusted:e.isTrusted});});
 surface.addEventListener('blur',()=>{const lost=[...held];held.clear();append('focus_lost',{previously_held:lost,release_observed:false});});
 document.getElementById('clear').onclick=()=>{events=[];held.clear();surface.querySelectorAll('.live-click').forEach(mark=>mark.remove());out.textContent='';status.textContent='Trace cleared.';};
 document.getElementById('export').onclick=()=>{const blob=new Blob([JSON.stringify({coordinate_space:'frame',frame_size:[2560,1440],time_domain:'browser_performance_seconds',events},null,2)],{type:'application/json'});
  const url=URL.createObjectURL(blob),a=document.createElement('a');a.href=url;a.download='receiver-events.json';a.click();URL.revokeObjectURL(url);};
})();
</script>
"##;
