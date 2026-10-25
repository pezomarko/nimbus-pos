//! Šihterice (evidencija o radnom vremenu) for the accountant package.
//!
//! The booking app (`BOOKING_URL` + full-scope `BOOKING_API_KEY`) returns the
//! month's work-hours JSON (`/statistics/work-hours`); this module aggregates
//! it per worker exactly like booking's own `work-hours.html` summary export
//! ("Šihterice (PDF)": one row per worker, one page per legal employer) so
//! the accountant gets the same numbers from either place.

use chrono::{Datelike, NaiveDate};
use serde::Deserialize;

use crate::error::{AppError, AppResult};
use crate::pdf::{Col, ReportSection, ReportTable};
use crate::AppState;

#[derive(Deserialize, Default)]
pub struct WorkHours {
    #[serde(default)]
    pub employees: Vec<Employee>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Employee {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub days: Vec<Day>,
    #[serde(default)]
    pub leave_balance: Option<LeaveBalance>,
    #[serde(default)]
    pub working_time: Option<Regime>,
    #[serde(default)]
    pub employer: Option<Employer>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Day {
    /// dd.MM.yyyy
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub is_holiday: bool,
    #[serde(default)]
    pub norm_minutes: Option<i64>,
    #[serde(default)]
    pub work_week_days: Option<i64>,
    #[serde(default)]
    pub shifts: Vec<Segment>,
    #[serde(default)]
    pub absence_type: Option<String>,
    #[serde(default)]
    pub excludes_from_expected: Option<bool>,
}

#[derive(Deserialize, Default)]
pub struct Segment {
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub end: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LeaveBalance {
    /// yyyy-MM-dd
    #[serde(default)]
    pub employment_start: Option<String>,
    #[serde(default)]
    pub employment_end: Option<String>,
    #[serde(default)]
    pub work_week_days: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Regime {
    #[serde(default)]
    pub is_default: Option<bool>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub work_week_days: Option<i64>,
    #[serde(default)]
    pub weekly_hours: Option<f64>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Employer {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub short_name: Option<String>,
    #[serde(default)]
    pub legal_name: Option<String>,
    #[serde(default)]
    pub oib: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub city: Option<String>,
}

/// Pull the work-hours JSON for a date range (inclusive) from the booking app.
/// `Ok(None)` when the integration is not configured.
pub async fn fetch(state: &AppState, from: NaiveDate, to: NaiveDate) -> AppResult<Option<WorkHours>> {
    let cfg = &state.config;
    if cfg.booking_url.is_empty() || cfg.booking_api_key.is_empty() {
        return Ok(None);
    }
    let url = format!(
        "{}/statistics/work-hours?from={}&to={}",
        cfg.booking_url,
        from.format("%d.%m.%Y"),
        to.format("%d.%m.%Y")
    );
    let res = state
        .http
        .get(&url)
        .header("Authorization", format!("ApiKey {}", cfg.booking_api_key))
        .header("Accept", "application/json")
        .timeout(std::time::Duration::from_secs(120))
        .send()
        .await
        .map_err(|e| AppError::Bad(format!("Booking nije dostupan: {e}")))?;
    let status = res.status();
    if !status.is_success() {
        let body = res.text().await.unwrap_or_default();
        return Err(AppError::Bad(format!("Booking je odgovorio {status}: {}", body.chars().take(200).collect::<String>())));
    }
    let data: WorkHours = res.json().await.map_err(|e| AppError::Bad(format!("Booking JSON: {e}")))?;
    Ok(Some(data))
}

/// Everybody with a contract (leaveBalance.employmentStart), grouped by legal
/// employer — employers sorted by name, workers sorted hr; "bez firme" last.
pub struct Group<'a> {
    pub employer: Option<Employer>,
    pub employees: Vec<&'a Employee>,
}

pub fn groups(data: &WorkHours) -> Vec<Group<'_>> {
    let mut out: Vec<Group> = vec![];
    for e in &data.employees {
        let has_contract = e.leave_balance.as_ref().and_then(|lb| lb.employment_start.as_ref()).is_some();
        if !has_contract {
            continue;
        }
        let key = e.employer.as_ref().and_then(|er| er.id);
        if let Some(g) = out.iter_mut().find(|g| g.employer.as_ref().and_then(|er| er.id) == key) {
            g.employees.push(e);
        } else {
            out.push(Group { employer: e.employer.clone().filter(|er| er.id.is_some()), employees: vec![e] });
        }
    }
    out.sort_by(|a, b| match (&a.employer, &b.employer) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, _) => std::cmp::Ordering::Greater,
        (_, None) => std::cmp::Ordering::Less,
        (Some(x), Some(y)) => hr_key(x.short_name.as_deref().unwrap_or("")).cmp(&hr_key(y.short_name.as_deref().unwrap_or(""))),
    });
    for g in &mut out {
        g.employees.sort_by_key(|e| hr_key(display_name(e)));
    }
    out
}

pub fn display_name(e: &Employee) -> &str {
    e.display_name
        .as_deref()
        .filter(|n| !n.trim().is_empty())
        .or(e.name.as_deref())
        .unwrap_or("")
}

/// Collation-ish sort key: lowercase, diacritics folded to their base letter.
fn hr_key(s: &str) -> String {
    s.chars()
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            'č' | 'ć' => 'c',
            'š' => 's',
            'ž' => 'z',
            'đ' => 'd',
            c => c,
        })
        .collect()
}

