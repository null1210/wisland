//! 收起态时钟右侧的天气：IP 定位（或本地配置坐标）→ 区县反查 → Open-Meteo 当前天气。
//! 免费接口、无需 Key；放在后台线程，失败时定期重试，不阻塞首帧。

use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
const REFRESH_SECS: u64 = 900;
const RETRY_SECS: u64 = 45;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeatherSnapshot {
    pub place: String,
    pub desc: String,
    /// WMO weather_code，用于分类天气并挑选车票像素特效
    pub code: i64,
    /// 当前气温（摄氏度），用于判断炎热烧角效果
    pub temp_c: Option<f32>,
}

pub struct WeatherService {
    shared: Arc<Mutex<WeatherSnapshot>>,
}

impl WeatherService {
    pub fn start(lat: Option<f64>, lon: Option<f64>, place: Option<String>) -> Self {
        let shared = Arc::new(Mutex::new(WeatherSnapshot::default()));
        // 视觉验收用的隐藏开关：WISLAND_WEATHER_DEMO=rain|snow|hot|cloud|clear|fog|thunder|hail|sleet|haze|dust|partly
        if let Some(snap) = demo_snapshot() {
            if let Ok(mut g) = shared.lock() {
                *g = snap;
            }
            return Self { shared };
        }
        let shared2 = shared.clone();
        let place_hint = place
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        thread::Builder::new()
            .name("wisland-weather".into())
            .spawn(move || worker(shared2, lat, lon, place_hint))
            .ok();
        Self { shared }
    }

    pub fn snapshot(&self) -> WeatherSnapshot {
        self.shared
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

fn worker(
    shared: Arc<Mutex<WeatherSnapshot>>,
    lat: Option<f64>,
    lon: Option<f64>,
    place_hint: Option<String>,
) {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(10))
        .timeout(Duration::from_secs(12))
        .build();
    loop {
        match fetch(&agent, lat, lon, place_hint.as_deref()) {
            Ok(snap) if !snap.desc.is_empty() && !snap.place.is_empty() => {
                if let Ok(mut g) = shared.lock() {
                    *g = snap;
                }
                thread::sleep(Duration::from_secs(REFRESH_SECS));
            }
            _ => {
                thread::sleep(Duration::from_secs(RETRY_SECS));
            }
        }
    }
}

fn get_json(agent: &ureq::Agent, url: &str) -> Result<Value, ()> {
    let resp = agent
        .get(url)
        .set("User-Agent", UA)
        .set("Accept", "application/json")
        .call()
        .map_err(|_| ())?;
    if !(200..300).contains(&resp.status()) {
        return Err(());
    }
    resp.into_json::<Value>().map_err(|_| ())
}

fn fetch(
    agent: &ureq::Agent,
    lat_cfg: Option<f64>,
    lon_cfg: Option<f64>,
    place_hint: Option<&str>,
) -> Result<WeatherSnapshot, ()> {
    let (lat, lon) = match (lat_cfg, lon_cfg) {
        (Some(lat), Some(lon)) if lat.is_finite() && lon.is_finite() => (lat, lon),
        _ => ip_location(agent)?,
    };
    let place = match place_hint.filter(|s| !s.trim().is_empty()) {
        Some(p) => p.trim().to_string(),
        None => reverse_place(agent, lat, lon).unwrap_or_else(|| "当前位置".into()),
    };
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m,weather_code,is_day&timezone=auto"
    );
    let j = get_json(agent, &url)?;
    let cur = j.get("current").ok_or(())?;
    let code = cur.get("weather_code").and_then(|v| v.as_i64()).unwrap_or(3);
    let desc = wmo_desc(code).to_string();
    let temp_c = cur
        .get("temperature_2m")
        .and_then(|v| v.as_f64())
        .map(|v| v as f32);
    Ok(WeatherSnapshot {
        place,
        desc,
        code,
        temp_c,
    })
}

fn demo_snapshot() -> Option<WeatherSnapshot> {
    let mode = std::env::var("WISLAND_WEATHER_DEMO").ok()?;
    let (desc, code, temp_c) = match mode.trim().to_ascii_lowercase().as_str() {
        "rain" => ("小雨", 61, Some(12.0)),
        "snow" => ("小雪", 71, Some(-4.0)),
        "hot" => ("晴", 0, Some(36.0)),
        "cloud" => ("阴", 3, Some(18.0)),
        "fog" => ("雾", 45, Some(8.0)),
        "clear" => ("晴", 0, Some(22.0)),
        "thunder" => ("雷暴", 95, Some(19.0)),
        "hail" => ("雷暴伴冰雹", 96, Some(15.0)),
        "sleet" => ("雨夹雪", 66, Some(0.5)),
        "haze" => ("霾", 45, Some(21.0)),
        "dust" => ("扬沙", 45, Some(24.0)),
        "partly" => ("晴间多云", 1, Some(21.0)),
        _ => return None,
    };
    Some(WeatherSnapshot {
        place: "测试区".into(),
        desc: desc.into(),
        code,
        temp_c,
    })
}

