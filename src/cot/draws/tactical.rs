//! MIL-STD-2525C tactical graphics in the CoT form ATAK draws.
//!
//! ATAK (and WinTAK) only draw a proper 2525C tactical graphic when the CoT
//! carries it the way ATAK's own milsym tools write it. The rules here come
//! from testing on ATAK devices:
//!
//! * Multi-point graphics are a drawing shape `u-d-f`. Its `<link point>`
//!   vertices are the graphic's control points, and the graphic's text goes
//!   in `<__milsym id="SIDC"><unitmodifier code="T">text</unitmodifier></__milsym>`.
//! * Axes of advance and counterattacks (ATAK draw category ROUTE) take the
//!   centre line **tip first**. The arrowhead width is one more control point,
//!   sent as a `<link point>` **inside** `__milsym`. Without it ATAK guesses a
//!   width that is far too wide; sent as an extra vertex it breaks the graphic.
//! * Directions of attack also take their points tip first.
//! * Circular areas (RFA, NFA, FFA, ACA...) are a native circle `u-d-c-c`
//!   carrying `__milsym` and the radius as modifier AM. A one-point `u-d-f`
//!   does not appear on the device.
//! * Single-point graphics (decision point, contact point, AXP...) are a
//!   marker `a-u-G` with `__milicon` + `__milsym` and ATAK's built-in 2525 icon
//!   path. ATAK draws the symbol only when the usericon path starts with
//!   `COT_MAPPING_2525`.
//! * Closed areas repeat their first point.
//!
//! Colours, when left on "auto" (0): friendly control measures black,
//! friendly tasks and manoeuvre graphics blue, obstacles green, hostile red,
//! neutral green, unknown yellow. Anticipated (planned) graphics are dashed.

use arma_rs::{FromArma, FromArmaError};
use crate::utils::args::FromArmaArgs;

/// How a graphic is sent, decided from the SIDC and the number of points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// One point, no radius: a 2525C point marker (a-u-G).
    Point,
    /// One point with a radius: a native circle (u-d-c-c).
    Circle,
    /// Axis / counterattack: centre line tip first + width point in __milsym.
    Route,
    /// Direction of attack: points tip first.
    Arrow,
    /// Closed area: first point repeated.
    Area,
    /// Any other line or task: points as given.
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoPoint {
    pub lat: f64,
    pub lon: f64,
    pub hae: f64,
}

pub struct TacticalGraphicPayload {
    pub uuid: String,
    pub sidc: String,
    /// "lat lon hae;lat lon hae;..." in the order the mission gives them
    /// (axes and directions of attack: rear to tip).
    pub points: String,
    /// "CODE=text|CODE=text", e.g. "T=OBJ GOLD|W=061200Z".
    pub modifiers: String,
    pub callsign: String,
    pub stale_seconds: i64,
    /// 0 = automatic 2525C colour.
    pub stroke_color: i32,
    /// 0 = automatic (no fill).
    pub fill_color: i32,
    pub stroke_weight: f64,
    /// "solid", "dashed" or "" (automatic: dashed when the SIDC status is A).
    pub stroke_style: String,
    /// Axis arrowhead width in metres; 0 = automatic.
    pub width_m: f64,
    /// Circle radius in metres; > 0 with a single point makes a circle.
    pub radius_m: f64,
}

impl FromArma for TacticalGraphicPayload {
    fn from_arma(data: String) -> Result<Self, FromArmaError> {
        let (
            uuid,
            sidc,
            points,
            modifiers,
            callsign,
            stale_seconds,
            stroke_color,
            fill_color,
            stroke_weight,
            stroke_style,
            width_m,
            radius_m,
        ) = <(
            String,
            String,
            String,
            String,
            String,
            i64,
            i32,
            i32,
            f64,
            String,
            f64,
            f64,
        )>::from_arma_args(data)?;
        Ok(Self {
            uuid,
            sidc,
            points,
            modifiers,
            callsign,
            stale_seconds,
            stroke_color,
            fill_color,
            stroke_weight,
            stroke_style,
            width_m,
            radius_m,
        })
    }
}

// ---------------------------------------------------------------- SIDC rules