#[derive(Default, Clone, Copy)]
pub struct Totals {
    pub fund: i64,
    pub worked: i64,
    pub vacation: i64,
    pub sick: i64,
    pub holiday: i64,
    pub total: i64,
    pub vacation_days: i64,
    pub sick_days: i64,
    pub holiday_days: i64,
}

impl Totals {
    fn add(&mut self, o: &Totals) {
        self.fund += o.fund;
        self.worked += o.worked;
        self.vacation += o.vacation;
        self.sick += o.sick;
        self.holiday += o.holiday;
        self.total += o.total;
        self.vacation_days += o.vacation_days;
        self.sick_days += o.sick_days;
        self.holiday_days += o.holiday_days;
    }
}

const DAILY_MAX_MIN: i64 = 7 * 60;
const SATURDAY_MAX_MIN: i64 = 5 * 60;
/// Booking's page default for the work-week selector.
const DEFAULT_WORK_WEEK: i64 = 6;

fn parse_time_min(s: &str) -> Option<i64> {
    let mut it = s.split(':');
    let h: i64 = it.next()?.trim().parse().ok()?;
    let m: i64 = it.next().and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    Some(h * 60 + m)
}

fn parse_eu(d: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(d.trim(), "%d.%m.%Y").ok()
}

fn parse_iso(d: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").ok()
}

/// Legacy 40 h fallback when the backend sends no daily norm.
fn daily_norm_min(dow: u32, work_week_days: i64) -> i64 {
    match dow {
        0 => 0,
        6 => if work_week_days == 6 { 5 * 60 } else { 0 },
        _ => 7 * 60,
    }
}

/// Port of work-hours.html `buildSihtericaRows` (totals only): the daily
/// quota is the backend norm (regime-aware), shifts are capped/topped up to
/// it, approved absences take the day's quota, holidays count as paid.
pub fn totals(e: &Employee) -> (Totals, i64) {
    let lb = e.leave_balance.as_ref();
    let ww = lb.and_then(|l| l.work_week_days).filter(|w| *w > 0).unwrap_or(DEFAULT_WORK_WEEK);
    let emp_start = lb.and_then(|l| l.employment_start.as_deref()).and_then(parse_iso);
    let emp_end = lb.and_then(|l| l.employment_end.as_deref()).and_then(parse_iso);
    let mut t = Totals::default();
    for day in &e.days {
        let Some(date) = day.date.as_deref().and_then(parse_eu) else { continue };
        let dow = date.weekday().num_days_from_sunday();
        let is_sat = dow == 6;
        let norm = day.norm_minutes.unwrap_or_else(|| daily_norm_min(dow, ww));
        let day_ww = day.work_week_days.filter(|w| *w > 0).unwrap_or(ww);
        let employed = emp_start.map_or(true, |s| date >= s) && emp_end.map_or(true, |x| date <= x);
        if !employed {
            continue;
        }
        let mut shift_min = 0i64;
        for s in &day.shifts {
            let (Some(st), Some(en)) = (
                s.start.as_deref().and_then(parse_time_min),
                s.end.as_deref().and_then(parse_time_min),
            ) else {
                continue;
            };
            if en <= st {
                continue;
            }
            shift_min += en - st;
        }
        if is_sat && day_ww == 5 {
            shift_min = 0;
        }
        let cap = if norm > 0 { norm } else if is_sat { SATURDAY_MAX_MIN } else { DAILY_MAX_MIN };
        if shift_min > cap {
            shift_min = cap;
        }
        let absence = if day.excludes_from_expected.unwrap_or(false) { day.absence_type.as_deref() } else { None };
        let mut regular = 0i64;
        if day.is_holiday {
            if shift_min > 0 {
                regular = shift_min;
            } else {
                t.holiday += norm;
                if norm > 0 {
                    t.holiday_days += 1;
                }
            }
        } else {
            match absence {
                Some("VACATION") => {
                    t.vacation += norm;
                    if norm > 0 {
                        t.vacation_days += 1;
                    }
                }
                Some("SICK") => {
                    t.sick += norm;
                    if norm > 0 {
                        t.sick_days += 1;
                    }
                }
                Some("UNPAID") | Some("DAY_OFF") => {}
                _ => {
                    if shift_min > 0 {
                        if dow != 0 && norm > 0 && shift_min < norm {
                            shift_min = norm;
                        }
                        regular = shift_min;
                    } else if norm > 0 {
                        regular = norm;
                    }
                }
            }
        }
        t.fund += if absence == Some("DAY_OFF") && !day.is_holiday { 0 } else { norm };
        t.worked += regular;
    }
    t.total = t.worked + t.vacation + t.sick + t.holiday;
    (t, ww)
}

