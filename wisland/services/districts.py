# -*- coding: utf-8 -*-
"""中国省市区县离线检索。

数据来源：AreaCity-JsSpider-StatsGov，2025.251231.260403（2026-04-03 更新）。
仅保留名称、层级和中心坐标，用于天气查询；坐标为 GCJ-02 中心点，精度足够天气使用。
https://github.com/xiangyuecn/AreaCity-JsSpider-StatsGov
"""
from __future__ import annotations

import json
import re
from functools import lru_cache
from pathlib import Path

DATA = Path(__file__).resolve().parents[1] / "data" / "china_districts.json"
_SEPARATORS = re.compile(r"[\s,，、·]+")


@lru_cache(maxsize=1)
def _rows() -> tuple:
    with DATA.open(encoding="utf-8") as f:
        return tuple(json.load(f))


def search_china(query: str, limit: int = 8) -> list[dict]:
    """搜索省 / 市 / 区县；匹配城市路径时也会返回其下级区县。"""
    raw = _SEPARATORS.sub("", (query or "").strip())
    if not raw or any("\u4e00" > c or c > "\u9fff" for c in raw):
        return []
    matches = []
    for _id, _pid, deep, name, path, lon, lat in _rows():
        compact_path = _SEPARATORS.sub("", path)
        if name == raw:
            score = 0
        elif name.startswith(raw):
            score = 1
        elif raw in name:
            score = 2
        elif raw in compact_path:
            score = 3
        else:
            continue
        # 同级结果中优先更精确的行政区，再按名称保持确定性。
        matches.append((score, -deep, len(name), name, {
            "name": name, "lat": lat, "lon": lon, "country": "中国", "country_code": "CN",
            "admin1": path.split()[0] if deep >= 1 else "",
            "admin2": path.split()[1] if deep >= 2 else "",
            "admin3": name if deep >= 2 else "",
            "feature_code": {0: "ADM1", 1: "PPLA2", 2: "ADM3"}[deep],
            "adcode": _id, "level": deep,
        }))
    matches.sort(key=lambda item: item[:4])
    return [item[-1] for item in matches[:max(1, limit)]]