/// Normalised 2525C SIDC: upper case, 15 characters, scheme G (tactical graphic).
pub fn normalise_sidc(sidc: &str) -> Option<String> {
    let s: String = sidc.trim().to_ascii_uppercase();
    if s.len() != 15 || !s.is_ascii() || !s.starts_with('G') {
        return None;
    }
    Some(s)
}

fn category(sidc: &str) -> char {
    sidc.as_bytes()[2] as char
}

/// The six-character function ID (2525C positions 5-10).
fn function_id(sidc: &str) -> &str {
    &sidc[4..10]
}

fn is_route(sidc: &str) -> bool {
    let (c, f) = (category(sidc), function_id(sidc));
    // G*G*OLA...: axes of advance (aviation, airborne, attack helicopter, ground main/supporting).
    // G*T*K...: counterattack, counterattack by fire.
    (c == 'G' && f.starts_with("OLA")) || (c == 'T' && f.starts_with('K'))
}

fn is_direction_of_attack(sidc: &str) -> bool {
    category(sidc) == 'G' && function_id(sidc).starts_with("OLK")
}

/// Areas that are always closed (the mission does not need to say so).
fn is_area(sidc: &str) -> bool {
    let (c, f) = (category(sidc), function_id(sidc));
    match c {
        // General / manoeuvre areas: G*G*GA.. general areas, OA.. offence areas,
        // DA.. defence areas, SA.. special areas (NAI, TAI...).
        'G' => ["GA", "OA", "DA", "SA"].iter().any(|p| f.starts_with(p)),
        // Mobility: obstacle belts, zones, restricted areas, minefields (MOG.., MOFA).
        'M' => {
            f.starts_with("OG")
                || f.starts_with("OFA")
                || f.starts_with("NR")
                || f.starts_with("NC")
        }
        // Fire support areas (FSA, ACA, FFA, NFA, RFA...): irregular / rectangular forms.
        'F' => {
            f.starts_with("AC") || f.starts_with("AZ") || f.starts_with("AT") || f.starts_with("AX")
        }
        // Combat service support areas.
        'S' => f.starts_with('A'),
        _ => false,
    }
}

/// Points a fixed-shape task or line needs (ATAK / mil-sym draw rules).
pub fn point_count_rule(sidc: &str) -> Option<(usize, usize)> {
    let (c, f) = (category(sidc), function_id(sidc));
    match (c, f) {
        ('T', f) if f.starts_with('B') => Some((3, 3)), // block
        ('M', f) if f.starts_with("OEB") => Some((3, 3)), // block obstacle effect
        ('T', f) if f.starts_with('L') => Some((3, 3)), // delay
        ('T', f) if f.starts_with('Q') => Some((2, 2)), // retain
        ('T', f) if f.starts_with("US") || f.starts_with("UG") || f.starts_with("UC") => {
            Some((3, 4))
        } // screen, guard, cover
        _ if is_route(sidc) => Some((2, 49)),
        _ if is_direction_of_attack(sidc) => Some((2, 99)),
        ('G', f) if f.starts_with("GLP") || f.starts_with("GLB") => Some((2, 99)), // phase line, boundary
        _ => None,
    }
}

pub fn form(sidc: &str, points: usize, radius_m: f64) -> Form {
    if points <= 1 {
        if radius_m > 0.0 {
            Form::Circle
        } else {
            Form::Point
        }
    } else if is_route(sidc) {
        Form::Route
    } else if is_direction_of_attack(sidc) {
        Form::Arrow
    } else if is_area(sidc) && points >= 3 {
        Form::Area
    } else {
        Form::Line
    }
}

/// ARGB colour used when the mission leaves the colour on auto.
pub fn auto_color(sidc: &str) -> i32 {
    const BLACK: u32 = 0xFF00_0000;
    const BLUE: u32 = 0xFF00_46FF;
    const RED: u32 = 0xFFE6_0000;
    const GREEN: u32 = 0xFF00_9600;
    const YELLOW: u32 = 0xFFFF_D700;
    let aff = sidc.as_bytes()[1] as char;
    let c = category(sidc);
    let argb = match aff {
        'H' | 'S' | 'J' | 'K' => RED,
        'N' | 'L' => GREEN,
        'U' | 'P' | 'G' | 'W' => YELLOW,
        _ if c == 'M' => GREEN,
        _ if c == 'T' || is_route(sidc) || is_direction_of_attack(sidc) => BLUE,
        _ => BLACK,
    };
    argb as i32
}

