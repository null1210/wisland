//! 收起态时钟右侧的天气：Windows 系统定位（Wi-Fi 级精度优先）→ IP 定位兜底 → 区县反查 → Open-Meteo 当前天气。
//! 只有显式 `weather_manual = true` 时才使用配置里的固定坐标/地名；默认每次刷新都重新定位，跟随真实位置移动。
//! 免费接口、无需 Key；放在后台线程，失败时定期重试，不阻塞首帧。

use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
const REFRESH_SECS: u64 = 600;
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
    // 定位优先级：手动指定（仅 weather_manual=true 时由 main 传入）→ Windows 系统定位（Wi-Fi 精度百米级）→ IP 定位兜底。
    // 不再只看运营商 IP 的省市级粗略位置（移动宽带 IP 常被误判到太原或长治市中心潞州区）。
    let (lat, lon, source_desc, acc_str) = match (lat_cfg, lon_cfg) {
        (Some(lat), Some(lon)) if lat.is_finite() && lon.is_finite() => {
            (lat, lon, "手动指定".to_string(), "-".to_string())
        }
        _ => match windows_location() {
            Some((la, lo, acc, src)) => (
                la,
                lo,
                src,
                format!("{acc:.0}m"),
            ),
            None => {
                let (la, lo) = ip_location(agent)?;
                (la, lo, "IP兜底".to_string(), "粗略".to_string())
            }
        },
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
    crate::wisland_log(&format!(
        "天气定位: 来源={source_desc} 坐标={lat:.4},{lon:.4} 精度={acc_str} 地点={place} 天气={desc}"
    ));
    Ok(WeatherSnapshot {
        place,
        desc,
        code,
        temp_c,
    })
}

/// Windows 系统定位（WinRT Geolocator）：有 Wi-Fi 时走 Wi-Fi 定位（实测误差约百米级），
/// 无 Wi-Fi 时退到系统 IP 位置（微软库对中国运营商定位通常比国外 IP 库准）。外层加超时保护，绝不卡死天气线程。
fn windows_location() -> Option<(f64, f64, f64, String)> {
    let (tx, rx) = std::sync::mpsc::channel();
    thread::Builder::new()
        .name("wisland-geolocator".into())
        .spawn(move || {
            let _ = tx.send(windows_location_inner());
        })
        .ok()?;
    rx.recv_timeout(Duration::from_secs(11)).ok().flatten()
}

fn windows_location_inner() -> Option<(f64, f64, f64, String)> {
    use std::future::IntoFuture;
    use windows::Devices::Geolocation::{
        GeolocationAccessStatus, Geolocator, PositionAccuracy, PositionSource,
    };
    use windows::Foundation::{PropertyValue, TimeSpan};
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
    use windows::core::Interface;

    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let access = pollster::block_on(Geolocator::RequestAccessAsync().ok()?.into_future()).ok()?;
    if access != GeolocationAccessStatus::Allowed {
        crate::wisland_log("天气定位: Windows 位置访问未允许（退到 IP 兜底）");
        return None;
    }
    let geo = Geolocator::new().ok()?;
    let _ = geo.SetDesiredAccuracy(PositionAccuracy::Default);
    if let Ok(pv) = PropertyValue::CreateUInt32(500) {
        if let Ok(r) = pv.cast::<windows::Foundation::IReference<u32>>() {
            let _ = geo.SetDesiredAccuracyInMeters(&r);
        }
    }
    // 最多接受 10 分钟内的缓存位置并限制 8s 等待，防止拿到几小时前在别的区县的旧缓存
    let pos = geo
        .GetGeopositionAsyncWithAgeAndTimeout(
            TimeSpan { Duration: 10 * 60 * 10_000_000 },
            TimeSpan { Duration: 8 * 10_000_000 },
        )
        .ok()
        .and_then(|op| pollster::block_on(op.into_future()).ok())
        .or_else(|| {
            geo.GetGeopositionAsync()
                .ok()
                .and_then(|op| pollster::block_on(op.into_future()).ok())
        })?;
    let c = pos.Coordinate().ok()?;
    let lat = c.Latitude().ok()?;
    let lon = c.Longitude().ok()?;
    let acc = c.Accuracy().unwrap_or(2000.0);
    if !lat.is_finite() || !lon.is_finite() || lat.abs() > 90.0 || lon.abs() > 180.0 {
        return None;
    }
    if lat.abs() < 0.01 && lon.abs() < 0.01 {
        return None;
    }
    // 精度特别离谱（>150km）时宁可不用
    if acc.is_finite() && acc > 150_000.0 {
        return None;
    }
    let src_name = match c.PositionSource().ok() {
        Some(s) if s == PositionSource::WiFi => "Wi-Fi",
        Some(s) if s == PositionSource::Satellite => "GNSS",
        Some(s) if s == PositionSource::Cellular => "基站",
        Some(s) if s == PositionSource::IPAddress => "系统IP",
        _ => "系统",
    };
    Some((lat, lon, acc, format!("Windows/{src_name}")))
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
        let win = windows_location();
        eprintln!("windows_location: {:?}", win);
        assert!(win.is_some(), "本机 Windows 定位应可用");
        let s = fetch(&agent, None, None, None).expect("live weather");
        eprintln!("weather live: {} {} code={} temp={:?}", s.place, s.desc, s.code, s.temp_c);
        assert!(!s.place.is_empty() && !s.desc.is_empty());
        // 用户当前在长治市上党区苏店：自动定位应落到长治市辖区，而不是固定写死的潞州区或外市
        assert_ne!(s.place, "当前位置");
    }
}