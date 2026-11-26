"""Météo via Open-Meteo (gratuit, sans clé). Seul le nom de la ville est envoyé."""
from __future__ import annotations

from datetime import date, timedelta
from functools import lru_cache

import httpx

# codes WMO -> description orale
WMO = {0: "ciel dégagé", 1: "plutôt ensoleillé", 2: "partiellement nuageux", 3: "couvert", 45: "brouillard",
       48: "brouillard givrant", 51: "bruine légère", 53: "bruine", 55: "bruine dense", 56: "bruine verglaçante",
       57: "bruine verglaçante", 61: "pluie faible", 63: "pluie", 65: "forte pluie", 66: "pluie verglaçante",
       67: "pluie verglaçante", 71: "neige faible", 73: "neige", 75: "forte neige", 77: "grésil",
       80: "averses", 81: "averses", 82: "fortes averses", 85: "averses de neige", 86: "fortes averses de neige",
       95: "orages", 96: "orages avec grêle", 99: "orages avec grêle"}
_PERIODS = {"matin": range(7, 12), "après-midi": range(12, 18), "soirée": range(18, 23)}


@lru_cache(maxsize=8)
def _geocode(city: str) -> tuple[float, float, str]:
    r = httpx.get("https://geocoding-api.open-meteo.com/v1/search",
                  params={"name": city, "count": 1, "language": "fr"}, timeout=10)
    r.raise_for_status()
    hit = (r.json().get("results") or [None])[0]
    if not hit:
        raise ValueError(f"ville inconnue : {city}")
    return hit["latitude"], hit["longitude"], hit["name"]


def forecast(city: str, day_offset: int = 1, timezone: str = "Europe/Paris") -> dict:
    """Prévision d'un jour (0 = aujourd'hui, 1 = demain…, jusqu'à 6) résumée pour être dite à l'oral."""
    day_offset = max(0, min(int(day_offset), 6))
    lat, lon, name = _geocode(city)
    r = httpx.get("https://api.open-meteo.com/v1/forecast", timeout=10, params={
        "latitude": lat, "longitude": lon, "timezone": timezone, "forecast_days": day_offset + 1,
        "daily": "weather_code,temperature_2m_max,temperature_2m_min,precipitation_sum,"
                 "precipitation_probability_max,wind_speed_10m_max",
        "hourly": "precipitation_probability,weather_code"})
    r.raise_for_status()
    d = r.json()
    day = d["daily"]
    i = day_offset
    target = (date.today() + timedelta(days=day_offset)).isoformat()
    periods = {}
    for label, hours in _PERIODS.items():
        idx = [k for k, t in enumerate(d["hourly"]["time"]) if t.startswith(target) and int(t[11:13]) in hours]
        if idx:
            periods[label] = {"pluie_max_pct": max(d["hourly"]["precipitation_probability"][k] or 0 for k in idx),
                              "temps": WMO.get(max(d["hourly"]["weather_code"][k] for k in idx), "variable")}
    return {"ville": name, "date": day["time"][i], "temps": WMO.get(day["weather_code"][i], "variable"),
            "min_c": round(day["temperature_2m_min"][i]), "max_c": round(day["temperature_2m_max"][i]),
            "pluie_mm": round(day["precipitation_sum"][i] or 0, 1),
            "pluie_proba_max_pct": day["precipitation_probability_max"][i],
            "vent_max_kmh": round(day["wind_speed_10m_max"][i]), "periodes": periods}