fn auto_dashed(sidc: &str) -> bool {
    sidc.as_bytes()[3] == b'A'
}

/// Modifier codes ATAK reads from `<unitmodifier code="...">`.
const MODIFIER_CODES: &[&str] = &[
    "T", "T1", "H", "H1", "H2", "N", "W", "W1", "B", "C", "AM", "AM1", "AN", "X", "X1", "Q", "V",
    "Y",
];

pub fn parse_modifiers(raw: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for part in raw.split('|') {
        let Some((code, text)) = part.split_once('=') else {
            continue;
        };
        let code = code.trim().to_ascii_uppercase();
        let text = text.trim();
        if text.is_empty() || !MODIFIER_CODES.contains(&code.as_str()) {
            continue;
        }
        out.retain(|(c, _)| *c != code);
        out.push((code, text.to_string()));
    }
    out
}

pub fn parse_points(raw: &str) -> Vec<GeoPoint> {
    raw.split(';')
        .filter_map(|entry| {
            let parts: Vec<f64> = entry
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|p| !p.is_empty())
                .filter_map(|p| p.parse().ok())
                .collect();
            match parts.as_slice() {
                [lat, lon] => Some(GeoPoint {
                    lat: *lat,
                    lon: *lon,
                    hae: 0.0,
                }),
                [lat, lon, hae] => Some(GeoPoint {
                    lat: *lat,
                    lon: *lon,
                    hae: *hae,
                }),
                _ => None,
            }
        })
        .filter(|p| {
            p.lat.is_finite() && p.lon.is_finite() && p.lat.abs() <= 90.0 && p.lon.abs() <= 180.0
        })
        .collect()
}

// ---------------------------------------------------------------- geometry

const M_PER_DEG_LAT: f64 = 110_574.0;

fn m_per_deg_lon(lat: f64) -> f64 {
    111_320.0 * lat.to_radians().cos().max(1e-6)
}

/// Offset in metres (east, north) from a point.
fn offset(p: GeoPoint, east: f64, north: f64) -> GeoPoint {
    GeoPoint {
        lat: p.lat + north / M_PER_DEG_LAT,
        lon: p.lon + east / m_per_deg_lon(p.lat),
        hae: p.hae,
    }
}

/// Metres (east, north) from a to b.
fn delta(a: GeoPoint, b: GeoPoint) -> (f64, f64) {
    (
        (b.lon - a.lon) * m_per_deg_lon(a.lat),
        (b.lat - a.lat) * M_PER_DEG_LAT,
    )
}

/// Axis / counterattack control points from a rear-to-tip line: the centre
/// line tip first, and the width point (back of the arrowhead, half the
/// width to the side). `width_m` 0 = a fifth of the line, 100-2,000 m.
pub fn route_control_points(rear_to_tip: &[GeoPoint], width_m: f64) -> (Vec<GeoPoint>, GeoPoint) {
    let centre: Vec<GeoPoint> = rear_to_tip.iter().rev().copied().collect();
    let tip = centre[0];
    let (dx, dy) = delta(centre[1], tip);
    let leg = (dx * dx + dy * dy).sqrt().max(1.0);
    let total: f64 = centre
        .windows(2)
        .map(|w| {
            let (x, y) = delta(w[1], w[0]);
            (x * x + y * y).sqrt()
        })
        .sum();
    let width = if width_m > 0.0 {
        width_m
    } else {
        (total * 0.2).clamp(100.0, 2_000.0)
    };
    let (ux, uy) = (dx / leg, dy / leg);
    let back = (width * 0.9).min(0.45 * leg);
    let base = offset(tip, -ux * back, -uy * back);
    // Perpendicular (left of travel).
    let width_point = offset(base, -uy * width / 2.0, ux * width / 2.0);
    (centre, width_point)
}

// ---------------------------------------------------------------- XML