fn hhmm(min: i64) -> String {
    if min <= 0 {
        return "0:00".into();
    }
    format!("{}:{:02}", min / 60, min % 60)
}

fn with_days(min: i64, days: i64) -> String {
    format!("{} ({} d)", hhmm(min), days)
}

fn diff_str(t: &Totals) -> String {
    let d = t.total - t.fund;
    format!("{}{}", if d < 0 { "−" } else { "+" }, hhmm(d.abs()))
}

fn eu(iso: &str) -> String {
    parse_iso(iso).map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_else(|| iso.to_string())
}

fn regime_label(r: Option<&Regime>) -> String {
    let Some(r) = r else { return String::new() };
    if r.is_default.unwrap_or(true) {
        return String::new();
    }
    let mut label = match r.reason.as_deref() {
        Some("PARENTAL_HALF_TIME") => "Rad s polovicom punog radnog vremena – roditeljski dopust (ZRRP čl. 19)",
        Some("PART_TIME") => "Nepuno radno vrijeme",
        Some("REDUCED_HOURS") => "Skraćeno radno vrijeme",
        _ => "Posebni raspored radnog vremena",
    }
    .to_string();
    if let Some(f) = r.valid_from.as_deref().filter(|v| !v.is_empty()) {
        label.push_str(&format!(" od {}.", eu(f)));
    }
    if let Some(t) = r.valid_to.as_deref().filter(|v| !v.is_empty()) {
        label.push_str(&format!(" do {}.", eu(t)));
    }
    if let Some(n) = r.note.as_deref().filter(|v| !v.trim().is_empty()) {
        label.push_str(&format!(" – {n}"));
    }
    label
}