fn ip_location(agent: &ureq::Agent) -> Result<(f64, f64), ()> {
    if let Ok(j) = get_json(agent, "https://ipwho.is/") {
        if j.get("success").and_then(|v| v.as_bool()).unwrap_or(true) {
            if let (Some(lat), Some(lon)) = (
                j.get("latitude").and_then(|v| v.as_f64()),
                j.get("longitude").and_then(|v| v.as_f64()),
            ) {
                return Ok((lat, lon));
            }
        }
    }
    // 备用：ipinfo.io 的 loc 字段为 "lat,lon"
    if let Ok(j) = get_json(agent, "https://ipinfo.io/json") {
        if let Some(loc) = j.get("loc").and_then(|v| v.as_str()) {
            let mut it = loc.split(',');
            if let (Some(a), Some(b)) = (it.next(), it.next()) {
                if let (Ok(lat), Ok(lon)) = (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
                    return Ok((lat, lon));
                }
            }
        }
    }
    Err(())
}

fn reverse_place(agent: &ureq::Agent, lat: f64, lon: f64) -> Option<String> {
    let url = format!(
        "https://api.bigdatacloud.net/data/reverse-geocode-client?latitude={lat:.4}&longitude={lon:.4}&localityLanguage=zh"
    );
    let j = get_json(agent, &url).ok()?;
    parse_reverse_place(&j)
}

fn parse_reverse_place(j: &Value) -> Option<String> {
    let locality = j
        .get("locality")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(s) = locality {
        return Some(s.to_string());
    }
    // 没有 locality 时从行政区列表里挑最末级（区/县/街道）名称
    let admin = j
        .get("localityInfo")
        .and_then(|v| v.get("administrative"))
        .and_then(|v| v.as_array());
    if let Some(items) = admin {
        let mut best: Option<(i64, String)> = None;
        for it in items {
            let Some(name) = it.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let level = it.get("adminLevel").and_then(|v| v.as_i64()).unwrap_or(0);
            if best.as_ref().map(|(l, _)| level > *l).unwrap_or(true) {
                best = Some((level, name.to_string()));
            }
        }
        if let Some((_, name)) = best {
            return Some(name);
        }
    }
    j.get("city")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn wmo_desc(code: i64) -> &'static str {
    match code {
        0 => "晴",
        1 => "晴间多云",
        2 => "多云",
        3 => "阴",
        45 => "雾",
        48 => "雾凇",
        51 => "小毛毛雨",
        53 => "毛毛雨",
        55 => "大毛毛雨",
        56 | 57 => "冻毛毛雨",
        61 => "小雨",
        63 => "中雨",
        65 => "大雨",
        66 | 67 => "冻雨",
        71 => "小雪",
        73 => "中雪",
        75 => "大雪",
        77 => "雪粒",
        80 | 81 => "阵雨",
        82 => "强阵雨",
        85 => "阵雪",
        86 => "强阵雪",
        95 => "雷暴",
        96 | 99 => "雷暴伴冰雹",
        _ => "多云",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wmo_codes_map_to_chinese() {
        assert_eq!(wmo_desc(0), "晴");
        assert_eq!(wmo_desc(3), "阴");
        assert_eq!(wmo_desc(61), "小雨");
        assert_eq!(wmo_desc(95), "雷暴");
        assert_eq!(wmo_desc(999), "多云");
    }

    #[test]
    fn reverse_place_prefers_locality_then_falls_back_to_city() {
        let j: Value = serde_json::from_str(
            r#"{"locality":"潞州区","city":"长治市","principalSubdivision":"山西省"}"#,
        )
        .unwrap();
        assert_eq!(parse_reverse_place(&j).as_deref(), Some("潞州区"));
        let j: Value = serde_json::from_str(r#"{"locality":"","city":"长治市"}"#).unwrap();
        assert_eq!(parse_reverse_place(&j).as_deref(), Some("长治市"));
        let j: Value = serde_json::from_str(
            r#"{"locality":"","city":"","localityInfo":{"administrative":[{"name":"长治市","adminLevel":5},{"name":"潞州区","adminLevel":6}]}}"#,
        )
        .unwrap();
        assert_eq!(parse_reverse_place(&j).as_deref(), Some("潞州区"));
    }

    #[test]
    #[ignore]
    fn live_fetch_returns_place_and_desc() {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .build();
        let s = fetch(&agent, None, None, None).expect("live weather");
        eprintln!("weather live: {} {}", s.place, s.desc);
        assert!(!s.place.is_empty() && !s.desc.is_empty());
    }
}