fn esc(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn link_point(p: &GeoPoint) -> String {
    format!(r#"<link point="{:.7},{:.7},{:.1}" />"#, p.lat, p.lon, p.hae)
}

fn milsym_inner(mods: &[(String, String)], width_point: Option<&GeoPoint>) -> String {
    let mut s: String = mods
        .iter()
        .map(|(c, t)| {
            format!(
                r#"<unitmodifier code="{}">{}</unitmodifier>"#,
                esc(c),
                esc(t)
            )
        })
        .collect();
    if let Some(p) = width_point {
        s.push_str(&format!(r#"<link point="{:.7},{:.7}" />"#, p.lat, p.lon));
    }
    s
}

fn argb_hex(color: i32) -> String {
    format!("{:08x}", color as u32)
}

/// Build the CoT event. Returns the CoT type and the XML, or why it cannot be sent.
pub fn to_xml(
    p: &TacticalGraphicPayload,
    now: &str,
    stale: &str,
) -> Result<(&'static str, String), String> {
    let sidc = normalise_sidc(&p.sidc).ok_or_else(|| {
        format!(
            "not a 15-character 2525C tactical graphic SIDC: {:?}",
            p.sidc
        )
    })?;
    let pts = parse_points(&p.points);
    if pts.is_empty() {
        return Err("no valid points".into());
    }
    let shape = form(&sidc, pts.len(), p.radius_m);
    if let Some((lo, hi)) = point_count_rule(&sidc) {
        if shape != Form::Point && shape != Form::Circle && !(lo..=hi).contains(&pts.len()) {
            return Err(format!("{sidc} needs {lo}-{hi} points, got {}", pts.len()));
        }
    }
    let mut mods = parse_modifiers(&p.modifiers);
    if shape == Form::Circle && !mods.iter().any(|(c, _)| c == "AM") {
        mods.push(("AM".into(), format!("{:.0}", p.radius_m)));
    }

    let stroke = if p.stroke_color == 0 {
        auto_color(&sidc)
    } else {
        p.stroke_color
    };
    let fill = p.fill_color; // 0 = transparent
    let weight = if p.stroke_weight > 0.0 {
        p.stroke_weight
    } else {
        3.0
    };
    let style = match p.stroke_style.trim() {
        "" | "auto" => {
            if auto_dashed(&sidc) {
                "dashed"
            } else {
                "solid"
            }
        }
        s if s.eq_ignore_ascii_case("dashed") => "dashed",
        _ => "solid",
    };
    let callsign = if p.callsign.trim().is_empty() {
        mods.iter()
            .find(|(c, _)| c == "T")
            .map(|(_, t)| t.clone())
            .unwrap_or_else(|| sidc.clone())
    } else {
        p.callsign.clone()
    };
    let uid = esc(&p.uuid);
    let cs = esc(&callsign);
    let id = esc(&sidc);

    match shape {
        Form::Point => {
            let c = pts[0];
            let inner = milsym_inner(&mods, None);
            Ok((
                "a-u-G",
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8" ?><event version="2.0" uid="{uid}" type="a-u-G" time="{now}" start="{now}" stale="{stale}" how="h-g-i-g-o"><point lat="{lat:.7}" lon="{lon:.7}" hae="{hae:.1}" ce="9999999.0" le="9999999.0" /><detail><contact callsign="{cs}" /><__milicon id="{id}">{inner}</__milicon><__milsym id="{id}">{inner}</__milsym><usericon iconsetpath="COT_MAPPING_2525B/a-u/a-u-G" /><remarks /><archive /></detail></event>"#,
                    lat = c.lat,
                    lon = c.lon,
                    hae = c.hae
                ),
            ))
        }
        Form::Circle => {
            let c = pts[0];
            let r = p.radius_m;
            // Radius in major/minor, the same convention as armatak_fnc_draw_circle (shape.rs).
            Ok((
                "u-d-c-c",
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8" ?><event version="2.0" uid="{uid}" type="u-d-c-c" time="{now}" start="{now}" stale="{stale}" how="h-e"><point lat="{lat:.7}" lon="{lon:.7}" hae="{hae:.1}" ce="{r:.1}" le="9999999.0" /><detail><shape><ellipse major="{d:.1}" minor="{d:.1}" angle="360" /><link uid="{uid}.Style" type="b-x-KmlStyle" relation="p-c"><Style><LineStyle><color>{sh}</color><width>{weight}</width></LineStyle><PolyStyle><color>{fh}</color></PolyStyle></Style></link></shape><__milsym id="{id}">{inner}</__milsym><contact callsign="{cs}" /><remarks /><archive /><labels_on value="true" /><strokeColor value="{stroke}" /><strokeWeight value="{weight}" /><strokeStyle value="{style}" /><fillColor value="{fill}" /></detail></event>"#,
                    lat = c.lat,
                    lon = c.lon,
                    hae = c.hae,
                    d = r,
                    sh = argb_hex(stroke),
                    fh = argb_hex(fill),
                    inner = milsym_inner(&mods, None)
                ),
            ))
        }
        Form::Route | Form::Arrow | Form::Area | Form::Line => {
            let (vertices, width_point) = match shape {
                Form::Route => {
                    let (c, w) = route_control_points(&pts, p.width_m);
                    (c, Some(w))
                }
                Form::Arrow => (pts.iter().rev().copied().collect(), None),
                Form::Area => {
                    let mut v = pts.clone();
                    let (a, b) = (v[0], v[v.len() - 1]);
                    if (a.lat - b.lat).abs() > 1e-9 || (a.lon - b.lon).abs() > 1e-9 {
                        v.push(a);
                    }
                    (v, None)
                }
                _ => (pts.clone(), None),
            };
            let n = vertices.len() as f64;
            let (clat, clon) = (
                vertices.iter().map(|v| v.lat).sum::<f64>() / n,
                vertices.iter().map(|v| v.lon).sum::<f64>() / n,
            );
            let centre = GeoPoint {
                lat: clat,
                lon: clon,
                hae: vertices[0].hae,
            };
            let ce = vertices
                .iter()
                .map(|v| {
                    let (x, y) = delta(centre, *v);
                    (x * x + y * y).sqrt()
                })
                .fold(0.0, f64::max);
            let links: String = vertices.iter().map(link_point).collect();
            Ok((
                "u-d-f",
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8" ?><event version="2.0" uid="{uid}" type="u-d-f" time="{now}" start="{now}" stale="{stale}" how="h-e"><point lat="{clat:.7}" lon="{clon:.7}" hae="{hae:.1}" ce="{ce:.1}" le="9999999.0" /><detail>{links}<__milsym id="{id}">{inner}</__milsym><contact callsign="{cs}" /><remarks /><archive /><labels_on value="true" /><strokeColor value="{stroke}" /><strokeWeight value="{weight}" /><strokeStyle value="{style}" /><fillColor value="{fill}" /></detail></event>"#,
                    hae = centre.hae,
                    inner = milsym_inner(&mods, width_point.as_ref())
                ),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(sidc: &str, points: &str, mods: &str, radius: f64) -> TacticalGraphicPayload {
        TacticalGraphicPayload {
            uuid: "tg-1".into(),
            sidc: sidc.into(),
            points: points.into(),
            modifiers: mods.into(),
            callsign: String::new(),
            stale_seconds: 60,
            stroke_color: 0,
            fill_color: 0,
            stroke_weight: 3.0,
            stroke_style: String::new(),
            width_m: 0.0,
            radius_m: radius,
        }
    }

    fn xml(p: &TacticalGraphicPayload) -> (&'static str, String) {
        to_xml(p, "2026-12-06T10:00:00.000Z", "2026-12-06T11:00:00.000Z").expect("builds")
    }

    fn parse(x: &str) -> roxmltree_lite::Doc {
        roxmltree_lite::Doc::new(x)
    }

    /// Tiny checks on the XML text without pulling in an XML crate.
    mod roxmltree_lite {
        pub struct Doc(pub String);
        impl Doc {
            pub fn new(s: &str) -> Self {
                Doc(s.to_string())
            }
            /// The part of the document inside the first <__milsym ...>...</__milsym>.
            pub fn milsym(&self) -> &str {
                let start = self.0.find("<__milsym").expect("has __milsym");
                let end = self.0[start..].find("</__milsym>").expect("closed") + start;
                &self.0[start..end]
            }
            /// The part outside __milsym / __milicon.
            pub fn outside_milsym(&self) -> String {
                let mut s = self.0.clone();
                for tag in ["__milicon", "__milsym"] {
                    while let Some(a) = s.find(&format!("<{tag}")) {
                        let b = s[a..].find(&format!("</{tag}>")).unwrap() + a + tag.len() + 3;
                        s.replace_range(a..b, "");
                    }
                }
                s
            }
        }
    }

    #[test]
    fn axis_is_tip_first_with_width_point_inside_milsym() {
        // Rear at the south, tip 5 km north.
        let p = payload("GFGPOLAGM----X", "", "", 0.0);
        assert!(normalise_sidc(&p.sidc).is_none(), "14 chars rejected");
        let mut p = payload(
            "GFGPOLAGM-----X",
            "32.40 36.70 0;32.4450 36.70 0",
            "T=1 BG MAIN",
            0.0,
        );
        p.width_m = 600.0;
        let (t, x) = xml(&p);
        assert_eq!(t, "u-d-f");
        let d = parse(&x);
        let outside = d.outside_milsym();
        // Two vertices, tip (north) first.
        assert_eq!(outside.matches("<link point=").count(), 2);
        let first = outside.find("32.4450000").unwrap();
        let second = outside.find("32.4000000").unwrap();
        assert!(first < second, "tip first");
        // Exactly one width point inside __milsym, south of the tip and 300 m to the side.
        let ms = d.milsym();
        assert_eq!(ms.matches("<link point=").count(), 1);
        assert!(ms.contains(r#"<unitmodifier code="T">1 BG MAIN</unitmodifier>"#));
        // Friendly manoeuvre graphic: blue.
        assert!(x.contains(&format!(
            r#"<strokeColor value="{}" />"#,
            0xFF0046FFu32 as i32
        )));
    }

    #[test]
    fn width_point_geometry() {
        let rear = GeoPoint {
            lat: 32.40,
            lon: 36.70,
            hae: 0.0,
        };
        let tip = GeoPoint {
            lat: 32.445,
            lon: 36.70,
            hae: 0.0,
        };
        let (c, w) = route_control_points(&[rear, tip], 600.0);
        assert_eq!(c[0], tip);
        let (east, north) = delta(tip, w);
        assert!(
            (north + 540.0).abs() < 2.0,
            "back of the head 0.9 x width behind the tip: {north}"
        );
        assert!(
            (east.abs() - 300.0).abs() < 2.0,
            "half the width to the side: {east}"
        );
    }

    #[test]
    fn counterattack_is_a_route() {
        assert_eq!(form("GFTPK----------", 3, 0.0), Form::Route);
        assert_eq!(form("GFGPOLKGM-----X", 2, 0.0), Form::Arrow);
    }

    #[test]
    fn direction_of_attack_tip_first_without_width_point() {
        let p = payload("GFGPOLKGS-----X", "32.40 36.70 0;32.42 36.71 0", "", 0.0);
        let (_, x) = xml(&p);
        let d = parse(&x);
        assert!(
            d.outside_milsym().find("32.4200000").unwrap()
                < d.outside_milsym().find("32.4000000").unwrap()
        );
        assert_eq!(d.milsym().matches("<link").count(), 0);
    }

    #[test]
    fn rfa_with_radius_is_a_native_circle_with_am() {
        let p = payload("GFFPACRC-------", "32.49 36.71 400", "T=CHURCH", 150.0);
        let (t, x) = xml(&p);
        assert_eq!(t, "u-d-c-c");
        assert!(x.contains(r#"<ellipse major="150.0" minor="150.0" angle="360" />"#));
        assert!(x.contains(r#"<unitmodifier code="AM">150</unitmodifier>"#));
        assert!(x.contains(r#"<unitmodifier code="T">CHURCH</unitmodifier>"#));
        // Friendly fire support control measure: black.
        assert!(x.contains(&format!(
            r#"<strokeColor value="{}" />"#,
            0xFF000000u32 as i32
        )));
    }

    #[test]
    fn single_point_graphic_is_a_2525_marker() {
        let p = payload("GFGPGPPD-------", "32.49 36.71 0", "T=DP 1", 0.0);
        let (t, x) = xml(&p);
        assert_eq!(t, "a-u-G");
        assert!(x.contains(r#"type="a-u-G""#));
        assert!(x.contains(r#"<__milicon id="GFGPGPPD-------">"#));
        assert!(x.contains(r#"<__milsym id="GFGPGPPD-------">"#));
        assert!(x.contains(r#"<usericon iconsetpath="COT_MAPPING_2525B/a-u/a-u-G" />"#));
        assert!(x.contains(r#"callsign="DP 1""#), "callsign falls back to T");
    }

    #[test]
    fn areas_close_and_anticipated_is_dashed() {
        let p = payload(
            "GFGADAB----E--X",
            "32.40 36.70 0;32.41 36.70 0;32.41 36.72 0;32.40 36.72 0",
            "T=BP 11",
            0.0,
        );
        let (_, x) = xml(&p);
        assert_eq!(
            parse(&x).outside_milsym().matches("<link point=").count(),
            5,
            "first point repeated"
        );
        assert!(x.contains(r#"<strokeStyle value="dashed" />"#));
        let p = payload(
            "GFGPDAB----E--X",
            "32.40 36.70 0;32.41 36.70 0;32.41 36.72 0;32.40 36.72 0",
            "",
            0.0,
        );
        assert!(xml(&p).1.contains(r#"<strokeStyle value="solid" />"#));
    }

    #[test]
    fn task_point_counts_are_enforced() {
        let p = payload("GFTPB----------", "32.40 36.70 0;32.41 36.70 0", "", 0.0);
        assert!(to_xml(&p, "a", "b")
            .unwrap_err()
            .contains("needs 3-3 points"));
        let p = payload(
            "GFTPB----------",
            "32.40 36.70 0;32.41 36.70 0;32.405 36.69 0",
            "",
            0.0,
        );
        let (_, x) = xml(&p);
        assert_eq!(
            parse(&x).outside_milsym().matches("<link point=").count(),
            3,
            "block is not closed"
        );
    }

    #[test]
    fn hostile_red_obstacle_green() {
        assert_eq!(auto_color("GHGPOLAGM-----X") as u32, 0xFFE60000);
        assert_eq!(auto_color("GFMPOGB--------") as u32, 0xFF009600);
        assert_eq!(auto_color("GFGPGLP--------") as u32, 0xFF000000);
        assert_eq!(auto_color("GFTPB----------") as u32, 0xFF0046FF);
    }

    #[test]
    fn modifiers_are_filtered_and_escaped() {
        let m = parse_modifiers("T=A&B|ZZ=nope|t=later|W=061200Z|H=");
        assert_eq!(
            m,
            vec![
                ("T".to_string(), "later".to_string()),
                ("W".to_string(), "061200Z".to_string())
            ]
        );
        let p = payload(
            "GFGPGLP--------",
            "32.4 36.7 0;32.4 36.8 0",
            "T=<GOLD>",
            0.0,
        );
        assert!(xml(&p).1.contains("&lt;GOLD&gt;"));
    }

    #[test]
    fn bad_input_is_refused() {
        assert!(
            to_xml(
                &payload("SFGPUCI--------", "32.4 36.7 0", "", 0.0),
                "a",
                "b"
            )
            .is_err(),
            "unit SIDC"
        );
        assert!(to_xml(&payload("GFGPGLP--------", "nonsense", "", 0.0), "a", "b").is_err());
    }

    #[test]
    fn every_generated_graphic_uses_a_known_form() {
        // Common 2525C control measures and tasks, sent the way ATAK expects.
        let cases = [
            ("GFGPGLP--------", 2, Form::Line),
            ("GFGPGLB----F--X", 2, Form::Line),
            ("GFGPGPPC-------", 1, Form::Point),
            ("GFGPGPPD-------", 1, Form::Point),
            ("GFFPACRC-------", 1, Form::Circle),
            ("GFGPOLAGM-----X", 3, Form::Route),
            ("GFGPOLAGS-----X", 2, Form::Route),
            ("GFTPK----------", 2, Form::Route),
            ("GFGPOLKA-------", 2, Form::Arrow),
            ("GFGPOAO--------", 4, Form::Area),
            ("GFGPSAN--------", 4, Form::Area),
            ("GFGPSAT--------", 4, Form::Area),
            ("GFGPDAE--------", 4, Form::Area),
            ("GFGPDAB----E--X", 4, Form::Area),
            ("GFGPGAA--------", 4, Form::Area),
            ("GFMPOGB--------", 4, Form::Area),
            ("GFMPOGZ--------", 4, Form::Area),
            ("GFTPB----------", 3, Form::Line),
            ("GFTPL----------", 3, Form::Line),
            ("GFTPQ----------", 2, Form::Line),
            ("GFTPUS---------", 3, Form::Line),
            ("GFSPPX---------", 1, Form::Point),
        ];
        for (sidc, n, want) in cases {
            let r = if want == Form::Circle { 200.0 } else { 0.0 };
            assert_eq!(form(sidc, n, r), want, "{sidc}");
        }
    }
}