/// Employer letterhead lines (name, OIB · seat) — falls back to the brand name.
fn issuer_lines(g: &Group, brand: &str) -> Vec<String> {
    let Some(er) = &g.employer else {
        return vec![brand.to_string(), "Poslodavac nije postavljen (postaviti na stranici godišnjih)".into()];
    };
    let short = er.short_name.clone().unwrap_or_default();
    let mut out = vec![short.clone()];
    if let Some(l) = er.legal_name.as_deref().filter(|l| !l.trim().is_empty() && *l != short) {
        out.push(l.to_string());
    }
    let mut parts = vec![];
    if let Some(o) = er.oib.as_deref().filter(|o| !o.trim().is_empty()) {
        parts.push(format!("OIB {}", o.trim()));
    }
    let seat: Vec<&str> = [er.address.as_deref(), er.city.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .collect();
    if !seat.is_empty() {
        parts.push(seat.join(", "));
    }
    if !parts.is_empty() {
        out.push(parts.join(" · "));
    }
    out
}

/// One landscape summary page per employer: a row per worker + UKUPNO.
pub fn section(g: &Group, brand: &str, period_title: &str, from: NaiveDate, to: NaiveDate, generated: &str) -> ReportSection {
    let from_iso = from.format("%Y-%m-%d").to_string();
    let to_iso = to.format("%Y-%m-%d").to_string();
    let mut rows = vec![];
    let mut sum = Totals::default();
    for e in &g.employees {
        let (t, contract_ww) = totals(e);
        let regime = e.working_time.as_ref();
        let ww = regime.and_then(|r| r.work_week_days).filter(|w| *w > 0).unwrap_or(contract_ww);
        let weekly = regime.and_then(|r| r.weekly_hours).unwrap_or(40.0);
        let weekly_str = if (weekly - weekly.round()).abs() < 1e-9 {
            format!("{}", weekly.round() as i64)
        } else {
            format!("{weekly:.1}").replace('.', ",")
        };
        let mut notes = vec![];
        if let Some(lb) = &e.leave_balance {
            if let Some(s) = lb.employment_start.as_deref() {
                if s > from_iso.as_str() {
                    notes.push(format!("U radnom odnosu od {}.", eu(s)));
                }
            }
            if let Some(x) = lb.employment_end.as_deref() {
                if x < to_iso.as_str() {
                    notes.push(format!("U radnom odnosu do {}.", eu(x)));
                }
            }
        }
        let rl = regime_label(regime);
        if !rl.is_empty() {
            notes.push(rl);
        }
        rows.push(vec![
            display_name(e).to_string(),
            format!("{} d / {weekly_str} h", ww),
            hhmm(t.fund),
            hhmm(t.worked),
            with_days(t.vacation, t.vacation_days),
            with_days(t.sick, t.sick_days),
            with_days(t.holiday, t.holiday_days),
            hhmm(t.total),
            diff_str(&t),
            notes.join(" "),
        ]);
        sum.add(&t);
    }
    let table = ReportTable {
        caption: format!("Sažetak za obračun plaće — {period_title}"),
        columns: vec![
            Col { header: "Radnik", weight: 7, right: false },
            Col { header: "Radni tjedan", weight: 3, right: false },
            Col { header: "Fond sati", weight: 3, right: true },
            Col { header: "Odrađeno", weight: 3, right: true },
            Col { header: "Godišnji odmor", weight: 4, right: true },
            Col { header: "Bolovanje", weight: 4, right: true },
            Col { header: "Blagdani", weight: 4, right: true },
            Col { header: "Ukupno", weight: 3, right: true },
            Col { header: "Razlika", weight: 3, right: true },
            Col { header: "Napomena", weight: 10, right: false },
        ],
        rows,
        total: vec![
            format!("UKUPNO ({} radnika)", g.employees.len()),
            String::new(),
            hhmm(sum.fund),
            hhmm(sum.worked),
            with_days(sum.vacation, sum.vacation_days),
            with_days(sum.sick, sum.sick_days),
            with_days(sum.holiday, sum.holiday_days),
            hhmm(sum.total),
            diff_str(&sum),
            String::new(),
        ],
        empty: "Nema radnika s ugovorom u razdoblju.".into(),
    };
    ReportSection {
        issuer: issuer_lines(g, brand),
        title: "Evidencija o radnom vremenu".into(),
        subtitle: format!("Šihterice – sažetak · {period_title}"),
        tables: vec![table],
        notes: vec![
            "Fond sati = zbroj dnevnih norma svih dana u radnom odnosu (uklj. plaćene blagdane). Ukupno = odrađeno + godišnji + bolovanje + blagdani. Razlika = ukupno − fond.".into(),
            "Sati se temelje na stvarnim smjenama uz ugovoreni 40-satni radni tjedan, odnosno tjedni raspored režima naveden u napomeni. Detaljna evidencija po danima (NN 73/17) dostupna je u bookingu (Šihterice – „Detaljno (ZIP)“). Radni tjedan: 6 d = pon–sub, 5 d = pon–pet.".into(),
            format!("Izvor: Nimbus Booking (evidencija smjena i odsutnosti), generirano {generated}."),
        ],
    }
}

/// "rujan 2026." for a whole month, else "01.09.2026. – 15.09.2026.".
pub fn period_title(from: NaiveDate, to: NaiveDate) -> String {
    const M: [&str; 12] = ["siječanj", "veljača", "ožujak", "travanj", "svibanj", "lipanj", "srpanj", "kolovoz", "rujan", "listopad", "studeni", "prosinac"];
    let last = if from.month() == 12 {
        NaiveDate::from_ymd_opt(from.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(from.year(), from.month() + 1, 1)
    }
    .map(|d| d - chrono::Duration::days(1));
    if from.day() == 1 && Some(to) == last {
        format!("{} {}.", M[from.month0() as usize], from.year())
    } else {
        format!("{} – {}", from.format("%d.%m.%Y."), to.format("%d.%m.%Y."))
    }
}
